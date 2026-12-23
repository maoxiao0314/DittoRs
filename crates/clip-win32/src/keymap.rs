use crate::{Config, Error, Result, i18n};
use serde::Deserialize;
use std::{collections::BTreeMap, fmt, str::FromStr};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

const VK_NONE: VIRTUAL_KEY = VIRTUAL_KEY(0);
const CTRL: u32 = MOD_CONTROL.0;
const ALT: u32 = MOD_ALT.0;
const SHIFT: u32 = MOD_SHIFT.0;
const WIN: u32 = MOD_WIN.0;
const MODIFIERS: [(&str, u32); 4] = [("Ctrl", CTRL), ("Alt", ALT), ("Shift", SHIFT), ("Win", WIN)];
const SPECIAL: &[(&str, VIRTUAL_KEY)] = &[
    ("Enter", VK_RETURN),
    ("Space", VK_SPACE),
    ("Delete", VK_DELETE),
    ("Up", VK_UP),
    ("Down", VK_DOWN),
    ("Left", VK_LEFT),
    ("Right", VK_RIGHT),
    ("PageUp", VK_PRIOR),
    ("PageDown", VK_NEXT),
    ("Home", VK_HOME),
    ("End", VK_END),
    ("Insert", VK_INSERT),
    ("`", VK_OEM_3),
    (",", VK_OEM_COMMA),
    (".", VK_OEM_PERIOD),
    ("-", VK_OEM_MINUS),
    ("=", VK_OEM_PLUS),
    ("/", VK_OEM_2),
    (";", VK_OEM_1),
    ("[", VK_OEM_4),
    ("]", VK_OEM_6),
    ("'", VK_OEM_7),
    ("\\", VK_OEM_5),
];

fn invalid() -> Error {
    Error::Config(i18n::bad_hotkey().into())
}

impl Hotkey {
    pub fn chord(value: &str) -> Result<Self> {
        let mut parts = value.split('+').map(str::trim);
        let key = parts.next_back().ok_or_else(invalid)?;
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
        Self::parse_key(key, modifiers)
    }

    pub fn from_key(key: &str, ctrl: bool, alt: bool, shift: bool, win: bool) -> Result<Self> {
        let modifiers = [(ctrl, CTRL), (alt, ALT), (shift, SHIFT), (win, WIN)]
            .into_iter()
            .filter_map(|(down, mask)| down.then_some(mask))
            .fold(0, |a, b| a | b);
        Self::parse_key(key, modifiers)
    }

    fn parse_key(key: &str, modifiers: u32) -> Result<Self> {
        let vk = match key.as_bytes() {
            [c] if c.is_ascii_alphanumeric() => u16::from(c.to_ascii_uppercase()),
            [b'f' | b'F', b'1'..=b'9', ..] => {
                let n = key[1..]
                    .parse::<u16>()
                    .ok()
                    .filter(|n| (1..=24).contains(n))
                    .ok_or_else(invalid)?;
                VK_F1.0 + n - 1
            }
            _ => {
                SPECIAL
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
                    .ok_or_else(invalid)?
                    .1
                    .0
            }
        };
        Ok(Self {
            modifiers,
            vk: vk.into(),
        })
    }

    fn reserved(self, numbers: NumberKeys) -> bool {
        let m = self.modifiers;
        let vk = self.vk as u16;
        if (VK_1.0..=VK_9.0).contains(&vk) {
            return m == (CTRL | ALT)
                || matches!(
                    (numbers, m),
                    (NumberKeys::Ctrl, CTRL) | (NumberKeys::Alt, ALT)
                );
        }
        match VIRTUAL_KEY(vk) {
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => m & !SHIFT == 0,
            VK_HOME | VK_END => m & !SHIFT == CTRL,
            VK_A | VK_C | VK_X | VK_V | VK_Z | VK_Y => m == CTRL,
            _ => false,
        }
    }
}

