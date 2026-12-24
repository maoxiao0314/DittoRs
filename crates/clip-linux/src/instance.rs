//! The lock belongs to the profile even when different launchers have different runtime directories.
use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, ErrorKind, Read, Seek, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
            net::UnixDatagram,
        },
    },
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    thread::{self, JoinHandle},
    time::Duration,
};

use clip_platform::{Foreground, InstanceResult, Result};

use crate::{Event, x11::Target};

const SHOW: u8 = 1;
const TOGGLE: u8 = 2;

pub struct Instance {
    path: PathBuf,
    socket: UnixDatagram,
    listener: Option<JoinHandle<()>>,
    _directory: File,
    _lock: File,
}

fn private(path: &Path) -> bool {
    path.is_absolute()
        && path.symlink_metadata().is_ok_and(|m| {
            m.is_dir()
                && m.uid() == rustix::process::geteuid().as_raw()
                && m.mode() & 0o777 == 0o700
        })
}

fn lock_file(dir: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(dir.join(".dittors.lock"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

pub(crate) fn running(dir: &Path) -> io::Result<bool> {
    if !dir.join(".dittors.lock").try_exists()? {
        return Ok(false);
    }
    match lock_file(dir)?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

// Linux resolves the pathname at bind/send time. Avoid sockaddr_un's length limit
// for deeply nested portable profiles without publishing a socket in a shared directory.
fn endpoint(parent: &File, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}/{name}", parent.as_raw_fd()))
}

fn wake(mut lock: File, name: &str, toggle: bool) -> io::Result<()> {
    let sender = UnixDatagram::unbound()?;
    sender.set_write_timeout(Some(Duration::from_millis(200)))?;
    for _ in 0..60 {
        let mut dir = Vec::new();
        lock.rewind()?;
        (&lock).take(4096).read_to_end(&mut dir)?;
        let dir = Path::new(std::ffi::OsStr::from_bytes(&dir));
        if private(dir)
            && let Ok(parent) = File::open(dir)
            && sender
                .send_to(
                    &[if toggle { TOGGLE } else { SHOW }],
                    endpoint(&parent, name),
                )
                .is_ok()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(ErrorKind::ConnectionRefused.into())
}

fn runtime_dir(directory: &Path, runtime: Option<PathBuf>) -> io::Result<PathBuf> {
    let parent = runtime
        .filter(|p| private(p) && rustix::fs::access(p, rustix::fs::Access::WRITE_OK).is_ok())
        .unwrap_or_else(|| directory.join(".ipc"));
    if !parent.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&parent)?;
    }
    if !private(&parent) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(parent)
}

fn remove_socket(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(path),
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub(crate) fn acquire(directory: &Path, toggle: bool) -> Result<InstanceResult<Instance>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let directory = directory.canonicalize()?;
    let hash = blake3::hash(directory.as_os_str().as_bytes()).to_hex();
    let name = format!("dittors-{}.sock", &hash[..32]);
    let mut lock = lock_file(&directory)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            wake(lock, &name, toggle)?;
            return Ok(InstanceResult::WokeExisting);
        }
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let parent = runtime_dir(
        &directory,
        env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
    )?;
    let dir = File::open(&parent)?;
    let path = endpoint(&dir, &name);
    remove_socket(&path)?;
    let socket = UnixDatagram::bind(&path)?;
    lock.set_len(0)?;
    lock.write_all(parent.as_os_str().as_bytes())?;
    Ok(InstanceResult::Primary(Instance {
        path,
        socket,
        listener: None,
        _directory: dir,
        _lock: lock,
    }))
}

impl Instance {
    pub(super) fn listen(&mut self, tx: Sender<Event>) -> Result<()> {
        let socket = self.socket.try_clone()?;
        self.listener = Some(thread::Builder::new().name("profile-wake".into()).spawn(
            move || {
                let mut data = [0; 2];
                while let Ok(n) = socket.recv(&mut data) {
                    let event = match &data[..n] {
                        [SHOW] => Event::Wake(Target::snapshot()),
                        [TOGGLE] => Event::TrayToggle {
                            target: Target::snapshot(),
                            shell_press: None,
                        },
                        [] => break,
                        _ => continue,
                    };
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            },
        )?);
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(thread) = self.listener.take() {
            let _ = self.socket.shutdown(std::net::Shutdown::Read);
            let _ = thread.join();
        }
        let _ = remove_socket(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn private_fallback_and_stale_socket_cleanup_preserve_regular_files() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let public = profile.path().join("public");
        fs::create_dir(&public)?;
        fs::set_permissions(&public, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        let fallback = runtime_dir(profile.path(), Some(public))?;
        assert_eq!(fallback, profile.path().join(".ipc"));
        assert!(private(&fallback));
        assert_eq!(runtime_dir(profile.path(), None)?, fallback);
        let path = fallback.join("test.sock");
        fs::write(&path, "keep")?;
        assert_eq!(
            remove_socket(&path).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        fs::hard_link(&path, profile.path().join(".dittors.lock"))?;
        assert_eq!(
            lock_file(profile.path()).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read(&path)?, b"keep");
        Ok(())
    }

    #[test]
    fn canonical_profile_lock_wake_toggle_and_release() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("a".repeat(145));
        let InstanceResult::Primary(mut instance) = acquire(&path, false)? else {
            panic!()
        };
        assert!(running(&path)?);
        let alias = dir.path().join("ALIAS");
        symlink(&path, &alias)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let relative = env::current_dir()?
            .components()
            .skip(1)
            .fold(PathBuf::new(), |p, _| p.join(".."))
            .join(alias.strip_prefix("/").unwrap());
        assert!(relative.is_relative());
        assert!(matches!(
            acquire(&relative, false)?,
            InstanceResult::WokeExisting
        ));
        instance.listen(tx)?;
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(Event::Wake(_))
        ));
        assert!(matches!(
            acquire(&path, true)?,
            InstanceResult::WokeExisting
        ));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Ok(Event::TrayToggle { .. })
        ));
        assert!(matches!(
            acquire(&dir.path().join("alias"), false)?,
            InstanceResult::Primary(_)
        ));
        drop(instance);
        assert!(!running(&path)?);
        assert!(matches!(acquire(&path, false)?, InstanceResult::Primary(_)));
        Ok(())
    }
}
