//! The history: the commits with their graph beside them.
//!
//! In the left column a commit takes two lines. Widened over the window it takes
//! one, with a column for everything. Rows are one height in either form, so a
//! position in the list is a commit by arithmetic, which is what lets a hundred
//! thousand of them scroll. That arithmetic is `hidegit-app`'s: this draws the
//! rows it says are on screen.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, BoxShadow, Context, CursorStyle, Entity, FontWeight, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, Role,
    ScrollEvent, SharedString, Subscription, UniformListScrollHandle, Window, canvas, div,
    prelude::*, px, relative,
};
use hidegit_app::format::{relative_time, timestamp};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{LayoutMessage, Message, RepoMessage};
use hidegit_app::reflog::ReflogMessage;
use hidegit_app::state::{OpenRepo, ROW_HEIGHT, Selection};
use hidegit_core::model::{Commit, Head, ObjectId, RefKind, RefName};

use crate::areas::{Areas, Of};
use crate::components::{Cut, IconButton, Reads as _, Tooltip, caption};
use crate::graph::{self, Band, Columns};
use crate::icons::{Icon, icon};
use crate::letters::{Letters, Style};
use crate::model::Model;
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

mod reflog;

/// The bar, and the wider strip that answers for it: eight pixels are a target
/// people miss, and missing it would select a commit.
const BAR: f32 = 8.;
const BAR_STRIP: f32 = 14.;

/// What differs between the two forms.
#[derive(Clone, Copy, Debug)]
struct Form {
    wide: bool,
    row: f32,
    /// Shown on a commit before the rest are counted.
    refs: usize,
}

impl Form {
    const COLUMN: Self = Self {
        wide: false,
        row: 46.,
        refs: 1,
    };
    const WIDE: Self = Self {
        wide: true,
        row: 28.,
        refs: 4,
    };
}

pub struct History {
    model: Entity<Model>,
    /// Where the rows were last drawn, which only drawing them can tell.
    list: Rc<Cell<Bounds<Pixels>>>,
    /// What the columns of the wide form are written with.
    letters: Rc<RefCell<[Letters; 2]>>,
    /// Where the scrollbar's thumb is held, from its top.
    held: Option<f32>,
    areas: Entity<Areas>,
    /// The list of the reflog, and the entry it was last scrolled to: its place in the
    /// log and its row.
    entries: UniformListScrollHandle,
    followed: Option<(usize, usize)>,
    _model: Subscription,
}

impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("held", &self.held)
            .finish_non_exhaustive()
    }
}

