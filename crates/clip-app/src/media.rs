use std::{
    fs::OpenOptions,
    io::Write,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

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
    },
    Pin(i64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Recognition {
    Automatic,
    Manual,
    Copy,
}

pub struct Media {
    render: mpsc::Sender<Request>,
    latest: Arc<AtomicU64>,
    ocr: mpsc::Sender<(i64, Recognition, SensitivePolicy)>,
}

impl Media {
    pub fn start(store: &Store, ui: Sender<Message>) -> Result<Self> {
        let previews = store.reader()?;
        let images = store.reader()?;
        let log = store.directory().join("ocr.log");
        let latest = Arc::new(AtomicU64::new(0));
        let current = Arc::clone(&latest);
        let updates = ui.clone();
        let (render, requests) = mpsc::channel();
        thread::Builder::new()
            .name("history-preview".into())
            .spawn(move || {
                for request in requests {
                    let message = match request {
                        Request::Inspect {
                            ticket,
                            id,
                            original,
                            theme,
                        } => {
                            if ticket != current.load(Ordering::Relaxed) {
                                continue;
                            }
                            let result =
                                preview::build(&previews, id, original, &theme).map(Box::new);
                            if ticket != current.load(Ordering::Relaxed) {
                                continue;
                            }
                            Message::Inspected(ticket, result)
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
                            if ui.try_send(message).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            log_ocr(&log, &error.to_string());
                            engine = None;
                            if how != Recognition::Automatic {
                                let _ = ui.try_send(Message::Error(format!("OCR 未完成，{error}")));
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            render,
            latest,
            ocr,
        })
    }

    pub fn request(&self, request: Request) -> clip_win32::Result<()> {
        if let Request::Inspect { ticket, .. } = &request {
            self.latest.store(*ticket, Ordering::Relaxed);
        }
        self.render
            .send(request)
            .map_err(|_| clip_win32::Error::Stopped)
    }

    pub fn recognize(
        &self,
        id: i64,
        how: Recognition,
        policy: SensitivePolicy,
    ) -> clip_win32::Result<()> {
        self.ocr
            .send((id, how, policy))
            .map_err(|_| clip_win32::Error::Stopped)
    }
}

fn log_ocr(path: &Path, error: &str) {
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(log, "{} {error}", jiff::Timestamp::now());
    }
}

fn recognize(
    db: &Reader,
    engine: &mut Option<Engine>,
    id: i64,
    how: Recognition,
    policy: SensitivePolicy,
) -> Result<Message> {
    if how == Recognition::Copy {
        let text = db.details(id)?.ocr_text;
        if !text.is_empty() {
            return Ok(Message::Copy(Box::new(ClipItem::text(&text))));
        }
    }
    let recognizer = match engine {
        Some(engine) => engine,
        None => engine.insert(Engine::new()?),
    };
    let picture = db.picture(id, Some(recognizer.max_dimension()))?;
    let text = recognizer.recognize(&picture.pixels)?;
    if detect_sensitive(&text).is_some() {
        return Ok(Message::SecretCommand(secrets::Command::Capture(
            Secret::new(text, policy),
        )));
    }
    Ok(Message::Recognized(id, text, how))
}
