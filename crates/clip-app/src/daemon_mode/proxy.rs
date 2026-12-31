//! The worker keeps the UI-side focus and cancellation guards. Native clipboard
//! access, sequence checks and hotkey registration stay in the profile owner.
use super::{Link, private, wire::*};
use crate::{
    Backend, ClipboardCopy, Daemon, Event, Host, Message, PasteGuard, Paths, Target, config,
    history, replay,
};
use async_channel::Sender;
use clip_core::{i18n::set_language, model::ClipItem};
use clip_platform::{Clipboard as _, Controls as _, Desktop, Error, Foreground, PasteMode, Result};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

type Hide = Box<dyn FnOnce() -> Result<()> + Send>;
type Permission = Box<dyn Fn() -> bool + Send>;

#[derive(Default)]
struct State {
    targets: VecDeque<(Instant, u64)>,
    paste: Option<(PasteGuard, Hide)>,
    copies: HashMap<u64, Permission>,
    serial: u64,
    urgent: Option<Sender<Message>>,
}
impl State {
    fn activation_target(
        &mut self,
        token: u64,
        identity: [u64; 3],
        snapshot: Result<Target>,
    ) -> Target {
        let Ok(target) = snapshot else {
            return Target::detached();
        };
        // A detached popup may still open, but cannot authorize a paste to the
        // owner's previously focused window after a focus change.
        if target.window_identity() != identity {
            return Target::detached();
        }
        self.targets.push_back((target.captured_at(), token));
        if self.targets.len() > 64 {
            self.targets.pop_front();
        }
        target
    }
}

type Shared = Arc<Mutex<State>>;

pub(crate) struct Remote {
    bookmark: Option<history::Bookmark>,
    peer: Peer,
    state: Shared,
}
pub(crate) enum BackendDaemon {
    Local(Daemon),
    Remote(Remote),
}

impl BackendDaemon {
    pub fn attach(
        &mut self,
        ui: Sender<Message>,
        control: Sender<Message>,
        log: PathBuf,
    ) -> gpui_kit::Result<()> {
        match self {
            Self::Local(daemon) => {
                if let Some(reason) = daemon.status().hotkey_error.take() {
                    let _ = ui.try_send(Message::HotkeyConflict(reason));
                }
                crate::bridge(daemon, ui, control, log)
            }
            Self::Remote(r) => {
                r.state.lock().map_err(|_| Error::Stopped)?.urgent = Some(control);
                send(&r.peer.tx, frame(READY))?;
                Ok(())
            }
        }
    }
    // Capture the current foreground app on click, even when a separate daemon owns the target.
    pub fn open_capsule(&self, ui: &Sender<Message>) -> Result<()> {
        match self {
            Self::Local(_) => ui
                .try_send(Message::System(Event::Wake(Target::snapshot())))
                .map_err(|_| Error::Busy),
            Self::Remote(r) => send(&r.peer.tx, frame(OPEN_CAPSULE)),
        }
    }

