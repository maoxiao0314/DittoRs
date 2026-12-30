//! Per-user startup and the restore handoff. Neither needs elevation.
use std::{
    env,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_UNSUPPORTED_TYPE,
            WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Registry::{
                HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
                RegSetKeyValueW,
            },
            Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        },
    },
    core::{Owned, PCWSTR, w},
};

use crate::{Error, Result, i18n};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("DittoRS");
const MAX_COMMAND: usize = 260;
const QUOTE: u16 = b'"' as u16;
const SLASH: u16 = b'\\' as u16;

fn command(exe: &Path, dir: Option<&Path>) -> Result<Vec<u16>> {
    let mut line = Vec::new();
    for path in [Some(exe), dir].into_iter().flatten() {
        if !path.is_absolute() {
            return Err(Error::Invalid(i18n::startup_absolute()));
        }
        if !line.is_empty() {
            line.extend(" --data-dir ".encode_utf16());
        }
        line.push(QUOTE);
        for unit in path.as_os_str().encode_wide() {
            if matches!(unit, 0 | QUOTE) {
                return Err(Error::Invalid(i18n::startup_invalid()));
            }
            line.push(unit);
        }
        // Backslashes immediately before a closing quote must be doubled.
        let tail = line.iter().rev().take_while(|&&u| u == SLASH).count();
        line.extend(std::iter::repeat_n(SLASH, tail));
        line.push(QUOTE);
    }
    if line.len() > MAX_COMMAND {
        return Err(Error::Invalid(i18n::startup_length()));
    }
    line.push(0);
    Ok(line)
}

fn registered() -> Result<Option<Vec<u16>>> {
    registry_string(RUN, NAME)
}

fn registry_string(key: PCWSTR, name: PCWSTR) -> Result<Option<Vec<u16>>> {
    let mut data = vec![0_u16; MAX_COMMAND + 1];
    let mut bytes = size_of_val(data.as_slice()) as u32;
    // SAFETY: Both names are static UTF-16. The out-buffer's size is provided in bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    // Treat oversized (>260 chars) or non-REG_SZ (e.g. REG_EXPAND_SZ) values as a
    // foreign/manual entry rather than failing startup queries with an OS error.
    if result == ERROR_MORE_DATA || result == ERROR_UNSUPPORTED_TYPE {
        return Ok(Some(Vec::new()));
    }
    result.ok().map_err(crate::native)?;
    data.truncate(bytes as usize / size_of::<u16>());
    Ok(Some(data))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installer {
    Msi,
    Quick,
}

fn installation(
    exe: &Path,
    msi: Option<&[u16]>,
    quick: Option<&[u16]>,
    local: Option<&Path>,
) -> Option<Installer> {
    let value = |raw: &[u16]| String::from_utf16(raw.strip_suffix(&[0])?).ok();
    let (dir, channel) = match (msi, quick) {
        (Some(raw), None) => (PathBuf::from(value(raw)?), Installer::Msi),
        (None, Some(raw)) => {
            // The registration is evidence of the installation, never a command to execute.
            let command = value(raw)?;
            let path = command
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(&command);
            let remove = Path::new(path);
            let name = remove.file_name()?.to_str()?.to_ascii_lowercase();
            let number = name.strip_prefix("unins")?.strip_suffix(".exe")?;
            let dir = local?.join("Programs/DittoRs-Quick");
            if number.len() != 3
                || !number.bytes().all(|b| b.is_ascii_digit())
                || !remove.is_absolute()
                || !remove.is_file()
                || remove.canonicalize().ok()?.parent()? != dir.canonicalize().ok()?
            {
                return None;
            }
            (dir, Installer::Quick)
        }
        _ => return None,
    };
    if !dir.is_absolute() || dir.join("portable.flag").try_exists().ok()? {
        return None;
    }
    (dir.join("dittors.exe").canonicalize().ok()? == exe.canonicalize().ok()?).then_some(channel)
}

impl crate::Windows {
    pub fn installer(exe: &Path) -> Option<Installer> {
        let msi = registry_string(w!("Software\\DittoRS"), w!("InstallDir")).ok()?;
        let quick = registry_string(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\DittoRs.Quick_is1"),
            w!("UninstallString"),
        )
        .ok()?;
        installation(
            exe,
            msi.as_deref(),
            quick.as_deref(),
            env::var_os("LOCALAPPDATA").as_deref().map(Path::new),
        )
    }

    pub fn upgrade_command() -> Option<std::process::Command> {
        use std::os::windows::process::CommandExt as _;
        let root = std::path::PathBuf::from(env::var_os("SystemRoot")?);
        let mut command =
            std::process::Command::new(root.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
        command.creation_flags(0x0800_0000).args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("upgrade.ps1"),
        ]);
        Some(command)
    }
}

