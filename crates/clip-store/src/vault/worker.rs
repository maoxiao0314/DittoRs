use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use super::{
    Vault, VaultError,
    ipc::{Client, Process, Spawn},
};

use crate::i18n;
use clip_core::privacy::{Secret, SensitivePolicy};
use zeroize::Zeroizing;

clip_core::messages! {
    degraded => "Vault protection is reduced. The operating system denied process or key memory protection.", "保险库防护已降级，操作系统拒绝了进程或密钥内存保护。";
}

pub enum Update {
    State(State),
    Copy(Permit, Zeroizing<String>),
    Error(String),
}

pub enum Command {
    Capture(Secret),
    GuardedCapture(Secret, Box<dyn Fn() -> bool + Send>),
    Configure(Duration, Duration),
    List,
    Unlock(u64, Zeroizing<String>),
    Lock,
    Touch,
    Reveal(u64, i64),
    Copy(u64, i64),
}

// A clipboard write may still be waiting for OpenClipboard when the worker locks.
#[derive(Clone, Default)]
pub struct Permit {
    entry: Option<i64>,
    pub generation: u64,
    revoked: Arc<AtomicBool>,
    deadline: Option<Instant>,
    process: Option<Weak<Process>>,
}

impl Permit {
    /// The private UI can mirror a deadline and local revocations. Clipboard
    /// writes always require the original process-bound permit in the daemon.
    pub fn display(generation: u64, revoked: Arc<AtomicBool>, deadline: Option<Instant>) -> Self {
        Self {
            generation,
            revoked,
            deadline,
            ..Self::default()
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn entry(&self) -> Option<i64> {
        self.entry
    }

    pub fn valid(&self) -> bool {
        self.process
            .as_ref()
            .is_none_or(|weak| weak.upgrade().is_some_and(|process| process.running()))
            && self.deadline.is_none_or(|at| Instant::now() < at)
            && !self.revoked.load(Ordering::Acquire)
    }

    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct State {
    pub initialized: bool,
    pub unlocked: bool,
    pub permit: Permit,
    pub ids: Vec<i64>,
    pub revealed: Option<(i64, Zeroizing<String>)>,
}

struct Worker<F> {
    dir: PathBuf,
    emit: F,
    vault: Option<Vault>,
    spawn: Option<Spawn>,
    client: Option<Client>,
    generation: u64,
    revoked: Arc<AtomicBool>,
    temporary: BTreeMap<i64, Secret>,
    next: i64,
    ttl: Duration,
    timeout: Duration,
}

impl<F> Drop for Worker<F> {
    fn drop(&mut self) {
        self.revoked.store(true, Ordering::Release);
    }
}

pub fn start(
    dir: &Path,
    emit: impl Fn(Update) + Send + 'static,
    ttl: Duration,
    timeout: Duration,
) -> io::Result<mpsc::Sender<Command>> {
    start_with(dir, emit, ttl, timeout, None).map(|(sender, _)| sender)
}

/// In the desktop app only the broker can create or unlock an encrypted vault.
/// The worker retains a locked connection for listing and public-key capture.
pub fn start_isolated(
    dir: &Path,
    emit: impl Fn(Update) + Send + 'static,
    ttl: Duration,
    timeout: Duration,
    spawn: Spawn,
) -> io::Result<mpsc::Sender<Command>> {
    start_supervised(dir, emit, ttl, timeout, spawn).map(|(sender, _)| sender)
}

/// After the last sender closes, joining this thread also waits for the
/// authenticated broker child to exit and be reaped.
pub fn start_supervised(
    dir: &Path,
    emit: impl Fn(Update) + Send + 'static,
    ttl: Duration,
    timeout: Duration,
    spawn: Spawn,
) -> io::Result<(mpsc::Sender<Command>, thread::JoinHandle<()>)> {
    start_with(dir, emit, ttl, timeout, Some(spawn))
}

fn start_with(
    dir: &Path,
    emit: impl Fn(Update) + Send + 'static,
    ttl: Duration,
    timeout: Duration,
    spawn: Option<Spawn>,
) -> io::Result<(mpsc::Sender<Command>, thread::JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel();
    let dir = dir.to_owned();
    let thread = thread::Builder::new()
        .name("private-history".into())
        .spawn(move || {
            let vault = match dir.join("vault.db").try_exists() {
                Ok(false) => None,
                _ => match Vault::open(&dir) {
                    Ok(vault) => Some(vault),
                    Err(_) => {
                        emit(Update::Error(i18n::vault_open().into()));
                        None
                    }
                },
            };
            Worker {
                dir,
                emit,
                vault,
                spawn,
                client: None,
                generation: 0,
                revoked: Arc::default(),
                temporary: BTreeMap::new(),
                next: -1,
                ttl,
                timeout,
            }
            .run(rx);
        })?;
    Ok((tx, thread))
}

impl<F: Fn(Update)> Worker<F> {
    fn deadline(&self) -> Option<Instant> {
        self.client
            .as_ref()
            .map(|client| client.deadline)
            .or_else(|| self.vault.as_ref().and_then(Vault::deadline))
    }

    fn remaining(&self) -> Option<Duration> {
        self.deadline()
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    fn wait(&self) -> Option<Duration> {
        self.temporary
            .values()
            .map(|s| self.ttl.saturating_sub(s.captured_at.elapsed()))
            .chain(self.remaining())
            .min()
    }

    fn lock(&mut self) {
        self.revoked.store(true, Ordering::Release);
        self.revoked = Arc::default();
        self.generation += 1;
        self.client = None;
        if let Some(vault) = &mut self.vault {
            vault.lock();
        }
    }

    fn permit(&self, id: Option<i64>) -> Permit {
        let deadline = match id {
            Some(id) if id < 0 => Some(
                self.temporary
                    .get(&id)
                    .and_then(|s| s.captured_at.checked_add(self.ttl))
                    .unwrap_or_else(Instant::now),
            ),
            _ => self.deadline(),
        };
        Permit {
            entry: id,
            generation: self.generation,
            revoked: self.revoked.clone(),
            deadline,
            process: self.client.as_ref().map(|c| Arc::downgrade(&c.process)),
        }
    }

    fn publish(&self, revealed: Option<(i64, Zeroizing<String>)>) {
        let mut ids: Vec<_> = self.temporary.keys().copied().collect();
        if let Some(vault) = &self.vault {
            match vault.ids() {
                Ok(entries) => ids.extend(entries),
                Err(_) => (self.emit)(Update::Error(i18n::vault_list().into())),
            }
        }
        let unlocked = self.remaining().is_some_and(|left| !left.is_zero());
        let initialized =
            self.vault.is_some() || self.dir.join("vault.db").try_exists().unwrap_or(false);
        (self.emit)(Update::State(State {
            initialized,
            unlocked,
            permit: self.permit(revealed.as_ref().map(|(id, _)| *id)),
            ids,
            revealed: revealed
                .filter(|(id, _)| self.temporary.contains_key(id) || (*id > 0 && unlocked)),
        }));
    }

    fn run(mut self, rx: Receiver<Command>) {
        self.publish(None);
        loop {
            let incoming = match self.wait() {
                Some(wait) => rx.recv_timeout(wait),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let count = self.temporary.len();
            self.temporary
                .retain(|_, s| s.captured_at.elapsed() < self.ttl);
            let expired = self.remaining() == Some(Duration::ZERO)
                || self
                    .client
                    .as_ref()
                    .is_some_and(|client| !client.process.running());
            if expired {
                self.lock();
            }
            if expired || count != self.temporary.len() {
                self.publish(None);
            }
            let command = match incoming {
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => continue,
                Ok(command) => command,
            };
            if let Err(error) = self.handle(command) {
                self.publish(None);
                (self.emit)(Update::Error(
                    match error {
                        VaultError::UpgradeRequired => i18n::vault_setup(),
                        VaultError::Locked => i18n::vault_locked(),
                        VaultError::Authentication(_) => i18n::vault_auth(),
                        VaultError::InvalidInput => i18n::vault_input(),
                        _ => i18n::vault_error(),
                    }
                    .into(),
                ));
            }
        }
    }

    fn touch(&mut self) -> Result<(), VaultError> {
        if let Some(client) = &mut self.client {
            let result = client.touch(self.timeout);
            if result.is_err() {
                self.lock();
            }
            return result;
        }
        self.vault
            .as_mut()
            .ok_or(VaultError::Locked)?
            .touch(self.timeout)
    }

    fn access(&mut self, id: i64) -> Result<Zeroizing<String>, VaultError> {
        if id < 0 {
            return self
                .temporary
                .get(&id)
                .filter(|s| s.captured_at.elapsed() < self.ttl)
                .map(|s| s.text.clone())
                .ok_or(VaultError::Locked);
        }
        self.touch()?;
        if let Some(client) = &mut self.client {
            let result = client.read(id);
            if result.is_err() {
                self.lock();
            }
            return result;
        }
        let vault = self.vault.as_ref().ok_or(VaultError::Locked)?;
        vault.with_entry(id, |data| {
            std::str::from_utf8(data)
                .map(|text| Zeroizing::new(text.to_owned()))
                .map_err(|_| VaultError::InvalidInput)
        })?
    }

    fn handle(&mut self, command: Command) -> Result<(), VaultError> {
        match &command {
            Command::Copy(generation, _) | Command::Reveal(generation, _)
                if *generation != self.generation || self.revoked.load(Ordering::Acquire) =>
            {
                return Err(VaultError::Locked);
            }
            // Explicit Unlock must still succeed after a client revoked its copy permit.
            Command::Unlock(generation, _) if *generation != self.generation => {
                return Err(VaultError::Locked);
            }
            _ => {}
        }
        let mut revealed = None;
        match command {
            Command::GuardedCapture(secret, current) => {
                return if current() {
                    self.handle(Command::Capture(secret))
                } else {
                    Err(VaultError::Locked)
                };
            }
            Command::Capture(secret) => match secret.policy {
                SensitivePolicy::Skip => return Ok(()),
                SensitivePolicy::Ephemeral => {
                    if secret.captured_at.elapsed() < self.ttl {
                        let bytes = self
                            .temporary
                            .values()
                            .try_fold(secret.text.capacity(), |n, s| {
                                n.checked_add(s.text.capacity())
                            });
                        if self.temporary.len() >= 1024 || bytes.is_none_or(|n| n > 64 << 20) {
                            (self.emit)(Update::Error(i18n::temporary_full().into()));
                            return Ok(());
                        }
                        self.temporary.insert(self.next, secret);
                        self.next -= 1;
                    }
                }
                SensitivePolicy::Vault => {
                    let vault = self.vault.as_mut().ok_or(VaultError::UpgradeRequired)?;
                    vault.seal(secret.text.as_bytes())?;
                }
            },
            Command::Configure(ttl, timeout) => {
                self.ttl = ttl;
                self.timeout = timeout;
                self.temporary.retain(|_, s| s.captured_at.elapsed() < ttl);
                self.lock();
            }
            Command::List => {}
            Command::Unlock(_, password) => {
                if self.remaining().is_some() || self.revoked.load(Ordering::Acquire) {
                    self.lock();
                }
                if let Some(spawn) = self.spawn {
                    let (client, warn) = Client::unlock(
                        spawn,
                        &self.dir,
                        self.vault.is_none() && !self.dir.join("vault.db").try_exists()?,
                        password,
                        self.timeout,
                    )?;
                    if self.vault.is_none() {
                        self.vault = Some(Vault::open(&self.dir)?);
                    }
                    self.client = Some(client);
                    if warn {
                        (self.emit)(Update::Error(degraded().into()));
                    }
                } else if let Some(vault) = &mut self.vault {
                    vault.unlock(password.as_bytes(), self.timeout)?;
                } else if self.dir.join("vault.db").try_exists()? {
                    // Retry opening an existing vault after a transient startup failure.
                    let mut vault = Vault::open(&self.dir)?;
                    vault.unlock(password.as_bytes(), self.timeout)?;
                    self.vault = Some(vault);
                } else {
                    self.vault = Some(Vault::create(&self.dir, password.as_bytes(), self.timeout)?);
                }
            }
            Command::Lock => self.lock(),
            Command::Touch => {
                if self.remaining().is_some_and(|left| !left.is_zero()) {
                    self.touch()?;
                } else {
                    return Ok(());
                }
            }
            Command::Reveal(_, id) => revealed = Some((id, self.access(id)?)),
            Command::Copy(_, id) => {
                let text = self.access(id)?;
                (self.emit)(Update::Copy(self.permit(Some(id)), text));
            }
        }
        self.publish(revealed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(events: &Receiver<Update>) -> Update {
        events.recv_timeout(Duration::from_secs(15)).unwrap()
    }

    fn state(events: &Receiver<Update>) -> State {
        let Update::State(state) = next(events) else {
            panic!("expected a masked state")
        };
        state
    }

    #[test]
    fn failed_broker_start_never_creates_a_local_session() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let ttl = Duration::from_secs(30);
        let tx = start_isolated(
            dir.path(),
            move |event| {
                let _ = ui.send(event);
            },
            ttl,
            ttl,
            |_| Err(io::ErrorKind::PermissionDenied.into()),
        )?;
        let initial = state(&events);
        tx.send(Command::Unlock(
            initial.permit.generation,
            Zeroizing::new("test".into()),
        ))
        .unwrap();
        let failed = state(&events);
        assert!(!failed.unlocked && !failed.initialized);
        assert!(matches!(next(&events), Update::Error(_)));
        assert!(!dir.path().join("vault.db").exists());
        Ok(())
    }

    #[test]
    fn concurrent_reauthentication_and_touch_cannot_undo_lock() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let ttl = Duration::from_secs(30);
        let tx = start(
            dir.path(),
            move |event| {
                let _ = ui.send(event);
            },
            ttl,
            ttl,
        )?;
        let generation = state(&events).permit.generation;
        let unlock = || Command::Unlock(generation, Zeroizing::new("test".into()));
        tx.send(unlock()).unwrap();
        let active = state(&events);
        assert!(active.unlocked);
        let gate = std::sync::Barrier::new(3);
        thread::scope(|scope| {
            for command in [Command::Touch, unlock(), Command::Lock] {
                let tx = &tx;
                let gate = &gate;
                scope.spawn(move || {
                    gate.wait();
                    tx.send(command).unwrap();
                });
            }
        });
        // This marker must follow all three commands in the actor's FIFO.
        tx.send(Command::Capture(Secret::new(
            "marker".into(),
            SensitivePolicy::Ephemeral,
        )))
        .unwrap();
        loop {
            if let Update::State(after) = next(&events)
                && after.ids == [-1]
            {
                assert!(!active.permit.valid());
                assert!(!after.unlocked && after.permit.generation > generation);
                break;
            }
        }
        Ok(())
    }

    #[test]
    fn revoked_private_capture_cannot_reach_either_store() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let tx = start(
            dir.path(),
            move |event| {
                let _ = ui.send(event);
            },
            Duration::from_secs(60),
            Duration::from_secs(60),
        )?;
        assert!(state(&events).ids.is_empty());
        for policy in [SensitivePolicy::Ephemeral, SensitivePolicy::Vault] {
            assert!(
                tx.send(Command::GuardedCapture(
                    Secret::new("synthetic".into(), policy),
                    Box::new(|| false)
                ))
                .is_ok()
            );
            assert!(state(&events).ids.is_empty());
            assert!(matches!(next(&events), Update::Error(_)));
        }
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn ephemeral_expires_without_persisting_or_requiring_another_command() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let report = move |event| {
            let _ = ui.send(event);
        };
        let tx = start(
            dir.path(),
            report,
            Duration::from_millis(400),
            Duration::from_secs(60),
        )?;
        assert!(!state(&events).initialized);
        let capture = |policy| Command::Capture(Secret::new("synthetic".into(), policy));
        assert!(tx.send(capture(SensitivePolicy::Vault)).is_ok());
        assert!(state(&events).ids.is_empty());
        assert!(matches!(next(&events), Update::Error(_)));
        assert!(tx.send(capture(SensitivePolicy::Ephemeral)).is_ok());
        assert_eq!(state(&events).ids, [-1]);
        assert!(tx.send(Command::Reveal(0, -1)).is_ok());
        let reveal = state(&events);
        assert_eq!(*reveal.revealed.unwrap().1, "synthetic");
        let expired = state(&events);
        assert!(!reveal.permit.valid());
        assert!(expired.ids.is_empty() && expired.revealed.is_none());
        assert!(tx.send(Command::Copy(0, -1)).is_ok());
        assert!(state(&events).ids.is_empty());
        assert!(matches!(next(&events), Update::Error(_)));
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn reconfiguration_revokes_pending_copies_and_rejects_stale_access() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let report = move |event| {
            let _ = ui.send(event);
        };
        let ttl = Duration::from_secs(60);
        let tx = start(dir.path(), report, ttl, ttl)?;
        assert!(state(&events).ids.is_empty());
        assert!(
            tx.send(Command::Capture(Secret::new(
                "synthetic".into(),
                SensitivePolicy::Ephemeral
            )))
            .is_ok()
        );
        assert_eq!(state(&events).ids, [-1]);
        assert!(tx.send(Command::Copy(0, -1)).is_ok());
        let Update::Copy(permit, _) = next(&events) else {
            panic!("missing copy")
        };
        assert!(permit.valid());
        assert!(tx.send(Command::Configure(ttl, ttl)).is_ok());
        let old = state(&events);
        let new = state(&events);
        assert!(!permit.valid() && !old.permit.valid() && new.permit.valid());
        assert_eq!(new.permit.generation, 1);
        assert!(tx.send(Command::Reveal(0, -1)).is_ok());
        assert!(state(&events).revealed.is_none());
        assert!(matches!(next(&events), Update::Error(_)));
        assert!(tx.send(Command::Copy(1, -1)).is_ok());
        let Update::Copy(pending, _) = next(&events) else {
            panic!("missing copy")
        };
        let _ = state(&events);
        assert!(pending.valid());
        new.permit.revoke();
        assert!(!pending.valid());
        // Revoking a copy permit must not permanently wedge explicit Unlock.
        assert!(
            tx.send(Command::Unlock(1, Zeroizing::new("passphrase".into())))
                .is_ok()
        );
        let unlocked = state(&events);
        assert!(unlocked.unlocked && unlocked.permit.valid());
        Ok(())
    }

    #[test]
    fn worker_shutdown_revokes_outstanding_copy_permits() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let ttl = Duration::from_secs(60);
        let tx = start(
            dir.path(),
            move |event| {
                let _ = ui.send(event);
            },
            ttl,
            ttl,
        )?;
        let initial = state(&events);
        let secret = Secret::new("synthetic".into(), SensitivePolicy::Ephemeral);
        assert!(tx.send(Command::Capture(secret)).is_ok());
        let id = state(&events).ids[0];
        assert!(
            tx.send(Command::Copy(initial.permit.generation, id))
                .is_ok()
        );
        let Update::Copy(permit, _) = next(&events) else {
            panic!("missing copy")
        };
        let _ = state(&events);
        assert!(permit.valid());
        drop(tx);
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected)
        ));
        assert!(!permit.valid());
        Ok(())
    }

