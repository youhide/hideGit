//! The right side of the window: whatever is selected.
//!
//! A commit shows its message, its files and the diff of one of them. The
//! working directory shows the diff of the file that is open in the column.

use std::ops::Range;

use gpui::{
    AnyElement, App, Canvas, ClickEvent, Context, CursorStyle, Div, Entity, FocusHandle,
    Focusable as _, FontWeight, Hitbox, IntoElement, MouseButton, MouseDownEvent, Render, Role,
    ScrollHandle, ScrollStrategy, SharedString, Stateful, Subscription, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use hidegit_app::areas::{self, Line, area_of};
use hidegit_app::format::timestamp;
use hidegit_app::i18n::Catalogue;
use hidegit_app::keyboard::key::{Key, Named};
use hidegit_app::layout::Split;
use hidegit_app::message::{LayoutMessage, Message, RepoMessage, UiError};
use hidegit_app::shortcuts;
use hidegit_app::state::{App as State, DetailPane, FILE_FILTER_ID, OpenRepo, Selection};
use hidegit_core::model::{ChangeStatus, CommitDetail, ObjectId};

use crate::areas::heading;
use crate::blame::Blame;
use crate::changes::{mark, split, what_happened};
use crate::components::{
    Accessible as _, Badge, IconButton, Reads as _, Tone, Tooltip, copying, spoken,
};
use crate::diff::{DiffView, being_read, changes, said};
use crate::icons::Icon;
use crate::keys::Press;
use crate::model::Model;
use crate::pull_request::PullRequestView;
use crate::scroll;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

const ROW: f32 = 28.;
/// How much a long message may take before it scrolls.
const MESSAGE: f32 = 180.;

pub struct Detail {
    model: Entity<Model>,
    diff: Entity<DiffView>,
    blame: Entity<Blame>,
    pull_request: Entity<PullRequestView>,
    filter: Entity<TextField>,
    /// The files the filter leaves, as places in the commit's own list, and headings.
    files: Vec<Line>,
    scroll: UniformListScrollHandle,
    /// The commit's message, when it is a long one.
    body: ScrollHandle,
    /// Has the keyboard while the arrows move through the files.
    list: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl std::fmt::Debug for Detail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Detail")
            .field("files", &self.files)
            .finish_non_exhaustive()
    }
}