pub fn enabled(dir: Option<&Path>) -> Result<bool> {
    let Some(current) = registered()? else {
        return Ok(false);
    };
    Ok(current == command(&env::current_exe()?, dir)?)
}

pub fn set_enabled(value: bool, dir: Option<&Path>) -> Result<()> {
    let current = registered()?;
    if current.is_none() && !value {
        return Ok(());
    }
    let line = command(&env::current_exe()?, dir)?;
    if current.as_ref().is_some_and(|existing| existing != &line) {
        return Err(Error::Invalid(i18n::startup_owner()));
    }
    if current.is_some() == value {
        return Ok(());
    }
    // SAFETY: Only the named HKCU value is changed. REG_SZ includes the trailing UTF-16 NUL.
    unsafe {
        if value {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(line.as_ptr().cast()),
                size_of_val(line.as_slice()) as u32,
            )
            .ok()
            .map_err(crate::native)?;
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME)
                .ok()
                .map_err(crate::native)?;
        }
    }
    Ok(())
}

pub fn wait_for_exit(pid: u32) -> Result<()> {
    if pid == 0 || pid == std::process::id() {
        return Err(Error::Invalid(i18n::restore_id()));
    }
    // SAFETY: Request synchronization only. Owned closes the process handle after waiting.
    unsafe {
        let process = match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(handle) => Owned::new(handle),
            Err(err) if err.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(()),
            Err(err) => return Err(crate::native(err)),
        };
        match WaitForSingleObject(*process, 30_000) {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(Error::Invalid(i18n::restore_timeout())),
            _ => Err(crate::native(windows::core::Error::from_thread())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_requires_a_single_matching_registration_and_rejects_portable_files()
    -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("Programs/DittoRs-Quick");
        std::fs::create_dir_all(&dir)?;
        let gui = dir.join("dittors.exe");
        let other = root.path().join("dittors.exe");
        let uninstaller = dir.join("unins000.exe");
        for file in [&gui, &other, &uninstaller] {
            std::fs::write(file, [])?;
        }
        let wide = |s: String| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        let quick = wide(format!(r#""{}""#, uninstaller.display()));
        let msi = wide(root.path().display().to_string());
        let detect = |exe: &Path, msi: Option<&[u16]>, quick: Option<&[u16]>| {
            installation(exe, msi, quick, Some(root.path()))
        };
        assert_eq!(detect(&gui, None, Some(&quick)), Some(Installer::Quick));
        assert_eq!(detect(&other, Some(&msi), None), Some(Installer::Msi));
        assert_eq!(detect(&gui, Some(&msi), Some(&quick)), None);
        assert_eq!(detect(&gui, Some(&msi), None), None);
        assert_eq!(detect(&other, None, Some(&quick)), None);
        assert_eq!(detect(&gui, None, None), None);
        for invalid in [
            format!(r#""{}" /SILENT"#, uninstaller.display()),
            gui.display().to_string(),
            root.path().join("unins000.exe").display().to_string(),
            "unins000.exe".to_owned(),
        ] {
            assert_eq!(detect(&gui, None, Some(&wide(invalid))), None);
        }
        std::fs::write(dir.join("portable.flag"), [])?;
        assert_eq!(detect(&gui, None, Some(&quick)), None);
        std::fs::remove_file(dir.join("portable.flag"))?;
        std::fs::remove_file(uninstaller)?;
        assert_eq!(detect(&gui, None, Some(&quick)), None);
        Ok(())
    }

    #[test]
    fn startup_quotes_paths_and_escapes_trailing_separators() -> Result<()> {
        let exe = Path::new(r"C:\应用 程序\dittors.exe");
        let line = command(exe, None)?;
        assert_eq!(
            String::from_utf16_lossy(&line),
            "\"C:\\应用 程序\\dittors.exe\"\0"
        );
        let line = command(exe, Some(Path::new(r"D:\文 件\")))?;
        assert_eq!(
            String::from_utf16_lossy(&line),
            "\"C:\\应用 程序\\dittors.exe\" --data-dir \"D:\\文 件\\\\\"\0"
        );
        Ok(())
    }

    #[test]
    fn startup_rejects_relative_injected_and_oversized_paths() {
        let exe = Path::new(r"C:\dittors.exe");
        assert!(command(exe, Some(Path::new("relative"))).is_err());
        assert!(command(exe, Some(Path::new(r#"D:\a" --other"#))).is_err());
        assert!(command(exe, Some(Path::new(&format!("D:\\{}", "长".repeat(260))))).is_err());
        assert!(wait_for_exit(std::process::id()).is_err());
    }
}
