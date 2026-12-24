//! What is asked before something is done, and in which words.

use std::fmt::Display;
use std::path::PathBuf;

use hidegit_core::model::{Discarded, Fates, ObjectId};
use hidegit_core::ops::{CheckoutTarget, PullOpts, Reconcile, ResetMode, StartPoint, StashOp};

use super::Hidegit;
use crate::changes::is_folder;
use crate::i18n::Catalogue;
use crate::message::{Message, RepoMessage};
use crate::state::{ActionSheet, Confirmation, OpenRepo, Prompt, PromptKind};

impl Hidegit {
    /// Turns a prompt's kind and its typed values into the message that acts.
    ///
    /// This is what `Confirmation` cannot do: its action is a fixed `Message`, and
    /// an action that depends on what was typed has to be built after the typing.
    ///
    /// Every kind but two is about the active repository — a prompt is modal, so
    /// nothing can change which one that is while it is up. Cloning *creates* a
    /// repository, and stashing may be accepted with nothing typed, so both are
    /// resolved before the rest.
    pub(super) fn prompt_action(&self, prompt: &Prompt) -> Option<Message> {
        // Handled first: there need not be a repository open to clone one.
        if let PromptKind::Clone = &prompt.kind {
            return Some(Message::CloneRequested(prompt.first()?.to_owned()));
        }

        let index = self.app.active?;

        // Handled before the rest for the opposite reason: an empty message means
        // "let Git write its own `WIP on …`", so this kind must not require one.
        if let PromptKind::StashPush { include_untracked } = &prompt.kind {
            return Some(Message::Repo(
                index,
                RepoMessage::StashRequested(StashOp::Push {
                    message: prompt.first().map(str::to_owned),
                    include_untracked: *include_untracked,
                }),
            ));
        }

        let value = prompt.first()?.to_owned();

        let message = match &prompt.kind {
            PromptKind::NewBranch { from, checkout } => {
                if *checkout {
                    // One command rather than create-then-switch: `git switch
                    // --create` is atomic, and two writes would show an
                    // intermediate state and could half-fail.
                    RepoMessage::CheckoutRequested(CheckoutTarget::NewBranch {
                        name: value,
                        from: from.clone(),
                    })
                } else {
                    RepoMessage::BranchCreateRequested {
                        name: value,
                        from: from.clone(),
                    }
                }
            }
            PromptKind::RenameBranch { from } => {
                // Renaming to the name it already has is not a failure to report,
                // it is nothing to do.
                if value == *from {
                    return None;
                }
                RepoMessage::BranchRenameRequested {
                    from: from.clone(),
                    to: value,
                }
            }
            PromptKind::NewTag { at, annotated } => RepoMessage::TagCreateRequested {
                name: value,
                at: at.clone(),
                // A second field only exists on an annotated tag, and an empty
                // message there means the user changed their mind about annotating
                // rather than that they want an empty annotation.
                message: if *annotated {
                    prompt.field(1).map(str::to_owned)
                } else {
                    None
                },
            },
            PromptKind::AddRemote => RepoMessage::RemoteAddRequested {
                name: value,
                url: prompt.field(1)?.to_owned(),
            },
            PromptKind::EditRemote { name } => RepoMessage::RemoteUrlChangeRequested {
                name: name.clone(),
                url: value,
            },
            // A pull request from the branch you are standing on. Offered
            // only when there is one to open it from, so the head is known by
            // the time the prompt exists.
            PromptKind::NewPullRequest { head, base } => RepoMessage::PrCreateRequested {
                head: head.clone(),
                base: base.clone(),
                title: value,
                body: prompt.field(1).unwrap_or_default().to_owned(),
            },
            // All resolved above, before a repository or a value was required.
            PromptKind::StashPush { .. } | PromptKind::Clone => return None,
        };

        Some(Message::Repo(index, message))
    }
}

