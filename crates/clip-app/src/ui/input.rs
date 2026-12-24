//! Native edit controls. Document offsets are UTF-8 bytes. Only the native
//! input-service boundary uses UTF-16, including composition-relative ranges.
use std::{collections::VecDeque, ops::Range};

use gpui_kit::*;
use zeroize::{Zeroize, Zeroizing};

use super::ActiveTheme;

/// Use the same font IDs as the window, without its SharedString layout cache.
pub(crate) struct PrivateText(pub std::sync::Arc<dyn PlatformTextSystem>);
impl Global for PrivateText {}

pub type InputState = Field;
pub type TextareaState = Field;
pub type Input = FieldView<false>;
pub type Textarea = FieldView<true>;

pub enum InputEvent {
    Change,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Cursor {
    anchor: usize,
    head: usize,
}

impl Cursor {
    fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn at(position: usize) -> Self {
        Self {
            anchor: position,
            head: position,
        }
    }
}

fn utf8(text: &str, units: usize) -> usize {
    let mut offset = 0;
    for (byte, ch) in text.char_indices() {
        offset += ch.len_utf16();
        if offset > units {
            return byte;
        }
    }
    text.len()
}

fn bytes(text: &str, r: Range<usize>) -> Range<usize> {
    let start = utf8(text, r.start);
    start..utf8(text, r.end).max(start)
}

fn units(text: &str, r: Range<usize>) -> Range<usize> {
    let start = text[..r.start].encode_utf16().count();
    start..start + text[r].encode_utf16().count()
}

fn prev(text: &str, pos: usize) -> usize {
    let p = text.floor_char_boundary(pos.saturating_sub(1));
    if p > 0 && text[p..pos].starts_with('\n') && text.as_bytes()[p - 1] == b'\r' {
        p - 1
    } else {
        p
    }
}

fn next(text: &str, pos: usize) -> usize {
    if text[pos..].starts_with("\r\n") {
        pos + 2
    } else {
        text.ceil_char_boundary((pos + 1).min(text.len()))
    }
}

fn word(text: &str, pos: usize, forward: bool) -> usize {
    let mut i = pos;
    let mut space = true;
    while if forward { i < text.len() } else { i > 0 } {
        let j = if forward {
            next(text, i)
        } else {
            prev(text, i)
        };
        let blank = text[i.min(j)..i.max(j)].starts_with(char::is_whitespace);
        if !space && blank {
            break;
        }
        space = blank;
        i = j;
    }
    i
}

// Store only the replaced span. Typing into a large clip must not retain
// one copy of the document per keystroke.
struct Edit {
    span: Range<usize>,
    old: Zeroizing<String>,
    cursor: Cursor,
}

#[derive(Default)]
struct History {
    steps: VecDeque<Edit>,
    bytes: usize,
}

impl History {
    fn push(&mut self, edit: Edit) {
        self.bytes += edit.old.len();
        self.steps.push_back(edit);
        while self.steps.len() > 128 || (self.bytes > 4 << 20 && self.steps.len() > 1) {
            if let Some(first) = self.steps.pop_front() {
                self.bytes -= first.old.len();
            }
        }
    }

    fn pop(&mut self) -> Option<Edit> {
        let step = self.steps.pop_back()?;
        self.bytes -= step.old.len();
        Some(step)
    }
}

#[derive(Default)]
struct Document {
    text: Zeroizing<String>,
    cursor: Cursor,
    marked: Option<Range<usize>>,
    undo: History,
    redo: History,
    masked: bool,
}

impl Document {
    fn reset(&mut self, value: String) {
        let cursor = Cursor::at(value.len());
        *self = Self {
            text: Zeroizing::new(value),
            cursor,
            masked: self.masked,
            ..Self::default()
        };
    }

    fn take_secret(&mut self) -> Zeroizing<String> {
        let secret = std::mem::take(&mut self.text);
        self.reset(String::new());
        secret
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        if !extend {
            self.cursor.anchor = pos;
        }
        self.cursor.head = pos;
        self.marked = None;
    }

    fn swap(&mut self, span: Range<usize>, insert: &str) -> Edit {
        let edit = Edit {
            span: span.start..span.start + insert.len(),
            old: Zeroizing::new(self.text[span.clone()].to_owned()),
            cursor: self.cursor,
        };
        self.text.replace_range(span, insert);
        edit
    }