    #[test]
    fn failed_reauthentication_revokes_pending_copies() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let ttl = Duration::from_secs(60);
        let tx = start(
            dir.path(),
            move |event| {
                let _ = ui.send(event);
            },
            ttl,
            ttl,
        )?;
        assert!(!state(&events).initialized);
        let unlock = |password: &str| Command::Unlock(0, Zeroizing::new(password.into()));
        assert!(tx.send(unlock("test-password")).is_ok());
        assert!(state(&events).unlocked);
        assert!(
            tx.send(Command::Capture(Secret::new(
                "synthetic".into(),
                SensitivePolicy::Vault
            )))
            .is_ok()
        );
        assert_eq!(state(&events).ids, [1]);
        assert!(tx.send(Command::Copy(0, 1)).is_ok());
        let Update::Copy(permit, _) = next(&events) else {
            panic!("missing copy")
        };
        assert!(state(&events).unlocked && permit.valid());
        assert!(tx.send(unlock("wrong")).is_ok());
        assert!(!state(&events).unlocked);
        assert!(matches!(next(&events), Update::Error(_)));
        assert!(!permit.valid());
        Ok(())
    }

    #[test]
    fn captures_while_locked_are_masked_until_authenticated_and_expire() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = mpsc::channel();
        let report = move |event| {
            let _ = ui.send(event);
        };
        let tx = start(
            dir.path(),
            report,
            Duration::from_secs(60),
            Duration::from_millis(900),
        )?;
        let unlock =
            |generation| Command::Unlock(generation, Zeroizing::new("test-password".into()));
        assert!(!state(&events).initialized);
        assert!(tx.send(unlock(0)).is_ok());
        assert!(state(&events).unlocked);
        assert!(tx.send(Command::Lock).is_ok());
        let locked = state(&events);
        assert!(!locked.unlocked && locked.permit.generation == 1);
        assert!(
            tx.send(Command::Capture(Secret::new(
                "synthetic".into(),
                SensitivePolicy::Vault
            )))
            .is_ok()
        );
        let captured = state(&events);
        assert_eq!(captured.ids, [1]);
        assert!(!captured.unlocked && captured.revealed.is_none());
        assert!(tx.send(Command::Reveal(1, 1)).is_ok());
        assert!(state(&events).revealed.is_none());
        assert!(matches!(next(&events), Update::Error(_)));
        assert!(tx.send(unlock(1)).is_ok());
        assert!(state(&events).unlocked);
        assert!(tx.send(Command::Copy(1, 1)).is_ok());
        let Update::Copy(permit, text) = next(&events) else {
            panic!("missing copy")
        };
        assert!(permit.valid() && *text == "synthetic");
        assert!(state(&events).unlocked);
        assert!(tx.send(Command::Reveal(1, 1)).is_ok());
        assert_eq!(*state(&events).revealed.unwrap().1, "synthetic");
        let expired = state(&events);
        assert!(!expired.unlocked && expired.revealed.is_none());
        assert_eq!(expired.permit.generation, 2);
        assert!(!permit.valid());
        assert!(!dir.path().join("history.db").exists());
        Ok(())
    }
}
