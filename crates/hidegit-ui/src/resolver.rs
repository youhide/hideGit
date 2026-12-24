//! The conflict resolver: ours, theirs, and the result between them.
//!
//! One conflict at a time, because a file with nine of them shown whole looks
//! like one enormous decision. Aborting and continuing are in the banner above,
//! which counts the files that are left: they end the operation, not this file.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable as _, FontWeight, IntoElement, ListAlignment,
    ListState, Pixels, Render, Role, SharedString, Stateful, Subscription, Task, Window, div,
    prelude::*, px,
};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{OpenRepo, Resolver as Open};
use hidegit_core::conflict::{ConflictRegion, Resolution};
use hidegit_core::model::RepoState;

use crate::code::{self, Line};
use crate::components::{
    Accessible as _, Badge, Button, Cut, IconButton, Notice, Reads as _, Tone, Tooltip,
};
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::scroll;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, CODE, CODE_LINE, MONOSPACE, Theme};

mod whole;

pub use whole::WholeFile;

/// Under this, three panes side by side are too narrow to read code in, and the
/// result goes under the two sides.
const THREE_ACROSS: f32 = 840.;
/// The name the result is known by. Nothing in `update` focuses it.
const RESULT: &str = "conflict-result";

pub struct Resolver {
    model: Entity<Model>,
    result: Entity<TextField>,
    /// The result as the application last had it, so that the field is only
    /// touched when it was changed from elsewhere.
    shown: String,
    sides: [Side; 2],
    /// The lines before and after the conflict, which are the same on both sides.
    around: [Vec<Line>; 2],
    theme: Theme,
    /// Which conflict of which file is on screen, and what is in it.
    at: Option<(PathBuf, usize, ConflictRegion)>,
    /// Colouring both sides, on another thread.
    colouring: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

/// Ours or theirs.
struct Side {
    lines: Vec<Line>,
    list: ListState,
    /// How wide the list was drawn last.
    width: Pixels,
}

impl Side {
    /// In another width the list forgets how high its lines are, and would then take the
    /// few that were drawn for all there is to scroll.
    fn keep_heights(&mut self) {
        let width = self.list.viewport_bounds().size.width;
        if self.width != width {
            self.width = width;
            let _ = self.list.clone().with_uniform_item_height(px(CODE_LINE));
        }
    }
}

impl Default for Side {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            width: px(0.),
        }
    }
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolver")
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl Resolver {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = model.read(cx).state().app.text.get("resolver.placeholder");
        let hint = SharedString::from(hint.to_owned());
        let result = cx.new(|cx| TextField::new(hint, window, cx).multiline().code());
        let subscriptions = [
            cx.observe(&model, |this, _, cx| this.refresh(cx)),
            cx.subscribe_in(
                &result,
                window,
                |this, field, event, window, cx| match event {
                    TextFieldEvent::Edited => {
                        let written = field.read(cx).text().to_owned();
                        this.edited(written, window, cx);
                    }
                    TextFieldEvent::Cancelled => window.blur(cx),
                    TextFieldEvent::Confirmed | TextFieldEvent::Blurred => {}
                },
            ),
        ];
        let mut this = Self {
            model,
            result,
            shown: String::new(),
            sides: Default::default(),
            around: Default::default(),
            theme: cx.theme(),
            at: None,
            colouring: None,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    fn open<'a>(&self, cx: &'a App) -> Option<(&'a OpenRepo, &'a Open)> {
        let repo = self.model.read(cx).state().app.active_repo()?;
        Some((repo, repo.resolving()?))
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = self.open(cx).map(|(_, open)| {
            let text = open.editor.clone().or_else(|| {
                let region = open.focused_region()?;
                let chosen = open.resolutions.get(open.focused)?;
                Some(region.resolved_lines(chosen).concat())
            });
            let region = open.focused_region().cloned();
            let at = region.map(|region| (open.path.clone(), open.focused, region));
            (at, text.unwrap_or_default().replace("\r\n", "\n"))
        });
        let (at, text) = now.unzip();
        let at = at.flatten();
        let moved = at != self.at;
        self.at = at;
        if moved {
            self.paint(cx);
            let around = self.around.iter().map(Vec::len).sum::<usize>();
            for side in &self.sides {
                // Also where a side has nothing, one line says so.
                let count = around + side.lines.len().max(1);
                side.list.reset_with_uniform_height(count, px(CODE_LINE));
            }
        }
        let text = text.unwrap_or_default();
        if moved || text != self.shown {
            self.result
                .update(cx, |field, cx| field.set_text(&text, cx));
            self.shown = text;
        }
        cx.notify();
    }

    /// Colours both sides again.
    fn paint(&mut self, cx: &mut Context<Self>) {
        self.colouring = None;
        let open = self.open(cx).and_then(|(_, open)| {
            let region = open.focused_region()?;
            Some((
                open.path.clone(),
                [region.ours.clone(), region.theirs.clone()],
                open.around().map(<[String]>::to_vec),
            ))
        });
        let Some((path, texts, around)) = open else {
            self.around = Default::default();
            self.show(Default::default());
            return;
        };
        let theme = self.theme;
        let colour = move |path: &Path, lines: &[String]| {
            let lines = lines.iter().map(|line| line.trim_end_matches(['\r', '\n']));
            code::file(path, lines, &theme)
        };
        // Without a language, because they are there to be told from the conflict.
        self.around = around.map(|lines| colour(Path::new(""), &lines));
        let coloured = move |path: &Path| texts.each_ref().map(|side| colour(path, side));
        let plain = coloured(Path::new(""));
        match code::colouring(cx, move || coloured(&path), Self::show) {
            Ok(lines) => self.show(lines),
            Err(later) => {
                self.show(plain);
                self.colouring = Some(later);
            }
        }
    }

    fn show(&mut self, lines: [Vec<Line>; 2]) {
        for (side, lines) in self.sides.iter_mut().zip(lines) {
            side.lines = lines;
        }
    }

    fn send(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        self.model.update(cx, |model, cx| {
            if let Some(index) = model.state().app.active {
                model.send(Message::Repo(index, message), window, cx);
            }
        });
    }

    /// Typing is what opens the editor: nobody has to ask for it first.
    fn edited(&mut self, written: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, open)) = self.open(cx) else {
            return;
        };
        if open.editor.is_none() {
            self.send(RepoMessage::ConflictEditToggled, window, cx);
        }
        self.shown.clone_from(&written);
        self.send(RepoMessage::ConflictEdited(written), window, cx);
    }

    /// One side, as it is in its commit.
    fn side(
        &self,
        which: usize,
        open: &Open,
        bar: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let Some(region) = open.focused_region() else {
            return div().into_any_element();
        };
        let (key, selector, label) = if which == 0 {
            ("resolver.ours", "ours", &region.ours_label)
        } else {
            ("resolver.theirs", "theirs", &region.theirs_label)
        };
        let heading = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text.get(key).to_owned()),
            )
            .child(
                div()
                    .min_w_0()
                    .text_color(theme.muted)
                    .child(Cut::new(("side-label", which), label.clone())),
            );
        let list = self.sides[which].list.clone();
        let rows = cx.processor(move |this, at, _, cx| this.row(which, selector, at, cx));
        let body = div()
            .relative()
            .size_full()
            .text_size(px(CODE))
            .line_height(px(CODE_LINE))
            .child(gpui::list(list.clone(), rows).size_full())
            .child(bar)
            .into_any_element();
        let name = format!("{}, {label}", text.get(key));
        let pane = pane(selector, heading, body).aria_label(name);
        scroll::reachable(pane, list, theme).into_any_element()
    }

    /// One line of a side: of the conflict, or fainter one of those around it.
    fn row(&self, which: usize, side: &'static str, at: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let row = |id: (&'static str, usize)| {
            let row = div().id(id).debug_selector(|| format!("{}-{}", id.0, id.1));
            row.role(Role::Label)
                .w_full()
                .min_h(px(CODE_LINE))
                .pl(px(10.))
                .pr_3()
                // What tells the lines of the conflict from those around it.
                .border_l_2()
                .border_color(gpui::transparent_black())
        };
        let draw = |row: Stateful<Div>, line: &Line| {
            let row = row.aria_value(line.text.clone()).font_family(MONOSPACE);
            row.child(line.draw()).into_any_element()
        };
        let [before, after] = &self.around;
        let lines = &self.sides[which].lines;
        if let Some(line) = before.get(at) {
            return draw(row(("before", at)).text_color(theme.muted), line);
        }
        let at = at - before.len();
        if let Some(line) = lines.get(at) {
            return draw(row((side, at)).border_color(theme.control), line);
        }
        if lines.is_empty() && at == 0 {
            let app = &self.model.read(cx).state().app;
            let deleted = app.text.get("resolver.deleted").to_owned();
            let row = row(("deleted", which)).border_color(theme.control);
            return row
                .text_color(theme.muted)
                .aria_value(deleted.clone())
                .child(deleted)
                .into_any_element();
        }
        let at = at - lines.len().max(1);
        match after.get(at) {
            Some(line) => draw(row(("after", at)).text_color(theme.muted), line),
            None => div().into_any_element(),
        }
    }

    /// What will be written, and where it can be typed.
    fn result(&self, open: &Open, cx: &Context<Self>) -> AnyElement {
        let text = &self.model.read(cx).state().app.text;
        let chosen = open.resolutions.get(open.focused);
        let standing = match chosen {
            Some(Resolution::Unresolved) | None => Some(("resolver.undecided", Tone::Warning)),
            Some(Resolution::Custom(lines)) if lines.is_empty() => {
                Some(("resolver.removed", Tone::Danger))
            }
            Some(Resolution::Custom(_)) => Some(("resolver.edited", Tone::Neutral)),
            // Taking a side that deleted the region removes it.
            Some(_) if self.shown.is_empty() => Some(("resolver.removed", Tone::Danger)),
            Some(_) => None,
        };
        let heading = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text.get("resolver.result").to_owned()),
            )
            .children(standing.map(|(key, tone)| {
                div()
                    .debug_selector(move || key.into())
                    .id("result-standing")
                    .role(Role::Label)
                    .aria_value(text.get(key).to_owned())
                    .announced()
                    .child(Badge::new(text.get(key).to_owned()).tone(tone))
            }));
        let field = div()
            .debug_selector(|| "text-field-area".into())
            .size_full()
            // Level with its heading.
            .px_3()
            .pb_2()
            .child(self.result.clone());
        let pane = pane("result", heading, field.into_any_element());
        let name = text.get("resolver.result").to_owned();
        pane.aria_label(name).into_any_element()
    }

    /// Where among the conflicts this is, and the answers that need no typing.
    fn choices(&self, open: &Open, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let (at, count) = (open.focused, open.conflict_count());
        let chosen = open.resolutions.get(at).cloned().unwrap_or_default();
        let sends = |message: RepoMessage| {
            cx.listener(move |this, _, window, cx| this.send(message.clone(), window, cx))
        };
        let step = |id, glyph, key, delta, possible: bool| {
            IconButton::new(id, glyph, text.get(key).to_owned())
                .disabled(!possible)
                .on_click(sends(RepoMessage::ConflictStepped(delta)))
        };
        let take = |id, key, resolution: Resolution| {
            let button = Button::new(id, text.get(key).to_owned());
            let button = if chosen == resolution {
                button.icon(Icon::Check)
            } else {
                button
            };
            button.on_click(sends(RepoMessage::ConflictResolved(at, resolution)))
        };
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .child(step(
                "conflict-previous",
                Icon::ChevronUp,
                "resolver.previous",
                -1,
                at > 0,
            ))
            .child(step(
                "conflict-next",
                Icon::ChevronDown,
                "resolver.next",
                1,
                at + 1 < count,
            ))
            .child(
                div()
                    .flex_none()
                    .mr_2()
                    .reads(
                        "conflict-at",
                        text.fill("resolver.at", &[("at", &(at + 1)), ("count", &count)]),
                    )
                    .announced(),
            )
            .child(take("take-ours", "resolver.take.ours", Resolution::Ours))
            .child(take(
                "take-theirs",
                "resolver.take.theirs",
                Resolution::Theirs,
            ))
            .child(take("take-both", "resolver.take.both", Resolution::Both))
            .when(chosen.is_resolved(), |row| {
                row.child(
                    Button::new("start-over", text.get("resolver.again").to_owned())
                        .quiet()
                        .icon(Icon::Reset)
                        .on_click(sends(RepoMessage::ConflictResolved(
                            at,
                            Resolution::Unresolved,
                        ))),
                )
            })
    }

    /// How many conflicts have no decision yet. While one of them is not on screen, it is
    /// a button that goes there.
    fn left(&self, open: &Open, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let remaining = open.remaining();
        let line = div().flex_none().border_1();
        let line = line.border_color(gpui::transparent_black());
        if remaining == 0 {
            let decided = text.get("resolver.decided").to_owned();
            let line = line.text_color(theme.success);
            return line.reads("conflicts-left", decided).into_any_element();
        }
        let left = text.plural(remaining, "resolver.left.one", "resolver.left.other");
        let left = left.replace("{count}", &remaining.to_string());
        let line = line.text_color(theme.warning);
        if open.next_left().is_none() {
            return line.reads("conflicts-left", left).into_any_element();
        }
        let goes = SharedString::from(text.get("resolver.left.next").to_owned());
        line.reads("conflicts-left", left.clone())
            .debug_selector(|| "conflicts-left".into())
            .role(Role::Button)
            .aria_label(left)
            .aria_description(goes.clone())
            // As wide as it is without a box, so that nothing moves.
            .px_2()
            .mx(px(-8.))
            .rounded_md()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| style.border_color(theme.accent))
            .hover(move |style| style.bg(theme.hover))
            .active(move |style| style.bg(theme.border))
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(goes.clone())).into())
            .on_click(cx.listener(|this, _, window, cx| {
                this.send(RepoMessage::ConflictLeftRequested, window, cx);
            }))
            .into_any_element()
    }

    /// What is missing before the button that is done with this file can be pressed, and
    /// then what is left after it.
    fn footer(&self, repo: &OpenRepo, open: &Open, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        let is_ready = open.is_resolved();
        let standing = if is_ready {
            format!("{} {}", text.get("resolver.ready"), after(repo, text))
        } else {
            let left = open.remaining();
            text.plural(left, "resolver.more.one", "resolver.more.other")
                .replace("{count}", &left.to_string())
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .children(is_ready.then(|| icon(Icon::Check, px(14.), theme.success).flex_none()))
            .child(
                line("resolver-after", standing)
                    .flex_1()
                    .text_color(theme.muted)
                    .announced(),
            )
            // A lock file is not read line by line.
            .child(
                Button::new("whole-file", text.get("resolver.whole").to_owned())
                    .quiet()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send(RepoMessage::ConflictWholeRequested, window, cx);
                    })),
            )
            .child(
                Button::new("mark-resolved", text.get("resolver.mark").to_owned())
                    .primary()
                    .disabled(!is_ready)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send(RepoMessage::ConflictMarkedResolved, window, cx);
                    })),
            )
    }
}

