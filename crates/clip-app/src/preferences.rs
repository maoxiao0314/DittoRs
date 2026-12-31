use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use clip_platform::{
    Config, Error, Hotkey, PasteKeys, Shortcut, config_fields as fields, normalize_process,
};
use gpui_kit::Result;
use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::i18n::settings as t;

#[derive(Clone)]
pub enum Change {
    Text(&'static str, String),
    Toggle(&'static str, bool),
    PrivacyToggle(&'static str, bool),
    PrivacyRule(&'static str, String, bool),
    Binding(Shortcut, Option<Hotkey>),
    NumberKeys(clip_platform::NumberKeys),
    ResetKeys,
    Size(u32, u32),
    Limits {
        items: i64,
        days: u32,
        total: i64,
        format: i64,
    },
    Block(String, bool),
    Rule(String, PasteKeys, u32, u32),
    DisableRule(String),
    ResetRule(String),
}

fn set(table: &mut dyn TableLike, key: &str, value: impl Into<Value>) {
    let mut value = value.into();
    if let Some(prev) = table.get_mut(key).and_then(Item::as_value_mut) {
        *value.decor_mut() = prev.decor().clone();
        *prev = value;
    } else {
        table.insert(key, Item::Value(value));
    }
}

fn section<'a>(doc: &'a mut DocumentMut, name: &str) -> Result<&'a mut dyn TableLike> {
    doc.entry(name)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| Error::Invalid(t::invalid_table()).into())
}

fn bind(doc: &mut DocumentMut, action: Shortcut, key: Option<Hotkey>) -> Result<()> {
    let value = key.map(|key| key.to_string()).unwrap_or_default();
    // Keep a legacy field in place so its surrounding comments stay attached.
    let legacy = match action {
        Shortcut::History => Some(fields::hotkey()),
        Shortcut::Queue => Some(fields::queue_hotkey()),
        _ => None,
    };
    if let Some(name) = legacy.filter(|name| doc.contains_key(name)) {
        set(doc.as_table_mut(), name, value);
    } else {
        set(section(doc, action.section())?, action.name(), value);
    }
    Ok(())
}

fn block(doc: &mut DocumentMut, app: &str, add: bool) -> Result<()> {
    let name = normalize_process(app)?;
    let array = doc
        .entry(fields::blocked_apps())
        .or_insert(Item::Value(Value::Array(Default::default())))
        .as_array_mut()
        .ok_or(Error::Invalid(t::malformed_config()))?;
    let index = array.iter().position(|v| {
        v.as_str()
            .is_some_and(|v| normalize_process(v).is_ok_and(|n| n == name))
    });
    match (index, add) {
        (Some(_), true) => return Err(Error::Invalid(t::already_blocked()).into()),
        (Some(index), false) => {
            array.remove(index);
        }
        (None, true) => array.push(name),
        (None, false) => {}
    }
    Ok(())
}

fn edit_rule(doc: &mut DocumentMut, app: &str, change: &Change) -> Result<()> {
    let app = normalize_process(app)?;
    let name = fields::app_rules();
    let inline = doc.get(name).is_some_and(Item::is_inline_table);
    let rules = section(doc, name)?;
    let key = rules
        .iter()
        .find(|(key, _)| normalize_process(key).is_ok_and(|n| n == app))
        .map_or(app, |(key, _)| key.to_owned());
    if matches!(change, Change::ResetRule(_)) {
        rules.remove(&key);
        if rules.is_empty() {
            doc.remove(name);
        }
        return Ok(());
    }
    let entry = rules.entry(&key).or_insert(if inline {
        Item::Value(Value::InlineTable(InlineTable::new()))
    } else {
        Item::Table(Table::new())
    });
    let table = entry
        .as_table_like_mut()
        .ok_or(Error::Invalid(t::invalid_rule()))?;
    if let Change::Rule(_, keys, delay, debounce) = change {
        table.remove("disabled");
        set(table, "keys", keys.as_str());
        set(table, "delay_ms", i64::from(*delay));
        set(table, "debounce_ms", i64::from(*debounce));
    } else {
        for field in ["keys", "delay_ms", "debounce_ms"] {
            table.remove(field);
        }
        set(table, "disabled", true);
    }
    Ok(())
}

impl Change {
    pub(crate) fn edit(self, text: &str) -> Result<String> {
        let mut doc = text
            .parse::<DocumentMut>()
            .map_err(|_| Error::Invalid(t::malformed_config()))?;
        match self {
            Self::Text(key, value) => set(doc.as_table_mut(), key, value),
            Self::Toggle(key, value) => set(doc.as_table_mut(), key, value),
            Self::PrivacyToggle(key, value) => {
                set(section(&mut doc, fields::privacy())?, key, value)
            }
            Self::PrivacyRule(key, pattern, add) => {
                let array = section(&mut doc, fields::privacy())?
                    .entry(key)
                    .or_insert(Item::Value(Value::Array(Default::default())))
                    .as_array_mut()
                    .ok_or(Error::Invalid(t::malformed_config()))?;
                let found = array.iter().position(|v| v.as_str() == Some(&pattern));
                match (add, found) {
                    (true, None) => array.push(pattern),
                    (false, Some(index)) => {
                        array.remove(index);
                    }
                    (true, Some(_)) => {
                        return Err(Error::Invalid(crate::i18n::privacy_rules::duplicate()).into());
                    }
                    (false, None) => return Err(Error::Invalid(t::external_edit()).into()),
                }
            }
            Self::Binding(action, key) => bind(&mut doc, action, key)?,
            Self::NumberKeys(keys) => set(
                section(&mut doc, fields::keymap())?,
                "numbers",
                keys.as_str(),
            ),
            Self::ResetKeys => {
                for &action in Shortcut::ALL {
                    bind(&mut doc, action, action.default_binding())?;
                }
                set(
                    section(&mut doc, fields::keymap())?,
                    "numbers",
                    clip_platform::NumberKeys::default().as_str(),
                );
            }
            Self::Size(width, height) => {
                set(doc.as_table_mut(), fields::width(), i64::from(width));
                set(doc.as_table_mut(), fields::height(), i64::from(height));
            }
            Self::Limits {
                items,
                days,
                total,
                format,
            } => {
                for (field, value) in [
                    (fields::max_items(), items),
                    (fields::max_days(), i64::from(days)),
                    (fields::max_total_bytes(), total),
                    (fields::max_format_bytes(), format),
                ] {
                    set(doc.as_table_mut(), field, value);
                }
            }
            Self::Block(app, add) => block(&mut doc, &app, add)?,
            Self::Rule(ref app, ..) | Self::DisableRule(ref app) | Self::ResetRule(ref app) => {
                edit_rule(&mut doc, app, &self)?
            }
        }
        Ok(doc.to_string())
    }

