//! Only unlocking and explicit reveal transfer secret bytes. A copy round trip
//! confirms the UI selection before the parent requests plaintext from the broker.
use super::wire::{Frame, Tx, take as number};
use crate::{
    Daemon, Message,
    secrets::{Command, Permit, State, Update},
};
use clip_platform::{Clipboard as _, ClipboardCopy};
use clip_store::vault::ipc::LIMIT;
use std::{
    io::{self, ErrorKind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const LIST: u8 = 200;
const LOCK: u8 = 201;
const TOUCH: u8 = 202;
const UNLOCK: u8 = 203;
const REVEAL: u8 = 204;
const COPY: u8 = 205;
const CONFIRM: u8 = 206;
const STATE: u8 = 210;
const ERROR: u8 = 211;
const ASK: u8 = 212;

fn text(bytes: &[u8]) -> io::Result<&str> {
    if bytes.len() > LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    std::str::from_utf8(bytes).map_err(|_| ErrorKind::InvalidData.into())
}

fn encode(op: u8, numbers: &[u64], body: &[u8]) -> Frame {
    let mut frame = Frame::new(Vec::with_capacity(1 + numbers.len() * 8 + body.len()));
    frame.push(op);
    for n in numbers {
        frame.extend_from_slice(&n.to_le_bytes());
    }
    frame.extend_from_slice(body);
    frame
}

fn send(tx: &Tx, op: u8, numbers: &[u64], body: &[u8]) -> io::Result<()> {
    tx.try_send(encode(op, numbers, body))
        .map_err(|err| match err {
            mpsc::TrySendError::Full(_) => ErrorKind::WouldBlock.into(),
            mpsc::TrySendError::Disconnected(_) => ErrorKind::BrokenPipe.into(),
        })
}

pub fn commands(tx: Tx) -> io::Result<mpsc::Sender<Command>> {
    let (out, incoming) = mpsc::channel();
    thread::Builder::new()
        .name("private-requests".into())
        .spawn(move || {
            for cmd in incoming {
                let frame = match cmd {
                    Command::List => encode(LIST, &[], &[]),
                    Command::Lock => encode(LOCK, &[], &[]),
                    Command::Touch => encode(TOUCH, &[], &[]),
                    Command::Unlock(g, password) => encode(UNLOCK, &[g], password.as_bytes()),
                    Command::Reveal(g, id) => encode(REVEAL, &[g, id as u64], &[]),
                    Command::Copy(g, id) => encode(COPY, &[g, id as u64], &[]),
                    // Captures and the validated policy belong to the daemon.
                    Command::Configure(..) => continue,
                    Command::Capture(_) | Command::GuardedCapture(..) => continue,
                };
                if tx.send(frame).is_err() {
                    break;
                }
            }
        })?;
    Ok(out)
}

pub fn confirm(tx: &Tx, ticket: u64, accepted: bool) -> io::Result<()> {
    send(tx, CONFIRM, &[ticket, u64::from(accepted)], &[])
}

struct CopyRequest {
    ticket: u64,
    generation: u64,
    id: i64,
    start: Instant,
    approved: bool,
}

#[derive(Default)]
pub struct Parent {
    tx: Option<Tx>,
    current: Option<Permit>,
    reveal: Option<(u64, i64)>,
    pending: Option<CopyRequest>,
    serial: u64,
}

impl Parent {
    pub fn revoke(&mut self) {
        self.pending = None;
        self.reveal = None;
        if let Some(permit) = self.current.take() {
            permit.revoke();
        }
    }

    /// A dead broker cannot revoke an already delivered UI mirror directly.
    /// Wake the authoritative worker so it checks process liveness and expiry.
    /// List avoids locking a newer session if a refreshed state is in transit.
    pub fn check_session(&mut self, commands: &mpsc::Sender<Command>) {
        if self.current.as_ref().is_some_and(|p| !p.valid()) {
            self.current = None;
            self.pending = None;
            self.reveal = None;
            let _ = commands.send(Command::List);
        }
    }

    pub fn request(
        &mut self,
        frame: &[u8],
        commands: &mpsc::Sender<Command>,
        _daemon: &Daemon,
    ) -> io::Result<()> {
        if let Some(cmd) = self.decode(frame)? {
            commands.send(cmd).map_err(|_| ErrorKind::BrokenPipe)?;
        }
        Ok(())
    }

    fn decode(&mut self, frame: &[u8]) -> io::Result<Option<Command>> {
        let (&op, mut data) = frame.split_first().ok_or(ErrorKind::InvalidData)?;
        let command = match op {
            LIST if data.is_empty() => Command::List,
            LOCK if data.is_empty() => {
                self.revoke();
                Command::Lock
            }
            TOUCH if data.is_empty() => Command::Touch,
            UNLOCK => {
                let g = number(&mut data)?;
                Command::Unlock(g, Zeroizing::new(text(data)?.to_owned()))
            }
            REVEAL | COPY if data.len() == 16 => {
                let g = number(&mut data)?;
                let id = number(&mut data)? as i64;
                if id == 0
                    || !self
                        .current
                        .as_ref()
                        .is_some_and(|p| p.generation == g && p.valid())
                {
                    return Ok(None);
                }
                if op == COPY {
                    let tx = self.tx.as_ref().ok_or(ErrorKind::NotConnected)?;
                    self.serial = self.serial.checked_add(1).ok_or(ErrorKind::InvalidData)?;
                    self.pending = Some(CopyRequest {
                        ticket: self.serial,
                        generation: g,
                        id,
                        start: Instant::now(),
                        approved: false,
                    });
                    send(tx, ASK, &[g, id as u64, self.serial], &[])?;
                    return Ok(None);
                }
                self.reveal = Some((g, id));
                Command::Reveal(g, id)
            }
            CONFIRM if data.len() == 16 => {
                let ticket = number(&mut data)?;
                let accepted = number(&mut data)?;
                let Some(copy) = self
                    .pending
                    .as_mut()
                    .filter(|r| r.ticket == ticket && !r.approved)
                else {
                    return Ok(None);
                };
                if accepted != 1
                    || copy.start.elapsed() >= Duration::from_secs(3)
                    || !self
                        .current
                        .as_ref()
                        .is_some_and(|p| p.generation == copy.generation && p.valid())
                {
                    self.pending = None;
                    return Ok(None);
                }
                copy.approved = true;
                Command::Copy(copy.generation, copy.id)
            }
            _ => return Err(ErrorKind::InvalidData.into()),
        };
        Ok(Some(command))
    }

    pub fn update(&mut self, update: Update, tx: &Tx, daemon: &Daemon) -> io::Result<()> {
        match update {
            Update::Error(message) => send(tx, ERROR, &[], message.as_bytes()),
            Update::Copy(permit, value) => {
                if self.pending.as_ref().is_some_and(|r| {
                    r.approved
                        && r.generation == permit.generation
                        && Some(r.id) == permit.entry()
                        && r.start.elapsed() < Duration::from_secs(3)
                }) && permit.valid()
                {
                    self.pending = None;
                    if let Err(err) = daemon.copy(ClipboardCopy::Secret(
                        value,
                        Box::new(move || permit.valid()),
                    )) {
                        return send(tx, ERROR, &[], err.to_string().as_bytes());
                    }
                }
                Ok(())
            }
            Update::State(state) => self.state(state, tx),
        }
    }

    fn state(&mut self, state: State, tx: &Tx) -> io::Result<()> {
        let g = state.permit.generation;
        if !state.permit.valid() || self.current.as_ref().is_some_and(|p| p.generation > g) {
            return Ok(());
        }
        self.tx = Some(tx.clone());
        self.current = Some(state.permit.clone());
        // A stale reveal from an earlier connection must never cross into this UI.
        let (id, value) = match &state.revealed {
            Some((id, value)) if self.reveal == Some((g, *id)) => {
                self.reveal = None;
                (*id, value.as_bytes())
            }
            _ => (0, &[][..]),
        };
        let (deadline, budget) = match state.permit.deadline() {
            Some(d) => {
                let now = now_ms()?;
                let remaining = d.saturating_duration_since(Instant::now()).as_millis() as u64;
                (now.saturating_add(remaining), remaining)
            }
            None => (0, 0),
        };
        let flags = u64::from(state.initialized) | (u64::from(state.unlocked) << 1);
        let mut numbers = vec![
            g,
            deadline,
            budget,
            flags,
            id as u64,
            state.ids.len() as u64,
        ];
        numbers.extend(state.ids.into_iter().map(|i| i as u64));
        send(tx, STATE, &numbers, value)
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        self.revoke();
    }
}

fn now_ms() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|v| v.as_millis() as u64)
        .map_err(|_| ErrorKind::InvalidData.into())
}