/// Words in one line, cut where there is no room, that a screen reader reads too.
fn line(id: &'static str, words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    let line = div().id(id).min_w_0().role(Role::Label);
    line.aria_value(words.clone())
        .child(Cut::new("line", words))
}

/// What is left once this file is settled.
fn after(repo: &OpenRepo, text: &Catalogue) -> String {
    let others = repo.status.conflicted.len().saturating_sub(1);
    if others == 0 {
        return text.get("resolver.last").to_owned();
    }
    text.plural(others, "resolver.others.one", "resolver.others.other")
        .replace("{count}", &others.to_string())
}

fn pane(selector: &'static str, heading: impl IntoElement, body: AnyElement) -> Stateful<Div> {
    div()
        .id(selector)
        .debug_selector(move || format!("pane-{selector}"))
        .role(Role::Group)
        .flex_1()
        .min_w_0()
        .min_h_0()
        .border_1()
        .border_color(gpui::transparent_black())
        .flex()
        .flex_col()
        .child(div().flex_none().px_3().py_2().child(heading))
        .child(div().flex_1().min_h_0().overflow_hidden().child(body))
}

/// Rebase, cherry-pick and revert replay a commit onto something, so Git's
/// `ours` is what it is replayed onto. Taking ours through a whole rebase drops
/// every commit it moves, and Git does not warn. The panes are not swapped:
/// they would disagree with `git status` and with every tutorial.
fn note(state: RepoState) -> Option<&'static str> {
    match state {
        RepoState::Rebasing => Some("resolver.note.rebase"),
        RepoState::CherryPicking => Some("resolver.note.pick"),
        RepoState::Reverting => Some("resolver.note.revert"),
        RepoState::Merging | RepoState::Bisecting | RepoState::Clean => None,
    }
}

