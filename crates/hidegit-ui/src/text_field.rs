//! A text field: a caret, a selection, input methods, the clipboard and undo.
//!
//! One line for a branch name or a filter, several for a commit message. GPUI
//! ships no editor, so this is hideGit's; it follows the platform's own keys.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, PaintQuad, Pixels, Point, Render, Role, ScrollEvent, SharedString, Style,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, div, fill,
    point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{ActiveTheme as _, CODE, CODE_LINE, MONOSPACE};

actions!(
    text_field,
    [
        Backspace,
        Delete,
        DeleteWordBack,
        DeleteWordForward,
        DeleteToLineStart,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        LineStart,
        LineEnd,
        TextStart,
        TextEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Enter,
        Confirm,
        Cancel,
    ]
);

/// The key context a focused field adds, for bindings that must not fire while
/// somebody is typing.
pub const KEY_CONTEXT: &str = "TextField";

/// Binds the editing keys. Call it once, when the application starts.
pub fn bind_keys(cx: &mut App) {
    let field = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, field),
        KeyBinding::new("shift-backspace", Backspace, field),
        KeyBinding::new("delete", Delete, field),
        KeyBinding::new("left", Left, field),
        KeyBinding::new("right", Right, field),
        KeyBinding::new("up", Up, field),
        KeyBinding::new("down", Down, field),
        KeyBinding::new("home", LineStart, field),
        KeyBinding::new("end", LineEnd, field),
        KeyBinding::new("shift-left", SelectLeft, field),
        KeyBinding::new("shift-right", SelectRight, field),
        KeyBinding::new("shift-up", SelectUp, field),
        KeyBinding::new("shift-down", SelectDown, field),
        KeyBinding::new("shift-home", SelectLineStart, field),
        KeyBinding::new("shift-end", SelectLineEnd, field),
        KeyBinding::new(secondary!("a"), SelectAll, field),
        KeyBinding::new(secondary!("c"), Copy, field),
        KeyBinding::new(secondary!("x"), Cut, field),
        KeyBinding::new(secondary!("v"), Paste, field),
        KeyBinding::new(secondary!("z"), Undo, field),
        KeyBinding::new(secondary!("shift-z"), Redo, field),
        KeyBinding::new("enter", Enter, field),
        KeyBinding::new("shift-enter", Enter, field),
        KeyBinding::new(secondary!("enter"), Confirm, field),
        KeyBinding::new("escape", Cancel, field),
    ]);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("alt-backspace", DeleteWordBack, field),
            KeyBinding::new("alt-delete", DeleteWordForward, field),
            KeyBinding::new("cmd-backspace", DeleteToLineStart, field),
            KeyBinding::new("alt-left", WordLeft, field),
            KeyBinding::new("alt-right", WordRight, field),
            KeyBinding::new("alt-shift-left", SelectWordLeft, field),
            KeyBinding::new("alt-shift-right", SelectWordRight, field),
            KeyBinding::new("cmd-left", LineStart, field),
            KeyBinding::new("cmd-right", LineEnd, field),
            KeyBinding::new("cmd-shift-left", SelectLineStart, field),
            KeyBinding::new("cmd-shift-right", SelectLineEnd, field),
            KeyBinding::new("cmd-up", TextStart, field),
            KeyBinding::new("cmd-down", TextEnd, field),
            KeyBinding::new("ctrl-a", LineStart, field),
            KeyBinding::new("ctrl-e", LineEnd, field),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-backspace", DeleteWordBack, field),
            KeyBinding::new("ctrl-delete", DeleteWordForward, field),
            KeyBinding::new("ctrl-left", WordLeft, field),
            KeyBinding::new("ctrl-right", WordRight, field),
            KeyBinding::new("ctrl-shift-left", SelectWordLeft, field),
            KeyBinding::new("ctrl-shift-right", SelectWordRight, field),
            KeyBinding::new("ctrl-home", TextStart, field),
            KeyBinding::new("ctrl-end", TextEnd, field),
            KeyBinding::new("ctrl-y", Redo, field),
        ]);
    }
}

/// What a [`TextField`] tells whoever owns it.
#[derive(Clone, std::marker::Copy, Debug, PartialEq, Eq)]
pub enum TextFieldEvent {
    /// The user changed the text.
    Edited,
    /// Enter in a field of one line; Command- or Control-Enter in any.
    Confirmed,
    /// Escape.
    Cancelled,
    /// The keyboard went elsewhere.
    Blurred,
}

