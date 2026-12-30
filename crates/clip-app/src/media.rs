mod recognition;
mod thumbnails;
pub use recognition::{OcrCopy, OcrResult};

use crate::i18n as t;
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Once, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};
use thumbnails::row_image;
pub use thumbnails::{RowImage, Thumbnail, Thumbnails};
pub(crate) use thumbnails::{preview_image, sensitive};

use crate::ui::theme::SyntaxPalette;
use async_channel::Sender;
use clip_core::{
    model::ClipItem,
    policy::PrivacyRules,
    privacy::{Secret, SensitivePolicy},
};
use clip_platform::PopupWindow as _;
use clip_store::{Reader, ReplayKey, Store};
use gpui_kit::Result;

use crate::{
    Message,
    history::{WorkerReader, recv_idle},
    preview, secrets,
};

pub enum Request {
    Inspect {
        ticket: u64,
        id: i64,
        original: bool,
        theme: Arc<SyntaxPalette>,
        cached: Option<Weak<Thumbnail>>,
        active: Weak<()>,
    },
    Thumbnail {
        id: i64,
        ticket: Weak<()>,
    },
    FilePaths(ReplayKey, Sender<String>),
    Pin(ReplayKey),
    Export(i64, PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Recognition {
    Automatic,
    Manual,
    Copy,
}

pub struct Media {
    ui: Sender<Message>,
    render: mpsc::Sender<Request>,
    row_failure: Once,
    ocr: recognition::Queue,
}

// Keep a single decoder and give direct actions priority between row decodes.
fn next_request(
    requests: &mpsc::Receiver<Request>,
    rows: &mut VecDeque<(i64, Weak<()>)>,
    mut release: impl FnMut(),
) -> Option<Request> {
    loop {
        let request = if rows.is_empty() {
            recv_idle(requests, Duration::from_secs(4), &mut release)?
        } else {
            match requests.try_recv() {
                Ok(request) => request,
                Err(mpsc::TryRecvError::Empty) => {
                    if let Some((id, ticket)) = rows.pop_front()
                        && ticket.strong_count() != 0
                    {
                        return Some(Request::Thumbnail { id, ticket });
                    }
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => return None,
            }
        };
        let Request::Thumbnail { id, ticket } = request else {
            return Some(request);
        };
        // The view owns at most MAX_IN_FLIGHT live rows. Don't let cancelled
        // work from a previous viewport displace one of them.
        if ticket.strong_count() != 0 {
            rows.retain(|(_, queued)| queued.strong_count() != 0);
            rows.push_back((id, ticket));
        }
    }
}

impl Media {
    pub fn start(
        store: &Store,
        ui: Sender<Message>,
        privacy: crate::history::WriterPrivacy,
    ) -> Result<Self> {
        let mut previews = WorkerReader::new(store);
        let images = WorkerReader::new(store);
        let log = MediaLog::new(store.directory().join("ocr.log"));
        let decoder = Arc::new(std::sync::Mutex::new(()));
        let ocr = recognition::Queue::start(images, ui.clone(), log, decoder.clone())?;
        let mut row_log = MediaLog::new(store.directory().join("thumbnail.log"));
        let updates = ui.clone();
        let (render, requests) = mpsc::channel();
        thread::Builder::new()
            .name("history-preview".into())
            .spawn(move || {
                let mut rows = VecDeque::new();
                while let Some(request) = next_request(&requests, &mut rows, || previews.close()) {
                    if matches!(&request,Request::Thumbnail{ticket,..} if ticket.strong_count()==0)
                    {
                        continue;
                    }
                    let message = match request {
                        Request::Inspect {
                            ticket,
                            id,
                            original,
                            theme,
                            cached,
                            active,
                        } => {
                            if active.strong_count() == 0 {
                                continue;
                            }
                            let cached = cached.and_then(|weak| weak.upgrade()).as_deref().cloned();
                            let rules = privacy.snapshot();
                            let result = {
                                let _decode = decoder.lock().unwrap_or_else(|e| e.into_inner());
                                previews
                                    .get()
                                    .map_err(Into::into)
                                    .and_then(|db| {
                                        preview::build(db, id, original, &theme, cached, &rules)
                                    })
                                    .map(Box::new)
                            };
                            if active.strong_count() == 0 {
                                continue;
                            }
                            Message::Inspected(ticket, result)
                        }
                        Request::Thumbnail { id, ticket } => {
                            let rules = privacy.snapshot();
                            let row = {
                                let _decode = decoder.lock().unwrap_or_else(|e| e.into_inner());
                                row_log.row(previews.get(), id, &rules)
                            };
                            Message::Thumbnail(RowImage::Loaded(id, ticket, row))
                        }
                        Request::Export(id, path) => {
                            let picture = {
                                let _decode = decoder.lock().unwrap_or_else(|e| e.into_inner());
                                previews
                                    .get()
                                    .and_then(|db| db.picture(id, None))
                                    .map_err(Into::into)
                            };
                            match picture.and_then(|picture| write_image(&path, &picture.pixels)) {
                                Ok(()) => Message::Notice(t::editor::image_saved().into()),
                                Err(_) => Message::Error(t::editor::export_failed().into()),
                            }
                        }
                        Request::FilePaths(key, reply) => {
                            if !reply.is_closed()
                                && let Ok(paths) =
                                    previews.get().and_then(|db| db.selected_paths(key))
                            {
                                let _ = reply.try_send(paths);
                            }
                            continue;
                        }
                        Request::Pin(key) => {
                            let picture = {
                                let _decode = decoder.lock().unwrap_or_else(|e| e.into_inner());
                                previews.get().and_then(|db| {
                                    db.ocr_frame_for(key.id, Some(key), |_| Ok(None))
                                })
                            };
                            match picture {
                                Ok((source, image)) => Message::Pinned(
                                    key,
                                    preview::render_image(image.pixels),
                                    !source.cached().is_empty(),
                                ),
                                Err(e) => Message::Error(e.to_string()),
                            }
                        }
                    };
                    if updates.try_send(message).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            ui,
            render,
            row_failure: Once::new(),
            ocr,
        })
    }

    pub fn request(&self, request: Request) {
        if let Err(mpsc::SendError(request)) = self.render.send(request) {
            let error = clip_platform::Error::Invalid(t::media_stopped());
            let message = match request {
                Request::Inspect { ticket, .. } => Message::Inspected(ticket, Err(error.into())),
                Request::Thumbnail { .. } => {
                    self.row_failure.call_once(|| {
                        let _ = self.ui.try_send(Message::Thumbnail(RowImage::Stopped));
                        let _ = self.ui.try_send(Message::Error(error.to_string()));
                    });
                    return;
                }
                Request::FilePaths(..) => return,
                Request::Pin(_) | Request::Export(..) => Message::Error(error.to_string()),
            };
            let _ = self.ui.try_send(message);
        }
    }

    pub fn save_image(&self, id: i64, popup: crate::Popup) {
        let ui = self.ui.clone();
        let render = self.render.clone();
        let spawn = thread::Builder::new()
            .name("image-dialog".into())
            .spawn(move || {
                let path = popup.save_image_path();
                let _ = ui.try_send(Message::DialogClosed);
                let failed = match path {
                    Ok(None) => false,
                    Ok(Some(path)) => render.send(Request::Export(id, path)).is_err(),
                    Err(_) => true,
                };
                if failed {
                    let _ = ui.try_send(Message::Error(t::editor::export_failed().into()));
                }
            });
        if spawn.is_err() {
            let _ = self.ui.try_send(Message::DialogClosed);
            let _ = self
                .ui
                .try_send(Message::Error(t::editor::export_failed().into()));
        }
    }

    pub fn retire_ui(&self) {
        self.ocr.retire_ui();
    }

    pub fn invalidate(&self) {
        self.ocr.invalidate();
    }

    pub fn recognize_selected(
        &self,
        key: ReplayKey,
        how: Recognition,
        config: &clip_platform::Config,
    ) {
        if let Err(e) = self.ocr.enqueue(key.id, Some(key), how, config) {
            let _ = self.ui.try_send(Message::Error(e.into()));
        }
    }

    pub fn recognize(&self, id: i64, how: Recognition, config: &clip_platform::Config) {
        if let Err(e) = self.ocr.enqueue(id, None, how, config)
            && how != Recognition::Automatic
        {
            let _ = self.ui.try_send(Message::Error(e.into()));
        }
    }
}

/// A Windows file-only drop target needs a path, even for a screenshot.
pub fn drag_file(
    db: &Reader,
    key: ReplayKey,
    item: &ClipItem,
    rules: &PrivacyRules,
) -> Option<tempfile::TempPath> {
    if item.primary_kind != clip_core::model::FormatKind::Image
        || item
            .formats
            .iter()
            .any(|f| f.name.eq_ignore_ascii_case("CF_HDROP"))
        || clip_core::privacy::contains_sensitive_text(rules, item)
    {
        return None;
    }
    // Replay deliberately omits OCR. Recheck the bound record before writing any file.
    let (source, picture) = db
        .ocr_frame_for::<clip_store::StoreError>(key.id, Some(key), |_| Ok(None))
        .ok()?;
    if rules.detect(source.cached()).is_some() {
        return None;
    }
    let mut file = tempfile::Builder::new()
        .prefix("DittoRs-")
        .suffix(".png")
        .tempfile()
        .ok()?;
    {
        let mut out = std::io::BufWriter::new(file.as_file_mut());
        picture
            .pixels
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))
            .ok()?;
        out.flush().ok()?;
    }
    Some(file.into_temp_path())
}

fn write_image(path: &Path, pixels: &image::RgbaImage) -> Result<()> {
    use image::codecs::{png::PngEncoder, webp::WebPEncoder};
    let format = image::ImageFormat::from_path(path)?;
    let Some(parent) = path
        .parent()
        .filter(|_| matches!(format, image::ImageFormat::Png | image::ImageFormat::WebP))
    else {
        return Err(clip_platform::Error::Invalid(t::editor::export_failed()).into());
    };
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = std::io::BufWriter::new(file.as_file_mut());
        if format == image::ImageFormat::Png {
            pixels.write_with_encoder(PngEncoder::new(&mut writer))?;
        } else {
            pixels.write_with_encoder(WebPEncoder::new_lossless(&mut writer))?;
        }
        writer.flush()?;
    }
    file.persist(path)?;
    Ok(())
}

const LOG_LIMIT: u64 = 256 * 1024;

pub(super) struct MediaLog {
    path: PathBuf,
    last: Option<(&'static str, Instant)>,
}

impl MediaLog {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, last: None }
    }