impl Render for Resolver {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        if self.theme != theme {
            self.theme = theme;
            self.paint(cx);
        }
        self.sides.iter_mut().for_each(Side::keep_heights);
        let field = self.result.focus_handle(cx);
        self.model
            .update(cx, |model, cx| model.field(RESULT, &field, window, cx));
        let bars = [("ours-bar", 0), ("theirs-bar", 1)].map(|(id, side)| {
            let list = self.sides[side].list.clone();
            scroll::bar(id, list, theme, window, cx)
        });
        let [ours_bar, theirs_bar] = bars;
        let app = &self.model.read(cx).state().app;
        let Some((repo, open)) = self.open(cx) else {
            return div();
        };
        let text = &app.text;
        let whole = div()
            .debug_selector(|| "resolver".into())
            .size_full()
            .flex()
            .flex_col()
            .text_sm();

        let across = f32::from(crate::chrome::inside(window).width) - app.layout.sidebar();
        let rule = |across: bool| {
            let line = div().flex_none().bg(theme.border);
            if across {
                line.w_full().h(px(1.))
            } else {
                line.h_full().w(px(1.))
            }
        };
        let ours = self.side(0, open, ours_bar, cx);
        let theirs = self.side(1, open, theirs_bar, cx);
        let result = self.result(open, cx);
        let panes = div().flex_1().min_h_0().flex();
        let panes = if across >= THREE_ACROSS {
            panes
                .child(ours)
                .child(rule(false))
                .child(result)
                .child(rule(false))
                .child(theirs)
        } else {
            panes
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(ours)
                        .child(rule(false))
                        .child(theirs),
                )
                .child(rule(true))
                .child(result)
        };

        whole
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(icon(Icon::File, px(14.), theme.muted))
                    .child(line("resolver-path", open.path.display().to_string()).flex_1())
                    .child(self.left(open, cx)),
            )
            .children(open.changed.then(|| {
                let again = Button::new("read-again", text.get("resolver.read-again").to_owned())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send(RepoMessage::ConflictReadAgain, window, cx);
                    }));
                div()
                    .debug_selector(|| "resolver-changed".into())
                    .flex_none()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Notice::new(text.get("resolver.changed").to_owned())
                            .tone(Tone::Danger)
                            .action(again),
                    )
            }))
            .children(note(repo.state).map(|key| {
                div()
                    .debug_selector(|| "resolver-note".into())
                    .flex_none()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Notice::new(text.get(key).to_owned()).tone(Tone::Warning))
            }))
            .child(panes)
            .child(self.choices(open, cx))
            .child(self.footer(repo, open, cx))
    }
}

#[cfg(test)]
mod tests;