    pub fn check_updates(&self) -> Result<()> {
        if let Self::Remote(r) = self {
            send(&r.peer.tx, frame(CHECK_UPDATES))?;
        }
        Ok(())
    }
    pub fn is_worker(&self) -> bool {
        matches!(self, Self::Remote(_))
    }
    pub fn activated(&self, serial: u64) -> Result<()> {
        if let Self::Remote(r) = self {
            send(&r.peer.tx, frame_u64(ACTIVATED, serial))?;
        }
        Ok(())
    }
    pub fn take_bookmark(&mut self) -> Option<history::Bookmark> {
        match self {
            Self::Local(_) => None,
            Self::Remote(r) => r.bookmark.take(),
        }
    }
    pub fn exit(
        &self,
        restart: bool,
        activation: u64,
        position: Option<history::Bookmark>,
    ) -> Result<()> {
        if let Self::Remote(r) = self {
            let op = if restart { RESTART } else { RETIRE };
            let mut f = frame_u64(op, activation);
            bookmark(&mut f, position);
            send(&r.peer.tx, f)?;
        }
        Ok(())
    }
    pub fn invalidate_media(&self) {
        if let Self::Remote(r) = self {
            let _ = send(&r.peer.tx, frame(MEDIA_INVALIDATE));
        }
    }
    pub fn recognize(
        &self,
        media: &crate::media::Media,
        key: clip_store::ReplayKey,
        how: crate::media::Recognition,
        config: &clip_platform::Config,
    ) -> Result<()> {
        match self {
            Self::Local(_) => media.recognize_selected(key, how, config),
            Self::Remote(r) => {
                let mut f = frame(OCR);
                number(&mut f, key.id as u64);
                bytes(&mut f, &key.content_digest());
                f.push(tag(&RECOGNITION, how)?);
                number(&mut f, Host::clipboard_sequence().into());
                send(&r.peer.tx, f)?;
            }
        }
        Ok(())
    }
    pub fn confirm(&self, ticket: u64, accepted: bool) -> Result<()> {
        if let Self::Remote(r) = self {
            private::confirm(&r.peer.tx, ticket, accepted)?;
        }
        Ok(())
    }
    pub fn invalidate_captures(&self) {
        match self {
            Self::Local(d) => d.invalidate_captures(),
            Self::Remote(r) => {
                let _ = send(&r.peer.tx, frame(INVALIDATE));
            }
        }
    }
    pub fn toggle_pause(&self) {
        match self {
            Self::Local(d) => d.controls().toggle_pause(),
            Self::Remote(r) => {
                let _ = send(&r.peer.tx, frame(TOGGLE_PAUSE));
            }
        }
    }
    pub fn notify(&self, text: &str) {
        match self {
            Self::Local(d) => d.controls().notify(text),
            Self::Remote(r) => {
                let _ = send(&r.peer.tx, frame_bytes(NOTIFY, text.as_bytes()));
            }
        }
    }
    #[cfg(target_os = "macos")]
    pub fn refresh_menu(&self) {
        match self {
            Self::Local(d) => d.controls().refresh_menu(),
            Self::Remote(r) => {
                let _ = send(&r.peer.tx, frame(MENU));
            }
        }
    }
    pub fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()> {
        match self {
            Self::Local(d) => d.after_captures(submit),
            Self::Remote(r) => {
                let peer = r.peer.clone();
                thread::Builder::new()
                    .name("ui-barrier".into())
                    .spawn(move || {
                        submit(peer.request(frame(BARRIER), Duration::from_secs(15)));
                    })?;
                Ok(())
            }
        }
    }
    pub fn drop_files(&self, paths: Vec<PathBuf>) -> Result<()> {
        match self {
            Self::Local(d) => d.drop_files(paths),
            Self::Remote(r) => {
                let mut f = frame(DROP);
                for p in paths {
                    path(&mut f, &p);
                }
                send(&r.peer.tx, f)
            }
        }
    }
    pub fn copy(&self, copy: ClipboardCopy) -> Result<()> {
        let r = match self {
            Self::Local(d) => return d.copy(copy),
            Self::Remote(r) => r,
        };
        let (mut f, item, permission) = match copy {
            ClipboardCopy::Item(item, tag) => (Frame::new(vec![COPY, tag]), item, None),
            ClipboardCopy::Guarded(item, check) => (frame(GUARDED), item, Some(check)),
            ClipboardCopy::Secret(..) => return Err(Error::Unsupported),
        };
        let mut state = r.state.lock().map_err(|_| Error::Stopped)?;
        if let Some(check) = permission {
            if state.copies.len() >= 16 {
                return Err(Error::Busy);
            }
            state.serial = state.serial.wrapping_add(1);
            let token = state.serial;
            number(&mut f, token);
            payload(&mut f, &item)?;
            send(&r.peer.tx, f)?;
            state.copies.insert(token, check);
        } else {
            payload(&mut f, &item)?;
            send(&r.peer.tx, f)?;
        }
        Ok(())
    }
    pub fn paste(
        &self,
        target: Target,
        item: Box<ClipItem>,
        guard: PasteGuard,
        mode: PasteMode,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        match self {
            Self::Local(d) => d.paste(target, item, guard, mode, hide),
            Self::Remote(r) => {
                let mut state = r.state.lock().map_err(|_| Error::Stopped)?;
                if state.paste.is_some() {
                    return Err(Error::Busy);
                }
                let key = state
                    .targets
                    .iter()
                    .rev()
                    .find(|e| e.0 == target.captured_at())
                    .map(|e| e.1)
                    .ok_or(Error::Invalid(crate::t::focus_changed()))?;
                let mut f = frame(PASTE);
                number(&mut f, key);
                number(&mut f, guard.expected().into());
                f.push(u8::from(guard.is_direct()));
                f.push(tag(&MODES, mode)?);
                payload(&mut f, &item)?;
                send(&r.peer.tx, f)?;
                state.paste = Some((guard, Box::new(hide)));
                Ok(())
            }
        }
    }
}

fn status(mut body: &[u8]) -> Result<()> {
    let sequence = take(&mut body)? as u32;
    let monitoring = byte(&mut body)? != 0;
    let tray = byte(&mut body)? != 0;
    #[cfg(target_os = "linux")]
    Host::mirror_session(sequence, monitoring, tray);
    #[cfg(not(target_os = "linux"))]
    let _ = (sequence, monitoring, tray);
    end(body)?;
    Ok(())
}

