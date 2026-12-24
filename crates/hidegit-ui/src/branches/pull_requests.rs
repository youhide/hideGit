//! The pull requests of the branch selector, and what can be done about them.

use std::fmt::Display;

use gpui::{ClipboardItem, SharedString};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::next::pull_request_to_open;
use hidegit_app::state::{
    App, OpenRepo, PrPanel, PrState, Prompt, PromptField, PromptKind, Selection,
};
use hidegit_forge::{MergeState, PrRole, PullRequest};

use super::Send;
use crate::icons::Icon;
use crate::menu::MenuItem;
use crate::picker::{Action, List, Mark, Row};
use crate::pull_request::{checks, merge, review};

/// The question a new pull request starts with. In a fork it can go to either of two
/// repositories, so there it says which.
pub fn new_pull_request(head: &str, base: &str, prs: &PrPanel, text: &Catalogue) -> Prompt {
    let into = prs.repo.as_ref().filter(|_| prs.fork().is_some());
    let title = match into {
        Some(repo) => {
            let names: &[(&str, &dyn Display)] =
                &[("head", &head), ("base", &base), ("repo", repo)];
            text.fill("suggest.pr.prompt.in", names)
        }
        None => text.fill("suggest.pr.prompt", &[("head", &head), ("base", &base)]),
    };
    let say = |key: &str| text.get(key).to_owned();
    Prompt {
        kind: PromptKind::NewPullRequest {
            head: head.to_owned(),
            base: base.to_owned(),
        },
        title,
        confirm_label: say("suggest.pr.confirm"),
        fields: vec![
            PromptField::new(say("suggest.pr.title"), ""),
            PromptField::new(say("suggest.pr.description"), ""),
        ],
    }
}

pub(super) fn list(repo: &OpenRepo, send: &Send, app: &App) -> List {
    let text = &app.text;
    let stale = match &repo.prs.state {
        // Above what was known before, which stays: a network that is down must
        // not read as every pull request having been closed.
        PrState::Stale(why) if !repo.prs.items.is_empty() => {
            Some(text.fill("pr.stale", &[("why", why)]))
        }
        _ => None,
    };
    // Whatever the list says, or there would be no way from where hideGit is not installed.
    let whose = repo.prs.fork().filter(|_| app.forge.is_connected());
    let whose = whose.map(|fork| {
        let other = send.to(fork.other());
        let other = Action::new(Icon::PullRequest, fork.offer(text), other);
        (fork.said(text), other)
    });
    let is_read = repo.prs.repo.is_some() && app.forge.is_connected() && !app.forge.no_keychain;
    let mut rows = Vec::new();
    for (role, group) in repo.prs.grouped() {
        let section = text.get(match role {
            PrRole::Author => "pr.yours",
            PrRole::Reviewer => "pr.to-review",
            PrRole::Assignee => "pr.assigned",
        });
        rows.extend(group.into_iter().map(|pr| row(pr, section, send, text)));
    }
    List::new(
        text.get("selector.pull-requests").to_owned(),
        why_none(repo, app),
        rows,
    )
    .waits(is_read && matches!(repo.prs.state, PrState::Idle | PrState::Loading))
    .whose(whose)
    .note(stale)
    .actions(actions(repo, send, app))
}

fn row(pr: &PullRequest, section: &str, send: &Send, text: &Catalogue) -> Row {
    let number = pr.number;
    let detail = if pr.draft {
        format!("{} · #{number}", text.get("pr.draft"))
    } else {
        format!("#{number}")
    };
    let mark = |(icon, tone, key): (Icon, _, &str)| Mark {
        icon,
        tone,
        label: SharedString::from(text.get(key).to_owned()),
    };
    // Only when it is known to. While GitHub is still working it out, a mark
    // would be a guess.
    let conflicts = (pr.merge == MergeState::Conflicting).then(|| {
        let (icon, tone, key) = merge(pr.merge);
        Mark {
            icon,
            tone,
            label: text.fill(key, &[("base", &pr.base)]).into(),
        }
    });
    let (open, copy) = (
        text.get("pr.open").to_owned(),
        text.get("pr.copy-link").to_owned(),
    );
    let (url, send_menu) = (pr.url.clone(), send.clone());
    Row::new(
        Icon::PullRequest,
        pr.title.clone(),
        send.to(RepoMessage::Selected(Selection::PullRequest(number))),
    )
    .marks([
        conflicts,
        review(pr.review).map(mark),
        checks(pr.checks).map(mark),
    ])
    .detail(detail)
    .section(section.to_owned())
    .menu(move |menu| {
        let url = url.clone();
        menu.item(
            MenuItem::new(
                open.clone(),
                send_menu.to(RepoMessage::PrOpenRequested(number)),
            )
            .icon(Icon::External),
        )
        .item(
            MenuItem::new(copy.clone(), move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            })
            .icon(Icon::Copy),
        )
    })
}

/// An empty list has six reasons, and they ask for different things of whoever
/// is reading.
fn why_none(repo: &OpenRepo, app: &App) -> String {
    let forge = &app.forge;
    let key = match &repo.prs.state {
        _ if repo.prs.repo.is_none() => "pr.none.no-forge",
        _ if forge.no_keychain => "pr.none.no-keychain",
        _ if !forge.is_connected() => "pr.none.signed-out",
        PrState::Idle | PrState::Loading => "pr.none.loading",
        PrState::Loaded => "pr.none",
        PrState::NotInstalled { .. } => "pr.none.not-installed",
        PrState::NotPermitted { said, .. } => {
            return app.text.fill("pr.none.not-permitted", &[("said", said)]);
        }
        PrState::Stale(_) => "pr.none.stale",
    };
    app.text.get(key).to_owned()
}

/// What to do next, which is a different thing for each of those reasons.
fn actions(repo: &OpenRepo, send: &Send, app: &App) -> Vec<Action> {
    let text = &app.text;
    let say = |key: &str| text.get(key).to_owned();
    if repo.prs.repo.is_none() || app.forge.no_keychain {
        return Vec::new();
    }
    let Some(identity) = &app.forge.identity else {
        let sign_in = send.app(Message::ConnectRequested);
        return vec![Action::new(Icon::Person, say("pr.sign-in"), sign_in)];
    };
    let mut actions = Vec::new();
    if let PrState::NotInstalled { install_url } = &repo.prs.state {
        let install = send.app(Message::OpenUrl(install_url.clone()));
        actions.push(Action::new(Icon::External, say("pr.install"), install));
    } else if let PrState::NotPermitted { settings_url, .. } = &repo.prs.state {
        let settings = send.app(Message::OpenUrl(settings_url.clone()));
        actions.push(Action::new(Icon::External, say("pr.settings"), settings));
    }
    // Where hideGit may not read them it opens one in the browser.
    let is_installed = !matches!(repo.prs.state, PrState::NotInstalled { .. });
    if is_installed && let Some((head, base)) = pull_request_to_open(repo) {
        let new = send.prompt(new_pull_request(&head, &base, &repo.prs, text));
        actions.push(Action::new(Icon::Plus, say("pr.new"), new));
    }
    let refresh = send.to(RepoMessage::PrsRefreshRequested);
    let mut refresh = Action::new(Icon::Refresh, say("pr.refresh"), refresh).stays();
    refresh = refresh.busy(!repo.prs.asked.is_empty());
    if !actions.is_empty() {
        refresh = refresh.small();
    }
    actions.push(refresh);
    let who = text.fill("pr.sign-out", &[("login", &identity.login)]);
    let account = send.app(Message::ConnectRequested);
    actions.push(Action::new(Icon::Person, who, account).small());
    actions
}
