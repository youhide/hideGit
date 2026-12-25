//! `update`, and what the application wants running around it.
//!
//! The one rule this file exists to enforce: **nothing blocking runs here.**
//! `gix` calls and `git` subprocesses are blocking, so every one of them goes
//! through [`blocking`] onto tokio's blocking pool and comes back as another
//! message. `update` itself only ever touches memory.

mod asks;
mod committing;
mod keys;
mod pulls;
mod reading;
mod references;
mod remotes;
mod resolving;
mod rewriting;
mod searching;
mod staging;
mod work;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::GitBackend;
use hidegit_core::ask::Answer;
use hidegit_core::model::RepoState;
use hidegit_core::ops::{CancelToken, Incoming, SequenceControl, StashOp};
use hidegit_core::watch::Change;

use crate::message::{ErrorKind, LayoutMessage, Message, OpenedRepository, RepoMessage, UiError};
use crate::running::Running;
use crate::state::{
    ActionSheet, App, DetailPane, Draft, GraphView, OpenRepo, Operation, PROMPT_FIELD_IDS, PrPanel,
    PrState, Section, Selection, SignIn,
};
use crate::task::{Task, UiRequest};
use crate::{alerts, asking, commands, forge, tools, watcher};
use asks::ask_to_overwrite;
use remotes::PROVEN;
use work::{cloning_into, elsewhere, opening};

pub use keys::{KeyContext, Keys, Modal};
pub(crate) use remotes::repository_name;
pub(crate) use work::{blocking, pick_folder};

/// The application, plus the bits of view state that are not domain state.
#[derive(Debug, Default)]
pub struct Hidegit {
    pub app: App,
    /// Monotonic, so a cancelled operation's late messages can be told from the
    /// operation that replaced it.
    pub(crate) next_operation_id: u64,
    /// The clone in flight, if any.
    ///
    /// Held on the application rather than on a repository, because a clone happens
    /// before there is one to hold it.
    cloning: Option<Operation>,
}

impl Hidegit {
    pub fn new(
        initial: Vec<PathBuf>,
        recents: Vec<PathBuf>,
        alerts: hidegit_forge::AlertPrefs,
        theme: &str,
        custom: crate::theme::Custom,
        keymap: crate::keymap::Keymap,
        text: crate::i18n::Catalogue,
    ) -> (Self, Task<Message>) {
        let mut this = Self::default();
        this.app.recents = recents;
        this.app.alerts = alerts;
        this.app.themes.extend(custom.themes);

        // Said the same way a theme file that would not load is: once, on
        // screen, and then the interface carries on in English.
        let problems = text.problems.clone();
        this.app.text = text;
        for problem in &problems {
            let what: [(&str, &dyn std::fmt::Display); 2] =
                [("language", &problem.locale), ("reason", &problem.reason)];
            (this.app).complain("toast.translation.title", "toast.translation.body", &what);
        }

        // Same treatment as a theme file that would not load: said on screen,
        // once, and then ignored. A shortcut line with a typo in it is worth
        // saying out loud and not worth a window that does not open.
        for problem in &keymap.problems {
            let what: [(&str, &dyn std::fmt::Display); 2] =
                [("command", &problem.action), ("reason", &problem.reason)];
            (this.app).complain("toast.shortcut.title", "toast.shortcut.body", &what);
        }
        this.app.keymap = keymap.shared();

        // Said before the theme is resolved, so a file that failed to parse is
        // reported as the parse error it is rather than only as the "no theme
        // called that" that follows from it.
        for problem in &custom.problems {
            let what: [(&str, &dyn std::fmt::Display); 2] =
                [("file", &problem.file), ("reason", &problem.reason)];
            (this.app).complain("toast.theme.title", "toast.theme.body", &what);
        }

        // An unknown name falls back rather than refusing to start: a typo in a
        // config file is not a reason to have no window.
        //
        // Said out loud *on screen*, not only to the log. A theme silently not
        // applying reads as the setting being ignored, and the person it reads
        // that way to is looking at a window — not at stderr under
        // `HIDEGIT_LOG`, which is where the warning used to go and stop.
        match this.app.themes.iter().find(|t| t.name == theme).cloned() {
            Some(theme) => {
                this.app.theme = theme;
                this.app.follows_system = false;
            }
            None if theme == crate::theme::Theme::SYSTEM_NAME => {}
            None => {
                tracing::warn!(
                    requested = theme,
                    falling_back_to = crate::theme::Theme::DARK_NAME,
                    "unknown theme name"
                );
                let known: Vec<&str> = this.app.themes.iter().map(|t| t.name.as_str()).collect();
                let known = known.join(", ");
                let what: [(&str, &dyn std::fmt::Display); 3] = [
                    ("theme", &theme),
                    ("used", &crate::theme::Theme::DARK_NAME),
                    ("known", &known),
                ];
                let (title, body) = ("toast.theme-unknown.title", "toast.theme-unknown.body");
                this.app.complain(title, body, &what);
            }
        }

        // The forge client is built off the UI thread, because building it
        // reads the keychain and a keychain can prompt.
        let mut tasks = vec![forge::boot(), tools::look()];
        tasks.push(this.open_in_order(initial));
        // Beside it, off this thread: nothing waits for the list.
        tasks.push(this.look_back(false));

        (this, Task::batch(tasks))
    }

    /// One after the other, or the slowest would end up on screen: they keep the order
    /// given, and it is the last that stays there.
    fn open_in_order(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let mut opening = Task::none();
        for path in paths {
            // At once, so that the first thing on screen says that it is opening.
            opening = opening.chain(self.update(Message::OpenRepository(path)));
        }
        opening
    }