impl Detail {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hint = model.read(cx).state().app.text.get("changes.filter");
        let hint = hint.to_owned();
        let filter = cx.new(|cx| TextField::new(hint, window, cx));
        let subscriptions = [
            cx.observe(&model, |this, _, cx| this.refresh(cx)),
            cx.subscribe_in(
                &filter,
                window,
                |this, field, event, window, cx| match event {
                    TextFieldEvent::Edited => {
                        let words = field.read(cx).text().to_owned();
                        this.send(RepoMessage::FileFilterChanged(words), window, cx);
                    }
                    // What was typed goes first, and then the keyboard, to the list.
                    TextFieldEvent::Cancelled if !field.read(cx).text().is_empty() => {
                        this.send(RepoMessage::FileFilterChanged(String::new()), window, cx);
                    }
                    TextFieldEvent::Cancelled => window.focus(&this.list, cx),
                    TextFieldEvent::Blurred => {
                        this.send(RepoMessage::EditingChanged(false), window, cx);
                    }
                    _ => {}
                },
            ),
        ];
        let mut this = Self {
            diff: cx.new(|cx| DiffView::new(model.clone(), cx)),
            blame: cx.new(|cx| Blame::new(model.clone(), cx)),
            pull_request: cx.new(|cx| PullRequestView::new(model.clone(), cx)),
            model,
            filter,
            files: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            body: ScrollHandle::new(),
            list: cx.focus_handle().tab_index(0).tab_stop(true),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    fn repo<'a>(&self, cx: &'a App) -> Option<&'a OpenRepo> {
        self.model.read(cx).state().app.active_repo()
    }

    /// What has the keyboard while lines of the open file are taken with it.
    pub(crate) fn lines(&self, cx: &App) -> Option<FocusHandle> {
        self.diff.read(cx).takes_lines()
    }

    fn send(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        self.model.update(cx, |model, cx| {
            if let Some(index) = model.state().app.active {
                model.send(Message::Repo(index, message), window, cx);
            }
        });
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(repo) = self.repo(cx) else {
            return;
        };
        let words = repo.file_filter.clone();
        let needle = words.trim().to_lowercase();
        let files = match &repo.detail {
            DetailPane::Commit { detail, .. } => {
                let changes = detail.changes.iter().enumerate();
                let shown = changes.filter(|(_, change)| {
                    let path = change.path.to_string_lossy().to_lowercase();
                    needle.split_whitespace().all(|word| path.contains(word))
                });
                repo.sorted(shown.map(|(at, _)| at).collect(), detail)
            }
            _ => Vec::new(),
        };
        if files != self.files {
            self.files = files;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.filter
            .update(cx, |field, cx| field.set_text(&words, cx));
    }

    /// The arrows, while the list of files has the keyboard.
    fn pressed(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) {
        let by = match shortcuts::parse(&press.0) {
            Some((Key::Named(key), modifiers)) if !modifiers.command() => match key {
                Named::ArrowDown => 1,
                Named::ArrowUp => -1,
                Named::PageDown => 20,
                Named::PageUp => -20,
                _ => return cx.propagate(),
            },
            _ => return cx.propagate(),
        };
        let open = self.repo(cx).and_then(|repo| match &repo.detail {
            DetailPane::Commit { file, .. } => Some(*file),
            _ => None,
        });
        let files = self.files.iter().enumerate();
        let files: Vec<_> = files
            .filter_map(|(row, line)| match line {
                Line::File(at) => Some((row, *at)),
                Line::Area(_) => None,
            })
            .collect();
        let now = files.iter().position(|(_, at)| Some(*at) == open);
        // From one the filter hides, to the first that it shows.
        let next = now.map_or(0, |now| now.saturating_add_signed(by));
        let Some((row, at)) = files.get(next.min(files.len().saturating_sub(1))) else {
            return;
        };
        self.scroll.scroll_to_item(*row, ScrollStrategy::Nearest);
        if Some(*at) != open {
            self.send(RepoMessage::FileSelected(*at), window, cx);
        }
    }

    /// The diff, or the blame that was opened from it.
    fn reading(&self, repo: &OpenRepo) -> AnyElement {
        if repo.blame.is_some() {
            self.blame.clone().into_any_element()
        } else {
            self.diff.clone().into_any_element()
        }
    }

    // ---- a commit ----

    fn message(
        &self,
        detail: &CommitDetail,
        repo: &OpenRepo,
        text: &Catalogue,
        (hash, bar): (Stateful<Div>, Canvas<Hitbox>),
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let commit = &detail.commit;
        let id = commit.id;
        // A stash is a commit, but nobody cherry-picks one: it is applied or
        // dropped, from where stashes are listed.
        let stash = match repo.selection {
            Some(Selection::Stash(at)) => repo.stashes.get(at),
            _ => None,
        };
        let title = stash
            .map_or(&commit.summary, |stash| &stash.message)
            .clone();
        let stashed = stash.map(|stash| {
            let on = stash.branch.as_ref().map(|branch| {
                div().text_xs().text_color(theme.muted).reads(
                    "stashed-on",
                    text.fill("detail.stashed-on", &[("branch", branch)]),
                )
            });
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(Badge::new(format!("stash@{{{}}}", stash.index)).tone(Tone::Warning))
                .children(on)
        });

        // They differ after a rebase, and that is worth saying.
        let (author, committer) = (&commit.author, &commit.committer);
        let applied =
            (author.name != committer.name || author.time != committer.time) && stash.is_none();
        let applied = applied.then(|| {
            let date = timestamp(committer.time);
            text.fill(
                "detail.committed-by",
                &[("name", &committer.name), ("date", &date)],
            )
        });
        let merge = (commit.parents.len() > 1 && stash.is_none()).then(|| {
            let parents: Vec<_> = commit.parents.iter().map(|id| id.short(8)).collect();
            text.fill("detail.merge", &[("parents", &parents.join(", "))])
        });
        let small = |id: &'static str, line: String| {
            let line = div().text_xs().text_color(theme.muted).reads(id, line);
            line.into_any_element()
        };
        let body = commit.body.as_deref().map(str::trim).unwrap_or_default();
        let stats = detail.stats;
        let open = self.model.read(cx).state().app.sheet.is_some();
        let actions = stash.is_none().then(|| {
            let label = text.get("detail.actions").to_owned();
            let button = IconButton::new("commit-actions", Icon::More, label);
            button
                .open(open)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.send(RepoMessage::CommitActionsRequested(id), window, cx);
                }))
        });

        div()
            .debug_selector(|| "commit-message".into())
            .flex_none()
            .pl_4()
            .pr_3()
            .py_3()
            .flex()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(stashed)
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .reads("commit-title", title),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted)
                            .child(spoken("commit-author", author.name.clone()))
                            .child(spoken("commit-time", timestamp(commit.time)))
                            .child(hash)
                            .child(changes(stats.insertions, stats.deletions, text, theme)),
                    )
                    .children(applied.map(|line| small("commit-applied", line)))
                    .children(merge.map(|line| small("commit-merge", line)))
                    .when(!body.is_empty(), |message| {
                        message.child(
                            div()
                                .relative()
                                .mt_1()
                                .child(
                                    div()
                                        .id("commit-body")
                                        .debug_selector(|| "commit-body".into())
                                        .max_h(px(MESSAGE))
                                        .overflow_y_scroll()
                                        .track_scroll(&self.body)
                                        .child(spoken("commit-body-text", body.to_owned())),
                                )
                                .child(bar),
                        )
                    }),
            )
            .children(actions)
    }

    fn line(&self, row: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = &self.model.read(cx).state().app.text;
        match self.files.get(row) {
            Some(Line::Area(area)) => {
                let after = self.files[row + 1..].iter();
                let own = after.take_while(|line| matches!(line, Line::File(_)));
                let name = area.as_deref().map(areas::shown);
                let name = name.unwrap_or_else(|| text.get("areas.none").to_owned());
                heading(("commit-area", row), None, name, own.count(), theme).into_any_element()
            }
            Some(Line::File(at)) => self.file(row, *at, window, cx),
            None => div().h(px(ROW)).into_any_element(),
        }
    }

    fn file(&self, row: usize, at: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let found = self.repo(cx).and_then(|repo| match &repo.detail {
            DetailPane::Commit { detail, file, .. } => {
                let change = detail.changes.get(at)?;
                // The heading above says the rest.
                let area = repo.below.as_ref();
                let area = area.and_then(|_| area_of(&repo.areas, &change.path));
                let inside = area.and_then(|area| change.path.strip_prefix(area).ok());
                Some((*file == at, change, inside.unwrap_or(&change.path)))
            }
            _ => None,
        });
        // The list can be one frame behind the commit it was made for.
        let Some((open, change, inside)) = found else {
            return div().h(px(ROW)).into_any_element();
        };
        let (letter, color) = mark(
            &hidegit_app::changes::What::Changed(change.status.clone()),
            theme,
        );
        let (folder, name) = split(inside);
        let label = match &change.status {
            ChangeStatus::Renamed { from } | ChangeStatus::Copied { from } => {
                format!("{} → {}", from.display(), change.path.display())
            }
            _ => change.path.display().to_string(),
        };
        let hint = SharedString::from(label);
        let what = hidegit_app::changes::What::Changed(change.status.clone());
        let text = &self.model.read(cx).state().app.text;
        let path = change.path.display();
        let heard = format!("{path}, {}", what_happened(&what, text));

        div()
            .id(("commit-file", at))
            .debug_selector(|| format!("commit-file-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(heard)
            .aria_selected(open)
            .aria_position_in_set(row)
            // Only then: the window has a row of its own to point to.
            .when(open && self.list.is_focused(window), |row| {
                row.aria_active_descendant()
            })
            .h(px(ROW))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .map(|row| {
                if open {
                    row.bg(theme.selection)
                } else {
                    row.hover(move |style| style.bg(theme.hover))
                }
            })
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(hint.clone())).into())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.send(RepoMessage::FileSelected(at), window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .children(folder.map(|folder| {
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted)
                            .child(folder)
                    }))
                    .child(div().flex_none().max_w_full().truncate().child(name)),
            )
            .child(div().flex_none().text_xs().text_color(color).child(letter))
            .into_any_element()
    }

    fn files(
        &self,
        detail: &CommitDetail,
        state: &State,
        bar: Canvas<Hitbox>,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &state.text;
        let width = f32::from(crate::chrome::inside(window).width);
        let lines = self.files.len();
        let files = self.files.iter();
        let shown = files.filter(|line| matches!(line, Line::File(_))).count();
        let count = detail.changes.len();
        let counted = if shown < count {
            text.fill("detail.files.some", &[("shown", &shown), ("count", &count)])
        } else if count == 1 {
            text.fill("detail.files.one", &[("count", &count)])
        } else {
            text.fill("detail.files.other", &[("count", &count)])
        };

        div()
            .debug_selector(|| "commit-files".into())
            .flex_none()
            .h_full()
            .w(px(state.layout.files_in(width)))
            .flex()
            .flex_col()
            .child(div().flex_none().p_2().child(self.filter.clone()))
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted)
                    .reads("commit-files-count", counted.clone()),
            )
            .child(if shown == 0 {
                // Below the filter it is about.
                div()
                    .debug_selector(|| "commit-files-none".into())
                    .p_4()
                    .text_center()
                    .text_color(theme.muted)
                    .reads("said", text.get("empty.no-file-matches").to_owned())
                    .into_any_element()
            } else {
                let rows = uniform_list(
                    "commit-files",
                    lines,
                    cx.processor(|this, range: Range<usize>, window, cx| {
                        range.map(|row| this.line(row, window, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full();
                div()
                    .id("commit-files-list")
                    .role(Role::ListBox)
                    .aria_label(counted)
                    .track_focus(&self.list)
                    .on_action(cx.listener(Self::pressed))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .aria_size_of_set(shown)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(rows)
                    .child(bar)
                    .into_any_element()
            })
    }

    fn divider(&self, state: &State, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let held = state.layout.dragging(Split::Files);
        let model = self.model.clone();
        div()
            .id("files-divider")
            .debug_selector(|| "files-divider".into())
            .role(Role::Splitter)
            .aria_label(state.text.get("view.resize").to_owned())
            .relative()
            .flex_none()
            .h_full()
            .w(px(1.))
            .bg(if held { theme.accent } else { theme.border })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(-3.))
                    .h_full()
                    .w(px(7.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        move |event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let message = if event.click_count == 2 {
                                LayoutMessage::Reset(Split::Files)
                            } else {
                                let width = f32::from(crate::chrome::inside(window).width);
                                LayoutMessage::Grabbed(Split::Files, width)
                            };
                            model.update(cx, |model, cx| {
                                model.send(Message::Layout(message), window, cx);
                            });
                        },
                    ),
            )
    }
}

impl Render for Detail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let handle = self.filter.focus_handle(cx);
        self.model.update(cx, |model, cx| {
            model.field(FILE_FILTER_ID, &handle, window, cx);
        });
        let body_bar = scroll::bar("commit-body-bar", self.body.clone(), theme, window, cx);
        let files_bar = scroll::bar("commit-files-bar", self.scroll.clone(), theme, window, cx);
        let id = self.repo(cx).and_then(|repo| match &repo.detail {
            DetailPane::Commit { detail, .. } => Some(detail.commit.id.to_string()),
            _ => None,
        });
        let id = id.unwrap_or_default();
        let key = SharedString::from(format!("copied-{id}"));
        let copied = copying(key.into(), id, window, cx);
        let model = self.model.clone();
        let state = &model.read(cx).state().app;
        let text = &state.text;
        let base = div()
            .debug_selector(|| "detail".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_sm()
            .text_color(theme.text);
        let Some(repo) = state.active_repo() else {
            return base;
        };
        match &repo.detail {
            DetailPane::Commit { detail, .. } => {
                let hash = hash(detail.commit.id, copied, text, theme);
                let message = self
                    .message(detail, repo, text, (hash, body_bar), cx)
                    .into_any_element();
                if detail.changes.is_empty() {
                    let none = text.get("detail.no-files").to_owned();
                    return base.child(message).child(said(none, theme));
                }
                let reading = self.reading(repo);
                let divider = self.divider(state, cx).into_any_element();
                base.child(message).child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.files(detail, state, files_bar, window, cx))
                        .child(divider)
                        .child(div().flex_1().min_w_0().h_full().child(reading)),
                )
            }
            DetailPane::WorkingDirectory { .. } => base.child(self.reading(repo)),
            DetailPane::Loading => {
                base.child(being_read(text.get("detail.loading").to_owned(), theme))
            }
            DetailPane::Failed(error) => base.child(failure(error, theme)),
            DetailPane::PullRequest(_) => base.child(self.pull_request.clone()),
            DetailPane::Empty => base.child(said(text.get("detail.empty").to_owned(), theme)),
        }
    }
}

