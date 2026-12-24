//! Everything hideGit can be asked to do by name.
//!
//! One table behind the command palette, the menu bar and `[shortcuts]` in
//! `config.toml`, so the three cannot disagree about what an action is called or
//! which chord runs it. Commands are the same messages the rest of the interface
//! dispatches, not a second implementation of them.

use hidegit_core::model::RepoState;

use crate::app::selected_path;
use crate::changes::Commit;
use crate::i18n::Catalogue;
use crate::message::{Message, RepoMessage};
use crate::state::{App, Section};
use crate::tools::{FILES_KEY, Kind};
use crate::updates::UpdateMessage;
use crate::workspaces::WorkspaceMessage;
use crate::workspaces::making::MakingMessage;
use crate::workspaces::rounds::Action;
use crate::workspaces::tasks::TaskMessage;

/// One entry.
///
/// `message` is a function rather than a value because the repository-scoped
/// commands need the active index, and because a command with nothing to act on
/// has to be able to say so — `None` keeps it out of the list rather than
/// offering a row that does nothing when pressed.
#[derive(Debug, Clone, Copy)]
pub struct Command {
    /// The name this command answers to in `config.toml`. Stable: renaming one
    /// silently unbinds whatever somebody had mapped to it.
    pub id: &'static str,
    /// Catalogue keys, both: what they say is `Catalogue::get`'s to answer.
    pub title: &'static str,
    pub section: &'static str,
    /// The chord that also runs it, exactly as the shortcut reference spells
    /// it. Checked against that table by test, so the two cannot drift.
    pub chord: Option<&'static str>,
    pub message: fn(Front) -> Option<Message>,
}

/// What is in front, for a command to act on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Front {
    pub repo: Option<usize>,
    /// The repository is in a workspace, or around one.
    pub in_workspace: bool,
    /// What the Commit button would do, if it is on.
    pub commit: Option<Commit>,
    /// The last commit can be taken back.
    pub can_undo: bool,
    /// The open file has changes that can be thrown away.
    pub can_discard: bool,
    pub can_discard_all: bool,
    pub can_push: bool,
    /// There is a remote to ask.
    pub can_fetch: bool,
    /// The branch follows one of a remote.
    pub can_pull: bool,
    /// Something is in progress, with nothing left in conflict.
    pub can_continue: bool,
    /// There is room for the two columns of a diff.
    pub can_split: bool,
}

impl Front {
    pub fn of(app: &App) -> Self {
        let Some(repo) = app.active_repo() else {
            return Self {
                repo: app.active,
                ..Self::default()
            };
        };
        let commit = Commit::of(repo);
        let goes_on = repo.state.is_in_progress() && repo.state != RepoState::Bisecting;
        let open = selected_path(repo).map(|(section, _)| section);
        Self {
            repo: app.active,
            in_workspace: app.around().is_some(),
            commit: commit.message(&repo.draft).map(|_| commit),
            can_undo: repo.undoable().is_some(),
            can_discard: matches!(open, Some(Section::Unstaged | Section::Untracked)),
            can_discard_all: repo.can_discard_all(),
            can_push: repo.push_target().is_some(),
            can_fetch: repo.default_remote().is_some(),
            can_pull: repo.push_target().is_some_and(|to| !to.set_upstream),
            can_continue: goes_on && repo.status.conflicted.is_empty(),
            can_split: !app.diff_is_narrow,
        }
    }
}

/// For who knows only which repository it is, such as the keyboard: all that there can
/// be to do. Whether there is, is asked once it is done.
impl From<Option<usize>> for Front {
    fn from(repo: Option<usize>) -> Self {
        let is_there = repo.is_some();
        Self {
            repo,
            in_workspace: false,
            commit: repo.map(|_| Commit::Staged(1)),
            can_undo: is_there,
            can_discard: is_there,
            can_discard_all: is_there,
            can_push: is_there,
            can_fetch: is_there,
            can_pull: is_there,
            can_continue: is_there,
            can_split: is_there,
        }
    }
}

/// The prompt `Cmd+Shift+O` raises.
pub fn clone_prompt(text: &Catalogue) -> crate::state::Prompt {
    crate::state::Prompt {
        kind: crate::state::PromptKind::Clone,
        title: text.get("command.clone").to_owned(),
        confirm_label: text.get("prompt.clone.confirm").to_owned(),
        fields: vec![crate::state::PromptField::new(
            text.get("prompt.clone.url"),
            "https://github.com/owner/repo.git",
        )],
    }
}

/// Turns a repository-scoped message into one, given somewhere to send it.
fn repo(front: Front, message: RepoMessage) -> Option<Message> {
    front.repo.map(|index| Message::Repo(index, message))
}

/// The same, for what there is something to do for only at times.
fn repo_if(can: bool, front: Front, message: RepoMessage) -> Option<Message> {
    can.then(|| repo(front, message)).flatten()
}

fn workspace(front: Front, message: WorkspaceMessage) -> Option<Message> {
    front.in_workspace.then(|| message.into())
}

