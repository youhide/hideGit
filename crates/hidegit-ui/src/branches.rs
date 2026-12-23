//! What the branch selector holds: branches, pull requests, tags, stashes,
//! remotes, and the worktrees and submodules of a repository that has any.
//!
//! An action Git would refuse is absent, or disabled with the reason beside it.

use std::fmt::Display;

use gpui::{Entity, Window};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{App, OpenRepo, Prompt, PromptField, PromptKind, Selection};
use hidegit_core::model::{
    Branch, Divergence, Head, Remote, StashEntry, Submodule, SubmoduleState, Tag, Worktree,
};
use hidegit_core::ops::{CheckoutTarget, StartPoint, StashOp};
use hidegit_core::redact::without_passwords;

use crate::icons::Icon;
use crate::menu::{Menu, MenuItem};
use crate::model::Model;
use crate::picker::{Action, List, Row};

mod prompts;
mod pull_requests;

pub use prompts::{add_remote, new_branch, stash as new_stash};
pub use pull_requests::new_pull_request;

/// Which list is which, for whoever opens the selector on one of them.
pub const PULL_REQUESTS: usize = 1;

/// Sends a message about one repository.
#[derive(Clone)]
struct Send {
    model: Entity<Model>,
    index: usize,
}

impl Send {
    fn to(&self, message: RepoMessage) -> impl Fn(&mut Window, &mut gpui::App) + 'static + use<> {
        self.app(Message::Repo(self.index, message))
    }

    fn app(&self, message: Message) -> impl Fn(&mut Window, &mut gpui::App) + 'static + use<> {
        let model = self.model.clone();
        move |window, cx| {
            let message = message.clone();
            model.update(cx, |model, cx| model.send(message, window, cx));
        }
    }

    fn prompt(&self, prompt: Prompt) -> impl Fn(&mut Window, &mut gpui::App) + 'static + use<> {
        self.app(Message::PromptRequested(Box::new(prompt)))
    }
}

/// Every list of the repository at `index`.
pub fn lists(model: &Entity<Model>, index: usize, repo: &OpenRepo, app: &App) -> Vec<List> {
    let text = &app.text;
    let send = Send {
        model: model.clone(),
        index,
    };
    let list = |title, empty, rows| {
        List::new(text.get(title).to_owned(), text.get(empty).to_owned(), rows)
    };

    let mut branches: Vec<Row> = repo
        .refs
        .locals
        .iter()
        .map(|branch| local(branch, repo, &send, text))
        .collect();
    branches.extend(remote(repo, &send, text));

    let mut lists = vec![
        list("selector.branches", "selector.branches.empty", branches)
            .note((!repo.can_switch_branches()).then(|| text.get("selector.busy").to_owned()))
            .actions(vec![Action::new(
                Icon::Plus,
                text.get("branch.new").to_owned(),
                send.prompt(new_branch(StartPoint::Head, text)),
            )]),
        pull_requests::list(repo, &send, app),
        list(
            "selector.tags",
            "selector.tags.empty",
            repo.refs
                .tags
                .iter()
                .map(|t| tag(t, repo, &send, text))
                .collect(),
        )
        .actions(new_tags(repo, &send, text)),
        list(
            "selector.stashes",
            "selector.stashes.empty",
            repo.stashes
                .iter()
                .map(|entry| stash(entry, &send, text))
                .collect(),
        )
        .actions(new_stashes(repo, &send, text)),
        list(
            "selector.remotes",
            "selector.remotes.empty",
            repo.remotes_with_branches()
                .into_iter()
                .map(|(remote, branches)| a_remote(remote, branches.is_empty(), &send, text))
                .collect(),
        )
        .actions(vec![Action::new(
            Icon::Plus,
            text.get("remote.add").to_owned(),
            send.prompt(add_remote(text)),
        )]),
    ];
    // Every repository has one worktree, the one on screen. A second is the fact
    // worth a list.
    if repo.worktrees.len() > 1 {
        lists.push(list(
            "selector.worktrees",
            "selector.worktrees.empty",
            repo.worktrees
                .iter()
                .map(|w| worktree(w, &send, text))
                .collect(),
        ));
    }
    if !repo.submodules.is_empty() {
        lists.push(list(
            "selector.submodules",
            "selector.submodules.empty",
            repo.submodules
                .iter()
                .map(|s| submodule(s, &send, text))
                .collect(),
        ));
    }
    lists
}

