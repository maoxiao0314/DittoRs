//! Linux policy for the local vault subprocess.
use rustix::{mm, net::sockopt, process};
use std::{io, os::unix::net::UnixStream};

pub fn verify_peer(stream: &UnixStream, expected: u32) -> io::Result<()> {
    let peer = sockopt::socket_peercred(stream)?;
    if peer.uid != process::geteuid() || peer.pid.as_raw_pid() as u32 != expected {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub fn harden() -> io::Result<()> {
    let dump = process::set_dumpable_behavior(process::DumpableBehavior::NotDumpable);
    let pages = mm::mlockall(mm::MlockAllFlags::CURRENT);
    dump.and(pages).map_err(Into::into)
}

pub fn protect<T>(_slot: &T) -> io::Result<()> {
    // Re-lock after derivation so that mappings added since startup include the key.
    // MCL_FUTURE would turn later allocation failures into process termination.
    mm::mlockall(mm::MlockAllFlags::CURRENT).map_err(Into::into)
}
