use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use crate::{
    Anchor, Error, Result, i18n,
    keymap::{Hotkey, Keymap, KeymapSettings, Shortcut},
};
use clip_core::{i18n::Locale, policy::CapturePolicy, privacy::SensitivePolicy};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum PasteKeys {
    #[cfg_attr(target_os = "macos", serde(alias = "Cmd+V"))]
    #[serde(rename = "Ctrl+V")]
    CtrlV,
    #[cfg_attr(target_os = "macos", serde(alias = "Cmd+Shift+V"))]
    #[serde(rename = "Ctrl+Shift+V")]
    CtrlShiftV,
    #[serde(rename = "Shift+Insert")]
    ShiftInsert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteRule {
    pub keys: PasteKeys,
    pub delay_ms: u64,
}

impl PasteKeys {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CtrlV if cfg!(target_os = "macos") => "Cmd+V",
            Self::CtrlShiftV if cfg!(target_os = "macos") => "Cmd+Shift+V",
            Self::CtrlV => "Ctrl+V",
            Self::CtrlShiftV => "Ctrl+Shift+V",
            Self::ShiftInsert => "Shift+Insert",
        }
    }
}

#[derive(Default, Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MiddleClick {
    #[default]
    Off,
    PlainText,
    Pin,
}

#[derive(Default, Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    #[default]
    Standard,
    Compact,
}

#[derive(Default, Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(try_from = "String")]
pub struct HexColor(pub u32);

impl TryFrom<String> for HexColor {
    type Error = &'static str;

