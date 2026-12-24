use crate::i18n::popup as tr;
use std::collections::HashMap;

use clip_core::model::PasteTransform;
use clip_platform::{Config, Hotkey as Chord, PasteMode, Shortcut};
use clip_store::{Group, ReplayKey, Sticky};
use gpui_kit::Modifiers;

use crate::history::Paste;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Move(isize, bool),
    PageBy(isize, bool),
    Select,
    Choose(Option<usize>, Paste),
    Menu,
    Special,
    Groups,
    Open(Option<i64>),
    Previous,
    Parent,
    Jump(usize),
    New,
    Rename,
    EditText,
    SaveImage,
    MoveGroup,
    Delete,
    MoveItems,
    Pin,
    PinnedOnly,
    ShiftPin(Sticky),
    Keep,
    Alias,
    AliasSearch,
    Hotkey,
    Import,
    KeepOpen,
    Preview,
    Zoom,
    PinImage,
    Ocr,
    CopyOcr,
    QueueAdd,
    QueuePanel,
    Vault,
    Settings,
    Escape,
}

pub(super) fn chord(key: &str, m: Modifiers) -> clip_platform::Result<Chord> {
    Chord::from_key(key, m.control, m.alt, m.shift, m.platform)
}

pub(super) fn shortcut(config: &Config, key: &str, m: Modifiers) -> Option<Command> {
    use Command::*;
    if (!cfg!(target_os = "macos") && m.platform) || m.function {
        return None;
    }
    let navigation = match (key, m.control, m.alt, m.shift, m.platform) {
        ("up", false, false, shift, false) => Move(-1, shift),
        ("down", false, false, shift, false) => Move(1, shift),
        ("pageup", false, false, shift, false) => PageBy(-1, shift),
        ("pagedown", false, false, shift, false) => PageBy(1, shift),
        ("home", true, false, shift, false) => Move(isize::MIN, shift),
        ("end", true, false, shift, false) => Move(isize::MAX, shift),
        ("escape", false, false, false, false) => Escape,
        _ => {
            let binding = chord(key, m).ok()?;
            if !m.shift
                && let [digit @ b'1'..=b'9'] = key.as_bytes()
            {
                let index = usize::from(digit - b'1');
                if m.control && m.alt && !m.platform {
                    return Some(Jump(index));
                }
                if config.keymap.numbers.matches_modifier(binding) {
                    return Some(Choose(Some(index), Paste::new(PasteMode::Original)));
                }
            }
            return command(config.keymap.action(binding)?, config.plain_text);
        }
    };
    Some(navigation)
}

pub(super) fn command(action: Shortcut, plain_default: bool) -> Option<Command> {
    use Command::*;
    use Shortcut as S;
    if !crate::capabilities().supports_shortcut(action) {
        return None;
    }
    Some(match action {
        S::History | S::Queue | S::PlainLatest | S::Pause => return None,
        S::Next => Move(1, false),
        S::Prev => Move(-1, false),
        S::Paste => Choose(None, Paste::new(PasteMode::Original)),
        S::Plain => Choose(
            None,
            Paste::new(if plain_default {
                PasteMode::AllFormats
            } else {
                PasteMode::PlainText
            }),
        ),
        S::Copy => Choose(None, Paste::new(PasteMode::CopyOnly)),
        S::AllFormats => Choose(None, Paste::new(PasteMode::AllFormats)),
        S::Reverse => Choose(
            None,
            Paste {
                reverse: true,
                ..Paste::new(PasteMode::Original)
            },
        ),
        S::PinUp => ShiftPin(Sticky::Up),
        S::PinDown => ShiftPin(Sticky::Down),
        S::Edit => EditText,
        S::Select => Select,
        S::Menu => Menu,
        S::Special => Special,
        S::Groups => Groups,
        S::Parent => Parent,
        S::Previous => Previous,
        S::New => New,
        S::Rename => Rename,
        S::MoveGroup => MoveGroup,
        S::Delete => Delete,
        S::MoveItems => MoveItems,
        S::Pin => Pin,
        S::PinnedOnly => PinnedOnly,
        S::Keep => Keep,
        S::Alias => Alias,
        S::AliasSearch => AliasSearch,
        S::Hotkey => Hotkey,
        S::Import => Import,
        S::KeepOpen => KeepOpen,
        S::Preview => Preview,
        S::Zoom => Zoom,
        S::PinImage => PinImage,
        S::Ocr => Ocr,
        S::CopyOcr => CopyOcr,
        S::QueueAdd => QueueAdd,
        S::QueuePanel => QueuePanel,
        S::Vault => Vault,
        S::Settings => Settings,
    })
}