impl History {
    pub fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let changed = cx.observe(&model, |_, _, cx| cx.notify());
        let areas = cx.new(|_| Areas::new(model.clone(), Of::History));
        Self {
            model,
            list: Rc::default(),
            letters: Rc::default(),
            held: None,
            areas,
            entries: UniformListScrollHandle::new(),
            followed: None,
            _model: changed,
        }
    }

    fn send(&self, message: Message, window: &mut Window, cx: &mut App) {
        self.model
            .update(cx, |model, cx| model.send(message, window, cx));
    }

    fn send_repo(&self, message: RepoMessage, window: &mut Window, cx: &mut App) {
        if let Some(index) = self.model.read(cx).state().app.active {
            self.send(Message::Repo(index, message), window, cx);
        }
    }

    fn select(&self, id: ObjectId, window: &mut Window, cx: &mut App) {
        let repo = self.model.read(cx).state().app.active_repo();
        // A press selects, and the click that ends it says so again.
        if repo.is_some_and(|repo| selected(repo) != Some(id)) {
            let select = RepoMessage::Selected(Selection::Commit(id));
            self.send_repo(select, window, cx);
        }
    }

    fn scrolled(&mut self, event: &ScrollEvent, row: f32, window: &mut Window, cx: &mut App) {
        // A notch of a wheel moves the same distance in both forms.
        let pixels = event.delta.pixel_delta(px(ROW_HEIGHT)).y;
        cx.stop_propagation();
        if pixels != px(0.) {
            let rows = -f32::from(pixels) / row;
            self.send_repo(RepoMessage::GraphScrolled(rows), window, cx);
        }
    }

    /// Takes hold of the scrollbar, or moves what is held to the pointer.
    fn hold(&mut self, y: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.list.get();
        let y = f32::from(y - list.top());
        let app = &self.model.read(cx).state().app;
        let thumb = app.active_repo().and_then(|repo| {
            let view = repo.listed();
            view.thumb(view.viewport_rows, f32::from(list.size.height))
        });
        let Some(thumb) = thumb else {
            return;
        };
        let held = *self.held.get_or_insert_with(|| thumb.grab(y));
        let there = RepoMessage::GraphScrolledTo(thumb.fraction_at(y - held));
        self.send_repo(there, window, cx);
        cx.notify();
    }

    fn head(&self, form: Form, text: &Catalogue, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (glyph, label) = if form.wide {
            (Icon::Collapse, "history.narrow")
        } else {
            (Icon::Expand, "history.widen")
        };
        let search: SharedString = text.get("history.search").to_owned().into();
        div()
            .flex_none()
            .px_2()
            .pb_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                // Looks like the field it opens.
                div()
                    .id("history-search")
                    .debug_selector(|| "history-search".into())
                    .role(Role::Button)
                    .aria_label(search.clone())
                    .tab_index(0)
                    .flex_1()
                    .min_w_0()
                    .when(form.wide, |field| field.max_w(px(284.)))
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.window)
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .hover(move |style| style.border_color(theme.divider))
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.send_repo(RepoMessage::SearchRequested, window, cx);
                    }))
                    .child(icon(Icon::Search, px(14.), theme.muted))
                    .child(div().truncate().child(search)),
            )
            .child(
                IconButton::new(
                    "history-reflog",
                    Icon::History,
                    text.get("command.reflog").to_owned(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_repo(ReflogMessage::Requested.into(), window, cx);
                })),
            )
            .child(
                IconButton::new("history-widen", glyph, text.get(label).to_owned()).on_click(
                    cx.listener(move |this, _, window, cx| {
                        let widen = LayoutMessage::HistoryWidened(!form.wide);
                        this.send(Message::Layout(widen), window, cx);
                    }),
                ),
            )
    }

    /// Which area is shown, and how far history was read for it.
    fn narrower(&self, repo: &OpenRepo, text: &Catalogue, cx: &App) -> impl IntoElement + use<> {
        let said = repo.below.as_ref().map(|below| {
            if below.view.loading_more {
                let what: [(&str, &dyn std::fmt::Display); 2] =
                    [("read", &below.read), ("total", &below.total)];
                return text.fill("areas.reading", &what);
            }
            let count = below.view.commits.len();
            let many = text.plural(count, "areas.commits.one", "areas.commits.other");
            many.replace("{count}", &count.to_string())
        });
        div()
            .flex_none()
            .px_2()
            .pb_2()
            .flex()
            // The count goes below the button before it takes room from the name in it.
            .flex_wrap()
            // Without a width of its own nothing wraps.
            .w_full()
            .items_center()
            .justify_between()
            .gap_x_2()
            .gap_y_1()
            .text_xs()
            .text_color(cx.theme().muted)
            .child(self.areas.clone())
            .children(said.map(|said| div().flex_none().reads("history-read", said)))
    }

    fn row(
        &self,
        at: usize,
        repo: &OpenRepo,
        form: Form,
        top: f32,
        indent: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let commit = &repo.listed().commits[at];
        let id = commit.id;
        let open = selected(repo) == Some(id);
        // Only who listens needs it in one piece.
        let text = &self.model.read(cx).state().app.text;
        let mut heard = commit.summary.clone();
        for name in &commit.refs {
            heard += ", ";
            heard += &name.short;
        }
        let when = relative_time(commit.time, text);
        heard += &format!(", {}, {when}", commit.author.name);

        div()
            .id(("commit", at))
            .debug_selector(|| format!("commit-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(heard)
            .aria_selected(open)
            .aria_position_in_set(at)
            .when(open, |row| row.aria_active_descendant())
            .absolute()
            .top(px(top))
            .left_0()
            .w_full()
            .h(px(form.row))
            .pl(px(indent))
            .pr(px(BAR_STRIP))
            .cursor_pointer()
            .map(|row| {
                if open {
                    row.bg(theme.selection)
                } else {
                    row.hover(move |style| style.bg(theme.hover))
                }
            })
            // On the way down, because a press on a badge may turn into a drag
            // and it still selects.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.select(id, window, cx);
                    if form.wide && event.click_count == 2 {
                        let narrow = LayoutMessage::HistoryWidened(false);
                        this.send(Message::Layout(narrow), window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.select(id, window, cx);
                    this.send_repo(RepoMessage::CommitActionsRequested(id), window, cx);
                }),
            )
            // And for what presses without a pointer.
            .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
            .child(if form.wide {
                self.one_line(at, commit, repo, form, cx)
            } else {
                self.two_lines(at, commit, repo, form, &theme, cx)
            })
            .into_any_element()
    }

    fn two_lines(
        &self,
        at: usize,
        commit: &Commit,
        repo: &OpenRepo,
        form: Form,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let text = &self.model.read(cx).state().app.text;
        let when = relative_time(commit.time, text);
        let by = format!("{} · {when}", commit.author.name);
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .child(Cut::new(("summary", at), commit.summary.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_xs()
                    .text_color(theme.muted)
                    .children(self.refs(at, commit, repo, form, cx))
                    .child(Cut::new(("by", at), by).flex_1().min_w_0()),
            )
    }

    fn one_line(
        &self,
        at: usize,
        commit: &Commit,
        repo: &OpenRepo,
        form: Form,
        cx: &Context<Self>,
    ) -> gpui::Div {
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(GAP))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .children(self.refs(at, commit, repo, form, cx))
                    .child(
                        Cut::new(("summary", at), commit.summary.clone())
                            .flex_1()
                            .min_w_0(),
                    ),
            )
            // Painted for every row at once: see `columns`.
            .child(div().flex_none().w(px(COLUMNS)))
    }

    /// Who made each commit, its hash and when, for all of the rows. An element for
    /// every one of them, with its text shaped anew, was most of a frame.
    fn columns(
        &self,
        from: usize,
        tops: &[f32],
        repo: &OpenRepo,
        row: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        // There can be fewer than there were when the rows were counted.
        let commits = repo.listed().commits.get(from..).unwrap_or_default();
        let commits = commits.iter().zip(tops);
        let rows: Vec<_> = commits
            .map(|(commit, top)| {
                let name = commit.author.name.clone();
                let (hash, date) = (commit.id.short(7), timestamp(commit.time));
                (px(top + row / 2.), name, hash, date)
            })
            .collect();
        let letters = Rc::clone(&self.letters);
        let color = cx.theme().muted;
        let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let text = window.text_style();
            let size = text.font_size.to_pixels(window.rem_size());
            let prose = Style {
                font: text.font(),
                size,
                color,
            };
            let code = Style {
                font: gpui::font(MONOSPACE),
                size,
                color,
            };
            let start = bounds.right() - px(BAR_STRIP + COLUMNS);
            let [name_at, hash_at, date_at] = [
                start,
                start + px(AUTHOR + GAP),
                start + px(AUTHOR + HASH + 2. * GAP),
            ];
            let [prose_letters, code_letters] = &mut *letters.borrow_mut();
            // One layer for all of them: each on its own has to be placed among
            // everything else in the window.
            window.paint_layer(|window| {
                for (y, name, hash, date) in rows {
                    let at = |x| gpui::point(x, bounds.top() + y);
                    prose_letters.paint_name(&name, at(name_at), px(AUTHOR), &prose, window);
                    code_letters.paint(&hash, at(hash_at), &code, window);
                    prose_letters.paint(&date, at(date_at), &prose, window);
                }
            });
        };
        let columns = canvas(|_, _, _| (), paint).size_full();
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .text_xs()
            .child(columns)
    }

    /// The branches and tags on a commit, and how many more there are.
    fn refs(
        &self,
        at: usize,
        commit: &Commit,
        repo: &OpenRepo,
        form: Form,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme();
        // The branch that is checked out is never one of those that are only counted.
        let mut refs: Vec<_> = commit.refs.iter().collect();
        refs.sort_by_key(|name| !is_current(name, repo));
        let mut shown: Vec<_> = refs
            .iter()
            .take(form.refs)
            .enumerate()
            .map(|(nth, name)| self.badge(at, nth, name, repo, form, cx))
            .collect();
        if let Some(rest) = refs.get(form.refs..).filter(|rest| !rest.is_empty()) {
            let names: Vec<_> = rest.iter().map(|name| name.short.as_str()).collect();
            let names: SharedString = names.join("\n").into();
            shown.push(
                div()
                    .id(("more-refs", at))
                    .debug_selector(|| format!("more-refs-{at}"))
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted)
                    .tooltip(move |_, cx| cx.new(|_| Tooltip::new(names.clone())).into())
                    .child(format!("+{}", rest.len()))
                    .into_any_element(),
            );
        }
        shown
    }

    /// A branch can be dragged onto another, to merge or rebase. A tag cannot:
    /// nothing merges or rebases onto one.
    fn badge(
        &self,
        at: usize,
        nth: usize,
        name: &RefName,
        repo: &OpenRepo,
        form: Form,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let current = is_current(name, repo);
        let full: SharedString = name.short.clone().into();
        let badge = chip(name, current, &theme)
            .id(SharedString::from(format!("ref-{at}-{nth}")))
            .debug_selector(|| format!("ref-{}", name.short))
            // The author and the age have a place beside it.
            .when(!form.wide, |badge| badge.max_w(relative(0.42)))
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(full.clone())).into());
        if !matches!(name.kind, RefKind::LocalBranch | RefKind::RemoteBranch) {
            return badge.into_any_element();
        }

        let target = name.clone();
        let own = name.full.clone();
        badge
            .cursor_grab()
            .on_drag(Dragged(name.clone()), |dragged, _, _, cx| {
                cx.new(|_| dragged.clone())
            })
            .can_drop(move |dragged, _, _| {
                // A branch dropped on itself asks for nothing.
                dragged
                    .downcast_ref::<Dragged>()
                    .is_some_and(|dragged| dragged.0.full != own)
            })
            // An edge and not another ground, which would take another ink.
            .drag_over::<Dragged>(move |style, _, _, _| {
                style.shadow(vec![BoxShadow {
                    color: theme.accent,
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                    // The badge can be seen through, and so could what is under it.
                    inset: true,
                }])
            })
            .on_drop(cx.listener(move |this, dragged: &Dragged, window, cx| {
                let dropped = RepoMessage::BranchDropped {
                    source: dragged.0.short.clone(),
                    target: target.short.clone(),
                };
                this.send_repo(dropped, window, cx);
            }))
            .into_any_element()
    }

    /// Paints the lanes, and measures what only drawing can: how many rows fit.
    fn lanes(
        &self,
        bands: Vec<Band>,
        columns: Columns,
        rows: usize,
        form: Form,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let list = Rc::clone(&self.list);
        let this = cx.entity();
        let holding = self.held.is_some();
        let measure = {
            let this = this.clone();
            move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                // The scrollbar is drawn from what was measured last.
                if list.replace(bounds).size != bounds.size {
                    let this = this.clone();
                    window.defer(cx, move |_, cx| this.update(cx, |_, cx| cx.notify()));
                }
                let fit = (f32::from(bounds.size.height) / form.row).max(0.) as usize;
                if fit != rows {
                    window.defer(cx, move |window, cx| {
                        let this = this.read(cx);
                        let model = this.model.clone();
                        if let Some(index) = model.read(cx).state().app.active {
                            let fits = RepoMessage::ViewportChanged(fit);
                            model.update(cx, |model, cx| {
                                model.send(Message::Repo(index, fits), window, cx);
                            });
                        }
                    });
                }
            }
        };
        let paint = move |bounds, (), window: &mut Window, _: &mut App| {
            let ground = theme.sidebar;
            graph::paint(&bands, columns, form.row, ground, &theme, bounds, window);
            if holding {
                follow(this, window);
            }
        };
        canvas(measure, paint)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
    }

    fn scrollbar(&self, repo: &OpenRepo, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = cx.theme();
        let height = f32::from(self.list.get().size.height);
        let view = repo.listed();
        let thumb = view.thumb(view.viewport_rows, height)?;
        let color: Hsla = match self.held {
            Some(_) => theme.muted,
            None => theme.control,
        };
        Some(
            div()
                .id("history-scrollbar")
                .debug_selector(|| "history-scrollbar".into())
                .role(Role::ScrollBar)
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(BAR_STRIP))
                .cursor(CursorStyle::Arrow)
                // The rows behind it are not what a press here is for.
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.hold(event.position.y, window, cx);
                    }),
                )
                .on_scroll(cx.listener({
                    let row = self.form(cx).row;
                    move |this, event: &ScrollEvent, window, cx| {
                        this.scrolled(event, row, window, cx);
                    }
                }))
                .child(
                    div()
                        .debug_selector(|| "history-thumb".into())
                        .absolute()
                        .top(px(thumb.top))
                        .right(px(2.))
                        .w(px(BAR - 2.))
                        .h(px(thumb.height))
                        .rounded_full()
                        .bg(color),
                ),
        )
    }

    fn form(&self, cx: &App) -> Form {
        if self.model.read(cx).state().app.layout.wide_history() {
            Form::WIDE
        } else {
            Form::COLUMN
        }
    }
}

