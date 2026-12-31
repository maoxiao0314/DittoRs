//! Optional, local Tesseract. Only the OCR worker passes images to this process.
use std::{
    borrow::Borrow,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

use clip_platform::{Error, OcrEngine, Result, ocr};
use image::{GrayImage, RgbaImage};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{Access, OFlags, access, fcntl_setfl},
};
use zeroize::Zeroizing;

clip_core::messages! {
    unavailable => "Could not run Tesseract. Check the installed language data.", "无法运行 Tesseract，请检查已安装的语言包。";
    timeout => "Tesseract timed out.", "Tesseract 识别超时。";
}

const OUTPUT_LIMIT: usize = 1024 * 1024;
const LANGUAGES: [(&str, &str); 3] = [
    ("zh-Hans-CN", "chi_sim"),
    ("zh-Hant-TW", "chi_tra"),
    ("en-US", "eng"),
];

// Don't search PATH: the executable receives raw clipboard pixels.
static PROGRAM: LazyLock<Option<&Path>> = LazyLock::new(|| {
    [
        "/usr/bin/tesseract",
        "/usr/local/bin/tesseract",
        "/home/linuxbrew/.linuxbrew/bin/tesseract",
    ]
    .into_iter()
    .map(Path::new)
    .find(|p| usable(p))
});

fn usable(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| {
        m.is_file()
            && (m.uid() == 0 || m.uid() == rustix::process::geteuid().as_raw())
            && m.mode() & 0o022 == 0
            && access(path, Access::EXEC_OK).is_ok()
    })
}

pub(super) fn available() -> bool {
    PROGRAM.is_some()
}

fn supported(list: &str) -> Vec<String> {
    LANGUAGES
        .iter()
        .filter(|(_, code)| list.lines().any(|line| line.trim() == *code))
        .map(|(tag, _)| (*tag).to_owned())
        .collect()
}

pub(super) fn installed_languages() -> Result<Vec<String>> {
    let path = PROGRAM.ok_or(Error::Unsupported)?;
    let list = run(
        Command::new(path).arg("--list-langs"),
        None,
        Instant::now() + Duration::from_secs(5),
    )?;
    Ok(supported(&list))
}

fn model(tags: &[String], requested: &str) -> Result<String> {
    let first = clip_platform::select_ocr_language(tags, requested).ok_or(Error::Unsupported)?;
    let (_, code) = LANGUAGES
        .iter()
        .find(|(tag, _)| *tag == first)
        .ok_or(Error::Unsupported)?;
    if requested == "auto" && *code != "eng" && tags.iter().any(|tag| tag == "en-US") {
        return Ok(format!("{code}+eng"));
    }
    Ok((*code).to_owned())
}

pub struct Tesseract {
    model: String,
}

impl OcrEngine for Tesseract {
    type Image = RgbaImage;

    fn new() -> Result<Self> {
        Self::for_language("auto")
    }

    fn for_language(tag: &str) -> Result<Self> {
        Ok(Self {
            model: model(&installed_languages()?, tag)?,
        })
    }

    fn max_dimension(&self) -> u32 {
        ocr::MAX_EDGE
    }

    fn recognize(&mut self, pixels: impl Borrow<RgbaImage>) -> Result<String> {
        let program = PROGRAM.ok_or(Error::Unsupported)?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut remaining = OUTPUT_LIMIT;
        ocr::recognize_text(pixels, 4096, |tile| {
            let text = run(
                Command::new(program).env("OMP_THREAD_LIMIT", "1").args([
                    "stdin",
                    "stdout",
                    "-l",
                    &self.model,
                ]),
                Some(tile),
                deadline,
            )?;
            remaining = remaining
                .checked_sub(text.len())
                .ok_or(Error::Invalid(unavailable()))?;
            Ok(text)
        })
    }
}

