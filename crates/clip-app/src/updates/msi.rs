//! Only an explicit click on a registered per-user MSI installation reaches this path.
use crate::{Host, Paths, i18n::about};
use std::{
    env,
    io::{Read, Write},
    process::{ChildStdin, Stdio},
};

fn package(body: &[u8], requested: &str) -> Option<(String, u64, String)> {
    let release: serde_json::Value = serde_json::from_slice(body).ok()?;
    if super::classify_release(&release, super::CURRENT)? != super::Check::New(requested.into()) {
        return None;
    }
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let name = format!("DittoRs-{requested}-windows-{arch}.msi");
    let url =
        format!("https://github.com/maoxiao0314/DittoRs/releases/download/v{requested}/{name}");
    let mut matches = release["assets"]
        .as_array()?
        .iter()
        .filter(|a| a["name"] == name);
    let asset = matches.next()?;
    let size = asset["size"].as_u64()?;
    let hash = asset["digest"].as_str()?.strip_prefix("sha256:")?;
    (matches.next().is_none()
        && asset["state"] == "uploaded"
        && asset["browser_download_url"] == url
        && (1..=64 * 1024 * 1024).contains(&size)
        && hash.len() == 64
        && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    .then(|| (url, size, hash.into()))
}

pub struct Prepared(ChildStdin);

impl Prepared {
    // Dropping the pipe cancels the helper without installing anything.
    pub fn install(mut self) -> bool {
        self.0.write_all(&[1]).is_ok()
    }
}

pub fn prepare(version: &str, paths: &Paths) -> Option<Prepared> {
    let exe = env::current_exe().ok()?;
    if super::portable(&exe) || !Host::installed_by_msi(&exe) {
        return None;
    }
    let (url, size, digest) = package(&super::metadata()?, version)?;
    let file = tempfile::Builder::new()
        .suffix(".msi")
        .tempfile()
        .ok()?
        .into_temp_path();
    let status = super::curl()?
        .args([
            "-q",
            "--fail",
            "--silent",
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
            "180",
            "--max-filesize",
            &size.to_string(),
            "--user-agent",
            "DittoRs",
            "--output",
        ])
        .arg(&file)
        .arg(url)
        .status()
        .ok()?;
    if !status.success() || file.metadata().ok()?.len() != size {
        return None;
    }
    verify_and_wait(file, &digest, paths)
}

fn verify_and_wait(file: tempfile::TempPath, digest: &str, paths: &Paths) -> Option<Prepared> {
    let exe = env::current_exe().ok()?;
    let mut command = Host::upgrade_command()?;
    if let Some(root) = &paths.explicit {
        command.env("DITTORS_DATA_DIR", root);
    }
    let mut child = command
        .env("DITTORS_UPDATE_MSI", &file)
        .env("DITTORS_UPDATE_SHA256", digest)
        .env("DITTORS_UPDATE_EXE", exe)
        .env("DITTORS_UPDATE_OWNER", paths.owner_pid.to_string())
        .env("DITTORS_UPDATE_UI", std::process::id().to_string())
        .env(
            "DITTORS_UPDATE_ARGS",
            if paths.daemon { "--daemon" } else { "" },
        )
        .env("DITTORS_UPDATE_FAILURE", about::installer_failed())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut ready = [0];
    child.stdout.take()?.read_exact(&mut ready).ok()?;
    if ready != [1] {
        return None;
    }
    // The helper holds a read-only handle through installation and always removes the MSI.
    let _ = file.keep().ok()?;
    Some(Prepared(child.stdin.take()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tampering_or_cancelled_handoff_never_runs_the_installer() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = Paths {
            root: dir.path().into(),
            current: dir.path().into(),
            explicit: Some(dir.path().into()),
            daemon: true,
            owner_pid: std::process::id(),
        };
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for (content, valid) in [(b"abd", false), (b"abc", true)] {
            let mut file = tempfile::Builder::new()
                .prefix("update test ")
                .suffix(".msi")
                .tempfile_in(dir.path())?;
            file.write_all(content)?;
            let path = file.path().to_owned();
            let prepared = verify_and_wait(file.into_temp_path(), sha, &paths);
            assert_eq!(prepared.is_some(), valid);
            if valid {
                assert!(std::fs::write(&path, b"replacement").is_err());
            }
            drop(prepared);
            for _ in 0..100 {
                if !path.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(!path.exists(), "the helper must remove cancelled downloads");
        }
        Ok(())
    }

    #[test]
    fn only_the_requested_new_stable_msi_for_this_arch_can_be_installed() {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let name = format!("DittoRs-9.8.7-windows-{arch}.msi");
        let url = format!("https://github.com/maoxiao0314/DittoRs/releases/download/v9.8.7/{name}");
        let asset = serde_json::json!({"name":name, "state":"uploaded", "size":7, "browser_download_url":url, "digest":format!("sha256:{}", "a".repeat(64))});
        let release = serde_json::json!({"tag_name":"v9.8.7", "draft":false, "prerelease":false, "assets":[asset]});
        let check = |value: &serde_json::Value| package(value.to_string().as_bytes(), "9.8.7");
        assert_eq!(check(&release), Some((url, 7, "a".repeat(64))));
        assert!(package(release.to_string().as_bytes(), "9.8.6").is_none());
        for (key, invalid) in [
            ("state", "new".into()),
            ("digest", "sha256:00".into()),
            ("size", 0.into()),
            ("size", (65 * 1024 * 1024).into()),
            ("name", "other.msi".into()),
            (
                "browser_download_url",
                "https://example.invalid/x.msi".into(),
            ),
        ] {
            let mut bad = release.clone();
            bad["assets"][0][key] = invalid;
            assert!(check(&bad).is_none(), "{key}");
        }
        let mut duplicate = release;
        duplicate["assets"] = serde_json::json!([asset, asset]);
        assert!(check(&duplicate).is_none());
    }
}
