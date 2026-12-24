//! A workspace at a glance: a row for each repository in it, and what there is to do
//! in all of them.

use gpui::{
    AnyElement, App, Div, ElementId, Entity, FontWeight, HighlightStyle, Hsla, IntoElement,
    RenderOnce, Role, ScrollHandle, SharedString, StyledText, Window, div, prelude::*, px,
};
use hidegit_app::format::time_ago;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{ErrorKind, Message, RepoMessage, UiError};
use hidegit_app::state::{App as State, Selection, head_label};
use hidegit_app::workspaces::making::{Coming, MakingMessage, Source};
use hidegit_app::workspaces::rounds::{Action, Step};
use hidegit_app::workspaces::{
    Drift, Member, Need, Totals, Workspace, WorkspaceMessage, is_at_rest,
};
use hidegit_core::listed::{NAME, Why};
use hidegit_core::model::{Head, MemberSummary};
use hidegit_core::ops::{Done, LeftAlone, ProgressUpdate};

use crate::bar::{branch_caption, sends};
use crate::components::{
    Accessible as _, Button, Cut, IconButton, Notice, Reads as _, Tone, Tooltip, prose,
};
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::motion;
use crate::picker::Mark;
use crate::scroll;
use crate::theme::{ActiveTheme, MONOSPACE, Theme};

/// How wide each column is, but for the name, which takes the rest.
const BRANCH: f32 = 168.;
const CHANGES: f32 = 64.;
const REMOTE: f32 = 112.;
const FETCHED: f32 = 92.;
/// What the name has at the least, and the branch.
const NAME_LEAST: f32 = 112.;
const BRANCH_LEAST: f32 = 80.;
/// Between two columns, and what a row has beside them: its edges and the icon.
const GAP: f32 = 12.;
const AROUND: f32 = 24. + 16.;

/// The columns that there is room for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Columns {
    branch: f32,
    has_remote: bool,
    has_fetched: bool,
}

impl Columns {
    /// Without a name the rest says nothing, so the others give way to it: first when it
    /// was fetched, then a part of the branch, and then what there is to push and to pull.
    fn within(room: f32) -> Self {
        let left = |remote: f32, fetched: f32| {
            let others = CHANGES + GAP + remote + fetched;
            room - AROUND - 2. * GAP - NAME_LEAST - others
        };
        let (remote, fetched) = (REMOTE + GAP, FETCHED + GAP);
        let has_fetched = left(remote, fetched) >= BRANCH;
        let has_remote = has_fetched || left(remote, 0.) >= BRANCH_LEAST;
        let branch = match (has_remote, has_fetched) {
            (_, true) => BRANCH,
            (true, false) => left(remote, 0.),
            (false, false) => left(0., 0.),
        };
        Self {
            branch: branch.clamp(BRANCH_LEAST, BRANCH),
            has_remote,
            has_fetched,
        }
    }

    /// All of them but the name, for what is said in place of them.
    fn together(self) -> f32 {
        let remote = if self.has_remote { REMOTE + GAP } else { 0. };
        let fetched = if self.has_fetched { FETCHED + GAP } else { 0. };
        self.branch + GAP + CHANGES + remote + fetched
    }
}

/// The branch, or the operation that is not finished.
fn at(summary: &MemberSummary, text: &Catalogue) -> String {
    if is_at_rest(summary) {
        head_label(&summary.head, text)
    } else {
        text.get(branch_caption(summary.state)).to_owned()
    }
}

/// Where the branch is with its upstream, in words.
fn drift(summary: &MemberSummary, text: &Catalogue) -> Option<String> {
    let count = |key: &str, count: usize| text.fill(key, &[("count", &count)]);
    Some(match Drift::of(summary)? {
        Drift::NoRemote => text.get("sync.no-remote").to_owned(),
        Drift::Unpublished => text.get("workspace.unpublished").to_owned(),
        Drift::Gone => text.get("workspace.gone").to_owned(),
        Drift::Level => text.get("workspace.level").to_owned(),
        Drift::Apart { ahead, behind } => {
            let push = (ahead > 0).then(|| count("workspace.to-push", ahead));
            let pull = (behind > 0).then(|| count("workspace.to-pull", behind));
            [push, pull]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ")
        }
    })
}