/// A state undo can return to.
#[derive(Clone, Debug)]
struct Snapshot {
    text: String,
    selection: Range<usize>,
}

/// What stands for each byte of a text that is not shown. By the byte and not by
/// the character, so that a place in one is a multiple of a place in the other;
/// a token is ASCII, where they are the same.
const DOT: &str = "•";

/// Where the last frame drew the text, for the mouse and the input method.
struct Drawn {
    lines: Vec<WrappedLine>,
    line_height: Pixels,
    bounds: Bounds<Pixels>,
    /// How many bytes were drawn for each byte of the text.
    scale: usize,
}

impl Drawn {
    /// Where `offset` is, from the top left of the text.
    fn position(&self, offset: usize) -> Point<Pixels> {
        let offset = offset * self.scale;
        let (mut start, mut top) = (0, px(0.));
        for line in &self.lines {
            if offset <= start + line.len() {
                let within = line
                    .position_for_index(offset - start, self.line_height)
                    .unwrap_or_default();
                return point(within.x, top + within.y);
            }
            start += line.len() + 1;
            top += line.size(self.line_height).height;
        }
        point(px(0.), top)
    }

    /// The offset nearest to a position from the top left of the text.
    fn offset(&self, position: Point<Pixels>) -> usize {
        if position.y < px(0.) {
            return 0;
        }
        let (mut start, mut top) = (0, px(0.));
        for line in &self.lines {
            let height = line.size(self.line_height).height;
            if position.y < top + height {
                let within = point(position.x.max(px(0.)), position.y - top);
                let index = match line.closest_index_for_position(within, self.line_height) {
                    Ok(index) | Err(index) => index,
                };
                return (start + index.min(line.len())) / self.scale;
            }
            start += line.len() + 1;
            top += height;
        }
        start.saturating_sub(1) / self.scale
    }

    fn height(&self) -> Pixels {
        self.lines
            .iter()
            .fold(px(0.), |sum, line| sum + line.size(self.line_height).height)
    }

    fn width(&self) -> Pixels {
        self.lines
            .iter()
            .map(|line| line.size(self.line_height).width)
            .fold(px(0.), Pixels::max)
    }
}

pub struct TextField {
    text: String,
    placeholder: SharedString,
    focus: FocusHandle,
    /// Byte offsets, always on character boundaries. Empty means a caret.
    selection: Range<usize>,
    /// Whether the caret is at the start of the selection.
    reversed: bool,
    /// Text an input method is still composing.
    marked: Option<Range<usize>>,
    multiline: bool,
    secret: bool,
    /// Whether what it is for is written above it.
    labelled: bool,
    code: bool,
    disabled: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Whether the next typed character belongs to the last undo step.
    typing: bool,
    selecting: bool,
    /// How far the text is scrolled out of the field.
    scroll: Point<Pixels>,
    /// Whether the next frame must bring the caret into view.
    reveal: bool,
    drawn: Option<Drawn>,
    _blur: gpui::Subscription,
}

impl std::fmt::Debug for TextField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextField")
            .field("text", &self.shown())
            .field("selection", &self.selection)
            .field("multiline", &self.multiline)
            .finish_non_exhaustive()
    }
}

impl Drop for TextField {
    fn drop(&mut self) {
        if self.secret {
            zeroize::Zeroize::zeroize(&mut self.text);
        }
    }
}

