//! The window: the bar, the left column with its views, whatever is selected
//! to the right of it, and what floats over them.

use std::fmt::Display;

use gpui::{
    AnyElement, App, ClickEvent, Context, CursorStyle, Entity, FocusHandle, FontWeight,
    IntoElement, MouseButton, MouseDownEvent, Render, Role, SharedString, Subscription, TextRun,
    Window, deferred, div, prelude::*, px,
};
use hidegit_app::changes::ChangedFile;
use hidegit_app::i18n::Catalogue;
use hidegit_app::layout::{Layout, Split};
use hidegit_app::message::{LayoutMessage, Message, RepoMessage};
use hidegit_app::next::{Suggestion, Sync, under_way};
use hidegit_app::reflog::{Reflog, ReflogMessage};
use hidegit_app::state::{App as State, Offer, OpenRepo, Selection, Toast};
use hidegit_app::workspaces::folder_name;
use hidegit_app::workspaces::tasks::TaskMessage;
use hidegit_core::model::{Head, RepoState};
use hidegit_core::ops::SequenceControl;

use crate::bar::{Bar, branch_caption, sends};
use crate::branches::new_pull_request;
use crate::changes::{Changes, one_line};
use crate::chrome;
use crate::components::{
    Accessible as _, Button, Cut, IconButton, Reads as _, Segmented, prose, spoken,
};
use crate::detail::Detail;
use crate::diff::DiffView;
use crate::history::History;
use crate::icons::{Icon, icon};
use crate::keys;
use crate::layers::{self, Layers};
use crate::model::Model;
use crate::motion;
use crate::outside;
use crate::resolver::{Resolver, WholeFile};
use crate::task::TaskView;
use crate::theme::{ActiveTheme, MONOSPACE, Theme};
use crate::workspace;

/// Twelve lines or so: enough for a refused push in full, and short of a toast
/// that covers the window it reports on.
const TOAST_DETAILS: f32 = 180.;
/// How high a line of its title is.
const TOAST_LINE: f32 = 22.;

/// How wide a word is on a control.
pub(crate) fn wide(word: &str, weight: FontWeight, window: &Window) -> f32 {
    let style = window.text_style();
    let mut font = style.font();
    font.weight = weight;
    let run = TextRun {
        len: word.len(),
        font,
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let (word, size) = (word.to_owned().into(), window.rem_size() * 0.75);
    let line = window.text_system().shape_line(word, size, &[run], None);
    f32::from(line.width)
}

/// How wide the column has to be for these words side by side: each with a share as
/// large as the others', and each with what it needs.
fn room_for(words: &[String], window: &Window) -> (f32, f32) {
    // The one that is chosen has these letters, and that can be any of them.
    let wide = |word: &String| wide(word, FontWeight::SEMIBOLD, window);
    let widest = words.iter().map(wide).fold(0., f32::max);
    let edges = 26. + 2. * (words.len() as f32 - 1.);
    // The column's edges and the control's, and those of each word.
    let equal = edges + (widest + 26.) * words.len() as f32;
    let needed = edges + words.iter().map(|word| wide(word) + 18.).sum::<f32>();
    (equal, needed)
}

/// What the column shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The repositories that this one is around.
    Overview,
    Changes,
    History,
}

pub struct Shell {
    model: Entity<Model>,
    bar: Entity<Bar>,
    changes: Entity<Changes>,
    history: Entity<History>,
    detail: Entity<Detail>,
    /// Beside the overview, and a file of the task in place of it.
    task: Entity<TaskView>,
    task_diff: Entity<DiffView>,
    layers: Entity<Layers>,
    resolver: Entity<Resolver>,
    whole: Entity<WholeFile>,
    /// Which of the column's views is up. It follows the selection, and stays
    /// where it is for a stash or a pull request, which belong to none.
    view: View,
    /// What has the keyboard when no field does.
    focus: FocusHandle,
    /// Has it when what is on the right does and none of its controls: from here
    /// Tab goes on inside it, and not from the top of the window.
    side: FocusHandle,
    _subscriptions: [Subscription; 4],
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("view", &self.view)
            .finish_non_exhaustive()
    }
}