    pub fn title(&self) -> String {
        match self.app.active_repo() {
            Some(repo) => format!("{} — hideGit", repo.name()),
            None => "hideGit".to_owned(),
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SettingsRequested => {
                self.app.settings_open = true;
                Task::none()
            }

            Message::SettingsDismissed => {
                self.app.settings_open = false;
                self.app.settings_on_account = false;
                Task::none()
            }

            Message::ChordStarted(prefix) => {
                self.app.chord = Some(prefix);
                Task::none()
            }

            Message::ChordCancelled => {
                self.app.chord = None;
                Task::none()
            }

            Message::ChordResolved(message) => {
                // Cleared here rather than by the binding function, which has
                // no state to clear. Anything else — a poll landing, a page
                // arriving — must not eat a chord halfway through, so only the
                // key that completes one clears it.
                self.app.chord = None;
                Task::done(*message)
            }

            Message::PaletteRequested => {
                self.app.palette = Some(crate::state::CommandPalette::default());
                // Focused on open, for the reason the search is: a box you have
                // to click into before typing costs a click every single time.
                Task::request(UiRequest::Focus(crate::state::COMMAND_FIELD_ID))
            }

            Message::PaletteDismissed => {
                self.app.palette = None;
                Task::none()
            }

            Message::PaletteQueryChanged(query) => {
                if let Some(palette) = &mut self.app.palette {
                    palette.query = query;
                    // Back to the top. The old index pointed into a list that
                    // no longer exists, and keeping it would leave the
                    // highlight on whatever happened to be in that position.
                    palette.selected = 0;
                }
                Task::none()
            }

            Message::PaletteStepped(by) => {
                let front = self.app.front();
                if let Some(palette) = &mut self.app.palette {
                    let count = commands::matching(&palette.query, front, &self.app.text).len();
                    // Clamped rather than wrapped, like every other list here.
                    palette.selected = palette
                        .selected
                        .saturating_add_signed(by as isize)
                        .min(count.saturating_sub(1));
                }
                Task::none()
            }

            Message::PaletteAccepted => {
                let Some(palette) = &self.app.palette else {
                    return Task::none();
                };
                let chosen = commands::matching(&palette.query, self.app.front(), &self.app.text)
                    .get(palette.selected)
                    .and_then(|command| (command.message)(self.app.front()));

                // Closed first, and whatever it chose dispatched as an ordinary
                // message: the palette runs the same command the keyboard does,
                // rather than a second implementation of it.
                self.app.palette = None;
                match chosen {
                    Some(message) => Task::done(message),
                    None => Task::none(),
                }
            }

            Message::ShortcutsRequested => {
                self.app.shortcuts_open = true;
                Task::none()
            }

            Message::ShortcutsDismissed => {
                self.app.shortcuts_open = false;
                Task::none()
            }

            Message::ThemeChosen(name) => {
                // Applied immediately: a theme you have to restart to see is a
                // theme you cannot choose between.
                if name == crate::theme::Theme::SYSTEM_NAME {
                    self.app.follows_system = true;
                    return Task::none();
                }
                match self.app.themes.iter().find(|t| t.name == name).cloned() {
                    Some(theme) => {
                        self.app.theme = theme;
                        self.app.follows_system = false;
                    }
                    None => tracing::warn!(requested = name, "unknown theme name"),
                }
                Task::none()
            }

            Message::AlertToggled(which) => {
                which.toggle(&mut self.app.alerts);
                Task::none()
            }

            Message::HeldNotificationsDue => {
                self.app.notify_held();
                Task::none()
            }

            Message::TestNotificationRequested => {
                self.test_notification();
                Task::none()
            }

            Message::NotificationClicked(subject) => self.notification_clicked(subject),

            Message::QuietHoursToggled => {
                let quiet = &mut self.app.alerts.quiet_hours;
                quiet.enabled = !quiet.enabled;
                Task::none()
            }

            Message::UpdateCheckToggled => {
                self.app.check_for_updates = !self.app.check_for_updates;
                Task::none()
            }

            Message::PanicReportsToggled => {
                self.app.panic_reports = !self.app.panic_reports;
                Task::none()
            }

            Message::Layout(message) => self.update_layout(message),

            Message::ReduceMotionToggled => {
                self.app.reduce_motion = !self.app.reduce_motion;
                Task::none()
            }

            Message::RememberGeometryToggled => {
                // Nothing in this crate acts on it; the shell reads it back out
                // and decides what to write. Kept here because the panel that
                // owns every other setting lives here too.
                self.app.remember_geometry = !self.app.remember_geometry;
                Task::none()
            }

            Message::ToolsFound(installed) => {
                self.app.installed = installed;
                Task::none()
            }

            Message::ToolChosen(kind, id) => {
                self.app.tools.set(kind, id);
                Task::none()
            }

            Message::GitChosen(preference) => {
                self.app.git.preference = preference;
                crate::git::choose(&self.app.git)
            }

            Message::GitFound(found) => {
                self.app.git.used = found.or(self.app.git.used.take());
                Task::none()
            }

            Message::RepositoryMuteToggled(repository) => {
                let muted = &mut self.app.alerts.muted;
                match muted.iter().position(|m| *m == repository) {
                    Some(at) => {
                        muted.remove(at);
                    }
                    // Kept sorted, because this list is written to a file people
                    // read and edit, and an order that depends on the sequence
                    // somebody clicked in is noise in a diff.
                    None => {
                        muted.push(repository);
                        muted.sort();
                    }
                }
                Task::none()
            }

            Message::QuietHourChosen(bound, hour) => {
                let quiet = &mut self.app.alerts.quiet_hours;
                match bound {
                    crate::message::QuietBound::From => quiet.from = hour,
                    crate::message::QuietBound::To => quiet.to = hour,
                }
                Task::none()
            }

            Message::OpenDialogRequested => {
                pick_folder(self.app.text.get("picker.open").to_owned()).map(
                    |picked| match picked {
                        Some(path) => Message::OpenRepository(path),
                        // A cancelled picker is not an event worth reporting.
                        None => Message::ToastDismissed(u64::MAX),
                    },
                )
            }

            Message::OpenRepository(path) => {
                // Already open: switch to its tab rather than opening a second
                // copy. Two tabs on one repository would each hold their own
                // idea of its state, and the one you were not looking at would
                // be wrong the moment you committed in the other.
                if let Some(at) = self.app.repos.iter().position(|repo| repo.path == path) {
                    return self.update(Message::RepositorySelected(at));
                }

                // Said on screen while it happens. Opening a hundred thousand
                // commits spends over a second in the walk alone, and until now
                // the window sat on whatever it was showing before with nothing
                // to say a repository was on its way.
                let id = self.app.next_opening_id();
                self.app.opening.push(crate::state::Opening {
                    id,
                    path: path.clone(),
                    phase: crate::state::OpenPhase::Opening,
                });
                self.app.unproven.push((id, path.clone()));
                opening(id, path, self.known_repositories())
            }

            Message::OpeningProgress(id, phase) => {
                if let Some(opening) = self.app.opening.iter_mut().find(|o| o.id == id) {
                    opening.phase = phase;
                }
                Task::none()
            }

            Message::OpeningFinished(id) => {
                self.app.opening.retain(|opening| opening.id != id);
                // Beside what follows, and not before it.
                Task::perform(async { tokio::time::sleep(PROVEN).await }, move |()| {
                    Message::OpeningProven(id)
                })
            }

            Message::OpeningProven(id) => {
                self.app.unproven.retain(|(unproven, _)| *unproven != id);
                Task::none()
            }

            Message::RepositoryOpened(result) => match *result {
                Ok(opened) => {
                    let opened = self.insert_repository(opened);
                    let all = (0..self.app.repos.len()).map(|index| self.refresh_index(index));
                    Task::batch([opened].into_iter().chain(all))
                }
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },

            Message::RepositorySelected(index) => {
                if index < self.app.repos.len() {
                    self.app.active = Some(index);
                    self.app.remember_active();
                }
                Task::none()
            }

            Message::RepositoryForgotten(path) => {
                self.app.recents.retain(|recent| *recent != path);
                self.leave_workspaces();
                Task::none()
            }

            Message::CloseRepository(index) => {
                if index >= self.app.repos.len() {
                    return Task::none();
                }
                let mut closed = self.app.repos.remove(index);
                let path = std::mem::take(&mut closed.path);
                elsewhere(closed);
                let closed = path;
                self.leave_workspaces();

                // The neighbour, not the last tab. Closing the first of three
                // and landing on the third is the kind of jump that makes you
                // lose your place.
                self.app.active = match self.app.repos.len() {
                    0 => None,
                    len => Some(index.min(len - 1)),
                };
                self.app.remember_active();
                self.sum_up_again(&closed)
            }

            Message::ToastDismissed(id) => {
                self.app.update_dismissed(id);
                self.app.dismiss_toast(id);
                Task::none()
            }

            Message::ToastCopied(id) => {
                let Some(toast) = self.app.toasts.iter().find(|t| t.id == id) else {
                    return Task::none();
                };
                // All of it: the details alone are often a wall of stderr with no
                // statement of what was being attempted.
                let parts = [&toast.summary, &toast.advice, &toast.details];
                let parts = parts.into_iter().filter(|part| !part.is_empty());
                let text = parts.cloned().collect::<Vec<_>>().join("\n\n");
                Task::request(UiRequest::Copy(text))
            }

            Message::ForgeClientBuilt(client, restored) => {
                self.app.forge.client = Some(client);
                match *restored {
                    Ok(identity) => {
                        self.app.forge.identity = identity;
                        // Every repository already open was opened before the
                        // keychain had been read, so none of them has asked for
                        // its pull requests yet.
                        self.poll_every_repository()
                    }
                    Err(error) => {
                        // The one failure that is not worth a toast: on a machine
                        // with no keychain there is nothing to retry and nothing
                        // to dismiss. The panel says so where a user would look
                        // for pull requests, which is where the question arises.
                        self.app.forge.no_keychain = error.kind == ErrorKind::NoKeychain;
                        if !self.app.forge.no_keychain {
                            self.app.toast(&error);
                        }
                        Task::none()
                    }
                }
            }

            Message::ConnectRequested => {
                self.app.settings_open = true;
                self.app.settings_on_account = true;
                Task::none()
            }

            Message::DeviceFlowRequested => match self.app.forge.client.clone() {
                Some(client) => {
                    self.app.forge.sign_in = SignIn::Asking;
                    forge::device_flow(client)
                }
                None => Task::none(),
            },

            Message::DeviceCodeIssued(code) => {
                self.app.forge.sign_in = SignIn::Code(*code);
                Task::none()
            }

            Message::DeviceCodeDismissed => {
                self.app.forge.sign_in = SignIn::Idle;
                Task::none()
            }

            Message::TokenSubmitted(token) => match self.app.forge.client.clone() {
                Some(client) => {
                    self.app.forge.sign_in = SignIn::Asking;
                    forge::with_token(client, token)
                }
                None => Task::none(),
            },

            Message::ForgeConnected(result) => {
                // Cleared either way: the code is spent once the flow resolves,
                // and leaving it up after a refusal would show a code that can
                // no longer be typed.
                let before = std::mem::take(&mut self.app.forge.sign_in);

                match *result {
                    Ok(identity) => {
                        let changed =
                            !forge::same_identity(self.app.forge.identity.as_ref(), &identity);
                        if changed {
                            for repo in &mut self.app.repos {
                                repo.prs.forget();
                            }
                        }
                        self.app.forge.identity = Some(identity);
                        self.poll_every_repository()
                    }
                    Err(error) => {
                        // Said where the button was, and what has the attention.
                        // Of a code that was cancelled, nobody waits for the end.
                        if !matches!(before, SignIn::Idle) {
                            self.app.forge.sign_in = SignIn::Refused(error);
                        }
                        Task::none()
                    }
                }
            }

            Message::DisconnectRequested => match self.app.forge.client.clone() {
                Some(client) => forge::sign_out(client),
                None => Task::none(),
            },

            Message::ForgeSignedOut(result) => {
                if let Err(error) = *result {
                    self.app.toast(&error);
                    return Task::none();
                }

                self.app.forge.identity = None;
                self.app.forge.sign_in = SignIn::Idle;
                for repo in &mut self.app.repos {
                    repo.prs.items.clear();
                    repo.prs.state = PrState::Idle;
                    // Signing in as somebody else makes every role different,
                    // and that difference is not news about the pull requests.
                    repo.prs.forget();
                }
                // A pull request in the detail pane came from a session that no
                // longer exists, so it goes with it.
                for repo in &mut self.app.repos {
                    if matches!(repo.selection, Some(Selection::PullRequest(_))) {
                        repo.selection = None;
                        repo.detail = DetailPane::Empty;
                    }
                }
                Task::none()
            }

            Message::OpenUrl(url) => forge::open_url(url),

            Message::OpenUrlFailed(error) => {
                self.app.toast(&error);
                Task::none()
            }

            Message::WindowFocused(focused) => {
                self.app.focused = focused;
                // Others may have worked there meanwhile, and nobody watches it.
                match focused {
                    true => self.look_around_again(),
                    false => Task::none(),
                }
            }

            Message::Workspace(message) => self.update_workspace(*message),
            Message::Update(message) => self.update_updates(*message),

            Message::ConfirmationAccepted => match self.app.confirming.take() {
                Some(confirmation) => Task::done(*confirmation.action),
                None => Task::none(),
            },

            Message::ConfirmationDismissed => {
                self.app.confirming = None;
                Task::none()
            }

            // The sheet closes as the action goes out. Anything else leaves it
            // sitting over whatever the action produced — including a toast saying
            // the action failed, which is the one thing the user needs to read.
            Message::SheetChosen(action) => {
                self.app.sheet = None;
                Task::done(*action)
            }

            Message::SheetStepped(delta) => {
                if let Some(sheet) = &mut self.app.sheet {
                    sheet.step(delta);
                }
                Task::none()
            }

            Message::SheetAccepted => match self.app.sheet.as_ref().and_then(ActionSheet::chosen) {
                // Nothing highlighted yet, so nothing is chosen. A sheet whose
                // rows include "Delete" must not act on a bare `Enter`.
                None => Task::none(),
                Some(message) => Task::done(Message::SheetChosen(Box::new(message))),
            },

            Message::DiffFitted { is_narrow } => {
                self.app.diff_is_narrow = is_narrow;
                Task::none()
            }

            Message::SheetDismissed => {
                self.app.sheet = None;
                Task::none()
            }

            Message::ClonePromptRequested => {
                let prompt = commands::clone_prompt(&self.app.text);
                Task::done(Message::PromptRequested(Box::new(prompt)))
            }

            Message::PromptRequested(prompt) => {
                self.app.prompt = Some(*prompt);

                // The cursor lands in the first field without the user having to
                // click the thing they just asked for.
                Task::request(UiRequest::Focus(PROMPT_FIELD_IDS[0]))
            }

            Message::PromptChanged(field, value) => {
                if let Some(prompt) = &mut self.app.prompt
                    && let Some(field) = prompt.fields.get_mut(field)
                {
                    field.value = value;
                }
                Task::none()
            }

            Message::PromptAccepted => {
                // Taken rather than borrowed: the prompt closes whether or not it
                // produced an action, and leaving it up after `Enter` would invite
                // the same branch being created twice.
                let Some(prompt) = self.app.prompt.take() else {
                    return Task::none();
                };
                match self.prompt_action(&prompt) {
                    Some(message) => Task::done(message),
                    None => Task::none(),
                }
            }

            Message::PromptFieldStepped => {
                // Which field has focus is the view's to know, so this asks it to
                // move focus on rather than tracking it here.
                Task::request(UiRequest::FocusNext)
            }

            Message::PromptDismissed => {
                self.app.prompt = None;
                Task::none()
            }

            // Asking for the folder with the platform's own picker rather than a
            // second text field: pointing at a directory beats typing a path, and
            // the picker is the one part of this the OS does better.
            Message::CloneRequested(url) => {
                pick_folder(self.app.text.get("picker.clone").to_owned())
                    .map(move |picked| Message::CloneDestinationPicked(url.clone(), picked))
            }

            Message::CloneDestinationPicked(url, Some(parent)) => {
                if self.cloning.is_some() {
                    return Task::none();
                }

                // The repository lands in a folder named after it, inside the one
                // that was picked — cloning straight into a directory the user
                // chose for other reasons is how a home folder gets a `.git`.
                let into = parent.join(repository_name(&url));
                let cancel = CancelToken::new();
                let label = self
                    .app
                    .text
                    .fill("operation.clone", &[("path", &into.display())]);
                self.cloning = Some(Operation {
                    id: 0,
                    label: label.clone(),
                    cancel: cancel.clone(),
                    progress: None,
                });

                cloning_into(url, into, label, cancel)
            }

            // A cancelled picker is not an event worth reporting.
            Message::CloneDestinationPicked(_, None) => Task::none(),

            // One that never opened is: the button would seem to do nothing.
            Message::FolderPickerFailed(why) => {
                self.app.toast(&UiError {
                    kind: ErrorKind::NoFolderPicker,
                    ..UiError::new("the folder picker did not open", why)
                });
                Task::none()
            }

            Message::CloneProgress(update) => {
                if let Some(cloning) = &mut self.cloning {
                    cloning.progress = Some(update);
                }
                Task::none()
            }

            Message::CloneFinished(result) => {
                self.cloning = None;
                match *result {
                    // The reward for cloning is the repository, so it opens.
                    Ok(path) => Task::done(Message::OpenRepository(path)),
                    Err(error) => {
                        // Cancelling is what was asked for, and it leaves nothing.
                        if !matches!(error.kind, ErrorKind::Cancelled { .. }) {
                            self.app.toast(&error);
                        }
                        Task::none()
                    }
                }
            }

            Message::Asked(asking) => {
                self.app.asking.push_back(*asking);
                Task::none()
            }

            Message::Answered(id, answer) => self.answer(id, Answer::Given(answer)),
            Message::Trusted(id) => self.answer(id, Answer::Given(asking::yes())),
            Message::AnswerRefused => match self.app.asking.front().map(|asking| asking.id) {
                Some(id) => self.answer(id, Answer::Cancelled),
                None => Task::none(),
            },

            Message::AskedTooLong(id) => {
                self.app.asking.retain(|asking| asking.id != id);
                Task::none()
            }

            Message::CloneCancelled => {
                if let Some(cloning) = &self.cloning {
                    cloning.cancel.cancel();
                }
                Task::none()
            }

            Message::Repo(index, message) => {
                // Read again after the files were: the one that is open may
                // have been saved.
                let again = matches!(message, RepoMessage::StatusLoaded(_));
                let serial = self.app.repos.get(index).map(|repo| repo.serial);
                let fetched = matches!(message, RepoMessage::OperationFinished(..));
                let task = self.update_repo(index, message);
                let task = match self.app.repos.get(index) {
                    Some(repo) if fetched => Task::batch([task, self.sum_up_again(&repo.path)]),
                    _ => task,
                };
                let task = match self.diffs_task(index) {
                    Some(read) => Task::batch([task, read]),
                    None => task,
                };
                let task = match self.preview_task(index, again) {
                    Some(preview) => Task::batch([task, preview]),
                    None => task,
                };
                let task = match self.whitespace_task(index, again) {
                    Some(read) => Task::batch([task, read]),
                    None => task,
                };
                Self::begun(serial, task)
            }

            Message::Begun(serial, message) => {
                let place = |repo: &OpenRepo| repo.serial == serial;
                match (self.app.repos.iter().position(place), *message) {
                    (Some(index), Message::Repo(_, message)) => {
                        self.update(Message::Repo(index, message))
                    }
                    // It was closed meanwhile, and nobody waits for it.
                    (None, Message::Repo(..)) => Task::none(),
                    (_, message) => self.update(message),
                }
            }
        }
    }