fn run(command: &mut Command, tile: Option<GrayImage>, deadline: Instant) -> Result<String> {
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

// Tesseract can exit successfully after loading only part of a language pair.
// Keep diagnostics private and inspect the complete lines, even across pipe reads.
fn model_failed(diagnostics: &[u8]) -> bool {
    diagnostics.split(|&b| b == b'\n').any(|line| {
        line.starts_with(b"Failed loading language") || line.starts_with(b"Error opening data file")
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

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Luma, Rgba};

    #[test]
    fn missing_or_writable_program_is_not_an_ocr_backend() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("tesseract");
        assert!(!usable(&file));
        assert!(!usable(dir.path()));
        fs::write(&file, b"")?;
        for mode in [0o644, 0o775, 0o757] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode))?;
            assert!(!usable(&file));
        }
        assert!(usable(Path::new("/usr/bin/cat")));
        Ok(())
    }

    #[test]
    fn language_probe_filters_models_and_respects_explicit_choices() -> Result<()> {
        let tags = supported("List of languages (5):\neng\nosd\nchi_tra\nchi_sim\nfoo\n");
        assert_eq!(tags, ["zh-Hans-CN", "zh-Hant-TW", "en-US"]);
        assert_eq!(model(&tags, "auto")?, "chi_sim+eng");
        assert_eq!(model(&tags, "ZH-Hant-TW")?, "chi_tra");
        assert_eq!(model(&tags, "en-US")?, "eng");
        assert_eq!(model(&supported("eng"), "auto")?, "eng");
        assert_eq!(model(&supported("chi_tra"), "auto")?, "chi_tra");
        assert!(matches!(
            model(&supported("eng"), "zh-Hans-CN"),
            Err(Error::Unsupported)
        ));
        assert!(matches!(
            model(&supported("osd\nfoo"), "auto"),
            Err(Error::Unsupported)
        ));
        Ok(())
    }

    #[test]
    fn model_errors_reject_partial_text_without_rejecting_normal_diagnostics() {
        assert!(!model_failed(b"Estimating resolution as 224\n"));
        assert!(model_failed(
            b"Estimating resolution as 224\nFailed loading language 'chi_sim'\n"
        ));
        assert!(model_failed(b"Error opening data file name.traineddata\n"));
    }

    #[test]
    fn binary_pipes_handle_backpressure_and_bound_output() -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let frame = |width| GrayImage::from_pixel(width, 1024, Luma(*b"A"));
        let text = run(
            &mut Command::new("/usr/bin/cat"),
            Some(frame(256)),
            deadline,
        )?;
        let raster = text.strip_prefix("P5\n256 1024\n255\n").unwrap();
        assert_eq!(raster.len(), 256 * 1024);
        assert!(raster.bytes().all(|v| v == b'A'));
        assert!(
            run(
                &mut Command::new("/usr/bin/cat"),
                Some(frame(1024)),
                deadline
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn stalled_engine_is_reaped_even_when_stdin_is_full() {
        let error = run(
            Command::new("/usr/bin/sleep").arg("30"),
            Some(GrayImage::new(1024, 1024)),
            Instant::now() + Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(matches!(error, Error::Invalid(message) if message == timeout()));
    }

    #[test]
    #[ignore = "requires local Tesseract with an English model"]
    fn local_tesseract_reads_synthetic_text() -> Result<()> {
        const WORD: [[u8; 7]; 5] = [
            [17, 17, 17, 31, 17, 17, 17],
            [31, 16, 16, 30, 16, 16, 31],
            [16, 16, 16, 16, 16, 16, 31],
            [16, 16, 16, 16, 16, 16, 31],
            [14, 17, 17, 17, 17, 17, 14],
        ];
        let mut page = RgbaImage::from_pixel(136, 52, Rgba([255; 4]));
        for (x, y, pixel) in page.enumerate_pixels_mut() {
            if let (Some(x), Some(y)) = (
                (x as usize / 4).checked_sub(2),
                (y as usize / 4).checked_sub(3),
            ) && x < 30
                && y < 7
                && WORD[x / 6][y] & (16 >> (x % 6)) != 0
            {
                *pixel = Rgba([0, 0, 0, 255]);
            }
        }
        if let Some(path) = std::env::var_os("DITTORS_TEST_OCR_FIXTURE") {
            let file = std::fs::File::create_new(path)?;
            page.write_to(&mut std::io::BufWriter::new(file), image::ImageFormat::Png)
                .unwrap();
        }
        let mut engine = Tesseract::for_language("en-US")?;
        let result = engine.recognize(&page)?;
        assert_eq!(result, "HELLO");
        let mut missing = Tesseract {
            model: "dittors_missing_model+eng".into(),
        };
        assert!(
            matches!(missing.recognize(page), Err(Error::Invalid(msg)) if msg == unavailable())
        );
        Ok(())
    }
}
