//! A model download is always explicit. No profile data is sent to the model host.
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub const NAME: &str = "PP-OCRv6 Small";
pub const SIZE_MIB: &str = "20.3";
const FILE: &str = "PP-OCRv6-small-6f327246b503.onnx";
const URL: &str = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6/rec/PP-OCRv6_rec_small.onnx";
const MODEL: Asset = Asset {
    bytes: 21_234_383,
    sha256: [
        0x6f, 0x32, 0x72, 0x46, 0xb5, 0x03, 0x88, 0xf3, 0xc1, 0x76, 0xae, 0x30, 0x4b, 0xd9, 0x57,
        0x67, 0xea, 0x6d, 0xc0, 0xc9, 0xae, 0x92, 0x15, 0x3e, 0xf8, 0xcb, 0xe2, 0x10, 0xb3, 0xc1,
        0x48, 0x84,
    ],
};

#[derive(Debug, PartialEq, Eq)]
pub enum InstallError {
    Download,
    Integrity,
    Storage,
    InvalidModel,
    MissingHelper,
    Cancelled,
}

impl From<io::Error> for InstallError {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

type Result<T> = std::result::Result<T, InstallError>;

pub fn is_recommended(path: &Path) -> bool {
    path.ends_with(FILE)
}

pub fn install(dir: &Path, cancelled: &AtomicBool) -> Result<PathBuf> {
    MODEL.install(
        dir,
        cancelled,
        || download(cancelled),
        |path| {
            clip_platform::ocr::LocalModel::from_file(path)
                .map(|_| ())
                .map_err(|error| match error {
                    clip_platform::Error::Unsupported => InstallError::MissingHelper,
                    _ => InstallError::InvalidModel,
                })
        },
    )
}

fn check(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(InstallError::Cancelled);
    }
    Ok(())
}

struct Asset {
    bytes: u64,
    sha256: [u8; 32],
}

impl Asset {
    // Also cap chunked responses on older versions of curl.
    fn read(&self, stream: impl Read) -> io::Result<Vec<u8>> {
        let mut data = Vec::with_capacity(self.bytes as usize + 1);
        stream.take(self.bytes + 1).read_to_end(&mut data)?;
        Ok(data)
    }

    fn valid(&self, data: &[u8]) -> bool {
        data.len() as u64 == self.bytes && Sha256::digest(data).as_slice() == self.sha256
    }