    fn history(&mut self, redo: bool) -> bool {
        let stack = if redo { &mut self.redo } else { &mut self.undo };
        let Some(edit) = stack.pop() else {
            return false;
        };
        let reverse = self.swap(edit.span, &edit.old);
        self.cursor = edit.cursor;
        self.marked = None;
        if redo {
            self.undo.push(reverse)
        } else {
            self.redo.push(reverse)
        }
        true
    }

    fn edit(
        &mut self,
        range: Option<Range<usize>>,
        insert: &str,
        composing: bool,
        selection: Option<Range<usize>>,
    ) {
        let span = range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.cursor.range());
        let start = span.start;
        let end = start + insert.len();
        if self.masked {
            // A shrinking replace or a reallocating append can leave bytes in
            // spare capacity. Construct the new value once and wipe the old one.
            let mut new = Zeroizing::new(String::with_capacity(
                self.text.len() - span.len() + insert.len(),
            ));
            new.push_str(&self.text[..start]);
            new.push_str(insert);
            new.push_str(&self.text[span.end..]);
            self.text = new;
        } else {
            let continued = self.marked.as_ref() == Some(&span);
            let change = self.swap(span, insert);
            if continued && let Some(step) = self.undo.steps.back_mut() {
                // A sequence of preedits and the final commit form one undo step.
                step.span.end = end;
            } else {
                self.undo.push(change);
            }
            self.redo = History::default();
        }
        self.marked = (composing && !insert.is_empty()).then_some(start..end);
        self.cursor = selection.map_or_else(
            || Cursor::at(end),
            |r| {
                let r = bytes(insert, r);
                Cursor {
                    anchor: start + r.start,
                    head: start + r.end,
                }
            },
        );
    }

    fn copy(&self) -> Option<String> {
        let range = self.cursor.range();
        (!self.masked && !range.is_empty()).then(|| self.text[range].to_owned())
    }

    fn displayed_range(&self, mut span: Range<usize>, active: bool) -> Range<usize> {
        // Bound the shaping work for a single unbroken line. Move this
        // window with the caret while preserving UTF-8 boundaries.
        if span.len() > 8192 {
            if active {
                span.start = span.start.max(
                    self.text
                        .floor_char_boundary(self.cursor.head.saturating_sub(4096)),
                );
            }
            span.end = span
                .end
                .min(self.text.floor_char_boundary(span.start + 8192));
        }
        span
    }

    fn visible(&self, range: Range<usize>) -> String {
        let part = &self.text[range];
        if self.masked {
            "•".repeat(part.chars().count())
        } else {
            part.to_owned()
        }
    }
}

struct Line {
    start: usize,
    end: usize,
    origin: Point<Pixels>,
    shape: ShapedLine,
}

impl Line {
    fn x(&self, doc: &Document, pos: usize) -> Pixels {
        let clamped = pos.clamp(self.start, self.end);
        let index = if doc.masked {
            doc.text[self.start..clamped].chars().count() * '•'.len_utf8()
        } else {
            clamped - self.start
        };
        self.origin.x + self.shape.x_for_index(index)
    }

    fn hit(&self, doc: &Document, x: Pixels) -> usize {
        let index = self.shape.closest_index_for_x(x - self.origin.x);
        if doc.masked {
            doc.text[self.start..self.end]
                .char_indices()
                .nth(index / '•'.len_utf8())
                .map_or(self.end, |(i, _)| self.start + i)
        } else {
            doc.text
                .floor_char_boundary((self.start + index).min(self.end))
        }
    }

    fn bounds(&self, doc: &Document, span: Range<usize>, height: Pixels) -> Bounds<Pixels> {
        let a = self.x(doc, span.start);
        let b = self.x(doc, span.end);
        Bounds::new(
            point(a.min(b), self.origin.y),
            size((a.max(b) - a.min(b)).max(px(1.)), height),
        )
    }
}

#[derive(Default)]
struct Viewport {
    starts: Vec<usize>,
    lines: Vec<Line>,
    offset: Point<Pixels>,
    max_x: Pixels,
    height: Pixels,
    bounds: Bounds<Pixels>,
    reveal: bool,
    dragging: bool,
}

