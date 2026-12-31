use std::{
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use image::GrayImage;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_setfl},
};
use zeroize::Zeroizing;

use super::{OUTPUT_LIMIT, model_failed, timeout, unavailable};
use crate::{Error, Result};

pub(super) fn run(
    command: &mut Command,
    tile: Option<GrayImage>,
    deadline: Instant,
) -> Result<String> {
    let mut child = command
        .stdin(if tile.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Error::Invalid(unavailable()))?;
    let result = transfer(&mut child, tile.as_ref(), deadline);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result.map_err(|e| {
        Error::Invalid(if e.kind() == io::ErrorKind::TimedOut {
            timeout()
        } else {
            unavailable()
        })
    })
}

fn read_chunk(pipe: &mut impl Read, bytes: &mut Vec<u8>, max: usize) -> io::Result<bool> {
    let mut buf = [0; 16384];
    match pipe.read(&mut buf) {
        Ok(0) => return Ok(false),
        Ok(n) if bytes.len() + n <= max => bytes.extend_from_slice(&buf[..n]),
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
        Err(e) => return Err(e),
    }
    Ok(true)
}

// Pump all pipes without blocking. The deadline also covers a recognizer
// which never reads stdin, closes stdout early or writes more than a pipe buffer.
fn transfer(child: &mut Child, tile: Option<&GrayImage>, deadline: Instant) -> io::Result<String> {
    let mut input = child.stdin.take();
    let mut output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut errors = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
    fcntl_setfl(&output, OFlags::NONBLOCK)?;
    fcntl_setfl(&errors, OFlags::NONBLOCK)?;
    let mut pixels = &[][..];
    if let (Some(stdin), Some(tile)) = (&mut input, tile) {
        fcntl_setfl(&*stdin, OFlags::NONBLOCK)?;
        write!(stdin, "P5\n{} {}\n255\n", tile.width(), tile.height())?;
        pixels = tile.as_raw();
    }
    let mut text = Zeroizing::new(Vec::new());
    let mut diagnostics = Zeroizing::new(Vec::new());
    let (mut reading, mut stderr_open) = (true, true);
    while reading || stderr_open {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        let limit = Timespec::try_from(left).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut fds = Vec::with_capacity(3);
        if reading {
            fds.push(PollFd::new(&output, PollFlags::IN));
        }
        if stderr_open {
            fds.push(PollFd::new(&errors, PollFlags::IN));
        }
        if let Some(stdin) = &input {
            fds.push(PollFd::new(stdin, PollFlags::OUT));
        }
        match poll(&mut fds, Some(&limit)) {
            Err(rustix::io::Errno::INTR) => continue,
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            result => result?,
        };
        let mut ready = fds.iter().map(|fd| !fd.revents().is_empty());
        let stdout = reading && ready.next() == Some(true);
        let stderr = stderr_open && ready.next() == Some(true);
        let writable = ready.next() == Some(true);
        if stdout {
            reading = read_chunk(&mut output, &mut text, OUTPUT_LIMIT)?;
        }
        if stderr {
            stderr_open = read_chunk(&mut errors, &mut diagnostics, 32 * 1024)?;
        }
        if writable && let Some(stdin) = &mut input {
            let n = match stdin.write(pixels) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                result => result?,
            };
            pixels = &pixels[n..];
            if pixels.is_empty() {
                input = None;
            }
        }
    }
    if model_failed(&diagnostics) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if !pixels.is_empty() {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return std::str::from_utf8(&text)
                .map(|v| v.trim().to_owned())
                .map_err(|_| io::ErrorKind::InvalidData.into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err(io::ErrorKind::TimedOut.into())
}
