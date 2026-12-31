//! Bounded child processes keep model parsing and inference outside the desktop process.
use std::{
    borrow::Borrow,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
    time::{Duration, Instant},
};

use crate::{Error, OcrEngine, Result, ocr};
use image::{GrayImage, RgbaImage};

#[cfg_attr(unix, path = "local/unix.rs")]
#[cfg_attr(windows, path = "local/windows.rs")]
mod pipe;
use pipe::run;

clip_core::messages! {
    invalid_model => "Choose a valid local OCR model.", "请选择有效的本机 OCR 模型。";
    unavailable => "Could not run the local OCR model.", "无法运行本机 OCR 模型。";
    timeout => "OCR timed out.", "OCR 识别超时。";
}

const OUTPUT_LIMIT: usize = 1024 * 1024;
const LANGUAGES: [(&str, &str); 3] = [
    ("zh-Hans-CN", "chi_sim"),
    ("zh-Hant-TW", "chi_tra"),
    ("en-US", "eng"),
];

// Don't search PATH: the executable receives raw clipboard pixels.
static PROGRAM: LazyLock<Option<PathBuf>> = LazyLock::new(find_program);

#[cfg(unix)]
fn find_program() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let paths = [
        "/opt/homebrew/bin/tesseract",
        "/usr/local/bin/tesseract",
        "/opt/local/bin/tesseract",
    ];
    #[cfg(target_os = "linux")]
    let paths = [
        "/usr/bin/tesseract",
        "/usr/local/bin/tesseract",
        "/home/linuxbrew/.linuxbrew/bin/tesseract",
    ];
    paths.into_iter().map(PathBuf::from).find(|p| usable(p))
}

#[cfg(unix)]
fn usable(path: &Path) -> bool {
    use rustix::fs::{Access, access};
    use std::os::unix::fs::MetadataExt;
    path.metadata().is_ok_and(|m| {
        m.is_file()
            && (m.uid() == 0 || m.uid() == rustix::process::geteuid().as_raw())
            && m.mode() & 0o022 == 0
            && access(path, Access::EXEC_OK).is_ok()
    })
}

#[cfg(windows)]
fn find_program() -> Option<PathBuf> {
    let install = |name| std::env::var_os(name).map(PathBuf::from);
    let local = install("LOCALAPPDATA");
    [
        Some(PathBuf::from(r"C:\Program Files")),
        install("ProgramFiles"),
        install("ProgramFiles(x86)"),
        local.as_ref().map(|dir| dir.join("Programs")),
        local,
    ]
    .into_iter()
    .flatten()
    .filter(|dir| local_path(dir))
    .map(|dir| dir.join(r"Tesseract-OCR\tesseract.exe"))
    .find(|path| path.is_file())
}

fn local_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            && path.is_absolute()
    }
    #[cfg(unix)]
    path.is_absolute()
}

fn supported(list: &str) -> Vec<String> {
    LANGUAGES
        .iter()
        .filter(|(_, code)| list.lines().any(|line| line.trim() == *code))
        .map(|(tag, _)| (*tag).to_owned())
        .collect()
}

pub fn installed_languages() -> Result<Vec<String>> {
    let path = PROGRAM.as_deref().ok_or(Error::Unsupported)?;
    let list = run(
        Command::new(path).arg("--list-langs"),
        None,
        Instant::now() + Duration::from_secs(5),
    )?;
    Ok(supported(&list))
}

fn model(tags: &[String], requested: &str) -> Result<String> {
    let first = crate::select_ocr_language(tags, requested).ok_or(Error::Unsupported)?;
    let (_, code) = LANGUAGES
        .iter()
        .find(|(tag, _)| *tag == first)
        .ok_or(Error::Unsupported)?;
    if requested == "auto" && *code != "eng" && tags.iter().any(|tag| tag == "en-US") {
        return Ok(format!("{code}+eng"));
    }
    Ok((*code).to_owned())
}

enum Backend {
    Tesseract {
        model: String,
        directory: Option<PathBuf>,
    },
    Neural {
        cli: PathBuf,
        model: PathBuf,
    },
}