/// The branch and how far it is, for the list in the bar.
pub(crate) fn whereabouts(summary: &MemberSummary, text: &Catalogue) -> String {
    let at = at(summary, text);
    match Drift::of(summary) {
        Some(Drift::Apart { ahead, behind }) => {
            let ahead = (ahead > 0).then(|| format!(" ↑{ahead}"));
            let behind = (behind > 0).then(|| format!(" ↓{behind}"));
            format!(
                "{at}{}{}",
                ahead.unwrap_or_default(),
                behind.unwrap_or_default()
            )
        }
        _ => at,
    }
}

/// That something is not committed. An empty place otherwise.
pub(crate) fn mark(summary: &MemberSummary, text: &Catalogue) -> Option<Mark> {
    (summary.changes > 0).then(|| Mark {
        icon: Icon::Dot,
        tone: Tone::Warning,
        label: changes(summary, text).into(),
    })
}

fn changes(summary: &MemberSummary, text: &Catalogue) -> String {
    let count = summary.changes;
    text.plural(count, "changes.count.one", "changes.count.other")
        .replace("{count}", &count.to_string())
}

/// Why there is nothing to say of one, without its name, which is beside it.
pub(crate) fn trouble(error: &UiError, text: &Catalogue) -> String {
    let key = match error.kind {
        ErrorKind::NotOwned => "workspace.trouble.not-owned",
        ErrorKind::NotARepository => "workspace.trouble.not-a-repository",
        ErrorKind::FilesElsewhere => "workspace.trouble.files-elsewhere",
        _ if error.details.is_empty() => return error.summary.clone(),
        _ => return format!("{}: {}", error.summary, error.details.replace('\n', ": ")),
    };
    text.get(key).to_owned()
}

/// What is above the rows: `3 repositories · 1 with changes · 2 to push`. A part of it
/// narrows the table to what it counts, and again shows all of them.
fn line(model: &Entity<Model>, workspace: &Workspace, state: &State, theme: Theme) -> Div {
    let text = &state.text;
    let totals = Totals::of(state, workspace);
    let now = state.need(workspace);
    let count = workspace.members.len();
    let all = text
        .plural(
            count,
            "workspace.repositories.one",
            "workspace.repositories.other",
        )
        .replace("{count}", &count.to_string());
    let dot = || div().child("·");
    let parts = Need::ALL.into_iter().filter(|need| totals.count(*need) > 0);
    let parts: Vec<_> = parts
        .map(|need| {
            let key = match need {
                Need::Commit => "workspace.changed",
                Need::Push => "workspace.to-push",
                Need::Pull => "workspace.to-pull",
            };
            let said = text.fill(key, &[("count", &totals.count(need))]);
            let is_on = now == Some(need);
            let narrow = sends(model, WorkspaceMessage::Filtered(Some(need)).into());
            div()
                .id(("workspace-need", need as usize))
                .debug_selector(|| format!("workspace-need-{}", need as usize))
                .role(Role::Button)
                .aria_label(said.clone())
                .aria_toggled(is_on.into())
                .tab_index(0)
                .px_1p5()
                .rounded_md()
                .border_1()
                .border_color(if is_on { theme.accent } else { theme.border })
                .when(is_on, |part| part.text_color(theme.text).bg(theme.hover))
                .focus_visible(move |style| style.border_color(theme.accent))
                .cursor_pointer()
                .hover(move |style| style.text_color(theme.text).bg(theme.hover))
                .on_click(move |_, window, cx| narrow(window, cx))
                .child(said)
        })
        .collect();
    let quiet = parts.is_empty() && totals.unread == 0;
    let quiet = quiet.then(|| text.get("workspace.quiet").to_owned());
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .text_color(theme.muted)
        .child(div().reads("workspace-count", all))
        .children(quiet.map(|quiet| {
            let quiet = div().reads("workspace-quiet", quiet);
            div().flex().gap_1p5().child(dot()).child(quiet)
        }))
        .when(!parts.is_empty(), |line| line.child(dot()))
        .children(parts)
}