impl EventEmitter<TextFieldEvent> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    /// A field of one line.
    pub fn new(
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_index(0).tab_stop(true);
        let blur = cx.on_blur(&focus, window, |this: &mut Self, _, cx| {
            this.selecting = false;
            this.typing = false;
            cx.emit(TextFieldEvent::Blurred);
            cx.notify();
        });
        Self {
            text: String::new(),
            placeholder: placeholder.into(),
            focus,
            selection: 0..0,
            reversed: false,
            marked: None,
            multiline: false,
            secret: false,
            labelled: false,
            code: false,
            disabled: false,
            undo: Vec::new(),
            redo: Vec::new(),
            typing: false,
            selecting: false,
            scroll: Point::default(),
            reveal: false,
            drawn: None,
            _blur: blur,
        }
    }

    /// Lets the text run over several lines, wrapped to the width. Enter breaks
    /// the line, and the field fills the height it is given.
    #[must_use]
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// Draws dots in place of the text, and gives it to nobody: not to the
    /// clipboard, a screen reader, an input method or undo. It is overwritten when
    /// the field goes.
    #[must_use]
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// Leaves out what is drawn while it is empty, because that is above the field.
    /// A screen reader still has it from here.
    #[must_use]
    pub fn labelled(mut self) -> Self {
        self.labelled = true;
        self
    }

    /// Draws the text the way a diff does.
    #[must_use]
    pub fn code(mut self) -> Self {
        self.code = true;
        self
    }

    /// The text as it may be seen.
    fn shown(&self) -> SharedString {
        if self.secret {
            DOT.repeat(self.text.len()).into()
        } else {
            self.text.clone().into()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replaces the text from the outside. Nothing is emitted, and undo does
    /// not reach back past it.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.text == text {
            return;
        }
        self.text = self.accepted(text);
        self.selection = self.text.len()..self.text.len();
        self.reversed = false;
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.typing = false;
        self.reveal = true;
        cx.notify();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection = 0..self.text.len();
        self.reversed = false;
        cx.notify();
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// `text` as this field can hold it: line breaks normalised, or turned into
    /// spaces when there is one line, and no other control characters.
    fn accepted(&self, text: &str) -> String {
        text.replace("\r\n", "\n")
            .chars()
            .filter_map(|c| match c {
                '\n' | '\r' if self.multiline => Some('\n'),
                '\n' | '\r' => Some(' '),
                '\t' => Some('\t'),
                c if c.is_control() => None,
                c => Some(c),
            })
            .collect()
    }

    fn caret(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        self.reversed = false;
        self.typing = false;
        self.reveal = true;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let anchor = if self.reversed {
            self.selection.end
        } else {
            self.selection.start
        };
        self.reversed = offset < anchor;
        self.selection = offset.min(anchor)..offset.max(anchor);
        self.typing = false;
        self.reveal = true;
        cx.notify();
    }

    fn go(&mut self, offset: usize, select: bool, cx: &mut Context<Self>) {
        if select {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn previous(&self, offset: usize) -> usize {
        self.text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self, offset: usize) -> usize {
        self.text[offset..]
            .graphemes(true)
            .next()
            .map_or(offset, |grapheme| offset + grapheme.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        // Where the words of a secret end is part of the secret.
        if self.secret {
            return 0;
        }
        self.text[..offset]
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_word(&self, offset: usize) -> usize {
        if self.secret {
            return self.text.len();
        }
        self.text[offset..]
            .unicode_word_indices()
            .next()
            .map_or(self.text.len(), |(i, word)| offset + i + word.len())
    }

    fn line_start(&self, offset: usize) -> usize {
        self.text[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |i| offset + i)
    }

    /// The offset one drawn line above or below the caret.
    fn vertical(&self, down: bool) -> usize {
        let caret = self.caret();
        let ends = if down { self.text.len() } else { 0 };
        let Some(drawn) = &self.drawn else {
            return ends;
        };
        let at = drawn.position(caret);
        let y = if down {
            at.y + drawn.line_height * 1.5
        } else {
            at.y - drawn.line_height * 0.5
        };
        if y < px(0.) || y >= drawn.height() {
            return ends;
        }
        drawn.offset(point(at.x, y))
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selection: self.selection.clone(),
        }
    }

    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.text = snapshot.text;
        self.selection = snapshot.selection;
        self.reversed = false;
        self.marked = None;
        self.typing = false;
        self.reveal = true;
        cx.emit(TextFieldEvent::Edited);
        cx.notify();
    }

    /// Makes what is there a step that undo can return to.
    fn remember(&mut self) {
        // It would be a copy of the secret for every few characters of it.
        if !self.secret {
            self.undo.push(self.snapshot());
        }
    }

    /// Replaces `range` with `new`, as one undo step. A run of typed characters
    /// up to the next space counts as one.
    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Self>) {
        if self.disabled || (range.is_empty() && new.is_empty()) {
            return;
        }
        let typed =
            range.is_empty() && new.chars().count() == 1 && !new.chars().all(char::is_whitespace);
        if !(typed && self.typing) {
            self.remember();
        }
        self.redo.clear();
        self.typing = typed;
        self.text.replace_range(range.clone(), new);
        let end = range.start + new.len();
        self.selection = end..end;
        self.reversed = false;
        self.marked = None;
        self.reveal = true;
        cx.emit(TextFieldEvent::Edited);
        cx.notify();
    }

    /// Deletes the selection, or from the caret to `offset` without one.
    fn delete_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let range = if self.selection.is_empty() {
            let caret = self.caret();
            offset.min(caret)..offset.max(caret)
        } else {
            self.selection.clone()
        };
        self.replace(range, "", cx);
    }

    fn offset_at(&self, position: Point<Pixels>) -> usize {
        let at = self.drawn.as_ref().map_or(0, |drawn| {
            drawn.offset(position - drawn.bounds.origin + self.scroll)
        });
        // What was drawn is not always the text: an empty field draws its
        // placeholder, and the text may have changed since the last frame.
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.focus.focus(window, cx);
        let offset = self.offset_at(event.position);
        match event.click_count {
            2 => {
                let word = self
                    .text
                    .split_word_bound_indices()
                    .map(|(i, word)| i..i + word.len())
                    .find(|word| word.contains(&offset))
                    .unwrap_or(offset..offset);
                self.move_to(word.start, cx);
                self.select_to(word.end, cx);
            }
            3.. => {
                let (start, end) = (self.line_start(offset), self.line_end(offset));
                self.move_to(start, cx);
                self.select_to(end, cx);
            }
            _ => {
                self.selecting = true;
                self.go(offset, event.modifiers.shift, cx);
            }
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            let offset = self.offset_at(event.position);
            if offset != self.caret() {
                self.select_to(offset, cx);
            }
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drawn) = &self.drawn else { return };
        let overflow = (drawn.height() - drawn.bounds.size.height).max(px(0.));
        let delta = event.delta.pixel_delta(drawn.line_height);
        let scrolled = (self.scroll.y - delta.y).clamp(px(0.), overflow);
        // At either end the wheel belongs to whatever the field is in.
        if scrolled != self.scroll.y {
            self.scroll.y = scrolled;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn copy(&self, cx: &mut App) {
        if !self.selection.is_empty() && !self.secret {
            let text = self.text[self.selection.clone()].to_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn utf8_offset(&self, offset: usize) -> usize {
        let mut seen = 0;
        for (i, c) in self.text.char_indices() {
            if seen >= offset {
                return i;
            }
            seen += c.len_utf16();
        }
        self.text.len()
    }

    fn utf16_offset(&self, offset: usize) -> usize {
        self.text[..offset].encode_utf16().count()
    }

    fn utf8_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8_offset(range.start)..self.utf8_offset(range.end)
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_offset(range.start)..self.utf16_offset(range.end)
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.secret {
            return None;
        }
        let range = self.utf8_range(&range);
        actual.replace(self.utf16_range(&range));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(&self.selection),
            reversed: self.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.utf8_range(&range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        let text = self.accepted(text);
        self.replace(range, &text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        let range = range
            .map(|range| self.utf8_range(&range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        // One undo step for the whole composition, taken where it starts.
        if self.marked.is_none() {
            self.remember();
            self.redo.clear();
        }
        self.typing = false;
        let text = self.accepted(text);
        self.text.replace_range(range.clone(), &text);
        let start = range.start;
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        self.selection = selected.map_or(start + text.len()..start + text.len(), |selected| {
            let base = self.utf16_offset(start);
            self.utf8_range(&(base + selected.start..base + selected.end))
        });
        self.reversed = false;
        self.reveal = true;
        cx.emit(TextFieldEvent::Edited);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.utf8_range(&range);
        let drawn = self.drawn.as_ref()?;
        let origin = bounds.origin - self.scroll;
        let (start, end) = (drawn.position(range.start), drawn.position(range.end));
        let width = if start.y == end.y {
            end.x - start.x
        } else {
            px(0.)
        };
        Some(Bounds::new(origin + start, size(width, drawn.line_height)))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.drawn.as_ref()?;
        Some(self.utf16_offset(self.offset_at(position)))
    }
}

/// Draws the text, the caret and the selection.
struct TextElement(Entity<TextField>);

struct Prepared {
    drawn: Drawn,
    scroll: Point<Pixels>,
    selection: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Prepared>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = if self.0.read(cx).multiline {
            relative(1.).into()
        } else {
            window.line_height().into()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Prepared> {
        let theme = cx.theme();
        let field = self.0.read(cx);
        let style = window.text_style();
        let empty = field.text.is_empty();
        let text: SharedString = if empty && field.labelled {
            SharedString::default()
        } else if empty {
            field.placeholder.clone()
        } else {
            field.shown()
        };
        let scale = if field.secret && !empty { DOT.len() } else { 1 };
        let run = |len, underline| TextRun {
            len,
            font: style.font(),
            color: if empty { theme.muted } else { style.color },
            background_color: None,
            underline,
            strikethrough: None,
        };
        let runs = match &field.marked {
            Some(marked) if !empty => vec![
                run(marked.start * scale, None),
                run(
                    marked.len() * scale,
                    Some(UnderlineStyle {
                        color: Some(style.color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                ),
                run(text.len() - marked.end * scale, None),
            ],
            _ => vec![run(text.len(), None)],
        };
        let drawn = Drawn {
            lines: window
                .text_system()
                .shape_text(
                    text,
                    style.font_size.to_pixels(window.rem_size()),
                    &runs,
                    field.multiline.then_some(bounds.size.width),
                    None,
                )
                .ok()?
                .into_vec(),
            line_height: window.line_height(),
            bounds,
            scale,
        };

        let caret_width = px(1.5);
        let caret = if empty {
            // Beside the first letter of what the field asks for, and not on it.
            point(px(-1.5), px(0.))
        } else {
            drawn.position(field.caret())
        };

        // Keep the scroll within the text, and the caret within the field.
        let mut scroll = field.scroll;
        if empty {
            scroll = Point::default();
        }
        // A field nobody is typing in shows how its text begins.
        if field.reveal && field.focus.is_focused(window) {
            let visible = bounds.size;
            scroll.x = scroll
                .x
                .min(caret.x)
                .max(caret.x + caret_width - visible.width);
            scroll.y = scroll
                .y
                .min(caret.y)
                .max(caret.y + drawn.line_height - visible.height);
        }
        let overflow = |content: Pixels, visible: Pixels| (content - visible).max(px(0.));
        scroll.x = scroll.x.clamp(
            px(0.),
            overflow(drawn.width() + caret_width, bounds.size.width),
        );
        scroll.y = scroll
            .y
            .clamp(px(0.), overflow(drawn.height(), bounds.size.height));

        let origin = bounds.origin - scroll;
        let focused = field.focus.is_focused(window);
        // Two fields with something marked, and nothing says which one a key goes to.
        let selection = if field.selection.is_empty() || empty || !focused {
            Vec::new()
        } else {
            let start = drawn.position(field.selection.start);
            let end = drawn.position(field.selection.end);
            let rows = ((end.y - start.y) / drawn.line_height).round() as usize;
            (0..=rows)
                .map(|row| {
                    let left = if row == 0 { start.x } else { px(0.) };
                    let right = if row == rows {
                        end.x
                    } else {
                        bounds.size.width
                    };
                    let top = start.y + drawn.line_height * row as f32;
                    fill(
                        Bounds::new(
                            origin + point(left, top),
                            size((right - left).max(px(0.)), drawn.line_height),
                        ),
                        theme.text_selection,
                    )
                })
                .collect()
        };
        let caret = (focused && field.selection.is_empty() && !field.disabled).then(|| {
            fill(
                Bounds::new(origin + caret, size(caret_width, drawn.line_height)),
                theme.accent,
            )
        });

        Some(Prepared {
            drawn,
            scroll,
            selection,
            caret,
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepared: &mut Option<Prepared>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        let Some(prepared) = prepared.take() else {
            return;
        };
        for quad in prepared.selection {
            window.paint_quad(quad);
        }
        let drawn = prepared.drawn;
        let mut origin = bounds.origin - prepared.scroll;
        for line in &drawn.lines {
            // A line that fails to paint is a missing glyph run, and the next
            // frame tries again; there is nobody useful to tell.
            let _ = line.paint(origin, drawn.line_height, TextAlign::Left, None, window, cx);
            origin.y += line.size(drawn.line_height).height;
        }
        if let Some(caret) = prepared.caret {
            window.paint_quad(caret);
        }
        self.0.update(cx, |field, _| {
            field.drawn = Some(drawn);
            field.scroll = prepared.scroll;
            // Kept for when the field is focused, if it is not yet.
            field.reveal &= !field.focus.is_focused(window);
        });
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let focused = self.focus.is_focused(window);
        let role = if self.multiline {
            Role::MultilineTextInput
        } else {
            Role::TextInput
        };
        div()
            .id("text-field")
            .role(role)
            .aria_label(self.placeholder.clone())
            .aria_value(self.shown())
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Backspace, _, cx| {
                this.delete_to(this.previous(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &Delete, _, cx| {
                this.delete_to(this.next(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteWordBack, _, cx| {
                this.delete_to(this.previous_word(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteWordForward, _, cx| {
                this.delete_to(this.next_word(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteToLineStart, _, cx| {
                this.delete_to(this.line_start(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &Left, _, cx| {
                let to = if this.selection.is_empty() {
                    this.previous(this.caret())
                } else {
                    this.selection.start
                };
                this.move_to(to, cx);
            }))
            .on_action(cx.listener(|this, _: &Right, _, cx| {
                let to = if this.selection.is_empty() {
                    this.next(this.caret())
                } else {
                    this.selection.end
                };
                this.move_to(to, cx);
            }))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.move_to(this.vertical(false), cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.move_to(this.vertical(true), cx)))
            .on_action(cx.listener(|this, _: &SelectUp, _, cx| {
                this.select_to(this.vertical(false), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectDown, _, cx| {
                this.select_to(this.vertical(true), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                this.select_to(this.previous(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                this.select_to(this.next(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &WordLeft, _, cx| {
                this.move_to(this.previous_word(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &WordRight, _, cx| {
                this.move_to(this.next_word(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWordLeft, _, cx| {
                this.select_to(this.previous_word(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectWordRight, _, cx| {
                this.select_to(this.next_word(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &LineStart, _, cx| {
                this.move_to(this.line_start(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &LineEnd, _, cx| {
                this.move_to(this.line_end(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLineStart, _, cx| {
                this.select_to(this.line_start(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLineEnd, _, cx| {
                this.select_to(this.line_end(this.caret()), cx);
            }))
            .on_action(cx.listener(|this, _: &TextStart, _, cx| this.move_to(0, cx)))
            .on_action(cx.listener(|this, _: &TextEnd, _, cx| {
                this.move_to(this.text.len(), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| {
                this.copy(cx);
                this.replace(this.selection.clone(), "", cx);
            }))
            .on_action(cx.listener(|this, _: &Paste, _, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let text = this.accepted(&text);
                    this.replace(this.selection.clone(), &text, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                if let Some(snapshot) = this.undo.pop() {
                    this.redo.push(this.snapshot());
                    this.restore(snapshot, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                if let Some(snapshot) = this.redo.pop() {
                    this.undo.push(this.snapshot());
                    this.restore(snapshot, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Enter, _, cx| {
                if this.multiline {
                    this.replace(this.selection.clone(), "\n", cx);
                } else {
                    cx.emit(TextFieldEvent::Confirmed);
                }
            }))
            .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(TextFieldEvent::Confirmed)))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(TextFieldEvent::Cancelled)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.selecting = false),
            )
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .when(self.multiline, |field| {
                field.on_scroll(cx.listener(Self::on_scroll))
            })
            .w_full()
            .when(self.multiline, |field| {
                // The first line is as far from the edge as in a field of one line.
                let top = if self.code { px(6.) } else { px(3.) };
                field.h_full().pt(top).pb_1p5()
            })
            .when(!self.multiline, |field| {
                field.h(px(30.)).flex().items_center()
            })
            .px_2()
            .rounded_md()
            .border_1()
            .border_color(if focused { theme.accent } else { theme.border })
            .bg(theme.window)
            .text_sm()
            .when(self.code, |field| {
                field
                    .font_family(MONOSPACE)
                    .text_size(px(CODE))
                    .line_height(px(CODE_LINE))
            })
            .text_color(theme.text)
            .when(self.disabled, |field| field.opacity(0.45))
            .when(!self.disabled, |field| field.cursor(CursorStyle::IBeam))
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(TextElement(cx.entity())),
            )
    }
}