pub struct LocalModel(Backend);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelRevision {
    model: std::time::SystemTime,
    dictionary: Option<(bool, std::time::SystemTime)>,
}

fn companion() -> Result<PathBuf> {
    // Never search PATH or the directory containing the user's model.
    let exe = std::env::current_exe()?;
    let mut dir = exe.parent().ok_or(Error::Unsupported)?;
    if cfg!(debug_assertions) && dir.ends_with("deps") {
        dir = dir.parent().ok_or(Error::Unsupported)?;
    }
    let path = dir.join(if cfg!(windows) {
        "dittors-cli.exe"
    } else {
        "dittors-cli"
    });
    #[cfg(unix)]
    let present = usable(&path);
    #[cfg(windows)]
    let present = path.is_file();
    present.then_some(path).ok_or(Error::Unsupported)
}

impl LocalModel {
    /// The matching desktop distribution carries the weights in dittors-cli.
    pub fn builtin() -> Result<Self> {
        Ok(Self(Backend::Neural {
            cli: companion()?,
            model: "builtin".into(),
        }))
    }

    pub fn is_neural(path: &Path) -> bool {
        matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("onnx" | "rten")
        )
    }

    /// Lets the worker retry a repaired download without repeatedly starting a failing engine.
    pub fn modified(path: &Path) -> Option<ModelRevision> {
        if !local_path(path) {
            return None;
        }
        let model = path.metadata().ok()?.modified().ok()?;
        let dictionary = if Self::is_neural(path) {
            [
                (true, path.with_extension("txt")),
                (false, path.with_file_name("keys.txt")),
            ]
            .into_iter()
            .find_map(|(specific, file)| Some((specific, file.metadata().ok()?.modified().ok()?)))
        } else {
            None
        };
        Some(ModelRevision { model, dictionary })
    }

    pub fn probe(&self) -> Result<()> {
        self.read(
            GrayImage::from_pixel(64, 32, image::Luma([255])),
            Instant::now() + Duration::from_secs(10),
        )?;
        Ok(())
    }

    /// Probe the selected model with a synthetic tile before accepting it.
    /// A file listing alone cannot distinguish a trained model from a damaged download.
    pub fn from_file(path: &Path) -> Result<Self> {
        let engine = Self::open(path)?;
        engine.probe()?;
        Ok(engine)
    }

    /// For callers immediately running inference on a real image.
    pub fn open(path: &Path) -> Result<Self> {
        let invalid = || Error::Invalid(invalid_model());
        if !local_path(path) || !path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Err(invalid());
        }
        let engine = if Self::is_neural(path) {
            Self(Backend::Neural {
                cli: companion()?,
                model: path.to_owned(),
            })
        } else {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".traineddata"))
                .ok_or_else(invalid)?;
            // Tesseract interprets + and ~ as language selectors and / as a subdirectory.
            if !name.starts_with(char::is_alphanumeric)
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-".contains(c))
            {
                return Err(invalid());
            }
            Self(Backend::Tesseract {
                model: name.to_owned(),
                directory: Some(path.parent().ok_or_else(invalid)?.to_owned()),
            })
        };
        Ok(engine)
    }

    fn read(&self, tile: GrayImage, deadline: Instant) -> Result<String> {
        let mut cmd = match &self.0 {
            Backend::Tesseract { model, directory } => {
                let mut cmd = Command::new(PROGRAM.as_deref().ok_or(Error::Unsupported)?);
                cmd.env("OMP_THREAD_LIMIT", "1").args(["stdin", "stdout"]);
                if let Some(directory) = directory {
                    cmd.arg("--tessdata-dir").arg(directory);
                }
                cmd.arg("-l").arg(model);
                cmd
            }
            Backend::Neural { cli, model } => {
                let mut cmd = Command::new(cli);
                cmd.env("RTEN_NUM_THREADS", "1")
                    .arg("--ocr-tile")
                    .arg(model);
                cmd
            }
        };
        run(&mut cmd, Some(tile), deadline)
    }
}

impl OcrEngine for LocalModel {
    type Image = RgbaImage;

    fn new() -> Result<Self> {
        Self::builtin()
    }