/// What can be done to all of them, or how far that is, or what came of it.
fn actions(
    model: &Entity<Model>,
    workspace: &Workspace,
    state: &State,
    theme: Theme,
) -> impl IntoElement + use<> {
    let text = &state.text;
    let say = |key: &str| text.get(key).to_owned();
    let place = div().flex().flex_none().items_center().gap_2();
    let is_empty = workspace.members.is_empty();
    let tally = workspace.tally();
    if let Some(round) = workspace
        .round
        .as_ref()
        .filter(|_| workspace.is_under_way())
    {
        let key = match round.action {
            Action::Fetch => "workspace.fetching",
            Action::Pull => "workspace.pulling",
            Action::Bring => "making.bringing",
            Action::Begin => "task.beginning",
            Action::Commit => "task.committing",
            Action::Push => "task.pushing",
        };
        let how_far = text.fill(key, &[("over", &tally.over), ("count", &tally.all)]);
        let stop = sends(model, WorkspaceMessage::Stopped.into());
        return place
            .child(
                div()
                    .text_color(theme.muted)
                    .reads("workspace-round", how_far)
                    .announced(),
            )
            .child(
                Button::new("workspace-cancel", say("workspace.cancel"))
                    .on_click(move |_, window, cx| stop(window, cx)),
            );
    }
    let begin = |action| sends(model, WorkspaceMessage::Begun(action).into());
    let (fetch, pull) = (begin(Action::Fetch), begin(Action::Pull));
    let add = sends(model, MakingMessage::Asked { is_new: false }.into());
    place
        .when(!is_empty, |place| {
            place
                .child(
                    Button::new("workspace-fetch-all", say("workspace.fetch-all"))
                        .icon(Icon::Refresh)
                        .on_click(move |_, window, cx| fetch(window, cx)),
                )
                .child(
                    Button::new("workspace-pull-all", say("workspace.pull-all"))
                        .icon(Icon::ArrowDown)
                        .on_click(move |_, window, cx| pull(window, cx)),
                )
        })
        .child(
            IconButton::new("workspace-add", Icon::Plus, say("command.add-repository"))
                .on_click(move |_, window, cx| add(window, cx)),
        )
}

/// What came of the last round, once it is over: `3 pulled · 1 left as they were`.
fn outcome(
    model: &Entity<Model>,
    workspace: &Workspace,
    state: &State,
    theme: Theme,
) -> Option<impl IntoElement + use<>> {
    let round = workspace.round.as_ref()?;
    if workspace.is_under_way() {
        return None;
    }
    let text = &state.text;
    let tally = workspace.tally();
    let (done, nothing) = match round.action {
        Action::Fetch => (text.get("workspace.fetched"), "workspace.nothing-to-fetch"),
        Action::Pull => (text.get("workspace.pulled"), "workspace.nothing-to-pull"),
        Action::Bring => {
            let arrived = text.plural(tally.done, "making.brought.one", "making.brought.other");
            (arrived, "making.brought.other")
        }
        Action::Begin => (text.get("task.begun"), "task.begun"),
        Action::Commit => (text.get("task.committed"), "task.nothing-to-commit"),
        Action::Push => (text.get("task.pushed"), "task.nothing-to-push"),
    };
    let left = text.plural(
        tally.left,
        "workspace.left-count.one",
        "workspace.left-count.other",
    );
    let cancelled = text.plural(
        tally.cancelled,
        "workspace.cancelled-count.one",
        "workspace.cancelled-count.other",
    );
    let said: Vec<_> = [
        (done, tally.done),
        (left, tally.left),
        (text.get("workspace.failed"), tally.failed),
        (cancelled, tally.cancelled),
    ]
    .into_iter()
    .filter(|(_, count)| *count > 0)
    .map(|(said, count)| said.replace("{count}", &count.to_string()))
    .collect();
    let failed = text.get("workspace.failed");
    let failed = failed.replace("{count}", &tally.failed.to_string());
    let said = match said.is_empty() {
        true => text.get(nothing).to_owned(),
        false => said.join(" · "),
    };
    // What went well is not red with it.
    let failed = said.find(&failed).filter(|_| tally.failed > 0).map(|at| {
        let failed = at..at + failed.len();
        (failed, HighlightStyle::from(theme.danger))
    });
    let dismiss = sends(model, WorkspaceMessage::Dismissed.into());
    Some(
        div()
            .mb_2()
            .pl_3()
            .pr_1()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded_lg()
            .bg(theme.card)
            .child(
                div()
                    .id("workspace-outcome")
                    .role(Role::Label)
                    .aria_value(said.clone())
                    .announced()
                    .flex_1()
                    .min_w_0()
                    .child(StyledText::new(said).with_highlights(failed)),
            )
            .child(
                IconButton::new(
                    "workspace-dismiss",
                    Icon::Close,
                    text.get("workspace.dismiss").to_owned(),
                )
                .on_click(move |_, window, cx| dismiss(window, cx)),
            ),
    )
}