    /// Ties what comes of `task` to a repository and not to its place in the list. One
    /// that is closed gives its place to the next, which would get what was read of it.
    fn begun(serial: Option<u64>, task: Task<Message>) -> Task<Message> {
        match serial {
            Some(serial) => task.map(move |message| Message::Begun(serial, Box::new(message))),
            None => task,
        }
    }

    fn insert_repository(&mut self, opened: OpenedRepository) -> Task<Message> {
        let index = self.app.repos.len();
        self.next_operation_id += 1;
        let serial = self.next_operation_id;

        let mut graph = GraphView {
            total: opened.total,
            loading_more: opened.first_page.len() < opened.total,
            viewport_rows: 40,
            ..GraphView::default()
        };
        graph.append(opened.first_page);

        // One that is around others opens on what there is to say of them.
        let around = |one: &hidegit_core::Workspace| one.root == opened.path;
        // Also when they are only on their way.
        let made = self.app.workspaces.iter();
        let is_made = made.into_iter().any(|one| one.root.path == opened.path);
        let selection = match is_made || opened.workspace.as_ref().is_some_and(around) {
            true => Selection::Overview,
            false => Selection::WorkingDirectory,
        };
        // Read before the remotes move into the repository.
        let mut prs = PrPanel {
            origin: forge::Origin::of(&opened.remotes),
            ..PrPanel::default()
        };
        prs.settle(&self.app.forks, self.app.forge.login());

        // Said on the way in, because the symptom arrives before any question
        // does: an LFS repository checked out without the tool has pointer
        // files where its content should be, which reads as corruption. Naming
        // what is missing is the whole fix.
        if opened.needs_lfs {
            self.app.note("toast.lfs.title", "toast.lfs.body", &[]);
        }

        let path = opened.path.clone();
        self.app.remember(path.clone());
        self.app.repos.push(OpenRepo {
            path: opened.path,
            backend: opened.backend,
            head: opened.head,
            refs: opened.refs,
            state: opened.state,
            status: opened.status.into(),
            stashes: opened.stashes,
            remotes: opened.remotes,
            submodules: opened.submodules,
            worktrees: opened.worktrees,
            divergence: HashMap::new(),
            serial,
            rereading: Default::default(),
            reading_status: Default::default(),
            pending: None,
            work: None,
            graph,
            areas: opened.areas.into(),
            below: None,
            changes_in: None,
            selection: Some(selection.clone()),
            detail: DetailPane::Empty,
            preview: None,
            without_whitespace: crate::whitespace::Without::default(),
            asked: crate::shown_diffs::Asked::default(),
            diff_mode: crate::state::DiffMode::default(),
            hunk: 0,
            ticks: Default::default(),
            files: Default::default(),
            draft: Draft::default(),
            last_commit: None,
            prs,
            resolver: None,
            whole: None,
            parked: Vec::new(),
            plan: None,
            rewords: Default::default(),
            blame: None,
            search: None,
            reflog: None,
            file_filter: String::new(),
        });
        self.app.active = Some(index);

        let tasks = Task::batch([
            self.checkpoint_task(index),
            self.load_more_task(index),
            self.divergence_task(index),
            self.poll_task(index),
            self.found_around(&path, opened.workspace),
            match selection {
                // There is nothing to load for it.
                Selection::Overview => Task::none(),
                selection => Task::done(Message::Repo(index, RepoMessage::Selected(selection))),
            },
        ]);
        Self::begun(Some(serial), tasks)
    }

