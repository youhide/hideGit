//! What a key does, by what is open.

use std::sync::Arc;

use hidegit_core::ops::{ForceMode, RebaseAction, SequenceControl};

use super::Hidegit;
use crate::keymap::tab_for_digit;
use crate::message::{Message, RepoMessage};
use crate::state::Selection;
use crate::workspaces::WorkspaceMessage;
use crate::workspaces::making::MakingMessage;
use crate::workspaces::pulls::PullsMessage;
use crate::workspaces::tasks::TaskMessage;
use crate::{keyboard, tools};

impl Hidegit {
    /// What a key press means at this moment.
    pub fn keys(&self) -> Keys {
        Keys {
            modal: self.modal_keys(),
            keymap: Arc::clone(&self.app.keymap),
            context: KeyContext {
                active: self.app.active,
                editing: self
                    .app
                    .active_repo()
                    .is_some_and(|repo| repo.draft.editing),
                settings_open: self.app.settings_open,
                shortcuts_open: self.app.shortcuts_open,
                palette_open: self.app.palette.is_some(),
                chord: self.app.chord,
                planning: self.app.active.and_then(|index| {
                    let plan = self.app.active_repo()?.plan.as_ref()?;
                    Some(Planning {
                        index,
                        selected: plan.selected,
                        last: plan.steps.len().saturating_sub(1),
                    })
                }),
                searching: self
                    .app
                    .active
                    .filter(|_| self.app.active_repo().is_some_and(|r| r.search.is_some())),
                open_repos: self.app.repos.len(),
            },
        }
    }

    /// Which modal, if any, currently owns the keyboard.
    ///
    /// Topmost first, matching the order `overlay::wrap` stacks them: a
    /// confirmation raised from a sheet sits over that sheet, so `Esc` has to
    /// dismiss the confirmation rather than the thing underneath it.
    pub(super) fn modal_keys(&self) -> Option<Modal> {
        if !self.app.asking.is_empty() {
            Some(Modal::Question)
        } else if self.app.confirming.is_some() {
            Some(Modal::Confirmation)
        } else if self.app.prompt.is_some() {
            Some(Modal::Prompt)
        } else if self.app.gathering.is_some() {
            Some(Modal::Gathering)
        } else if self.app.cloning.is_some() {
            Some(Modal::Cloning)
        } else if self.app.starting.is_some() {
            Some(Modal::Starting)
        } else if self.app.committing.is_some() {
            Some(Modal::Committing)
        } else if self.app.proposing.is_some() {
            Some(Modal::Proposing)
        } else if self.app.sheet.is_some() {
            Some(Modal::Sheet)
        } else {
            None
        }
    }
}

/// What a key press would do, with everything that takes to decide.
///
/// A value rather than a method on [`Hidegit`], so a view can hold on to it and
/// answer a press when it happens, instead of sending the press round through a
/// message that would be resolved a frame late.
#[derive(Debug, Clone, Hash)]
pub struct Keys {
    modal: Option<Modal>,
    keymap: Arc<crate::keymap::Keymap>,
    context: KeyContext,
}

impl Keys {
    pub fn press(&self, key: &keyboard::Key, modifiers: keyboard::Modifiers) -> Message {
        // A modal owns the keyboard while it is up. Letting `Space` stage
        // something behind a "discard?" dialog would be the worst possible
        // moment to act on a stray key.
        match self.modal {
            Some(modal) => modal_shortcut(key, modal),
            None => bound(&self.keymap, key, modifiers, self.context),
        }
    }
}

/// Which modal layer is on top, for deciding what a key means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modal {
    /// What is to be in a workspace.
    Gathering,
    /// The addresses that are about to be cloned.
    Cloning,
    /// A branch for a task in several repositories.
    Starting,
    /// What a commit in several repositories comes to.
    Committing,
    /// A pull request in several repositories.
    Proposing,
    /// Git or `ssh` waits for an answer.
    Question,
    Confirmation,
    Prompt,
    Sheet,
}

