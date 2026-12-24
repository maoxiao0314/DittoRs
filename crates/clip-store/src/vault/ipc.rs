//! Local broker wire format. All frames are exactly 4096 bytes, little endian.
//! No password, key or plaintext is passed via arguments or the environment.
use super::{Result, VaultError};
use std::{
    io::{self, Read, Write},
    path::Path,
    process::Child,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[cfg(unix)]
pub type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
pub type Stream = std::fs::File;

pub const FRAME_SIZE: usize = 4096;
const HEADER: usize = 32;
pub const LIMIT: usize = 64 << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Op {
    Unlock = 1,
    Touch,
    Read,
    Revoke,
    Seal,
    Ids,
    Create,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub op: Op,
    pub status: u8,
    pub id: i64,
    pub timeout_ms: u64,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid vault frame")
}

impl Header {
    pub fn request(op: Op) -> Self {
        Self {
            op,
            status: 0,
            id: 0,
            timeout_ms: 0,
        }
    }

    pub fn send(self, mut writer: impl Write, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > LIMIT {
            return Err(invalid());
        }
        let mut frame = Zeroizing::new([0u8; FRAME_SIZE]);
        frame[..4].copy_from_slice(b"DTV2");
        frame[4] = self.op as u8;
        frame[5] = self.status;
        frame[8..12].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        frame[16..24].copy_from_slice(&self.id.to_le_bytes());
        frame[24..32].copy_from_slice(&self.timeout_ms.to_le_bytes());
        let mut pos = 0;
        loop {
            frame[12..16].copy_from_slice(&(pos as u32).to_le_bytes());
            let n = (bytes.len() - pos).min(FRAME_SIZE - HEADER);
            frame[HEADER..HEADER + n].copy_from_slice(&bytes[pos..pos + n]);
            frame[HEADER + n..].fill(0);
            writer.write_all(&frame[..])?;
            pos += n;
            if pos == bytes.len() {
                return writer.flush();
            }
        }
    }

    pub fn receive(mut reader: impl Read) -> io::Result<(Self, Zeroizing<Vec<u8>>)> {
        let mut frame = Zeroizing::new([0u8; FRAME_SIZE]);
        reader.read_exact(&mut frame[..])?;
        if &frame[..4] != b"DTV2" || frame[6..8] != [0, 0] {
            return Err(invalid());
        }
        let op = match frame[4] {
            1 => Op::Unlock,
            2 => Op::Touch,
            3 => Op::Read,
            4 => Op::Revoke,
            5 => Op::Seal,
            6 => Op::Ids,
            7 => Op::Create,
            _ => return Err(invalid()),
        };
        let meta = Self {
            op,
            status: frame[5],
            id: i64::from_le_bytes(frame[16..24].try_into().map_err(|_| invalid())?),
            timeout_ms: u64::from_le_bytes(frame[24..32].try_into().map_err(|_| invalid())?),
        };
        let total = u32::from_le_bytes(frame[8..12].try_into().map_err(|_| invalid())?) as usize;
        if total > LIMIT {
            return Err(invalid());
        }
        let mut signature = [0; HEADER];
        signature.copy_from_slice(&frame[..HEADER]);
        let mut bytes = Zeroizing::new(Vec::new());
        bytes.try_reserve_exact(total).map_err(io::Error::other)?;
        loop {
            signature[12..16].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
            let n = (total - bytes.len()).min(FRAME_SIZE - HEADER);
            if frame[..HEADER] != signature || frame[HEADER + n..].iter().any(|b| *b != 0) {
                return Err(invalid());
            }
            bytes.extend_from_slice(&frame[HEADER..HEADER + n]);
            if bytes.len() == total {
                return Ok((meta, bytes));
            }
            reader.read_exact(&mut frame[..])?;
        }
    }
}

/// Opens a peer-authenticated channel to a new, single-session broker.
pub type Spawn = fn(&Path) -> io::Result<(Child, Stream)>;

pub(super) struct Process(Mutex<Option<Child>>);

impl Process {
    pub fn running(&self) -> bool {
        self.0.lock().is_ok_and(|mut slot| {
            slot.as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
        })
    }
}

pub(super) struct Client {
    stream: Option<Stream>,
    pub process: Arc<Process>,
    pub deadline: Instant,
}

impl Client {
    pub fn unlock(
        spawn: Spawn,
        dir: &Path,
        create: bool,
        password: Zeroizing<String>,
        ttl: Duration,
    ) -> Result<(Self, bool)> {
        let (child, stream) = spawn(dir)?;
        let mut client = Self {
            stream: Some(stream),
            process: Arc::new(Process(Mutex::new(Some(child)))),
            deadline: Instant::now(),
        };
        let op = if create { Op::Create } else { Op::Unlock };
        let reply = client.request(op, 0, ttl, Some(password))?;
        let degraded = match reply.as_slice() {
            [] => false,
            [1] => true,
            _ => return Err(invalid().into()),
        };
        // Start the idle period after authentication. The KDF can take longer
        // than a short timeout, and client deadlines always err on the early side.
        client.touch(ttl)?;
        Ok((client, degraded))
    }

    fn request(
        &mut self,
        op: Op,
        id: i64,
        ttl: Duration,
        password: Option<Zeroizing<String>>,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let sent = Instant::now();
        let stream = self.stream.as_mut().ok_or(VaultError::Locked)?;
        let timeout_ms = ttl
            .as_millis()
            .try_into()
            .map_err(|_| VaultError::InvalidInput)?;
        Header {
            op,
            status: 0,
            id,
            timeout_ms,
        }
        .send(
            &mut *stream,
            password.as_ref().map_or(&[][..], |s| s.as_bytes()),
        )?;
        // The parent no longer needs the password during key derivation.
        drop(password);
        let (reply, data) = Header::receive(stream)?;
        if reply.op != op || reply.id != id {
            return Err(invalid().into());
        }
        match reply.status {
            0 => {}
            1 => return Err(VaultError::Locked),
            2 => return Err(VaultError::Authentication(chacha20poly1305::Error)),
            3 => return Err(VaultError::InvalidInput),
            _ => return Err(invalid().into()),
        }
        // No reply can extend the local permit by its transport latency.
        // Reading alone never refreshes a session.
        if reply.timeout_ms == 0 || (op != Op::Read && reply.timeout_ms > timeout_ms) {
            return Err(VaultError::Locked);
        }
        let until = sent
            .checked_add(Duration::from_millis(reply.timeout_ms))
            .ok_or(VaultError::InvalidInput)?;
        self.deadline = if op == Op::Read {
            self.deadline.min(until)
        } else {
            until
        };
        if matches!(op, Op::Touch | Op::Read) && self.deadline <= Instant::now() {
            return Err(VaultError::Locked);
        }
        Ok(data)
    }

    pub fn touch(&mut self, ttl: Duration) -> Result<()> {
        if !self.request(Op::Touch, 0, ttl, None)?.is_empty() {
            return Err(invalid().into());
        }
        Ok(())
    }

    pub fn read(&mut self, id: i64) -> Result<Zeroizing<String>> {
        let mut bytes = self.request(Op::Read, id, Duration::ZERO, None)?;
        String::from_utf8(std::mem::take(&mut *bytes))
            .map(Zeroizing::new)
            .map_err(|error| {
                *bytes = error.into_bytes();
                VaultError::InvalidInput
            })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // EOF revokes the child. Reap only on the worker, outside the mutex:
        // a concurrent permit check must never wait for a process to exit.
        drop(self.stream.take());
        let Some(mut child) = self
            .process
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(250) {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip_uses_constant_sized_zero_padded_chunks() -> io::Result<()> {
        let header = Header {
            op: Op::Read,
            status: 0,
            id: i64::MAX,
            timeout_ms: 123,
        };
        let chunk = FRAME_SIZE - HEADER;
        for len in [0, 1, chunk - 1, chunk, chunk + 1, chunk * 4 + 9] {
            let data = vec![0x5a; len];
            let mut wire = Vec::new();
            header.send(&mut wire, &data)?;
            assert_eq!(wire.len(), len.div_ceil(chunk).max(1) * FRAME_SIZE);
            let (received, bytes) = Header::receive(wire.as_slice())?;
            assert_eq!(received, header);
            assert_eq!(*bytes, data);
        }
        Ok(())
    }

    #[test]
    fn reject_truncation_overflow_spliced_chunks_and_nonzero_padding() -> io::Result<()> {
        let mut wire = Vec::new();
        Header::request(Op::Unlock).send(&mut wire, &[0xaa; FRAME_SIZE])?;
        for at in [
            0,
            4,
            6,
            12,
            FRAME_SIZE + 4,
            FRAME_SIZE + 8,
            FRAME_SIZE + 12,
            FRAME_SIZE + 16,
            FRAME_SIZE + 24,
            wire.len() - 1,
        ] {
            wire[at] ^= 0xff;
            assert!(Header::receive(wire.as_slice()).is_err(), "at {at}");
            wire[at] ^= 0xff;
        }
        assert!(Header::receive(&wire[..wire.len() - 1]).is_err());
        wire[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Header::receive(wire.as_slice()).is_err());
        Ok(())
    }
}

#[cfg(test)]
#[path = "ipc_fuzz_tests.rs"]
mod fuzz_tests;
