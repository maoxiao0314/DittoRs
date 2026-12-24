//! The lock belongs to the profile even when different launchers have different runtime directories.
use std::{
    env,
    fs::{self, File, TryLockError},
    io::{self, ErrorKind, Read, Seek, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
        net::{UnixDatagram, UnixStream},
    },
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    thread::{self, JoinHandle},
    time::Duration,
};

use rustix::event::{PollFd, PollFlags, poll};

use crate::{Desktop, Event, Foreground, InstanceResult, Result};

const SHOW: u8 = 1;
const TOGGLE: u8 = 2;

pub struct Instance {
    path: PathBuf,
    socket: UnixDatagram,
    listener: Option<(UnixStream, JoinHandle<()>)>,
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

pub fn running(dir: &Path) -> io::Result<bool> {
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
#[cfg(target_os = "linux")]
fn endpoint(parent: &File, _dir: &Path, name: &str) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}/{name}", parent.as_raw_fd()))
}

#[cfg(target_os = "macos")]
fn endpoint(_parent: &File, dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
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
                    endpoint(&parent, dir, name),
                )
                .is_ok()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(ErrorKind::ConnectionRefused.into())
}

// Darwin has no /proc/self/fd and only 104 bytes in sun_path. Keep sockets
// independent of the length of Application Support and portable profile paths.
#[cfg(target_os = "macos")]
fn ipc_dir(_: &Path) -> PathBuf {
    PathBuf::from("/tmp").join(format!("dittors-{}", rustix::process::geteuid().as_raw()))
}

#[cfg(target_os = "linux")]
fn ipc_dir(directory: &Path) -> PathBuf {
    directory.join(".ipc")
}

fn runtime_dir(directory: &Path, runtime: Option<PathBuf>) -> io::Result<PathBuf> {
    let parent = runtime
        .filter(|p| private(p) && rustix::fs::access(p, rustix::fs::Access::WRITE_OK).is_ok())
        .unwrap_or_else(|| ipc_dir(directory));
    if let Err(err) = fs::DirBuilder::new().mode(0o700).create(&parent)
        && err.kind() != ErrorKind::AlreadyExists
    {
        return Err(err);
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

pub fn acquire(directory: &Path, toggle: bool) -> Result<InstanceResult<Instance>> {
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
    let runtime = if cfg!(target_os = "linux") {
        env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
    } else {
        None
    };
    let parent = runtime_dir(&directory, runtime)?;
    let dir = File::open(&parent)?;
    let path = endpoint(&dir, &parent, &name);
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
    pub fn listen<H: Desktop + 'static>(&mut self, tx: Sender<Event<H>>) -> Result<()> {
        self.listen_with(move |toggle| {
            let target = H::Target::snapshot();
            let event = if toggle {
                Event::TrayToggle {
                    target,
                    shell_press: None,
                }
            } else {
                Event::Wake(target)
            };
            tx.send(event).is_ok()
        })
    }

    fn listen_with(&mut self, send: impl Fn(bool) -> bool + Send + 'static) -> Result<()> {
        if self.listener.is_some() {
            return Err(crate::Error::Busy);
        }
        let socket = self.socket.try_clone()?;
        // Closing a private stream wakes poll even if the socket path has been unlinked.
        let (stop, cancelled) = UnixStream::pair()?;
        let thread = thread::Builder::new()
            .name("profile-wake".into())
            .spawn(move || {
                let mut data = [0; 2];
                loop {
                    let mut fds = [
                        PollFd::new(&socket, PollFlags::IN),
                        PollFd::new(&cancelled, PollFlags::IN),
                    ];
                    match poll(&mut fds, None) {
                        Err(rustix::io::Errno::INTR) => continue,
                        Ok(_)
                            if fds[1].revents().is_empty()
                                && fds[0].revents().contains(PollFlags::IN) => {}
                        _ => break,
                    }
                    let Ok(n) = socket.recv(&mut data) else { break };
                    let toggle = match &data[..n] {
                        [SHOW] => false,
                        [TOGGLE] => true,
                        _ => continue,
                    };
                    if !send(toggle) {
                        break;
                    }
                }
            })?;
        self.listener = Some((stop, thread));
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.listener.take() {
            drop(stop);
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
        assert_eq!(fallback, ipc_dir(profile.path()));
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
        instance.listen_with(move |toggle| tx.send(toggle).is_ok())?;
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(false)));
        assert!(matches!(
            acquire(&path, true)?,
            InstanceResult::WokeExisting
        ));
        assert!(matches!(rx.recv_timeout(Duration::from_secs(2)), Ok(true)));
        assert!(matches!(
            acquire(
                &dir.path().join(if cfg!(target_os = "macos") {
                    "second"
                } else {
                    "alias"
                }),
                false
            )?,
            InstanceResult::Primary(_)
        ));
        fs::remove_file(&instance.path)?;
        drop(instance);
        assert!(!running(&path)?);
        assert!(matches!(acquire(&path, false)?, InstanceResult::Primary(_)));
        Ok(())
    }
}