/// Words in one line that a screen reader reads too, whole where they are cut.
pub(crate) fn one_line(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
) -> gpui::Stateful<Div> {
    let (id, text) = (id.into(), text.into());
    let name = id.to_string();
    let line = div().min_w_0().id(id).debug_selector(|| name);
    let line = line.role(Role::Label).aria_value(text.clone());
    line.child(Cut::new("line", text))
}

/// How wide the page gets.
const PAGE: f32 = 860.;

/// What the column says beside the overview, where the changes of the outer repository
/// would be taken for those of all.
pub(crate) fn beside(text: &Catalogue, cx: &App) -> impl IntoElement + use<> {
    div()
        .p_4()
        .text_sm()
        .text_center()
        .text_color(cx.theme().muted)
        .reads("workspace-beside", text.get("workspace.choose").to_owned())
}

/// The page of the workspace on screen.
#[derive(IntoElement)]
pub(crate) struct Overview {
    model: Entity<Model>,
}

impl Overview {
    pub(crate) fn new(model: Entity<Model>) -> Self {
        Self { model }
    }
}

impl RenderOnce for Overview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = scroll::handle("workspace-scroll", window, cx);
        let theme = cx.theme();
        let bar = scroll::bar("workspace-bar", scroll.clone(), theme, window, cx);
        let state = &self.model.read(cx).state().app;
        let beside = state.layout.sidebar() + 1.;
        let width = f32::from(crate::chrome::inside(window).width) - beside;
        let page = state.overview_shown();
        let page =
            page.map(|workspace| overview(&self.model, workspace, state, width, &scroll, cx));
        div().relative().size_full().children(page).child(bar)
    }
}

