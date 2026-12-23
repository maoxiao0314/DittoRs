mod thumbnails;

use crate::i18n as t;
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Once,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
pub(crate) use thumbnails::preview_image;
use thumbnails::row_image;
pub use thumbnails::{RowImage, Thumbnail, Thumbnails};

use async_channel::Sender;
use clip_core::{
    model::ClipItem,
    policy::detect_sensitive,
    privacy::{Secret, SensitivePolicy},
};
use clip_store::{Reader, Store};
use clip_win32::ocr::Engine;
use gpui_kit::{Result, component::highlighter::HighlightTheme};

use crate::{Message, preview, secrets};

pub enum Request {
    Inspect {
        ticket: u64,
        id: i64,
        original: bool,
        theme: Arc<HighlightTheme>,
        cached: Option<std::sync::Weak<Thumbnail>>,
    },
    Thumbnail {
        id: i64,
        ticket: u64,
    },
    Pin(i64),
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
    latest: Arc<AtomicU64>,
    ocr: mpsc::Sender<(i64, Recognition, SensitivePolicy)>,
}

// Keep a single decoder and give direct actions priority between row decodes.
fn next_request(
    requests: &mpsc::Receiver<Request>,
    rows: &mut VecDeque<(i64, u64)>,
    ui: &Sender<Message>,
) -> Option<Request> {
    loop {
        let request = if rows.is_empty() {
            requests.recv().ok()?
        } else {
            match requests.try_recv() {
                Ok(request) => request,
                Err(mpsc::TryRecvError::Empty) => {
                    return rows
                        .pop_front()
                        .map(|(id, ticket)| Request::Thumbnail { id, ticket });
                }
                Err(mpsc::TryRecvError::Disconnected) => return None,
            }
        };
        let Request::Thumbnail { id, ticket } = request else {
            return Some(request);
        };
        if rows.len() == thumbnails::MAX_IN_FLIGHT
            && let Some((old, ticket)) = rows.pop_front()
        {
            let _ = ui.try_send(Message::Thumbnail(RowImage::Loaded(old, ticket, None)));
        }
        rows.push_back((id, ticket));
    }
}