type Transform = (fn() -> &'static str, PasteTransform);
pub(super) const TRANSFORMS: [Transform; 9] = [
    (tr::plain, PasteTransform::PlainText),
    (tr::trim, PasteTransform::Trim),
    (tr::join_lines, PasteTransform::JoinLines),
    (tr::uppercase, PasteTransform::Uppercase),
    (tr::lowercase, PasteTransform::Lowercase),
    (tr::url_encode, PasteTransform::UrlEncode),
    (tr::url_decode, PasteTransform::UrlDecode),
    (tr::format_json, PasteTransform::PrettyJson),
    (tr::markdown, PasteTransform::MarkdownToText),
];

pub(super) fn special(step: PasteTransform) -> Command {
    let mut paste = Paste::new(PasteMode::PlainText);
    if step != PasteTransform::PlainText {
        paste.transform = Some(step);
    }
    Command::Choose(None, paste)
}

#[derive(Default)]
pub(super) struct Tree {
    pub rows: Vec<(Group, usize)>,
    index: HashMap<i64, usize>,
}

impl Tree {
    pub fn new(groups: Vec<Group>) -> Self {
        let mut children = HashMap::<_, Vec<_>>::new();
        for group in groups.into_iter().rev() {
            children.entry(group.parent_id).or_default().push(group);
        }
        let mut tree = Self::default();
        let mut todo: Vec<_> = children
            .remove(&None)
            .unwrap_or_default()
            .into_iter()
            .map(|g| (g, 0))
            .collect();
        while let Some((group, depth)) = todo.pop() {
            if let Some(nested) = children.remove(&Some(group.id)) {
                todo.extend(nested.into_iter().map(|g| (g, depth + 1)));
            }
            tree.index.insert(group.id, tree.rows.len());
            tree.rows.push((group, depth));
        }
        tree
    }

    pub fn get(&self, id: Option<i64>) -> Option<&Group> {
        Some(&self.rows[*self.index.get(&id?)?].0)
    }

    pub fn trail(&self, id: Option<i64>) -> [Option<&Group>; 2] {
        let current = self.get(id);
        [self.get(current.and_then(|g| g.parent_id)), current]
    }
}

#[derive(Default)]
pub(super) struct Selection {
    pub ids: Vec<ReplayKey>,
    positions: HashMap<i64, usize>,
    pub anchor: usize,
    pub ticket: u64,
    pub waiting: bool,
}

impl Selection {
    pub fn order(&self, id: i64) -> Option<usize> {
        self.positions.get(&id).copied()
    }

    pub fn replace(&mut self, ids: Vec<ReplayKey>) {
        self.positions = ids.iter().enumerate().map(|(n, key)| (key.id, n)).collect();
        self.ids = ids;
    }

    pub fn clear(&mut self, index: usize) {
        self.anchor = index;
        self.ids = Vec::new();
        self.positions = HashMap::new();
        self.waiting = false;
    }

    pub fn toggle(&mut self, index: usize, key: ReplayKey) {
        let id = key.id;
        self.anchor = index;
        self.waiting = false;
        if let Some(position) = self.positions.remove(&id) {
            self.ids.remove(position);
            for (n, &other) in self.ids.iter().enumerate().skip(position) {
                self.positions.insert(other.id, n);
            }
        } else {
            self.positions.insert(id, self.ids.len());
            self.ids.push(key);
        }
    }

    pub fn range(&mut self) -> u64 {
        self.ticket += 1;
        self.waiting = true;
        self.ticket
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::*;
    use PasteMode::*;
    use clip_platform::NumberKeys;

    #[test]
    fn navigation_and_editing_are_exact_chords() {
        let config = Config::default();
        let shortcut = |key: &str, m| shortcut(&config, key, m);
        let plain = Modifiers::default();
        let ctrl = Modifiers {
            control: true,
            ..plain
        };
        let primary = Modifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..plain
        };
        assert_eq!(shortcut(",", primary), Some(Settings));
        let alt = Modifiers { alt: true, ..plain };
        let shift = Modifiers {
            shift: true,
            ..plain
        };
        let both = Modifiers {
            shift: true,
            ..ctrl
        };
        assert_eq!(shortcut("up", plain), Some(Move(-1, false)));
        assert_eq!(shortcut("down", shift), Some(Move(1, true)));
        assert_eq!(shortcut("pageup", plain), Some(PageBy(-1, false)));
        assert_eq!(shortcut("pagedown", shift), Some(PageBy(1, true)));
        assert_eq!(shortcut("end", ctrl), Some(Move(isize::MAX, false)));
        assert_eq!(shortcut("home", both), Some(Move(isize::MIN, true)));
        assert_eq!(shortcut("home", plain), None);
        assert_eq!(shortcut("end", shift), None);
        assert_eq!(shortcut("pageup", alt), None);
        assert_eq!(shortcut("p", ctrl), Some(Move(-1, false)));
        assert_eq!(shortcut("n", ctrl), Some(Move(1, false)));
        assert_eq!(shortcut("escape", plain), Some(Escape));
        for (m, mode) in [
            (plain, Original),
            (shift, PlainText),
            (alt, AllFormats),
            (primary, CopyOnly),
        ] {
            assert_eq!(shortcut("enter", m), Some(Choose(None, Paste::new(mode))));
        }
        assert!(matches!(
            shortcut("enter", both),
            Some(Choose(None, Paste { reverse: true, .. }))
        ));
        for digit in 1..=9 {
            assert_eq!(shortcut(&digit.to_string(), alt), None);
            {
                assert_eq!(
                    shortcut(&digit.to_string(), primary),
                    Some(Choose(Some(digit - 1), Paste::new(Original)))
                );
            }
            assert_eq!(
                shortcut(&digit.to_string(), Modifiers { alt: true, ..ctrl }),
                Some(Jump(digit - 1))
            );
        }
        assert_eq!(shortcut("0", ctrl), Some(Zoom));
        assert_eq!(shortcut("f3", Modifiers::default()), Some(Preview));
        let caps = crate::capabilities();
        assert_eq!(shortcut("q", ctrl), caps.global_hotkeys.then_some(QueueAdd));
        assert_eq!(
            shortcut("q", both),
            caps.global_hotkeys.then_some(QueuePanel)
        );
        assert_eq!(shortcut("l", both), Some(Vault));
        assert_eq!(
            shortcut("i", ctrl),
            caps.desktop_pin_overlay.then_some(PinImage)
        );
        assert_eq!(shortcut("r", ctrl), caps.offline_ocr.then_some(Ocr));
        assert_eq!(shortcut("c", both), Some(CopyOcr));
        assert_eq!(shortcut("c", ctrl), None);
        assert_eq!(shortcut("v", both), Some(Special));
        assert_eq!(shortcut("v", ctrl), None);
        assert_eq!(shortcut("f7", ctrl), Some(New));
        assert_eq!(shortcut("g", ctrl), Some(Groups));
        assert_eq!(shortcut("up", alt), Some(Parent));
        assert_eq!(shortcut("left", alt), Some(Previous));
        assert_eq!(shortcut("q", alt), Some(AliasSearch));
        assert_eq!(shortcut("d", ctrl), Some(Keep));
        assert_eq!(shortcut("up", both), Some(ShiftPin(Sticky::Up)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_keeps_saved_ocr_text_but_hides_unsupported_actions() {
        assert_eq!(command(Shortcut::CopyOcr, false), Some(CopyOcr));
        assert_eq!(command(Shortcut::Ocr, false), None);
        if crate::Host::wayland() {
            for action in [
                Shortcut::Hotkey,
                Shortcut::PinImage,
                Shortcut::QueueAdd,
                Shortcut::QueuePanel,
            ] {
                assert_eq!(command(action, false), None);
            }
        }
    }

    #[test]
    fn remaps_replace_old_keys_and_reverse_plain_default() -> clip_platform::Result<()> {
        let plain = Modifiers::default();
        let alt = Modifiers { alt: true, ..plain };
        let mut config = Config::parse("plain_text=true\n[keymap]\npreview='F8'\nnumbers='alt'")?;
        assert_eq!(shortcut(&config, "f3", plain), None);
        assert_eq!(shortcut(&config, "f8", plain), Some(Preview));
        #[cfg(not(target_os = "macos"))]
        assert_eq!(shortcut(&config, "f2", plain), Some(EditText));
        #[cfg(target_os = "macos")]
        assert_eq!(
            shortcut(
                &config,
                "e",
                Modifiers {
                    platform: true,
                    ..plain
                }
            ),
            Some(EditText)
        );
        assert_eq!(
            shortcut(
                &config,
                "enter",
                Modifiers {
                    shift: true,
                    ..plain
                }
            ),
            Some(Choose(None, Paste::new(AllFormats)))
        );
        assert_eq!(
            shortcut(&config, "3", alt),
            Some(Choose(Some(2), Paste::new(Original)))
        );
        config.keymap.numbers = NumberKeys::Off;
        assert_eq!(shortcut(&config, "3", alt), None);
        assert_eq!(
            shortcut(
                &config,
                "3",
                Modifiers {
                    control: true,
                    ..plain
                }
            ),
            None
        );
        Ok(())
    }

    fn key(id: i64) -> ReplayKey {
        ReplayKey::default().with_id(id)
    }

    #[test]
    fn range_positions_preserve_direction_and_identity_after_toggles() {
        let mut s = Selection::default();
        s.clear(101);
        s.replace([19, 33, 8].map(key).to_vec());
        assert_eq!(s.order(8), Some(2));
        assert_eq!(s.order(33), Some(1));
        assert_eq!(s.order(77), None);
        s.toggle(100, key(33));
        assert_eq!(s.order(8), Some(1));
        s.clear(0);
        s.replace([8, 19, 33].map(key).to_vec());
        assert_eq!(s.order(33), Some(2));
        s.clear(2);
        assert_eq!(s.order(33), None);
    }

    #[test]
    fn arbitrary_selection_has_one_position_per_id() {
        let mut s = Selection::default();
        s.replace((1..=10000).rev().map(key).collect());
        s.toggle(1, key(9999));
        s.toggle(3, key(9999));
        assert_eq!(s.order(9999), Some(9999));
        assert_eq!(s.order(9998), Some(1));
        assert_eq!(s.order(0), None);
        s.clear(1);
        assert_eq!(s.order(1), None);
    }

    #[test]
    fn ordered_selection_and_nested_tree_keep_identity() {
        let mut selection = Selection::default();
        for (i, id) in [(8, 7), (2, 12), (9, 17), (2, 12), (3, 18)] {
            selection.toggle(i, key(id));
        }
        assert_eq!(selection.ids, [7, 17, 18]);
        assert_eq!(selection.anchor, 3);
        let a = selection.range();
        assert_ne!(a, selection.range());
        selection.clear(9);
        assert!(!selection.waiting && selection.ids.is_empty());
        let groups = (1..=1200)
            .rev()
            .map(|id| Group {
                id,
                parent_id: (id > 1).then_some(id - 1),
                name: "同名".into(),
            })
            .collect();
        let tree = Tree::new(groups);
        assert_eq!(
            tree.trail(Some(1200)).map(|g| g.map(|g| g.id)),
            [Some(1199), Some(1200)]
        );
        assert_eq!(
            tree.trail(Some(1)).map(|g| g.map(|g| g.id)),
            [None, Some(1)]
        );
        assert!(tree.trail(None).into_iter().all(|g| g.is_none()));
        assert_eq!(tree.rows[1199].1, 1199);
        assert_eq!(tree.get(Some(1200)).unwrap().parent_id, Some(1199));
    }
}