/// `width` is what is beside the column.
fn overview(
    model: &Entity<Model>,
    workspace: &Workspace,
    state: &State,
    width: f32,
    scroll: &ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let text = &state.text;
    // Where there is little room it is for the table.
    let edge = if width < 480. { 12. } else { 24. };
    let columns = Columns::within((width - 2. * edge).min(PAGE));
    let head = |width: Option<f32>, key: &str| {
        wide(Cut::new(key.to_owned(), text.get(key).to_owned()), width)
    };
    let listed = workspace.all().enumerate();
    let listed = listed.filter(|(_, member)| state.is_listed(workspace, member));
    let listed: Vec<_> = listed.collect();
    let count = listed.len();
    // What is not there needs nothing that the table can be narrowed to.
    let is_all = state.need(workspace).is_none();
    let has_more = is_all && !workspace.coming.is_empty();
    let rows = listed
        .into_iter()
        .enumerate()
        .map(|(line, (index, member))| {
            let ends = Ends {
                is_first: line == 0,
                is_last: line + 1 == count && !has_more,
            };
            let name = workspace.name_of(&member.path);
            div()
                .when(line > 0, |row| row.border_t_1().border_color(theme.border))
                .child(scroll::follows(
                    ("workspace-row", index),
                    scroll,
                    row(model, index, member, name, columns, ends, state, cx),
                ))
        });
    let is_idle = !workspace.is_under_way();
    let is_first = workspace.members.is_empty();
    let coming = workspace.coming.iter().filter(|_| is_all).enumerate();
    let coming = coming.map(|(index, one)| {
        div()
            .when(index > 0 || !is_first, |row| {
                row.border_t_1().border_color(theme.border)
            })
            .child(scroll::follows(
                ("coming-row", index),
                scroll,
                self::coming(model, index, one, is_idle, state, cx),
            ))
    });
    let save = (!is_first && !workspace.is_listed()).then(|| {
        let save = sends(model, MakingMessage::ListAsked.into());
        let save = Button::new("list-save", text.get("command.save-list").to_owned())
            .compact()
            .on_click(move |_, window, cx| save(window, cx));
        let why = SharedString::from(text.fill("list.why", &[("file", &NAME)]));
        let save = div()
            .id("list-save-why")
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(why.clone())).into())
            .child(save);
        let line = div().pt_3().flex().justify_end().child(save);
        scroll::follows("workspace-save", scroll, line)
    });
    let page = div()
        .debug_selector(|| "workspace".into())
        .w_full()
        .max_w(px(PAGE))
        .flex()
        .flex_col()
        .text_sm()
        .child(scroll::follows(
            "workspace-head",
            scroll,
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x_4()
                .gap_y_2()
                .child(
                    one_line("workspace-name", workspace.name())
                        .flex_auto()
                        .max_w_full()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(actions(model, workspace, state, theme)),
        ))
        // Of none there is nothing to add up.
        .child(scroll::follows(
            "workspace-line",
            scroll,
            match is_first {
                true => div().pb_3(),
                false => line(model, workspace, state, theme).pt_1().pb_3(),
            },
        ))
        .child(scroll::follows(
            "workspace-notes",
            scroll,
            div()
                .children(outcome(model, workspace, state, theme))
                .children(first_commit(model, state))
                .child(of_the_list(model, workspace, state)),
        ))
        // One that is not there yet has none of the columns.
        .children((!is_first).then(|| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .pb_1()
                .text_xs()
                .text_color(theme.muted)
                // Where the icon of a row is.
                .child(div().flex_none().w(px(16.)))
                .child(head(None, "workspace.column.repository"))
                .child(head(Some(columns.branch), "workspace.column.branch"))
                .child(head(Some(CHANGES), "workspace.column.changes"))
                .when(columns.has_remote, |heads| {
                    heads.child(head(Some(REMOTE), "workspace.column.remote"))
                })
                .when(columns.has_fetched, |heads| {
                    heads.child(head(Some(FETCHED), "workspace.column.fetched"))
                })
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .overflow_hidden()
                .children(rows)
                .children(coming),
        )
        .children(save);
    div()
        .id("workspace")
        .size_full()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .py_6()
        .px(px(edge))
        .child(page)
}

/// One that is not there yet: from where it comes, and what can be done about it.
fn coming(
    model: &Entity<Model>,
    index: usize,
    one: &Coming,
    is_idle: bool,
    state: &State,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let text = &state.text;
    let say = |key: &str| text.get(key).to_owned();
    let name = one.place.to_string();
    let from = one.source.said(text);
    let note = one.step.as_ref().and_then(|step| Note::of(step, state));
    let under_way = matches!(one.step, Some(Step::UnderWay(_)));
    let again = match (&one.source, &one.step) {
        (_, Some(_)) => "making.again",
        (Source::Move { .. }, None) => "making.move",
        (_, None) => "making.clone",
    };
    let bring = sends(model, MakingMessage::Brought(vec![one.pick()]).into());
    let forget = sends(model, MakingMessage::Forgotten(one.place.clone()).into());
    let remove = text.fill("making.remove", &[("name", &name)]);
    let buttons = is_idle.then(|| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(
                Button::new(("coming-bring", index), say(again))
                    .compact()
                    .on_click(move |_, window, cx| bring(window, cx)),
            )
            // One of the list would be back with the next look at it.
            .when(!one.is_listed(), |buttons| {
                buttons.child(
                    IconButton::new(("coming-forget", index), Icon::Close, remove)
                        .on_click(move |_, window, cx| forget(window, cx)),
                )
            })
    });
    div()
        .debug_selector(|| format!("coming-{index}"))
        .px(px(11.))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .h(px(38.))
                .child(match under_way {
                    true => motion::spinner(px(16.), theme.accent),
                    false => icon(Icon::Folder, px(16.), theme.muted),
                })
                .child(
                    one_line(("coming-name", index), name)
                        .flex_1()
                        .text_color(theme.muted)
                        .font_weight(FontWeight::MEDIUM),
                )
                .children(buttons),
        )
        .child(
            div()
                .pl(px(28.))
                .mt(px(-6.))
                .pb_2()
                .text_xs()
                .text_color(theme.muted)
                // Whole, because it is what somebody agrees to.
                .child(div().reads(("coming-from", index), from))
                .children(note.map(|note| {
                    let heard = note.heard();
                    let note = note.drawn(cx).id(("coming-note", index));
                    note.role(Role::Label).aria_value(heard)
                })),
        )
}