    /// Answers the question on screen, which makes room for the next one.
    fn answer(&mut self, id: u64, answer: Answer) -> Task<Message> {
        if let Some(asking) = self.app.asking.pop_front_if(|asking| asking.id == id) {
            asking.reply(answer);
        }
        Task::none()
    }

    /// A drag on a pane divider, wherever it was raised from.
    ///
    /// The arithmetic is [`crate::layout::Layout`]'s; what happens here is the
    /// mapping from each message onto one of its methods. Nothing is loaded,
    /// nothing is written, and no graph is drawn again — a divider drag is the cheapest message in the application, and
    /// during a drag it arrives on every frame.
    fn update_layout(&mut self, message: LayoutMessage) -> Task<Message> {
        match message {
            LayoutMessage::Grabbed(split, extent) => self.app.layout.grab(split, extent),
            LayoutMessage::Dragged(x) => self.app.layout.drag_to(x),
            LayoutMessage::Released => self.app.layout.release(),
            LayoutMessage::Reset(split) => self.app.layout.reset(split),
            LayoutMessage::HistoryWidened(wide) => self.app.layout.widen_history(wide),
        }

        Task::none()
    }

    /// What [`Self::update_repo`] does, but for saying that it is under way.
    pub(crate) fn do_in_repo(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };

        let message = match message {
            RepoMessage::Allowed(message) => *message,
            message => {
                if let Some(by) = incoming(repo, &message) {
                    let backend = Arc::clone(&repo.backend);
                    return blocking(move || backend.overwrites(&by)).map(move |found| {
                        let then = Box::new(message.clone());
                        let found = RepoMessage::OverwritesFound(Box::new(found), then);
                        Message::Repo(index, found)
                    });
                }
                message
            }
        };

        match message {
            RepoMessage::Allowed(_) => Task::none(),

            RepoMessage::OverwritesFound(found, then) => {
                let go = Message::Repo(index, RepoMessage::Allowed(then));
                match *found {
                    Ok(files) if files.is_empty() => Task::done(go),
                    Ok(files) => {
                        self.app.confirming = Some(ask_to_overwrite(&files, &self.app.text, go));
                        Task::none()
                    }
                    // Git has the better words for a branch that is not there.
                    Err(error) => {
                        tracing::warn!(error = error.summary, "going ahead without looking");
                        Task::done(go)
                    }
                }
            }

            RepoMessage::WriteFinished(result) => {
                match *result {
                    // Success has no message of its own: the refresh that
                    // follows is the result, and a toast saying "staged" for
                    // every click would be noise.
                    Ok(()) => Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    )),
                    Err(error) => {
                        self.app.toast(&error);
                        // It may have got part of the way.
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                }
            }