/// How far a branch is from its upstream, or nothing when it is level or tracks
/// none. A pair of zeroes would claim an upstream that may not exist.
fn drift(divergence: Option<Divergence>) -> Option<String> {
    let Divergence { ahead, behind } = divergence?;
    let parts: Vec<String> = [("↑", ahead), ("↓", behind)]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(arrow, count)| format!("{arrow}{count}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Whether another worktree has this branch checked out, which makes Git refuse
/// to check it out here.
fn held_elsewhere(worktrees: &[Worktree], full: &str) -> bool {
    worktrees.iter().any(|worktree| {
        !worktree.is_current
            && matches!(&worktree.head, Some(Head::Branch { name, .. }) if name.full == full)
    })
}

fn local(branch: &Branch, repo: &OpenRepo, send: &Send, text: &Catalogue) -> Row {
    let name = branch.name.short.clone();
    let head = match &repo.head {
        Head::Branch { name, .. } => Some(name),
        _ => None,
    };
    let is_head = head.is_some_and(|head| head.full == branch.name.full);
    let held = held_elsewhere(&repo.worktrees, &branch.name.full);
    let free = repo.can_switch_branches();
    let can_checkout = !is_head && !held && free;

    let mut row = Row::new(
        Icon::Branch,
        name.clone(),
        send.to(RepoMessage::CheckoutRequested(CheckoutTarget::Branch(
            name.clone(),
        ))),
    )
    .section(text.get("selector.local").to_owned())
    .current(is_head)
    .disabled(!can_checkout);
    if held {
        row = row.detail(text.get("branch.held").to_owned());
    } else if let Some(drift) = drift(repo.divergence_of(&branch.name.full)) {
        row = row.detail(drift);
    }

    let head = head.filter(|_| !is_head && free).map(|h| h.short.clone());
    let can_delete = !is_head && repo.refs.locals.len() > 1;
    let (send, text, full) = (send.clone(), text.clone(), branch.name.full.clone());
    let show = send.to(RepoMessage::Selected(Selection::Commit(branch.target)));
    let show = std::rc::Rc::new(show);
    row.menu(move |mut menu: Menu| {
        let say = |key: &str| text.get(key).to_owned();
        let show = show.clone();
        menu = menu.item(
            MenuItem::new(say("branch.show"), move |window, cx| show(window, cx))
                .icon(Icon::Commit),
        );
        if can_checkout {
            menu = menu.item(
                MenuItem::new(
                    say("branch.worktree"),
                    send.to(RepoMessage::WorktreeDestinationRequested(name.clone())),
                )
                .icon(Icon::Folder),
            );
        }
        menu = menu
            .separator()
            .item(
                MenuItem::new(
                    say("branch.new-from-here"),
                    send.prompt(new_branch(StartPoint::Ref(full.clone()), &text)),
                )
                .icon(Icon::Plus),
            )
            .item(
                MenuItem::new(
                    say("branch.rename"),
                    send.prompt(Prompt {
                        kind: PromptKind::RenameBranch { from: name.clone() },
                        title: text.fill("branch.rename.title", &[("branch", &name)]),
                        confirm_label: say("branch.rename.confirm"),
                        fields: vec![PromptField::prefilled(
                            say("branch.rename.name"),
                            name.clone(),
                        )],
                    }),
                )
                .icon(Icon::Editor),
            );

        // Both name the two branches: "merge" alone leaves the direction to be
        // guessed. The three rebases are three entries, because which one runs
        // must not depend on a switch nobody noticed.
        if let Some(head) = &head {
            let both: [(&str, &dyn Display); 2] = [("branch", &name), ("head", &head)];
            let rebase = |autosquash| {
                send.to(RepoMessage::RebaseRequested {
                    onto: name.clone(),
                    autosquash,
                })
            };
            menu = menu
                .separator()
                .item(
                    MenuItem::new(
                        text.fill("branch.merge", &both),
                        send.to(RepoMessage::MergeRequested(name.clone())),
                    )
                    .icon(Icon::Merge),
                )
                .item(MenuItem::new(
                    text.fill("branch.rebase", &both),
                    rebase(false),
                ))
                .item(MenuItem::new(
                    text.fill("branch.rebase.fixups", &both),
                    rebase(true),
                ))
                .item(MenuItem::new(
                    text.fill("branch.rebase.interactive", &both),
                    send.to(RepoMessage::RebasePlanRequested(name.clone())),
                ));
        }
        if can_delete {
            menu = menu.separator().item(
                MenuItem::new(
                    say("branch.delete"),
                    send.to(RepoMessage::BranchDeleteRequested { name: name.clone() }),
                )
                .icon(Icon::Trash)
                .danger(),
            );
        }
        menu
    })
}

/// The branches only the remotes have. One a local branch already tracks is the
/// same line of work, and is in the list above.
fn remote(repo: &OpenRepo, send: &Send, text: &Catalogue) -> Vec<Row> {
    let tracked: Vec<&str> = repo
        .refs
        .locals
        .iter()
        .filter_map(|branch| branch.upstream.as_deref())
        .collect();
    let free = repo.can_switch_branches();
    let mut rows = Vec::new();
    for (remote, branches) in repo.remotes_with_branches() {
        for branch in branches {
            if tracked.contains(&branch.name.full.as_str()) {
                continue;
            }
            let short = branch.name.short.clone();
            // Past the remote's own name, because a branch may contain slashes.
            let local = short
                .strip_prefix(&format!("{}/", remote.name))
                .unwrap_or(&short)
                .to_owned();
            let show = text.get("branch.show").to_owned();
            let (send, target) = (send.clone(), branch.target);
            rows.push(
                Row::new(
                    Icon::Remote,
                    local.clone(),
                    send.to(RepoMessage::CheckoutRequested(
                        CheckoutTarget::TrackRemote {
                            remote_ref: short,
                            local,
                        },
                    )),
                )
                .section(remote.name.clone())
                .disabled(!free)
                .menu(move |menu| {
                    menu.item(
                        MenuItem::new(
                            show.clone(),
                            send.to(RepoMessage::Selected(Selection::Commit(target))),
                        )
                        .icon(Icon::Commit),
                    )
                }),
            );
        }
    }
    rows
}

fn tag(tag: &Tag, repo: &OpenRepo, send: &Send, text: &Catalogue) -> Row {
    let name = tag.name.short.clone();
    let (target, full) = (tag.target, tag.name.full.clone());
    let remote = repo.default_remote();
    let free = repo.can_switch_branches();
    let row = Row::new(
        Icon::Tag,
        name.clone(),
        send.to(RepoMessage::Selected(Selection::Commit(target))),
    );
    let (send, text) = (send.clone(), text.clone());
    row.menu(move |mut menu: Menu| {
        let say = |key: &str| text.get(key).to_owned();
        menu = menu
            .item(
                MenuItem::new(
                    say("tag.checkout"),
                    send.to(RepoMessage::CheckoutRequested(CheckoutTarget::Commit(
                        target,
                    ))),
                )
                .off((!free).then(|| say("menu.why.in-progress"))),
            )
            .item(
                MenuItem::new(
                    say("branch.new-from-here"),
                    send.prompt(new_branch(StartPoint::Ref(full.clone()), &text)),
                )
                .icon(Icon::Plus),
            );
        if let Some(remote) = &remote {
            menu = menu.item(
                MenuItem::new(
                    text.fill("tag.push", &[("remote", remote)]),
                    send.to(RepoMessage::TagPushRequested {
                        remote: remote.clone(),
                        name: name.clone(),
                    }),
                )
                .icon(Icon::ArrowUp),
            );
        }
        menu.separator().item(
            MenuItem::new(
                say("tag.delete"),
                send.to(RepoMessage::TagDeleteRequested(name.clone())),
            )
            .icon(Icon::Trash)
            .danger(),
        )
    })
}

/// A tag is made at a commit, so there is none to make before the first one.
fn new_tags(repo: &OpenRepo, send: &Send, text: &Catalogue) -> Vec<Action> {
    if matches!(repo.head, Head::Unborn { .. }) {
        return Vec::new();
    }
    [(false, "tag.new"), (true, "tag.new.annotated")]
        .map(|(annotated, key)| {
            let prompt = prompts::new_tag(StartPoint::Head, annotated, text);
            Action::new(Icon::Tag, text.get(key).to_owned(), send.prompt(prompt))
        })
        .into()
}

/// The ways to stash that would take something, for the state the files are in.
///
/// Nothing with no commit to make a stash on, and nothing while files are in
/// conflict: Git refuses both.
pub fn stashes_to_make(repo: &OpenRepo) -> Vec<(bool, &'static str)> {
    let status = &repo.status;
    if matches!(repo.head, Head::Unborn { .. }) || !status.conflicted.is_empty() {
        return Vec::new();
    }
    let mut ways = Vec::new();
    if !status.staged.is_empty() || !status.unstaged.is_empty() {
        ways.push((false, "stash.new"));
    }
    if !status.untracked.is_empty() {
        ways.push((true, "stash.new.untracked"));
    }
    ways
}

fn new_stashes(repo: &OpenRepo, send: &Send, text: &Catalogue) -> Vec<Action> {
    let action = |(untracked, key): (bool, &str)| {
        let prompt = new_stash(untracked, text);
        Action::new(Icon::Stash, text.get(key).to_owned(), send.prompt(prompt))
    };
    stashes_to_make(repo).into_iter().map(action).collect()
}

/// Choosing a remote changes its URL, which is what it is made of. `unseen` is
/// one that no branch has come from.
fn a_remote(remote: &Remote, unseen: bool, send: &Send, text: &Catalogue) -> Row {
    let edit = prompts::edit_remote(remote, text);
    let mut detail = without_passwords(&remote.fetch_url).into_owned();
    // A push that goes somewhere else is what has to be found here.
    if let Some(push) = &remote.push_url {
        detail = format!("push: {} · {detail}", without_passwords(push));
    }
    if unseen {
        detail = format!("{} · {detail}", text.get("remote.not-fetched"));
    }
    let row = Row::new(Icon::Remote, remote.name.clone(), send.prompt(edit.clone())).detail(detail);
    let (send, text, name) = (send.clone(), text.clone(), remote.name.clone());
    row.menu(move |menu| {
        let say = |key: &str| text.get(key).to_owned();
        menu.item(
            MenuItem::new(say("command.fetch"), send.to(RepoMessage::FetchRequested))
                .icon(Icon::Refresh),
        )
        .item(MenuItem::new(say("remote.edit"), send.prompt(edit.clone())).icon(Icon::Editor))
        .separator()
        .item(
            MenuItem::new(
                say("remote.remove"),
                send.to(RepoMessage::RemoteRemoveRequested(name.clone())),
            )
            .icon(Icon::Trash)
            .danger(),
        )
    })
}

fn stash(entry: &StashEntry, send: &Send, text: &Catalogue) -> Row {
    let (at, id) = (entry.index, entry.id);
    let mut row = Row::new(
        Icon::Stash,
        entry.message.clone(),
        send.to(RepoMessage::Selected(Selection::Stash(at))),
    );
    if let Some(branch) = &entry.branch {
        row = row.detail(branch.clone());
    }
    let (send, text) = (send.clone(), text.clone());
    // Apply first: it is the one that can be taken back.
    row.menu(move |menu| {
        let say = |key: &str| text.get(key).to_owned();
        menu.item(MenuItem::new(
            say("stash.apply"),
            send.to(RepoMessage::StashRequested(StashOp::Apply(id))),
        ))
        .item(MenuItem::new(
            say("stash.pop"),
            send.to(RepoMessage::StashRequested(StashOp::Pop(id))),
        ))
        .separator()
        .item(
            MenuItem::new(
                say("stash.drop"),
                send.to(RepoMessage::StashDropRequested(at)),
            )
            .icon(Icon::Trash)
            .danger(),
        )
    })
}

fn worktree(worktree: &Worktree, send: &Send, text: &Catalogue) -> Row {
    let path = worktree.path.clone();
    let mut row = Row::new(
        Icon::Folder,
        path.display().to_string(),
        send.app(Message::OpenRepository(path.clone())),
    )
    .current(worktree.is_current)
    .disabled(worktree.is_current || worktree.prunable);
    if worktree.prunable {
        row = row.detail(text.get("worktree.gone").to_owned());
    } else if let Some(Head::Branch { name, .. }) = &worktree.head {
        row = row.detail(name.short.clone());
    }
    if worktree.is_main || worktree.is_current || worktree.locked.is_some() {
        return row;
    }

    let (send, prunable) = (send.clone(), worktree.prunable);
    let prune = text.get("worktree.prune").to_owned();
    let remove = text.get("worktree.remove").to_owned();
    row.menu(move |menu| {
        menu.item(if prunable {
            MenuItem::new(prune.clone(), send.to(RepoMessage::WorktreePruneRequested))
        } else {
            MenuItem::new(
                remove.clone(),
                send.to(RepoMessage::WorktreeRemoveRequested { path: path.clone() }),
            )
            .icon(Icon::Trash)
            .danger()
        })
    })
}

/// Choosing a submodule does the one thing that can be done to it, when there is
/// one: it is a pointer to another repository, not a place in this one.
fn submodule(submodule: &Submodule, send: &Send, text: &Catalogue) -> Row {
    let (state, init) = match submodule.state() {
        SubmoduleState::Current => (None, false),
        SubmoduleState::Uninitialised => (Some("submodule.set-up"), true),
        SubmoduleState::Moved => (Some("submodule.return"), false),
    };
    let row = Row::new(
        Icon::Folder,
        submodule.path.display().to_string(),
        send.to(RepoMessage::SubmoduleUpdateRequested {
            path: submodule.path.clone(),
            init,
        }),
    )
    .disabled(state.is_none());
    match state {
        Some(key) => row.detail(text.get(key).to_owned()),
        None => row,
    }
}

#[cfg(test)]
mod tests;
