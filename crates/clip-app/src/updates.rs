//! Release notes are untrusted display text. URLs and install commands never come from the body.
#[cfg(windows)]
pub mod installer;

use crate::{Message, i18n::about as t};
use async_channel::Sender;
use gpui_kit::{AppContext, AsyncApp, Task};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub(super) const DAY: Duration = Duration::from_secs(86400);
const ENDPOINT: &str = "https://api.github.com/repos/maoxiao0314/DittoRs/releases/latest";
const LIMIT: usize = 1_048_576;

#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    New(Release),
    Current,
    Failed,
    NotDue,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Status {
    Checking,
    Failed,
    Current,
}

impl Status {
    pub fn text(self) -> &'static str {
        match self {
            Self::Checking => t::checking(),
            Self::Failed => t::failed(),
            Self::Current => t::current(),
        }
    }
}

pub(super) fn version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.split('.');
    let mut values = [0; 3];
    for v in &mut values {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|c| c.is_ascii_digit())
            || (part.starts_with('0') && part.len() > 1)
        {
            return None;
        }
        *v = part.parse().ok()?;
    }
    parts.next().is_none().then_some(values)
}

fn classify(body: &[u8], installed: &str) -> Option<Check> {
    let json: serde_json::Value = serde_json::from_slice(body).ok()?;
    let number = stable_number(&json)?;
    Some(if version(number)? > version(installed)? {
        Check::New(Release::new(
            number,
            json["body"].as_str().unwrap_or_default(),
        ))
    } else {
        Check::Current
    })
}

fn stable_number(json: &serde_json::Value) -> Option<&str> {
    if json["draft"] != false || json["prerelease"] != false {
        return None;
    }
    json["tag_name"].as_str()?.strip_prefix('v')
}

pub const NOTES_LIMIT: usize = 8192;
pub const INSTALLED_NOTES: &str = include_str!(concat!(env!("OUT_DIR"), "/release-notes.md"));

#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub body: String,
}

impl Release {
    pub fn new(version: &str, body: &str) -> Self {
        let end = body.floor_char_boundary(NOTES_LIMIT);
        let mut body_text = body[..end].to_owned();
        body_text.retain(|c| {
            c == '\n'
                || !(c.is_control()
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        });
        if end < body.len() {
            body_text.truncate(body_text.floor_char_boundary(NOTES_LIMIT - '…'.len_utf8()));
            body_text.push('…');
        }
        Self {
            version: version.to_owned(),
            body: body_text,
        }
    }
}

// Resolve at display time so a language change does not trigger a second request.
pub fn notes(body: &str, language: clip_core::i18n::Language) -> String {
    let heading = if language == clip_core::i18n::Language::ZhCn {
        "### 简体中文"
    } else {
        "### English"
    };
    let section = |name: &str| {
        body.lines()
            .skip_while(|s| s.trim() != name)
            .skip(1)
            .take_while(|s| !s.starts_with("### "))
            .collect::<Vec<_>>()
    };
    let mut lines = section(heading);
    if lines.is_empty() {
        lines = section(if heading == "### English" {
            "### 简体中文"
        } else {
            "### English"
        });
    }
    if lines.is_empty() {
        // Earlier releases mixed setup links and platform details with the change list.
        lines = body.lines().filter(|s| s.starts_with("- ")).collect();
        if lines.is_empty() {
            lines = body.lines().collect();
        }
    }
    lines
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.strip_prefix("- ")
                .map_or_else(|| s.to_owned(), |item| format!("• {item}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .replace("**", "")
        .replace('`', "")
}

pub(crate) fn curl() -> Option<Command> {
    #[cfg(windows)]
    {
        crate::Host::system_curl()
    }
    #[cfg(not(windows))]
    {
        [
            "/usr/bin/curl",
            "/bin/curl",
            "/run/current-system/sw/bin/curl",
        ]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .map(Command::new)
    }
}

fn metadata() -> Option<Vec<u8>> {
    let response = curl()?
        .args([
            "-q",
            "--fail",
            "--silent",
            "--proto",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "12",
            "--max-filesize",
            &LIMIT.to_string(),
            "--user-agent",
            "DittoRs",
            ENDPOINT,
        ])
        .output()
        .ok()?;
    if !response.status.success() || response.stdout.len() > LIMIT {
        return None;
    }
    Some(response.stdout)
}

fn fetch() -> Option<Check> {
    classify(&metadata()?, CURRENT)
}

fn automatic(dir: &Path, request: impl FnOnce() -> Option<Check>) -> Check {
    let marker = dir.join(".last-update-check");
    match fs::symlink_metadata(&marker) {
        Ok(m) if !m.is_file() => return Check::Failed,
        Ok(m)
            if m.modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < DAY) =>
        {
            return Check::NotDue;
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Check::Failed,
        _ => {}
    }
    // Replace the directory entry without truncating a file linked into a portable profile.
    if tempfile::NamedTempFile::new_in(dir)
        .and_then(|f| f.persist(marker).map_err(|e| e.error))
        .is_err()
    {
        return Check::Failed;
    }
    request().unwrap_or(Check::Failed)
}

pub(super) const FIRST_CHECK: Duration = Duration::from_secs(30);

pub fn schedule(enabled: bool, ui: Sender<Message>, cx: &AsyncApp) -> Option<Task<()>> {
    enabled.then(|| {
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            executor.timer(FIRST_CHECK).await;
            while ui.try_send(Message::AutomaticCheck).is_ok() {
                executor.timer(DAY).await;
            }
        })
    })
}

// Only the profile owner runs network checks. The foreground controller uses
// GPUI's background executor, while the optional daemon has no renderer.
#[derive(Default)]
pub struct Checks {
    checking: bool,
    manual: bool,
}

impl Checks {
    pub fn manual_pending(&self) -> bool {
        self.manual
    }

