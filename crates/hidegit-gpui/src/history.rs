//! The history view of the left column: the commits, two lines to each.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Entity, IntoElement, Render, Role, ScrollStrategy, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use hidegit_app::format::relative_time;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{OpenRepo, Selection};
use hidegit_core::model::{ObjectId, RefKind};

use crate::components::{Badge, Tone};
use crate::model::Model;
use crate::theme::ActiveTheme;

const ROW: f32 = 46.;

/// Shown on a commit before the rest are left to the commit itself.
const MOST_REFS: usize = 2;

pub struct History {
    model: Entity<Model>,
    scroll: UniformListScrollHandle,
    /// The commit the list last scrolled to, so that scrolling away from it by
    /// hand is not undone by the next thing that changes.
    shown: Option<ObjectId>,
    _model: Subscription,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History").finish_non_exhaustive()
    }
}

impl History {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let changed = cx.observe(&model, |this, _, cx| this.refresh(cx));
        Self {
            model,
            scroll: UniformListScrollHandle::new(),
            shown: None,
            _model: changed,
        }
    }

    /// Follows the selection when it moves, which the keyboard does from
    /// anywhere.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(repo) = self.model.read(cx).state().app.active_repo() else {
            return;
        };
        let selected = selected(repo);
        if selected != self.shown {
            self.shown = selected;
            if selected.is_some() {
                self.scroll
                    .scroll_to_item(repo.graph.selected, ScrollStrategy::Nearest);
            }
        }
    }

    fn row(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let Some(repo) = state.active_repo() else {
            return div().into_any_element();
        };
        // The list can be one frame behind the history it was sized for.
        let Some(commit) = repo.graph.commits.get(at) else {
            return div().h(px(ROW)).into_any_element();
        };
        let id = commit.id;
        let open = selected(repo) == Some(id);
        let more = commit.refs.len().saturating_sub(MOST_REFS);

        div()
            .id(("commit", at))
            .debug_selector(|| format!("commit-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(commit.summary.clone())
            .aria_selected(open)
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .flex_col()
            .justify_center()
            .cursor_pointer()
            .map(|row| {
                if open {
                    row.bg(theme.selection)
                } else {
                    row.hover(move |style| style.bg(theme.hover))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.model.update(cx, |model, cx| {
                    if let Some(index) = model.state().app.active {
                        let select = RepoMessage::Selected(Selection::Commit(id));
                        model.send(Message::Repo(index, select), window, cx);
                    }
                });
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(commit.summary.clone()),
                    )
                    .children(commit.refs.iter().take(MOST_REFS).map(|name| {
                        let tone = match name.kind {
                            RefKind::LocalBranch => Tone::Success,
                            RefKind::Tag => Tone::Warning,
                            _ => Tone::Neutral,
                        };
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .max_w(px(110.))
                            .overflow_hidden()
                            .child(Badge::new(name.short.clone()).tone(tone))
                    }))
                    .when(more > 0, |line| line.child(Badge::new(format!("+{more}")))),
            )
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted)
                    .child(format!(
                        "{} · {}",
                        commit.author.name,
                        relative_time(commit.time)
                    )),
            )
            .into_any_element()
    }
}

fn selected(repo: &OpenRepo) -> Option<ObjectId> {
    match &repo.selection {
        Some(Selection::Commit(id)) => Some(*id),
        _ => None,
    }
}

impl Render for History {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let count = state
            .active_repo()
            .map_or(0, |repo| repo.graph.commits.len());
        let none = state.text.get("history.none").to_owned();

        div()
            .debug_selector(|| "history".into())
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(theme.text)
            .child(if count == 0 {
                div()
                    .p_4()
                    .text_center()
                    .text_color(theme.muted)
                    .child(none)
                    .into_any_element()
            } else {
                uniform_list(
                    "history-list",
                    count,
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        range.map(|at| this.row(at, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0()
                .into_any_element()
            })
    }
}