/// What the list of the workspace has that the folder does not, and what is wrong with
/// the list.
fn of_the_list(
    model: &Entity<Model>,
    workspace: &Workspace,
    state: &State,
) -> impl IntoElement + use<> {
    let text = &state.text;
    let list = &workspace.list;
    let missing = workspace.missing().count();
    // One has a button in its row.
    let all = (missing > 1 && !workspace.is_under_way()).then(|| {
        let ask = sends(model, MakingMessage::AllAsked.into());
        let ask = Button::new("list-all", text.get("list.all").to_owned())
            .on_click(move |_, window, cx| ask(window, cx));
        let said = text.fill("list.missing", &[("count", &missing), ("file", &NAME)]);
        Notice::new(said).action(ask)
    });
    let broken = list.broken.as_ref().map(|said| {
        let what = text.fill("list.broken", &[("file", &NAME)]);
        Notice::new(format!("{what}\n{}", said.trim_end())).tone(Tone::Warning)
    });
    let refused = (!list.refused.is_empty()).then(|| {
        let each = list.refused.iter().take(REFUSED).map(|one| {
            let key = match one.why {
                Why::Path => "list.refused.path",
                Why::Twice => "list.refused.twice",
                Why::Address => "list.refused.address",
                Why::Secret => "list.refused.secret",
                Why::Branch => "list.refused.branch",
            };
            // Whatever somebody put there, it takes one line.
            let path: String = one.path.escape_debug().take(60).collect();
            format!("“{path}”: {}", text.get(key))
        });
        let mut lines = vec![text.fill("list.refused", &[("file", &NAME)])];
        lines.extend(each);
        if let Some(more) = list
            .refused
            .len()
            .checked_sub(REFUSED)
            .filter(|more| *more > 0)
        {
            lines.push(text.fill("list.refused.more", &[("count", &more)]));
        }
        Notice::new(lines.join("\n")).tone(Tone::Warning)
    });
    let each = all.into_iter().chain(broken).chain(refused);
    div()
        .flex()
        .flex_col()
        .children(each.map(|note| div().mb_2().child(note)))
}

/// How many entries of a list that are not offered are named.
const REFUSED: usize = 3;

/// The first commit of a repository that was just made is for the person to make.
fn first_commit(model: &Entity<Model>, state: &State) -> Option<impl IntoElement + use<>> {
    let index = state.active?;
    let repo = state.active_repo()?;
    if !matches!(repo.head, Head::Unborn { .. }) || repo.status.is_clean() {
        return None;
    }
    let text = &state.text;
    let said = text.get("making.first-commit").to_owned();
    let changes = RepoMessage::Selected(Selection::WorkingDirectory);
    let go = sends(model, Message::Repo(index, changes));
    let go = Button::new("first-commit", text.get("making.see-changes").to_owned())
        .on_click(move |_, window, cx| go(window, cx));
    Some(div().mb_2().child(Notice::new(said).action(go)))
}

/// Where the last round is with one, below its name.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Note {
    said: String,
    /// What to do about it, a sentence of the catalogue.
    advice: String,
    /// None for what is only on the way.
    tone: Option<Tone>,
    /// What Git said, as it said it.
    details: String,
}

impl Note {
    /// All of it but what Git said.
    fn heard(&self) -> String {
        match self.advice.is_empty() {
            true => self.said.clone(),
            false => format!("{}. {}", self.said, self.advice),
        }
    }

    fn drawn(self, cx: &App) -> Div {
        let theme = cx.theme();
        let advice = (!self.advice.is_empty()).then(|| {
            let advice = div().text_color(theme.muted);
            advice.child(prose(&self.advice, cx))
        });
        let details = (!self.details.is_empty()).then(|| {
            let details = div().pt_1().font_family(MONOSPACE);
            details.text_color(theme.muted).child(self.details)
        });
        div()
            .text_color(self.tone.map_or(theme.muted, |tone| tone.color(&theme)))
            .child(self.said)
            .children(advice)
            .children(details)
    }