            // Seen to by `crate::working`, around all of this.
            RepoMessage::WorkNoticed(_) => Task::none(),

            RepoMessage::Selected(..)
            | RepoMessage::HistoryNarrowed(..)
            | RepoMessage::AreaRead(..)
            | RepoMessage::ChangesNarrowed(..)
            | RepoMessage::GraphScrolled(..)
            | RepoMessage::GraphScrolledTo(..)
            | RepoMessage::Reflog(..)
            | RepoMessage::SelectionMoved(..)
            | RepoMessage::DiffModeToggled
            | RepoMessage::HunkStepped(..)
            | RepoMessage::FileSelected(..)
            | RepoMessage::FileFilterChanged(..)
            | RepoMessage::ViewportChanged(..)
            | RepoMessage::CommitsLoaded(..)
            | RepoMessage::CheckpointsBuilt(..)
            | RepoMessage::DetailLoaded(..)
            | RepoMessage::StatusLoaded(..)
            | RepoMessage::DivergenceLoaded(..)
            | RepoMessage::WhitespaceToggled
            | RepoMessage::DiffsRead(..)
            | RepoMessage::WhitespaceRead(..)
            | RepoMessage::PreviewLoaded(..)
            | RepoMessage::OpenIn(..)
            | RepoMessage::RepositoryChanged(..)
            | RepoMessage::Refreshed(..) => self.reading(index, message),

            RepoMessage::DiscardSelectedRequested
            | RepoMessage::StageToggleRequested
            | RepoMessage::StageToggleResolved(..)
            | RepoMessage::Ticked(..)
            | RepoMessage::TicksWritten(..)
            | RepoMessage::StageRequested(..)
            | RepoMessage::StageConfirmed(..)
            | RepoMessage::UnstageRequested(..)
            | RepoMessage::Ignored(..)
            | RepoMessage::DiscardRequested(..)
            | RepoMessage::DiscardAllRequested(..)
            | RepoMessage::DiscardConfirmed(..)
            | RepoMessage::DiscardAllConfirmed(..)
            | RepoMessage::StagingRowSelected(..)
            | RepoMessage::LinesPicked(..)
            | RepoMessage::HunkDiscardRequested(..)
            | RepoMessage::SelectedLinesDiscardRequested
            | RepoMessage::PatchDiscardConfirmed(..)
            | RepoMessage::HunkStageRequested(..)
            | RepoMessage::SelectedLinesStageRequested => self.staging(index, message),