impl Viewport {
    fn index(&mut self, text: &str) {
        self.starts.clear();
        self.starts.push(0);
        self.starts
            .extend(text.match_indices('\n').map(|(i, _)| i + 1));
        self.lines.clear();
        self.reveal = true;
    }
    fn row(&self, offset: usize) -> usize {
        self.starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    }
    fn range(&self, text: &str, row: usize) -> Range<usize> {
        let start = self.starts.get(row).copied().unwrap_or(0);
        let end = self.starts.get(row + 1).map_or(text.len(), |next| next - 1);
        start..if end > start && text.as_bytes()[end - 1] == b'\r' {
            end - 1
        } else {
            end
        }
    }
    fn hit(&self, doc: &Document, position: Point<Pixels>) -> Option<usize> {
        let line = self
            .lines
            .iter()
            .find(|line| position.y < line.origin.y + self.height)
            .or_else(|| self.lines.last())?;
        Some(line.hit(doc, position.x))
    }
    fn vertical(&self, doc: &Document, by: isize) -> usize {
        let row = self.row(doc.cursor.head);
        let target = row
            .saturating_add_signed(by)
            .min(self.starts.len().saturating_sub(1));
        let source = self.range(&doc.text, row);
        let column = doc.text[source.start..doc.cursor.head].chars().count();
        let dest = self.range(&doc.text, target);
        doc.text[dest.clone()]
            .char_indices()
            .nth(column)
            .map_or(dest.end, |(i, _)| dest.start + i)
    }
}

#[derive(Clone, Copy, Default)]
struct Options {
    multiline: bool,
    disabled: bool,
    cleanable: bool,
    appearance: bool,
}

pub struct Field {
    focus: FocusHandle,
    doc: Document,
    placeholder: SharedString,
    view: Viewport,
    options: Options,
    _blur: Subscription,
}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl EventEmitter<InputEvent> for Field {}