impl Shell {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut title = model.read(cx).state().title();
        let mut appearance = window.appearance();
        let subscriptions = [
            cx.observe_in(&model, window, move |this, model, window, cx| {
                let now = model.read(cx).state().title();
                if now != title {
                    window.set_window_title(&now);
                    title = now;
                }
                this.refresh(cx);
            }),
            cx.subscribe_in(
                &model,
                window,
                |this, _, _: &crate::model::PullRequestsWanted, window, cx| {
                    this.bar.update(cx, |bar, cx| {
                        bar.open_branches(crate::branches::PULL_REQUESTS, window, cx);
                    });
                },
            ),
            // Something always has to have the keyboard, or no shortcut is heard
            // until the next click: a panel that closes takes its focus along.
            cx.on_focus_lost(window, |this, window, cx| {
                let near = window.focus_lost_restore_target(cx);
                window.focus(&near.unwrap_or_else(|| this.focus.clone()), cx);
            }),
            // Said once when the window opens too, with nothing changed.
            cx.observe_window_appearance(window, move |this, window, cx| {
                let now = window.appearance();
                if now != appearance {
                    appearance = now;
                    let chosen = Theme::chosen(&this.model.read(cx).state().app, now);
                    cx.set_global(chosen);
                    window.refresh();
                }
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            bar: cx.new(|cx| Bar::new(model.clone(), cx)),
            changes: cx.new(|cx| Changes::new(model.clone(), window, cx)),
            history: cx.new(|cx| History::new(model.clone(), cx)),
            detail: cx.new(|cx| Detail::new(model.clone(), window, cx)),
            task: cx.new(|cx| TaskView::new(model.clone(), window, cx)),
            task_diff: cx.new(|cx| DiffView::of_task(model.clone(), cx)),
            layers: cx.new(|cx| Layers::new(model.clone(), window, cx)),
            resolver: cx.new(|cx| Resolver::new(model.clone(), window, cx)),
            whole: cx.new(|cx| WholeFile::new(model.clone(), cx)),
            model,
            view: View::Changes,
            focus,
            side: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    pub fn bar(&self) -> &Entity<Bar> {
        &self.bar
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = &self.model.read(cx).state().app;
        match state.active_repo().and_then(|repo| repo.selection.as_ref()) {
            Some(Selection::Overview) => self.view = View::Overview,
            Some(Selection::Commit(_)) => self.view = View::History,
            Some(Selection::WorkingDirectory) => self.view = View::Changes,
            Some(Selection::Stash(_) | Selection::PullRequest(_)) | None => {}
        }
        cx.notify();
    }

    fn sends(&self, message: Message) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        sends(&self.model, message)
    }

    /// Switches the column's view by selecting something that belongs to it, so
    /// that the two sides of the window never show different things.
    fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
        self.model.update(cx, |model, cx| {
            let app = &model.state().app;
            let Some((index, repo)) = app.active.zip(app.active_repo()) else {
                return;
            };
            let selection = match view {
                View::Overview => Some(Selection::Overview),
                View::Changes => Some(Selection::WorkingDirectory),
                View::History if repo.reflog.is_some() => {
                    let open = repo.reflog.as_ref().and_then(Reflog::open);
                    open.map(|entry| Selection::Commit(entry.new_id))
                }
                View::History => {
                    let list = repo.listed();
                    let commit = list.commits.get(list.selected);
                    let commit = commit.or_else(|| list.commits.first());
                    commit.map(|commit| Selection::Commit(commit.id))
                }
            };
            // Pressed again, it is for the table and not for a file of the task.
            if view == View::Overview {
                model.send(TaskMessage::FileClosed.into(), window, cx);
            }
            if let Some(selection) = selection {
                let select = RepoMessage::Selected(selection);
                model.send(Message::Repo(index, select), window, cx);
            }
        });
    }

    /// Into what is open on the right, or back out of it. Out of a pull request, a stash
    /// or a file of a task there is one step more, to what the column shows.
    fn turn(&mut self, turn: keys::Turn, window: &mut Window, cx: &mut Context<Self>) {
        if turn == keys::Turn::In {
            // Where there are lines to take, they are what somebody goes in for.
            if let Some(lines) = self.detail.read(cx).lines(cx) {
                return window.focus(&lines, cx);
            }
            window.focus(&self.side, cx);
            window.focus_next(cx);
            if !self.side.contains_focused(window, cx) {
                window.focus(&self.focus, cx);
            }
            return;
        }
        if !self.focus.is_focused(window) {
            return window.focus(&self.focus, cx);
        }
        let state = &self.model.read(cx).state().app;
        let selection = state.active_repo().and_then(|repo| repo.selection.as_ref());
        let around = state.overview_shown();
        let is_file = around.is_some_and(|around| around.doing.open.is_some());
        if let Some((index, repo)) = state.active.zip(state.active_repo())
            && repo.reflog.is_some()
        {
            let close = Message::Repo(index, ReflogMessage::Dismissed.into());
            return self.sends(close)(window, cx);
        }
        if is_file
            || matches!(
                selection,
                Some(Selection::Stash(_) | Selection::PullRequest(_))
            )
        {
            self.show(self.view, window, cx);
        }
    }

    /// Whether the history takes the whole window. Only while it is the commit
    /// that is selected: what is selected to the right of it would be hidden.
    fn wide(&self, state: &State, repo: &OpenRepo) -> bool {
        let commit = matches!(repo.selection, Some(Selection::Commit(_)) | None);
        // The reflog has one form, beside the commit that is chosen in it.
        let is_list = commit && repo.reflog.is_none();
        self.view == View::History && is_list && state.layout.wide_history()
    }

    fn column(
        &self,
        state: &State,
        repo: &OpenRepo,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let text = &state.text;
        let changed = ChangedFile::all(&repo.status).len();
        let changes = if changed == 0 {
            text.get("view.changes").to_owned()
        } else {
            text.fill("view.changes.count", &[("count", &changed)])
        };
        let this = cx.entity();
        // Only what is around others has something to look over.
        let mut views = vec![View::Changes, View::History];
        let mut labels = vec![changes, text.get("view.history").to_owned()];
        let mut icons = vec![Icon::File, Icon::History];
        let has_overview = state.overview().is_some();
        if has_overview {
            views.insert(0, View::Overview);
            labels.insert(0, text.get("view.overview").to_owned());
            icons.insert(0, Icon::Rows);
        }
        let is_wide = self.wide(state, repo);
        let sidebar = state
            .layout
            .sidebar_in(f32::from(crate::chrome::inside(window).width));
        let width = match is_wide {
            true => Layout::SIDEBAR,
            // The control does not get wider than that.
            false => sidebar.min(Layout::SIDEBAR),
        };
        let (equal, needed) = room_for(&labels, window);
        let chosen = views.iter().position(|view| *view == self.view);
        div()
            .debug_selector(|| "column".into())
            .map(|column| {
                if is_wide {
                    column.flex_1().min_w_0()
                } else {
                    column.flex_none().w(px(sidebar))
                }
            })
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .child(
                div().flex_none().p_2().max_w(px(Layout::SIDEBAR)).child(
                    Segmented::new(
                        "view",
                        labels,
                        chosen.unwrap_or_default(),
                        move |at, window, cx| {
                            let view = views[at];
                            this.update(cx, |this, cx| this.show(view, window, cx));
                        },
                    )
                    .when(width < equal, Segmented::by_content)
                    .again(true)
                    .when(width < needed, |segmented| segmented.icons(icons))
                    .full_width(),
                ),
            )
            .child(div().flex_1().min_h_0().child(match self.view {
                View::Overview => self.task.clone().into_any_element(),
                View::Changes => self.changes.clone().into_any_element(),
                View::History => self.history.clone().into_any_element(),
            }))
            .into_any_element()
    }

    /// The line between the column and the rest. Dragging it resizes the column
    /// and a double click puts it back. What follows the pointer is the
    /// outermost element, because a drag leaves these few pixels at once.
    fn divider(&self, state: &State, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let held = state.layout.dragging(Split::Sidebar);
        let model = self.model.clone();
        div()
            .id("column-divider")
            .debug_selector(|| "column-divider".into())
            .role(Role::Splitter)
            .aria_label(state.text.get("view.resize").to_owned())
            .relative()
            .flex_none()
            .h_full()
            .w(px(1.))
            .bg(if held { theme.accent } else { theme.border })
            .child(
                // Wider than the line it stands for, or nobody could hit it.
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
                                LayoutMessage::Reset(Split::Sidebar)
                            } else {
                                let width = f32::from(crate::chrome::inside(window).width);
                                LayoutMessage::Grabbed(Split::Sidebar, width)
                            };
                            model.update(cx, |model, cx| {
                                model.send(Message::Layout(message), window, cx);
                            });
                        },
                    ),
            )
    }

    /// Whatever is selected.
    fn selected(&self, state: &State, index: usize, repo: &OpenRepo, cx: &App) -> AnyElement {
        if let Some(around) = state.overview_shown() {
            if around.doing.open.is_some() {
                return self.task_diff.clone().into_any_element();
            }
            return workspace::Overview::new(self.model.clone()).into_any_element();
        }
        if repo.resolving().is_some() {
            return self.resolver.clone().into_any_element();
        }
        if repo.choosing().is_some() {
            return self.whole.clone().into_any_element();
        }
        let clean = repo.status.is_clean() && !repo.state.is_in_progress();
        if clean && matches!(repo.selection, Some(Selection::WorkingDirectory) | None) {
            return self.what_next(state, index, repo, cx).into_any_element();
        }
        self.detail.clone().into_any_element()
    }

    /// Says what to do when there is nothing to commit.
    fn what_next(
        &self,
        state: &State,
        index: usize,
        repo: &OpenRepo,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &state.text;
        let suggestions = Suggestion::of(repo);
        let body = if matches!(repo.head, Head::Unborn { .. }) {
            "suggest.body.unborn"
        } else if suggestions.is_empty() {
            "suggest.body"
        } else {
            "suggest.body.next"
        };
        let cards: Vec<_> = suggestions
            .iter()
            .enumerate()
            .map(|(at, suggestion)| {
                let running = under_way(repo).filter(|_| suggestion.is_sync());
                let running = running.map(|what| {
                    div()
                        .debug_selector(|| "suggestion-running".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .child(motion::spinner(px(14.), theme.accent))
                        .child(
                            Cut::new("suggestion-running", what.to_owned())
                                .max_w(px(200.))
                                .text_xs()
                                .text_color(theme.muted),
                        )
                });
                let card = Card::of(suggestion, index, repo, text);
                let act = self.sends(card.message);
                let button =
                    Button::new(("suggestion", at), card.action).on_click(move |_, window, cx| {
                        act(window, cx);
                    });
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(icon(card.icon, px(16.), theme.muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                one_line(("suggestion-title", at), card.title)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                one_line(("suggestion-why", at), card.why)
                                    .text_xs()
                                    .text_color(theme.muted),
                            ),
                    )
                    // The first is the strongest, and the only one filled.
                    .child(match running {
                        Some(running) => running.into_any_element(),
                        None if at == 0 => button.primary().into_any_element(),
                        None => button.into_any_element(),
                    })
            })
            .collect();
        div()
            .id("what-next")
            .debug_selector(|| "what-next".into())
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .p_6()
            .child(
                div()
                    .w_full()
                    .max_w(px(520.))
                    .my_auto()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .reads("suggest-title", text.get("suggest.title").to_owned()),
                    )
                    .child(
                        div()
                            .pb_2()
                            .text_color(theme.muted)
                            .reads("suggest-body", text.get(body).to_owned()),
                    )
                    .children(cards)
                    .child(div().pt_1().flex().flex_wrap().gap_2().children(
                        outside::ways(state).into_iter().map(|way| {
                            let model = self.model.clone();
                            Button::new(("way-out", way.kind as usize), way.label)
                                .icon(way.icon)
                                .on_click(move |_, window, cx| {
                                    outside::open(&model, way.kind, None, window, cx);
                                })
                        }),
                    )),
            )
    }

    /// A merge, rebase or cherry-pick that is not finished. Nothing dismisses
    /// it: the repository really is in that state.
    fn banner(
        &self,
        text: &Catalogue,
        index: usize,
        repo: &OpenRepo,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let state = repo.state;
        if !state.is_in_progress() {
            return None;
        }
        let theme = cx.theme();
        let conflicts = repo.status.conflicted.len();
        // Bisecting has its own commands, and hideGit drives none of them.
        let bisecting = state == RepoState::Bisecting;
        let detail = if bisecting {
            text.get("banner.bisecting").to_owned()
        } else if conflicts > 0 {
            text.plural(conflicts, "banner.conflicts.one", "banner.conflicts.other")
                .replace("{count}", &conflicts.to_string())
        } else {
            text.get("banner.ready").to_owned()
        };
        let button = |id: &'static str, key: &str, control| {
            let act = self.sends(Message::Repo(
                index,
                RepoMessage::SequenceControlRequested(control),
            ));
            // One of them is on its way already.
            Button::new(id, text.get(key).to_owned())
                .disabled(repo.is_busy())
                .on_click(move |_, window, cx| act(window, cx))
        };
        let buttons = (!bisecting).then(|| {
            div()
                .flex()
                .flex_none()
                .gap_2()
                .child(button(
                    "banner-abort",
                    "banner.abort",
                    SequenceControl::Abort,
                ))
                // A merge has one step, and nothing to skip to.
                .when(state != RepoState::Merging, |row| {
                    row.child(button("banner-skip", "banner.skip", SequenceControl::Skip))
                })
                .child(
                    button(
                        "banner-continue",
                        "banner.continue",
                        SequenceControl::Continue,
                    )
                    .primary()
                    .disabled(conflicts > 0 || repo.is_busy()),
                )
        });
        Some(
            strip("banner", Icon::Warning, theme.warning, theme)
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .reads("banner-state", text.get(branch_caption(state)).to_owned())
                        .announced(),
                )
                .child(
                    one_line("banner-detail", detail)
                        .flex_1()
                        .text_color(theme.muted)
                        .announced(),
                )
                .children(buttons),
        )
    }

    /// Repositories being opened or cloned, which can take a while on a large
    /// one.
    fn arriving(&self, cx: &App) -> Vec<AnyElement> {
        let theme = cx.theme();
        let hidegit = self.model.read(cx).state();
        let text = &hidegit.app.text;
        let line = |title: String, detail: String| {
            strip("arriving", Icon::Folder, theme.accent, theme)
                .child(
                    div()
                        .flex_none()
                        .max_w(px(420.))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .reads(
                            SharedString::from(format!("arriving-{title}")),
                            title.clone(),
                        )
                        .announced(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted)
                        .reads(SharedString::from(format!("arriving-at-{title}")), detail),
                )
        };
        let mut lines: Vec<_> = hidegit
            .app
            .opening
            .iter()
            .map(|opening| {
                line(
                    folder_name(&opening.path),
                    text.get(opening.phase.key()).to_owned(),
                )
                .into_any_element()
            })
            .collect();
        if let Some(cloning) = hidegit.cloning() {
            let cancel = self.sends(Message::CloneCancelled);
            lines.push(
                line(cloning.label.clone(), cloning.detail(text))
                    .child(
                        Button::new("clone-cancel", text.get("sync.cancel").to_owned())
                            .on_click(move |_, window, cx| cancel(window, cx)),
                    )
                    .into_any_element(),
            );
        }
        lines
    }

    /// With no repository at all. One that is on its way has a line of its own, and
    /// those hideGit knows are in the list of the bar.
    fn welcome(&self, state: &State) -> impl IntoElement + use<> {
        let text = &state.text;
        let press = |message| {
            let act = self.sends(message);
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| act(window, cx)
        };
        div()
            .id("welcome")
            .debug_selector(|| "welcome".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .p_6()
            .child(
                div()
                    .w_full()
                    .max_w(px(460.))
                    .my_auto()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .text_sm()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("hideGit"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("welcome-open", text.get("welcome.open").to_owned())
                                    .primary()
                                    .icon(Icon::Folder)
                                    .on_click(press(Message::OpenDialogRequested)),
                            )
                            .child(
                                Button::new("welcome-clone", text.get("welcome.clone").to_owned())
                                    .icon(Icon::Remote)
                                    .on_click(press(Message::ClonePromptRequested)),
                            ),
                    ),
            )
    }

    /// What went wrong, in Git's own words, and the notes that nothing else on
    /// screen would tell. The newest is first.
    fn toasts(&self, state: &State, cx: &App) -> Option<impl IntoElement + use<>> {
        if state.toasts.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let text = &state.text;
        let toast = |toast: &Toast| {
            let (dismiss, copy) = (
                self.sends(Message::ToastDismissed(toast.id)),
                self.sends(Message::ToastCopied(toast.id)),
            );
            let id = usize::try_from(toast.id).unwrap_or_default();
            let (kind, color) = if toast.is_note {
                (Icon::Info, theme.accent)
            } else {
                (Icon::Warning, theme.danger)
            };
            let mut buttons: Vec<Button> = Vec::new();
            for (at, offer) in toast.offers.iter().enumerate() {
                let does = self.sends(offer.message());
                let label = text.get(offer.label()).to_owned();
                let button = Button::new(("toast-offer", id * 10 + at), label)
                    .on_click(move |_, window, cx| does(window, cx));
                buttons.push(match offer {
                    Offer::Page(_) => button.icon(Icon::External).quiet(),
                    Offer::Cancel => button.quiet(),
                    Offer::Install | Offer::Retry | Offer::Restart => button.primary(),
                });
            }
            if !toast.is_note && !(toast.advice.is_empty() && toast.details.is_empty()) {
                let label = text.get("toast.copy").to_owned();
                let button = Button::new(("toast-copy", id), label).icon(Icon::Copy);
                let button = button.copies(text.get("button.copied").to_owned());
                let button = button.on_click(move |_, window, cx| copy(window, cx));
                // The one to press is the last.
                let retry = toast.offers.contains(&Offer::Retry);
                buttons.insert(buttons.len() - usize::from(retry), button.quiet());
            }
            let card = div()
                .id(("toast", id))
                .debug_selector(|| format!("toast-{id}"))
                .role(Role::Alert)
                .aria_label(toast.summary.clone())
                .occlude()
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme.divider)
                .bg(theme.bar)
                .shadow_lg()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .line_height(px(TOAST_LINE))
                        // Both are level with the first line of the title.
                        .child(
                            div()
                                .h(px(TOAST_LINE))
                                .flex()
                                .flex_none()
                                .items_center()
                                .child(icon(kind, px(14.), color)),
                        )
                        .child(div().flex_1().min_w_0().child(toast.summary.clone()))
                        .child(
                            div().flex_none().my(px((TOAST_LINE - 28.) / 2.)).child(
                                IconButton::new(
                                    ("toast-dismiss", id),
                                    Icon::Close,
                                    text.get("toast.dismiss").to_owned(),
                                )
                                .on_click(move |_, window, cx| dismiss(window, cx)),
                            ),
                        ),
                )
                // Under the title, both of them.
                .when(!toast.advice.is_empty(), |card| {
                    let advice = div().id(("toast-advice", id)).pl(px(22.));
                    card.child(
                        advice
                            .debug_selector(|| format!("toast-advice-{id}"))
                            .max_h(px(TOAST_DETAILS))
                            .overflow_y_scroll()
                            .text_color(theme.muted)
                            .role(Role::Label)
                            .aria_value(toast.advice.clone())
                            .child(prose(&toast.advice, cx)),
                    )
                })
                .when(!toast.details.is_empty(), |card| {
                    card.child(
                        div()
                            .id(("toast-details", id))
                            .pl(px(22.))
                            .max_h(px(TOAST_DETAILS))
                            .overflow_y_scroll()
                            .font_family(MONOSPACE)
                            .text_xs()
                            .text_color(theme.muted)
                            .child(spoken(("toast-words", id), toast.details.clone())),
                    )
                })
                .when(!buttons.is_empty(), |card| {
                    card.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .children(buttons),
                    )
                });
            motion::arrives(("toast-shown", id), 8., card)
        };
        let is_covered = layers::covers(self.model.read(cx).state());
        let toasts = div()
            .absolute()
            .top(px(crate::bar::HEIGHT + 8.))
            .bottom_4()
            .right_4()
            .w(px(400.))
            .flex()
            .flex_col()
            .justify_end()
            .text_sm()
            // Under the bar at the most. The newest is first, so that it is what
            // shows when they are more than the window holds.
            .child(
                div()
                    .id("toasts")
                    .max_h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    // The keyboard stays with a question that waits for Escape.
                    .when(is_covered, |toasts| {
                        toasts.capture_any_mouse_down(|_, window, _| window.prevent_default())
                    })
                    .children(state.toasts.iter().rev().map(toast)),
            );
        // Also over what a dialog darkens, or nothing could be done about them until it
        // is closed. The dialog itself is over them.
        Some(deferred(toasts).priority(layers::PRIORITY + 1))
    }
}