            RepoMessage::CheckoutRequested(..)
            | RepoMessage::BranchCreateRequested { .. }
            | RepoMessage::BranchRenameRequested { .. }
            | RepoMessage::BranchDeleteRequested { .. }
            | RepoMessage::BranchDeleteConfirmed { .. }
            | RepoMessage::WorktreeRemoveRequested { .. }
            | RepoMessage::WorktreeRemoveConfirmed { .. }
            | RepoMessage::WorktreeDestinationRequested(..)
            | RepoMessage::WorktreeDestinationPicked(..)
            | RepoMessage::WorktreePruneRequested
            | RepoMessage::StashRequested(..)
            | RepoMessage::StashFinished(..)
            | RepoMessage::StashDropRequested(..)
            | RepoMessage::StashDropConfirmed(..)
            | RepoMessage::TagCreateRequested { .. }
            | RepoMessage::TagDeleteRequested(..)
            | RepoMessage::TagDeleteConfirmed(..) => self.references(index, message),

            RepoMessage::SubmoduleUpdateRequested { .. }
            | RepoMessage::FetchRequested
            | RepoMessage::PullRequested
            | RepoMessage::PullAllowed(..)
            | RepoMessage::PushRequested { .. }
            | RepoMessage::PushChosen { .. }
            | RepoMessage::PushConfirmed { .. }
            | RepoMessage::OperationProgress(..)
            | RepoMessage::OperationFinished(..)
            | RepoMessage::OperationCancelled
            | RepoMessage::RemoteAddRequested { .. }
            | RepoMessage::RemoteUrlChangeRequested { .. }
            | RepoMessage::RemoteRemoveRequested(..)
            | RepoMessage::RemoteRemoveConfirmed(..)
            | RepoMessage::TagPushRequested { .. } => self.remotes(index, message),

            RepoMessage::SearchRequested
            | RepoMessage::SearchDismissed
            | RepoMessage::SearchChanged(..)
            | RepoMessage::SearchDebounceElapsed(..)
            | RepoMessage::SearchFinished { .. }
            | RepoMessage::SearchStepped(..)
            | RepoMessage::SearchAccepted(..)
            | RepoMessage::BlameRequested { .. }
            | RepoMessage::BlameLoaded(..)
            | RepoMessage::BlameDismissed => self.searching(index, message),

            RepoMessage::CommitActionsRequested(..)
            | RepoMessage::BranchDropped { .. }
            | RepoMessage::MergeRequested(..)
            | RepoMessage::MergeFinished(..)
            | RepoMessage::RebaseRequested { .. }
            | RepoMessage::RebaseFound { .. }
            | RepoMessage::RebaseConfirmed { .. }
            | RepoMessage::RebasePlanRequested(..)
            | RepoMessage::RebasePlanLoaded(..)
            | RepoMessage::PlanRowSelected(..)
            | RepoMessage::PlanActionChosen(..)
            | RepoMessage::PlanMessageChanged(..)
            | RepoMessage::PlanRowDragStarted(..)
            | RepoMessage::PlanRowDraggedOver(..)
            | RepoMessage::PlanRowDropped
            | RepoMessage::PlanRowMoved(..)
            | RepoMessage::PlanDismissed
            | RepoMessage::PlanStarted
            | RepoMessage::CherryPickRequested(..)
            | RepoMessage::MergePickConfirmed(..)
            | RepoMessage::RevertRequested(..)
            | RepoMessage::MergeRevertConfirmed(..)
            | RepoMessage::ResetRequested { .. }
            | RepoMessage::HardResetFound { .. }
            | RepoMessage::ResetConfirmed { .. } => self.rewriting(index, message),

            RepoMessage::ConflictOpenRequested(..)
            | RepoMessage::ConflictReadAgain
            | RepoMessage::ConflictWholeRequested
            | RepoMessage::ConflictWholeLoaded(..)
            | RepoMessage::ConflictTaken(..)
            | RepoMessage::ConflictTakenAsIs
            | RepoMessage::ConflictFileLoaded(..)
            | RepoMessage::ConflictResolved(..)
            | RepoMessage::ConflictUndone
            | RepoMessage::ConflictLeftRequested
            | RepoMessage::ConflictStepped(..)
            | RepoMessage::ConflictEditToggled
            | RepoMessage::ConflictEdited(..)
            | RepoMessage::ConflictMarkedResolved
            | RepoMessage::ConflictSaved(..)
            | RepoMessage::SequenceControlRequested(..)
            | RepoMessage::SequenceAbortConfirmed
            | RepoMessage::SequenceFinished(..) => self.resolving(index, message),

            RepoMessage::SubjectChanged(..)
            | RepoMessage::BodyChanged(..)
            | RepoMessage::AmendToggled(..)
            | RepoMessage::AmendedRead(..)
            | RepoMessage::SignOffToggled(..)
            | RepoMessage::EditingChanged(..)
            | RepoMessage::CommitRequested
            | RepoMessage::CommitAndPushRequested
            | RepoMessage::CommitAllRequested
            | RepoMessage::CommitAllConfirmed
            | RepoMessage::Committed(..)
            | RepoMessage::UndoCommitRequested
            | RepoMessage::CommitUndone(..) => self.committing(index, message),

