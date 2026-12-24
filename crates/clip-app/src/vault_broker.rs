//! One authenticated connection and one unlock per broker lifetime.
use std::{
    io,
    path::Path,
    sync::mpsc::{self, Sender},
    thread,
    time::{Duration, Instant},
};

use clip_store::vault::{
    Vault, VaultError,
    ipc::{Header, Op, Stream},
    worker::{self, Command, Update},
};
use zeroize::Zeroizing;

use crate::broker_transport;

pub fn start(
    dir: &Path,
    emit: impl Fn(Update) + Send + 'static,
    ttl: Duration,
    timeout: Duration,
) -> io::Result<(Sender<Command>, thread::JoinHandle<()>)> {
    worker::start_supervised(dir, emit, ttl, timeout, broker_transport::spawn)
}

fn status(error: VaultError) -> u8 {
    match error {
        VaultError::Locked => 1,
        VaultError::Authentication(_) => 2,
        VaultError::InvalidInput => 3,
        _ => 4,
    }
}

fn authenticate(dir: &Path, request: Header, password: &[u8]) -> Result<Vault, VaultError> {
    if request.status != 0 || request.id != 0 || request.timeout_ms == 0 || password.is_empty() {
        return Err(VaultError::InvalidInput);
    }
    let timeout = Duration::from_millis(request.timeout_ms);
    match request.op {
        Op::Create => Vault::create(dir, password, timeout),
        Op::Unlock => {
            let mut vault = Vault::open(dir)?;
            vault.unlock(password, timeout)?;
            Ok(vault)
        }
        _ => Err(VaultError::InvalidInput),
    }
}

fn remaining(vault: &Vault) -> Duration {
    vault.deadline().map_or(Duration::ZERO, |deadline| {
        deadline.saturating_duration_since(Instant::now())
    })
}

fn handle(
    vault: &mut Vault,
    request: Header,
    data: &[u8],
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if request.status != 0 || !data.is_empty() {
        return Err(VaultError::InvalidInput);
    }
    match request.op {
        Op::Touch if request.id == 0 => vault.touch(Duration::from_millis(request.timeout_ms))?,
        Op::Read if request.timeout_ms == 0 => {
            return vault.with_entry(request.id, |bytes| Zeroizing::new(bytes.to_vec()));
        }
        Op::Revoke if request.id == 0 && request.timeout_ms == 0 => vault.lock(),
        _ => return Err(VaultError::InvalidInput),
    }
    Ok(Zeroizing::new(Vec::new()))
}

pub fn run() -> io::Result<()> {
    let (dir, mut stream) = broker_transport::connect()?;
    let (mut response, password) = Header::receive(&mut stream)?;
    let result = authenticate(&dir, response, &password);
    drop(password);
    let vault = match result {
        Ok(vault) => vault,
        Err(error) => {
            response.status = status(error);
            return response.send(stream, &[]);
        }
    };
    let degraded = vault.protect_session(broker_transport::protect).is_err();
    response.timeout_ms = remaining(&vault).as_millis() as u64;
    response.send(&mut stream, if degraded { &[1] } else { &[] })?;
    serve(vault, stream)
}

type Message = (Header, Zeroizing<Vec<u8>>);

fn serve(mut vault: Vault, mut stream: Stream) -> io::Result<()> {
    // The key owner never blocks on a partial frame or on a parent that stopped
    // reading. Returning from the broker entry point terminates its I/O thread.
    let (requests, incoming) = mpsc::sync_channel(0);
    let (outgoing, replies) = mpsc::sync_channel::<Message>(0);
    let transport = thread::Builder::new()
        .name("vault-ipc".into())
        .spawn(move || {
            while let Ok(request) = Header::receive(&mut stream) {
                if requests.send(request).is_err() {
                    break;
                }
                let Ok((reply, body)) = replies.recv() else {
                    break;
                };
                reply.send(&mut stream, &body)?;
                if reply.op == Op::Revoke || reply.status != 0 {
                    break;
                }
            }
            Ok(())
        })?;
    loop {
        let wait = remaining(&vault);
        if wait.is_zero() {
            return Ok(());
        }
        let Ok((mut header, bytes)) = incoming.recv_timeout(wait) else {
            return Ok(());
        };
        let result = handle(&mut vault, header, &bytes);
        drop(bytes);
        let body = match result {
            Ok(data) => data,
            Err(error) => {
                vault.lock();
                header.status = status(error);
                Zeroizing::new(Vec::new())
            }
        };
        header.timeout_ms = remaining(&vault).as_millis() as u64;
        if outgoing.send((header, body)).is_err() || header.status != 0 || header.op == Op::Revoke {
            return transport
                .join()
                .map_err(|_| io::Error::other("broker I/O stopped"))?;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn incomplete_request_cannot_keep_session_alive() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let vault = Vault::create(dir.path(), b"test", Duration::from_millis(250))?;
        let (mut parent, child) = Stream::pair()?;
        parent.write_all(b"DTV2")?;
        let (done, result) = mpsc::channel();
        let server = thread::spawn(move || done.send(serve(vault, child)));
        result.recv_timeout(Duration::from_secs(4))??;
        drop(parent);
        server.join().unwrap()?;
        Ok(())
    }
}
