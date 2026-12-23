//! Everything hideGit can be asked to do by name.
//!
//! One table behind the command palette, the menu bar and `[shortcuts]` in
//! `config.toml`, so the three cannot disagree about what an action is called or
//! which chord runs it. Commands are the same messages the rest of the interface
//! dispatches, not a second implementation of them.

use crate::i18n::Catalogue;
use crate::message::{Message, RepoMessage};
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
}

impl From<Option<usize>> for Front {
    fn from(repo: Option<usize>) -> Self {
        Self {
            repo,
            in_workspace: false,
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
        message: |front| repo(front, RepoMessage::FetchRequested),
    },
    Command {
        id: "pull",
        title: "command.pull",
        section: "section.remotes",
        chord: Some("Cmd+Shift+P"),
        message: |front| repo(front, RepoMessage::PullRequested),
    },
    Command {
        id: "push",
        title: "command.push",
        section: "section.remotes",
        chord: Some("Cmd+Shift+U"),
        message: |front| {
            repo(
                front,
                RepoMessage::PushRequested {
                    force: hidegit_core::ops::ForceMode::None,
                },
            )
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
        message: |front| repo(front, RepoMessage::CommitRequested),
    },
    Command {
        id: "commit-and-push",
        title: "command.commit-and-push",
        section: "section.working-directory",
        chord: Some("Cmd+Shift+Enter"),
        message: |front| repo(front, RepoMessage::CommitAndPushRequested),
    },
    Command {
        id: "undo-commit",
        title: "command.undo-commit",
        section: "section.working-directory",
        chord: None,
        message: |front| repo(front, RepoMessage::UndoCommitRequested),
    },
    Command {
        id: "discard",
        title: "command.discard",
        section: "section.working-directory",
        chord: Some("Cmd+Backspace"),
        message: |front| repo(front, RepoMessage::DiscardSelectedRequested),
    },
    Command {
        id: "search",
        title: "command.search",
        section: "section.history",
        chord: Some("Cmd+F"),
        message: |front| repo(front, RepoMessage::SearchRequested),
    },
    Command {
        id: "diff-mode",
        title: "command.diff-mode",
        section: "section.history",
        chord: Some("Cmd+D"),
        message: |front| repo(front, RepoMessage::DiffModeToggled),
    },
    Command {
        id: "continue",
        title: "command.continue",
        section: "section.history",
        chord: Some("Cmd+Shift+."),
        message: |front| {
            repo(
                front,
                RepoMessage::SequenceControlRequested(hidegit_core::ops::SequenceControl::Continue),
            )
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