    fn try_from(value: String) -> std::result::Result<Self, Self::Error> {
        let Some(hex) = value
            .strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
        else {
            return Err(i18n::color_format());
        };
        u32::from_str_radix(hex, 16)
            .map(Self)
            .map_err(|_| i18n::color_value())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Colors {
    pub accent: Option<HexColor>,
    pub background: Option<HexColor>,
    pub foreground: Option<HexColor>,
    pub muted: Option<HexColor>,
    pub muted_foreground: Option<HexColor>,
    pub border: Option<HexColor>,
    pub selection: Option<HexColor>,
}

// The wire names, runtime fields and defaults live together. Only fields that
// need unit conversion, merging or legacy aliases have separate representations.
macro_rules! schema {
    (shared {$($field:ident : $ty:ty = $value:expr,)*}
     wire {$($wire:ident : $wire_ty:ty,)*}) => {
        #[derive(Deserialize, Default)]
        #[serde(default, deny_unknown_fields)]
        struct Settings {
            $($field: Option<$ty>,)*
            $($wire: $wire_ty,)*
        }

        /// TOML names shared by the parser and comment-preserving settings editor.
        pub mod config_fields {
            $(pub const fn $field() -> &'static str { stringify!($field) })*
            $(pub const fn $wire() -> &'static str { stringify!($wire) })*
        }

        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Config {
            $(pub $field: $ty,)*
            pub policy: CapturePolicy,
            pub hotkey: Hotkey,
            pub queue_hotkey: Hotkey,
            pub plain_hotkey: Option<Hotkey>,
            pub pause_hotkey: Option<Hotkey>,
            pub keymap: Keymap,
            pub ephemeral_ttl: Duration,
            pub vault_timeout: Duration,
            app_rules: BTreeMap<String, PasteRule>,
            disabled: BTreeSet<String>,
        }

        impl Default for Config {
            fn default() -> Self {
                let (policy, app_rules) = default_rules();
                Self {
                    $($field: $value,)*
                    policy,
                    app_rules,
                    hotkey: Shortcut::History.default_key(),
                    queue_hotkey: Shortcut::Queue.default_key(),
                    plain_hotkey: None,
                    pause_hotkey: None,
                    keymap: Keymap::default(),
                    ephemeral_ttl: Duration::from_secs(60),
                    vault_timeout: Duration::from_secs(300),
                    disabled: BTreeSet::new(),
                }
            }
        }

        impl Settings {
            fn apply_fields(&mut self, config: &mut Config) {
                $(if let Some(value) = self.$field.take() { config.$field = value; })*
            }
        }
    }
}

schema! {
    shared {
        language: Locale = Locale::Auto,
        separator: String = "\r\n".into(),
        theme: ThemeMode = ThemeMode::System,
        colors: Colors = Colors::default(),
        anchor: Anchor = Anchor::Caret,
        hide_on_blur: bool = true,
        floating_capsule: bool = false,
        check_for_updates: bool = false,
        sensitive_policy: SensitivePolicy = SensitivePolicy::Skip,
        ocr_enabled: bool = true,
        ocr_language: String = "auto".into(),
        ocr_model: String = String::new(),
        preview: bool = false,
        plain_text: bool = false,
        single_click: bool = false,
        middle_click: MiddleClick = MiddleClick::Off,
        remember_size: bool = true,
        remember_history_position: bool = false,
        hide_pinned: bool = false,
        floating_preview: bool = true,
        width: u32 = Self::DEFAULT_SIZE.0,
        height: u32 = Self::DEFAULT_SIZE.1,
        density: Density = Density::Standard,
        show_numbers: bool = true,
        idle_unload_ui_secs: u64 = 0,
        max_days: u32 = 0,
        max_items: usize = 0,
    }
    wire {
        hotkey: Option<String>,
        queue_hotkey: Option<String>,
        hotkeys: BTreeMap<Shortcut, String>,
        keymap: KeymapSettings,
        ephemeral_ttl_secs: Option<u32>,
        vault_timeout_secs: Option<u32>,
        debounce_ms: Option<u32>,
        max_format_bytes: Option<usize>,
        max_total_bytes: Option<usize>,
        privacy: clip_core::policy::PrivacySettings,
        ignore_unknown_source: bool,
        blocked_apps: Vec<String>,
        blocked_formats: Vec<String>,
        custom_formats: Vec<String>,
        app_rules: BTreeMap<String, AppRule>,
    }
}

// Process, paste chord, paste delay (ms), and optional capture debounce override (ms).
const BUILTIN_RULES: &[(&str, PasteKeys, u64, Option<u32>)] = {
    use PasteKeys::*;
    &[
        ("brave.exe", CtrlV, 0, Some(80)),
        ("chrome.exe", CtrlV, 0, Some(80)),
        ("excel.exe", CtrlV, 0, Some(80)),
        ("firefox.exe", CtrlV, 0, Some(80)),
        ("msedge.exe", CtrlV, 0, Some(80)),
        ("opera.exe", CtrlV, 0, Some(80)),
        ("windowsterminal.exe", CtrlShiftV, 0, None),
        ("mintty.exe", ShiftInsert, 0, None),
        ("pwsh.exe", ShiftInsert, 0, None),
        ("cmd.exe", ShiftInsert, 0, None),
        ("mstsc.exe", CtrlV, 100, None),
        ("vmware.exe", CtrlV, 100, None),
    ]
};

fn builtin_rules() -> impl Iterator<Item = (&'static str, PasteKeys, u64, Option<u32>)> {
    let rules = BUILTIN_RULES.iter().copied();
    #[cfg(target_os = "linux")]
    let rules = rules.chain(
        [
            "alacritty",
            "kitty",
            "wezterm-gui",
            "ghostty",
            "gnome-terminal",
            "gnome-terminal-server",
            "gnome-terminal-", // Linux comm can truncate the server name.
            "konsole",
            "foot",
            "tilix",
            "xfce4-terminal",
        ]
        .into_iter()
        .map(|name| (name, PasteKeys::CtrlShiftV, 0, None)),
    );
    #[cfg(target_os = "macos")]
    let rules = rules.chain(
        [
            "com.apple.terminal",
            "com.googlecode.iterm2",
            "dev.warp.warp-stable",
            "com.mitchellh.ghostty",
            "net.kovidgoyal.kitty",
        ]
        .into_iter()
        .map(|name| (name, PasteKeys::CtrlV, 0, None)),
    );
    rules
}

fn default_rules() -> (CapturePolicy, BTreeMap<String, PasteRule>) {
    let mut policy = CapturePolicy::default();
    let mut rules = BTreeMap::new();
    for (name, keys, delay_ms, debounce) in builtin_rules() {
        rules.insert(name.into(), PasteRule { keys, delay_ms });
        if let Some(ms) = debounce {
            policy
                .app_debounce
                .push((name.into(), Duration::from_millis(ms.into())));
        }
    }
    (policy, rules)
}

pub fn normalize_process(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty()
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return Err(Error::Config(i18n::invalid_process().into()));
    }
    Ok(name.to_lowercase())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppRule {
    #[serde(default)]
    disabled: bool,
    keys: Option<PasteKeys>,
    delay_ms: Option<u32>,
    debounce_ms: Option<u32>,
}

impl Config {
    pub fn active_ocr_language<'a>(&self, installed: &'a [String]) -> Option<&'a str> {
        crate::select_ocr_language(installed, &self.ocr_language)
    }

    pub const DEFAULT_SIZE: (u32, u32) = (660, 540);

    pub fn popup_size(&self) -> (u32, u32) {
        if self.remember_size {
            (self.width, self.height)
        } else {
            Self::DEFAULT_SIZE
        }
    }

    pub const MIN_SIZE: (u32, u32) = (336, 256);
    pub const MAX_SIZE: (u32, u32) = (8192, 8192);
    pub fn parse(text: &str) -> Result<Self> {
        Self::parse_named(text, "config.toml")
    }

    pub fn parse_named(text: &str, source: &str) -> Result<Self> {
        toml_edit::de::from_str(text)
            .map_err(|e| {
                // Parser diagnostics can echo an entire line of private configuration into a toast.
                let message = match e.span() {
                    Some(span) => {
                        let line = 1 + text.as_bytes()[..span.start]
                            .iter()
                            .filter(|&&b| b == b'\n')
                            .count();
                        i18n::config_line(line)
                    }
                    None => i18n::invalid_config().into(),
                };
                Error::Config(message)
            })
            .and_then(Self::from_settings)
            .map_err(|err| match err {
                Error::Config(reason) => Error::Config(format!("{source}: {reason}")),
                other => Error::Config(format!("{source}: {other}")),
            })
    }

    fn from_settings(mut s: Settings) -> Result<Self> {
        let mut config = Self::default();
        s.apply_fields(&mut config);
        if config.ocr_language.eq_ignore_ascii_case("auto") {
            config.ocr_language = "auto".into();
        } else if config.ocr_language.len() > 63
            || !config.ocr_language.split('-').enumerate().all(|(i, part)| {
                if i == 0 {
                    (2..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphabetic())
                } else {
                    (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
                }
            })
        {
            return Err(Error::Config(i18n::ocr_language().into()));
        }
        // A backup may be restored on another OS. Check file access only on the OCR worker.
        if !config.ocr_model.is_empty()
            && (config.ocr_model.chars().any(char::is_control)
                || !matches!(
                    config.ocr_model.rsplit_once('.'),
                    Some((_, "traineddata" | "onnx" | "rten"))
                ))
        {
            return Err(Error::Config(i18n::ocr_model().into()));
        }
        if config.separator.contains('\0') {
            return Err(Error::Config(i18n::separator().into()));
        }
        if !(Self::MIN_SIZE.0..=Self::MAX_SIZE.0).contains(&config.width)
            || !(Self::MIN_SIZE.1..=Self::MAX_SIZE.1).contains(&config.height)
        {
            return Err(Error::Config(i18n::work_area().into()));
        }
        config.apply_shortcuts(
            s.hotkeys,
            s.keymap,
            [
                (Shortcut::History, s.hotkey),
                (Shortcut::Queue, s.queue_hotkey),
            ],
        )?;
        for (ttl, seconds) in [
            (&mut config.ephemeral_ttl, s.ephemeral_ttl_secs),
            (&mut config.vault_timeout, s.vault_timeout_secs),
        ] {
            if let Some(seconds) = seconds {
                if seconds == 0 {
                    return Err(Error::Config(i18n::timeout().into()));
                }
                *ttl = Duration::from_secs(seconds.into());
            }
        }
        let policy = &mut config.policy;
        policy.privacy = clip_core::policy::PrivacyRules::compile(s.privacy)
            .ok_or_else(|| Error::Config(i18n::privacy_rules().into()))?;
        policy.ignore_unknown_source = s.ignore_unknown_source;
        let mut blocked = BTreeSet::new();
        for name in s.blocked_apps {
            let name = normalize_process(&name)?;
            if !blocked.insert(name.clone()) {
                return Err(Error::Config(i18n::duplicate_block().into()));
            }
            policy.blocked_apps.push(name);
        }
        for list in [&s.blocked_formats, &s.custom_formats] {
            if list
                .iter()
                .any(|name| name.trim().is_empty() || name.contains('\0'))
            {
                return Err(Error::Config(i18n::invalid_config().into()));
            }
        }
        policy.blocked_formats = s.blocked_formats;
        policy.custom_formats = s.custom_formats;
        if let Some(ms) = s.debounce_ms {
            policy.debounce = Duration::from_millis(ms.into());
        }
        if let Some(bytes) = s.max_format_bytes {
            policy.max_format_bytes = bytes;
        }
        if let Some(bytes) = s.max_total_bytes {
            policy.max_total_bytes = bytes;
        }
        if policy.max_total_bytes > 0 && policy.max_format_bytes > policy.max_total_bytes {
            return Err(Error::Config(i18n::invalid_config().into()));
        }
        let mut configured = BTreeSet::new();
        for (app, entry) in s.app_rules {
            let app = normalize_process(&app)?;
            if !configured.insert(app.clone()) {
                return Err(Error::Config(i18n::duplicate_app().into()));
            }
            if entry.disabled {
                if entry.keys.is_some() || entry.delay_ms.is_some() || entry.debounce_ms.is_some() {
                    return Err(Error::Config(i18n::invalid_config().into()));
                }
                config.app_rules.remove(&app);
                config.policy.app_debounce.retain(|(name, _)| name != &app);
                config.disabled.insert(app);
                continue;
            }
            if let Some(ms) = entry.debounce_ms {
                config.policy.app_debounce.retain(|(name, _)| name != &app);
                config
                    .policy
                    .app_debounce
                    .push((app.clone(), Duration::from_millis(ms.into())));
            }
            if entry.keys.is_none() && entry.delay_ms.is_none() && entry.debounce_ms.is_none() {
                continue;
            }
            let mut rule = config.rule(&app);
            if let Some(keys) = entry.keys {
                rule.keys = keys;
            }
            if let Some(ms) = entry.delay_ms {
                rule.delay_ms = ms.into();
            }
            config.app_rules.insert(app, rule);
        }
        config.policy.app_debounce.sort_unstable();
        Ok(config)
    }

    /// An explicit delay stays fixed even when it equals today's global default.
    pub fn builtin_rule_modified(&self, app: &str) -> Option<bool> {
        let (name, keys, delay_ms, debounce) =
            builtin_rules().find(|r| r.0.eq_ignore_ascii_case(app))?;
        Some(
            self.app_rules.get(name) != Some(&PasteRule { keys, delay_ms })
                || self.debounce_override(name) != debounce,
        )
    }

    pub fn disabled_rules(&self) -> impl Iterator<Item = &str> {
        self.disabled.iter().map(String::as_str)
    }

    fn debounce_override(&self, app: &str) -> Option<u32> {
        self.policy
            .app_debounce
            .iter()
            .find(|(n, _)| clip_core::policy::process_matches(n, app))
            .map(|(_, delay)| delay.as_millis() as u32)
    }

    pub fn debounce_ms(&self, app: &str) -> u32 {
        self.debounce_override(app)
            .unwrap_or(self.policy.debounce.as_millis() as u32)
    }

    pub fn app_rules(&self) -> impl Iterator<Item = (&str, PasteRule)> {
        self.app_rules
            .iter()
            .map(|(name, rule)| (name.as_str(), *rule))
    }

    pub fn rule(&self, app: &str) -> PasteRule {
        let mut buf = [0u8; 128];
        let found = if app.is_ascii()
            && let Some(slot) = buf.get_mut(..app.len())
        {
            slot.copy_from_slice(app.as_bytes());
            slot.make_ascii_lowercase();
            std::str::from_utf8(slot)
                .ok()
                .and_then(|key| self.app_rules.get(key))
        } else {
            self.app_rules.get(&app.to_lowercase())
        };
        found.copied().unwrap_or(PasteRule {
            keys: PasteKeys::CtrlV,
            delay_ms: 0,
        })
    }

    /// Apply a CLI-supplied global history hotkey with the same conflict and
    /// reserved-shortcut validation enforced during config parsing.
    pub fn with_hotkey_override(&mut self, hotkey: Hotkey) -> Result<()> {
        self.keymap.check(hotkey)?;
        for action in [Shortcut::Queue, Shortcut::PlainLatest, Shortcut::Pause] {
            if self.shortcut(action) == Some(hotkey) {
                return Err(Error::Config(i18n::conflict(
                    hotkey,
                    action.label(),
                    Shortcut::History.label(),
                )));
            }
        }
        self.hotkey = hotkey;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn privacy_allowlist_never_disables_system_markers_or_blocked_apps() -> Result<()> {
        let c = Config::parse(
            "blocked_apps=['blocked']\n[privacy]\nallow_keywords=['sample']\nkeywords=['internal']",
        )?;
        assert_eq!(c.policy.privacy.detect("password=sample"), None);
        assert!(c.policy.privacy.detect("internal").is_some());
        let markers = [("Clipboard Viewer Ignore", None)];
        assert!(c.policy.capture_delay("app", &markers).is_none());
        let c = Config::parse("blocked_apps=['blocked']\n[privacy]\nsystem_markers=false")?;
        assert!(c.policy.capture_delay("app", &markers).is_some());
        assert!(c.policy.capture_delay("blocked", &markers).is_none());
        let error = Config::parse("[privacy]\nregex=['(sensitive-sample']").unwrap_err();
        assert!(!error.to_string().contains("sensitive-sample"));
        Ok(())
    }

    #[test]
    fn shipped_config_and_empty_files_have_identical_defaults() -> Result<()> {
        #[cfg(target_os = "macos")]
        let example = include_str!("../../../docs/macos-config.example.toml");
        #[cfg(target_os = "linux")]
        let example = include_str!("../../../docs/linux-config.example.toml");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let example = include_str!("../../../docs/windows-config.example.toml");
        assert_eq!(Config::parse(example)?, Config::default());
        assert_eq!(Config::parse("")?, Config::default());
        let old = Config::parse("remember_size=false")?;
        assert!(!old.remember_history_position && !old.hide_pinned && old.floating_preview);
        assert!(!old.floating_capsule);
        let new = Config::parse(
            "remember_history_position=true\nhide_pinned=true\nfloating_preview=false",
        )?;
        assert!(new.remember_history_position && new.hide_pinned && !new.floating_preview);
        Ok(())
    }

    #[test]
    fn floating_preview_and_capsule_are_independent() -> Result<()> {
        for preview in [false, true] {
            for capsule in [false, true] {
                let config = Config::parse(&format!(
                    "floating_preview={preview}\nfloating_capsule={capsule}"
                ))?;
                assert_eq!(config.floating_preview, preview);
                assert_eq!(config.floating_capsule, capsule);
            }
        }
        Ok(())
    }

    #[test]
    fn idle_ui_unload_is_opt_in() -> Result<()> {
        assert_eq!(Config::parse("")?.idle_unload_ui_secs, 0);
        assert_eq!(
            Config::parse("idle_unload_ui_secs=7")?.idle_unload_ui_secs,
            7
        );
        assert!(Config::parse("idle_unload_ui_secs=-1").is_err());
        Ok(())
    }

    #[test]
    fn legacy_and_new_shortcuts_share_one_validation_path() -> Result<()> {
        let old = Config::parse("hotkey='Ctrl+F8'\nqueue_hotkey='Ctrl+F9'")?;
        let new = Config::parse("[hotkeys]\nhistory='Ctrl+F8'\nqueue='Ctrl+F9'")?;
        assert_eq!(old, new);
        let changed = Config::parse(
            "[hotkeys]\nplain_latest='Ctrl+Alt+P'\npause='Ctrl+Alt+F6'\n[keymap]\nedit='Alt+1'",
        )?;
        assert!(changed.pause_hotkey.is_some() && changed.plain_hotkey.is_some());
        assert_eq!(
            changed.keymap.action(Hotkey::chord("Alt+1")?),
            Some(Shortcut::Edit)
        );
        for bad in [
            "hotkey='Ctrl+F9'\n[hotkeys]\nhistory='Ctrl+F9'",
            "[hotkeys]\npause='Ctrl+Shift+G'",
            "[hotkeys]\nqueue='Ctrl+Q'",
            "[keymap]\nnumbers='ctrl'\nedit='Ctrl+1'",
            "[keymap]\nedit='Shift+Up'",
            "[keymap]\nedit='Ctrl+Alt+2'",
            "[keymap]\nedit='Ctrl+P'",
            "[keymap]\nedit='F3'",
            "[keymap]\nedit='x'",
            #[cfg(not(target_os = "macos"))]
            "[keymap]\nedit='Win+J'",
            "[keymap]\npause='F3'",
            "[hotkeys]\nedit='Ctrl+F5'",
            "[keymap]\nunknown='Ctrl+F5'",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
        let reset = Config::parse("[hotkeys]\nplain_latest=''\npause=''\n[keymap]")?;
        assert_eq!(reset, Config::default());
        for &action in Shortcut::ALL {
            assert_eq!(reset.shortcut(action), action.default_binding());
            if let Some(key) = reset.shortcut(action) {
                assert_eq!(Hotkey::chord(&key.to_string())?, key);
            }
        }
        assert_eq!(
            Hotkey::from_key(",", true, false, false, false)?,
            Hotkey::chord("Ctrl+,")?
        );
        Ok(())
    }

    #[test]
    fn normalized_rules_can_disable_builtin_behavior_and_reject_duplicates() -> Result<()> {
        let c = Config::parse(
            "ignore_unknown_source=true\nblocked_apps=[' PWSH.exe ']\n[app_rules.'Excel.exe']\ndisabled=true",
        )?;
        assert_eq!(c.policy.blocked_apps, ["pwsh.exe"]);
        let inherited = Config::parse("debounce_ms=150")?;
        for (app, _) in inherited.app_rules() {
            assert_eq!(inherited.builtin_rule_modified(app), Some(false));
        }
        assert_eq!(inherited.builtin_rule_modified("custom.exe"), None);
        assert_eq!(inherited.debounce_ms("pwsh.exe"), 150);
        assert_eq!(inherited.debounce_ms("excel.exe"), 80);
        let explicit = Config::parse("debounce_ms=150\n[app_rules.'pwsh.exe']\ndebounce_ms=150")?;
        assert_eq!(
            explicit.debounce_ms("pwsh.exe"),
            inherited.debounce_ms("pwsh.exe")
        );
        assert_eq!(explicit.builtin_rule_modified("pwsh.exe"), Some(true));
        let unicode = Config::parse(
            "blocked_apps=['ÄPP.exe']\n[app_rules.'Ö.exe']\ndebounce_ms=82\nkeys='Shift+Insert'",
        )?;
        assert_eq!(unicode.policy.capture_delay("äpp.exe", &[]), None);
        assert_eq!(unicode.debounce_ms("ö.exe"), 82);
        assert_eq!(unicode.rule("ö.exe").keys, PasteKeys::ShiftInsert);
        assert!(Config::parse("blocked_apps=['Äpp.exe','äpp.exe']").is_err());
        assert_eq!(c.policy.capture_delay("", &[]), None);
        assert_eq!(c.debounce_ms("excel.exe"), 40);
        assert_eq!(c.disabled_rules().collect::<Vec<_>>(), ["excel.exe"]);
        for bad in [
            "blocked_apps=['a.exe','A.EXE']",
            "blocked_apps=['a/b.exe']",
            "[app_rules.'example.exe']\ndisabled=true\ndebounce_ms=42",
        ] {
            assert!(Config::parse(bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn language_round_trips_and_old_settings_follow_windows() -> Result<()> {
        #[derive(serde::Serialize)]
        struct Preference {
            language: Locale,
        }

        assert_eq!(Config::parse("theme='dark'")?.language, Locale::Auto);
        assert_eq!(Config::default().language, Locale::Auto);
        for language in [Locale::Auto, Locale::En, Locale::ZhCn] {
            let text = toml_edit::ser::to_string(&Preference { language }).unwrap();
            assert_eq!(Config::parse(&text)?.language, language);
        }
        assert_eq!(Locale::En.resolve(0x0804), Language::En);
        assert_eq!(Locale::ZhCn.resolve(0x0409), Language::ZhCn);
        let error = Config::parse("# settings\nlanguage='unrecognized-value'")
            .unwrap_err()
            .to_string();
        assert!(error.contains("config.toml") && error.contains('2'));
        assert!(!error.contains("unrecognized-value"));
        Ok(())
    }

    #[test]
    fn theme_colors_are_optional_and_strict() -> super::Result<()> {
        let config =
            super::Config::parse("theme='dark'\n[colors]\naccent='#01aBcD'\nselection='#263557'")?;
        assert_eq!(config.colors.accent, Some(super::HexColor(0x01abcd)));
        assert_eq!(config.colors.selection, Some(super::HexColor(0x263557)));
        assert_eq!(config.colors.border, None);
        assert_eq!(super::Config::parse("")?.colors, super::Colors::default());
        for invalid in [
            "accent='tomato'",
            "accent='#+12345'",
            "accent='#abc'",
            "accent='#112233ff'",
            "other='#000000'",
        ] {
            assert!(super::Config::parse(&format!("[colors]\n{invalid}")).is_err());
        }
        Ok(())
    }

    #[test]
    fn ocr_model_defaults_to_builtin_and_loads_without_touching_the_filesystem() -> super::Result<()>
    {
        assert!(
            super::Config::parse("ocr_language='en-US'")?
                .ocr_model
                .is_empty()
        );
        for ext in ["traineddata", "onnx", "rten"] {
            let path = format!("/models/中文/receipt.{ext}");
            let chosen = super::Config::parse(&format!("ocr_model='{path}'"))?;
            assert_eq!(chosen.ocr_model, path);
        }
        let err = super::Config::parse("ocr_model='/private/model.exe'").unwrap_err();
        assert!(!err.to_string().contains("/private/"));
        Ok(())
    }

    #[test]
    fn explicit_ocr_language_never_falls_back_to_another_installed_pack() -> super::Result<()> {
        let languages = ["en-US".to_owned(), "zh-Hans".to_owned()];
        let config = super::Config::parse("ocr_language='zh-hans'")?;
        assert_eq!(config.active_ocr_language(&languages), Some("zh-Hans"));
        assert_eq!(config.active_ocr_language(&languages[..1]), None);
        assert_eq!(
            super::Config::default().active_ocr_language(&languages),
            Some("en-US")
        );
        Ok(())
    }

    #[test]
    fn ocr_language_accepts_platform_tags_and_keeps_legacy_profiles_automatic() {
        assert_eq!(
            super::Config::parse("ocr_enabled=false")
                .unwrap()
                .ocr_language,
            "auto"
        );
        for tag in ["zh-Hans-CN", "zh-Hans", "zh-Hant-TW", "en-US", "ja"] {
            assert_eq!(
                super::Config::parse(&format!("ocr_language='{tag}'"))
                    .unwrap()
                    .ocr_language,
                tag
            );
        }
        for tag in ["", "en--US", "zh_CN", "../en-US", "123"] {
            assert!(super::Config::parse(&format!("ocr_language='{tag}'")).is_err());
        }
    }

    #[test]
    fn privacy_defaults_and_queue_chord_are_validated_together() -> super::Result<()> {
        use super::{Config, Duration, SensitivePolicy};
        let default = Config::parse("")?;
        assert_eq!(default.queue_hotkey.to_string(), "Ctrl+Shift+G");
        assert_eq!(default.sensitive_policy, SensitivePolicy::Skip);
        assert_eq!(default.ephemeral_ttl, Duration::from_secs(60));
        assert!(default.ocr_enabled && !default.preview);
        let config = Config::parse(
            "sensitive_policy='vault'\npreview=true\nocr_enabled=false\nvault_timeout_secs=17",
        )?;
        assert_eq!(config.sensitive_policy, SensitivePolicy::Vault);
        assert_eq!(config.vault_timeout, Duration::from_secs(17));
        assert!(config.preview && !config.ocr_enabled);
        for text in [
            "hotkey='Ctrl+Shift+G'",
            "sensitive_policy='off'",
            "ephemeral_ttl_secs=0",
            "vault_timeout_secs=0",
        ] {
            assert!(Config::parse(text).is_err());
        }
        Ok(())
    }
    use super::*;
    use clip_core::{i18n::Language, model::FormatKind};

    #[test]
    fn conflicting_process_names_are_rejected_before_a_rule_can_be_shadowed() -> Result<()> {
        let single = "[app_rules.'PWSH.exe']\nkeys='Ctrl+V'";
        assert_eq!(
            Config::parse(single)?.rule("pwsh.exe").keys,
            PasteKeys::CtrlV
        );
        let duplicate = format!("{single}\n[app_rules.'pwsh.exe']\nkeys='Shift+Insert'");
        let error = Config::parse(&duplicate).unwrap_err().to_string();
        assert!(!error.contains("pwsh.exe"));
        Ok(())
    }

    #[test]
    fn defaults_cover_terminals_remote_sessions_and_bursty_owners() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.separator, "\r\n");
        assert_eq!(cfg.theme, ThemeMode::System);
        assert!(cfg.hide_on_blur);
        assert_eq!(cfg.anchor, Anchor::Caret);
        assert_eq!(cfg.hotkey.to_string(), "Ctrl+`");
        assert!(!cfg.plain_text);
        assert_eq!(cfg.policy.debounce, Duration::from_millis(40));
        for app in ["Excel.exe", "Chrome.exe", "msedge.exe", "firefox.exe"] {
            assert_eq!(
                cfg.policy.capture_delay(app, &[]),
                Some(Duration::from_millis(80))
            );
        }
        assert_eq!(cfg.rule("WindowsTerminal.exe").keys, PasteKeys::CtrlShiftV);
        for app in ["MINTTY.exe", "cmd.exe", "pwsh.exe"] {
            assert_eq!(cfg.rule(app).keys, PasteKeys::ShiftInsert);
        }
        assert_eq!(cfg.rule("mstsc.exe").delay_ms, 100);
        assert_eq!(cfg.rule("notepad.exe").keys, PasteKeys::CtrlV);
    }

    #[test]
    fn example_and_partial_overrides_keep_existing_rules() {
        let cfg = Config::parse(include_str!("../../../docs/windows-config.example.toml")).unwrap();
        assert_eq!(cfg.rule("windowsterminal.exe").keys, PasteKeys::CtrlShiftV);
        let cfg = Config::parse(
            r#"
            theme = "dark"
            separator = " • "
            plain_text = true
            anchor = "last"
            hide_on_blur = false
            blocked_apps = ["secret.exe"]
            custom_formats = ["Vendor", "Denied"]
            blocked_formats = ["Denied"]
            max_format_bytes = 512
            max_total_bytes = 1024
            [app_rules."EXCEL.EXE"]
            debounce_ms = 123
            [app_rules."WindowsTerminal.exe"]
            delay_ms = 17
        "#,
        )
        .unwrap();
        assert_eq!(cfg.theme, ThemeMode::Dark);
        assert_eq!(cfg.separator, " • ");
        assert!(cfg.plain_text);
        assert_eq!(cfg.anchor, Anchor::Last);
        assert!(!cfg.hide_on_blur);
        assert_eq!(
            cfg.policy.capture_delay("excel.exe", &[]),
            Some(Duration::from_millis(123))
        );
        assert_eq!(cfg.policy.capture_delay("Secret.EXE", &[]), None);
        assert_eq!(cfg.policy.format_kind("CF_DIB"), Some(FormatKind::Image));
        assert_eq!(cfg.policy.format_kind("Denied"), None);
        assert_eq!(cfg.policy.format_kind("Vendor"), Some(FormatKind::Custom));
        assert_eq!(
            (cfg.policy.max_format_bytes, cfg.policy.max_total_bytes),
            (512, 1024)
        );
        assert_eq!(
            cfg.rule("WindowsTerminal.exe"),
            PasteRule {
                keys: PasteKeys::CtrlShiftV,
                delay_ms: 17
            }
        );
    }

    #[test]
    fn invalid_shortcuts_do_not_echo_private_input() {
        for field in ["hotkey", "queue_hotkey"] {
            let err = Config::parse(&format!("{field} = 'private sample'")).unwrap_err();
            assert!(!err.to_string().contains("private sample"));
        }
    }

    #[test]
    fn hotkeys_round_trip_and_reject_ambiguous_input() {
        #[cfg(target_os = "macos")]
        let names = [
            "Cmd+K",
            "Ctrl+`",
            "Ctrl+Option+Space",
            "Shift+F24",
            "Option+0",
        ];
        #[cfg(not(target_os = "macos"))]
        let names = ["Win+V", "Ctrl+`", "Ctrl+Alt+Space", "Shift+F24", "Alt+0"];
        for name in names {
            assert_eq!(name.parse::<Hotkey>().unwrap().to_string(), name);
        }
        for name in [
            "",
            "V",
            "Ctrl+",
            "Ctrl+Ctrl+V",
            "Ctrl+V",
            "Ctrl+Shift+V",
            "Ctrl+F25",
            "Shift+A",
            "Shift+1",
            "Shift+Space",
            "Ctrl+AB",
            "Ctrl+Alt",
        ] {
            assert!(name.parse::<Hotkey>().is_err());
        }
        assert!(Config::parse("[app_rules.x]\nkeys='Ctrl+C'").is_err());
        assert!(Config::parse("theme='invalid'").is_err());
        assert!(Config::parse(r#"separator = "\u0000""#).is_err());
        assert!(Config::parse("debounce_ms=-1").is_err());
        assert!(Config::parse("blocked_app=['x']").is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn terminal_defaults_can_be_overridden_without_affecting_editors() -> Result<()> {
    let config = Config::parse("[app_rules.kitty]\nkeys='Shift+Insert'")?;
    for app in [
        "Alacritty",
        "wezterm-gui",
        "ghostty",
        "gnome-terminal",
        "gnome-terminal-",
        "konsole",
        "foot",
        "tilix",
        "xfce4-terminal",
    ] {
        assert_eq!(config.rule(app).keys, PasteKeys::CtrlShiftV);
    }
    assert_eq!(config.rule("Kitty").keys, PasteKeys::ShiftInsert);
    assert_eq!(config.rule("editor").keys, PasteKeys::CtrlV);
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn apple_terminal_bundles_use_command_and_accept_overrides() -> Result<()> {
    let config = Config::parse("[app_rules.'com.apple.Terminal']\nkeys='Cmd+Shift+V'")?;
    for bundle in [
        "com.googlecode.iterm2",
        "dev.warp.Warp-Stable",
        "com.mitchellh.ghostty",
        "net.kovidgoyal.kitty",
    ] {
        assert_eq!(config.builtin_rule_modified(bundle), Some(false));
        assert_eq!(config.rule(bundle).keys.as_str(), "Cmd+V");
    }
    assert_eq!(
        config.rule("com.apple.terminal").keys.as_str(),
        "Cmd+Shift+V"
    );
    Ok(())
}
