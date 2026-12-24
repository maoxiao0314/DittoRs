mod parent;

#[cfg(target_os = "linux")]
use clip_linux::broker;
#[cfg(target_os = "macos")]
use clip_macos::broker;
use clip_store::vault::{KeySlot, ipc::Stream};
#[cfg(windows)]
use clip_win32::broker;
use std::{
    env, io,
    path::{Path, PathBuf},
    process::Child,
    sync::atomic::{AtomicBool, Ordering},
};

static DEGRADED: AtomicBool = AtomicBool::new(false);

pub fn spawn(dir: &Path) -> io::Result<(Child, Stream)> {
    parent::spawn(&env::current_exe()?, dir)
}

pub fn connect() -> io::Result<(PathBuf, Stream)> {
    if let Err(error) = broker::harden() {
        DEGRADED.store(true, Ordering::Release);
        eprintln!("Vault broker OS protection reduced: {error}");
    }
    let mut args = env::args_os().skip(2);
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let path = PathBuf::from(args.next().ok_or_else(invalid)?);
    let pid = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .ok_or_else(invalid)?;
    let dir = PathBuf::from(args.next().ok_or_else(invalid)?);
    if args.next().is_some() {
        return Err(invalid());
    }
    #[cfg(windows)]
    let stream = broker::connect(&path, pid)?;
    #[cfg(unix)]
    let stream = {
        let stream = Stream::connect(path)?;
        broker::verify_peer(&stream, pid)?;
        stream
    };
    Ok((dir, stream))
}

pub fn protect(key: &KeySlot) -> io::Result<()> {
    broker::protect(key)
        .inspect_err(|error| eprintln!("Vault broker page lock failed: {error}"))?;
    if DEGRADED.load(Ordering::Acquire) {
        return Err(io::Error::other("vault broker OS protection reduced"));
    }
    Ok(())
}