impl Field {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let blur = cx.on_blur(&focus, window, |this, w, cx| {
            this.view.dragging = false;
            this.doc.marked = None;
            if this.doc.masked {
                this.clear_secret(w, cx);
            }
            cx.notify();
        });
        Self {
            focus,
            doc: Document::default(),
            placeholder: SharedString::default(),
            view: Viewport::default(),
            options: Options::default(),
            _blur: blur,
        }
    }
    pub fn placeholder(mut self, s: impl Into<SharedString>) -> Self {
        self.placeholder = s.into();
        self
    }
    pub fn set_placeholder(
        &mut self,
        s: impl Into<SharedString>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = s.into();
        cx.notify();
    }
    #[cfg(all(test, windows))]
    pub fn placeholder_text(&self) -> &str {
        &self.placeholder
    }
    pub fn masked(mut self, v: bool) -> Self {
        self.doc.masked = v;
        self
    }
    pub fn default_value(mut self, v: impl Into<String>) -> Self {
        self.doc.reset(v.into());
        self.view.index(&self.doc.text);
        self
    }
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }
    pub fn is_composing(&self) -> bool {
        self.doc.marked.is_some()
    }
    pub fn text(&self) -> &str {
        &self.doc.text
    }
    pub fn value(&self) -> &str {
        self.text()
    }
    pub fn select_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.doc.cursor = Cursor {
            anchor: 0,
            head: self.doc.text.len(),
        };
        self.selection_changed(w, cx);
    }
    pub fn set_value(&mut self, v: impl Into<String>, w: &mut Window, cx: &mut Context<Self>) {
        self.doc.reset(v.into());
        self.changed(false, w, cx);
    }
    pub(crate) fn take_secret(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Zeroizing<String> {
        let secret = self.doc.take_secret();
        self.changed(false, w, cx);
        secret
    }
    pub(crate) fn clear_secret(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.doc.text.zeroize();
        self.set_value(String::new(), w, cx);
    }
    fn changed(&mut self, emit: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.view.index(&self.doc.text);
        w.notify_text_input_changed(&self.focus);
        if emit {
            cx.emit(InputEvent::Change);
        }
        cx.notify();
    }
    fn selection_changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.view.reveal = true;
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        composing: bool,
        selection: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.options.disabled {
            return;
        }
        let filtered;
        let text = if !self.options.multiline && text.contains(['\n', '\r']) {
            filtered = Zeroizing::new(text.replace(['\n', '\r'], " "));
            filtered.as_str()
        } else {
            text
        };
        self.doc.edit(range, text, composing, selection);
        self.changed(true, w, cx);
    }
    #[cfg(all(test, windows))]
    pub fn replace_all(&mut self, v: impl Into<String>, w: &mut Window, cx: &mut Context<Self>) {
        self.replace(
            Some(0..self.doc.text.len()),
            &Zeroizing::new(v.into()),
            false,
            None,
            w,
            cx,
        );
    }
    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.options.disabled || self.is_composing() {
            return;
        }
        let k = &event.keystroke;
        let m = k.modifiers;
        let primary = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        };
        let word_key = if cfg!(target_os = "macos") {
            m.alt
        } else {
            m.control
        };
        // AltGr supplies printable characters on many Windows layouts.
        if m.control && m.alt {
            return;
        }
        let key = k.key.as_str();
        let cursor = self.doc.cursor;
        let text = &self.doc.text;
        let range = cursor.range();
        let here = cursor.head;
        match key {
            "a" if primary => self.select_all(w, cx),
            "c" | "x" | "insert" if primary => {
                if let Some(value) = self.doc.copy() {
                    cx.write_to_clipboard(ClipboardItem::new_string(value));
                    if key == "x" {
                        self.replace(None, "", false, None, w, cx);
                    }
                }
            }
            "v" | "insert" if primary || (key == "insert" && m.shift) => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, w, cx);
                }
            }
            "z" | "y" if primary => {
                if self.doc.history(key == "y" || m.shift) {
                    self.changed(true, w, cx);
                }
            }
            "backspace" | "delete" => {
                let span = if !range.is_empty() {
                    range
                } else if key == "backspace" {
                    (if word_key {
                        word(text, here, false)
                    } else {
                        prev(text, here)
                    })..here
                } else {
                    here..if word_key {
                        word(text, here, true)
                    } else {
                        next(text, here)
                    }
                };
                if !span.is_empty() {
                    self.replace(Some(span), "", false, None, w, cx);
                }
            }
            "enter" | "tab" if self.options.multiline && !primary && !m.alt => {
                self.replace(
                    None,
                    if key == "enter" { "\n" } else { "\t" },
                    false,
                    None,
                    w,
                    cx,
                );
            }
            _ => {
                let current = self.view.range(text, self.view.row(here));
                let pos = match key {
                    "left" | "right" if !m.shift && !range.is_empty() => {
                        if key == "left" {
                            range.start
                        } else {
                            range.end
                        }
                    }
                    "left" | "right" if primary && cfg!(target_os = "macos") => {
                        if key == "left" {
                            current.start
                        } else {
                            current.end
                        }
                    }
                    "left" | "right" if word_key => word(text, here, key == "right"),
                    "left" => prev(text, here),
                    "right" => next(text, here),
                    "home" => {
                        if primary {
                            0
                        } else {
                            current.start
                        }
                    }
                    "end" => {
                        if primary {
                            text.len()
                        } else {
                            current.end
                        }
                    }
                    "up" | "down" | "pageup" | "pagedown" if self.options.multiline => {
                        let n = if key.starts_with("page") {
                            (self.view.bounds.size.height / self.view.height.max(px(1.)))
                                .floor()
                                .max(1.) as isize
                        } else {
                            1
                        };
                        self.view
                            .vertical(&self.doc, if key.ends_with("up") { -n } else { n })
                    }
                    _ => return,
                };
                self.doc.move_to(pos, m.shift);
                self.selection_changed(w, cx);
            }
        }
        w.prevent_default();
        cx.stop_propagation();
    }
    fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.options.disabled {
            return;
        }
        self.focus(w, cx);
        if let Some(i) = self.view.hit(&self.doc, e.position) {
            if e.click_count >= 3 {
                let line = self.view.range(&self.doc.text, self.view.row(i));
                self.doc.cursor = Cursor {
                    anchor: line.start,
                    head: line.end,
                };
            } else if e.click_count == 2 {
                self.doc.cursor = Cursor {
                    anchor: word(&self.doc.text, i, false),
                    head: word(&self.doc.text, i, true),
                };
            } else {
                self.doc.move_to(i, e.modifiers.shift);
            }
            self.view.dragging = true;
            self.selection_changed(w, cx);
        }
        cx.stop_propagation();
    }
    fn drag(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.view.dragging
            && e.dragging()
            && let Some(i) = self.view.hit(&self.doc, e.position)
        {
            self.doc.move_to(i, true);
            self.selection_changed(w, cx);
        }
    }
    fn scroll(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = e.delta.pixel_delta(self.view.height);
        let horizontal = if e.modifiers.shift { delta.y } else { delta.x };
        if !self.options.multiline && horizontal == px(0.) {
            return;
        }
        if self.options.multiline && !e.modifiers.shift {
            self.view.offset.y -= delta.y;
        }
        self.view.offset.x = (self.view.offset.x - horizontal)
            .max(px(0.))
            .min(self.view.max_x);
        self.view.reveal = false;
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let span = bytes(self.text(), r);
        let actual = units(self.text(), span.clone());
        *adjusted = Some(actual.clone());
        Some(if self.doc.masked {
            "•".repeat(actual.len())
        } else {
            self.text()[span].to_owned()
        })
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let c = self.doc.cursor;
        (!self.options.disabled || ignore_disabled).then(|| UTF16Selection {
            range: units(self.text(), c.range()),
            reversed: c.head < c.anchor,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let span = bytes(self.text(), r);
        self.doc.cursor = Cursor {
            anchor: span.start,
            head: span.end,
        };
        self.selection_changed(w, cx);
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text().encode_utf16().count())
    }
    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        !self.options.disabled
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.doc.marked.clone().map(|r| units(self.text(), r))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.doc.marked = None;
        cx.notify();
    }
    fn paste(&mut self, item: ClipboardItem, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(value) = item.text() {
            self.replace(None, &Zeroizing::new(value), false, None, w, cx);
        }
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(r.map(|r| bytes(self.text(), r)), text, false, None, w, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(
            r.map(|r| bytes(self.text(), r)),
            text,
            true,
            selected,
            w,
            cx,
        );
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let span = bytes(self.text(), r);
        Some(
            self.view
                .lines
                .iter()
                .find(|l| l.start <= span.start && l.end >= span.start)
                .map_or(bounds, |l| l.bounds(&self.doc, span, self.view.height)),
        )
    }
    fn selection_bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let span = bytes(self.text(), r);
        self.view
            .lines
            .iter()
            .filter(|l| span.start <= l.end && span.end >= l.start)
            .map(|l| l.bounds(&self.doc, span.clone(), self.view.height))
            .collect()
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let i = self.view.hit(&self.doc, p)?;
        Some(self.text()[..i].encode_utf16().count())
    }
}