    fn warn(&mut self, error: &(dyn std::error::Error + 'static)) {
        // Decoder and IO diagnostics can include arbitrary clipboard bytes and local paths.
        let reason = match error.downcast_ref::<clip_platform::Error>() {
            Some(clip_platform::Error::Invalid(reason)) => *reason,
            Some(_) if cfg!(target_os = "macos") => "Apple Vision unavailable",
            Some(_) => "Windows OCR unavailable",
            None if error.is::<clip_store::StoreError>() => "cannot read source image",
            None => "recognition failed",
        };
        self.record("ocr", reason);
    }

    fn row(
        &mut self,
        db: clip_store::Result<&Reader>,
        id: i64,
        rules: &PrivacyRules,
    ) -> Option<Thumbnail> {
        match db.and_then(|reader| row_image(reader, id, rules)) {
            Ok(entry) => entry,
            Err(_) => {
                self.record("thumbnail", "cannot read source image");
                None
            }
        }
    }

    pub(super) fn record(&mut self, source: &'static str, reason: &'static str) {
        if self
            .last
            .is_some_and(|(prev, at)| prev == reason && at.elapsed() < Duration::from_secs(60))
        {
            return;
        }
        self.last = Some((reason, Instant::now()));
        self.write(&format!("{source} {reason}"));
    }

    pub(super) fn bursts(&self, count: u64) {
        self.write(&format!("capture clipboard_sequence_bursts={count}"));
    }

    fn write(&self, message: &str) {
        let line = format!("{} WARN {message}\n", jiff::Timestamp::now());
        if self
            .path
            .metadata()
            .is_ok_and(|m| m.len().saturating_add(line.len() as u64) > LOG_LIMIT)
            && fs::rename(&self.path, self.path.with_extension("log.1")).is_err()
        {
            return;
        }
        if let Ok(mut log) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = log.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_drop_stages_full_png_and_cleans_up_on_cancel() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let png = thumbnails::tests::clip(840, 12, 42)?;
        let mut dib = png.clone();
        let pixels = image::load_from_memory(&png.formats[0].data)?.into_rgb8();
        let mut bmp = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut bmp, image::ImageFormat::Bmp)?;
        dib.formats[0].name = "CF_DIB".into();
        dib.formats[0].win_format_id = Some(8);
        dib.formats[0].data = bmp.into_inner().split_off(14);
        for clip in [png, dib] {
            let id = store.insert_batch(std::slice::from_ref(&clip))?[0];
            let db = store.reader()?;
            let file = drag_file(&db, db.key(id)?, &clip, PrivacyRules::standard()).unwrap();
            let path = file.to_path_buf();
            assert_eq!(path.extension().unwrap(), "png");
            assert_eq!(image::open(&path)?.into_rgb8(), pixels);
            drop(file);
            assert!(!path.exists());
        }
        Ok(())
    }