    pub fn request(
        &mut self,
        manual: bool,
        enabled: bool,
        dir: &Path,
        ui: &Sender<Message>,
        cx: Option<&AsyncApp>,
    ) {
        if manual {
            self.manual = true;
            let _ = ui.try_send(Message::UpdateStatus(Status::Checking));
        }
        if !self.checking && (manual || enabled) {
            self.checking = true;
            start(manual, dir.to_owned(), ui.clone(), cx);
        }
    }

    pub fn complete(
        &mut self,
        result: Check,
        enabled: bool,
        dir: &Path,
        ui: &Sender<Message>,
        cx: Option<&AsyncApp>,
    ) {
        if self.manual && result == Check::NotDue {
            start(true, dir.to_owned(), ui.clone(), cx);
            return;
        }
        self.checking = false;
        let manual = std::mem::take(&mut self.manual);
        if manual || (enabled && matches!(result, Check::New(_))) {
            let _ = ui.try_send(match result {
                Check::New(release) => {
                    let _ = ui.try_send(Message::Notice(format!(
                        "{} {}",
                        t::available(),
                        release.version
                    )));
                    Message::Available(release)
                }
                Check::Current => Message::UpdateStatus(Status::Current),
                Check::Failed => Message::UpdateStatus(Status::Failed),
                Check::NotDue => return,
            });
        }
    }
}

fn start(manual: bool, dir: PathBuf, ui: Sender<Message>, cx: Option<&AsyncApp>) {
    let reply = ui.clone();
    let check = move || {
        let result = if manual {
            fetch().unwrap_or(Check::Failed)
        } else {
            automatic(&dir, fetch)
        };
        let _ = reply.try_send(Message::Checked(result));
    };
    if let Some(cx) = cx {
        cx.background_spawn(async move { check() }).detach();
    } else if std::thread::Builder::new()
        .name("release-check".into())
        .spawn(check)
        .is_err()
    {
        let _ = ui.try_send(Message::Checked(Check::Failed));
    }
}

pub fn backend() -> &'static str {
    #[cfg(windows)]
    {
        "Win32"
    }
    #[cfg(target_os = "macos")]
    {
        "AppKit"
    }
    #[cfg(target_os = "linux")]
    if crate::Host::wayland() {
        "Wayland"
    } else {
        "X11"
    }
}

