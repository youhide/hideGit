//! The dialogs of a task in several repositories: beginning one, and what a commit in all
//! of them comes to.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, Focusable as _, RenderOnce, Role, Stateful,
    Window, div, prelude::*, px, relative,
};
use hidegit_app::i18n::Catalogue;
use hidegit_app::state::App as AppState;
use hidegit_app::workspaces::is_at_rest;
use hidegit_app::workspaces::pulls::{Proposed, PullsMessage, State};
use hidegit_app::workspaces::tasks::{Start, TaskMessage};
use hidegit_core::ops::ToCommit;

use super::{Field, Layers};
use crate::bar::sends;
use crate::choice::Choice;
use crate::components::{
    Accessible as _, Button, Checkbox, Checked, Notice, Reads as _, Toggle, Tone, prose, spoken,
    worded,
};
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::motion;
use crate::picker::Row;
use crate::scroll;
use crate::text_field::{TextField, TextFieldEvent};
use crate::theme::{ActiveTheme, Theme};
use crate::workspace::one_line;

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
                    .child(fields.name.0.clone()),
            )
            .child(
                div()
                    .min_h_0()
                    .flex_shrink(1.)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(small(say("task.which")).flex_none())
                    .child(listed("task-rows", LIST, rows)),
            );
        let buttons = self.two(
            text,
            TaskMessage::StartDismissed,
            Button::new("layer-confirm", say("task.begin")).disabled(!starting.is_ready()),
            TaskMessage::StartAccepted,
        );
        let buttons = with_why(starting.lacks().map(say), buttons, theme);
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
        app: &AppState,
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
        let small = |said: String| div().text_xs().text_color(theme.muted).child(said);
        let model = self.model.clone();
        let label = text.fill("task.choose", &[("repository", &row.name)]);
        let press = is_free.then(|| self.sends(TaskMessage::Joined(at, !is_chosen).into()));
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
            .p_2()
            .pr_3()
            .flex()
            .gap_2()
            .child(div().flex_none().size(px(16.)).mt(px(3.)).children(tick))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .debug_selector(|| format!("task-start-line-{at}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_h(px(22.))
                            .child(pressed(
                                one_line(("task-start-name", at), row.name.clone()).flex_1(),
                                press,
                            ))
                            // A long name of a branch leaves room for the repository's.
                            .when(is_free && !has_it, |line| {
                                line.child(
                                    div().max_w(relative(0.6)).child(match &row.bases {
                                        Some(_) => base.clone().into_any_element(),
                                        // There is nothing to choose from yet.
                                        None => small(text.get("workspace.reading").to_owned())
                                            .into_any_element(),
                                    }),
                                )
                            }),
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
                .p_2()
                .pr_3()
                .child(one_line(("task-plan-name", at), part.name.clone()))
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
            .child(listed("task-plan", LIST, rows));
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

/// The title and the text of the pull requests of a task.
pub(super) struct Proposing {
    pub(super) title: Field,
    body: Field,
}

impl Layers {
    pub(super) fn keep_proposing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = &self.model.read(cx).state().app;
        let Some(proposal) = app.proposing.as_ref() else {
            self.proposing = None;
            return;
        };
        if self.proposing.is_some() {
            return;
        }
        let say = |key: &str| app.text.get(key).to_owned();
        let (title, body) = (say("suggest.pr.title"), say("suggest.pr.description"));
        let (titled, described) = (proposal.title.clone(), proposal.body.clone());
        let mut field = |label: String, before: &str, is_long: bool| {
            let field = cx.new(|cx| {
                let field = TextField::new(label, window, cx).labelled();
                let mut field = if is_long { field.multiline() } else { field };
                field.set_text(before, cx);
                field
            });
            let listens = cx.subscribe_in(&field, window, move |this, field, event, window, cx| {
                let typed = field.read(cx).text().to_owned();
                let said = match event {
                    TextFieldEvent::Edited if is_long => PullsMessage::Described(typed),
                    TextFieldEvent::Edited => PullsMessage::Titled(typed),
                    TextFieldEvent::Cancelled => PullsMessage::Dismissed,
                    // It goes out to others, so it takes the button.
                    TextFieldEvent::Confirmed | TextFieldEvent::Blurred => return,
                };
                this.send(said.into(), window, cx);
            });
            (field, listens)
        };
        self.proposing = Some(Proposing {
            title: field(title, &titled, false),
            body: field(body, &described, true),
        });
    }

    pub(super) fn propose(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = cx.theme();
        let fields = self.proposing.as_ref()?;
        let both = [&fields.title, &fields.body];
        for ((field, _), id) in both
            .into_iter()
            .zip(["hidegit-pulls-title", "hidegit-pulls-body"])
        {
            let focus = field.focus_handle(cx);
            self.model
                .update(cx, |model, cx| model.field(id, &focus, window, cx));
        }
        let app = &self.model.read(cx).state().app;
        let text = &app.text;
        let proposal = app.proposing.as_ref()?;
        let say = |key: &str| text.get(key).to_owned();
        let small = |said: String| div().text_xs().text_color(theme.muted).child(said);
        let is_signed_in = app.forge.is_connected();
        let model = self.model.clone();
        let links = Toggle::new(
            "pulls-linked",
            say("pulls.links"),
            proposal.is_linked,
            move |now, window, cx| {
                let linked = PullsMessage::Linked(now);
                sends(&model, linked.into())(window, cx);
            },
        );
        let rows = proposal.rows.iter().enumerate();
        let rows = rows.map(|(at, row)| self.proposed(at, row, &proposal.branch, app, cx));
        let named = |key: &str, field: AnyElement| {
            let line = div().flex_none().flex().flex_col().gap_1();
            line.child(small(say(key))).child(field)
        };
        let title = fields.title.0.clone().into_any_element();
        let long = div().h(px(72.)).child(fields.body.0.clone());
        let body = div()
            .min_h_0()
            .flex_shrink(1.)
            .flex()
            .flex_col()
            .gap_3()
            .when(!is_signed_in, |body| {
                body.child(Notice::new(say("pulls.signed-out")).tone(Tone::Neutral))
            })
            .child(named("suggest.pr.title", title))
            .child(named("suggest.pr.description", long.into_any_element()))
            .child(
                worded(
                    "pulls-linked-words",
                    links,
                    div()
                        .min_w_0()
                        .child(say("pulls.links"))
                        .child(small(say("pulls.links.note"))),
                    sends(
                        &self.model,
                        PullsMessage::Linked(!proposal.is_linked).into(),
                    ),
                )
                .flex_none(),
            )
            .child(listed("pulls-rows", LIST, rows));
        let count = proposal.count();
        let confirm = match count {
            0 => text.get("pulls.confirm.none"),
            _ => text.plural(count, "pulls.confirm.one", "pulls.confirm.other"),
        };
        let confirm = confirm.replace("{count}", &count.to_string());
        // Once some are open there is nothing to cancel.
        let is_begun = proposal
            .rows
            .iter()
            .any(|row| matches!(row.state, State::Opened(_) | State::Opening));
        let away = if is_begun {
            "pulls.close"
        } else {
            "dialog.cancel"
        };
        let buttons = div()
            .flex()
            .gap_2()
            .child(
                Button::new("layer-cancel", say(away))
                    .on_click(self.sends(PullsMessage::Dismissed.into())),
            )
            .child(
                Button::new("layer-confirm", confirm)
                    .primary()
                    .disabled(!is_signed_in || !proposal.is_ready())
                    .on_click(self.sends(PullsMessage::Accepted.into())),
            );
        let mut rows = proposal.rows.iter();
        let is_any_left = rows.any(|row| matches!(row.state, State::Ready | State::Failed(_)));
        let why = match count {
            0 => is_any_left.then(|| say("task.lacks.repository")),
            _ => {
                let lacks_title = proposal.title.trim().is_empty();
                lacks_title.then(|| say("pulls.lacks.title"))
            }
        };
        let buttons = with_why(why, buttons, theme);
        let title = say("pulls.title");
        Some(self.dialog(560., &title, body, buttons, &theme))
    }

    /// Where the pull request of one repository is.
    fn proposed(
        &self,
        at: usize,
        row: &Proposed,
        branch: &str,
        app: &AppState,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = &app.text;
        let say = |key: &str| text.get(key).to_owned();
        let into = row.into.clone().unwrap_or_default();
        let goes = || {
            let what: [(&str, &dyn std::fmt::Display); 2] = [("head", &branch), ("base", &into)];
            text.fill("pr.into", &what)
        };
        let numbered = |key: &str| {
            let number = row.pull().map_or(0, |pull| pull.number);
            text.fill(key, &[("number", &number)])
        };
        // Of one that is open already the mark only says whether it takes part in the
        // links, which are written into its text.
        let is_linked = app.proposing.as_ref().is_some_and(|all| all.is_linked);
        let decides = is_linked && app.forge.is_connected();
        let mut advice = String::new();
        let (said, tone) = match &row.state {
            State::Reading => (say("pr.none.loading"), None),
            State::Elsewhere => (say("pr.none.no-forge"), None),
            State::NotPushed => (say("pulls.not-pushed"), Some(Tone::Warning)),
            State::Ready => (goes(), None),
            State::There(_) => {
                let key = match (decides, row.is_chosen) {
                    (false, _) => "pulls.there",
                    (true, true) => "pulls.there.linked",
                    (true, false) => "pulls.there.left-out",
                };
                (numbered(key), None)
            }
            State::Opening => (say("pulls.opening"), None),
            State::Opened(_) => (numbered("pulls.opened"), Some(Tone::Success)),
            State::InBrowser(why) if why.is_empty() => (goes(), None),
            State::InBrowser(why) => (
                text.fill("pulls.in-browser", &[("said", why)]),
                Some(Tone::Warning),
            ),
            State::Failed(error) => {
                let (what, then) = app.explain(error);
                advice = then;
                (what, Some(Tone::Danger))
            }
        };
        let ahead = (row.ahead > 0 && row.pull().is_none()).then(|| {
            let key = text.plural(row.ahead, "pulls.ahead.one", "pulls.ahead.other");
            key.replace("{count}", &row.ahead.to_string())
        });
        let links = match &row.links {
            Some(Err(error)) => {
                let what = [("why", &app.explain(error).0 as &dyn std::fmt::Display)];
                Some(text.fill("pulls.links.failed", &what))
            }
            _ => None,
        };
        let can_be = match row.state {
            State::Ready | State::Failed(_) => true,
            State::There(_) => decides,
            _ => false,
        };
        let is_chosen = row.is_chosen;
        let press = can_be.then(|| self.sends(PullsMessage::Joined(at, !is_chosen).into()));
        let tick = can_be.then(|| {
            let model = self.model.clone();
            Checkbox::new(
                ("pulls-join", at),
                text.fill("task.choose", &[("repository", &row.name)]),
                if is_chosen { Checked::Yes } else { Checked::No },
                move |now, window, cx| {
                    let joined = PullsMessage::Joined(at, now);
                    sends(&model, joined.into())(window, cx);
                },
            )
        });
        let is_waiting = matches!(row.state, State::Reading | State::Opening);
        let mark = match (is_waiting, tick) {
            (true, _) => motion::spinner(px(14.), theme.accent).into_any_element(),
            (false, Some(tick)) => tick.into_any_element(),
            (false, None) => icon(Icon::PullRequest, px(14.), theme.muted).into_any_element(),
        };
        let page = match &row.state {
            State::InBrowser(_) | State::Failed(_) => Some("pulls.page"),
            State::There(_) | State::Opened(_) => Some("pr.open"),
            _ => None,
        };
        let page = page.map(|key| {
            let open = self.sends(PullsMessage::PageOpened(at).into());
            Button::new(("pulls-page", at), say(key))
                .icon(Icon::External)
                .compact()
                .on_click(open)
        });
        let more = ahead.into_iter().chain(links).enumerate();
        div()
            .debug_selector(|| format!("pulls-{at}"))
            .p_2()
            .pr_3()
            .flex()
            .gap_2()
            .child(div().flex_none().size(px(16.)).mt(px(3.)).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(pressed(
                        one_line(("pulls-name", at), row.name.clone()),
                        press,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(tone.map_or(theme.muted, |tone| tone.color(&theme)))
                            .reads(("pulls-said", at), said),
                    )
                    .children((!advice.is_empty()).then(|| {
                        let line = div().id(("pulls-advice", at)).text_xs();
                        let line = line.role(Role::Label).aria_value(advice.clone());
                        line.text_color(theme.muted).child(prose(&advice, cx))
                    }))
                    .children(more.map(|(line, said)| {
                        let id = ("pulls-more", at * 10 + line);
                        div().text_xs().text_color(theme.warning).reads(id, said)
                    })),
            )
            .children(page.map(|page| div().flex_none().child(page)))
    }
}

/// The name beside a checkbox, which does the same. Not for one that has none.
fn pressed(
    name: Stateful<Div>,
    press: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
) -> Stateful<Div> {
    name.when_some(press, |name, press| name.cursor_pointer().on_click(press))
}

/// What is still missing, beside a button that is off for it.
pub(super) fn with_why(
    why: Option<String>,
    buttons: impl IntoElement,
    theme: Theme,
) -> impl IntoElement {
    let why = why.map(|why| {
        let said = div().min_w_0().text_xs().text_color(theme.muted);
        said.reads("dialog-lacks", why).announced()
    });
    let line = div().min_w_0().flex().items_center().gap_3();
    line.children(why).child(buttons)
}

/// A box of rows that scrolls, and gives way in a low window, before the buttons do.
#[derive(IntoElement)]
pub(super) struct Listed {
    id: &'static str,
    most: f32,
    rows: Vec<AnyElement>,
}

/// `most` is how high it gets.
pub(super) fn listed(
    id: &'static str,
    most: f32,
    rows: impl IntoIterator<Item = impl IntoElement>,
) -> Listed {
    let rows = rows.into_iter().map(IntoElement::into_any_element);
    Listed {
        id,
        most,
        rows: rows.collect(),
    }
}

impl RenderOnce for Listed {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let scroll = scroll::handle((self.id, 0_usize), window, cx);
        let bar = scroll::lasting_bar((self.id, 1_usize), scroll.clone(), theme, window, cx);
        let rows = self.rows.into_iter().enumerate();
        let rows = rows.map(|(at, row)| {
            let row = div()
                .flex_none()
                .when(at > 0, |line| line.border_t_1().border_color(theme.border))
                .child(row);
            scroll::follows(("listed-row", at), &scroll, row)
        });
        let rows = div()
            .id(self.id)
            .debug_selector(|| self.id.into())
            .min_h_0()
            .track_scroll(&scroll)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(rows);
        div()
            .relative()
            .max_h(px(self.most))
            .min_h(px(60.))
            .flex_shrink(1.)
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(rows)
            .child(bar)
    }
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
    match row.map(|row| &row.base) {
        Some(Some(base)) => app.text.fill("task.from", &[("branch", base)]),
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
