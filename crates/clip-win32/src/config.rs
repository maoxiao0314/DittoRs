use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    str::FromStr,
    time::Duration,
};

use clip_core::{
    i18n::{Language, Locale},
    policy::CapturePolicy,
    privacy::SensitivePolicy,
};
use serde::Deserialize;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_F1, VK_F24, VK_OEM_3, VK_SPACE,
};

use crate::{Anchor, Error, Result, i18n};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum PasteKeys {
    #[serde(rename = "Ctrl+V")]
    CtrlV,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

const MODIFIERS: [(&str, u32); 4] = [
    ("Ctrl", MOD_CONTROL.0),
    ("Alt", MOD_ALT.0),
    ("Shift", MOD_SHIFT.0),
    ("Win", MOD_WIN.0),
];

impl FromStr for Hotkey {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        let invalid = || Error::Config(i18n::bad_hotkey().into());
        let mut parts = value.split('+').map(str::trim);
        let key = parts.next_back().ok_or_else(invalid)?.to_ascii_uppercase();
        let mut modifiers = 0;
        for part in parts {
            let &(_, mask) = MODIFIERS
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(part))
                .ok_or_else(invalid)?;
            if modifiers & mask != 0 {
                return Err(invalid());
            }
            modifiers |= mask;
        }
        if modifiers == 0
            || (key == "V"
                && (modifiers == MOD_CONTROL.0 || modifiers == (MOD_CONTROL | MOD_SHIFT).0))
        {
            return Err(invalid());
        }
        let vk = match key.as_str() {
            "`" => VK_OEM_3.0,
            "SPACE" => VK_SPACE.0,
            _ if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
                u16::from(key.as_bytes()[0])
            }
            _ => {
                let n = key
                    .strip_prefix('F')
                    .and_then(|s| s.parse::<u16>().ok())
                    .filter(|n| (1..=24).contains(n))
                    .ok_or_else(invalid)?;
                VK_F1.0 + n - 1
            }
        };
        Ok(Self {
            modifiers,
            vk: u32::from(vk),
        })
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, mask) in MODIFIERS {
            if self.modifiers & mask != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.vk {
            vk if vk == u32::from(VK_OEM_3.0) => f.write_str("`"),
            vk if vk == u32::from(VK_SPACE.0) => f.write_str("Space"),
            vk if (u32::from(VK_F1.0)..=u32::from(VK_F24.0)).contains(&vk) => {
                write!(f, "F{}", vk - u32::from(VK_F1.0) + 1)
            }
            vk => write!(f, "{}", char::from_u32(vk).unwrap_or('?')),
        }
    }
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

#[derive(Debug, Clone)]
pub struct Config {
    pub language: Locale,
    pub separator: String,
    pub theme: ThemeMode,
    pub colors: Colors,
    pub anchor: Anchor,
    pub hide_on_blur: bool,
    pub policy: CapturePolicy,
    pub hotkey: Hotkey,
    pub queue_hotkey: Hotkey,
    pub sensitive_policy: SensitivePolicy,
    pub ephemeral_ttl: Duration,
    pub vault_timeout: Duration,
    pub ocr_enabled: bool,
    pub preview: bool,
    pub plain_text: bool,
    app_rules: BTreeMap<String, PasteRule>,
}

