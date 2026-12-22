//! What the branch selector holds: branches, pull requests, tags, stashes, and
//! the worktrees and submodules of a repository that has any.
//!
//! An action Git would refuse is absent, or disabled with the reason beside it.

use std::fmt::Display;

use gpui::{App, Entity, Window};
use hidegit_app::i18n::Catalogue;
use hidegit_app::message::{Message, RepoMessage};
use hidegit_app::state::{OpenRepo, PrState, Prompt, PromptField, PromptKind, Selection};
use hidegit_core::model::{
    Branch, Divergence, Head, StashEntry, Submodule, SubmoduleState, Tag, Worktree,
};
use hidegit_core::ops::{CheckoutTarget, StartPoint, StashOp};
use hidegit_forge::PrRole;

use crate::icons::Icon;
use crate::menu::{Menu, MenuItem};
use crate::model::Model;
use crate::picker::{List, Row};

/// Which list is which, for whoever opens the selector on one of them.
pub const PULL_REQUESTS: usize = 1;

/// Sends a message about one repository.
#[derive(Clone)]
struct Send {
    model: Entity<Model>,
    index: usize,
}

impl Send {
    fn to(&self, message: RepoMessage) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        self.app(Message::Repo(self.index, message))
    }

    fn app(&self, message: Message) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        let model = self.model.clone();
        move |window, cx| {
            let message = message.clone();
            model.update(cx, |model, cx| model.send(message, window, cx));
        }
    }

    fn prompt(&self, prompt: Prompt) -> impl Fn(&mut Window, &mut App) + 'static + use<> {
        self.app(Message::PromptRequested(Box::new(prompt)))
    }
}

/// Every list of the repository at `index`.
pub fn lists(model: &Entity<Model>, index: usize, repo: &OpenRepo, text: &Catalogue) -> Vec<List> {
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
        list("selector.branches", "selector.branches.empty", branches),
        List::new(
            text.get("selector.pull-requests").to_owned(),
            why_no_pull_requests(&repo.prs.state, repo.prs.repo.is_some(), text),
            pull_requests(repo, &send, text),
        ),
        list(
            "selector.tags",
            "selector.tags.empty",
            repo.refs
                .tags
                .iter()
                .map(|t| tag(t, repo, &send, text))
                .collect(),
        ),
        list(
            "selector.stashes",
            "selector.stashes.empty",
            repo.stashes
                .iter()
                .map(|entry| stash(entry, &send, text))
                .collect(),
        ),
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

/// The prompt for a new branch, checked out once it is made.
pub fn new_branch(from: StartPoint, text: &Catalogue) -> Prompt {
    let place = match &from {
        StartPoint::Head => text.get("branch.new.current-commit").to_owned(),
        StartPoint::Commit(id) => id.short(7),
        StartPoint::Ref(name) => name
            .trim_start_matches("refs/heads/")
            .trim_start_matches("refs/tags/")
            .to_owned(),
    };
    Prompt {
        kind: PromptKind::NewBranch {
            from,
            checkout: true,
        },
        title: text.get("branch.new").to_owned(),
        confirm_label: text.get("branch.new.confirm").to_owned(),
        fields: vec![PromptField::new(
            text.fill("branch.new.name", &[("place", &place)]),
            "feat/something",
        )],
    }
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

fn pull_requests(repo: &OpenRepo, send: &Send, text: &Catalogue) -> Vec<Row> {
    let mut rows = Vec::new();
    for (role, group) in repo.prs.grouped() {
        let section = text.get(match role {
            PrRole::Author => "pr.yours",
            PrRole::Reviewer => "pr.to-review",
            PrRole::Assignee => "pr.assigned",
        });
        for pr in group {
            rows.push(
                Row::new(
                    Icon::PullRequest,
                    pr.title.clone(),
                    send.to(RepoMessage::Selected(Selection::PullRequest(pr.number))),
                )
                .detail(format!("#{}", pr.number))
                .section(section.to_owned()),
            );
        }
    }
    rows
}

/// An empty list of pull requests has five reasons, and they ask for different
/// things of whoever is reading.
fn why_no_pull_requests(state: &PrState, on_a_forge: bool, text: &Catalogue) -> String {
    let key = match state {
        _ if !on_a_forge => "pr.none.no-forge",
        PrState::Idle => "pr.none.signed-out",
        PrState::Loading => "pr.none.loading",
        PrState::Loaded => "pr.none",
        PrState::NotInstalled { .. } => "pr.none.not-installed",
        PrState::Stale(_) => "pr.none.stale",
    };
    text.get(key).to_owned()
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
                .disabled(!free),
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

fn stash(entry: &StashEntry, send: &Send, text: &Catalogue) -> Row {
    let at = entry.index;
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
            send.to(RepoMessage::StashRequested(StashOp::Apply(at))),
        ))
        .item(MenuItem::new(
            say("stash.pop"),
            send.to(RepoMessage::StashRequested(StashOp::Pop(at))),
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
