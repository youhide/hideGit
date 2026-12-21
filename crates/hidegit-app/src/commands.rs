//! Everything hideGit can be asked to do by name.
//!
//! One table behind the command palette, the menu bar and `[shortcuts]` in
//! `config.toml`, so the three cannot disagree about what an action is called or
//! which chord runs it. Commands are the same messages the rest of the interface
//! dispatches, not a second implementation of them.

use crate::message::{Message, RepoMessage};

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
    pub title: &'static str,
    pub section: &'static str,
    /// The chord that also runs it, exactly as the shortcut reference spells
    /// it. Checked against that table by test, so the two cannot drift.
    pub chord: Option<&'static str>,
    pub message: fn(Option<usize>) -> Option<Message>,
}

/// The prompt `Cmd+Shift+O` raises, built in one place so the palette and the
/// binding cannot describe the clone dialog differently.
pub fn clone_prompt() -> Message {
    Message::PromptRequested(Box::new(crate::state::Prompt {
        kind: crate::state::PromptKind::Clone,
        title: "Clone a repository".to_owned(),
        confirm_label: "Choose a folder…".to_owned(),
        fields: vec![crate::state::PromptField::new(
            "URL",
            "https://github.com/owner/repo.git",
        )],
    }))
}

/// Turns a repository-scoped message into one, given somewhere to send it.
fn repo(active: Option<usize>, message: RepoMessage) -> Option<Message> {
    active.map(|index| Message::Repo(index, message))
}

pub const COMMANDS: &[Command] = &[
    Command {
        id: "open",
        title: "Open a repository",
        section: "Repositories",
        chord: Some("Cmd+O"),
        message: |_| Some(Message::OpenDialogRequested),
    },
    Command {
        id: "clone",
        title: "Clone a repository",
        section: "Repositories",
        chord: Some("Cmd+Shift+O"),
        message: |_| Some(clone_prompt()),
    },
    Command {
        id: "settings",
        title: "Settings",
        section: "Repositories",
        chord: Some("Cmd+,"),
        message: |_| Some(Message::SettingsRequested),
    },
    Command {
        id: "shortcuts",
        title: "Keyboard shortcuts",
        section: "Repositories",
        chord: Some("Cmd+/"),
        message: |_| Some(Message::ShortcutsRequested),
    },
    Command {
        id: "fetch",
        title: "Fetch every remote",
        section: "Remotes",
        chord: Some("Cmd+Shift+F"),
        message: |active| repo(active, RepoMessage::FetchRequested),
    },
    Command {
        id: "pull",
        title: "Pull",
        section: "Remotes",
        chord: Some("Cmd+Shift+P"),
        message: |active| repo(active, RepoMessage::PullRequested),
    },
    Command {
        id: "push",
        title: "Push",
        section: "Remotes",
        chord: Some("Cmd+Shift+U"),
        message: |active| {
            repo(
                active,
                RepoMessage::PushRequested {
                    force: hidegit_core::ops::ForceMode::None,
                },
            )
        },
    },
    Command {
        id: "commit",
        title: "Commit",
        section: "Working directory",
        chord: Some("Cmd+Enter"),
        message: |active| repo(active, RepoMessage::CommitRequested),
    },
    Command {
        id: "commit-and-push",
        title: "Commit and push",
        section: "Working directory",
        chord: Some("Cmd+Shift+Enter"),
        message: |active| repo(active, RepoMessage::CommitAndPushRequested),
    },
    Command {
        id: "discard",
        title: "Discard the selected changes",
        section: "Working directory",
        chord: Some("Cmd+Backspace"),
        message: |active| repo(active, RepoMessage::DiscardSelectedRequested),
    },
    Command {
        id: "search",
        title: "Search commits",
        section: "History",
        chord: Some("Cmd+F"),
        message: |active| repo(active, RepoMessage::SearchRequested),
    },
    Command {
        id: "diff-mode",
        title: "Toggle unified and side-by-side diff",
        section: "History",
        chord: Some("Cmd+D"),
        message: |active| repo(active, RepoMessage::DiffModeToggled),
    },
    Command {
        id: "continue",
        title: "Continue the operation in progress",
        section: "History",
        chord: Some("Cmd+Shift+."),
        message: |active| {
            repo(
                active,
                RepoMessage::SequenceControlRequested(hidegit_core::ops::SequenceControl::Continue),
            )
        },
    },
    Command {
        id: "refresh-pull-requests",
        title: "Refresh pull requests",
        section: "Pull requests",
        chord: None,
        message: |active| repo(active, RepoMessage::PrsRefreshRequested),
    },
    Command {
        id: "connect",
        title: "Connect to GitHub",
        section: "Pull requests",
        chord: None,
        message: |_| Some(Message::ConnectRequested),
    },
];

/// The commands a query matches, in table order.
///
/// Substring, case-insensitive, over the title. Not fuzzy: a fuzzy match that
/// puts "Discard the selected changes" under `push` because the letters appear
/// in order is worse than no match at all, and this list is fifteen rows, not
/// fifteen hundred.
pub fn matching(query: &str, active: Option<usize>) -> Vec<&'static Command> {
    let needle = query.trim().to_lowercase();

    COMMANDS
        .iter()
        .filter(|command| (command.message)(active).is_some())
        .filter(|command| needle.is_empty() || command.title.to_lowercase().contains(&needle))
        .collect()
}