impl Media {
    pub fn start(store: &Store, ui: Sender<Message>) -> Result<Self> {
        let previews = store.reader()?;
        let images = store.reader()?;
        let mut log = MediaLog::new(store.directory().join("ocr.log"));
        let mut row_log = MediaLog::new(store.directory().join("thumbnail.log"));
        let latest = Arc::new(AtomicU64::new(0));
        let current = Arc::clone(&latest);
        let updates = ui.clone();
        let (render, requests) = mpsc::channel();
        thread::Builder::new()
            .name("history-preview".into())
            .spawn(move || {
                let mut rows = VecDeque::new();
                while let Some(request) = next_request(&requests, &mut rows, &updates) {
                    let message = match request {
                        Request::Inspect {
                            ticket,
                            id,
                            original,
                            theme,
                            cached,
                        } => {
                            if ticket != current.load(Ordering::Relaxed) {
                                continue;
                            }
                            let cached = cached.and_then(|weak| weak.upgrade()).as_deref().cloned();
                            let result = preview::build(&previews, id, original, &theme, cached)
                                .map(Box::new);
                            if ticket != current.load(Ordering::Relaxed) {
                                continue;
                            }
                            Message::Inspected(ticket, result)
                        }
                        Request::Thumbnail { id, ticket } => Message::Thumbnail(RowImage::Loaded(
                            id,
                            ticket,
                            row_log.row(&previews, id),
                        )),
                        Request::Export(id, path) => {
                            match previews
                                .picture(id, None)
                                .map_err(Into::into)
                                .and_then(|picture| write_image(&path, &picture.pixels))
                            {
                                Ok(()) => Message::Notice(t::editor::image_saved().into()),
                                Err(_) => Message::Error(t::editor::export_failed().into()),
                            }
                        }
                        Request::Pin(id) => match previews.picture(id, None) {
                            Ok(image) => Message::Pinned(id, preview::render_image(image.pixels)),
                            Err(e) => Message::Error(e.to_string()),
                        },
                    };
                    if updates.try_send(message).is_err() {
                        break;
                    }
                }
            })?;
        let updates = ui.clone();
        let (ocr, work) = mpsc::channel();
        thread::Builder::new()
            .name("windows-ocr".into())
            .spawn(move || {
                let mut engine = None;
                loop {
                    let job = match engine {
                        None => work
                            .recv()
                            .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                        Some(_) => work.recv_timeout(Duration::from_secs(30)),
                    };
                    let (id, how, policy) = match job {
                        Ok(job) => job,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            engine = None;
                            continue;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    match recognize(&images, &mut engine, id, how, policy) {
                        Ok(message) => {
                            if matches!(&message, Message::SecretCommand(_)) {
                                let _ = updates.try_send(Message::Thumbnail(RowImage::Private(id)));
                            }
                            if updates.try_send(message).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            log.warn(error.as_ref());
                            engine = None;
                            if how != Recognition::Automatic {
                                let _ = updates.try_send(Message::Error(t::ocr_failed(error)));
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            ui,
            render,
            row_failure: Once::new(),
            latest,
            ocr,
        })
    }

    pub fn request(&self, request: Request) {
        if let Request::Inspect { ticket, .. } = &request {
            self.latest.store(*ticket, Ordering::Relaxed);
        }
        if let Err(mpsc::SendError(request)) = self.render.send(request) {
            let error = clip_win32::Error::Invalid(t::media_stopped());
            let message = match request {
                Request::Inspect { ticket, .. } => Message::Inspected(ticket, Err(error.into())),
                Request::Thumbnail { .. } => {
                    self.row_failure.call_once(|| {
                        let _ = self.ui.try_send(Message::Thumbnail(RowImage::Stopped));
                        let _ = self.ui.try_send(Message::Error(error.to_string()));
                    });
                    return;
                }
                Request::Pin(_) | Request::Export(..) => Message::Error(error.to_string()),
            };
            let _ = self.ui.try_send(message);
        }
    }

    pub fn save_image(&self, id: i64, popup: clip_win32::Popup) {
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

    pub fn recognize(&self, id: i64, how: Recognition, policy: SensitivePolicy) {
        if self.ocr.send((id, how, policy)).is_err() && how != Recognition::Automatic {
            let _ = self.ui.try_send(Message::Error(t::ocr_stopped().into()));
        }
    }
}

fn write_image(path: &Path, pixels: &image::RgbaImage) -> Result<()> {
    let format = image::ImageFormat::from_path(path)?;
    let Some(parent) = path
        .parent()
        .filter(|_| matches!(format, image::ImageFormat::Png | image::ImageFormat::WebP))
    else {
        return Err(clip_win32::Error::Invalid(t::editor::export_failed()).into());
    };
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = std::io::BufWriter::new(file.as_file_mut());
        pixels.write_to(&mut writer, format)?;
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
        let reason = match error.downcast_ref::<clip_win32::Error>() {
            Some(clip_win32::Error::Invalid(reason)) => *reason,
            Some(_) => "Windows OCR unavailable",
            None if error.is::<clip_store::StoreError>() => "cannot read source image",
            None => "recognition failed",
        };
        self.record("ocr", reason);
    }

    fn row(&mut self, db: &Reader, id: i64) -> Option<Thumbnail> {
        match row_image(db, id) {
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
        let line = format!("{} WARN {source} {reason}\n", jiff::Timestamp::now());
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

fn recognize(
    db: &Reader,
    engine: &mut Option<Engine>,
    id: i64,
    how: Recognition,
    policy: SensitivePolicy,
) -> Result<Message> {
    let cached = if how == Recognition::Copy {
        db.details(id)?.ocr_text
    } else {
        String::new()
    };
    let from_cache = !cached.is_empty();
    let text = if from_cache {
        cached
    } else {
        let recognizer = match engine {
            Some(engine) => engine,
            None => engine.insert(Engine::new()?),
        };
        let picture = db.picture(id, Some(recognizer.max_dimension()))?;
        recognizer.recognize(&picture.pixels)?
    };
    if detect_sensitive(&text).is_some() {
        return Ok(Message::SecretCommand(secrets::Command::Capture(
            Secret::new(text, policy),
        )));
    }
    if from_cache {
        return Ok(Message::Copy(Box::new(ClipItem::text(&text))));
    }
    Ok(Message::Recognized(id, text, how))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn cached_ocr_copy_obeys_the_current_privacy_policy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut item = ClipItem::text("image");
        item.primary_kind = clip_core::model::FormatKind::Image;
        item.ocr_text = "password=synthetic;".into();
        let id = db.insert_batch(&[item])?[0];
        let reader = db.reader()?;
        let copy = || {
            recognize(
                &reader,
                &mut None,
                id,
                Recognition::Copy,
                SensitivePolicy::Skip,
            )
        };
        assert!(matches!(
            copy()?,
            Message::SecretCommand(secrets::Command::Capture(secret))
                if secret.policy == SensitivePolicy::Skip
        ));
        db.set_ocr(id, "ordinary text")?;
        assert!(matches!(copy()?, Message::Copy(item) if item.preview_text == "ordinary text"));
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
        let (ui, events) = async_channel::unbounded();
        let mut pending = VecDeque::new();
        for id in 0..3 {
            assert!(tx.send(Request::Thumbnail { id, ticket: 1 }).is_ok());
        }
        assert!(tx.send(Request::Pin(42)).is_ok());
        assert!(matches!(
            next_request(&rx, &mut pending, &ui),
            Some(Request::Pin(42))
        ));
        for expected in 0..3 {
            assert!(
                matches!(next_request(&rx, &mut pending, &ui), Some(Request::Thumbnail { id,.. }) if id == expected)
            );
        }
        assert!(events.is_empty());
    }

    #[test]
    fn disconnected_media_workers_resolve_requests_without_stopping_history() {
        let (ui, events) = async_channel::unbounded();
        let media = Media {
            ui,
            render: mpsc::channel().0,
            row_failure: Once::new(),
            ocr: mpsc::channel().0,
            latest: Arc::default(),
        };
        media.request(Request::Inspect {
            ticket: 7,
            id: 21,
            original: false,
            theme: HighlightTheme::default_dark(),
            cached: None,
        });
        assert!(matches!(
            events.try_recv(),
            Ok(Message::Inspected(7, Err(_)))
        ));
        for ticket in 0..3 {
            media.request(Request::Thumbnail { id: 21, ticket });
        }
        assert!(matches!(
            events.try_recv(),
            Ok(Message::Thumbnail(RowImage::Stopped))
        ));
        assert!(
            matches!(events.try_recv(), Ok(Message::Error(text)) if text == t::media_stopped())
        );
        assert!(events.is_empty());
        media.request(Request::Pin(21));
        assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
        media.request(Request::Export(21, PathBuf::from("unused.png")));
        assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
        media.recognize(21, Recognition::Automatic, SensitivePolicy::Skip);
        assert!(events.is_empty());
        media.recognize(21, Recognition::Manual, SensitivePolicy::Skip);
        assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
    }
}