/// Follows the pointer while the scrollbar is held.
///
/// Heard by the window rather than by the bar: dragging past the bottom edge is
/// how anybody scrolls to the end.
fn follow(this: Entity<History>, window: &mut Window) {
    window.on_mouse_event({
        let this = this.clone();
        move |event: &MouseMoveEvent, phase, window, cx| {
            if !phase.capture() {
                return;
            }
            cx.stop_propagation();
            this.update(cx, |this, cx| {
                // Let go of where the window could not hear it.
                if event.pressed_button == Some(MouseButton::Left) {
                    this.hold(event.position.y, window, cx);
                } else {
                    this.held = None;
                    cx.notify();
                }
            });
        }
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase.capture() && event.button == MouseButton::Left {
            this.update(cx, |this, cx| {
                this.held = None;
                cx.notify();
            });
        }
    });
}

/// A branch on its way to another, and what follows the pointer meanwhile.
#[derive(Clone, Debug)]
struct Dragged(RefName);

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let badge = div()
            .text_xs()
            .rounded_full()
            .bg(theme.window)
            .shadow_md()
            .child(chip(&self.0, false, &theme));
        // Below the pointer, or it would cover the name it is about to be dropped on.
        div().pt(px(22.)).child(badge)
    }
}

fn chip(name: &RefName, current: bool, theme: &Theme) -> gpui::Div {
    let color = match name.kind {
        RefKind::LocalBranch => theme.accent,
        RefKind::Tag => theme.warning,
        RefKind::RemoteBranch | RefKind::Special => theme.muted,
    };
    div()
        .min_w_0()
        .max_w(px(150.))
        .flex_shrink(1.)
        .px_1p5()
        .rounded_full()
        .bg(color.opacity(0.22))
        .text_xs()
        .text_color(theme.text)
        // The branch that is checked out, without relying on its colour.
        .when(current, |chip| chip.font_weight(FontWeight::BOLD))
        .child(div().truncate().child(name.short.clone()))
}

