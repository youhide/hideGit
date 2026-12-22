//! The window: the bar, the left column with its two views, whatever is selected
//! to the right of it, and what floats over them.

use std::fmt::Display;

use gpui::{
    AnyElement, App, ClickEvent, Context, CursorStyle, Entity, FocusHandle, FontWeight,
    IntoElement, MouseButton, MouseDownEvent, Render, Role, SharedString, Subscription, Window,
    div, prelude::*, px,
};
use hidegit_app::changes::ChangedFile;
use hidegit_app::i18n::Catalogue;
use hidegit_app::layout::{Layout, Split};
use hidegit_app::message::{LayoutMessage, Message, RepoMessage};
use hidegit_app::next::{Suggestion, Sync};
use hidegit_app::state::{App as State, Offer, OpenRepo, Selection, Toast};
use hidegit_core::model::{Head, RepoState};
use hidegit_core::ops::SequenceControl;

use crate::bar::{Bar, branch_caption, sends};
use crate::branches::new_pull_request;
use crate::changes::Changes;
use crate::chrome;
use crate::components::{
    Accessible as _, Button, IconButton, Reads as _, Segmented, caption, prose, spoken,
};
use crate::detail::Detail;
use crate::history::History;
use crate::icons::{Icon, icon};
use crate::keys;
use crate::layers::Layers;
use crate::model::Model;
use crate::outside;
use crate::resolver::{Resolver, WholeFile};
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

/// Twelve lines or so: enough for a refused push in full, and short of a toast
/// that covers the window it reports on.
const TOAST_DETAILS: f32 = 180.;