pub const COMMANDS: &[Command] = &[
    Command {
        id: "open",
        title: "command.open",
        section: "section.repositories",
        chord: Some("Cmd+O"),
        message: |_| Some(Message::OpenDialogRequested),
    },
    Command {
        id: "clone",
        title: "command.clone",
        section: "section.repositories",
        chord: Some("Cmd+Shift+O"),
        message: |_| Some(Message::ClonePromptRequested),
    },
    Command {
        id: "new-workspace",
        title: "command.new-workspace",
        section: "section.repositories",
        chord: None,
        message: |_| Some(MakingMessage::Asked { is_new: true }.into()),
    },
    Command {
        id: "settings",
        title: "command.settings",
        section: "section.repositories",
        chord: Some("Cmd+,"),
        message: |_| Some(Message::SettingsRequested),
    },
    Command {
        id: "updates",
        title: "command.updates",
        section: "section.repositories",
        chord: None,
        message: |_| Some(UpdateMessage::Look { asked: true }.into()),
    },
    Command {
        id: "shortcuts",
        title: "command.shortcuts",
        section: "section.repositories",
        chord: Some("Cmd+/"),
        message: |_| Some(Message::ShortcutsRequested),
    },
    Command {
        id: "open-editor",
        title: "command.open-editor",
        section: "section.repositories",
        chord: Some("Cmd+Shift+E"),
        message: |front| repo(front, RepoMessage::OpenIn(Kind::Editor, None)),
    },
    Command {
        id: "open-terminal",
        title: "command.open-terminal",
        section: "section.repositories",
        chord: Some("Cmd+Shift+T"),
        message: |front| repo(front, RepoMessage::OpenIn(Kind::Terminal, None)),
    },
    Command {
        id: "show-files",
        title: FILES_KEY,
        section: "section.repositories",
        chord: None,
        message: |front| repo(front, RepoMessage::OpenIn(Kind::Files, None)),
    },
    Command {
        id: "fetch",
        title: "command.fetch",
        section: "section.remotes",
        chord: Some("Cmd+Shift+F"),
        message: |front| repo_if(front.can_fetch, front, RepoMessage::FetchRequested),
    },
    Command {
        id: "pull",
        title: "command.pull",
        section: "section.remotes",
        chord: Some("Cmd+Shift+P"),
        message: |front| repo_if(front.can_pull, front, RepoMessage::PullRequested),
    },
    Command {
        id: "push",
        title: "command.push",
        section: "section.remotes",
        chord: Some("Cmd+Shift+U"),
        message: |front| {
            let force = hidegit_core::ops::ForceMode::None;
            repo_if(front.can_push, front, RepoMessage::PushRequested { force })
        },
    },
    Command {
        id: "workspace",
        title: "command.workspace",
        section: "section.workspace",
        chord: Some("Cmd+0"),
        message: |front| workspace(front, WorkspaceMessage::Overview),
    },
    Command {
        id: "fetch-all",
        title: "command.fetch-all",
        section: "section.workspace",
        chord: None,
        message: |front| workspace(front, WorkspaceMessage::Begun(Action::Fetch)),
    },
    Command {
        id: "pull-all",
        title: "command.pull-all",
        section: "section.workspace",
        chord: None,
        message: |front| workspace(front, WorkspaceMessage::Begun(Action::Pull)),
    },
    Command {
        id: "start-task",
        title: "command.start-task",
        section: "section.workspace",
        chord: None,
        message: |front| workspace(front, WorkspaceMessage::Task(TaskMessage::StartAsked)),
    },
    Command {
        id: "add-repository",
        title: "command.add-repository",
        section: "section.workspace",
        chord: None,
        message: |front| {
            let add = MakingMessage::Asked { is_new: false };
            workspace(front, WorkspaceMessage::Making(add))
        },
    },
    Command {
        id: "save-list",
        title: "command.save-list",
        section: "section.workspace",
        chord: None,
        message: |front| workspace(front, WorkspaceMessage::Making(MakingMessage::ListAsked)),
    },
    Command {
        id: "commit",
        title: "command.commit",
        section: "section.working-directory",
        chord: Some("Cmd+Enter"),
        // What the button would.
        message: |front| match front.commit? {
            Commit::Ticked(_) => repo(front, RepoMessage::CommitAllRequested),
            _ => repo(front, RepoMessage::CommitRequested),
        },
    },
    Command {
        id: "commit-and-push",
        title: "command.commit-and-push",
        section: "section.working-directory",
        chord: Some("Cmd+Shift+Enter"),
        message: |front| {
            let is_ready = front.commit.is_some();
            repo_if(is_ready, front, RepoMessage::CommitAndPushRequested)
        },
    },
    Command {
        id: "undo-commit",
        title: "command.undo-commit",
        section: "section.working-directory",
        chord: None,
        message: |front| repo_if(front.can_undo, front, RepoMessage::UndoCommitRequested),
    },
    Command {
        id: "discard",
        title: "command.discard",
        section: "section.working-directory",
        chord: Some("Cmd+Backspace"),
        message: |front| {
            repo_if(
                front.can_discard,
                front,
                RepoMessage::DiscardSelectedRequested,
            )
        },
    },
    Command {
        id: "discard-all",
        title: "command.discard-all",
        section: "section.working-directory",
        chord: None,
        message: |front| {
            let everything = RepoMessage::DiscardAllRequested(None);
            repo_if(front.can_discard_all, front, everything)
        },
    },
    Command {
        id: "search",
        title: "command.search",
        section: "section.history",
        chord: Some("Cmd+F"),
        message: |front| repo(front, RepoMessage::SearchRequested),
    },
    Command {
        id: "reflog",
        title: "command.reflog",
        section: "section.history",
        chord: None,
        message: |front| repo(front, crate::reflog::ReflogMessage::Requested.into()),
    },
    Command {
        id: "diff-mode",
        title: "command.diff-mode",
        section: "section.history",
        chord: Some("Cmd+D"),
        message: |front| repo_if(front.can_split, front, RepoMessage::DiffModeToggled),
    },
    Command {
        id: "diff-whitespace",
        title: "command.diff-whitespace",
        section: "section.history",
        chord: None,
        message: |front| repo(front, RepoMessage::WhitespaceToggled),
    },
    Command {
        id: "continue",
        title: "command.continue",
        section: "section.history",
        chord: Some("Cmd+Shift+."),
        message: |front| {
            let go = hidegit_core::ops::SequenceControl::Continue;
            let go = RepoMessage::SequenceControlRequested(go);
            repo_if(front.can_continue, front, go)
        },
    },
    Command {
        id: "refresh-pull-requests",
        title: "command.refresh-pull-requests",
        section: "section.pull-requests",
        chord: None,
        message: |front| repo(front, RepoMessage::PrsRefreshRequested),
    },
    Command {
        id: "connect",
        title: "command.connect",
        section: "section.pull-requests",
        chord: None,
        message: |_| Some(Message::ConnectRequested),
    },
];