pub fn diagnostics(dir: &Path, dpi: u32) -> String {
    #[cfg(target_os = "linux")]
    let protocol = crate::Host::protocol().unwrap_or("unavailable");
    #[cfg(not(target_os = "linux"))]
    let protocol = backend();
    let storage = match clip_store::backup::inspect(dir) {
        Ok(h) if h.wal && h.orphans == 0 => "OK (WAL, CAS)",
        Ok(_) => "check WAL / CAS",
        Err(_) => "unavailable",
    };
    format!(
        "DittoRs {CURRENT}\nOS: {} ({})\nDPI: {dpi}\nBackend: {}\nStorage: {storage}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        backend_label(backend(), protocol)
    )
}

fn backend_label(name: &str, protocol: &str) -> String {
    if name == protocol || protocol.is_empty() {
        name.to_owned()
    } else {
        format!("{name} ({protocol})")
    }
}

pub fn portable(exe: &Path) -> bool {
    exe.with_file_name("portable.flag").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notes_follow_the_ui_language_without_fetching_links() {
        use clip_core::i18n::Language::*;
        let json = serde_json::json!({
            "draft": false, "prerelease":false, "tag_name":"v2.0.0",
            "body":"### English\r\n- **Search**\r\n### 简体中文\r\n- 搜索\r\n### Verification\n[Link](https://example.org)"
        });
        let Some(Check::New(offer)) = classify(json.to_string().as_bytes(), "1.0.0") else {
            panic!("missing release")
        };
        assert_eq!(notes(&offer.body, ZhCn), "• 搜索");
        assert_eq!(notes(&offer.body, En), "• Search");
        assert_eq!(notes("### English\n- One", ZhCn), "• One");
        assert_eq!(
            notes("Older release\n- Two\n[More](https://example.org)", En),
            "• Two"
        );
        assert!(notes("", ZhCn).is_empty());
        assert!(!INSTALLED_NOTES.contains("\n## v"));
        let english = notes(INSTALLED_NOTES, En);
        let chinese = notes(INSTALLED_NOTES, ZhCn);
        assert!(!english.is_empty() && !chinese.is_empty());
        assert_ne!(english, chinese);
        assert!(!english.contains("### Verification") && !chinese.contains("### Verification"));
    }

    #[test]
    fn notes_are_utf8_bounded_and_strip_control_characters() {
        let text = format!("\u{202e}abc\u{0}{}", "图".repeat(NOTES_LIMIT));
        let offer = Release::new("9.8.7", &text);
        assert!(offer.body.starts_with("abc图") && offer.body.ends_with('…'));
        assert!(offer.body.len() <= NOTES_LIMIT);
    }

    #[test]
    fn release_versions_are_numeric_and_untrusted_tag_paths_are_rejected() {
        let check = |tag: &str| {
            classify(
                serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false})
                    .to_string()
                    .as_bytes(),
                "0.9.0",
            )
        };
        assert_eq!(
            check("v0.10.0"),
            Some(Check::New(Release::new("0.10.0", "")))
        );
        assert_eq!(check("v0.9.0"), Some(Check::Current));
        assert_eq!(check("v0.8.99"), Some(Check::Current));
        for invalid in [
            "v1.0",
            "v1.0.0-beta",
            "v1.0.0/../../foo",
            "v+1.0.0",
            "1.0.0",
            "v01.2.3",
        ] {
            assert!(check(invalid).is_none());
        }
        assert_eq!(
            classify(
                br#"{"tag_name":"v2.0.0","draft":true,"prerelease":false}"#,
                CURRENT
            ),
            None
        );
    }

    #[test]
    fn owner_coalesces_manual_checks_and_discards_disabled_background_results()
    -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, rx) = async_channel::unbounded();
        let mut checks = Checks::default();
        checks.request(false, false, dir.path(), &ui, None);
        assert!(!checks.checking && rx.is_empty());
        checks.checking = true;
        checks.complete(
            Check::New(Release::new("9.1.2", "- Hello")),
            false,
            dir.path(),
            &ui,
            None,
        );
        assert!(rx.is_empty());
        checks.checking = true;
        checks.request(true, false, dir.path(), &ui, None);
        assert!(checks.manual_pending());
        assert!(matches!(
            rx.try_recv(),
            Ok(Message::UpdateStatus(Status::Checking))
        ));
        checks.complete(
            Check::New(Release::new("9.1.2", "- Hello")),
            false,
            dir.path(),
            &ui,
            None,
        );
        assert!(matches!(rx.try_recv(), Ok(Message::Notice(_))));
        assert!(
            matches!(rx.try_recv(), Ok(Message::Available(v)) if v.version == "9.1.2" && v.body == "- Hello")
        );
        assert!(!checks.manual_pending() && !checks.checking && rx.is_empty());
        assert!(!dir.path().join(".last-update-check").exists());
        Ok(())
    }

    #[test]
    fn failed_manual_check_is_retryable_and_never_a_success_notice() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, rx) = async_channel::unbounded();
        let mut checks = Checks {
            checking: true,
            manual: true,
        };
        checks.complete(Check::Failed, false, dir.path(), &ui, None);
        assert!(matches!(
            rx.try_recv(),
            Ok(Message::UpdateStatus(Status::Failed))
        ));
        assert!(!checks.checking && !checks.manual_pending() && rx.is_empty());
        Ok(())
    }

    #[test]
    fn diagnostics_only_add_a_distinct_protocol() {
        assert_eq!(backend_label("Win32", "Win32"), "Win32");
        assert_eq!(backend_label("AppKit", "AppKit"), "AppKit");
        assert_eq!(
            backend_label("Wayland", "ext-data-control"),
            "Wayland (ext-data-control)"
        );
    }

    #[test]
    fn portable_guidance_uses_the_marker_next_to_the_binary() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("dittors");
        assert!(!portable(&exe));
        fs::write(dir.path().join("portable.flag"), [])?;
        assert!(portable(&exe));
        Ok(())
    }

    #[test]
    fn periodic_requests_are_opt_in_and_throttled_even_after_failure() -> std::io::Result<()> {
        assert!(!clip_platform::Config::default().check_for_updates);
        let dir = tempfile::tempdir()?;
        assert_eq!(automatic(dir.path(), || None), Check::Failed);
        assert_eq!(
            automatic(dir.path(), || Some(Check::Current)),
            Check::NotDue
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn update_stamp_never_truncates_linked_files() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let other = dir.path().join("unrelated");
        let marker = dir.path().join(".last-update-check");
        fs::write(&other, b"untouched")?;
        std::fs::File::open(&other)?.set_modified(std::time::SystemTime::UNIX_EPOCH)?;
        std::os::unix::fs::symlink(&other, &marker)?;
        assert_eq!(
            automatic(dir.path(), || Some(Check::Current)),
            Check::Failed
        );
        fs::remove_file(&marker)?;
        fs::hard_link(&other, &marker)?;
        assert_eq!(
            automatic(dir.path(), || Some(Check::Current)),
            Check::Current
        );
        assert_eq!(fs::read(&other)?, b"untouched");
        Ok(())
    }

    #[test]
    fn diagnostics_omit_paths_clipboard_and_database_details() -> gpui_kit::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = clip_store::Store::open(dir.path())?;
        db.insert_batch(&[clip_core::model::ClipItem::text("synthetic-canary")])?;
        let text = diagnostics(dir.path(), 144);
        assert!(text.contains("144") && text.contains("OK (WAL, CAS)"));
        assert!(!text.contains("canary") && !text.contains(&*dir.path().to_string_lossy()));
        Ok(())
    }
}