/// The columns to the right of the summary, and what is between them.
const AUTHOR: f32 = 130.;
const HASH: f32 = 62.;
const DATE: f32 = 172.;
const GAP: f32 = 16.;
const COLUMNS: f32 = AUTHOR + HASH + DATE + 2. * GAP;

fn is_current(name: &RefName, repo: &OpenRepo) -> bool {
    matches!(&repo.head, Head::Branch { name: head, .. } if head.full == name.full)
}

fn selected(repo: &OpenRepo) -> Option<ObjectId> {
    match &repo.selection {
        Some(Selection::Commit(id)) => Some(*id),
        _ => None,
    }
}

impl Render for History {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_in_view(cx);
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let form = self.form(cx);
        let frame = div()
            .debug_selector(|| "history".into())
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(theme.text);
        let Some(repo) = app.active_repo().filter(|repo| !repo.graph.is_empty()) else {
            return frame.child(
                div()
                    .p_4()
                    .text_center()
                    .text_color(theme.muted)
                    .child(text.get("history.none").to_owned()),
            );
        };

        if repo.reflog.is_some() {
            return frame.children(self.reflog(window, cx));
        }

        let view = repo.listed();
        // Those of one area are a list: see `hidegit_app::areas`.
        let (from, layout) = match repo.below {
            Some(_) => Default::default(),
            None => view.layout_visible(),
        };
        // What the lanes may take of the width before the text needs it more.
        let room = if form.wide {
            220.
        } else {
            app.layout.sidebar() / 3.
        };
        let columns = Columns::new(layout.width, room);
        let indent = columns.width();