impl Field {
    fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        style: TextStyle,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.options.disabled {
            w.handle_input(
                &self.focus,
                ElementInputHandler::new(bounds, cx.entity()),
                cx,
            );
        }
        let focused = self.focus.is_focused(w) && !self.options.disabled;
        let theme = cx.theme();
        let (hint_color, selection_color, caret_color) =
            (theme.muted_foreground, theme.selection, theme.caret);
        let doc = &self.doc;
        let view = &mut self.view;
        view.bounds = bounds;
        view.lines.clear();
        let height = style.line_height_in_pixels(w.rem_size()).max(px(1.));
        view.height = height;
        let active = view.row(doc.cursor.head);
        if view.reveal {
            let top = height * active as f32;
            view.offset.y = view
                .offset
                .y
                .min(top)
                .max(top + height - bounds.size.height);
        }
        view.offset.y = view
            .offset
            .y
            .min(height * (view.starts.len() as f32) - bounds.size.height)
            .max(px(0.));
        let first = (view.offset.y / height).floor() as usize;
        view.max_x = px(0.);
        let count = (bounds.size.height / height).ceil() as usize + 1;
        for row in first..(first + count).min(view.starts.len().max(1)) {
            let span = doc.displayed_range(view.range(&doc.text, row), row == active);
            let hint = doc.text.is_empty();
            let text: SharedString = if hint {
                self.placeholder.clone()
            } else {
                doc.visible(span.clone()).into()
            };
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: if hint { hint_color } else { style.color },
                ..Default::default()
            };
            let shape = w.text_system().shape_line(
                text,
                style.font_size.to_pixels(w.rem_size()),
                &[run],
                None,
            );
            view.max_x = view.max_x.max(shape.width() + px(2.) - bounds.size.width);
            let y = if self.options.multiline {
                height * row as f32 - view.offset.y
            } else {
                (bounds.size.height - height) * 0.5
            };
            let mut line = Line {
                start: span.start,
                end: span.end,
                origin: point(bounds.origin.x, bounds.origin.y + y),
                shape,
            };
            if view.reveal && active == row {
                let x = line.x(doc, doc.cursor.head) - bounds.origin.x;
                view.offset.x = view
                    .offset
                    .x
                    .min(x)
                    .max(x + px(2.) - bounds.size.width)
                    .max(px(0.));
            }
            if style.text_align == TextAlign::Right && line.shape.width() < bounds.size.width {
                line.origin.x += bounds.size.width - line.shape.width() - px(1.);
            } else {
                line.origin.x -= view.offset.x;
            }
            let selection = doc.cursor.range();
            if focused
                && !selection.is_empty()
                && selection.start < span.end
                && selection.end > span.start
            {
                w.paint_quad(fill(line.bounds(doc, selection, height), selection_color));
            }
            let _ = line
                .shape
                .paint(line.origin, height, TextAlign::Left, None, w, cx);
            if let Some(preedit) = &doc.marked
                && preedit.start < span.end
                && preedit.end > span.start
            {
                let mut rect = line.bounds(doc, preedit.clone(), height);
                rect.origin.y += height - px(1.);
                rect.size.height = px(1.);
                w.paint_quad(fill(rect, caret_color));
            }
            if focused && row == active {
                let x = line.x(doc, doc.cursor.head);
                w.paint_quad(fill(
                    Bounds::new(point(x, line.origin.y), size(px(1.5), height)),
                    caret_color,
                ));
            }
            view.lines.push(line);
        }
        view.offset.x = view.offset.x.min(view.max_x);
        view.reveal = false;
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let t = cx.theme();
        let entity = cx.entity();
        let mut root = div()
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .gap(px(4.));
        if self.options.appearance {
            root = root
                .bg(t.popover)
                .rounded(px(6.))
                .px(px(8.))
                .border_1()
                .border_color(if focused { t.ring } else { t.input });
        }
        if self.options.disabled {
            root = root.opacity(0.55);
        }
        let mut row = root.track_focus(&self.focus).child(
            div().flex_1().min_w_0().h_full().overflow_hidden().child(
                canvas(
                    |_, w, _| w.text_style(),
                    move |b, style, w, cx| {
                        w.with_content_mask(Some(ContentMask { bounds: b }), |w| {
                            entity.update(cx, |this, cx| this.paint(b, style, w, cx))
                        });
                    },
                )
                .size_full(),
            ),
        );
        if self.options.disabled {
            return row;
        }
        row = row
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.view.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.view.dragging = false),
            )
            .on_scroll(cx.listener(Self::scroll));
        if self.options.cleanable && !self.doc.text.is_empty() {
            row = row.child(
                div()
                    .id("clear")
                    .cursor_pointer()
                    .text_color(t.muted_foreground)
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .hover(|s| s.bg(t.list_active).text_color(t.foreground))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, w, cx| {
                            this.focus(w, cx);
                            this.replace(Some(0..this.doc.text.len()), "", false, None, w, cx);
                            cx.stop_propagation();
                            w.prevent_default();
                        }),
                    )
                    .child("×"),
            );
        }
        row
    }
}

