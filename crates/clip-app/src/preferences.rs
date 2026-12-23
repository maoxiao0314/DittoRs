use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use clip_win32::{Config, Error, PasteKeys};
use gpui_kit::Result;
use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::i18n::settings as t;

pub enum Change {
    Text(&'static str, String),
    Toggle(&'static str, bool),
    Rule(String, PasteKeys, u32),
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

fn edit_rule(doc: &mut DocumentMut, app: &str, rule: Option<(PasteKeys, u32)>) -> Result<()> {
    let app = app.trim();
    if app.is_empty() || app.contains(['/', '\\']) || app.chars().any(char::is_control) {
        return Err(Error::Invalid(t::invalid_app()).into());
    }
    if rule.is_none() && !doc.contains_key("app_rules") {
        return Ok(());
    }
    let parent = doc.entry("app_rules").or_insert(Item::Table(Table::new()));
    let inline = parent.is_inline_table();
    let rules = parent
        .as_table_like_mut()
        .ok_or(Error::Invalid(t::invalid_table()))?;
    let key = rules
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(app))
        .map_or(app, |(key, _)| key)
        .to_owned();
    let entry = rules.entry(&key).or_insert(if inline {
        Item::Value(Value::InlineTable(InlineTable::new()))
    } else {
        Item::Table(Table::new())
    });
    let table = entry
        .as_table_like_mut()
        .ok_or(Error::Invalid(t::invalid_rule()))?;
    if let Some((keys, delay)) = rule {
        set(
            table,
            "keys",
            match keys {
                PasteKeys::CtrlV => "Ctrl+V",
                PasteKeys::CtrlShiftV => "Ctrl+Shift+V",
                PasteKeys::ShiftInsert => "Shift+Insert",
            },
        );
        set(table, "delay_ms", i64::from(delay));
    } else {
        table.remove("keys");
        table.remove("delay_ms");
        if table.is_empty() {
            rules.remove(&key);
        }
        if rules.is_empty() {
            doc.remove("app_rules");
        }
    }
    Ok(())
}

impl Change {
    fn edit(self, text: &str) -> Result<String> {
        let mut doc = text
            .parse::<DocumentMut>()
            .map_err(|_| Error::Invalid(t::malformed_config()))?;
        match self {
            Self::Text(key, value) => set(doc.as_table_mut(), key, value),
            Self::Toggle(key, value) => set(doc.as_table_mut(), key, value),
            Self::Rule(app, keys, delay) => edit_rule(&mut doc, &app, Some((keys, delay)))?,
            Self::ResetRule(app) => edit_rule(&mut doc, &app, None)?,
        }
        Ok(doc.to_string())
    }

    pub fn save(
        self,
        path: &Path,
        source: &str,
        active: &Config,
        apply: &impl Fn(Config) -> clip_win32::Result<()>,
    ) -> Result<(Config, String)> {
        let next = self.edit(source)?;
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Change::Rule("code.EXE".into(), PasteKeys::ShiftInsert, 123).edit(&updated)?;
        assert!(updated.contains("Code.exe"));
        let config = Config::parse(&updated)?;
        assert_eq!(config.rule("Code.exe").delay_ms, 123);
        assert_eq!(config.rule("Code.exe").keys, PasteKeys::ShiftInsert);
        let reset = Change::ResetRule("CODE.exe".into()).edit(&updated)?;
        assert!(reset.contains("debounce_ms = 82"));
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
        let updated = Change::Rule("x.exe".into(), PasteKeys::CtrlShiftV, 70).edit(source)?;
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
        let conflict = Change::Text("hotkey", "Ctrl+F7".into());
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