        // The last row may be cut off, and so may the first.
        let first = view.first_visible();
        let end = (first + view.viewport_rows + 2).min(view.commits.len());
        let bands: Vec<_> = layout
            .rows
            .into_iter()
            .enumerate()
            .map(|(nth, row)| (from + nth, row))
            .filter(|(at, _)| (first..end).contains(at))
            .map(|(at, row)| Band {
                row,
                top: (at as f32 - view.scroll) * form.row,
            })
            .collect();
        let indent = match repo.below {
            Some(_) => 12.,
            None => indent,
        };
        let tops = (first..end).map(|at| (at as f32 - view.scroll) * form.row);
        let tops: Vec<_> = tops.collect();
        let rows: Vec<_> = tops
            .iter()
            .enumerate()
            .map(|(nth, top)| self.row(first + nth, repo, form, *top, indent, cx))
            .collect();

        let written = form
            .wide
            .then(|| self.columns(first, &tops, repo, form.row, cx));

        let captions = form.wide.then(|| {
            let say = |key: &str| caption(text.get(key).to_owned(), cx);
            div()
                .flex_none()
                .pl(px(indent))
                .pr(px(BAR_STRIP))
                .pb_1()
                .flex()
                .gap(px(GAP))
                .border_b_1()
                .border_color(theme.border)
                .child(say("history.column.commit").flex_1().min_w_0())
                .children(
                    [
                        (say("history.column.author"), AUTHOR),
                        (say("history.column.hash"), HASH),
                        (say("history.column.date"), DATE),
                    ]
                    .map(|(cell, width)| cell.flex_none().w(px(width)).truncate()),
                )
        });

        let none = repo.below.as_ref().filter(|below| below.view.is_empty());
        let none = none.filter(|below| !below.view.loading_more).map(|_| {
            let none = text.get("history.none-in-area").to_owned();
            let none = div()
                .p_4()
                .text_center()
                .text_color(theme.muted)
                .child(none);
            none.debug_selector(|| "history-none".into())
        });
        frame
            .child(self.head(form, text, cx))
            .children((!repo.areas.is_empty()).then(|| self.narrower(repo, text, cx)))
            .children(captions)
            .children(none)
            .child(
                div()
                    .id("history-list")
                    .debug_selector(|| "history-list".into())
                    .role(Role::ListBox)
                    .aria_size_of_set(view.commits.len())
                    .aria_label(text.get("view.history").to_owned())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                        this.scrolled(event, form.row, window, cx);
                    }))
                    .children(rows)
                    .children(written)
                    .child(self.lanes(bands, columns, view.viewport_rows, form, cx))
                    .children(self.scrollbar(repo, cx)),
            )
    }
}

#[cfg(test)]
mod tests;
