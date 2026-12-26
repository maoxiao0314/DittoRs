use std::{
    borrow::Borrow,
    collections::HashMap,
    env, fs,
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

use crate::{Linux, SEQUENCE, daemon, native, x11};
use clip_core::i18n::{Language, Locale};
use clip_platform::{Desktop, Error, OcrEngine, Result};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

clip_core::messages! {
    save_title => "Save image", "保存图片";
    missing_home => "Set HOME or XDG_CONFIG_HOME to manage startup.", "请先设置 HOME 或 XDG_CONFIG_HOME 以管理开机自启。";
    invalid_path => "This path cannot be used for desktop startup.", "此路径无法用于桌面自启。";
}

fn config_path() -> Result<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".config"))
        })
        .map(|dir| dir.join("autostart/dittors.desktop"))
        .ok_or(Error::Invalid(missing_home()))
}

fn quote(path: &Path) -> Result<String> {
    let s = path
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or(Error::Invalid(invalid_path()))?;
    let mut value = String::from("\"");
    // Desktop Entry applies string escapes first, then Exec quoting and field codes.
    for ch in s.chars() {
        match ch {
            '\\' => value.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                value.push_str(r"\\");
                value.push(ch);
            }
            '%' => value.push_str("%%"),
            _ => value.push(ch),
        }
    }
    value.push('"');
    Ok(value)
}

fn entry(exe: &Path, dir: Option<&Path>) -> Result<String> {
    let mut command = quote(exe)?;
    if let Some(dir) = dir {
        command.push_str(" --data-dir ");
        command.push_str(&quote(dir)?);
    }
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=DittoRs\nExec={command}\nTerminal=false\n"
    ))
}

fn portal_request_path(sender: &str, token: &str) -> String {
    let clean = sender.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{clean}/{token}")
}

fn parse_portal_save(code: u32, results: &HashMap<String, OwnedValue>) -> Result<Option<PathBuf>> {
    if code == 1 {
        return Ok(None);
    }
    if code != 0 {
        return Err(Error::Native(format!(
            "portal file chooser failed ({code})"
        )));
    }
    let Some(raw) = results.get("uris") else {
        return Ok(None);
    };
    let uris: Vec<String> = raw.clone().try_into().map_err(native)?;
    uris.first()
        .map(|uri| {
            url::Url::parse(uri)
                .map_err(native)?
                .to_file_path()
                .map_err(|_| Error::Unsupported)
        })
        .transpose()
}

pub(crate) fn save_image_path() -> Result<Option<PathBuf>> {
    static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
    let conn = Connection::session().map_err(native)?;
    let sender = conn.unique_name().ok_or(Error::Unsupported)?;
    let token = format!(
        "dittors_{}_{}",
        std::process::id(),
        NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
    );
    let expected = portal_request_path(sender.as_str(), &token);
    let request = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        expected.as_str(),
        "org.freedesktop.portal.Request",
    )
    .map_err(native)?;
    let mut signals = request.receive_signal("Response").map_err(native)?;

    let chooser = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser",
    )
    .map_err(native)?;
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("current_name", Value::from("DittoRs.png"));
    options.insert(
        "filters",
        Value::from(vec![(
            "PNG / WebP",
            vec![(0u32, "*.png"), (0u32, "*.webp")],
        )]),
    );
    let actual: OwnedObjectPath = chooser
        .call("SaveFile", &("", save_title(), options))
        .map_err(native)?;
    if actual.as_str() != expected {
        let fallback = Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            actual.as_str(),
            "org.freedesktop.portal.Request",
        )
        .map_err(native)?;
        signals = fallback.receive_signal("Response").map_err(native)?;
    }
    let Some(signal) = signals.next() else {
        return Err(Error::Stopped);
    };
    let (code, results): (u32, HashMap<String, OwnedValue>) =
        signal.body().deserialize().map_err(native)?;
    parse_portal_save(code, &results)
}

pub struct NoOcr;
impl OcrEngine for NoOcr {
    type Image = image::RgbaImage;
    fn new() -> Result<Self> {
        Err(Error::Unsupported)
    }
    fn max_dimension(&self) -> u32 {
        0
    }
    fn recognize(&mut self, _pixels: impl Borrow<Self::Image>) -> Result<String> {
        Err(Error::Unsupported)
    }
}