    fn of(step: &Step, state: &State) -> Option<Self> {
        let text = &state.text;
        let say = |key: &str| text.get(key).to_owned();
        let many = |count: usize, one: &str, other: &str| {
            text.plural(count, one, other)
                .replace("{count}", &count.to_string())
        };
        let (said, tone) = match step {
            Step::Waiting => (say("workspace.waiting"), None),
            Step::UnderWay(None) => (say("workspace.starting"), None),
            Step::UnderWay(Some(update)) => (how_far(update), None),
            Step::Busy => (say("workspace.left.busy"), Some(Tone::Warning)),
            // The columns say it.
            Step::Ended(Ok(Done::Fetched | Done::UpToDate)) => return None,
            Step::Ended(Ok(Done::Branched { is_new })) => {
                let key = match is_new {
                    true => "task.branched",
                    false => "task.gone-to",
                };
                (say(key), Some(Tone::Success))
            }
            Step::Ended(Ok(Done::Committed(id))) => {
                let id = id.short(7);
                (
                    text.fill("task.committed-as", &[("id", &id)]),
                    Some(Tone::Success),
                )
            }
            Step::Ended(Ok(Done::Pushed)) => (say("task.pushed-it"), Some(Tone::Success)),
            Step::Ended(Ok(Done::Arrived)) => (say("making.arrived"), Some(Tone::Success)),
            Step::Ended(Ok(Done::Pulled(count))) => {
                let (one, other) = ("workspace.pulled-one.one", "workspace.pulled-one.other");
                (many(*count, one, other), Some(Tone::Success))
            }
            Step::Ended(Ok(Done::Left(why))) => {
                let said = match why {
                    LeftAlone::NoRemote => say("workspace.left.no-remote"),
                    LeftAlone::InProgress(_) => say("workspace.left.in-progress"),
                    LeftAlone::Changed(count) => {
                        let one = "workspace.left.changed.one";
                        many(*count, one, "workspace.left.changed.other")
                    }
                    LeftAlone::NoBranch => say("workspace.left.no-branch"),
                    LeftAlone::NothingToCommit => say("task.left.nothing"),
                    LeftAlone::NotAsShown => say("task.left.not-as-shown"),
                    LeftAlone::OtherBranch => say("task.left.other-branch"),
                    LeftAlone::NoUpstream => say("workspace.left.no-upstream"),
                    LeftAlone::UpstreamGone => say("workspace.left.gone"),
                    LeftAlone::Diverged(apart) => text.fill(
                        "workspace.left.diverged",
                        &[("ahead", &apart.ahead), ("behind", &apart.behind)],
                    ),
                    LeftAlone::WouldOverwrite(files) => {
                        let files: Vec<_> = files.iter().map(|file| file.display()).collect();
                        let some = files.iter().take(3).map(ToString::to_string);
                        let mut some = some.collect::<Vec<_>>().join(", ");
                        if files.len() > 3 {
                            some += ", …";
                        }
                        text.fill("workspace.left.would-overwrite", &[("files", &some)])
                    }
                };
                (said, Some(Tone::Warning))
            }
            Step::Ended(Err(error)) => return Some(Self::failed(error, state)),
        };
        let details = String::new();
        Some(Self {
            said,
            advice: String::new(),
            tone,
            details,
        })
    }

    fn failed(error: &UiError, state: &State) -> Self {
        let text = &state.text;
        let nothing = String::new;
        let (said, advice, tone) = match error.kind {
            ErrorKind::Cancelled { left_a_lock: false } => {
                (text.get("workspace.cancelled").to_owned(), nothing(), None)
            }
            ErrorKind::NotOwned | ErrorKind::FilesElsewhere | ErrorKind::NotARepository => {
                (trouble(error, text), nothing(), Some(Tone::Danger))
            }
            _ => {
                let (what, advice) = state.explain(error);
                (what, advice, Some(Tone::Danger))
            }
        };
        let details = match tone {
            Some(Tone::Danger) => error.details.trim_end().to_owned(),
            _ => String::new(),
        };
        Self {
            said,
            advice,
            tone,
            details,
        }
    }
}

fn how_far(update: &ProgressUpdate) -> String {
    match update.total {
        Some(total) => format!("{} {}/{total}", update.phase, update.done),
        None => format!("{} {}", update.phase, update.done),
    }
}

/// The width of a column. Without one it takes what the others leave.
fn wide<E: Styled>(cell: E, width: Option<f32>) -> E {
    match width {
        Some(width) => cell.flex_none().w(px(width)),
        None => cell.flex_1().min_w_0(),
    }
}

/// Whether a row is at an end of the table, whose corners are round.
#[derive(Debug, Clone, Copy)]
struct Ends {
    is_first: bool,
    is_last: bool,
}