    #[test]
    fn no_drop_file_for_existing_files_sensitive_text_private_ocr_or_changed_row() -> Result<()> {
        use clip_core::{formats::encode_dropfiles, model::ClipFormat};
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let mut item = thumbnails::tests::clip(100, 40, 77)?;
        let mut protected = thumbnails::tests::clip(80, 40, 78)?;
        protected.ocr_text = "private-example".into();
        let rules = PrivacyRules::compile(clip_core::policy::PrivacySettings {
            keywords: vec!["private-example".into()],
            ..Default::default()
        })
        .unwrap();
        let ids = store.insert_batch(&[item.clone(), protected.clone()])?;
        let db = store.reader()?;
        let key = db.key(ids[0])?;
        protected.ocr_text.clear(); // Replay does not carry the OCR field.
        assert!(drag_file(&db, db.key(ids[1])?, &protected, &rules).is_none());
        assert!(drag_file(&db, key.with_id(ids[1]), &item, &rules).is_none());
        item.formats.push(ClipFormat::unicode("private-example"));
        assert!(drag_file(&db, key, &item, &rules).is_none());
        item.formats.pop();
        item.formats.push(ClipFormat {
            name: "CF_HDROP".into(),
            win_format_id: Some(15),
            data: encode_dropfiles(&["sample.png"]),
            priority: 1,
        });
        assert!(drag_file(&db, key, &item, &rules).is_none());
        Ok(())
    }