/// Everything a key press has to be resolved against.
///
/// A struct rather than a parameter list. It reached eight positional
/// arguments, at which point every new binding that needed context meant
/// editing every call site and reading `false, None, false, 1` at each one to
/// work out which was which.
///
/// `Hash` because a view compares one [`Keys`] with the next to tell whether
/// anything about the keyboard changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct KeyContext {
    /// The repository the keys address.
    pub active: Option<usize>,
    /// A text field has focus, so unmodified keys belong to it.
    pub editing: bool,
    pub settings_open: bool,
    /// The shortcut reference is open, and owns the keyboard the way every
    /// other layer over the screen does.
    pub shortcuts_open: bool,
    /// The command palette is open, and owns the keyboard the same way.
    pub palette_open: bool,
    /// A chord prefix is pending, so the next key completes it or cancels.
    pub chord: Option<char>,
    /// The repository whose search panel is open, if one is.
    pub searching: Option<usize>,
    /// The rebase plan being written, if one is.
    pub planning: Option<Planning>,
    /// How many tabs there are, so `Cmd+<n>` past the last does nothing.
    pub open_repos: usize,
}

/// The rebase plan the keys act on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Planning {
    /// The repository it is for.
    pub index: usize,
    pub selected: usize,
    /// The last row there is.
    pub last: usize,
}

impl Planning {
    fn press(self, key: &keyboard::Key, command: bool) -> Option<RepoMessage> {
        use keyboard::key::{Key, Named};

        let row = self.selected;
        Some(match key {
            Key::Named(Named::Enter) if command => RepoMessage::PlanStarted,
            Key::Named(Named::ArrowUp) if command => RepoMessage::PlanRowMoved(-1),
            Key::Named(Named::ArrowDown) if command => RepoMessage::PlanRowMoved(1),
            _ if command => return None,
            Key::Named(Named::Escape) => RepoMessage::PlanDismissed,
            Key::Named(Named::ArrowUp) => RepoMessage::PlanRowSelected(row.saturating_sub(1)),
            Key::Named(Named::ArrowDown) => RepoMessage::PlanRowSelected((row + 1).min(self.last)),
            // The letters Git's own todo list takes.
            Key::Character(letter) => {
                let action = match letter.to_lowercase().as_str() {
                    "p" => RebaseAction::Pick,
                    "r" => RebaseAction::Reword,
                    "e" => RebaseAction::Edit,
                    "s" => RebaseAction::Squash,
                    "f" => RebaseAction::Fixup,
                    "d" => RebaseAction::Drop,
                    _ => return None,
                };
                RepoMessage::PlanActionChosen(row, action)
            }
            _ => return None,
        })
    }
}

impl KeyContext {
    /// Whether something on top of the screen has the keyboard, and remapped
    /// bindings must therefore stay out of the way.
    fn owns_the_keyboard(&self) -> bool {
        self.searching.is_some()
            || self.planning.is_some()
            || self.settings_open
            || self.shortcuts_open
            || self.palette_open
            || self.chord.is_some()
    }
}

/// Maps a key press to a message. `Cmd` on macOS, `Ctrl` elsewhere.
/// What a press means, with the user's own bindings in front of the built-in
/// ones.
///
/// Three steps, in this order: a chord the file names wins, because an explicit
/// line beats a default; the default chord of a command that has been moved
/// elsewhere does nothing, or the remap would look ignored while both fired;
/// everything else is the binding hideGit ships.
///
/// A panel that owns the keyboard is not overridable and is checked first —
/// `Esc` closing a panel is how you get *out*, and a config file that can
/// strand you inside one can lock you out of the application.
pub(super) fn bound(
    keymap: &crate::keymap::Keymap,
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
    cx: KeyContext,
) -> Message {
    if cx.owns_the_keyboard() {
        return shortcut(key, modifiers, cx);
    }

    // While a text field has focus only modified keys act, which is the rule the
    // built-in bindings follow and the reason `Cmd+Shift+U` pushes in the middle
    // of writing a commit message. A remapped binding gets the same treatment,
    // or rebinding Push to a bare letter would type it instead.
    if cx.editing && !modifiers.command() {
        return shortcut(key, modifiers, cx);
    }

    if let Some(message) = keymap.resolve(key, modifiers, cx.active) {
        return message;
    }

    if keymap.moved_away(key, modifiers) {
        return Message::ToastDismissed(u64::MAX);
    }

    shortcut(key, modifiers, cx)
}

