use crate::i18n as t;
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
                t::importing()
            } else {
                t::import_done()
            };
            let mut summary = t::progress(
                phase,
                p.scanned,
                p.imported,
                p.existing,
                p.groups,
                p.skipped + p.skipped_groups,
            );
            if p.raw_bytes > p.inline_utf16_bytes {
                summary.push_str(&t::savings(
                    bytes(p.raw_bytes.saturating_sub(p.inline_utf16_bytes)),
                    bytes(p.stored_bytes.saturating_sub(p.inline_utf8_bytes)),
                    p.dedup_saved(),
                    p.compression_saved(),
                ));
            }
            if p.inline_utf16_bytes > 0 {
                summary.push_str(&format!(
                    "\nUTF-16 {} · {}",
                    bytes(p.inline_utf16_bytes),
                    t::inline_summary(bytes(p.inline_utf8_bytes)),
                ));
            }
            summary
        })
    }
}

pub(crate) fn bytes(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{:.1} KiB", n as f64 / 1024.),
        1_048_576..1_073_741_824 => format!("{:.1} MiB", n as f64 / 1_048_576.),
        _ => format!("{:.2} GiB", n as f64 / 1_073_741_824.),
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
    let installed = [roaming, local]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("Ditto/Ditto.db"));
    let portable = portable.into_iter().flat_map(|dir| {
        [
            "Ditto.db",
            "Ditto/Ditto.db",
            "DittoPortable/Data/Ditto.db",
            "DittoPortable/Data/Settings/Ditto.db",
        ]
        .map(|file| dir.join(file))
    });
    if let Some(file) = installed.chain(portable).find(|file| file.is_file()) {
        return Some(file);
    }

    let candidates = fs::read_dir(local?.join("Packages")).ok()?;
    candidates
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("ditto")
        })
        .find_map(|entry| {
            let dir = entry.path();
            [
                "LocalCache/Roaming/Ditto/Ditto.db",
                "LocalState/Ditto.db",
                "LocalState/Ditto/Ditto.db",
            ]
            .into_iter()
            .map(|file| dir.join(file))
            .find(|file| file.is_file())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_size_switches_to_gibibytes_for_large_profiles() {
        assert_eq!(bytes(800 << 20), "800.0 MiB");
        assert_eq!(bytes(1 << 30), "1.00 GiB");
        assert_eq!(bytes(21 * (1 << 30) + (1 << 28)), "21.25 GiB");
    }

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
    fn inline_text_is_not_reported_as_negative_compression() {
        let migration = Migration {
            progress: Some(Progress {
                raw_bytes: 14,
                unique_bytes: 14,
                stored_bytes: 18,
                inline_utf16_bytes: 14,
                inline_utf8_bytes: 18,
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = migration.summary().unwrap();
        assert!(text.contains("UTF-16 14 B") && text.contains("UTF-8") && text.contains("18 B"));
        assert!(!text.contains('%'));
    }

    #[test]
    fn progress_separates_deduplication_and_compression() {
        let migration = Migration {
            progress: Some(Progress {
                raw_bytes: 4014,
                unique_bytes: 3014,
                stored_bytes: 1518,
                inline_utf16_bytes: 14,
                inline_utf8_bytes: 18,
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = migration.summary().unwrap();
        assert!(text.contains("25.0%"));
        assert!(text.contains("50.0%"));
    }
}