/// How a suggestion reads.
struct Card {
    icon: Icon,
    title: String,
    why: String,
    action: String,
    message: Message,
}

impl Card {
    fn of(suggestion: &Suggestion, index: usize, repo: &OpenRepo, text: &Catalogue) -> Self {
        let say = |key: &str| text.get(key).to_owned();
        let sync = Sync::of(repo);
        let syncs = || {
            let message = sync.message().unwrap_or(RepoMessage::FetchRequested);
            Message::Repo(index, message)
        };
        match suggestion {
            Suggestion::Publish => Self {
                icon: Icon::ArrowUp,
                title: text.fill("suggest.publish", &[("branch", &repo.head_label(text))]),
                why: say("suggest.publish.why"),
                action: say("sync.publish"),
                message: syncs(),
            },
            Suggestion::Pull { .. } => Self {
                icon: Icon::ArrowDown,
                title: sync.label(text),
                why: text.fill(
                    "suggest.pull.why",
                    &[("remote", &repo.default_remote().unwrap_or_default())],
                ),
                action: say("sync.pull"),
                message: syncs(),
            },
            Suggestion::Push { .. } => Self {
                icon: Icon::ArrowUp,
                title: sync.label(text),
                why: say("suggest.push.why"),
                action: say("sync.push"),
                message: syncs(),
            },
            Suggestion::PullRequest { head, base } => {
                let names: &[(&str, &dyn Display)] = &[("head", head), ("base", base)];
                Self {
                    icon: Icon::PullRequest,
                    title: say("suggest.pr"),
                    why: text.fill("suggest.pr.why", names),
                    action: say("suggest.pr.action"),
                    message: Message::PromptRequested(Box::new(new_pull_request(
                        head, base, &repo.prs, text,
                    ))),
                }
            }
            Suggestion::Review { number, title } => Self {
                icon: Icon::Person,
                title: text.fill("suggest.review", &[("number", &number)]),
                why: title.clone(),
                action: say("suggest.review.action"),
                message: Message::Repo(
                    index,
                    RepoMessage::Selected(Selection::PullRequest(*number)),
                ),
            },
        }
    }
}