pub(super) fn shortcut(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
    cx: KeyContext,
) -> Message {
    let KeyContext {
        active,
        editing,
        settings_open: settings,
        shortcuts_open,
        palette_open,
        chord,
        searching,
        planning,
        open_repos,
    } = cx;
    use keyboard::key::{Key, Named};

    let nothing = Message::ToastDismissed(u64::MAX);
    let command = modifiers.command();

    // The plan owns the keyboard while it is up: a key that reached the screen
    // behind it would stage a file nobody can see.
    if let Some(planning) = planning {
        let message = planning.press(key, command);
        return message.map_or(nothing, |message| Message::Repo(planning.index, message));
    }

    // The search owns the keyboard while it is up. Everything unmodified goes
    // to the box being typed into; the arrows and Enter drive the list, which
    // is the whole point of it being a keyboard-first panel.
    if let Some(index) = searching {
        // Modified keys do nothing either. A panel that owns the keyboard owns
        // all of it — otherwise `Cmd+Esc` closed the search and `Cmd+Enter`
        // jumped to a commit, neither of which anyone asked for.
        if command {
            return nothing;
        }
        return match key {
            Key::Named(Named::Escape) => Message::Repo(index, RepoMessage::SearchDismissed),
            Key::Named(Named::ArrowDown) => Message::Repo(index, RepoMessage::SearchStepped(1)),
            Key::Named(Named::ArrowUp) => Message::Repo(index, RepoMessage::SearchStepped(-1)),
            // Enter is handled where the selection lives: the binding cannot
            // know which commit is under it.
            Key::Named(Named::Enter) => Message::Repo(index, RepoMessage::SearchStepped(0)),
            _ => nothing,
        };
    }

    // The palette owns the keyboard while it is up. The arrows and Enter drive
    // the list; everything else unmodified goes to the box being typed into,
    // which is the whole point of it.
    if palette_open {
        return match key {
            _ if command => nothing,
            Key::Named(Named::Escape) => Message::PaletteDismissed,
            Key::Named(Named::ArrowDown) => Message::PaletteStepped(1),
            Key::Named(Named::ArrowUp) => Message::PaletteStepped(-1),
            // Enter arrives through the box's own submit as well; both land on
            // the same message, so it does not matter which gets there first.
            Key::Named(Named::Enter) => Message::PaletteAccepted,
            _ => nothing,
        };
    }

    // Checked before the settings panel, because it can be opened from in front
    // of it: with both up, Escape closes the one on top.
    if shortcuts_open {
        return match key {
            Key::Named(Named::Escape) if !command => Message::ShortcutsDismissed,
            _ => nothing,
        };
    }

    // The settings panel owns the keyboard while it is up, the way every other
    // layer over the screen does. Without this, `j` steps through hunks behind
    // it and `Space` stages a file nobody can see.
    if settings {
        return match key {
            Key::Named(Named::Escape) if !command => Message::SettingsDismissed,
            _ => nothing,
        };
    }

    // While a text field has focus, every unmodified key belongs to it.
    // Every press arrives here and `j`, `k` and `Space` are all bound, so
    // without this, typing a commit message navigates hunks and stages files.
    if editing && !command {
        return nothing;
    }

    let repo = |m: RepoMessage| match active {
        Some(index) => Message::Repo(index, m),
        None => Message::ToastDismissed(u64::MAX),
    };

    let shift = modifiers.shift();

    // A chord in progress takes the next key, whatever it is. Anything that
    // does not complete one cancels rather than falling through to its ordinary
    // binding: after `G`, a stray `J` should not step a hunk and leave the
    // chord armed for the key after that.
    if chord == Some('g') {
        return match key {
            Key::Character(c) if !command && c.eq_ignore_ascii_case("w") => Message::ChordResolved(
                Box::new(repo(RepoMessage::Selected(Selection::WorkingDirectory))),
            ),
            _ => Message::ChordCancelled,
        };
    }

    match key {
        // Checked before the plain `Cmd+Enter`: match arms are tried in order,
        // and the unshifted one matches a shifted press too.
        Key::Named(Named::Enter) if command && shift => repo(RepoMessage::CommitAndPushRequested),
        Key::Named(Named::Enter) if command => repo(RepoMessage::CommitRequested),
        Key::Named(Named::Backspace) if command => repo(RepoMessage::DiscardSelectedRequested),
        // Checked before the unshifted `o`, or `Cmd+Shift+O` would open a picker.
        Key::Character(c) if command && shift && c.eq_ignore_ascii_case("o") => {
            Message::ClonePromptRequested
        }
        Key::Character(c) if command && c.as_str() == "f" && !shift => {
            repo(RepoMessage::SearchRequested)
        }
        Key::Character(c) if command && !shift && c.as_str() == "0" => match active {
            Some(_) => WorkspaceMessage::Overview.into(),
            None => nothing,
        },
        // `Cmd+1` … `Cmd+9`. Checked before the other command characters so a
        // digit never falls through to something that treats it as a letter.
        Key::Character(c)
            if command
                && c.chars().count() == 1
                && c.chars().next().is_some_and(|d| d.is_ascii_digit()) =>
        {
            match c.chars().next().and_then(|d| tab_for_digit(d, open_repos)) {
                Some(index) => Message::RepositorySelected(index),
                None => nothing,
            }
        }
        Key::Character(c) if command && c.as_str() == "," => Message::SettingsRequested,
        // Modified deliberately. The bare `?` that terminal tools use would run
        // into the same hazard `Space` did: `editing` only turns true once a
        // key has arrived, so `?` as the first character of a commit message
        // would open this instead of typing.
        Key::Character(c) if command && c.as_str() == "/" => Message::ShortcutsRequested,
        // Checked after `Cmd+Shift+P`, which is Pull, so the palette never
        // swallows it — match arms are tried in order and the unshifted one
        // matches a shifted press too.
        Key::Character(c) if command && !shift && c.as_str() == "p" => Message::PaletteRequested,
        Key::Character(c) if command && c.as_str() == "o" => Message::OpenDialogRequested,
        Key::Character(c) if command && c.as_str() == "d" => repo(RepoMessage::DiffModeToggled),

        // The remote operations. All modified, so the `editing` guard above lets
        // them through while a commit message is being typed — which is exactly
        // when `Cmd+Shift+U` is wanted.
        //
        // Matched case-insensitively: with Shift held, the character that arrives
        // is the shifted one on most layouts, and hard-coding either case would
        // make the binding depend on the keyboard.
        Key::Character(c) if command && shift && c.eq_ignore_ascii_case("f") => {
            repo(RepoMessage::FetchRequested)
        }
        Key::Character(c) if command && shift && c.eq_ignore_ascii_case("e") => {
            repo(RepoMessage::OpenIn(tools::Kind::Editor, None))
        }
        Key::Character(c) if command && shift && c.eq_ignore_ascii_case("t") => {
            repo(RepoMessage::OpenIn(tools::Kind::Terminal, None))
        }
        Key::Character(c) if command && shift && c.eq_ignore_ascii_case("p") => {
            repo(RepoMessage::PullRequested)
        }
        Key::Character(c) if command && shift && c.eq_ignore_ascii_case("u") => {
            repo(RepoMessage::PushRequested {
                force: ForceMode::None,
            })
        }
        // `Space` does not act here. It asks whether anything has keyboard
        // focus first, because focus is known only to the field that has it
        // and the `editing` flag only turns true once a key has already
        // arrived — so a click into the message field followed by `Space`
        // would otherwise stage a file. See `StageToggleRequested`.
        Key::Named(Named::Space) if !command => repo(RepoMessage::StageToggleRequested),
        // Matched case-insensitively for the reason the remote shortcuts below
        // are: with Shift held, the character that arrives is the shifted one on
        // most layouts, so an exact comparison makes `Shift+J` do nothing at all
        // — and UI_SPEC writes these bindings as `J` / `K`.
        // The chord prefix. Bare, so it is guarded by `editing` like `J` and
        // `K`, and it does nothing on its own — `shortcut` cannot remember it,
        // so it says so and `update` holds it.
        Key::Character(c) if c.eq_ignore_ascii_case("g") && !command => Message::ChordStarted('g'),
        Key::Character(c) if c.eq_ignore_ascii_case("j") && !command => {
            repo(RepoMessage::HunkStepped(1))
        }
        Key::Character(c) if c.eq_ignore_ascii_case("k") && !command => {
            repo(RepoMessage::HunkStepped(-1))
        }
        // Unmodified, as `UI_SPEC` writes them. Without the guard `Cmd+↑` moved
        // the selection and `Cmd+Tab` cycled panes — bindings nobody chose,
        // found by the test that checks the shortcut reference against what the
        // keyboard actually does. On macOS `Cmd+↑` and `Cmd+Tab` mean something
        // else entirely.
        Key::Named(Named::ArrowDown) if !command => repo(RepoMessage::SelectionMoved(1)),
        Key::Named(Named::ArrowUp) if !command => repo(RepoMessage::SelectionMoved(-1)),
        Key::Named(Named::PageDown) if !command => repo(RepoMessage::SelectionMoved(20)),
        Key::Named(Named::PageUp) if !command => repo(RepoMessage::SelectionMoved(-20)),
        // Conflict navigation. Bracket keys carry the command modifier so they
        // still work while the result pane is being typed into, which is
        // exactly when moving to the next conflict is wanted.
        Key::Character(c) if command && c.as_str() == "]" => repo(RepoMessage::ConflictStepped(1)),
        Key::Character(c) if command && c.as_str() == "[" => repo(RepoMessage::ConflictStepped(-1)),
        // A field with the keyboard keeps it for what was typed there.
        Key::Character(c) if command && !shift && c.as_str() == "z" => {
            repo(RepoMessage::ConflictUndone)
        }
        // Continue whatever is in progress. `update` reads `RepoState` to decide
        // which `git` verb that is, so one key covers all four operations.
        Key::Character(c) if command && shift && matches!(c.as_str(), "." | ">") => repo(
            RepoMessage::SequenceControlRequested(SequenceControl::Continue),
        ),
        _ => nothing,
    }
}