            RepoMessage::PrsRefreshRequested
            | RepoMessage::PrsOfForkChosen(..)
            | RepoMessage::PrsLoaded(..)
            | RepoMessage::PrEndingLoaded(..)
            | RepoMessage::PrDetailLoaded(..)
            | RepoMessage::PrOpenRequested(..)
            | RepoMessage::PrCreateRequested { .. }
            | RepoMessage::PrToBrowser(..)
            | RepoMessage::PrFound(..)
            | RepoMessage::PrCreated(..) => self.pulls(index, message),
        }
    }

    /// The clone in flight, if any.
    pub fn cloning(&self) -> Option<&Operation> {
        self.cloning.as_ref()
    }

    /// Whether Git is at work, on a repository or on a clone.
    pub(crate) fn is_at_work(&self) -> bool {
        let mut repos = self.app.repos.iter();
        self.cloning.is_some()
            || repos.any(|repo| repo.pending.is_some() || repo.is_writing())
            // Also in one that is not open.
            || self.app.workspaces.iter().any(crate::workspaces::Workspace::is_under_way)
    }

    /// What should be running, given what is on screen.
    pub fn running(&self) -> Vec<Running> {
        // One watch per open repository, so a change made in an editor or by a
        // `git` command in a terminal refreshes the view on its own.
        let watches = self.app.repos.iter().enumerate().map(|(index, repo)| {
            Running::Watch(watcher::Target {
                index,
                workdir: repo.path.clone(),
                git_dir: repo.backend.git_dir().to_path_buf(),
            })
        });

        // One timer per repository that has something to poll.
        let now = time::OffsetDateTime::now_utc();
        let total = self.app.repos.len();
        let activity = self.app.activity();
        let connected = self.app.forge.is_connected();

        let polls = self
            .app
            .repos
            .iter()
            .enumerate()
            .filter(|(_, repo)| connected && repo.prs.repo.is_some())
            .map(|(index, repo)| Running::Poll {
                index,
                every: alerts::interval(index, total, &repo.prs.schedule, activity, now),
            });

        let updates = self.app.check_for_updates.then_some(Running::Updates);
        let clicks = self.app.clicks.clone().map(Running::Clicks);

        (watches.chain(polls).chain(updates).chain(clicks)).collect()
    }
}

/// Git's own word for the operation in progress, for the sentences around it.
///
/// Lowercase because every use is mid-sentence — "Abort the rebase?" — and
/// [`RepoState`]'s own labels are title-case for the banner.
pub(crate) fn operation_verb(state: RepoState) -> &'static str {
    match state {
        RepoState::Merging => "merge",
        RepoState::Rebasing => "rebase",
        RepoState::CherryPicking => "cherry-pick",
        RepoState::Reverting => "revert",
        RepoState::Bisecting => "bisect",
        RepoState::Clean => "operation",
    }
}

/// The path the staging view currently has open, and which list it is in.
///
/// Reads the path out of `status` rather than the diff, because an untracked
/// file has no diff to read it from.
pub(crate) fn selected_path(repo: &OpenRepo) -> Option<(Section, PathBuf)> {
    let DetailPane::WorkingDirectory {
        selected: Some(row),
        ..
    } = &repo.detail
    else {
        return None;
    };

    let path = match row.section {
        Section::Staged => repo.status.staged.get(row.index).map(|c| c.path.clone()),
        Section::Unstaged => repo.status.unstaged.get(row.index).map(|c| c.path.clone()),
        Section::Untracked => repo.status.untracked.get(row.index).cloned(),
        Section::Conflicted => repo
            .status
            .conflicted
            .get(row.index)
            .map(|c| c.path.clone()),
    }?;

    Some((row.section, path))
}

/// Borrows owned paths for the `&[&Path]` the backend takes.
pub(crate) fn borrowed(paths: &[PathBuf]) -> Vec<&std::path::Path> {
    paths.iter().map(PathBuf::as_path).collect()
}

/// What `message` brings into the working directory, for those that are to be
/// looked up before they run.
fn incoming(repo: &OpenRepo, message: &RepoMessage) -> Option<Incoming> {
    Some(match message {
        RepoMessage::CheckoutRequested(target) if repo.can_switch_branches() => {
            Incoming::Checkout(target.clone())
        }
        RepoMessage::MergeRequested(from) => Incoming::Merge(from.clone()),
        // A merge is asked about first, and looked up when that is accepted.
        RepoMessage::CherryPickRequested(id) | RepoMessage::RevertRequested(id)
            if repo.graph.is_merge(*id) =>
        {
            return None;
        }
        RepoMessage::CherryPickRequested(id) | RepoMessage::MergePickConfirmed(id) => {
            Incoming::CherryPick(vec![*id])
        }
        RepoMessage::RevertRequested(id) | RepoMessage::MergeRevertConfirmed(id) => {
            Incoming::Revert(vec![*id])
        }
        RepoMessage::StashRequested(StashOp::Apply(id) | StashOp::Pop(id)) => Incoming::Stash(*id),
        RepoMessage::PlanStarted => {
            let plan = repo.plan.as_ref().filter(|plan| plan.blocked().is_none())?;
            Incoming::Rebase {
                onto: plan.onto.clone(),
                ordinary: false,
            }
        }
        RepoMessage::SequenceControlRequested(control) if *control != SequenceControl::Abort => {
            Incoming::Control(*control)
        }
        RepoMessage::SequenceAbortConfirmed => Incoming::Control(SequenceControl::Abort),
        _ => return None,
    })
}

/// The files that would be replaced, for a question that is asked either way. None
/// when that cannot be told, which is logged.
async fn looked(backend: Arc<dyn GitBackend>, by: Incoming) -> Vec<PathBuf> {
    let found = tokio::task::spawn_blocking(move || backend.overwrites(&by)).await;
    match found {
        Ok(Ok(files)) => files,
        Ok(Err(error)) => {
            tracing::warn!(%error, "could not tell what would be written over");
            Vec::new()
        }
        Err(error) => {
            tracing::warn!(%error, "could not tell what would be written over");
            Vec::new()
        }
    }
}

/// For a message that [`Hidegit::do_in_repo`] sends to a file that has no arm for it.
fn unanswered(message: &RepoMessage) -> Task<Message> {
    debug_assert!(false, "nothing answers {message:?}");
    tracing::error!("a message was left without an answer");
    Task::none()
}

#[cfg(test)]
mod tests;