impl Linux {
    pub fn startup_installed() -> Result<bool> {
        match fs::read_to_string(config_path()?) {
            Ok(s) => Ok(s.lines().any(|line| line.starts_with("Exec="))
                && !s.lines().any(|line| line.trim() == "Hidden=true")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

fn write_startup(path: &Path, value: bool, dir: Option<&Path>) -> Result<()> {
    if !value {
        if let Err(e) = fs::remove_file(path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        return Ok(());
    }
    let data = entry(&env::current_exe()?, dir)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let meta = out.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
    }
    out.set_len(0)?;
    out.write_all(data.as_bytes())?;
    Ok(())
}

impl Desktop for Linux {
    type Target = x11::Target;
    type Popup = x11::Popup;
    type Permit = daemon::Permit;
    type SecretPermit = daemon::Permit;
    type Ocr = NoOcr;
    fn resolve_language(locale: Locale) -> Language {
        let tag = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|key| env::var(key).ok().filter(|s| !s.is_empty()));
        locale.resolve_tag(tag.as_deref())
    }
    fn clipboard_sequence() -> u32 {
        SEQUENCE.load(Ordering::Acquire)
    }
    fn open_logs(path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)?;
        let dir = path.canonicalize()?;
        let status = Command::new("xdg-open").arg(dir).status()?;
        if !status.success() {
            return Err(io::Error::other(format!("xdg-open: {status}")));
        }
        Ok(())
    }
    fn startup_enabled(dir: Option<&Path>) -> Result<bool> {
        match fs::read_to_string(config_path()?) {
            Ok(text) => Ok(text == entry(&env::current_exe()?, dir)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn set_startup(value: bool, dir: Option<&Path>) -> Result<()> {
        let path = config_path()?;
        write_startup(&path, value, dir)
    }
    fn wait_for_exit(pid: u32) -> Result<()> {
        if pid == 0 || pid == std::process::id() {
            return Ok(());
        }
        let start = Instant::now();
        let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
        while let Ok(stat) = fs::read_to_string(&stat_path) {
            // Unreaped zombies still have a /proc/<pid> directory; state 'Z' or 'X' means exited.
            if stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .is_some_and(|state| matches!(state, "Z" | "X" | "x"))
            {
                break;
            }
            if start.elapsed() > Duration::from_secs(15) {
                return Err(Error::Busy);
            }
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

// The compositor owns activation. Only GPUI receives Wayland focus notifications.
pub mod surface {
    use std::sync::atomic::{AtomicBool, Ordering};
    static VISIBLE: AtomicBool = AtomicBool::new(false);
    static FOCUSED: AtomicBool = AtomicBool::new(false);
    pub fn focus(value: bool) {
        FOCUSED.store(value, Ordering::Release);
    }
    pub(crate) fn show() {
        VISIBLE.store(true, Ordering::Release);
    }
    pub(crate) fn hide() {
        VISIBLE.store(false, Ordering::Release);
        focus(false);
    }
    pub(crate) fn visible() -> bool {
        VISIBLE.load(Ordering::Acquire)
    }
    pub(crate) fn focused() -> bool {
        FOCUSED.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn autostart_can_be_enabled_and_removed_without_following_links() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("autostart/dittors.desktop");
        write_startup(&file, true, Some(tmp.path()))?;
        assert_eq!(
            fs::read_to_string(&file)?,
            entry(&env::current_exe()?, Some(tmp.path()))?
        );
        write_startup(&file, false, None)?;
        write_startup(&file, false, None)?;
        assert!(!file.try_exists()?);
        let other = tmp.path().join("other");
        fs::write(&other, "keep")?;
        fs::hard_link(&other, &file)?;
        assert!(write_startup(&file, true, None).is_err());
        assert_eq!(fs::read(&other)?, b"keep");
        Ok(())
    }

    #[test]
    fn autostart_quotes_arguments_and_rejects_desktop_entry_injection() -> Result<()> {
        let s = entry(
            Path::new("/path with spaces/bin"),
            Some(Path::new("/100%/\"x$")),
        )?;
        assert!(s.contains(r#"Exec="/path with spaces/bin" --data-dir "/100%%/\\"x\\$""#));
        assert!(quote(Path::new("/a\nExec=bad")).is_err());
        Ok(())
    }

    #[test]
    fn portal_save_response_parses_uris_and_cancellations() -> Result<()> {
        assert_eq!(
            portal_request_path(":1.42", "tok_1"),
            "/org/freedesktop/portal/desktop/request/1_42/tok_1"
        );
        assert_eq!(parse_portal_save(1, &HashMap::new())?, None);
        assert!(parse_portal_save(2, &HashMap::new()).is_err());
        let mut results = HashMap::new();
        results.insert(
            "uris".to_owned(),
            OwnedValue::try_from(Value::from(vec!["file:///tmp/my%20clip.png"])).unwrap(),
        );
        assert_eq!(
            parse_portal_save(0, &results)?,
            Some(PathBuf::from("/tmp/my clip.png"))
        );
        Ok(())
    }
}
