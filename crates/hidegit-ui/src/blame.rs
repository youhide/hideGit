//! Blame: every line of a file with the commit that last touched it.
//!
//! Read as blocks and not as lines. What a reader looks for is which lines
//! arrived together, so a commit is named once per block, and the blocks take
//! turns in colour.

use std::path::Path;

use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ListAlignment, ListState, Render, Role,
    SharedString, Subscription, Task, Window, div, list, prelude::*, px,
};
use hidegit_app::format::relative_time;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{BlameView, Selection};
use hidegit_core::model::ObjectId;
use hidegit_core::ops::BlameLine;

use crate::changes::{one_line, path, split};
use crate::code::{self, Line};
use crate::components::{Cut, IconButton, Tooltip};
use crate::diff::room;
use crate::icons::Icon;
use crate::model::Model;
use crate::scroll;
use crate::theme::{ActiveTheme, CODE_LINE, MONOSPACE, Theme};

/// Room for a short hash, a name and how long ago.
const GUTTER: f32 = 210.;
/// For the hash alone, with the rest in its tooltip.
const NARROW_GUTTER: f32 = 76.;
/// Below this there would be less than forty letters of code beside all three.
const WIDE: f32 = 540.;

pub struct Blame {
    model: Entity<Model>,
    list: ListState,
    /// The file and the revision `lines` was coloured for.
    of: Option<(std::path::PathBuf, ObjectId)>,
    lines: Vec<Line>,
    blocks: Vec<usize>,
    theme: Theme,
    /// Colouring the lines, on another thread.
    colouring: Option<Task<()>>,
    _subscription: Subscription,
}

impl std::fmt::Debug for Blame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Blame")
            .field("of", &self.of)
            .finish_non_exhaustive()
    }
}

/// The block each line belongs to. Lines in a row from one commit share it.
fn blocks(lines: &[BlameLine]) -> Vec<usize> {
    let mut block = 0;
    lines
        .iter()
        .enumerate()
        .map(|(at, line)| {
            if at > 0 && lines[at - 1].commit != line.commit {
                block += 1;
            }
            block
        })
        .collect()
}