#[allow(clippy::too_many_arguments)]
fn row(
    model: &Entity<Model>,
    index: usize,
    member: &Member,
    name: String,
    columns: Columns,
    ends: Ends,
    state: &State,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let text = &state.text;
    let summary = state.summary_of(member);
    let is_unread = summary.is_none();
    let open = state.repos.iter().position(|repo| repo.path == member.path);
    let go = sends(
        model,
        match open {
            Some(index) => Message::RepositorySelected(index),
            None => Message::OpenRepository(member.path.clone()),
        },
    );
    let say = |key: &str| text.get(key).to_owned();
    let cell = |id: &'static str, said: String, width: f32| wide(Cut::new(id, said), Some(width));
    let instead = |said: &str, ink: Hsla| {
        let cell = cell("instead", said.to_owned(), columns.together());
        vec![cell.text_color(ink).into_any_element()]
    };
    let (cells, heard): (Vec<AnyElement>, String) = match summary {
        None => {
            let reading = say("workspace.reading");
            (instead(&reading, theme.muted), reading)
        }
        Some(Err(error)) => {
            let why = trouble(&error, text);
            (instead(&why, theme.danger), why)
        }
        Some(Ok(summary)) => {
            let (at, drifted) = (at(&summary, text), drift(&summary, text));
            let changed = match summary.changes {
                0 => say("workspace.clean"),
                count => text
                    .plural(count, "workspace.files.one", "workspace.files.other")
                    .replace("{count}", &count.to_string()),
            };
            let fetched = summary.fetched.map(|then| time_ago(then, text));
            let heard = [Some(at.clone()), Some(changed.clone()), drifted.clone()];
            let heard = heard.into_iter().flatten().collect::<Vec<_>>().join(", ");
            let branch = cell("branch", at, columns.branch)
                .when(!is_at_rest(&summary), |cell| cell.text_color(theme.warning));
            // The heading says of what.
            let count = summary.changes.to_string();
            let changed = cell("changes", count, CHANGES).text_color(match summary.changes {
                0 => theme.muted,
                _ => theme.warning,
            });
            let remote = match Drift::of(&summary) {
                Some(Drift::Apart { ahead, behind }) => {
                    wide(arrows(ahead, behind, theme), Some(REMOTE)).into_any_element()
                }
                drift => cell("remote", drifted.unwrap_or_default(), REMOTE)
                    .when(drift != Some(Drift::Unpublished), |cell| {
                        cell.text_color(theme.muted)
                    })
                    .into_any_element(),
            };
            let fetched = fetched.unwrap_or_else(|| say("workspace.not-known"));
            let fetched = cell("fetched", fetched, FETCHED).text_color(theme.muted);
            let mut cells = vec![branch.into_any_element(), changed.into_any_element()];
            cells.extend(columns.has_remote.then_some(remote));
            cells.extend(columns.has_fetched.then(|| fetched.into_any_element()));
            (cells, heard)
        }
    };
    let note = member.step.as_ref().and_then(|step| Note::of(step, state));
    let heard = match &note {
        Some(note) => format!("{name}, {heard}, {}", note.heard()),
        None => format!("{name}, {heard}"),
    };
    let line = div()
        .flex()
        .items_center()
        .gap_3()
        .h(px(38.))
        .child(match (&member.step, is_unread) {
            (Some(Step::UnderWay(_)), _) | (None, true) => motion::spinner(px(16.), theme.accent),
            _ => icon(Icon::Folder, px(16.), theme.muted),
        })
        .child(
            wide(div(), None)
                .debug_selector(|| format!("workspace-name-{index}"))
                .font_weight(FontWeight::MEDIUM)
                .child(Cut::new("name", name)),
        )
        .children(cells);
    div()
        .id(("workspace-member", index))
        .debug_selector(|| format!("workspace-member-{index}"))
        .role(Role::Button)
        .aria_label(heard)
        .tab_index(0)
        // As far in as the headings, which have neither its border nor the table's.
        .px(px(10.))
        .border_1()
        .border_color(gpui::transparent_black())
        // What the border of the table leaves of its own corners.
        .when(ends.is_first, |row| row.rounded_t(px(7.)))
        .when(ends.is_last, |row| row.rounded_b(px(7.)))
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .on_click(move |_, window, cx| go(window, cx))
        .child(line)
        .children(note.map(|note| {
            div()
                .debug_selector(|| format!("workspace-note-{index}"))
                // Below the name.
                .pl(px(28.))
                .mt(px(-6.))
                .pb_2()
                .text_xs()
                .child(note.drawn(cx))
        }))
}

/// `↑ 2  ↓ 1`, drawn.
fn arrows(ahead: usize, behind: usize, theme: Theme) -> Div {
    let one = |glyph: Icon, count: usize| {
        (count > 0).then(|| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(icon(glyph, px(12.), theme.accent))
                .child(count.to_string())
        })
    };
    div()
        .flex()
        .items_center()
        .gap_3()
        .children(one(Icon::ArrowUp, ahead))
        .children(one(Icon::ArrowDown, behind))
}

#[cfg(test)]
mod tests;
