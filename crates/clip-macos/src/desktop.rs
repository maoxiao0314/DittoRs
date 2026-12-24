use std::{
    env,
    ffi::c_void,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use clip_core::{
    i18n::{Language, Locale},
    model::ClipItem,
};
use clip_platform::{
    Config, Desktop, Error, Foreground, PasteKeys, PasteOutcome, Placement, Result, await_paste,
    engine::CapturePermit,
};
use objc2::rc::Retained;
use objc2_app_kit::NSRunningApplication;
use rustix::process::{Pid, test_kill_process};

use crate::{MacOS, native, ocr, pasteboard, popup};

clip_core::messages! {
    no_home => "Set HOME to manage login startup.", "请先设置 HOME 以管理登录自启。";
    invalid_path => "Invalid login startup path.", "登录自启路径无效。";
}

unsafe extern "C" {
    fn dt_prefer_chinese() -> bool;
    fn dt_trusted() -> bool;
    fn dt_drain_main_once() -> bool;
    fn dt_front(app: *mut u8, capacity: usize, pid: *mut u32) -> *mut c_void;
    fn dt_foreground(pid: u32, identity: *const c_void) -> bool;
    fn dt_activate(pid: u32, identity: *const c_void) -> bool;
    fn dt_modifiers_held() -> bool;
    fn dt_paste(
        pid: u32,
        identity: *const c_void,
        sequence: u32,
        shift: bool,
        insert: bool,
    ) -> bool;
}

pub(crate) fn drain_main_once() -> bool {
    // SAFETY: Safely pumps the main runloop one step when called on the main thread.
    unsafe { dt_drain_main_once() }
}

pub fn trusted() -> bool {
    // SAFETY: AXIsProcessTrusted is a read-only check with no prompt or pointers.
    unsafe { dt_trusted() }
}

#[derive(Clone)]
pub struct Target {
    captured: Instant,
    pid: u32,
    identity: Option<Retained<NSRunningApplication>>,
    app: String,
}

impl Target {
    fn identity(&self) -> *const c_void {
        self.identity
            .as_ref()
            .map_or(std::ptr::null(), |app| Retained::as_ptr(app).cast())
    }
}

impl Foreground for Target {
    fn snapshot() -> Result<Self> {
        let mut target = Self::detached();
        let mut name = [0; 1024];
        // SAFETY: The bridge fills both outputs synchronously, returning either null
        // or a +1 NSRunningApplication that Retained takes ownership of.
        target.identity = unsafe {
            Retained::from_raw(dt_front(name.as_mut_ptr(), name.len(), &mut target.pid).cast())
        };
        if let Some(end) = name.iter().position(|&ch| ch == 0) {
            target.app = String::from_utf8_lossy(&name[..end]).into_owned();
        }
        Ok(target)
    }
    fn detached() -> Self {
        Self {
            captured: Instant::now(),
            pid: 0,
            identity: None,
            app: String::new(),
        }
    }
    fn captured_at(&self) -> Instant {
        self.captured
    }
    fn app(&self) -> &str {
        &self.app
    }
    fn pid(&self) -> u32 {
        self.pid
    }
    fn placement(&self, width: i32, height: i32) -> Result<Placement> {
        popup::placement(width, height)
    }
    fn is_foreground(&self) -> bool {
        // SAFETY: The retained application stays alive throughout this synchronous comparison.
        unsafe { dt_foreground(self.pid, self.identity()) }
    }
    fn restore(&self) -> bool {
        // SAFETY: The bridge borrows the retained application only for this call and checks it is live.
        unsafe { dt_activate(self.pid, self.identity()) }
    }
}

pub fn send_paste(
    target: &Target,
    config: &Config,
    sequence: u32,
    current: impl Fn() -> bool,
) -> Result<PasteOutcome> {
    if !current() || !trusted() {
        return Ok(PasteOutcome::InputBlocked);
    }
    if !target.is_foreground() && !target.restore() {
        return Ok(PasteOutcome::FocusLost);
    }
    let rule = config.rule(target.app());
    // Activation is asynchronous. Allow the original foreground grace interval,
    // but once acquired never send to a target that lost focus during the delay.
    let focused = std::cell::Cell::new(false);
    let outcome = await_paste(
        rule.delay_ms,
        || {
            Ok(if !current() {
                Some(PasteOutcome::InputBlocked)
            } else if sequence == 0 || pasteboard::sequence() != sequence {
                Some(PasteOutcome::ClipboardChanged)
            } else if focused.replace(target.is_foreground()) && !focused.get() {
                Some(PasteOutcome::FocusLost)
            } else {
                None
            })
        },
        || {
            // SAFETY: Reads only the combined modifier flags of the current user session.
            Ok(focused.get() && !unsafe { dt_modifiers_held() })
        },
    )?;
    if let Some(outcome) = outcome {
        return Ok(match outcome {
            PasteOutcome::ModifiersHeld if !focused.get() => PasteOutcome::FocusLost,
            _ => outcome,
        });
    }
    let shift = rule.keys != PasteKeys::CtrlV;
    let insert = rule.keys == PasteKeys::ShiftInsert;
    // SAFETY: Native code rechecks process identity, focus, permission and pasteboard generation
    // directly before posting both CGEvents to the requested process only.
    Ok(
        if unsafe { dt_paste(target.pid, target.identity(), sequence, shift, insert) } {
            PasteOutcome::Sent
        } else {
            PasteOutcome::InputBlocked
        },
    )
}

const LABEL: &str = "io.github.maoxiao0314.dittors";

fn startup_path() -> Result<PathBuf> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(Error::Invalid(no_home()))?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

fn agent(exe: &Path, dir: Option<&Path>) -> Result<String> {
    fn path(p: &Path) -> Result<String> {
        let value = p
            .to_str()
            .filter(|s| !s.chars().any(char::is_control))
            .ok_or(Error::Invalid(invalid_path()))?;
        Ok(value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"))
    }
    let mut args = format!("<string>{}</string>", path(exe)?);
    if let Some(dir) = dir {
        args.push_str(&format!(
            "<string>--data-dir</string><string>{}</string>",
            path(dir)?
        ));
    }
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array>{args}</array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
    ))
}