#[derive(IntoElement)]
pub struct FieldView<const M: bool> {
    field: Entity<Field>,
    style: StyleRefinement,
    options: Options,
}
impl<const M: bool> Styled for FieldView<M> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl<const M: bool> FieldView<M> {
    pub fn new(field: &Entity<Field>) -> Self {
        Self {
            field: field.clone(),
            style: Default::default(),
            options: Options {
                appearance: true,
                multiline: M,
                ..Options::default()
            },
        }
    }
    pub fn cleanable(mut self, v: bool) -> Self {
        self.options.cleanable = v;
        self
    }
    pub fn appearance(mut self, v: bool) -> Self {
        self.options.appearance = v;
        self
    }
    pub fn disabled(mut self, v: bool) -> Self {
        self.options.disabled = v;
        self
    }
    pub fn small(self) -> Self {
        self.text_sm()
    }
    pub fn large(self) -> Self {
        self.text_lg()
    }
}
impl<const M: bool> RenderOnce for FieldView<M> {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.field
            .update(cx, |field, _| field.options = self.options);
        let mut root = div().w_full().min_w_0().h(px(32.));
        root.style().refine(&self.style);
        root.child(self.field)
    }
}

#[cfg(test)]
mod tests {
    use super::{Cursor, Document, Viewport, bytes, next, prev, units, word};

    fn document(value: &str) -> Document {
        let mut doc = Document::default();
        doc.reset(value.to_owned());
        doc
    }