    fn for_language(tag: &str) -> Result<Self> {
        Ok(Self(Backend::Tesseract {
            model: model(&installed_languages()?, tag)?,
            directory: None,
        }))
    }

    fn max_dimension(&self) -> u32 {
        ocr::MAX_EDGE
    }

    fn recognize(&mut self, pixels: impl Borrow<RgbaImage>) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut remaining = OUTPUT_LIMIT;
        ocr::recognize_text(pixels, 4096, |tile| {
            let text = self.read(tile, deadline)?;
            remaining = remaining
                .checked_sub(text.len())
                .ok_or(Error::Invalid(unavailable()))?;
            Ok(text)
        })
    }
}

// Tesseract can exit successfully after loading only part of a language pair.
// Keep diagnostics private and inspect the complete lines, even across pipe reads.
fn model_failed(diagnostics: &[u8]) -> bool {
    diagnostics.split(|&b| b == b'\n').any(|line| {
        line.starts_with(b"Failed loading language") || line.starts_with(b"Error opening data file")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[cfg(unix)]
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
        assert!(usable(Path::new("/bin/cat")));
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

    #[cfg(unix)]
    #[test]
    fn binary_pipes_handle_backpressure_and_bound_output() -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let frame = |width| GrayImage::from_pixel(width, 1024, image::Luma(*b"A"));
        let text = run(&mut Command::new("/bin/cat"), Some(frame(256)), deadline)?;
        let raster = text.strip_prefix("P5\n256 1024\n255\n").unwrap();
        assert_eq!(raster.len(), 256 * 1024);
        assert!(raster.bytes().all(|v| v == b'A'));
        assert!(run(&mut Command::new("/bin/cat"), Some(frame(1024)), deadline).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn stalled_engine_is_reaped_even_when_stdin_is_full() {
        let error = run(
            Command::new("/bin/sleep").arg("30"),
            Some(GrayImage::new(1024, 1024)),
            Instant::now() + Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(matches!(error, Error::Invalid(message) if message == timeout()));
    }

    #[test]
    fn rejects_nonlocal_or_ambiguous_model_paths() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for path in [
            "eng",
            "eng.bin",
            "chi_sim+eng.traineddata",
            "~eng.traineddata",
            "-l.traineddata",
            "q\na.traineddata",
            ".traineddata",
        ] {
            let path = dir.path().join(path);
            assert!(
                matches!(LocalModel::from_file(&path), Err(Error::Invalid(reason)) if reason == invalid_model())
            );
        }
        let path = dir.path().join("empty.traineddata");
        std::fs::write(&path, [])?;
        for bad in [path.as_path(), Path::new("eng.traineddata")] {
            assert!(
                matches!(LocalModel::from_file(bad), Err(Error::Invalid(reason)) if reason == invalid_model())
            );
        }
        Ok(())
    }

    fn hello() -> RgbaImage {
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
        page
    }

    #[test]
    #[ignore = "set DITTORS_TEST_OCR_MODEL to a known English .traineddata file"]
    fn custom_model_reads_synthetic_text() -> Result<()> {
        let model = std::env::var_os("DITTORS_TEST_OCR_MODEL").unwrap();
        let dir = tempfile::Builder::new().prefix("OCR model ").tempdir()?;
        let path = dir.path().join("测试 sample-v2.1_test.traineddata");
        std::fs::copy(model, &path)?;
        let mut engine = LocalModel::from_file(&path)?;
        assert_eq!(engine.recognize(hello())?, "HELLO");
        std::fs::remove_file(&path)?;
        assert!(engine.recognize(hello()).is_err());
        std::fs::write(&path, b"broken downloaded model")?;
        assert!(LocalModel::from_file(&path).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires local Tesseract with an English model"]
    fn local_tesseract_reads_synthetic_text() -> Result<()> {
        let page = hello();
        let mut engine = LocalModel::for_language("en-US")?;
        let result = engine.recognize(&page)?;
        assert_eq!(result, "HELLO");
        let mut missing = LocalModel(Backend::Tesseract {
            model: "dittors_missing_model+eng".into(),
            directory: None,
        });
        assert!(
            matches!(missing.recognize(page), Err(Error::Invalid(msg)) if msg == unavailable())
        );
        Ok(())
    }
}