impl Default for Config {
    fn default() -> Self {
        let apps = [
            "chrome.exe",
            "msedge.exe",
            "firefox.exe",
            "brave.exe",
            "opera.exe",
            "excel.exe",
        ];
        let policy = CapturePolicy {
            app_debounce: apps
                .map(|app| (app.into(), Duration::from_millis(80)))
                .into(),
            ..Default::default()
        };
        use PasteKeys::*;
        let app_rules = [
            ("windowsterminal.exe", CtrlShiftV, 0),
            ("mintty.exe", ShiftInsert, 0),
            ("pwsh.exe", ShiftInsert, 0),
            ("cmd.exe", ShiftInsert, 0),
            ("mstsc.exe", CtrlV, 100),
            ("vmware.exe", CtrlV, 100),
        ]
        .into_iter()
        .map(|(app, keys, delay_ms)| (app.into(), PasteRule { keys, delay_ms }))
        .collect();
        Self {
            separator: "\r\n".into(),
            language: Locale::Auto,
            theme: ThemeMode::System,
            colors: Colors::default(),
            anchor: Anchor::Caret,
            hide_on_blur: true,
            policy,
            hotkey: Hotkey {
                modifiers: MOD_CONTROL.0,
                vk: u32::from(VK_OEM_3.0),
            },
            queue_hotkey: Hotkey {
                modifiers: (MOD_CONTROL | MOD_SHIFT).0,
                vk: u32::from(b'G'),
            },
            sensitive_policy: SensitivePolicy::Skip,
            ephemeral_ttl: Duration::from_secs(60),
            vault_timeout: Duration::from_secs(300),
            ocr_enabled: true,
            preview: false,
            plain_text: false,
            app_rules,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    language: Locale,
    separator: Option<String>,
    theme: ThemeMode,
    colors: Colors,
    anchor: Anchor,
    hide_on_blur: Option<bool>,
    hotkey: Option<String>,
    queue_hotkey: Option<String>,
    sensitive_policy: SensitivePolicy,
    ephemeral_ttl_secs: Option<u32>,
    vault_timeout_secs: Option<u32>,
    ocr_enabled: Option<bool>,
    preview: bool,
    plain_text: bool,
    debounce_ms: Option<u32>,
    max_format_bytes: Option<usize>,
    max_total_bytes: Option<usize>,
    blocked_apps: Vec<String>,
    blocked_formats: Vec<String>,
    custom_formats: Vec<String>,
    app_rules: BTreeMap<String, AppRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppRule {
    keys: Option<PasteKeys>,
    delay_ms: Option<u32>,
    debounce_ms: Option<u32>,
}

pub fn resolve_language(locale: Locale) -> Language {
    // SAFETY: The API takes no pointers and returns a LANGID by value.
    locale.resolve(unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() })
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let s: Settings = toml::from_str(text).map_err(|e| {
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
        })?;
        let mut config = Self {
            language: s.language,
            theme: s.theme,
            colors: s.colors,
            anchor: s.anchor,
            hide_on_blur: s.hide_on_blur.unwrap_or(true),
            plain_text: s.plain_text,
            sensitive_policy: s.sensitive_policy,
            preview: s.preview,
            ocr_enabled: s.ocr_enabled.unwrap_or(true),
            ..Self::default()
        };
        if let Some(separator) = s.separator {
            if separator.contains('\0') {
                return Err(Error::Config(i18n::separator().into()));
            }
            config.separator = separator;
        }
        if let Some(hotkey) = s.hotkey {
            config.hotkey = hotkey.parse()?;
        }
        if let Some(key) = s.queue_hotkey {
            config.queue_hotkey = key.parse()?;
        }
        if config.queue_hotkey == config.hotkey {
            return Err(Error::Config(i18n::same_hotkey().into()));
        }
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
        policy.blocked_apps = s.blocked_apps;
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
        let mut configured = BTreeSet::new();
        for (app, entry) in s.app_rules {
            let app = app.to_ascii_lowercase();
            if !configured.insert(app.clone()) {
                return Err(Error::Config(i18n::duplicate_app().into()));
            }
            if let Some(ms) = entry.debounce_ms {
                config.policy.app_debounce.retain(|(name, _)| name != &app);
                config
                    .policy
                    .app_debounce
                    .push((app.clone(), Duration::from_millis(ms.into())));
            }
            if entry.keys.is_none() && entry.delay_ms.is_none() {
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
        Ok(config)
    }

    pub fn app_rules(&self) -> impl Iterator<Item = (&str, PasteRule)> {
        self.app_rules
            .iter()
            .map(|(name, rule)| (name.as_str(), *rule))
    }

    pub fn rule(&self, app: &str) -> PasteRule {
        self.app_rules
            .get(&app.to_ascii_lowercase())
            .copied()
            .unwrap_or(PasteRule {
                keys: PasteKeys::CtrlV,
                delay_ms: 0,
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn language_round_trips_and_old_settings_follow_windows() -> Result<()> {
        #[derive(serde::Serialize)]
        struct Preference {
            language: Locale,
        }

        assert_eq!(Config::parse("theme='dark'")?.language, Locale::Auto);
        assert_eq!(Config::default().language, Locale::Auto);
        for language in [Locale::Auto, Locale::En, Locale::ZhCn] {
            let text = toml::to_string(&Preference { language }).unwrap();
            assert_eq!(Config::parse(&text)?.language, language);
        }
        assert_eq!(resolve_language(Locale::En), Language::En);
        assert_eq!(resolve_language(Locale::ZhCn), Language::ZhCn);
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
    use clip_core::model::FormatKind;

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
        for name in ["Win+V", "Ctrl+`", "Ctrl+Alt+Space", "Shift+F24", "Alt+0"] {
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
