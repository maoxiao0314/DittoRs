//! A user-initiated update stays on the registered per-user installation channel.
use crate::{Host, Paths, i18n::about, native::Installer};
use std::{
    env,
    io::{Read, Write},
    process::{ChildStdin, Stdio},
};

pub fn available() -> bool {
    env::current_exe().is_ok_and(|exe| Host::installer(&exe).is_some())
}

fn package(body: &[u8], requested: &str, channel: Installer) -> Option<(String, u64, String)> {
    let release: serde_json::Value = serde_json::from_slice(body).ok()?;
    if super::stable_number(&release)? != requested
        || super::version(requested)? <= super::version(super::CURRENT)?
    {
        return None;
    }
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let suffix = match channel {
        Installer::Msi => ".msi",
        Installer::Quick => "-setup.exe",
    };
    let name = format!("DittoRs-{requested}-windows-{arch}{suffix}");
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
    let channel = Host::installer(&exe)?;
    let (url, size, digest) = package(&super::metadata()?, version, channel)?;
    let folder = tempfile::Builder::new()
        .prefix("dittors-update-")
        .tempdir()
        .ok()?;
    let file = folder.path().join(match channel {
        Installer::Msi => "setup.msi",
        Installer::Quick => "setup.exe",
    });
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
    if !status.success() || file.metadata().ok()?.len() != size || Host::installer(&exe)? != channel
    {
        return None;
    }
    let prepared = verify_and_wait(&file, channel, &digest, paths)?;
    // The helper holds a read-only handle until installation or cancellation.
    // It now owns cleanup of the file and its private staging directory.
    let _ = folder.keep();
    Some(prepared)
}

fn verify_and_wait(
    file: &std::path::Path,
    channel: Installer,
    digest: &str,
    paths: &Paths,
) -> Option<Prepared> {
    let exe = env::current_exe().ok()?;
    let mut command = Host::upgrade_command()?;
    if let Some(root) = &paths.explicit {
        command.env("DITTORS_DATA_DIR", root);
    }
    let mut child = command
        .env("DITTORS_UPDATE_PACKAGE", file)
        .env(
            "DITTORS_UPDATE_CHANNEL",
            match channel {
                Installer::Msi => "msi",
                Installer::Quick => "quick",
            },
        )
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
        for (channel, filename) in [
            (Installer::Msi, "setup.msi"),
            (Installer::Quick, "setup.exe"),
        ] {
            for (content, valid) in [(b"abd", false), (b"abc", true)] {
                let folder = tempfile::Builder::new()
                    .prefix("dittors-update-test ")
                    .tempdir_in(dir.path())?;
                let path = folder.path().join(filename);
                std::fs::write(&path, content)?;
                let prepared = verify_and_wait(&path, channel, sha, &paths);
                assert_eq!(prepared.is_some(), valid);
                if valid {
                    assert!(std::fs::write(&path, b"replacement").is_err());
                }
                drop(prepared);
                for _ in 0..100 {
                    if !folder.path().exists() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                assert!(
                    !folder.path().exists(),
                    "the helper must remove cancelled downloads"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn only_the_requested_new_stable_msi_for_this_arch_can_be_installed() {
        check_package(Installer::Msi, ".msi", Installer::Quick);
    }

    #[test]
    fn quick_setup_cannot_switch_architecture_channel_or_download_origin() {
        check_package(Installer::Quick, "-setup.exe", Installer::Msi);
    }

    fn check_package(channel: Installer, suffix: &str, other: Installer) {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let name = format!("DittoRs-9.8.7-windows-{arch}{suffix}");
        let url = format!("https://github.com/maoxiao0314/DittoRs/releases/download/v9.8.7/{name}");
        let asset = serde_json::json!({"name":name, "state":"uploaded", "size":7, "browser_download_url":url, "digest":format!("sha256:{}", "a".repeat(64))});
        let release = serde_json::json!({"tag_name":"v9.8.7", "body":"untrusted https://example.org/bad.msi", "draft":false, "prerelease":false, "assets":[asset]});
        let check =
            |value: &serde_json::Value| package(value.to_string().as_bytes(), "9.8.7", channel);
        assert_eq!(check(&release), Some((url, 7, "a".repeat(64))));
        assert!(package(release.to_string().as_bytes(), "9.8.6", channel).is_none());
        assert!(package(release.to_string().as_bytes(), "9.8.7", other).is_none());
        let other_arch = if arch == "x64" { "arm64" } else { "x64" };
        assert!(
            package(
                release.to_string().replace(arch, other_arch).as_bytes(),
                "9.8.7",
                channel
            )
            .is_none()
        );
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