/// The only keys a modal layer answers to: `Esc` backs out, `Enter` goes ahead.
///
/// Everything else becomes the no-op, which is what keeps a bare `j` from
/// stepping through hunks behind a dialog. A prompt's text still reaches its
/// field: the view shows a press to both, it does not consume it here, so
/// returning the no-op here leaves the focused widget's own handling intact.
pub(super) fn modal_shortcut(key: &keyboard::Key, modal: Modal) -> Message {
    use keyboard::key::{Key, Named};

    match (key, modal) {
        (Key::Named(Named::Escape), Modal::Gathering) => MakingMessage::Dismissed.into(),
        (Key::Named(Named::Escape), Modal::Cloning) => MakingMessage::AllDismissed.into(),
        (Key::Named(Named::Escape), Modal::Starting) => TaskMessage::StartDismissed.into(),
        (Key::Named(Named::Escape), Modal::Committing) => TaskMessage::CommitDismissed.into(),
        (Key::Named(Named::Escape), Modal::Proposing) => PullsMessage::Dismissed.into(),
        // Enter in its field answers. Without one it would trust a server that nobody
        // has looked at, so here it does nothing.
        (Key::Named(Named::Escape), Modal::Question) => Message::AnswerRefused,
        (Key::Named(Named::Escape), Modal::Confirmation) => Message::ConfirmationDismissed,
        (Key::Named(Named::Enter), Modal::Confirmation) => Message::ConfirmationAccepted,
        (Key::Named(Named::Escape), Modal::Prompt) => Message::PromptDismissed,
        // `Enter` in the field also submits, through `on_submit`. Both routes
        // land on the same message and `PromptAccepted` takes the prompt, so the
        // second arrival finds nothing and does nothing.
        (Key::Named(Named::Enter), Modal::Prompt) => Message::PromptAccepted,
        (Key::Named(Named::Escape), Modal::Sheet) => Message::SheetDismissed,
        // Every per-item action in the sidebar goes through a sheet, so a sheet
        // that cannot be driven from the keyboard makes merging a branch or
        // deleting a tag reachable only with a mouse.
        (Key::Named(Named::ArrowDown), Modal::Sheet) => Message::SheetStepped(1),
        (Key::Named(Named::ArrowUp), Modal::Sheet) => Message::SheetStepped(-1),
        (Key::Named(Named::Enter), Modal::Sheet) => Message::SheetAccepted,
        // Dismisses the dialog, not the flow: the token still arrives and is
        // still stored, which is why there is no `Enter` binding to "accept".
        // `Tab` moves between a prompt's fields. A two-field prompt — "Add a
        // remote" takes a name and a URL — was otherwise reachable only with a
        // mouse, because the global `Tab` binding cycles panes and modals
        // swallow everything they do not name.
        (Key::Named(Named::Tab), Modal::Prompt) => Message::PromptFieldStepped,
        _ => Message::ToastDismissed(u64::MAX),
    }
}