/// A line across the window, under the bar.
fn strip(selector: &'static str, glyph: Icon, color: gpui::Hsla, theme: Theme) -> gpui::Div {
    div()
        .debug_selector(|| selector.into())
        .flex_none()
        .w_full()
        .px_4()
        .py_1p5()
        .flex()
        .items_center()
        .gap_3()
        .text_sm()
        .bg(color.opacity(0.14))
        .border_b_1()
        .border_color(theme.border)
        .child(icon(glyph, px(14.), color))
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = &self.model.read(cx).state().app;
        let active = state.active.zip(state.active_repo());

        // The arrows move whichever list the column shows.
        let (view, changes, task) = (self.view, self.changes.clone(), self.task.clone());
        let step = move |by, window: &mut Window, cx: &mut App| {
            match view {
                View::Overview => task.update(cx, |task, cx| task.step(by, window, cx)),
                View::Changes => changes.update(cx, |changes, cx| changes.step(by, window, cx)),
                View::History => return false,
            }
            true
        };

        let this = cx.entity();
        let turn = move |turn, window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.turn(turn, window, cx));
        };

        let shell = keys::shell(&self.model, &self.focus, step, turn);
        let shell = chrome::rounded(shell, window)
            .debug_selector(|| "shell".into())
            .flex()
            .flex_col()
            .bg(theme.window)
            .text_color(theme.text)
            .child(self.bar.clone())
            .children(self.arriving(cx))
            .children(active.and_then(|(index, repo)| self.banner(&state.text, index, repo, cx)))
            .child(match active {
                Some((index, repo)) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.column(state, repo, window, cx))
                    .when(!self.wide(state, repo), |row| {
                        row.child(self.divider(state, cx)).child(
                            div()
                                .track_focus(&self.side)
                                .flex_1()
                                .min_w_0()
                                .child(self.selected(state, index, repo, cx)),
                        )
                    })
                    .into_any_element(),
                None if !state.opening.is_empty() => div().flex_1().into_any_element(),
                None => self.welcome(state).into_any_element(),
            })
            .children(self.toasts(state, cx))
            .child(self.layers.clone());
        chrome::framed(shell, window, theme)
    }
}

#[cfg(test)]
mod tests;
