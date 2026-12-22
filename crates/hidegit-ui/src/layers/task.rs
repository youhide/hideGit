//! The dialogs of a task in several repositories: beginning one, and what a commit in all
//! of them comes to.

use gpui::{AnyElement, App, Context, Entity, Focusable as _, Window, div, prelude::*, px};
use hidegit_app::i18n::Catalogue;
use hidegit_app::state::App as State;
use hidegit_app::workspaces::is_at_rest;
use hidegit_app::workspaces::tasks::{Start, TaskMessage};
use hidegit_core::ops::ToCommit;

use super::{Field, Layers};
use crate::bar::sends;
use crate::choice::Choice;
use crate::components::{Button, Checkbox, Checked, Reads as _, spoken};
use crate::icons::Icon;
use crate::model::Model;
use crate::picker::Row;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, Theme};

/// How high the list of repositories gets before it scrolls.
const LIST: f32 = 340.;

/// How many files of a repository are named.
const NAMED: usize = 5;

/// What is typed and chosen in the dialog that begins one.
pub(super) struct Beginning {
    pub(super) name: Field,
    /// What each starts from, in the order of the rows.
    bases: Vec<Entity<Choice>>,
}

impl Layers {
    pub(super) fn keep_beginning(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = &self.model.read(cx).state().app;
        let Some(starting) = app.starting.as_ref() else {
            self.beginning = None;
            return;
        };
        if self.beginning.is_some() {
            return;
        }
        let (label, typed) = (app.text.get("task.name").to_owned(), starting.name.clone());
        let base = app.text.get("task.base").to_owned();
        let count = starting.rows.len();
        let field = cx.new(|cx| {
            let mut field = TextField::new(label, window, cx).labelled();
            field.set_text(&typed, cx);
            field
        });
        let listens = cx.subscribe_in(&field, window, |this, field, event, window, cx| {
            let said = match event {
                TextFieldEvent::Edited => TaskMessage::Named(field.read(cx).text().to_owned()),
                TextFieldEvent::Confirmed => TaskMessage::StartAccepted,
                TextFieldEvent::Cancelled => TaskMessage::StartDismissed,
                TextFieldEvent::Blurred => return,
            };
            this.send(said.into(), window, cx);
        });
        let bases = (0..count).map(|at| {
            let (model, name) = (self.model.clone(), base.clone());
            let (says, lists) = (self.model.clone(), self.model.clone());
            cx.new(|cx| {
                let label = move |cx: &App| from(&says, at, cx);
                let rows = move |cx: &App| branches(&lists, at, cx);
                Choice::new(model, format!("task-base-{at}"), name, label, rows, cx)
            })
        });
        self.beginning = Some(Beginning {
            bases: bases.collect(),
            name: (field, listens),
        });
    }