    #[test]
    fn export_preserves_dimensions_pixels_and_existing_non_image_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let pixels = image::RgbaImage::from_fn(1200, 3, |x, _| image::Rgba([x as u8, 1, 2, 80]));
        for extension in ["PNG", "webp"] {
            let path = dir.path().join(format!("图片.{extension}"));
            fs::write(&path, b"old")?;
            write_image(&path, &pixels)?;
            assert_eq!(image::open(&path)?.into_rgba8(), pixels);
        }
        let path = dir.path().join("history.db");
        fs::write(&path, b"keep")?;
        assert!(write_image(&path, &pixels).is_err());
        assert_eq!(fs::read(path)?, b"keep");
        Ok(())
    }

    #[test]
    fn ocr_warnings_are_redacted_rate_limited_and_bounded() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("ocr.log");
        let mut log = MediaLog::new(path.clone());
        let secret = std::io::Error::other("secret clipboard text and user path");
        for _ in 0..3 {
            log.warn(&secret);
        }
        let first = fs::read_to_string(&path)?;
        assert_eq!(first.lines().count(), 1);
        assert!(first.contains("WARN"));
        assert!(!first.contains("secret"));
        fs::write(&path, vec![b'x'; LOG_LIMIT as usize])?;
        log.warn(&clip_store::StoreError::InvalidBlob);
        assert!(path.metadata()?.len() < LOG_LIMIT);
        assert_eq!(dir.path().join("ocr.log.1").metadata()?.len(), LOG_LIMIT);
        Ok(())
    }

    #[test]
    fn interactive_work_overtakes_queued_row_decodes() {
        let (tx, rx) = mpsc::channel();
        let mut pending = VecDeque::new();
        let active = Arc::new(());
        for id in 0..3 {
            assert!(
                tx.send(Request::Thumbnail {
                    id,
                    ticket: Arc::downgrade(&active)
                })
                .is_ok()
            );
        }
        let pin = ReplayKey::default().with_id(42);
        assert!(tx.send(Request::Pin(pin)).is_ok());
        assert!(
            tx.send(Request::Thumbnail {
                id: 99,
                ticket: Weak::new()
            })
            .is_ok()
        );
        assert!(matches!(
            next_request(&rx, &mut pending, || {}),
            Some(Request::Pin(key)) if key == pin
        ));
        for expected in 0..3 {
            assert!(
                matches!(next_request(&rx, &mut pending, || {}), Some(Request::Thumbnail { id,.. }) if id == expected)
            );
        }
        drop(tx);
        assert!(next_request(&rx, &mut pending, || {}).is_none());
    }

    #[test]
    fn disconnected_media_workers_resolve_requests_without_stopping_history() {
        let (ui, events) = async_channel::unbounded();
        let media = Media {
            ui,
            render: mpsc::channel().0,
            row_failure: Once::new(),
            ocr: recognition::Queue::channel().0,
        };
        media.request(Request::Inspect {
            ticket: 7,
            active: Weak::new(),
            id: 21,
            original: false,
            theme: SyntaxPalette::default_dark(),
            cached: None,
        });
        assert!(matches!(
            events.try_recv(),
            Ok(Message::Inspected(7, Err(_)))
        ));
        for _ in 0..3 {
            media.request(Request::Thumbnail {
                id: 21,
                ticket: Weak::new(),
            });
        }
        assert!(matches!(
            events.try_recv(),
            Ok(Message::Thumbnail(RowImage::Stopped))
        ));
        assert!(
            matches!(events.try_recv(), Ok(Message::Error(text)) if text == t::media_stopped())
        );
        assert!(events.is_empty());
        media.request(Request::Pin(ReplayKey::default().with_id(21)));
        assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
        media.request(Request::Export(21, PathBuf::from("unused.png")));
        assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
        media.recognize(
            21,
            Recognition::Automatic,
            &clip_platform::Config::default(),
        );
        assert!(events.is_empty());
        media.recognize_selected(
            ReplayKey::default().with_id(21),
            Recognition::Manual,
            &clip_platform::Config::default(),
        );
        assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
    }
}