/// Runs a repository write off the UI thread.
///
/// Every write reports the same way: nothing on success, because the refresh
/// that follows says more than a toast could, and the error verbatim on
/// failure — Git's own stderr is better than any paraphrase of it.
/// What can be done to one commit.
///
/// Built here rather than in the detail widget because a sheet is an
/// application-level [`Message`] and the detail pane speaks [`RepoMessage`].
pub(super) fn commit_sheet(index: usize, id: ObjectId, text: &Catalogue) -> ActionSheet {
    let short = id.short(7);
    let branch = Prompt::new_branch(StartPoint::Commit(id), text);
    ActionSheet::new(short.clone())
        .item(
            text.get("sheet.commit.branch"),
            Message::PromptRequested(Box::new(branch)),
        )
        .item(
            text.get("sheet.commit.cherry-pick"),
            Message::Repo(index, RepoMessage::CherryPickRequested(id)),
        )
        .item(
            text.get("sheet.commit.revert"),
            Message::Repo(index, RepoMessage::RevertRequested(id)),
        )
        // The three resets are spelled out rather than hidden behind one
        // "Reset" with a mode picker: the difference between them is the
        // difference between keeping your work and losing it.
        .item(
            text.fill("sheet.commit.reset-soft", &[("commit", &short)]),
            Message::Repo(
                index,
                RepoMessage::ResetRequested {
                    to: id,
                    mode: ResetMode::Soft,
                },
            ),
        )
        .item(
            text.fill("sheet.commit.reset-mixed", &[("commit", &short)]),
            Message::Repo(
                index,
                RepoMessage::ResetRequested {
                    to: id,
                    mode: ResetMode::Mixed,
                },
            ),
        )
        .destructive(
            text.fill("sheet.commit.reset-hard", &[("commit", &short)]),
            Message::Repo(
                index,
                RepoMessage::ResetRequested {
                    to: id,
                    mode: ResetMode::Hard,
                },
            ),
        )
}

/// Merge or rebase, for a pull that finds commits on both sides and nothing in the
/// configuration about what to do then.
pub(super) fn ask_how_to_pull(
    repo: &OpenRepo,
    index: usize,
    opts: &PullOpts,
    text: &Catalogue,
) -> ActionSheet {
    let branch = repo.head_label(text);
    let other = repo.upstream_label();
    let what: [(&str, &dyn Display); 2] = [("branch", &branch), ("other", &other)];
    let pull = |how| {
        let opts = PullOpts {
            reconcile: Some(how),
            ..opts.clone()
        };
        Message::Repo(index, RepoMessage::PullAllowed(opts))
    };
    ActionSheet::new(text.fill("sheet.pull.title", &what))
        .item(text.fill("sheet.pull.merge", &what), pull(Reconcile::Merge))
        .item(
            text.fill("sheet.pull.rebase", &what),
            pull(Reconcile::Rebase),
        )
}

/// The first few of `files`, one to a line because a name can have spaces and commas
/// in it, and how many more there are.
pub(super) fn some_of(files: &[PathBuf], text: &Catalogue) -> String {
    const NAMED: usize = 5;

    let named: Vec<_> = files.iter().take(NAMED).collect();
    let named: Vec<_> = named
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    let names = named.join("\n");
    match files.len().checked_sub(NAMED) {
        None | Some(0) => names,
        Some(more) => text.fill("dialog.files.more", &[("names", &names), ("count", &more)]),
    }
}

/// `body`, and which files in no commit go with it.
pub(super) fn with_overwritten(body: String, files: &[PathBuf], text: &Catalogue) -> String {
    if files.is_empty() {
        return body;
    }
    let files = some_of(files, text);
    let also = text.fill("dialog.overwrite.also", &[("files", &files)]);
    format!("{body}\n\n{also}")
}

