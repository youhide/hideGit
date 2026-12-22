//! A workspace at a glance: a row for each repository in it, and what there is to do
//! in all of them.

use gpui::{App, Div, Entity, FontWeight, IntoElement, Role, SharedString, div, prelude::*, px};
use hidegit_app::format::relative_time;
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{ErrorKind, Message, UiError};
use hidegit_app::state::{App as State, head_label};
use hidegit_app::workspaces::{Drift, Member, Totals, Workspace, is_at_rest};
use hidegit_core::model::MemberSummary;

use crate::bar::{branch_caption, sends};
use crate::components::{Reads as _, Tone};
use crate::icons::{Icon, icon};
use crate::model::Model;
use crate::picker::Mark;
use crate::theme::{ActiveTheme, Theme};

/// How wide each column is, but for the name, which takes the rest.
const BRANCH: f32 = 168.;
const CHANGES: f32 = 84.;
const REMOTE: f32 = 112.;
const FETCHED: f32 = 80.;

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

/// What is above the rows: `3 repositories · 1 with changes · 2 to push`.
fn line(state: &State, workspace: &Workspace) -> String {
    let text = &state.text;
    let totals = Totals::of(state, workspace);
    let count = workspace.members.len();
    let many = text.plural(
        count,
        "workspace.repositories.one",
        "workspace.repositories.other",
    );
    let mut said = vec![many.replace("{count}", &count.to_string())];
    for (key, count) in [
        ("workspace.changed", totals.changed),
        ("workspace.to-push", totals.to_push),
        ("workspace.to-pull", totals.to_pull),
    ] {
        if count > 0 {
            said.push(text.fill(key, &[("count", &count)]));
        }
    }
    if said.len() == 1 && totals.unread == 0 {
        said.push(text.get("workspace.quiet").to_owned());
    }
    said.join(" · ")
}

pub(crate) fn overview(
    model: &Entity<Model>,
    workspace: &Workspace,
    state: &State,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let text = &state.text;
    let head = |width: Option<f32>, key: &str| {
        column(width).child(SharedString::from(text.get(key).to_owned()))
    };
    let rows = workspace.members.iter().enumerate().map(|(index, member)| {
        let name = workspace.name_of(&member.path);
        row(model, index, member, name, state, theme)
    });
    div()
        .id("workspace")
        .debug_selector(|| "workspace".into())
        .flex()
        .flex_col()
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .reads("workspace-name", workspace.name()),
        )
        .child(
            div()
                .pb_3()
                .text_color(theme.muted)
                .reads("workspace-totals", line(state, workspace)),
        )
        .child(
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
                .child(head(Some(BRANCH), "workspace.column.branch"))
                .child(head(Some(CHANGES), "workspace.column.changes"))
                .child(head(Some(REMOTE), "workspace.column.remote"))
                .child(head(Some(FETCHED), "workspace.column.fetched")),
        )
        .child(
            div()
                .mb_2()
                .flex()
                .flex_col()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .overflow_hidden()
                .children(rows),
        )
}

/// One of a row. Without a width it takes what the others leave.
fn column(width: Option<f32>) -> Div {
    match width {
        Some(width) => div().flex_none().w(px(width)).truncate(),
        None => div().flex_1().min_w_0().truncate(),
    }
}

fn row(
    model: &Entity<Model>,
    index: usize,
    member: &Member,
    name: String,
    state: &State,
    theme: Theme,
) -> impl IntoElement + use<> {
    let text = &state.text;
    let summary = state.summary_of(member);
    let open = state.repos.iter().position(|repo| repo.path == member.path);
    let go = sends(
        model,
        match open {
            Some(index) => Message::RepositorySelected(index),
            None => Message::OpenRepository(member.path.clone()),
        },
    );
    let say = |key: &str| text.get(key).to_owned();
    let (cells, heard): (Vec<Div>, String) = match summary {
        None => {
            let reading = say("workspace.reading");
            let cell = column(Some(BRANCH + CHANGES + REMOTE + FETCHED + 36.));
            (
                vec![cell.text_color(theme.muted).child(reading.clone())],
                reading,
            )
        }
        Some(Err(error)) => {
            let cell = column(Some(BRANCH + CHANGES + REMOTE + FETCHED + 36.));
            let why = trouble(&error, text);
            (vec![cell.text_color(theme.danger).child(why.clone())], why)
        }
        Some(Ok(summary)) => {
            let (at, drifted) = (at(&summary, text), drift(&summary, text));
            let changed = match summary.changes {
                0 => say("workspace.clean"),
                count => text
                    .plural(count, "workspace.files.one", "workspace.files.other")
                    .replace("{count}", &count.to_string()),
            };
            let fetched = summary.fetched.map(|then| relative_time(then, text));
            let quiet = |cell: Div, is_quiet: bool| {
                cell.when(is_quiet, |cell| cell.text_color(theme.muted))
            };
            let heard = [Some(at.clone()), Some(changed.clone()), drifted.clone()];
            let heard = heard.into_iter().flatten().collect::<Vec<_>>().join(", ");
            let is_apart = matches!(
                Drift::of(&summary),
                Some(Drift::Apart { .. } | Drift::Unpublished)
            );
            let remote = column(Some(REMOTE));
            let remote = match Drift::of(&summary) {
                Some(Drift::Apart { ahead, behind }) => remote.child(arrows(ahead, behind, theme)),
                _ => remote.children(drifted),
            };
            let cells = vec![
                quiet(column(Some(BRANCH)), false)
                    .when(!is_at_rest(&summary), |cell| cell.text_color(theme.warning))
                    .child(at),
                quiet(column(Some(CHANGES)), summary.changes == 0)
                    .when(summary.changes > 0, |cell| cell.text_color(theme.warning))
                    .child(changed),
                quiet(remote, !is_apart),
                quiet(column(Some(FETCHED)), true)
                    .child(fetched.unwrap_or_else(|| say("workspace.not-known"))),
            ];
            (cells, heard)
        }
    };
    let row = div()
        .id(("workspace-member", index))
        .debug_selector(|| format!("workspace-member-{index}"))
        .role(Role::Button)
        .aria_label(format!("{name}, {heard}"))
        .tab_index(0)
        .flex()
        .items_center()
        .gap_3()
        .h(px(40.))
        // As far in as the headings, whose line has no border.
        .px(px(11.))
        .border_1()
        .border_color(gpui::transparent_black())
        .rounded_lg()
        .focus_visible(move |style| style.border_color(theme.accent))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover))
        .on_click(move |_, window, cx| go(window, cx))
        .child(icon(Icon::Folder, px(16.), theme.muted))
        .child(column(None).font_weight(FontWeight::MEDIUM).child(name))
        .children(cells);
    div()
        .when(index > 0, |line| {
            line.border_t_1().border_color(theme.border)
        })
        .child(row)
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