impl FromStr for Hotkey {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self> {
        let key = Self::chord(value)?;
        if key.modifiers == 0
            || (key.vk == u32::from(VK_V.0) && key.modifiers & !SHIFT == CTRL)
            || (key.modifiers == SHIFT
                && !(u32::from(VK_F1.0)..=u32::from(VK_F24.0)).contains(&key.vk))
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
        if let Some((name, _)) = SPECIAL.iter().find(|(_, vk)| self.vk == u32::from(vk.0)) {
            f.write_str(name)
        } else if (u32::from(VK_F1.0)..=u32::from(VK_F24.0)).contains(&self.vk) {
            write!(f, "F{}", self.vk - u32::from(VK_F1.0) + 1)
        } else {
            write!(f, "{}", char::from_u32(self.vk).unwrap_or('?'))
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NumberKeys {
    #[default]
    Ctrl,
    Alt,
    Off,
}

impl NumberKeys {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Off => "off",
        }
    }
}

macro_rules! shortcuts {
    ($($action:ident $name:ident ($mods:expr, $key:ident) $en:literal $zh:literal;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
        #[serde(rename_all="snake_case")]
        pub enum Shortcut { $($action,)+ }
        clip_core::messages! { $($name => $en,$zh;)+ }
        impl Shortcut {
            pub const ALL: &'static [Self] = &[$(Self::$action,)+];
            pub fn name(self) -> &'static str { match self {$( Self::$action => stringify!($name),)+} }
            pub fn label(self) -> &'static str { match self {$(Self::$action => $name(),)+} }
            pub(super) fn default_key(self) -> Hotkey {
                match self {$(Self::$action => Hotkey { modifiers: $mods, vk: u32::from($key.0) },)+}
            }
        }
    };
}

shortcuts! {
    History history (CTRL,VK_OEM_3) "Open history" "打开历史";
    Queue queue (CTRL|SHIFT,VK_G) "Paste next in queue" "粘贴队列下一条";
    PlainLatest plain_latest (0,VK_NONE) "Paste latest as text" "纯文本粘贴最近一条";
    Pause pause (0,VK_NONE) "Pause or resume monitoring" "暂停或恢复监听";
    Paste paste (0,VK_RETURN) "Default paste" "默认粘贴";
    Plain plain (SHIFT,VK_RETURN) "Alternate paste" "反转粘贴模式";
    Copy copy (CTRL,VK_RETURN) "Copy only" "仅复制";
    AllFormats all_formats (ALT,VK_RETURN) "Paste all formats" "原样粘贴";
    Reverse reverse (CTRL|SHIFT,VK_RETURN) "Paste in reverse" "逆序粘贴";
    Edit edit (0,VK_F2) "Edit text" "编辑文本";
    KeepOpen keep_open (CTRL|SHIFT,VK_K) "Keep window open" "固定窗口";
    Preview preview (0,VK_F3) "Toggle preview" "切换预览";
    Pin pin (CTRL,VK_T) "Toggle pin" "切换置顶";
    PinImage pin_image (CTRL,VK_I) "Pin image to desktop" "桌面贴图";
    Ocr ocr (CTRL,VK_R) "Run OCR again" "重新识别文字";
    CopyOcr copy_ocr (CTRL|SHIFT,VK_C) "Copy OCR text" "复制识别文字";
    QueueAdd queue_add (CTRL,VK_Q) "Add to queue" "加入队列";
    QueuePanel queue_panel (CTRL|SHIFT,VK_Q) "Open queue" "打开队列";
    Groups groups (CTRL,VK_G) "Open groups" "打开分组";
    Vault vault (CTRL|SHIFT,VK_L) "Open vault" "打开保险库";
    Settings settings (CTRL,VK_OEM_COMMA) "Open settings" "打开设置";
    Next next (CTRL,VK_N) "Next clip" "下一条";
    Prev prev (CTRL,VK_P) "Previous clip" "上一条";
    Select select (CTRL,VK_SPACE) "Toggle selection" "切换选中";
    Menu menu (SHIFT,VK_F10) "Context menu" "右键菜单";
    Special special (CTRL|SHIFT,VK_V) "Special paste" "特殊粘贴";
    Parent parent (ALT,VK_UP) "Parent group" "上级分组";
    Previous previous (ALT,VK_LEFT) "Previous group" "上一分组";
    New new (CTRL,VK_F7) "New group" "新建分组";
    Rename rename (SHIFT,VK_F2) "Rename group" "重命名分组";
    MoveGroup move_group (CTRL|SHIFT,VK_M) "Move group" "移动分组";
    Delete delete (CTRL,VK_DELETE) "Delete group" "删除分组";
    MoveItems move_items (CTRL,VK_M) "Move clips" "移动条目";
    PinnedOnly pinned_only (CTRL|SHIFT,VK_P) "Show pinned only" "仅显示置顶";
    PinUp pin_up (CTRL|SHIFT,VK_UP) "Raise pin" "置顶项上移";
    PinDown pin_down (CTRL|SHIFT,VK_DOWN) "Lower pin" "置顶项下移";
    Keep keep (CTRL,VK_D) "Keep indefinitely" "永不清理";
    Alias alias (0,VK_F4) "Edit alias" "编辑别名";
    AliasSearch alias_search (ALT,VK_Q) "Search aliases" "按别名检索";
    Hotkey hotkey (0,VK_F6) "Set clip shortcut" "设置条目热键";
    Import import (CTRL,VK_O) "Import Ditto.db" "导入 Ditto.db";
    Zoom zoom (CTRL,VK_0) "Toggle actual size" "切换原图尺寸";
}

impl Shortcut {
    pub fn default_binding(self) -> Option<Hotkey> {
        (!self.optional()).then(|| self.default_key())
    }
    pub fn global(self) -> bool {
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
    keys: BTreeMap<Hotkey, Shortcut>,
    pub numbers: NumberKeys,
}

impl Default for Keymap {
    fn default() -> Self {
        Self {
            numbers: NumberKeys::default(),
            keys: Shortcut::ALL
                .iter()
                .copied()
                .filter(|a| !a.global())
                .map(|a| (a.default_key(), a))
                .collect(),
        }
    }
}

impl Keymap {
    pub fn action(&self, key: Hotkey) -> Option<Shortcut> {
        self.keys.get(&key).copied()
    }

    pub(super) fn check(&self, key: Hotkey) -> Result<()> {
        if let Some(owner) = self.action(key) {
            return Err(Error::Config(i18n::bound(key, owner.label())));
        }
        if key.reserved(self.numbers) {
            return Err(Error::Config(i18n::bound(key, i18n::navigation())));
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
        let mut used = BTreeMap::new();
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
                if key.modifiers & WIN != 0 {
                    return Err(Error::Config(i18n::global_only().into()));
                }
                if key.modifiers & !SHIFT == 0
                    && !(u32::from(VK_F1.0)..=u32::from(VK_F24.0)).contains(&key.vk)
                    && key.vk != u32::from(VK_RETURN.0)
                {
                    return Err(Error::Config(i18n::typing().into()));
                }
                self.keymap.keys.insert(key, action);
                key
            };
            if key.reserved(keys.numbers) {
                return Err(Error::Config(i18n::bound(key, i18n::navigation())));
            }
            if let Some(other) = used.insert(key, action) {
                return Err(Error::Config(i18n::conflict(
                    key,
                    other.label(),
                    action.label(),
                )));
            }
        }
        Ok(())
    }
}