/// Asks whether to pick or revert a merge, which takes everything that it brought
/// into its first parent.
pub(super) fn ask_about_merge(
    repo: &OpenRepo,
    merge: ObjectId,
    picks: bool,
    text: &Catalogue,
    index: usize,
    go: RepoMessage,
) -> Confirmation {
    let commit = |id: ObjectId| repo.graph.commits.iter().find(|commit| commit.id == id);
    let parent = commit(merge).and_then(|merge| merge.parents.first().copied());
    let parent = parent.map_or_else(String::new, |id| match commit(id) {
        Some(parent) => format!("{} “{}”", id.short(7), parent.summary),
        None => id.short(7),
    });
    let (title, body, confirm) = if picks {
        (
            "dialog.pick-merge.title",
            "dialog.pick-merge.body",
            "dialog.pick-merge.confirm",
        )
    } else {
        (
            "dialog.revert-merge.title",
            "dialog.revert-merge.body",
            "dialog.revert-merge.confirm",
        )
    };
    Confirmation {
        title: text.fill(title, &[("commit", &merge.short(7))]),
        body: text.fill(body, &[("parent", &parent)]),
        confirm_label: text.get(confirm).to_owned(),
        action: Box::new(Message::Repo(index, go)),
    }
}

/// Asks whether to stage repositories that Git was not told are submodules.
pub(super) fn ask_about_nested(nested: &[PathBuf], text: &Catalogue, go: Message) -> Confirmation {
    let files = some_of(nested, text);
    Confirmation {
        title: text.get("dialog.stage-nested.title").to_owned(),
        body: text.fill("dialog.stage-nested.body", &[("files", &files)]),
        confirm_label: text.get("dialog.stage-nested.confirm").to_owned(),
        action: Box::new(go),
    }
}

pub(super) fn ask_to_overwrite(files: &[PathBuf], text: &Catalogue, go: Message) -> Confirmation {
    let files = some_of(files, text);
    Confirmation {
        title: text.get("dialog.overwrite.title").to_owned(),
        body: text.fill("dialog.overwrite.body", &[("files", &files)]),
        confirm_label: text.get("dialog.overwrite.confirm").to_owned(),
        action: Box::new(go),
    }
}

/// The title, the words and the button of the question that a discard asks. It
/// names what goes, and tells a file that is deleted from one that goes back to
/// what Git has of it.
pub(super) fn describe_discard(
    paths: &[PathBuf],
    fates: &Fates<'_>,
    text: &Catalogue,
) -> (String, String, String) {
    let is_new = |path: &PathBuf| fates.of(path) == Discarded::Deleted;
    let (new, changed): (Vec<_>, Vec<_>) = paths.iter().cloned().partition(is_new);

    let new = (!new.is_empty()).then(|| {
        let folders = new.iter().any(|path| is_folder(path));
        let key = match (&new[..], folders) {
            ([_], false) => "dialog.delete.one",
            ([_], true) => "dialog.delete.folder",
            (_, false) => "dialog.delete.many",
            (_, true) => "dialog.delete.many-folders",
        };
        said_of(&new, key, text)
    });
    let changed = (!changed.is_empty()).then(|| match &changed[..] {
        [one] => match fates.of(one) {
            Discarded::Renamed { from } => {
                let names: [(&str, &dyn std::fmt::Display); 2] =
                    [("path", &one.display()), ("from", &from.display())];
                text.fill("dialog.discard.renamed", &names)
            }
            _ => said_of(&changed, "dialog.discard.one", text),
        },
        _ => said_of(&changed, "dialog.discard.many", text),
    });

    let (title, confirm) = match (&new, &changed) {
        (None, _) => ("dialog.discard.title", "dialog.discard.confirm"),
        (Some(_), None) => ("dialog.delete.title", "dialog.delete.confirm"),
        (Some(_), Some(_)) => ("dialog.delete.mixed.title", "dialog.delete.mixed.confirm"),
    };
    let body: Vec<_> = new.into_iter().chain(changed).collect();
    let say = |key| text.get(key).to_owned();
    (say(title), body.join("\n\n"), say(confirm))
}

/// `key` about one file, or about several with how many and which.
fn said_of(files: &[PathBuf], key: &str, text: &Catalogue) -> String {
    match files {
        [one] => text.fill(key, &[("path", &one.display())]),
        many => {
            let said = text.fill(key, &[("count", &many.len())]);
            format!("{said}\n\n{}", some_of(many, text))
        }
    }
}
