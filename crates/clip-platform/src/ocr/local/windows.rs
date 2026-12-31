use std::os::windows::process::CommandExt;
use std::{
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use image::GrayImage;
use zeroize::Zeroizing;

use super::{OUTPUT_LIMIT, model_failed, timeout, unavailable};
use crate::{Error, Result};

pub(super) fn run(
    command: &mut Command,
    tile: Option<GrayImage>,
    deadline: Instant,
) -> Result<String> {
    if Instant::now() >= deadline {
        return Err(Error::Invalid(timeout()));
    }
    let mut child = command
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(if tile.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Error::Invalid(unavailable()))?;
    thread::scope(|scope| {
        let result = transfer(scope, &mut child, tile, deadline);
        // Stop the process before joining a writer blocked on a full pipe.
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    })
    .map_err(|e| {
        Error::Invalid(if e.kind() == io::ErrorKind::TimedOut {
            timeout()
        } else {
            unavailable()
        })
    })
}

fn read(pipe: impl Read, limit: usize) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    pipe.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

// Windows child pipes are synchronous. Let all three make progress independently
// so a diagnostic emitted before the image is consumed cannot deadlock the worker.
fn transfer<'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    child: &mut Child,
    tile: Option<GrayImage>,
    deadline: Instant,
) -> io::Result<String> {
    let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let stderr = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut jobs = Vec::with_capacity(3);
    jobs.push(
        thread::Builder::new().spawn_scoped(scope, move || read(stdout, OUTPUT_LIMIT).map(Some))?,
    );
    jobs.push(thread::Builder::new().spawn_scoped(scope, move || {
        if model_failed(&read(stderr, 32 * 1024)?) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(None)
    })?);
    if let Some(image) = tile {
        let mut stdin = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        jobs.push(thread::Builder::new().spawn_scoped(scope, move || {
            write!(stdin, "P5\n{} {}\n255\n", image.width(), image.height())?;
            stdin.write_all(image.as_raw())?;
            Ok(None)
        })?);
    }
    let mut text = None;
    while Instant::now() < deadline {
        while let Some(i) = jobs.iter().position(thread::ScopedJoinHandle::is_finished) {
            if let Some(bytes) = jobs
                .swap_remove(i)
                .join()
                .map_err(|_| io::ErrorKind::Other)??
            {
                text = Some(bytes);
            }
        }
        if jobs.is_empty()
            && let Some(status) = child.try_wait()?
        {
            if !status.success() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return std::str::from_utf8(&text.ok_or(io::ErrorKind::BrokenPipe)?)
                .map(|s| s.trim().to_owned())
                .map_err(|_| io::ErrorKind::InvalidData.into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODE: &str = "DITTORS_TEST_OCR_PIPE_CHILD";

    #[test]
    fn pipe_child() {
        let Ok(mode) = std::env::var(MODE) else {
            return;
        };
        match mode.as_str() {
            "duplex" => {
                io::stderr().write_all(&[b'a'; 24 * 1024]).unwrap();
                io::stdout().write_all(&[b'b'; 128 * 1024]).unwrap();
                let mut bytes = Vec::new();
                io::stdin().read_to_end(&mut bytes).unwrap();
                let pixels = bytes.strip_prefix(b"P5\n1024 1024\n255\n").unwrap();
                assert_eq!(pixels.len(), 1024 * 1024);
                assert!(pixels.iter().all(|&p| p == 0));
                println!("Synthetic 识别");
            }
            "oversize" => io::stdout()
                .write_all(&vec![b'x'; OUTPUT_LIMIT + 1])
                .unwrap(),
            "diagnostics" => io::stderr().write_all(&[b'x'; 32 * 1024 + 1]).unwrap(),
            "invalid" => io::stdout().write_all(&[0xff]).unwrap(),
            "exit" => std::process::exit(1),
            "partial" => {
                eprintln!("Failed loading language 'private-synthetic-name'");
                println!("partial text");
            }
            "stall" => thread::sleep(Duration::from_secs(30)),
            _ => unreachable!(),
        }
    }

    fn child(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "ocr::local::pipe::tests::pipe_child",
                "--nocapture",
            ])
            .env(MODE, mode);
        command
    }

    #[test]
    fn duplex_binary_input_and_bounded_private_output() -> Result<()> {
        let deadline = || Instant::now() + Duration::from_secs(15);
        let text = run(
            &mut child("duplex"),
            Some(GrayImage::new(1024, 1024)),
            deadline(),
        )?;
        assert!(text.contains("Synthetic 识别"));
        for mode in ["partial", "oversize", "diagnostics", "invalid", "exit"] {
            assert!(
                matches!(run(&mut child(mode), None, deadline()), Err(Error::Invalid(s)) if s == unavailable())
            );
        }
        Ok(())
    }

    #[test]
    fn full_stdin_cannot_block_timeout() {
        let start = Instant::now();
        let result = run(
            &mut child("stall"),
            Some(GrayImage::new(1024, 1024)),
            start + Duration::from_millis(250),
        );
        assert!(matches!(result, Err(Error::Invalid(s)) if s == timeout()));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