    fn install(
        &self,
        dir: &Path,
        cancelled: &AtomicBool,
        fetch: impl FnOnce() -> Result<Vec<u8>>,
        probe: impl Fn(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        check(cancelled)?;
        if !dir.is_absolute() {
            return Err(InstallError::Storage);
        }
        fs::create_dir_all(dir)?;
        if !dir.symlink_metadata()?.is_dir() {
            return Err(InstallError::Storage);
        }
        let dest = dir.join(FILE);
        match dest.symlink_metadata() {
            Ok(m) if !m.is_file() => return Err(InstallError::Storage),
            Ok(m) if m.len() == self.bytes && self.valid(&self.read(fs::File::open(&dest)?)?) => {
                probe(&dest)?;
                check(cancelled)?;
                return Ok(dest);
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        check(cancelled)?;
        let data = fetch()?;
        check(cancelled)?;
        if !self.valid(&data) {
            return Err(InstallError::Integrity);
        }
        let mut file = tempfile::Builder::new().suffix(".onnx").tempfile_in(dir)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        let staged = file.into_temp_path();
        probe(&staged)?;
        check(cancelled)?;
        staged.persist(&dest).map_err(|_| InstallError::Storage)?;
        Ok(dest)
    }
}

fn download(cancelled: &AtomicBool) -> Result<Vec<u8>> {
    let mut child = crate::updates::curl()
        .ok_or(InstallError::Download)?
        .args([
            "-q",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--location",
            "--max-redirs",
            "5",
            "--connect-timeout",
            "10",
            "--max-time",
            "90",
            "--max-filesize",
            &MODEL.bytes.to_string(),
            "--user-agent",
            "DittoRs",
            URL,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| InstallError::Download)?;
    let deadline = Instant::now() + Duration::from_secs(95);
    // A read can block during DNS, TLS or a stalled transfer. Reap curl before
    // joining the reader so cancellation doesn't depend on the network.
    thread::scope(|scope| {
        let mut transfer = || {
            let stdout = child.stdout.take().ok_or(InstallError::Download)?;
            let reader = thread::Builder::new()
                .spawn_scoped(scope, move || MODEL.read(stdout))
                .map_err(|_| InstallError::Download)?;
            loop {
                check(cancelled)?;
                if let Some(status) = child.try_wait().map_err(|_| InstallError::Download)? {
                    if !status.success() {
                        return Err(InstallError::Download);
                    }
                    return reader
                        .join()
                        .map_err(|_| InstallError::Download)?
                        .map_err(|_| InstallError::Download);
                }
                if Instant::now() >= deadline {
                    return Err(InstallError::Download);
                }
                thread::sleep(Duration::from_millis(50));
            }
        };
        let result = transfer();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Asset {
        Asset {
            bytes: 3,
            sha256: Sha256::digest(b"abc").into(),
        }
    }

    #[test]
    fn only_verified_models_are_probed_then_reused_offline() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let file = dir.path().join(FILE);
        let asset = sample();
        for data in [b"".as_slice(), b"bad", b"abcd"] {
            let result = asset.install(
                dir.path(),
                &cancel,
                || Ok(data.to_vec()),
                |_| unreachable!(),
            );
            assert_eq!(result, Err(InstallError::Integrity));
            assert!(!file.exists());
        }
        assert_eq!(asset.read(io::repeat(0)).unwrap().len(), 4);
        let path = asset
            .install(
                dir.path(),
                &cancel,
                || Ok(b"abc".to_vec()),
                |candidate| {
                    assert_eq!(candidate.extension().unwrap(), "onnx");
                    assert_eq!(fs::read(candidate)?, b"abc");
                    assert!(!file.exists());
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(path, file);
        assert!(is_recommended(&path));
        assert!(!is_recommended(Path::new("personal.onnx")));
        let hit = asset.install(
            dir.path(),
            &cancel,
            || unreachable!(),
            |p| {
                assert_eq!(p, path);
                Ok(())
            },
        );
        assert_eq!(hit, Ok(file));
    }

    #[test]
    fn interrupted_repair_leaves_the_original_file_and_no_staging_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        fs::write(&file, b"old").unwrap();
        let cancel = AtomicBool::new(false);
        let install = |probe: fn(&Path) -> Result<()>| {
            sample().install(dir.path(), &cancel, || Ok(b"abc".to_vec()), probe)
        };
        assert_eq!(
            install(|_| Err(InstallError::InvalidModel)),
            Err(InstallError::InvalidModel)
        );
        let result = sample().install(
            dir.path(),
            &cancel,
            || Ok(b"abc".to_vec()),
            |_| {
                cancel.store(true, Ordering::Release);
                Ok(())
            },
        );
        assert_eq!(result, Err(InstallError::Cancelled));
        assert_eq!(fs::read(&file).unwrap(), b"old");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        assert_eq!(
            sample().install(dir.path(), &cancel, || unreachable!(), |_| unreachable!()),
            Err(InstallError::Cancelled)
        );
        cancel.store(false, Ordering::Release);
        assert_eq!(install(|_| Ok(())), Ok(file.clone()));
        assert_eq!(fs::read(&file).unwrap(), b"abc");
    }

    #[cfg(unix)]
    #[test]
    fn linked_targets_are_neither_opened_nor_replaced() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("private");
        fs::write(&original, b"abc").unwrap();
        symlink(&original, temp.path().join(FILE)).unwrap();
        let link = temp.path().join("linked");
        symlink(temp.path(), &link).unwrap();
        for dir in [temp.path(), &link] {
            let result = sample().install(
                dir,
                &AtomicBool::new(false),
                || unreachable!(),
                |_| unreachable!(),
            );
            assert_eq!(result, Err(InstallError::Storage));
        }
        assert_eq!(fs::read(original).unwrap(), b"abc");
    }

    #[test]
    #[ignore = "downloads the pinned model over HTTPS and requires the companion CLI"]
    fn recommended_model_downloads_and_loads() {
        let root = tempfile::tempdir().unwrap();
        let path = install(&root.path().join("OCR models"), &AtomicBool::new(false)).unwrap();
        assert!(is_recommended(&path));
        assert!(MODEL.valid(&fs::read(path).unwrap()));
    }
}