    #[test]
    fn utf16_round_trip_includes_surrogates_and_combining_marks() {
        let s = "A😀中e\u{301}\n文𩸽";
        for start in 0..=s.len() {
            for end in start..=s.len() {
                if s.is_char_boundary(start) && s.is_char_boundary(end) {
                    let r = start..end;
                    assert_eq!(bytes(s, units(s, r.clone())), r);
                }
            }
        }
    }

    #[test]
    fn stale_ime_offsets_clip_to_valid_utf8() {
        let text = "a😀b";
        assert_eq!(bytes(text, 2..3), 1..5);
        assert_eq!(bytes(text, 4..usize::MAX), 6..6);
        assert_eq!(bytes(text, text.len()..1), 6..6);
        assert_eq!(bytes("", 0..7), 0..0);
    }

    #[test]
    fn successive_preedits_commit_and_undo_as_one_change() {
        let mut doc = document("甲😀old乙");
        doc.cursor = Cursor {
            anchor: 10,
            head: 7,
        };
        doc.edit(None, "z", true, Some(1..1));
        doc.edit(None, "zhong", true, Some(1..5));
        assert_eq!(doc.text.as_str(), "甲😀zhong乙");
        assert_eq!(doc.marked, Some(7..12));
        assert_eq!(doc.cursor.range(), 8..12);
        doc.edit(None, "中", false, None);
        assert_eq!(doc.marked, None);
        assert_eq!(doc.text.as_str(), "甲😀中乙");
        assert!(doc.history(false));
        assert_eq!(doc.text.as_str(), "甲😀old乙");
        assert_eq!(
            doc.cursor,
            Cursor {
                anchor: 10,
                head: 7
            }
        );
        assert!(!doc.history(false));
        assert!(doc.history(true));
        assert_eq!(doc.text.as_str(), "甲😀中乙");
        assert_eq!(doc.cursor, Cursor::at(10));
    }

    #[test]
    fn ime_relative_selection_counts_utf16_not_utf8() {
        let mut doc = document("中");
        doc.edit(None, "😀文", true, Some(2..3));
        assert_eq!(doc.cursor.range(), 7..10);
        assert_eq!(units(&doc.text, doc.cursor.range()), 3..4);
        doc.edit(None, "", true, None);
        assert!(doc.marked.is_none());
        assert_eq!(doc.text.as_str(), "中");
        assert_eq!(doc.cursor, Cursor::at(3));
    }

    #[test]
    fn explicit_native_replacement_precedes_selection() {
        let mut doc = document("A😀尾");
        doc.edit(Some(bytes(&doc.text, 1..3)), "头", false, None);
        assert_eq!(doc.text.as_str(), "A头尾");
        assert_eq!(doc.cursor, Cursor::at(4));
    }

    #[test]
    fn replace_reverse_selection_preserves_clipboard_and_undo_order() {
        let mut doc = document("a中文");
        assert!(doc.copy().is_none());
        doc.move_to(1, true);
        assert_eq!(doc.copy().as_deref(), Some("中文"));
        doc.edit(None, "", false, None);
        assert_eq!(doc.text.as_str(), "a");
        assert!(doc.history(false));
        assert_eq!(doc.copy().as_deref(), Some("中文"));
        doc.edit(None, "new", false, None);
        assert!(!doc.history(true));
        assert_eq!(doc.text.as_str(), "anew");
    }

    #[test]
    fn masked_input_never_enters_history_or_clipboard_or_layout() {
        let mut doc = Document {
            masked: true,
            ..Default::default()
        };
        doc.edit(None, "synthetic", false, None);
        doc.edit(Some(0..9), "密😀", true, Some(3..3));
        doc.edit(None, "口令😀", false, None);
        doc.move_to(0, true);
        assert_eq!(doc.visible(doc.cursor.range()), "•••");
        assert!(doc.copy().is_none());
        assert!(doc.undo.steps.is_empty() && doc.redo.steps.is_empty());
        assert!(!doc.history(false));
        doc.reset(String::new());
        assert!(doc.text.is_empty() && doc.masked);
        assert_eq!(doc.cursor, Cursor::at(0));
        assert_eq!(doc.marked, None);
    }