impl Blame {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |this, _, cx| this.refresh(cx));
        let mut this = Self {
            model,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            of: None,
            lines: Vec::new(),
            blocks: Vec::new(),
            theme: cx.theme(),
            colouring: None,
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    fn open<'a>(&self, cx: &'a App) -> Option<&'a BlameView> {
        let app = &self.model.read(cx).state().app;
        app.active_repo()?.blame.as_ref()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(blame) = self.open(cx) else {
            self.of = None;
            self.lines.clear();
            self.colouring = None;
            self.list.reset(0);
            return;
        };
        let of = Some((blame.path.clone(), blame.at));
        if of == self.of && self.theme == cx.theme() {
            return;
        }
        let theme = cx.theme();
        let text: Vec<_> = blame.lines.iter().map(|line| line.text.clone()).collect();
        let path = blame.path.clone();
        let blocks = blocks(&blame.lines);
        let plain = code::file(Path::new(""), text.iter().map(String::as_str), &theme);
        let colour = move || code::file(&path, text.iter().map(String::as_str), &theme);
        let done = |this: &mut Self, lines| this.lines = lines;
        (self.lines, self.colouring) = match code::colouring(cx, colour, done) {
            Ok(lines) => (lines, None),
            Err(later) => (plain, Some(later)),
        };
        self.blocks = blocks;
        self.theme = theme;
        if of != self.of {
            self.list
                .reset_with_uniform_height(self.lines.len(), px(CODE_LINE));
            self.of = of;
        }
    }

    fn send(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        self.model.update(cx, |model, cx| {
            if let Some(index) = model.state().app.active {
                model.send(Message::Repo(index, message), window, cx);
            }
        });
    }

    fn row(&self, at: usize, is_narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some((blame, line)) = self
            .open(cx)
            .and_then(|blame| Some((blame, blame.lines.get(at)?)))
        else {
            return div().h(px(CODE_LINE)).into_any_element();
        };
        let block = self.blocks.get(at).copied().unwrap_or_default();
        let first = at == 0 || self.blocks.get(at - 1) != Some(&block);
        let id = line.commit;
        let text = &self.model.read(cx).state().app.text;
        let who = first.then(|| {
            let (name, when) = match blame.commits.get(&id) {
                Some(commit) => (commit.author.name.clone(), relative_time(commit.time, text)),
                None => (text.get("blame.unread").to_owned(), String::new()),
            };
            let who = SharedString::from(format!("{name}, {when}"));
            div()
                .id(("blame-commit", at))
                .role(Role::Button)
                .aria_label(format!("{}, {who}", id.short(7)))
                .debug_selector(|| format!("blame-commit-{at}"))
                .size_full()
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .tab_index(0)
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |style| style.border_color(theme.accent))
                .hover(move |style| style.bg(theme.hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let commit = Selection::Commit(id);
                    this.send(RepoMessage::Selected(commit), window, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .font_family(MONOSPACE)
                        .text_color(theme.accent_text)
                        .child(id.short(7)),
                )
                .map(|commit| match is_narrow {
                    true => {
                        commit.tooltip(move |_, cx| cx.new(|_| Tooltip::new(who.clone())).into())
                    }
                    false => commit
                        .child(Cut::new("name", name).flex_1().min_w_0())
                        .child(div().flex_none().text_color(theme.muted).child(when)),
                })
        });
        let digits = blame.lines.len().to_string().len() as f32;

        div()
            .w_full()
            .min_h(px(CODE_LINE))
            .flex()
            .when(block % 2 == 1, |row| row.bg(theme.sidebar))
            .child(
                div()
                    .flex_none()
                    .w(px(if is_narrow { NARROW_GUTTER } else { GUTTER }))
                    .h(px(CODE_LINE))
                    .children(who),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(digits * 7.3 + 10.))
                    .mr_3()
                    .text_right()
                    .font_family(MONOSPACE)
                    .text_color(theme.muted)
                    .child(line.lineno.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_3()
                    .font_family(MONOSPACE)
                    .id(("blame-line", at))
                    .role(Role::Label)
                    .aria_value(format!("{}: {}", line.lineno, line.text))
                    .children(self.lines.get(at).map(Line::draw)),
            )
            .into_any_element()
    }
}

impl Render for Blame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        if self.theme != theme {
            self.refresh(cx);
        }
        let bar = scroll::bar("blame-bar", self.list.clone(), theme, window, cx);
        let app = &self.model.read(cx).state().app;
        let is_narrow = app
            .active_repo()
            .is_some_and(|repo| room(app, repo, window) < WIDE);
        let text = &app.text;
        let base = div()
            .debug_selector(|| "blame".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_sm()
            .text_color(theme.text);
        let Some(blame) = self.open(cx) else {
            return base;
        };
        // Which revision is said, because blame has a different answer at each.
        let at = text.fill("blame.at", &[("commit", &blame.at.short(7))]);
        let close = text.get("blame.close").to_owned();
        let whole = blame.path.display().to_string();
        let (folder, name) = split(&blame.path);

        base.child(
            div()
                .flex_none()
                .h(px(44.))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .id("blame-path")
                        .role(Role::Heading)
                        .aria_label(whole.clone())
                        .min_w_0()
                        .child(Cut::new("path", whole).drawn(path(folder, name, theme))),
                )
                .child(
                    one_line("blame-at", at)
                        .flex_1()
                        .text_xs()
                        .text_color(theme.muted),
                )
                .child(
                    IconButton::new("blame-close", Icon::Close, close).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.send(RepoMessage::BlameDismissed, window, cx);
                        },
                    )),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .text_size(px(12.))
                .line_height(px(CODE_LINE))
                .child(
                    list(
                        self.list.clone(),
                        cx.processor(move |this, at, _, cx| this.row(at, is_narrow, cx)),
                    )
                    .size_full(),
                )
                .child(bar),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_that_meet_never_share_a_colour() {
        let line = |commit: u8| BlameLine {
            commit: ObjectId::from_hex(&format!("{commit:040x}")).unwrap(),
            lineno: 1,
            text: String::new(),
        };
        // The first commit comes back after the second: by commit, its two
        // blocks would look like one.
        let blocks = blocks(&[line(1), line(1), line(2), line(1)]);
        assert_eq!(blocks, [0, 0, 1, 2]);
    }
}