fn write_startup(file: &Path, enabled: bool, dir: Option<&Path>) -> Result<()> {
    if !enabled {
        if let Err(e) = fs::remove_file(file)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        return Ok(());
    }
    let contents = agent(&env::current_exe()?, dir)?;
    let parent = file.parent().ok_or(Error::Invalid(invalid_path()))?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(contents.as_bytes())?;
    tmp.persist(file).map_err(|e| e.error)?;
    Ok(())
}

impl MacOS {
    pub fn accessibility_trusted() -> bool {
        trusted()
    }
    pub fn startup_installed() -> Result<bool> {
        Ok(startup_path()?.try_exists()?)
    }
}

impl Desktop for MacOS {
    type Target = Target;
    type Popup = popup::Popup;
    type Permit = CapturePermit;
    type SecretPermit = CapturePermit;
    type Ocr = ocr::Ocr;

    fn enable_dpi() -> Result<()> {
        Ok(())
    }
    fn resolve_language(locale: Locale) -> Language {
        // SAFETY: NSLocale is queried synchronously under a local autorelease pool.
        let chinese = unsafe { dt_prefer_chinese() };
        match locale {
            Locale::Auto if chinese => Language::ZhCn,
            Locale::ZhCn => Language::ZhCn,
            _ => Language::En,
        }
    }
    fn show_error(message: &str) {
        let _ = writeln!(io::stderr(), "DittoRs: {message}");
    }
    fn taskbar_foreground() -> bool {
        false
    }
    fn clipboard_sequence() -> u32 {
        pasteboard::sequence()
    }
    fn process_permissions() -> Result<(bool, u32)> {
        Err(Error::Unsupported)
    }
    fn installed_languages() -> Result<Vec<String>> {
        ocr::installed_languages()
    }
    fn start_drag(
        _item: Box<ClipItem>,
        _on_error: impl FnOnce(Error) + Send + 'static,
    ) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn open_logs(path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)?;
        let status = Command::new("/usr/bin/open")
            .arg(path.canonicalize()?)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("open: {status}")))
        }
    }
    fn startup_enabled(dir: Option<&Path>) -> Result<bool> {
        match fs::read_to_string(startup_path()?) {
            Ok(contents) => Ok(contents == agent(&env::current_exe()?, dir)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn set_startup(value: bool, dir: Option<&Path>) -> Result<()> {
        write_startup(&startup_path()?, value, dir)
    }
    fn wait_for_exit(pid: u32) -> Result<()> {
        if pid == 0 || pid == std::process::id() {
            return Ok(());
        }
        let pid = Pid::from_raw(i32::try_from(pid).map_err(native)?).ok_or(Error::Unsupported)?;
        let start = Instant::now();
        loop {
            match test_kill_process(pid) {
                Err(rustix::io::Errno::SRCH) => return Ok(()),
                Err(e) => return Err(native(e)),
                Ok(()) if start.elapsed() > Duration::from_secs(15) => return Err(Error::Busy),
                Ok(()) => thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_target_cannot_activate_a_process_by_pid_alone() {
        let mut target = Target::detached();
        target.pid = std::process::id();
        assert!(!target.is_foreground());
        assert!(!target.restore());
    }

    #[test]
    fn launch_agent_escapes_paths_and_removes_idempotently() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let plist = tmp
            .path()
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist"));
        let data = tmp.path().join("中文 & <clips>");
        write_startup(&plist, true, Some(&data))?;
        let xml = fs::read_to_string(&plist)?;
        assert!(xml.contains("中文 &amp; &lt;clips&gt;"));
        assert!(xml.contains("<string>--data-dir</string>"));
        assert!(
            Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&plist)
                .status()?
                .success()
        );
        write_startup(&plist, true, None)?;
        assert!(!fs::read_to_string(&plist)?.contains("--data-dir"));
        write_startup(&plist, false, None)?;
        write_startup(&plist, false, None)?;
        assert!(!plist.try_exists()?);
        Ok(())
    }
}