    #[test]
    fn masked_submit_moves_the_only_buffer_and_resets_preedit() {
        let mut doc = Document {
            masked: true,
            ..Default::default()
        };
        doc.edit(None, "口令🔒", true, None);
        let allocation = doc.text.as_ptr();
        let secret = doc.take_secret();
        assert_eq!(secret.as_ptr(), allocation);
        assert_eq!(secret.as_str(), "口令🔒");
        assert!(doc.text.is_empty() && doc.masked);
        assert_eq!(doc.cursor, Cursor::default());
        assert!(doc.marked.is_none() && !doc.history(false));
    }

    #[test]
    fn masked_replacement_changes_only_selection() {
        let mut doc = Document {
            masked: true,
            ..Default::default()
        };
        doc.reset("a测试b".to_string());
        doc.edit(Some(1..7), "🚩", false, None);
        assert_eq!(doc.text.as_str(), "a🚩b");
        doc.edit(Some(1..5), "", false, None);
        assert_eq!(doc.text.as_str(), "ab");
        assert!(doc.undo.steps.is_empty());
    }

    #[test]
    fn history_bounds_many_keystrokes_and_reset_clears_history() {
        let mut doc = document("");
        for _ in 0..256 {
            doc.edit(None, "x", false, None);
        }
        assert_eq!(doc.undo.steps.len(), 128);
        for _ in 0..128 {
            assert!(doc.history(false));
        }
        assert!(!doc.history(false));
        assert_eq!(doc.text.len(), 128);
        doc.reset("search".to_owned());
        assert!(!doc.history(true));
    }

    #[test]
    fn undo_delta_is_independent_of_original_clip_size() {
        let mut doc = document(&"甲".repeat(100_000));
        doc.move_to(108, false);
        doc.edit(Some(105..108), "乙", false, None);
        assert_eq!(doc.undo.bytes, 3);
        assert!(doc.history(false));
        assert_eq!(doc.text.len(), 300_000);
        assert_eq!(&doc.text[105..108], "甲");
    }

    #[test]
    fn navigation_treats_windows_line_breaks_as_a_unit() {
        let text = "中\r\n😀a";
        let mut i = 0;
        for target in [3, 5, 9, 10] {
            assert_eq!(next(text, i), target);
            assert_eq!(prev(text, target), i);
            i = target;
        }
        assert_eq!(next(text, i), i);
        assert_eq!(prev(text, 0), 0);
    }

    #[test]
    fn line_lookup_handles_empty_rows_mixed_endings_and_trailing_break() {
        let mut view = Viewport::default();
        let s = "a\r\n\n😀\n";
        view.index(s);
        assert_eq!(view.starts, [0, 3, 4, 9]);
        assert_eq!(view.range(s, 0), 0..1);
        assert_eq!(view.range(s, 1), 3..3);
        assert_eq!(view.range(s, 2), 4..8);
        assert_eq!(view.range(s, 3), 9..9);
        assert_eq!(view.row(s.len()), 3);
        view.index("");
        assert_eq!(view.range("", 0), 0..0);
    }

    #[test]
    fn moving_between_rows_preserves_scalar_column_and_clamps_on_short_rows() {
        let mut doc = document("甲乙丙\n😀ab\nx");
        let mut view = Viewport::default();
        view.index(&doc.text);
        doc.move_to(6, false);
        let next = view.vertical(&doc, 1);
        assert_eq!(next, 15);
        doc.move_to(next, true);
        assert_eq!(doc.cursor.range(), 6..15);
        assert_eq!(view.vertical(&doc, -1), 6);
        assert_eq!(view.vertical(&doc, 20), doc.text.len());
    }

    #[test]
    fn long_line_shaping_window_follows_caret_without_splitting_scalars() {
        let mut doc = document(&"中🙂".repeat(20_000));
        for i in [0, 1, 2000, 7000, 20_000] {
            doc.move_to(i * 7, false);
            let span = doc.displayed_range(0..doc.text.len(), true);
            assert!(doc.text.is_char_boundary(span.start) && doc.text.is_char_boundary(span.end));
            assert!(span.len() <= 8192);
            assert!(span.start <= doc.cursor.head && span.end >= doc.cursor.head);
        }
    }

    #[test]
    fn word_motion_skips_whitespace_and_respects_unicode() {
        let s = "one  二三\n😀";
        assert_eq!(word(s, 0, true), 3);
        assert_eq!(word(s, 3, true), 11);
        assert_eq!(word(s, 11, false), 5);
        assert_eq!(word(s, s.len(), false), 12);
    }
}
