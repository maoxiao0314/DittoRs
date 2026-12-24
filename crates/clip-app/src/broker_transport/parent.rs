//! Establish a private, PID-checked transport before handing over any credentials.
use clip_store::vault::ipc::Stream;
use std::{
    io,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use clip_win32::broker::Endpoint;

#[cfg(unix)]
struct Endpoint {
    path: std::path::PathBuf,
    listener: std::os::unix::net::UnixListener,
    _dir: tempfile::TempDir,
}

#[cfg(unix)]
impl Endpoint {
    fn bind() -> io::Result<Self> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::Builder::new()
            .prefix("dtr-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let path = dir.path().join("v");
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            path,
            listener,
            _dir: dir,
        })
    }

    fn accept(&self, expected: u32) -> io::Result<Option<Stream>> {
        match self.listener.accept() {
            Ok((stream, _)) => {
                #[cfg(target_os = "linux")]
                clip_linux::broker::verify_peer(&stream, expected)?;
                #[cfg(target_os = "macos")]
                clip_macos::broker::verify_peer(&stream, expected)?;
                stream.set_nonblocking(false)?;
                Ok(Some(stream))
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn accept(endpoint: &Endpoint, child: &mut Child) -> io::Result<Stream> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if child.try_wait()?.is_some() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if let Some(stream) = endpoint.accept(child.id())? {
            return Ok(stream);
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err(io::ErrorKind::TimedOut.into())
}

pub fn spawn(binary: &Path, dir: &Path) -> io::Result<(Child, Stream)> {
    let endpoint = Endpoint::bind()?;
    let mut command = Command::new(binary);
    // Keep glibc from mapping a new arena per thread against the broker's memlock limit.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    command.env("MALLOC_ARENA_MAX", "1");
    let mut child = command
        .arg("--vault-broker")
        .arg(&endpoint.path)
        .arg(std::process::id().to_string())
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()?;
    match accept(&endpoint, &mut child) {
        Ok(stream) => Ok((child, stream)),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

#[cfg(all(unix, test))]
#[test]
fn private_socket_rejects_an_unexpected_process() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let endpoint = Endpoint::bind()?;
    for path in [endpoint.path.as_path(), endpoint._dir.path()] {
        assert_eq!(path.metadata()?.permissions().mode() & 0o777, 0o700);
    }
    let _peer = Stream::connect(&endpoint.path)?;
    assert_eq!(
        endpoint.accept(0).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    Ok(())
}