struct Incoming {
    mirror: Arc<Mutex<String>>,
    privacy: history::WriterPrivacy,
    peer: Peer,
    state: Shared,
    ui: Sender<Message>,
    private: private::Client,
}
impl Incoming {
    fn dispatch(&mut self, f: Frame) -> Result<()> {
        let mut body = &f[..];
        let op = byte(&mut body)?;
        if op == REPLY {
            return self.peer.complete(body);
        }
        if (200..=219).contains(&op) {
            return Ok(self.private.update(&f, &self.ui)?);
        }
        let mut state = self.state.lock().map_err(|_| Error::Stopped)?;
        let mut activation = None;
        let event = match op {
            STATUS => return status(body),
            CONFIG => {
                let id = take(&mut body)?;
                let source = string(&mut body)?;
                end(body)?;
                let cfg = clip_platform::Config::parse(&source)?;
                self.privacy.install(cfg.policy.privacy.clone());
                *self.mirror.lock().map_err(|_| Error::Stopped)? = source;
                Event::Configured((id != 0).then_some(id), Box::new(cfg))
            }
            PREF_FAILED => {
                let id = take(&mut body)?;
                return self
                    .ui
                    .try_send(Message::PreferenceFailed(id, string(&mut body)?))
                    .map_err(|_| Error::Stopped);
            }
            PROTECTED => {
                while !body.is_empty() {
                    let id = take(&mut body)? as i64;
                    self.ui
                        .try_send(Message::Thumbnail(crate::media::RowImage::Private(id)))
                        .map_err(|_| Error::Stopped)?;
                }
                return Ok(());
            }
            HOTKEY..=ITEM => {
                let token = take(&mut body)?;
                let sequence = take(&mut body)? as u32;
                activation = Some(token);
                let identity = [take(&mut body)?, take(&mut body)?, take(&mut body)?];
                let target = state.activation_target(token, identity, Target::snapshot());
                match op {
                    HOTKEY => Event::Hotkey(target),
                    WAKE => Event::Wake(Ok(target)),
                    TRAY => Event::TrayToggle {
                        target: Ok(target),
                        shell_press: Instant::now()
                            .checked_sub(Duration::from_millis(take(&mut body)?)),
                    },
                    SETTINGS => Event::Settings(Ok(target)),
                    PLAIN => Event::PlainHotkey { target, sequence },
                    QUEUE => Event::QueueHotkey { target, sequence },
                    _ => Event::ItemHotkey {
                        target,
                        sequence,
                        id: take(&mut body)? as i64,
                    },
                }
            }
            IMPORT => {
                activation = Some(take(&mut body)?);
                Event::ImportDitto
            }
            PAUSED => Event::Paused(byte(&mut body)? != 0),
            PAUSE_KEY => Event::PauseHotkey,
            LOCK => {
                self.private.revoke();
                state.copies.clear();
                Event::SessionLocked
            }
            STOP => {
                end(body)?;
                return state
                    .urgent
                    .as_ref()
                    .unwrap_or(&self.ui)
                    .try_send(Message::WorkerStopped)
                    .map_err(|_| Error::Stopped);
            }
            UPDATE_CHECKING | UPDATE_FAILED | UPDATE_CURRENT => {
                use crate::updates::Status;
                end(body)?;
                let status = match op {
                    UPDATE_CHECKING => Status::Checking,
                    UPDATE_FAILED => Status::Failed,
                    _ => Status::Current,
                };
                return self
                    .ui
                    .try_send(Message::UpdateStatus(status))
                    .map_err(|_| Error::Stopped);
            }
            AVAILABLE => {
                return self
                    .ui
                    .try_send(Message::Available(read_release(body)?))
                    .map_err(|_| Error::Stopped);
            }
            NOTICE | HOTKEY_CONFLICT => {
                let text = string(&mut body)?;
                end(body)?;
                let message = if op == NOTICE {
                    Message::Notice(text)
                } else {
                    Message::HotkeyConflict(text)
                };
                return self.ui.try_send(message).map_err(|_| Error::Stopped);
            }
            COPIED => Event::Copied(byte(&mut body)?),
            PASTED => {
                state.paste = None;
                let at = take(&mut body)? as i64;
                let outcome = *OUTCOMES
                    .get(byte(&mut body)? as usize)
                    .ok_or_else(invalid)?;
                Event::Pasted {
                    sequence: Host::clipboard_sequence(),
                    item: Box::new(ClipItem {
                        last_used_at_ms: at,
                        ..Default::default()
                    }),
                    outcome,
                }
            }
            FAILED => {
                state.paste = None;
                Event::PasteFailed(Error::Native(string(&mut body)?))
            }
            WARNING => Event::Warning(Error::Native(string(&mut body)?)),
            REFRESH | INDEXED => {
                let m = if op == INDEXED {
                    let id = take(&mut body)? as i64;
                    let empty = byte(&mut body)? != 0;
                    let how = *RECOGNITION
                        .get(byte(&mut body)? as usize)
                        .ok_or_else(invalid)?;
                    Message::Indexed(id, empty, how)
                } else if body.is_empty() {
                    Message::Changed
                } else {
                    Message::Captured(take(&mut body)? as i64, false)
                };
                return self.ui.try_send(m).map_err(|_| Error::Stopped);
            }
            CLAIM | HIDE | AUTHORIZE => {
                let request = ticket(&mut body)?;
                let result = match op {
                    CLAIM => state
                        .paste
                        .as_ref()
                        .ok_or(Error::Stopped)
                        .and_then(|(guard, _)| guard.begin_write(Host::clipboard_sequence())),
                    HIDE => {
                        let (_, hide) = state.paste.take().ok_or(Error::Stopped)?;
                        drop(state);
                        hide()
                    }
                    _ => state
                        .copies
                        .get(&take(&mut body)?)
                        .filter(|check| check())
                        .map(|_| ())
                        .ok_or(Error::Stopped),
                };
                return reply(&self.peer.tx, request, result);
            }
            RELEASE => {
                state.copies.remove(&take(&mut body)?);
                return Ok(());
            }
            _ => return Err(invalid().into()),
        };
        let tx = if matches!(event, Event::SessionLocked | Event::Stopped) {
            state.urgent.as_ref().unwrap_or(&self.ui)
        } else {
            &self.ui
        };
        tx.try_send(Message::System(event))
            .map_err(|_| Error::Stopped)?;
        if let Some(serial) = activation {
            self.ui
                .try_send(Message::WorkerTicket(serial))
                .map_err(|_| Error::Stopped)?;
        }
        Ok(())
    }
}