    pub(super) fn begin_task(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let fields = self.beginning.as_ref()?;
        let focus = fields.name.0.focus_handle(cx);
        self.model.update(cx, |model, cx| {
            model.field("hidegit-task-name", &focus, window, cx);
        });
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let starting = app.starting.as_ref()?;
        let say = |key: &str| text.get(key).to_owned();
        let small = |said: String| div().text_xs().text_color(theme.muted).child(said);
        let branch = starting.branch().unwrap_or_default();
        let rows = starting.rows.iter().zip(&fields.bases).enumerate();
        let rows = rows.map(|(at, (row, base))| self.start(at, row, branch, base, app, theme));
        let is_wrong = starting.branch().is_none() && !starting.name.trim().is_empty();
        let body = div()
            .min_h_0()
            .flex_shrink(1.)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(say("task.name")))
                    .child(fields.name.0.clone())
                    .when(is_wrong, |name| {
                        name.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .reads("task-name-wrong", say("task.name.wrong")),
                        )
                    }),
            )
            .child(small(say("task.which")).flex_none())
            .child(listed("task-rows", theme).children(rows));
        let buttons = self.two(
            text,
            TaskMessage::StartDismissed,
            Button::new("layer-confirm", say("task.begin")).disabled(!starting.is_ready()),
            TaskMessage::StartAccepted,
        );
        let title = say("command.start-task");
        Some(self.dialog(560., &title, body, buttons, &theme))
    }

    /// One that can take part, with what is in the way of it.
    fn start(
        &self,
        at: usize,
        row: &Start,
        branch: &str,
        base: &Entity<Choice>,
        app: &State,
        theme: Theme,
    ) -> impl IntoElement + use<> {
        let text = &app.text;
        let workspace = app.around();
        let member = workspace.and_then(|one| one.all().find(|one| one.path == row.path));
        let summary = member.and_then(|one| app.summary_of(one)?.ok());
        let is_free = summary.as_ref().is_none_or(is_at_rest);
        let has_it = !branch.is_empty() && row.has(branch);
        let mut said = Vec::new();
        if !is_free {
            said.push(text.get("task.start.in-progress").to_owned());
        } else {
            if has_it {
                said.push(text.get("task.start.has-it").to_owned());
            }
            let changes = summary.map_or(0, |summary| summary.changes);
            if changes > 0 {
                let key = text.plural(changes, "task.start.along.one", "task.start.along.other");
                said.push(key.replace("{count}", &changes.to_string()));
            }
            if let Some(Err(error)) = &row.bases {
                said.push(app.explain(error).0);
            }
        }
        let is_chosen = row.is_chosen;
        let model = self.model.clone();
        let label = text.fill("task.choose", &[("repository", &row.name)]);
        let tick = is_free.then(|| {
            Checkbox::new(
                ("task-join", at),
                label,
                if is_chosen { Checked::Yes } else { Checked::No },
                move |now, window, cx| {
                    let joined = TaskMessage::Joined(at, now);
                    sends(&model, joined.into())(window, cx);
                },
            )
        });
        div()
            .debug_selector(|| format!("task-start-{at}"))
            .flex_none()
            .p_2()
            .flex()
            .gap_2()
            .when(at > 0, |row| row.border_t_1().border_color(theme.border))
            .child(div().flex_none().size(px(16.)).mt(px(3.)).children(tick))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_h(px(22.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .reads(("task-start-name", at), row.name.clone()),
                            )
                            .when(is_free && !has_it, |line| line.child(base.clone())),
                    )
                    .children(said.into_iter().enumerate().map(|(line, said)| {
                        let id = ("task-start-said", at * 10 + line);
                        div().text_xs().text_color(theme.warning).reads(id, said)
                    })),
            )
    }

    /// What is committed where. Each is a commit of its own, and that is what it says.
    pub(super) fn commit_all(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let plan = app.committing.as_ref()?;
        let rows = plan.parts.iter().enumerate().map(|(at, part)| {
            div()
                .flex_none()
                .p_2()
                .when(at > 0, |row| row.border_t_1().border_color(theme.border))
                .child(div().reads(("task-plan-name", at), part.name.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted)
                        .reads(("task-plan-files", at), taken(&part.what, text)),
                )
        });
        let body = div()
            .min_h_0()
            .flex_shrink(1.)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                spoken("dialog-body", text.get("task.commit.body").to_owned())
                    .flex_none()
                    .text_color(theme.muted),
            )
            .child(listed("task-plan", theme).children(rows));
        let count = plan.parts.len();
        let confirm = text.plural(
            count,
            "task.commit.confirm.one",
            "task.commit.confirm.other",
        );
        let confirm = confirm.replace("{count}", &count.to_string());
        let buttons = self.two(
            text,
            TaskMessage::CommitDismissed,
            Button::new("layer-confirm", confirm),
            TaskMessage::CommitAccepted,
        );
        let title = text.fill("task.commit.title", &[("branch", &plan.branch)]);
        Some(self.dialog(560., &title, body, buttons, &theme))
    }

    /// The way out, and what goes ahead.
    pub(super) fn two(
        &self,
        text: &Catalogue,
        no: TaskMessage,
        yes: Button,
        accept: TaskMessage,
    ) -> impl IntoElement + use<> {
        let cancel = text.get("dialog.cancel").to_owned();
        div()
            .flex()
            .gap_2()
            .child(Button::new("layer-cancel", cancel).on_click(self.sends(no.into())))
            .child(yes.primary().on_click(self.sends(accept.into())))
    }
}

/// A box of rows that scrolls, and gives way in a low window.
pub(super) fn listed(id: &'static str, theme: Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .max_h(px(LIST))
        .min_h(px(60.))
        .flex_shrink(1.)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
}

/// `3 files: a.txt, b.txt and 1 more`, and whether only what is staged goes.
fn taken(what: &ToCommit, text: &Catalogue) -> String {
    let count = what.paths.len();
    let named = what.paths.iter().take(NAMED);
    let mut names: Vec<_> = named.map(|path| path.display().to_string()).collect();
    if count > NAMED {
        names.push("…".to_owned());
    }
    let key = match (what.is_staged, count) {
        (true, 1) => "task.takes.staged.one",
        (true, _) => "task.takes.staged.other",
        (false, 1) => "task.takes.one",
        (false, _) => "task.takes.other",
    };
    text.fill(key, &[("count", &count), ("files", &names.join(", "))])
}

fn from(model: &Entity<Model>, at: usize, cx: &App) -> String {
    let app = &model.read(cx).state().app;
    let row = app.starting.as_ref().and_then(|one| one.rows.get(at));
    match row.map(|row| (&row.base, &row.bases)) {
        Some((Some(base), _)) => app.text.fill("task.from", &[("branch", base)]),
        Some((None, None)) => app.text.get("workspace.reading").to_owned(),
        _ => app.text.get("task.from.nothing").to_owned(),
    }
}

/// The branches that the one of a task can start from, the likeliest first.
fn branches(model: &Entity<Model>, at: usize, cx: &App) -> Vec<Row> {
    let app = &model.read(cx).state().app;
    let row = app.starting.as_ref().and_then(|one| one.rows.get(at));
    let Some((row, Some(Ok(bases)))) = row.map(|row| (row, &row.bases)) else {
        return Vec::new();
    };
    let usual = bases.usual.iter();
    let rest = bases.remotes.iter().chain(&bases.locals);
    let rest = rest.filter(|name| Some(*name) != bases.usual.as_ref());
    let rows = usual.chain(rest).map(|name| {
        let based = TaskMessage::Based(at, name.clone());
        let row_of = Row::new(Icon::Branch, name.clone(), sends(model, based.into()));
        row_of.current(row.base.as_ref() == Some(name))
    });
    rows.collect()
}