#[derive(Default)]
pub struct Client {
    generation: u64,
    revoked: Arc<AtomicBool>,
}

impl Client {
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }

    pub fn update(&mut self, frame: &[u8], ui: &async_channel::Sender<Message>) -> io::Result<()> {
        let (&op, mut data) = frame.split_first().ok_or(ErrorKind::InvalidData)?;
        let message = match op {
            ERROR => Message::Private(Update::Error(text(data)?.to_owned())),
            ASK if data.len() == 24 => {
                let g = number(&mut data)?;
                if g != self.generation {
                    return Ok(());
                }
                Message::PrivateCopy(
                    Permit::display(g, self.revoked.clone(), None),
                    number(&mut data)? as i64,
                    number(&mut data)?,
                )
            }
            STATE => {
                let g = number(&mut data)?;
                if g < self.generation {
                    return Ok(());
                }
                let expires = number(&mut data)?;
                // A wall-clock adjustment in transit must never expand the lease.
                let budget = number(&mut data)?;
                let flags = number(&mut data)?;
                let id = number(&mut data)? as i64;
                let count =
                    usize::try_from(number(&mut data)?).map_err(|_| ErrorKind::InvalidData)?;
                if flags > 3 || count > data.len() / 8 {
                    return Err(ErrorKind::InvalidData.into());
                }
                let ids = (0..count)
                    .map(|_| number(&mut data).map(|v| v as i64))
                    .collect::<io::Result<Vec<_>>>()?;
                if g > self.generation {
                    self.revoke();
                    self.generation = g;
                    self.revoked = Arc::default();
                }
                let deadline = if expires == 0 {
                    None
                } else {
                    Some(
                        Instant::now()
                            .checked_add(Duration::from_millis(
                                expires.saturating_sub(now_ms()?).min(budget),
                            ))
                            .ok_or(ErrorKind::InvalidData)?,
                    )
                };
                let permit = Permit::display(g, self.revoked.clone(), deadline);
                if !permit.valid() {
                    return Ok(());
                }
                let revealed = if id == 0 && data.is_empty() {
                    None
                } else if expires != 0 && (id < 0 || flags & 2 != 0) && ids.contains(&id) {
                    Some((id, Zeroizing::new(text(data)?.to_owned())))
                } else {
                    return Err(ErrorKind::InvalidData.into());
                };
                Message::Private(Update::State(State {
                    initialized: flags & 1 != 0,
                    unlocked: flags & 2 != 0,
                    permit,
                    ids,
                    revealed,
                }))
            }
            _ => return Err(ErrorKind::InvalidData.into()),
        };
        ui.try_send(message)
            .map_err(|_| ErrorKind::BrokenPipe.into())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.revoke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_needs_one_matching_confirmation_and_lock_cancels_it() -> io::Result<()> {
        let (tx, frames) = mpsc::sync_channel(2);
        let mut parent = Parent::default();
        parent.state(State::default(), &tx)?;
        let _ = frames.recv().unwrap();
        send(&tx, COPY, &[0, 17], &[])?;
        let copy = frames.recv().unwrap();
        assert!(parent.decode(&copy)?.is_none());
        let ask = frames.recv().unwrap();
        let (ui, messages) = async_channel::unbounded();
        Client::default().update(&ask, &ui)?;
        let Message::PrivateCopy(_, 17, ticket) = messages.try_recv().unwrap() else {
            panic!("expected selection check");
        };
        confirm(&tx, ticket + 1, true)?;
        assert!(parent.decode(&frames.recv().unwrap())?.is_none());
        confirm(&tx, ticket, true)?;
        let ok = frames.recv().unwrap();
        assert!(matches!(parent.decode(&ok)?, Some(Command::Copy(0, 17))));
        assert!(parent.decode(&ok)?.is_none());
        assert!(parent.decode(&copy)?.is_none());
        let _ = frames.recv().unwrap();
        assert!(matches!(parent.decode(&[LOCK])?, Some(Command::Lock)));
        confirm(&tx, ticket + 1, true)?;
        assert!(parent.decode(&frames.recv().unwrap())?.is_none());
        Ok(())
    }

    #[test]
    fn copy_confirmation_cannot_outlive_its_vault_session() -> io::Result<()> {
        let (tx, frames) = mpsc::sync_channel(1);
        let mut parent = Parent::default();
        let state = State::default();
        let permit = state.permit.clone();
        parent.state(state, &tx)?;
        let _ = frames.recv().unwrap();
        assert!(parent.decode(&encode(COPY, &[0, 7], &[]))?.is_none());
        assert_eq!(frames.recv().unwrap()[0], ASK);
        let ticket = parent.pending.as_ref().unwrap().ticket;
        let confirm = encode(CONFIRM, &[ticket, 1], &[]);
        permit.revoke();
        assert!(parent.decode(&confirm)?.is_none());
        assert!(parent.pending.is_none());
        Ok(())
    }

    #[test]
    fn stale_reveals_never_cross_into_a_new_connection() -> io::Result<()> {
        let (tx, frames) = mpsc::sync_channel(2);
        let (ui, messages) = async_channel::unbounded();
        let mut parent = Parent::default();
        let mut client = Client::default();
        let state = || State {
            permit: Permit::display(
                2,
                Arc::default(),
                Instant::now().checked_add(Duration::from_secs(30)),
            ),
            ids: vec![-1],
            revealed: Some((-1, Zeroizing::new("sample".into()))),
            ..State::default()
        };
        parent.state(state(), &tx)?;
        let withheld = frames.recv().unwrap();
        assert!(!withheld.windows(6).any(|w| w == b"sample"));
        send(&tx, REVEAL, &[2, (-1i64) as u64], &[])?;
        assert!(matches!(
            parent.decode(&frames.recv().unwrap())?,
            Some(Command::Reveal(2, -1))
        ));
        parent.state(state(), &tx)?;
        let permitted = frames.recv().unwrap();
        client.update(&permitted, &ui)?;
        let Message::Private(Update::State(view)) = messages.try_recv().unwrap() else {
            panic!("expected a private state");
        };
        assert!(view.permit.valid());
        assert_eq!(view.revealed.unwrap().1.as_str(), "sample");
        client.revoke();
        assert!(!view.permit.valid());
        client.update(&permitted, &ui)?;
        assert!(messages.is_empty());
        Ok(())
    }

    #[test]
    fn expired_authority_wakes_worker_only_once() -> io::Result<()> {
        let (tx, _frames) = mpsc::sync_channel(1);
        let (commands, incoming) = mpsc::channel();
        let mut parent = Parent::default();
        let state = State::default();
        let revoked = state.permit.clone();
        parent.state(state, &tx)?;
        revoked.revoke();
        parent.check_session(&commands);
        parent.check_session(&commands);
        assert!(matches!(incoming.try_recv(), Ok(Command::List)));
        assert!(incoming.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn invalid_and_expired_frames_cannot_authorize_a_reveal() -> io::Result<()> {
        let (tx, frames) = mpsc::sync_channel(1);
        let (ui, messages) = async_channel::unbounded();
        let mut client = Client::default();
        send(&tx, STATE, &[0, 1, 100, 3, 7, 1, 7], b"sample")?;
        client.update(&frames.recv().unwrap(), &ui)?;
        assert!(messages.is_empty());
        send(&tx, STATE, &[0, 0, 0, 3, 0, u64::MAX], &[])?;
        assert!(client.update(&frames.recv().unwrap(), &ui).is_err());
        assert!(Parent::default().decode(&[UNLOCK, 1]).is_err());
        assert!(Parent::default().decode(&[LOCK, 1]).is_err());
        assert!(messages.is_empty());
        Ok(())
    }
}