pub struct Shell {
    model: Entity<Model>,
    bar: Entity<Bar>,
    changes: Entity<Changes>,
    history: Entity<History>,
    detail: Entity<Detail>,
    layers: Entity<Layers>,
    resolver: Entity<Resolver>,
    whole: Entity<WholeFile>,
    /// Which of the column's views is up. It follows the selection, and stays
    /// where it is for a stash or a pull request, which belong to neither.
    past: bool,
    /// What has the keyboard when no field does.
    focus: FocusHandle,
    /// Has it when what is on the right does and none of its controls: from here
    /// Tab goes on inside it, and not from the top of the window.
    side: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("past", &self.past)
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
            layers: cx.new(|cx| Layers::new(model.clone(), window, cx)),
            resolver: cx.new(|cx| Resolver::new(model.clone(), window, cx)),
            whole: cx.new(|cx| WholeFile::new(model.clone(), cx)),
            model,
            past: false,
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
            Some(Selection::Commit(_)) => self.past = true,
            Some(Selection::WorkingDirectory) => self.past = false,
            Some(Selection::Stash(_) | Selection::PullRequest(_)) | None => {}
        }
        cx.notify();
    }

    fn sends(&self, message: Message) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        sends(&self.model, message)
    }

    /// Switches the column's view by selecting something that belongs to it, so
    /// that the two sides of the window never show different things.
    fn show(&mut self, past: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.past = past;
        cx.notify();
        self.model.update(cx, |model, cx| {
            let app = &model.state().app;
            let Some((index, repo)) = app.active.zip(app.active_repo()) else {
                return;
            };
            let selection = if past {
                let commits = &repo.graph.commits;
                let commit = commits.get(repo.graph.selected).or_else(|| commits.first());
                commit.map(|commit| Selection::Commit(commit.id))
            } else {
                Some(Selection::WorkingDirectory)
            };
            if let Some(selection) = selection {
                let select = RepoMessage::Selected(selection);
                model.send(Message::Repo(index, select), window, cx);
            }
        });
    }

    /// Into what is open on the right, or back out of it. Out of a pull request
    /// or a stash there is one step more, to what the column shows.
    fn turn(&mut self, turn: keys::Turn, window: &mut Window, cx: &mut Context<Self>) {
        if turn == keys::Turn::In {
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
        let repo = self.model.read(cx).state().app.active_repo();
        let selection = repo.and_then(|repo| repo.selection.as_ref());
        if let Some(Selection::Stash(_) | Selection::PullRequest(_)) = selection {
            self.show(self.past, window, cx);
        }
    }

    /// Whether the history takes the whole window. Only while it is the commit
    /// that is selected: what is selected to the right of it would be hidden.
    fn wide(&self, state: &State, repo: &OpenRepo) -> bool {
        let commit = matches!(repo.selection, Some(Selection::Commit(_)) | None);
        self.past && commit && state.layout.wide_history()
    }

    fn column(&self, state: &State, repo: &OpenRepo, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = &state.text;
        let changed = ChangedFile::all(&repo.status).len();
        let changes = if changed == 0 {
            text.get("view.changes").to_owned()
        } else {
            text.fill("view.changes.count", &[("count", &changed)])
        };
        let this = cx.entity();
        div()
            .debug_selector(|| "column".into())
            .map(|column| {
                if self.wide(state, repo) {
                    column.flex_1().min_w_0()
                } else {
                    column.flex_none().w(px(state.layout.sidebar()))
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
                        [changes, text.get("view.history").to_owned()],
                        usize::from(self.past),
                        move |at, window, cx| {
                            this.update(cx, |this, cx| this.show(at == 1, window, cx));
                        },
                    )
                    .full_width(),
                ),
            )
            .child(div().flex_1().min_h_0().child(if self.past {
                self.history.clone().into_any_element()
            } else {
                self.changes.clone().into_any_element()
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
                                let width = f32::from(window.viewport_size().width);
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
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .reads(("suggestion-title", at), card.title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted)
                                    .reads(("suggestion-why", at), card.why),
                            ),
                    )
                    // The first is the strongest, and the only one filled.
                    .child(if at == 0 { button.primary() } else { button })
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
            Button::new(id, text.get(key).to_owned()).on_click(move |_, window, cx| act(window, cx))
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
                    .disabled(conflicts > 0),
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
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted)
                        .reads("banner-detail", detail)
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
                let name = opening.path.file_name().map_or_else(
                    || opening.path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                line(name, text.get(opening.phase.key()).to_owned()).into_any_element()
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

    fn welcome(&self, state: &State, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &state.text;
        let press = |message| {
            let act = self.sends(message);
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| act(window, cx)
        };
        let recents: Vec<_> = state
            .recents
            .iter()
            .enumerate()
            .map(|(at, path)| {
                let name: SharedString = path
                    .file_name()
                    .map_or_else(
                        || path.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    )
                    .into();
                div()
                    .id(("recent", at))
                    .debug_selector(|| format!("recent-{at}"))
                    .role(Role::Button)
                    .aria_label(name.clone())
                    .aria_description(path.display().to_string())
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .on_click(press(Message::OpenRepository(path.clone())))
                    .child(icon(Icon::Folder, px(16.), theme.muted))
                    .child(
                        div().flex_1().min_w_0().child(name).child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted)
                                .child(path.display().to_string()),
                        ),
                    )
            })
            .collect();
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
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("hideGit"),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted)
                                    .reads("tagline", text.get("welcome.tagline").to_owned()),
                            ),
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
                                Button::new(
                                    "welcome-clone",
                                    text.get("repositories.clone").to_owned(),
                                )
                                .icon(Icon::Remote)
                                .on_click(press(Message::ClonePromptRequested)),
                            ),
                    )
                    .when(!recents.is_empty(), |page| {
                        page.child(
                            // Out by the rows' own padding, so that their icons
                            // line up with the button above.
                            div()
                                .mx(px(-12.))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    caption(text.get("repositories.section.recent").to_owned(), cx)
                                        .px_3(),
                                )
                                .children(recents),
                        )
                    }),
            )
    }

    /// What went wrong, in Git's own words, and the notes that nothing else on
    /// screen would tell. The newest is at the bottom, nearest to where the last one
    /// was read.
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
                    Offer::Install | Offer::Restart => button.primary(),
                });
            }
            if !toast.is_note && !(toast.advice.is_empty() && toast.details.is_empty()) {
                let label = text.get("toast.copy").to_owned();
                let button = Button::new(("toast-copy", id), label).icon(Icon::Copy);
                let button = button.on_click(move |_, window, cx| copy(window, cx));
                buttons.push(button.quiet());
            }
            div()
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
                        .child(div().pt(px(2.)).child(icon(kind, px(14.), color)))
                        .child(div().flex_1().min_w_0().child(toast.summary.clone()))
                        .child(
                            IconButton::new(
                                ("toast-dismiss", id),
                                Icon::Close,
                                text.get("toast.dismiss").to_owned(),
                            )
                            .on_click(move |_, window, cx| dismiss(window, cx)),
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
                    card.child(div().flex().justify_end().gap_2().children(buttons))
                })
        };
        Some(
            div()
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
                        .children(state.toasts.iter().rev().map(toast)),
                ),
        )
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
                    message: Message::PromptRequested(Box::new(new_pull_request(head, base, text))),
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
        let changes = (!self.past).then(|| self.changes.clone());
        let step = move |by, window: &mut Window, cx: &mut App| {
            let Some(changes) = &changes else {
                return false;
            };
            changes.update(cx, |changes, cx| changes.step(by, window, cx));
            true
        };

        let this = cx.entity();
        let turn = move |turn, window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.turn(turn, window, cx));
        };

        keys::shell(&self.model, &self.focus, step, turn, cx)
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
                    .child(self.column(state, repo, cx))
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
                None => self.welcome(state, cx).into_any_element(),
            })
            .children(self.toasts(state, cx))
            .child(self.layers.clone())
            .when(chrome::draws_frame(window), |frame| {
                frame.child(chrome::resize_edges())
            })
    }
}

#[cfg(test)]
mod tests;
