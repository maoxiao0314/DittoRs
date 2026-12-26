use crate::{Config, Error, Result, i18n};
use serde::Deserialize;
use std::{collections::BTreeMap, fmt, str::FromStr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Modifier {
    Ctrl = 1,
    Alt = 2,
    Shift = 4,
    Meta = 8,
}

impl Modifier {
    /// The primary shortcut modifier (Command on macOS).
    pub const PRIMARY: Self = if cfg!(target_os = "macos") {
        Self::Meta
    } else {
        Self::Ctrl
    };
}

// Each named key must round-trip through the configuration and the recorder.
macro_rules! named_keys {
    ($($key:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Key { Unbound, Alphanumeric(u8), Function(u8), $($key,)+ }
        const SPECIAL: &[(&str, Key)] = &[$(($name, Key::$key),)+];
    }
}

named_keys! {
    Enter => "Enter", Space => "Space", Delete => "Delete",
    Up => "Up", Down => "Down", Left => "Left", Right => "Right",
    PageUp => "PageUp", PageDown => "PageDown",
    Home => "Home", End => "End", Insert => "Insert",
    Backquote => "`", Comma => ",", Period => ".",
    Minus => "-", Equal => "=", Slash => "/",
    Semicolon => ";", BracketLeft => "[", BracketRight => "]",
    Quote => "'", Backslash => "\\",
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hotkey {
    modifiers: u8,
    key: Key,
}

const CTRL: u8 = Modifier::Ctrl as u8;
const ALT: u8 = Modifier::Alt as u8;
const SHIFT: u8 = Modifier::Shift as u8;
const META: u8 = Modifier::Meta as u8;
const PRIMARY: u8 = Modifier::PRIMARY as u8;
const OPTION: &str = if cfg!(target_os = "macos") {
    "Option"
} else {
    "Alt"
};
const MODIFIERS: [(&str, u8); 4] = [
    ("Ctrl", CTRL),
    (OPTION, ALT),
    ("Shift", SHIFT),
    (
        if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Win"
        },
        META,
    ),
];
fn invalid() -> Error {
    Error::Config(i18n::bad_hotkey().into())
}

impl Hotkey {
    pub const fn key(self) -> Key {
        self.key
    }

    pub const fn has(self, modifier: Modifier) -> bool {
        self.modifiers & modifier as u8 != 0
    }

    pub fn chord(value: &str) -> Result<Self> {
        let mut parts = value.split('+').map(str::trim);
        let key = parts.next_back().ok_or_else(invalid)?;
        let mut modifiers = 0;
        for part in parts {
            let mask = if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control")
            {
                CTRL
            } else if part.eq_ignore_ascii_case("alt")
                || part.eq_ignore_ascii_case("option")
                || part == "⌥"
            {
                ALT
            } else if part.eq_ignore_ascii_case("shift") {
                SHIFT
            } else if part.eq_ignore_ascii_case("win")
                || part.eq_ignore_ascii_case("cmd")
                || part.eq_ignore_ascii_case("command")
                || part.eq_ignore_ascii_case("super")
                || part == "⌘"
            {
                META
            } else if part.eq_ignore_ascii_case("primary") {
                PRIMARY
            } else {
                return Err(invalid());
            };
            if modifiers & mask != 0 {
                return Err(invalid());
            }
            modifiers |= mask;
        }
        Self::parse_key(key, modifiers)
    }

    pub fn from_key(key: &str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> Result<Self> {
        let modifiers = [(ctrl, CTRL), (alt, ALT), (shift, SHIFT), (meta, META)]
            .into_iter()
            .filter_map(|(down, mask)| down.then_some(mask))
            .fold(0, |a, b| a | b);
        Self::parse_key(key, modifiers)
    }

    fn parse_key(key: &str, modifiers: u8) -> Result<Self> {
        let key = match key.as_bytes() {
            [c] if c.is_ascii_alphanumeric() => Key::Alphanumeric(c.to_ascii_uppercase()),
            [b'f' | b'F', b'1'..=b'9', ..] => {
                let n = key[1..]
                    .parse::<u8>()
                    .ok()
                    .filter(|n| (1..=24).contains(n))
                    .ok_or_else(invalid)?;
                Key::Function(n)
            }
            _ => {
                SPECIAL
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
                    .ok_or_else(invalid)?
                    .1
            }
        };
        Ok(Self { modifiers, key })
    }

    fn reserved(self, numbers: NumberKeys) -> bool {
        let m = self.modifiers;
        if matches!(self.key, Key::Alphanumeric(b'1'..=b'9')) {
            return m == (CTRL | ALT) || numbers.matches_modifier(self);
        }
        match self.key {
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => m & !SHIFT == 0,
            Key::Home | Key::End => m & !SHIFT == CTRL,
            Key::Alphanumeric(b'A' | b'C' | b'X' | b'V' | b'Z' | b'Y') => m == CTRL || m == PRIMARY,
            _ => false,
        }
    }
}

impl FromStr for Hotkey {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self> {
        let key = Self::chord(value)?;
        if key.modifiers == 0
            || (cfg!(target_os = "macos")
                && key.modifiers & !SHIFT == META
                && matches!(
                    key.key,
                    Key::Backquote | Key::Space | Key::Alphanumeric(b'V')
                ))
            || (key.key == Key::Alphanumeric(b'V') && key.modifiers & !SHIFT == CTRL)
            || (key.modifiers == SHIFT && !matches!(key.key, Key::Function(_)))
        {
            return Err(invalid());
        }
        Ok(key)
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, mask) in MODIFIERS {
            if self.modifiers & mask != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            Key::Unbound => Ok(()),
            Key::Alphanumeric(c) => write!(f, "{}", char::from(c)),
            Key::Function(n) => write!(f, "F{n}"),
            key => f.write_str(SPECIAL.iter().find(|(_, k)| *k == key).ok_or(fmt::Error)?.0),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NumberKeys {
    #[cfg_attr(not(target_os = "macos"), default)]
    Ctrl,
    #[cfg(target_os = "macos")]
    #[default]
    #[serde(alias = "super")]
    Cmd,
    #[serde(alias = "option")]
    Alt,
    Off,
}

impl NumberKeys {
    pub fn matches_modifier(self, key: Hotkey) -> bool {
        match self {
            Self::Ctrl => key.modifiers == CTRL,
            #[cfg(target_os = "macos")]
            Self::Cmd => key.modifiers == META,
            Self::Alt => key.modifiers == ALT,
            Self::Off => false,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            #[cfg(target_os = "macos")]
            Self::Cmd => "Cmd",
            Self::Alt => OPTION,
            Self::Off => "",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            #[cfg(target_os = "macos")]
            Self::Cmd => "cmd",
            Self::Alt => "alt",
            Self::Off => "off",
        }
    }
}

macro_rules! shortcuts {
    ($($action:ident $name:ident ($mods:expr, $key:expr) $en:literal $zh:literal;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
        #[serde(rename_all="snake_case")]
        pub enum Shortcut { $($action,)+ }
        clip_core::messages! { $($name => $en,$zh;)+ }
        impl Shortcut {
            pub const ALL: &'static [Self] = &[$(Self::$action,)+];
            pub fn name(self) -> &'static str { match self {$( Self::$action => stringify!($name),)+} }
            pub fn label(self) -> &'static str { match self {$(Self::$action => $name(),)+} }
            pub(super) fn default_key(self) -> Hotkey {
                match self {$(Self::$action => Hotkey { modifiers: $mods, key: $key },)+}
            }
        }
    };
}

const EDIT: Hotkey = if cfg!(target_os = "macos") {
    Hotkey {
        modifiers: META,
        key: Key::Alphanumeric(b'E'),
    }
} else {
    Hotkey {
        modifiers: 0,
        key: Key::Function(2),
    }
};

shortcuts! {
    History history (CTRL,Key::Backquote) "Open history" "打开历史";
    Queue queue (CTRL|SHIFT,Key::Alphanumeric(b'G')) "Paste next in queue" "粘贴队列下一条";
    PlainLatest plain_latest (0,Key::Unbound) "Paste latest as text" "纯文本粘贴最近一条";
    Pause pause (0,Key::Unbound) "Pause or resume monitoring" "暂停或恢复监听";
    Paste paste (0,Key::Enter) "Default paste" "默认粘贴";
    Plain plain (SHIFT,Key::Enter) "Alternate paste" "反转粘贴模式";
    Copy copy (PRIMARY,Key::Enter) "Copy only" "仅复制";
    AllFormats all_formats (ALT,Key::Enter) "Paste all formats" "原样粘贴";
    Reverse reverse (CTRL|SHIFT,Key::Enter) "Paste in reverse" "逆序粘贴";
    Edit edit (EDIT.modifiers,EDIT.key) "Edit text" "编辑文本";
    KeepOpen keep_open (CTRL|SHIFT,Key::Alphanumeric(b'K')) "Keep window open" "固定窗口";
    Preview preview (0,Key::Function(3)) "Toggle preview" "切换预览";
    Pin pin (CTRL,Key::Alphanumeric(b'T')) "Toggle pin" "切换置顶";
    PinImage pin_image (CTRL,Key::Alphanumeric(b'I')) "Pin image to desktop" "桌面贴图";
    Ocr ocr (CTRL,Key::Alphanumeric(b'R')) "Run OCR again" "重新识别文字";
    CopyOcr copy_ocr (CTRL|SHIFT,Key::Alphanumeric(b'C')) "Copy OCR text" "复制识别文字";
    QueueAdd queue_add (CTRL,Key::Alphanumeric(b'Q')) "Add to queue" "加入队列";
    QueuePanel queue_panel (CTRL|SHIFT,Key::Alphanumeric(b'Q')) "Open queue" "打开队列";
    Groups groups (CTRL,Key::Alphanumeric(b'G')) "Open groups" "打开分组";
    Vault vault (CTRL|SHIFT,Key::Alphanumeric(b'L')) "Open vault" "打开保险库";
    Settings settings (PRIMARY,Key::Comma) "Open settings" "打开设置";
    Next next (CTRL,Key::Alphanumeric(b'N')) "Next clip" "下一条";
    Prev prev (CTRL,Key::Alphanumeric(b'P')) "Previous clip" "上一条";
    Select select (CTRL,Key::Space) "Toggle selection" "切换选中";
    Menu menu (SHIFT,Key::Function(10)) "Context menu" "右键菜单";
    Special special (CTRL|SHIFT,Key::Alphanumeric(b'V')) "Special paste" "特殊粘贴";
    Parent parent (ALT,Key::Up) "Parent group" "上级分组";
    Previous previous (ALT,Key::Left) "Previous group" "上一分组";
    New new (CTRL,Key::Function(7)) "New group" "新建分组";
    Rename rename (SHIFT,Key::Function(2)) "Rename group" "重命名分组";
    MoveGroup move_group (CTRL|SHIFT,Key::Alphanumeric(b'M')) "Move group" "移动分组";
    Delete delete (CTRL,Key::Delete) "Delete group" "删除分组";
    MoveItems move_items (CTRL,Key::Alphanumeric(b'M')) "Move clips" "移动条目";
    PinnedOnly pinned_only (CTRL|SHIFT,Key::Alphanumeric(b'P')) "Show pinned only" "仅显示置顶";
    PinUp pin_up (CTRL|SHIFT,Key::Up) "Raise pin" "置顶项上移";
    PinDown pin_down (CTRL|SHIFT,Key::Down) "Lower pin" "置顶项下移";
    Keep keep (CTRL,Key::Alphanumeric(b'D')) "Keep indefinitely" "永不清理";
    Alias alias (0,Key::Function(4)) "Edit alias" "编辑别名";
    AliasSearch alias_search (ALT,Key::Alphanumeric(b'Q')) "Search aliases" "按别名检索";
    Hotkey hotkey (0,Key::Function(6)) "Set clip shortcut" "设置条目热键";
    Import import (CTRL,Key::Alphanumeric(b'O')) "Import Ditto.db" "导入 Ditto.db";
    Zoom zoom (CTRL,Key::Alphanumeric(b'0')) "Toggle actual size" "切换原图尺寸";
}

impl Shortcut {
    pub fn default_binding(self) -> Option<Hotkey> {
        (!self.optional()).then(|| self.default_key())
    }
    pub const fn global(self) -> bool {
        matches!(
            self,
            Self::History | Self::Queue | Self::PlainLatest | Self::Pause
        )
    }
    pub fn optional(self) -> bool {
        matches!(self, Self::PlainLatest | Self::Pause)
    }
    pub fn section(self) -> &'static str {
        if self.global() { "hotkeys" } else { "keymap" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    // Only the declared actions are bindable. One sorted allocation is shared by
    // conflict detection during parsing and binary lookup during dispatch.
    keys: Vec<(Hotkey, Shortcut)>,
    pub numbers: NumberKeys,
}

impl Default for Keymap {
    fn default() -> Self {
        let mut keys = Vec::with_capacity(Shortcut::ALL.len());
        for &action in Shortcut::ALL {
            if !action.global() {
                keys.push((action.default_key(), action));
            }
        }
        keys.sort_unstable_by_key(|&(k, _)| k);
        Self {
            numbers: NumberKeys::default(),
            keys,
        }
    }
}

impl Keymap {
    fn lookup(&self, key: Hotkey) -> std::result::Result<usize, usize> {
        self.keys.binary_search_by_key(&key, |&(k, _)| k)
    }

    fn insert(&mut self, key: Hotkey, action: Shortcut) -> Option<Shortcut> {
        match self.lookup(key) {
            Ok(index) => Some(self.keys[index].1),
            Err(index) => {
                self.keys.insert(index, (key, action));
                None
            }
        }
    }

    pub fn action(&self, key: Hotkey) -> Option<Shortcut> {
        self.lookup(key).ok().map(|index| self.keys[index].1)
    }

    pub fn check(&self, key: Hotkey) -> Result<()> {
        if let Some(owner) = self.action(key) {
            return Err(Error::bound(key, owner.label()));
        }
        if key.reserved(self.numbers) {
            return Err(Error::bound(key, i18n::navigation()));
        }
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct KeymapSettings {
    numbers: NumberKeys,
    #[serde(flatten)]
    keys: BTreeMap<Shortcut, String>,
}

impl Config {
    pub const GLOBAL_SHORTCUTS: [Shortcut; 4] = [
        Shortcut::History,
        Shortcut::Queue,
        Shortcut::PlainLatest,
        Shortcut::Pause,
    ];

    pub fn global_shortcuts(&self) -> [(Shortcut, Option<Hotkey>); 4] {
        Self::GLOBAL_SHORTCUTS.map(|action| (action, self.shortcut(action)))
    }

    pub fn shortcut(&self, action: Shortcut) -> Option<Hotkey> {
        match action {
            Shortcut::History => Some(self.hotkey),
            Shortcut::Queue => Some(self.queue_hotkey),
            Shortcut::PlainLatest => self.plain_hotkey,
            Shortcut::Pause => self.pause_hotkey,
            _ => self
                .keymap
                .keys
                .iter()
                .find_map(|(k, a)| (*a == action).then_some(*k)),
        }
    }

    pub(super) fn apply_shortcuts(
        &mut self,
        mut globals: BTreeMap<Shortcut, String>,
        keys: KeymapSettings,
        legacy: [(Shortcut, Option<String>); 2],
    ) -> Result<()> {
        for (action, value) in legacy {
            if let Some(value) = value
                && globals.insert(action, value).is_some()
            {
                return Err(Error::Config(i18n::duplicate_hotkey(action.name())));
            }
        }
        if globals.keys().any(|a| !a.global()) || keys.keys.keys().any(|a| a.global()) {
            return Err(Error::Config(i18n::invalid_config().into()));
        }
        self.keymap.numbers = keys.numbers;
        self.keymap.keys.clear();
        for &action in Shortcut::ALL {
            let key = if action.global() {
                let binding = match globals.get(&action) {
                    Some(value) if action.optional() && value.is_empty() => None,
                    Some(value) => Some(value.parse::<Hotkey>()?),
                    None => self.shortcut(action),
                };
                let Some(key) = binding else { continue };
                match action {
                    Shortcut::History => self.hotkey = key,
                    Shortcut::Queue => self.queue_hotkey = key,
                    Shortcut::PlainLatest => self.plain_hotkey = Some(key),
                    Shortcut::Pause => self.pause_hotkey = Some(key),
                    _ => return Err(invalid()),
                }
                key
            } else {
                let key = match keys.keys.get(&action) {
                    Some(value) => Hotkey::chord(value)?,
                    None => action.default_key(),
                };
                if !cfg!(target_os = "macos") && key.has(Modifier::Meta) {
                    return Err(Error::Config(i18n::global_only().into()));
                }
                if key.modifiers & !SHIFT == 0 && !matches!(key.key, Key::Function(_) | Key::Enter)
                {
                    return Err(Error::Config(i18n::typing().into()));
                }
                key
            };
            if key.reserved(keys.numbers) {
                return Err(Error::bound(key, i18n::navigation()));
            }
            if let Some(other) = self.keymap.insert(key, action) {
                return Err(Error::Config(i18n::conflict(
                    key,
                    other.label(),
                    action.label(),
                )));
            }
        }
        self.keymap.keys.retain(|(_, action)| !action.global());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_dispatch_excludes_globals_and_tracks_swapped_bindings() -> Result<()> {
        let config =
            Config::parse("[hotkeys]\npause='Ctrl+F11'\n[keymap]\nnext='Ctrl+P'\nprev='Ctrl+N'")?;
        for &action in Shortcut::ALL {
            if let Some(key) = config.shortcut(action) {
                assert_eq!(
                    config.keymap.action(key),
                    (!action.global()).then_some(action)
                );
            }
        }
        assert_eq!(
            config.keymap.action(Hotkey::chord("Ctrl+P")?),
            Some(Shortcut::Next)
        );
        assert_eq!(
            config.keymap.action(Hotkey::chord("Ctrl+N")?),
            Some(Shortcut::Prev)
        );
        Ok(())
    }

    #[test]
    fn named_keys_and_function_keys_round_trip() -> Result<()> {
        for &(name, key) in SPECIAL {
            let chord = Hotkey::from_key(name, true, true, false, false)?;
            assert_eq!(chord.key(), key);
            assert_eq!(chord.to_string(), format!("Ctrl+{OPTION}+{name}"));
            assert_eq!(chord.to_string().parse::<Hotkey>()?, chord);
        }
        for n in 1..=24 {
            let text = format!("Shift+F{n}");
            let key = text.parse::<Hotkey>()?;
            assert_eq!(key.key(), Key::Function(n));
            assert_eq!(key.to_string(), text);
        }
        Ok(())
    }

    #[test]
    fn command_and_option_aliases_preserve_modifier_identity() -> Result<()> {
        let chord = Hotkey::from_key("K", false, true, false, true)?;
        for value in ["Cmd+Option+K", "Super+Alt+K", "⌥+⌘+K", "command+option+k"] {
            assert_eq!(Hotkey::chord(value)?, chord);
        }
        assert_eq!(Hotkey::chord("Primary+K")?.modifiers, PRIMARY);
        for value in ["Cmd+Super+K", "Win+⌘+K", "Option+Alt+K"] {
            assert!(Hotkey::chord(value).is_err());
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_bindings_round_trip_and_detect_command_conflicts() -> Result<()> {
        let config = Config::parse("")?;
        for (action, label) in [
            (Shortcut::Settings, "Cmd+,"),
            (Shortcut::Edit, "Cmd+E"),
            (Shortcut::Copy, "Cmd+Enter"),
        ] {
            assert_eq!(config.shortcut(action), Some(Hotkey::chord(label)?));
        }
        assert_eq!(config.keymap.numbers, NumberKeys::Cmd);
        for chord in ["Cmd+1", "Super+,", "Cmd+C"] {
            assert!(Config::parse(&format!("[keymap]\nedit='{chord}'")).is_err());
        }
        for chord in ["Cmd+`", "Cmd+Space", "Cmd+V", "Cmd+Shift+V"] {
            assert!(chord.parse::<Hotkey>().is_err());
        }
        Ok(())
    }

    #[test]
    fn legacy_modifiers_keep_their_spelling_and_conflict_identity() -> Result<()> {
        let chord = "win+Alt+CTRL+shift+v".parse::<Hotkey>()?;
        assert!(chord.has(Modifier::Meta));
        assert!(chord.has(Modifier::Ctrl));
        let primary = if cfg!(target_os = "macos") {
            "Cmd+K"
        } else {
            "Ctrl+K"
        };
        assert!(Hotkey::chord(primary)?.has(Modifier::PRIMARY));
        assert_eq!(
            chord.to_string(),
            if cfg!(target_os = "macos") {
                "Ctrl+Option+Shift+Cmd+V"
            } else {
                "Ctrl+Alt+Shift+Win+V"
            }
        );
        assert!(Config::parse("hotkey='Alt+Ctrl+F8'\n[hotkeys]\nqueue='ctrl+alt+f8'").is_err());
        Ok(())
    }
}