/// The hash, which is the button that copies it, and says so for a moment.
fn hash(
    id: ObjectId,
    (is_copied, copy): (bool, impl Fn(&ClickEvent, &mut Window, &mut App) + 'static),
    text: &Catalogue,
    theme: Theme,
) -> Stateful<Div> {
    let what = SharedString::from(text.get("detail.copy-hash").to_owned());
    let done = SharedString::from(text.get("button.copied").to_owned());
    let label = match is_copied {
        true => done.clone(),
        false => format!("{}, {what}", id.short(8)).into(),
    };
    div()
        .id("commit-hash")
        .debug_selector(|| "commit-hash".into())
        .role(Role::Button)
        .aria_label(label)
        .when(is_copied, |hash| hash.announced())
        .tab_index(0)
        .relative()
        .px_1()
        .rounded_sm()
        // The edge is there for the keyboard and the padding for the pointer. Neither
        // takes room in the line.
        .mx(px(-5.))
        .my(px(-1.))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover).text_color(theme.text))
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(what.clone())).into())
        .on_click(copy)
        // It keeps its room, so that nothing beside it moves.
        .child(
            div()
                .font_family(MONOSPACE)
                .when(is_copied, |hash| hash.invisible())
                .child(id.short(8)),
        )
        .children(is_copied.then(|| {
            let place = div().absolute().top_0().left_0().size_full();
            let place = place.debug_selector(|| "commit-hash-copied".into());
            place.flex().items_center().justify_center().child(done)
        }))
}

/// What went wrong, with Git's own words under it at whatever length they are.
fn failure(error: &UiError, theme: Theme) -> impl IntoElement + use<> {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .p_6()
        .child(
            div()
                .flex_none()
                .max_w(px(600.))
                .text_center()
                .text_color(theme.danger)
                .reads("failure", error.summary.clone())
                .announced(),
        )
        .when(!error.details.is_empty(), |pane| {
            pane.child(
                div()
                    .id("failure-details")
                    .debug_selector(|| "failure-details".into())
                    .max_w(px(600.))
                    .min_h_0()
                    .overflow_y_scroll()
                    .font_family(MONOSPACE)
                    .text_xs()
                    .text_color(theme.muted)
                    .child(spoken("failure-said", error.details.clone())),
            )
        })
}

#[cfg(test)]
mod tests;
