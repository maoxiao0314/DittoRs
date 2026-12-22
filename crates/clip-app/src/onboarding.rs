use std::{
    env, fs,
    path::{Path, PathBuf},
};

use clip_migrate::Progress;

#[derive(Default)]
pub struct Migration {
    pub candidate: Option<PathBuf>,
    pub running: bool,
    pub progress: Option<Progress>,
}

impl Migration {
    pub fn summary(&self) -> Option<String> {
        self.progress.map(|p| {
            let phase = if self.running {
                "导入中"
            } else {
                "导入完成"
            };
            let mut summary = format!(
                "{phase} · 已扫描 {} · 新增 {} · 已有 {} · {} 组 · 跳过 {}",
                p.scanned,
                p.imported,
                p.existing,
                p.groups,
                p.skipped + p.skipped_groups
            );
            if p.raw_bytes > 0 {
                let saved = |before: u64, after: u64| {
                    if before == 0 {
                        0.
                    } else {
                        100. * (1. - after as f64 / before as f64)
                    }
                };
                summary.push_str(&format!(
                    "\n原始 {} → 落盘 {} · 去重 {:.1}% · 压缩节省 {:.1}%",
                    bytes(p.raw_bytes),
                    bytes(p.stored_bytes),
                    saved(p.raw_bytes, p.unique_bytes),
                    saved(p.unique_bytes, p.stored_bytes),
                ));
            }
            summary
        })
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KiB", n as f64 / 1024.),
        _ => format!("{:.1} MiB", n as f64 / 1_048_576.),
    }
}

// Probe only known installation locations. Never open a database before the user chooses import.
pub fn discover() -> Option<PathBuf> {
    let roaming = env::var_os("APPDATA").map(PathBuf::from);
    let local = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let exe = env::current_exe().ok();
    find_database(
        roaming.as_deref(),
        local.as_deref(),
        exe.as_deref().and_then(Path::parent),
    )
}

fn find_database(
    roaming: Option<&Path>,
    local: Option<&Path>,
    portable: Option<&Path>,
) -> Option<PathBuf> {
    for dir in [roaming, local].into_iter().flatten() {
        let file = dir.join("Ditto/Ditto.db");
        if file.is_file() {
            return Some(file);
        }
    }
    if let Some(dir) = portable {
        for file in [
            "Ditto.db",
            "Ditto/Ditto.db",
            "DittoPortable/Data/Ditto.db",
            "DittoPortable/Data/Settings/Ditto.db",
        ] {
            let file = dir.join(file);
            if file.is_file() {
                return Some(file);
            }
        }
    }
    let packages = fs::read_dir(local?.join("Packages")).ok()?;
    for entry in packages.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("ditto")
        {
            continue;
        }
        for file in [
            "LocalCache/Roaming/Ditto/Ditto.db",
            "LocalState/Ditto.db",
            "LocalState/Ditto/Ditto.db",
        ] {
            let file = entry.path().join(file);
            if file.is_file() {
                return Some(file);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_is_limited_to_install_locations() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let probe = || find_database(Some(root.path()), Some(root.path()), Some(root.path()));
        for name in ["unrelated/Ditto.db", "Packages/Another/LocalState/Ditto.db"] {
            let file = root.path().join(name);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, b"unrelated")?;
        }
        assert_eq!(probe(), None);
        for name in [
            "Packages/Ditto.App_123/LocalState/Ditto.db",
            "Ditto.db",
            "Ditto/Ditto.db",
        ] {
            let file = root.path().join(name);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(&file, b"sample")?;
            assert_eq!(probe().as_ref(), Some(&file));
            assert_eq!(fs::read(file)?, b"sample");
        }
        Ok(())
    }

    #[test]
    fn progress_separates_deduplication_and_compression() {
        let migration = Migration {
            progress: Some(Progress {
                raw_bytes: 4000,
                unique_bytes: 3000,
                stored_bytes: 1500,
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = migration.summary().unwrap();
        assert!(text.contains("去重 25.0%"));
        assert!(text.contains("压缩节省 50.0%"));
    }
}