pub(crate) fn backend(paths: Paths, link: Link) -> gpui_kit::Result<Backend> {
    let Link { tx, rx } = link;
    let first = rx.recv_timeout(Duration::from_secs(10))?;
    if first.first() != Some(&STATUS) {
        return Err(invalid().into());
    }
    status(&first[1..])?;
    let initial = rx.recv_timeout(Duration::from_secs(10))?;
    let mut body = &initial[..];
    if byte(&mut body)? != CONFIG || take(&mut body)? != 0 {
        return Err(invalid().into());
    }
    let source = string(&mut body)?;
    let fresh = byte(&mut body)? != 0;
    let bookmark = read_bookmark(body)?;
    let config = clip_platform::Config::parse(&source)?;
    let watcher = config::SettingsWatcher::remote(source, tx.clone());
    set_language(Host::resolve_language(config.language));
    let (ui, messages) = async_channel::unbounded();
    let peer = Peer::new(tx.clone());
    let state = Shared::default();
    let privacy = history::WriterPrivacy::default();
    privacy.install(config.policy.privacy.clone());
    let mut input = Incoming {
        privacy: privacy.clone(),
        mirror: watcher.mirror(),
        peer: peer.clone(),
        state: state.clone(),
        ui: ui.clone(),
        private: private::Client::default(),
    };
    thread::Builder::new()
        .name("ui-notices".into())
        .spawn(move || {
            for f in rx {
                if input.dispatch(f).is_err() {
                    break;
                }
            }
            input.private.revoke();
            let _ = input.ui.try_send(Message::WorkerStopped);
        })?;
    let (jobs, work) = async_channel::bounded(8);
    let (stage, preparer) = replay::stager(paths.current.clone(), jobs.clone())?;
    let bind = peer.clone();
    let history = history::open(
        &paths.current,
        ui.clone(),
        work,
        privacy,
        false,
        Box::new(move |id, key| {
            let mut f = frame(BIND);
            number(&mut f, id as u64);
            if let Some(k) = key {
                bytes(&mut f, k.to_string().as_bytes());
            }
            bind.request(f, Duration::from_secs(5))
        }),
    )?;
    let secrets = private::commands(tx)?;
    let daemon = BackendDaemon::Remote(Remote {
        peer,
        state,
        bookmark,
    });
    Ok(Backend {
        fresh,
        vault_thread: None,
        paths,
        config,
        daemon,
        watcher,
        secrets,
        history,
        ui,
        messages,
        jobs,
        stage,
        preparer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mismatched_or_missing_foreground_never_receives_a_paste_token() {
        let mut state = State::default();
        let target = Target::detached();
        let mut identity = target.window_identity();
        identity[0] ^= 1;
        state.activation_target(1, identity, Ok(target));
        state.activation_target(2, identity, Err(Error::Stopped));
        assert!(state.targets.is_empty());
    }
}