    #[cfg(test)]
    pub fn save(
        self,
        path: &Path,
        source: &str,
        active: &Config,
        apply: &impl Fn(Config) -> clip_platform::Result<()>,
    ) -> Result<(Config, String)> {
        save(path, source, self.edit(source)?, active, apply)
    }
}

/// The profile owner applies local edits and worker proposals through the
/// same validation, registration and publication transaction.
pub(crate) fn save(
    path: &Path,
    source: &str,
    next: String,
    active: &Config,
    apply: &impl Fn(Config) -> clip_platform::Result<()>,
) -> Result<(Config, String)> {
    let config = Config::parse(&next)?;
    let mut staged =
        NamedTempFile::new_in(path.parent().ok_or(Error::Invalid(t::invalid_config()))?)?;
    staged.write_all(next.as_bytes())?;
    staged.as_file().sync_all()?;
    // Register the new hotkeys before publishing the file. A conflict leaves the original intact.
    apply(config.clone())?;
    let publish = || -> io::Result<()> {
        if fs::read_to_string(path)? != source {
            return Err(io::Error::other(t::external_edit()));
        }
        staged.persist(path)?;
        Ok(())
    };
    if let Err(error) = publish() {
        apply(active.clone())?;
        return Err(error.into());
    }
    Ok((config, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_model_switch_preserves_default_language_and_comments() -> Result<()> {
        let original = "ocr_language = 'en-US' # keep\n";
        let path = r"C:\My Models\文字\eng.traineddata";
        let updated = Change::Text("ocr_model", path.into()).edit(original)?;
        assert_eq!(Config::parse(&updated)?.ocr_model, path);
        let cleared = Change::Text("ocr_model", String::new()).edit(&updated)?;
        let config = Config::parse(&cleared)?;
        assert!(config.ocr_model.is_empty() && cleared.contains("# keep"));
        assert_eq!(config.ocr_language, "en-US");
        Ok(())
    }

    #[test]
    fn privacy_rules_save_remove_and_invalid_regex_rollback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let source = Change::PrivacyToggle("tokens", false).edit("preview=true # keep\n")?;
        let text = Change::PrivacyRule("allow_keywords", "sample".into(), true).edit(&source)?;
        let cfg = Config::parse(&text)?;
        assert!(text.contains("# keep") && !cfg.policy.privacy.options().tokens);
        assert!(cfg.policy.privacy.detect("password=sample").is_none());
        std::fs::write(&path, &text)?;
        let invalid = Change::PrivacyRule("regex", "(malformed".into(), true);
        assert!(
            invalid
                .save(&path, &text, &cfg, &|_| panic!("invalid config installed"))
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path)?, text);
        let removed = Change::PrivacyRule("allow_keywords", "sample".into(), false).edit(&text)?;
        assert!(
            Config::parse(&removed)?
                .policy
                .privacy
                .detect("password=sample")
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn editing_legacy_keys_then_resetting_preserves_unrelated_settings() -> Result<()> {
        let source = "hotkey = 'Ctrl+F8' # keep\nqueue_hotkey = 'Ctrl+F9'\npreview = true\n";
        let updated = Change::Binding(Shortcut::History, Some("Ctrl+F10".parse()?)).edit(source)?;
        let updated = Change::Binding(Shortcut::Edit, Some(Hotkey::chord("F5")?)).edit(&updated)?;
        assert!(updated.contains("# keep"));
        let cfg = Config::parse(&updated)?;
        assert_eq!(cfg.hotkey.to_string(), "Ctrl+F10");
        assert_eq!(cfg.queue_hotkey.to_string(), "Ctrl+F9");
        let reset = Change::ResetKeys.edit(&updated)?;
        let cfg = Config::parse(&reset)?;
        let default = Config::default();
        for &action in Shortcut::ALL {
            assert_eq!(cfg.shortcut(action), default.shortcut(action));
        }
        assert!(cfg.preview && reset.contains("# keep"));
        Ok(())
    }

    #[test]
    fn rule_and_privacy_changes_preserve_unrelated_edits() -> Result<()> {
        let source =
            "blocked_apps=['Secret.exe'] # keep\n[app_rules.'CoDe.exe']\ndebounce_ms=37 # user\n";
        let rule = Change::Rule("code.exe".into(), PasteKeys::CtrlV, 12, 74).edit(source)?;
        assert!(rule.contains("# user") && rule.contains("CoDe.exe"));
        assert_eq!(Config::parse(&rule)?.debounce_ms("CODE.exe"), 74);
        assert!(
            Change::Block("SECRET.exe".into(), true)
                .edit(&rule)
                .is_err()
        );
        let rule = Change::Block("secret.EXE".into(), false).edit(&rule)?;
        assert!(Config::parse(&rule)?.policy.blocked_apps.is_empty() && rule.contains("# keep"));
        let disabled = Change::DisableRule("pwsh.exe".into()).edit(&rule)?;
        assert_eq!(
            Config::parse(&disabled)?.rule("pwsh.exe").keys,
            PasteKeys::CtrlV
        );
        let reset = Change::ResetRule("pwsh.exe".into()).edit(&disabled)?;
        assert_eq!(
            Config::parse(&reset)?.rule("pwsh.exe").keys,
            PasteKeys::ShiftInsert
        );
        Ok(())
    }

    #[test]
    fn settings_errors_never_echo_invalid_config_lines() {
        let error = Change::Text("language", "en".into())
            .edit("separator = 'private sample")
            .unwrap_err();
        assert!(error.to_string().contains("config.toml"));
        assert!(!error.to_string().contains("private sample"));
    }

    #[test]
    fn language_changes_apply_and_persist_in_legacy_configs() -> Result<()> {
        use clip_core::i18n::Locale;

        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let mut source = String::from("theme = 'dark' # keep\n[colors]\naccent = '#123456'\n");
        fs::write(&path, &source)?;
        let mut config = Config::parse(&source)?;
        assert_eq!(config.language, Locale::Auto);
        let colors = config.colors;
        for locale in [Locale::En, Locale::ZhCn, Locale::Auto] {
            let change = Change::Text("language", locale.as_str().into());
            (config, source) = change.save(&path, &source, &config, &|next| {
                assert_eq!(next.language, locale);
                Ok(())
            })?;
            assert_eq!(config.language, locale);
            assert_eq!(fs::read_to_string(&path)?, source);
            assert!(source.contains("theme = 'dark' # keep"));
            assert_eq!(Config::parse(&source)?.colors, colors);
        }
        Ok(())
    }

    #[test]
    fn edits_keep_user_comments_and_debounce() -> Result<()> {
        let original =
            "# 我的配置\ntheme = 'dark' # 外观\n[app_rules.\"Code.exe\"]\ndebounce_ms = 82\n";
        let updated = Change::Text("theme", "light".into()).edit(original)?;
        assert!(updated.contains("# 我的配置") && updated.contains("# 外观"));
        let updated =
            Change::Rule("code.EXE".into(), PasteKeys::ShiftInsert, 123, 82).edit(&updated)?;
        assert!(updated.contains("Code.exe"));
        let config = Config::parse(&updated)?;
        assert_eq!(config.rule("Code.exe").delay_ms, 123);
        assert_eq!(config.rule("Code.exe").keys, PasteKeys::ShiftInsert);
        let reset = Change::ResetRule("CODE.exe".into()).edit(&updated)?;
        assert!(!reset.contains("Code.exe"));
        assert!(
            !Config::parse(&reset)?
                .app_rules()
                .any(|(name, _)| name == "code.exe")
        );
        Ok(())
    }

    #[test]
    fn inline_rule_reset_restores_builtin_defaults() -> Result<()> {
        let source = "app_rules = { \"pwsh.exe\" = { keys = 'Ctrl+V' } }";
        let updated = Change::Rule("x.exe".into(), PasteKeys::CtrlShiftV, 70, 40).edit(source)?;
        let reset = Change::ResetRule("PWSH.exe".into()).edit(&updated)?;
        let config = Config::parse(&reset)?;
        assert_eq!(config.rule("pwsh.exe"), Config::default().rule("pwsh.exe"));
        assert_eq!(config.rule("x.exe").delay_ms, 70);
        Ok(())
    }

    #[test]
    fn conflicts_and_external_edits_cannot_clobber_the_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let source = "theme = 'dark'";
        fs::write(&path, source)?;
        let active = Config::parse(source)?;
        let conflict = Change::Binding(Shortcut::History, Some("Ctrl+F9".parse()?));
        assert!(
            conflict
                .save(&path, source, &active, &|_| Err(Error::Invalid("busy")))
                .is_err()
        );
        assert_eq!(fs::read_to_string(&path)?, source);
        let applied = std::cell::RefCell::new(Vec::new());
        let edit = Change::Toggle("plain_text", true);
        assert!(
            edit.save(&path, source, &active, &|config| {
                applied.borrow_mut().push(config.plain_text);
                if config.plain_text {
                    fs::write(&path, "theme = 'light'")?;
                }
                Ok(())
            })
            .is_err()
        );
        assert_eq!(*applied.borrow(), [true, false]);
        assert_eq!(fs::read_to_string(&path)?, "theme = 'light'");
        Ok(())
    }
}