/// The commands a query matches, in table order.
///
/// Substring, case-insensitive, over the title as it is shown. Not fuzzy: a fuzzy match that
/// puts "Discard changes or delete a new file" under `push` because the letters appear
/// in order is worse than no match at all, and this list is fifteen rows, not
/// fifteen hundred.
pub fn matching(query: &str, front: impl Into<Front>, text: &Catalogue) -> Vec<&'static Command> {
    let front = front.into();
    let needle = query.trim().to_lowercase();

    COMMANDS
        .iter()
        .filter(|command| (command.message)(front).is_some())
        .filter(|command| {
            needle.is_empty() || text.get(command.title).to_lowercase().contains(&needle)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::fixtures::{app_with, origin};
    use crate::state::{DetailPane, StagingRow};

    fn ids(app: &App) -> Vec<&'static str> {
        let shown = matching("", app.front(), &app.text);
        shown.into_iter().map(|command| command.id).collect()
    }

    #[test]
    fn only_what_there_is_something_to_do_for_is_offered() {
        let mut app = app_with(1).app;
        let offered = ids(&app);
        for id in [
            "commit",
            "commit-and-push",
            "undo-commit",
            "discard",
            "discard-all",
            "continue",
        ] {
            assert!(!offered.contains(&id), "{id} has nothing to do");
        }
        for id in ["fetch", "pull", "push"] {
            assert!(!offered.contains(&id), "{id} has no remote to ask");
        }
        app.repos[0].remotes = vec![origin()];
        let offered = ids(&app);
        assert!(offered.contains(&"fetch"));
        assert!(!offered.contains(&"pull"), "the branch follows none yet");

        let repo = &mut app.repos[0];
        repo.status.untracked = vec![PathBuf::from("notes.txt")];
        assert!(!ids(&app).contains(&"commit"), "it has no message");

        let repo = &mut app.repos[0];
        "Take notes".clone_into(&mut repo.draft.subject);
        repo.detail = DetailPane::WorkingDirectory {
            staged: Box::default(),
            unstaged: Box::default(),
            selected: Some(StagingRow {
                section: Section::Untracked,
                index: 0,
            }),
            lines: Default::default(),
        };
        let offered = ids(&app);
        assert!(offered.contains(&"commit") && offered.contains(&"discard"));
        assert!(offered.contains(&"commit-and-push") && offered.contains(&"discard-all"));
        assert!(
            matches!(
                crate::menus::message("commit", app.front()),
                Some(Message::Repo(0, RepoMessage::CommitAllRequested))
            ),
            "it takes what is ticked, as the button does"
        );

        app.repos[0].state = RepoState::Merging;
        let offered = ids(&app);
        assert!(offered.contains(&"continue") && !offered.contains(&"commit"));
        app.repos[0].state = RepoState::Bisecting;
        assert!(!ids(&app).contains(&"continue"));
    }
}
