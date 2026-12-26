//! Workers never acquire the profile or re-run restore actions. Only a live,
//! verified owner can supply the two pipes and acknowledge the worker PID.
use std::{
    env,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

use super::Link;
use crate::{
    Paths,
    broker_transport::{
        connect_peer,
        parent::{Endpoint, accept},
    },
};

const HELLO: &[u8; 8] = b"DTRUI001";

pub(crate) fn spawn(paths: &Paths) -> io::Result<(Child, super::transport::Streams)> {
    // Synchronous Windows pipe handles serialize reads and writes. Give each
    // direction an independent handle, also on Unix for identical EOF semantics.
    let down = Endpoint::bind()?;
    let up = Endpoint::bind()?;
    let mut child = Command::new(env::current_exe()?)
        .arg("--ui-worker")
        .arg(&down.path)
        .arg(&up.path)
        .arg(std::process::id().to_string())
        .arg(&paths.root)
        .arg(&paths.current)
        .arg(match (paths.explicit.is_some(), paths.daemon) {
            (true, true) => "explicit:daemon",
            (true, false) => "explicit:normal",
            (false, true) => "default:daemon",
            (false, false) => "default:normal",
        })
        // Child owns the only writer until the worker exits. Its stdin is
        // a private lifetime signal, independent of the two data channels.
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let mut connect = || {
        let mut writer = accept(&down, &mut child)?;
        let reader = accept(&up, &mut child)?;
        writer.write_all(HELLO)?;
        Ok(super::transport::Streams { reader, writer })
    };
    match connect() {
        Ok(link) => Ok((child, link)),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

pub(crate) fn connect() -> io::Result<(Paths, Link)> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    let mut args = env::args_os().skip(2);
    let down = PathBuf::from(args.next().ok_or_else(invalid)?);
    let up = PathBuf::from(args.next().ok_or_else(invalid)?);
    let pid = args
        .next()
        .and_then(|s| s.to_str()?.parse::<u32>().ok())
        .filter(|&id| id != 0 && id != std::process::id())
        .ok_or_else(invalid)?;
    let root = PathBuf::from(args.next().ok_or_else(invalid)?);
    let current = PathBuf::from(args.next().ok_or_else(invalid)?);
    let (explicit, daemon) = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("explicit:daemon") | Some("explicit") => (Some(root.clone()), true),
        Some("explicit:normal") => (Some(root.clone()), false),
        Some("default:daemon") | Some("default") => (None, true),
        Some("default:normal") => (None, false),
        _ => return Err(invalid()),
    };
    if args.next().is_some() || down == up || !root.is_absolute() {
        return Err(invalid());
    }

    let mut reader = connect_peer(&down, pid)?;
    let writer = connect_peer(&up, pid)?;
    let mut hello = [0; HELLO.len()];
    reader.read_exact(&mut hello)?;
    if &hello != HELLO || clip_store::profile::active(&root).map_err(io::Error::other)? != current {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Peer credentials and the profile have already been checked. Losing
    // the owner revokes the UI even when an IPC consumer is backpressured.
    std::thread::Builder::new()
        .name("ui-owner".into())
        .spawn(|| {
            let _ = io::stdin().read_exact(&mut [0]);
            std::process::exit(1);
        })?;
    let paths = Paths {
        root,
        current,
        explicit,
        daemon,
        owner_pid: pid,
        #[cfg(unix)]
        show: None,
    };
    Ok((paths, Link::open(reader, writer, true)?))
}
