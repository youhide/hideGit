//! `update`, and what the application wants running around it.
//!
//! The one rule this file exists to enforce: **nothing blocking runs here.**
//! `gix` calls and `git` subprocesses are blocking, so every one of them goes
//! through [`blocking`] onto tokio's blocking pool and comes back as another
//! message. `update` itself only ever touches memory.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::Arc;

use hidegit_core::ask::{self, Answer, Conversation};
use hidegit_core::conflict::Resolution;
use hidegit_core::graph::Checkpoints;
use hidegit_core::model::{
    DiffTarget, Discarded, Fates, FileDiffContent, Head, LogPage, ObjectId, RepoState, RevSpec,
    SubmoduleState,
};
use hidegit_core::ops::{
    CancelToken, CheckoutTarget, CommitOpts, FetchOpts, ForceMode, Incoming, MergeOpts,
    MergeOutcome, Patch, ProgressSink, ProgressUpdate, PullOpts, PullOutcome, PushSpec,
    RebaseAction, RebasePlan, Reconcile, ResetMode, SearchQuery, SequenceControl, SequenceOutcome,
    StartPoint, StashOp, StashOutcome, SubmoduleUpdate, TagSpec, WorktreeSpec,
};
use hidegit_core::patch::{self, Selection as PatchSelection};
use hidegit_core::reword;
use hidegit_core::watch::Change;
use hidegit_core::{GitBackend, GitError, HybridBackend};

use futures::channel::mpsc;
use futures::{StreamExt as _, stream};
use hidegit_forge::{NewPullRequest, WebTarget};

use crate::areas::Below;
use crate::asking::{self, AtTheWindow};
use crate::changes::{ChangedFile, is_folder};
use crate::i18n::Catalogue;
use crate::keyboard;
use crate::keymap::tab_for_digit;
use crate::message::{
    CommitLoad, ErrorKind, LayoutMessage, Message, OpenedRepository, OperationOutcome, Page,
    PrsLoad, Refreshed, RepoMessage, UiError,
};
use crate::preview::{self, Preview};
use crate::reflog::ReflogMessage;
use crate::running::Running;
use crate::state::{
    ActionSheet, App, Confirmation, DetailPane, Draft, GraphView, LastCommit, OpenRepo, Operation,
    PAGE_SIZE, PROMPT_FIELD_IDS, PrPanel, PrState, Prompt, PromptKind, PushTarget, RebaseEditor,
    Section, Selection, SignIn, UntilDropped,
};
use crate::task::{Task, UiRequest};
use crate::workspaces::WorkspaceMessage;
use crate::workspaces::making::MakingMessage;
use crate::workspaces::pulls::PullsMessage;
use crate::workspaces::tasks::TaskMessage;
use crate::{alerts, commands, conflicts, forge, tools, watcher};

/// How many search hits to stop at.
///
/// The list is scrolled, not paged, and a search matching ten thousand commits
/// needs narrowing rather than a longer list. The result says when it stopped
/// here, so the count is never mistaken for the whole answer.
const SEARCH_LIMIT: usize = 200;

/// How long the box has to go quiet before a query is searched for.
///
/// A search walks the whole history, so typing a ten-letter word used to order
/// ten of them. Short enough that a search still feels like it happens as you
/// type — comfortably inside the gap between deliberate keystrokes — and long
/// enough that the letters of one word collapse into a single walk.
const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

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

/// Runs `f` on tokio's blocking pool and delivers its result as a message.
///
/// The whole concurrency model in one function: `update` returns this, work
/// happens off the UI thread, completion arrives as a `Message`.
pub(crate) fn blocking<T, F>(f: F) -> Task<Result<T, UiError>>
where
    F: FnOnce() -> Result<T, GitError> + Send + 'static,
    T: Send + 'static,
{
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(f).await {
                Ok(result) => result.map_err(UiError::from),
                Err(join) => Err(UiError::new(
                    "a background Git operation panicked",
                    join.to_string(),
                )),
            }
        },
        |result| result,
    )
}

/// Gives back the memory of `what` on another thread. Of a hundred thousand commits, or of
/// the diffs of a thousand files, that takes longer than a frame may.
fn elsewhere<T: Send + 'static>(what: T) {
    std::thread::spawn(move || drop(what));
}

/// [`blocking`] for something that somebody has just started, on this machine.
///
/// They are asked what the `operation` needs: the key that signs a commit can be
/// locked, and the server of Git LFS can want a password. That it is under
/// way is said by [`crate::working`].
fn started<T, F>(
    operation: String,
    f: F,
    done: fn(usize, Result<T, UiError>) -> Message,
    index: usize,
) -> Task<Message>
where
    F: FnOnce() -> Result<T, GitError> + Send + 'static,
    T: Send + 'static,
{
    // Spawned on the stream's first poll, for the reason `streaming` gives.
    let start = async move {
        let (window, questions) = mpsc::unbounded();
        let worker = tokio::task::spawn_blocking(move || {
            let person = AtTheWindow { window, operation };
            ask::during(Conversation::with(person), f)
        });
        let ends = async move {
            let result = match worker.await {
                Ok(result) => result.map_err(UiError::from),
                Err(join) => Err(UiError::new(
                    "a background Git operation panicked",
                    join.to_string(),
                )),
            };
            done(index, result)
        };
        // The questions first: all of them were asked before the end.
        let first = |_: &mut ()| stream::PollNext::Left;
        stream::select_with_strategy(questions, stream::once(ends), first)
    };
    Task::stream(stream::once(start).flatten())
}

/// Feeds a [`ProgressSink`] into a channel the UI can await.
///
/// The adapter `hidegit-core` promises when it says progress goes through a trait
/// object so it stays free of any async runtime. `hidegit-core` reports; this
/// turns each report into a `Message`.
/// `futures`' channel rather than tokio's, because its receiver is already the
/// stream a `Task` wants and `unbounded_send` works from a blocking thread
/// without an async context.
struct ChannelSink<F> {
    window: mpsc::UnboundedSender<Message>,
    /// What a report is to the application.
    report: F,
    conversation: Conversation,
}

impl<F: Fn(ProgressUpdate) -> Message + Send + Sync> ChannelSink<F> {
    /// For the `operation` that somebody has just started, who is then there to be
    /// asked.
    fn new(window: mpsc::UnboundedSender<Message>, operation: String, report: F) -> Self {
        let person = AtTheWindow {
            window: window.clone(),
            operation,
        };
        Self {
            window,
            report,
            conversation: Conversation::with(person),
        }
    }
}

impl<F: Fn(ProgressUpdate) -> Message + Send + Sync> ProgressSink for ChannelSink<F> {
    fn report(&self, update: ProgressUpdate) {
        // A closed receiver means the UI stopped listening. The work carries on —
        // it is cancellation that stops it, not a missing audience.
        let _ = self.window.unbounded_send((self.report)(update));
    }

    fn conversation(&self) -> Option<&Conversation> {
        Some(&self.conversation)
    }
}

/// Runs a long operation, delivering its progress and then its result.
///
/// The difference from [`blocking`] is that this yields *many* messages. A network
/// operation is a one-shot, so it is a `Task::stream` rather than something on the
/// list in [`Hidegit::running`]: the stream ends when the work does.
///
/// The sink is moved into the blocking closure, so the sender is dropped exactly
/// when the work returns — which is what tells the stream to stop waiting for
/// progress and go and collect the result.
fn streaming<F>(
    index: usize,
    id: u64,
    operation: String,
    cancel: CancelToken,
    f: F,
) -> Task<Message>
where
    F: FnOnce(&dyn ProgressSink, &CancelToken) -> Result<OperationOutcome, GitError>
        + Send
        + 'static,
{
    /// Not started, or started and reporting.
    ///
    /// The work is spawned on the stream's first poll rather than when the
    /// `Task` is built, for the same reason `opening` below does it: a `Task`
    /// is constructed inside `update`, which is not a runtime, and
    /// `spawn_blocking` needs one. Spawning eagerly here also put every
    /// streaming operation out of reach of the test harness, which cannot call
    /// `update` from inside a runtime.
    enum Step<F> {
        Start(F, String, CancelToken),
        Running(
            mpsc::UnboundedReceiver<Message>,
            tokio::task::JoinHandle<Result<OperationOutcome, GitError>>,
        ),
    }

    let stream = stream::unfold(
        Some(Step::Start(f, operation, cancel)),
        move |state| async move {
            let (mut receiver, worker) = match state? {
                Step::Start(f, operation, cancel) => {
                    let (sender, receiver) = mpsc::unbounded();
                    let worker = tokio::task::spawn_blocking(move || {
                        let sink = ChannelSink::new(sender, operation, move |update| {
                            Message::Repo(index, RepoMessage::OperationProgress(id, update))
                        });
                        f(&sink, &cancel)
                    });
                    (receiver, worker)
                }
                Step::Running(receiver, worker) => (receiver, worker),
            };

            match receiver.next().await {
                Some(message) => Some((message, Some(Step::Running(receiver, worker)))),
                // Every sender is gone, so the work has returned.
                None => {
                    let result = match worker.await {
                        Ok(result) => result.map_err(UiError::from),
                        Err(join) => Err(UiError::new(
                            "a background Git operation panicked",
                            join.to_string(),
                        )),
                    };
                    Some((
                        Message::Repo(index, RepoMessage::OperationFinished(id, Box::new(result))),
                        None,
                    ))
                }
            }
        },
    );

    Task::stream(stream)
}

/// Clones a repository, delivering its progress and then where it landed.
fn cloning_into(
    url: String,
    into: PathBuf,
    operation: String,
    cancel: CancelToken,
) -> Task<Message> {
    // Spawned on the stream's first poll, for the reason `streaming` gives.
    let start = async move {
        let (sender, receiver) = mpsc::unbounded();
        let worker = tokio::task::spawn_blocking(move || {
            let sink = ChannelSink::new(sender, operation, Message::CloneProgress);
            hidegit_core::clone_repository(&url, &into, &sink, &cancel)
        });

        // The sender goes with the work, so the progress ends exactly when the
        // result is ready to be collected.
        let finish = async move {
            Message::CloneFinished(Box::new(match worker.await {
                Ok(result) => result.map_err(UiError::from),
                Err(join) => Err(UiError::new("the clone panicked", join.to_string())),
            }))
        };
        receiver.chain(stream::once(finish))
    };

    Task::stream(stream::once(start).flatten())
}

/// Asks for a folder with the platform's own picker.
pub(crate) fn pick_folder(title: String) -> Task<Option<PathBuf>> {
    Task::ask(|reply| UiRequest::PickFolder { title, reply })
}

/// Opens a repository, saying what it is doing on the way.
///
/// A `Task::stream` for the reason every other reporting operation is one: it
/// yields many messages and ends when the work does, which is a stream rather
/// than a long-lived subscription. The sender is moved into the blocking
/// closure, so it is dropped exactly when the open returns.
fn opening(id: u64, path: PathBuf, known: Vec<PathBuf>) -> Task<Message> {
    /// Not started, or started and reporting.
    ///
    /// The work is spawned on the stream's first poll rather than when the
    /// `Task` is built: `spawn_blocking` needs a runtime, and a `Task` is
    /// constructed inside `update`, which is not one.
    enum Step {
        Start(PathBuf, Vec<PathBuf>),
        Running(
            mpsc::UnboundedReceiver<crate::state::OpenPhase>,
            tokio::task::JoinHandle<Result<OpenedRepository, GitError>>,
        ),
    }

    /// The open is over: collect what it produced.
    async fn finish(
        worker: tokio::task::JoinHandle<Result<OpenedRepository, GitError>>,
    ) -> Message {
        let result = match worker.await {
            Ok(result) => result.map_err(UiError::from),
            Err(error) => Err(UiError::new(
                "Opening the repository failed",
                error.to_string(),
            )),
        };
        Message::RepositoryOpened(Box::new(result))
    }

    let stream = stream::unfold(Some(Step::Start(path, known)), move |state| async move {
        let (mut receiver, worker) = match state? {
            Step::Start(path, known) => {
                let (sender, receiver) = mpsc::unbounded();
                let worker = tokio::task::spawn_blocking(move || {
                    open_repository(&path, &known, &|phase| {
                        // Nobody listening is not a failure: the window may
                        // have moved on.
                        let _ = sender.unbounded_send(phase);
                    })
                });
                (receiver, worker)
            }
            Step::Running(receiver, worker) => (receiver, worker),
        };

        match receiver.next().await {
            Some(phase) => Some((
                Message::OpeningProgress(id, phase),
                Some(Step::Running(receiver, worker)),
            )),
            // The sender is gone, so the work is over. `None` as the next state
            // ends the stream after this item.
            None => Some((finish(worker).await, None)),
        }
    });

    // `RepositoryOpened` first, then the banner clears — the other order would
    // blank the banner a frame before the repository appeared.
    Task::stream(stream).chain(Task::done(Message::OpeningFinished(id)))
}

/// How long a repository has to be open before hideGit believes that it can be.
const PROVEN: std::time::Duration = std::time::Duration::from_secs(3);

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
                Ok(opened) => self.insert_repository(opened),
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

    /// Turns a prompt's kind and its typed values into the message that acts.
    ///
    /// This is what `Confirmation` cannot do: its action is a fixed `Message`, and
    /// an action that depends on what was typed has to be built after the typing.
    ///
    /// Every kind but two is about the active repository — a prompt is modal, so
    /// nothing can change which one that is while it is up. Cloning *creates* a
    /// repository, and stashing may be accepted with nothing typed, so both are
    /// resolved before the rest.
    fn prompt_action(&self, prompt: &Prompt) -> Option<Message> {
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

    fn pull(&mut self, index: usize, opts: PullOpts) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let backend = Arc::clone(&repo.backend);
        let from = repo.pulls_from();
        let text = &self.app.text;
        let asks_as = text.fill("operation.pull-from", &[("remote", &from)]);
        let label = text.get("operation.pull").to_owned();
        self.start_asking_as(index, label, asks_as, move |progress, cancel| {
            let outcome = backend.pull(&opts, progress, cancel)?;
            Ok(OperationOutcome::Pulled(outcome, opts))
        })
    }

    /// Asks before a push that replaces what is there, and starts any other.
    fn push_chosen(&mut self, index: usize, force: ForceMode, target: PushTarget) -> Task<Message> {
        let into = target.on_remote.clone();
        let what: [(&str, &dyn std::fmt::Display); 2] =
            [("branch", &into), ("remote", &target.remote.clone())];
        let push = Message::Repo(index, RepoMessage::PushConfirmed { force, target });
        if force == ForceMode::None {
            return Task::done(push);
        }

        let lease = force == ForceMode::WithLease;
        let (body, confirm) = if lease {
            (
                "dialog.force-push.with-lease",
                "dialog.force-push.confirm-with-lease",
            )
        } else {
            ("dialog.force-push.body", "dialog.force-push.confirm")
        };
        self.app.confirming = Some(Confirmation {
            title: self.app.text.fill("dialog.force-push.title", &what),
            body: self.app.text.fill(body, &what),
            confirm_label: self.app.text.get(confirm).to_owned(),
            action: Box::new(push),
        });
        Task::none()
    }

    /// Starts a network operation, if one is not already running.
    ///
    /// The one place that decides an operation is allowed and records it, so the
    /// "one at a time" rule and the banner cannot disagree. Refuses silently while
    /// something is in flight — the toolbar has already replaced its buttons with
    /// the banner, so the only way to get here is a keyboard shortcut, and a toast
    /// saying "wait" would be noise.
    fn start_operation<F>(&mut self, index: usize, label: String, work: F) -> Task<Message>
    where
        F: FnOnce(&dyn ProgressSink, &CancelToken) -> Result<OperationOutcome, GitError>
            + Send
            + 'static,
    {
        let asks_as = label.clone();
        self.start_asking_as(index, label, asks_as, work)
    }

    /// The same for one whose banner does not say which remote it is about. A question
    /// of Git's or `ssh`'s has to.
    fn start_asking_as<F>(
        &mut self,
        index: usize,
        label: String,
        asks_as: String,
        work: F,
    ) -> Task<Message>
    where
        F: FnOnce(&dyn ProgressSink, &CancelToken) -> Result<OperationOutcome, GitError>
            + Send
            + 'static,
    {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if repo.pending.is_some() {
            return Task::none();
        }

        self.next_operation_id += 1;
        let id = self.next_operation_id;
        let cancel = CancelToken::new();

        repo.pending = Some(Operation {
            id,
            label,
            cancel: cancel.clone(),
            progress: None,
        });

        streaming(index, id, asks_as, cancel, work)
    }

    /// Loads ahead/behind for every tracking branch.
    ///
    /// Its own task rather than part of `reread`, because it costs a commit walk
    /// per tracking branch and `reread` runs on every file save through the
    /// watcher. Ahead/behind only changes when a ref moves, and the sidebar can
    /// render perfectly well for the moment before it arrives.
    fn divergence_task(&self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let backend = Arc::clone(&repo.backend);

        blocking(move || backend.divergence()).map(move |result| {
            Message::Repo(index, RepoMessage::DivergenceLoaded(Box::new(result)))
        })
    }

    /// Turns a selection into a patch and applies it to the index.
    ///
    /// Which direction it goes is decided by which list the open row is in:
    /// a staged file's patch is applied in reverse, which is what unstaging a
    /// hunk means.
    fn apply_patch(&mut self, index: usize, selection: PatchSelection) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };
        let DetailPane::WorkingDirectory {
            staged,
            unstaged,
            selected: Some(row),
            ..
        } = &repo.detail
        else {
            return Task::none();
        };

        let (diff, reverse) = match row.section {
            Section::Staged => (staged, true),
            Section::Unstaged => (unstaged, false),
            // Untracked files have no diff to slice, and conflicts are M5.
            _ => return Task::none(),
        };
        let Some(file) = diff.files.get(row.index) else {
            return Task::none();
        };
        // A binary file, or a selection that resolves to nothing: there is no
        // patch to build, and an empty one is an error to `git apply` rather
        // than a no-op.
        let text = if crate::whitespace::is_abridged(repo) {
            Err(GitError::AbridgedDiff(file.path.clone()))
        } else if reverse {
            patch::serialize_reverse(file, &selection)
        } else {
            patch::serialize(file, &selection)
        };
        let text = match text {
            Ok(Some(text)) => text,
            Ok(None) => return Task::none(),
            Err(error) => {
                self.app.toast(&error.into());
                return Task::none();
            }
        };

        let patch = Patch {
            file: file.path.clone(),
            text,
            reverse,
        };
        let backend = Arc::clone(&repo.backend);
        if let Some(repo) = self.app.repos.get_mut(index) {
            repo.ticks.by_hand();
        }
        write_task(index, move || backend.stage_patch(&patch))
    }

    /// Commits what is ticked, with nothing staged. Repositories among them
    /// that Git does not know yet are asked about, unless that is `confirmed`.
    fn commit_ticked(&mut self, index: usize, confirmed: bool) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        // With something staged, or a conflict to settle, the index is what is committed.
        if repo.state.is_in_progress()
            || !repo.draft.is_ready()
            || repo.ticks.is_committing()
            || repo.commits_index()
            || !repo.status.conflicted.is_empty()
        {
            return Task::none();
        }
        let (paths, parts) = repo.to_stage();
        if paths.is_empty() && parts.is_empty() {
            return Task::none();
        }
        let nested = repo.status.new_repositories(&paths);
        if !confirmed && !nested.is_empty() {
            let go = Message::Repo(index, RepoMessage::CommitAllConfirmed);
            self.app.confirming = Some(ask_about_nested(&nested, &self.app.text, go));
            return Task::none();
        }

        let message = repo.draft.message();
        let opts = CommitOpts {
            amend: false,
            sign_off: repo.draft.sign_off,
            allow_empty: false,
            ..CommitOpts::default()
        };
        let backend = Arc::clone(&repo.backend);
        repo.ticks.commit_begins();

        // One task, so nothing is committed when staging fails. And nothing was staged
        // before, so nothing is after a commit that was refused.
        let work = move || {
            let whole = borrowed(&paths);
            let made = backend
                .stage(&whole)
                .and_then(|()| parts.iter().try_for_each(|part| backend.stage_patch(part)))
                .and_then(|()| backend.create_commit(&message, opts));
            let parts = parts.iter().map(|part| part.file.as_path());
            let all: Vec<_> = whole.iter().copied().chain(parts).collect();
            if made.is_err()
                && let Err(error) = backend.unstage(&all)
            {
                tracing::warn!(%error, "what was staged for the commit stays so");
            }
            made
        };
        let operation = self.app.text.get("operation.commit").to_owned();
        started(
            operation,
            work,
            |index, result| Message::Repo(index, RepoMessage::Committed(Box::new(result))),
            index,
        )
    }

    /// Asks before throwing away part of the open file. Only what is not staged
    /// can be thrown away: what is staged has to be unstaged first.
    fn ask_to_discard(&mut self, index: usize, selection: &PatchSelection) {
        let Some(repo) = self.app.repos.get(index) else {
            return;
        };
        let DetailPane::WorkingDirectory {
            selected: Some(row),
            ..
        } = &repo.detail
        else {
            return;
        };
        let Some(file) = crate::diff::open(&repo.detail) else {
            return;
        };
        if row.section != Section::Unstaged {
            return;
        }
        let text = match crate::whitespace::is_abridged(repo) {
            true => Err(GitError::AbridgedDiff(file.path.clone())),
            false => patch::serialize_reverse(file, selection),
        };
        let text = match text {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(error) => {
                self.app.toast(&error.into());
                return;
            }
        };
        let changed = |line: &&str| line.starts_with(['+', '-']);
        // After the header, whose own lines start with the same signs.
        let shown = String::from_utf8_lossy(&text);
        let body = shown.split_once("\n@@").map_or("", |(_, body)| body);
        let count = body.lines().filter(changed).count();

        let say = &self.app.text;
        let what = if count == 1 {
            "dialog.discard.lines.one"
        } else {
            "dialog.discard.lines.other"
        };
        self.app.confirming = Some(Confirmation {
            title: say.get("dialog.discard.title").to_owned(),
            body: say.fill(what, &[("count", &count), ("path", &file.path.display())]),
            confirm_label: say.get("dialog.discard.confirm").to_owned(),
            action: Box::new(Message::Repo(
                index,
                RepoMessage::PatchDiscardConfirmed(Box::new(Patch {
                    file: file.path.clone(),
                    text,
                    reverse: true,
                })),
            )),
        });
    }

    /// Rebuilds the lane-state checkpoints for everything loaded so far.
    ///
    /// O(n) and therefore off the UI thread. Without it, laying out a screenful
    /// deep in a large history means replaying the layout from `HEAD` on every
    /// frame.
    fn checkpoint_task(&self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get(index) else {
            return Task::none();
        };

        let (commits, reading) = (repo.graph.commits.clone(), repo.graph.reading);
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    Checkpoints::build(&commits, hidegit_core::graph::CHECKPOINT_INTERVAL)
                })
                .await
                .ok()
            },
            move |built| match built {
                Some(checkpoints) => {
                    Message::Repo(index, RepoMessage::CheckpointsBuilt(reading, checkpoints))
                }
                None => Message::ToastDismissed(u64::MAX),
            },
        )
    }

    /// Goes to the newest commit if the one that is open is no more.
    ///
    /// A rewrite can delete it: a step that was dropped from a rebase, one that was squashed,
    /// anything before a hard reset. Left alone the pane would go on showing the copy that it
    /// holds, which reads as "still there".
    ///
    /// Only when all of the history was read. Before that it has probably just not been come
    /// to. One that is open in the reflog is not in the history, and is there.
    fn leave_what_is_gone(&mut self, index: usize) -> Option<Task<Message>> {
        let repo = self.app.repos.get_mut(index)?;
        let Some(Selection::Commit(id)) = repo.selection else {
            return None;
        };
        if !repo.graph.lacks(id) || repo.reflog.as_ref().is_some_and(|reflog| reflog.has(id)) {
            return None;
        }
        let newest = repo.graph.commits.first().map(|c| Selection::Commit(c.id));
        repo.selection = newest.clone();
        repo.detail = DetailPane::Empty;
        // It has to be loaded, or the pane stays empty with a selection pointing at it.
        let newest = RepoMessage::Selected(newest?);
        Some(Task::done(Message::Repo(index, newest)))
    }

    /// Requests the next page of history, if there is one.
    fn load_more_task(&mut self, index: usize) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        let view = repo.graph.read_now();
        // One at a time, or the same page would come twice.
        if !view.loading_more || view.is_asked {
            return Task::none();
        }
        view.is_asked = true;

        let backend = Arc::clone(&repo.backend);
        let (total, reading) = (view.total, view.reading);
        let (there, last) = (view.commits.len(), view.commits.last().map(|one| one.id));

        blocking(move || page_after(backend.as_ref(), there, last, total, reading))
            .map(move |result| Message::Repo(index, RepoMessage::CommitsLoaded(Box::new(result))))
    }

    /// Asks the forge for one repository's pull requests.
    ///
    /// Silent when there is nothing to ask: no client yet, not signed in, or a
    /// repository whose remotes name no forge. None of those is an error, and
    /// all three are ordinary.
    fn poll_task(&mut self, index: usize) -> Task<Message> {
        let Some(client) = self.app.forge.client.clone() else {
            return Task::none();
        };
        if !self.app.forge.is_connected() {
            return Task::none();
        }
        let Some(panel) = self.app.repos.get_mut(index).map(|repo| &mut repo.prs) else {
            return Task::none();
        };
        let Some(repo) = panel.repo.clone() else {
            return Task::none();
        };
        self.app.forge.polls += 1;
        panel.asked.insert(self.app.forge.polls);

        let origin = &panel.origin;
        let asks = origin.own.clone();
        let asks = asks.filter(|_| origin.lineage == forge::Lineage::Unasked);
        forge::poll(client, index, asks, repo, self.app.forge.polls)
    }

    /// Asks for the pull requests of another repository than those that were shown.
    fn poll_other(&mut self, index: usize) -> Task<Message> {
        let connected = self.app.forge.is_connected();
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if connected && repo.prs.repo.is_some() {
            repo.prs.state = PrState::Loading;
        }
        // The number of the one that is open means another one there.
        let leaves = matches!(repo.selection, Some(Selection::PullRequest(_)));
        let leave = Selection::WorkingDirectory;
        let leave = leaves.then(|| Task::done(Message::Repo(index, RepoMessage::Selected(leave))));
        let polled = self.poll_task(index);
        Task::batch(leave.into_iter().chain([polled]))
    }

    /// Polls every open repository, and marks each as loading.
    ///
    /// Used when the session changes rather than when a repository does: signing
    /// in has to populate the panels of repositories that were opened before
    /// there was a token.
    fn poll_every_repository(&mut self) -> Task<Message> {
        let indices: Vec<usize> = (0..self.app.repos.len()).collect();

        // Whose they are can depend on who asks.
        let login = self.app.forge.login();
        for repo in &mut self.app.repos {
            repo.prs.settle(&self.app.forks, login);
        }
        let mut polls = Vec::new();
        for index in indices {
            let poll = self.poll_other(index);
            polls.push(Self::begun(Some(self.app.repos[index].serial), poll));
        }
        Task::batch(polls)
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

    /// Reads what the open file's diff has no lines for, if that is not what is
    /// there already.
    fn preview_task(&mut self, index: usize, again: bool) -> Option<Task<Message>> {
        let repo = self.app.repos.get_mut(index)?;
        let wanted = preview::wanted(repo);
        let known = repo.preview.as_ref().map(|preview| &preview.of);
        if known == wanted.as_ref() && !(again && wanted.is_some()) {
            return None;
        }
        if known != wanted.as_ref() {
            repo.preview = wanted.clone().map(|of| Preview { of, content: None });
        }
        let of = wanted?;
        let backend = Arc::clone(&repo.backend);
        let read = of.clone();
        Some(
            blocking(move || preview::read(backend.as_ref(), &read)).map(move |result| {
                let loaded = RepoMessage::PreviewLoaded(Box::new(of.clone()), Box::new(result));
                Message::Repo(index, loaded)
            }),
        )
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

            RepoMessage::Selected(selection) => {
                repo.selection = Some(selection.clone());
                // A filter written against the last commit's files would hide
                // most of this one's, with nothing on screen saying why.
                repo.file_filter.clear();

                match selection {
                    // Everything in it is read already.
                    Selection::Overview => Task::none(),
                    Selection::Commit(id) => {
                        // One that is in no reflog was chosen elsewhere.
                        repo.reflog = repo.reflog.take().filter(|reflog| reflog.has(id));
                        // One that is not among those of the area is still to be seen.
                        let is_in = |below: &Below| below.view.commits.iter().any(|c| c.id == id);
                        repo.below = repo.below.take().filter(is_in);
                        let below = below_of(&mut repo.below);
                        for view in [Some(&mut repo.graph), below].into_iter().flatten() {
                            if let Some(row) = view.commits.iter().position(|c| c.id == id) {
                                view.selected = row;
                                view.scroll_to_selection();
                            }
                        }
                        repo.detail = DetailPane::Loading;
                        repo.hunk = 0;

                        let backend = Arc::clone(&repo.backend);
                        blocking(move || load_commit(backend.as_ref(), id)).map(move |result| {
                            Message::Repo(index, RepoMessage::DetailLoaded(Box::new(result)))
                        })
                    }
                    Selection::WorkingDirectory => {
                        // Selected again to be read again, after every write.
                        // What is on screen stays until the new one arrives:
                        // blanking it would close the file being worked through.
                        if !matches!(repo.detail, DetailPane::WorkingDirectory { .. }) {
                            repo.detail = DetailPane::Loading;
                            repo.hunk = 0;
                        }
                        if !repo.reading_status.begin() {
                            return Task::none();
                        }

                        repo.read_status(index)
                    }
                    // A stash is a commit, so it needs no diff code of its own —
                    // `git stash show` is exactly a commit against its first
                    // parent. The index is resolved to an id here, because the
                    // index is what the list is keyed by and the id is what reads.
                    Selection::Stash(at) => {
                        let Some(id) = repo.stashes.get(at).map(|entry| entry.id) else {
                            return Task::none();
                        };
                        repo.detail = DetailPane::Loading;
                        repo.hunk = 0;

                        let backend = Arc::clone(&repo.backend);
                        blocking(move || load_commit(backend.as_ref(), id)).map(move |result| {
                            Message::Repo(index, RepoMessage::DetailLoaded(Box::new(result)))
                        })
                    }
                    // The one selection whose contents are not in the
                    // repository, so it is loaded from the forge rather than
                    // through the backend.
                    Selection::PullRequest(number) => {
                        let (Some(client), Some(forge_repo)) =
                            (self.app.forge.client.clone(), repo.prs.repo.clone())
                        else {
                            return Task::none();
                        };
                        repo.detail = DetailPane::Loading;
                        repo.hunk = 0;

                        forge::detail(client, index, forge_repo, number)
                    }
                }
            }

            RepoMessage::HistoryNarrowed(area) => self.narrow_history(index, area),

            RepoMessage::AreaRead(id, read) => self.area_read(index, id, *read),

            RepoMessage::ChangesNarrowed(area) => {
                repo.changes_in = area;
                Task::none()
            }

            RepoMessage::GraphScrolled(rows) => {
                let view = repo.listed_mut();
                view.scroll += rows;
                view.clamp_scroll();
                Task::none()
            }

            RepoMessage::GraphScrolledTo(fraction) => {
                // The scrollable range is the history minus one screenful: the
                // last row belongs at the bottom of the window, not at the top
                // of an empty one.
                let view = repo.listed_mut();
                let total = view.total.max(view.commits.len());
                let last = total.saturating_sub(view.viewport_rows.max(1));

                view.scroll = fraction.clamp(0.0, 1.0) * last as f32;
                view.clamp_scroll();

                // Dragging to somewhere history has not been loaded yet is the
                // whole point of a scrollbar on a hundred thousand commits.
                self.load_more_task(index)
            }

            RepoMessage::Reflog(message) => self.update_reflog(index, message),

            RepoMessage::SelectionMoved(delta) => {
                if let Some(reflog) = &repo.reflog {
                    return reflog.beside(delta).map_or_else(Task::none, |to| {
                        self.update_reflog(index, ReflogMessage::Chosen(to))
                    });
                }
                let view = repo.listed_mut();
                if view.is_empty() {
                    return Task::none();
                }
                let last = view.commits.len() - 1;
                let next = (view.selected as i64 + delta as i64).clamp(0, last as i64) as usize;

                view.selected = next;
                view.scroll_to_selection();

                let id = view.commits[next].id;
                Task::done(Message::Repo(
                    index,
                    RepoMessage::Selected(Selection::Commit(id)),
                ))
            }

            RepoMessage::DiffModeToggled => {
                // Nobody would see it change where only one column fits.
                if !self.app.diff_is_narrow {
                    repo.diff_mode = repo.diff_mode.toggled();
                }
                Task::none()
            }

            RepoMessage::HunkStepped(delta) => {
                if let Some(file) = crate::diff::shown(repo) {
                    let last = file.content.hunks().len().saturating_sub(1);
                    repo.hunk = (repo.hunk as i64 + delta as i64).clamp(0, last as i64) as usize;
                }
                Task::none()
            }

            RepoMessage::FileSelected(file) => {
                if let DetailPane::Commit { file: current, .. } = &mut repo.detail {
                    *current = file;
                    repo.hunk = 0;
                }
                // Clicking a row means the next keystroke is a shortcut again,
                // the way clicking the staging lists does. Without this, using
                // the filter box leaves `J` and `K` typing into nothing for the
                // rest of the session.
                repo.draft.editing = false;
                Task::none()
            }

            RepoMessage::FileFilterChanged(query) => {
                repo.file_filter = query;
                // Typing is the only sign of focus that arrives here, which is
                // the same compromise the commit composer makes: the first
                // keystroke also reaches the bindings, and every one after it
                // belongs to the box. See `composer` in `widget/staging.rs`.
                repo.draft.editing = true;
                Task::none()
            }

            RepoMessage::ViewportChanged(rows) => {
                let below = below_of(&mut repo.below);
                for view in [Some(&mut repo.graph), below].into_iter().flatten() {
                    view.viewport_rows = rows;
                    view.clamp_scroll();
                }
                Task::none()
            }

            RepoMessage::CommitsLoaded(result) => match *result {
                Ok(mut page) => {
                    let is_other = page.is_other;
                    // It may have been read before a branch moved.
                    repo.refs.name(&mut page.commits);
                    let Some(old) = repo.graph.arrived(page) else {
                        return Task::none();
                    };
                    if is_other {
                        let changed = RepoMessage::RepositoryChanged(Change::Repository);
                        return Task::done(Message::Repo(index, changed));
                    }
                    if !old.is_empty() {
                        elsewhere(old);
                    }

                    // Checkpoints are rebuilt when paging *stops*, not after
                    // every page. Each page invalidates what the page before it
                    // produced — `layout_row` filters parents through the set of
                    // loaded commits, and that set grows with every append — so
                    // the intermediate builds are thrown away by the next one.
                    //
                    // Rebuilding per page also copies the whole accumulated
                    // history each time, on the UI thread before the work is
                    // handed off: fifty pages of a hundred thousand commits is
                    // 2,000 + 4,000 + … + 100,000 clones for forty-nine results
                    // nobody ever reads.
                    //
                    // Nothing is broken in between. `layout_visible` treats
                    // checkpoints as a hint and replays from `HEAD` without them,
                    // which the benchmark puts at 23.9 ms for the worst window —
                    // a frame and a half, and only while a load is still running.
                    if repo.graph.read_now().loading_more {
                        self.load_more_task(index)
                    } else {
                        let gone = self.leave_what_is_gone(index);
                        let checkpoints = self.checkpoint_task(index);
                        Task::batch([checkpoints].into_iter().chain(gone))
                    }
                }
                Err(error) => {
                    repo.graph.give_up();
                    self.app.toast(&error);
                    Task::none()
                }
            },

            RepoMessage::CheckpointsBuilt(reading, checkpoints) => {
                if repo.graph.reading == reading {
                    repo.graph.checkpoints = Some(checkpoints);
                }
                Task::none()
            }

            RepoMessage::DetailLoaded(result) => {
                match *result {
                    Ok(load) => {
                        // A stale result from a commit the user has already
                        // scrolled past must not replace what they selected
                        // since. A stash loads through this path too — it *is* a
                        // commit — so the check has to resolve its entry, or the
                        // pane it asked for sits on "Loading…" for ever.
                        let still_selected = match &repo.selection {
                            Some(Selection::Commit(id)) => *id == load.id,
                            Some(Selection::Stash(at)) => {
                                repo.stashes.get(*at).is_some_and(|e| e.id == load.id)
                            }
                            _ => false,
                        };
                        if still_selected {
                            repo.detail = DetailPane::Commit {
                                file: repo.first_file_of(&load.detail),
                                detail: Box::new(load.detail),
                                diff: Box::new(load.diff),
                            };
                        }
                    }
                    Err(error) => repo.detail = DetailPane::Failed(error),
                }
                Task::none()
            }

            RepoMessage::StatusLoaded(result) => {
                let is_old = repo.reading_status.end();
                let (mut conflict, mut is_other) = (None, false);
                match *result {
                    Ok(load) => {
                        // By path, and read before the status it is an index
                        // into is replaced: the lists move under it.
                        let was = selected_path(repo);
                        repo.move_ticks(&load.unstaged);
                        repo.take_status(load.status, !is_old);
                        repo.submodules = load.submodules;
                        is_other = *repo.areas != load.areas;
                        *repo.areas = load.areas;
                        // The same guard the commit detail uses: a status that
                        // finished after the user moved on to a commit must not
                        // replace what they are looking at now.
                        if matches!(repo.selection, Some(Selection::WorkingDirectory)) {
                            // The open file stays open, so staging one hunk
                            // does not close what the user is working through.
                            // The lines picked survive only where the diff they
                            // are indices into did.
                            let row = crate::changes::reopen(
                                &repo.status,
                                was.as_ref()
                                    .map(|(section, path)| (*section, path.as_path())),
                            );
                            let mut detail = DetailPane::WorkingDirectory {
                                staged: Box::new(load.staged),
                                unstaged: Box::new(load.unstaged),
                                selected: row,
                                lines: BTreeSet::new(),
                            };
                            repo.begin_reading(&mut detail);
                            let now = crate::diff::open(&detail);
                            let same = now.is_some() && now == crate::diff::open(&repo.detail);
                            let hunks = match now.map(|file| &file.content) {
                                Some(FileDiffContent::Text { hunks }) => hunks.len(),
                                _ => 0,
                            };
                            repo.hunk = repo.hunk.min(hunks.saturating_sub(1));
                            if let (
                                true,
                                DetailPane::WorkingDirectory { lines, .. },
                                DetailPane::WorkingDirectory { lines: picked, .. },
                            ) = (same, &mut detail, &mut repo.detail)
                            {
                                *lines = std::mem::take(picked);
                            }
                            elsewhere(std::mem::replace(&mut repo.detail, detail));
                            // The resolver of a conflict is read when its row is selected.
                            conflict = row.filter(|row| {
                                let now = selected_path(repo).map(|(_, path)| path);
                                row.section == Section::Conflicted
                                    && now != was.map(|(_, path)| path)
                            });
                        }
                    }
                    Err(error) => repo.detail = DetailPane::Failed(error),
                }
                let mut next = Vec::new();
                if let Some(row) = conflict {
                    next.push(RepoMessage::StagingRowSelected(row));
                }
                if is_old {
                    next.push(RepoMessage::RepositoryChanged(Change::Worktree));
                }
                let next = next.into_iter();
                let next = next.map(|message| Task::done(Message::Repo(index, message)));
                let mut next: Vec<_> = next.collect();
                if is_other {
                    next.push(self.read_area_again(index));
                }
                Task::batch(next)
            }

            RepoMessage::DiscardSelectedRequested => {
                let Some((section, path)) = selected_path(repo) else {
                    return Task::none();
                };
                // Discarding a staged change would mean unstaging and then
                // throwing it away, which is two decisions wearing one key.
                if matches!(section, Section::Staged | Section::Conflicted) {
                    return Task::none();
                }
                Task::done(Message::Repo(
                    index,
                    RepoMessage::DiscardRequested(vec![path]),
                ))
            }

            RepoMessage::StageToggleRequested => Task::ask(UiRequest::IsTyping)
                .map(move |typing| Message::Repo(index, RepoMessage::StageToggleResolved(!typing))),

            RepoMessage::StageToggleResolved(free) => {
                if !free {
                    // Something is being typed into. The key belongs to it.
                    return Task::none();
                }
                // What the checkbox of the open file does.
                let open = selected_path(repo).map(|(_, path)| path);
                let files = repo.changed_files();
                let open = files.iter().find(|file| Some(&file.path) == open.as_ref());
                match open.and_then(ChangedFile::toggled) {
                    Some(message) => self.update_repo(index, message),
                    None => Task::none(),
                }
            }

            RepoMessage::Ticked(paths, on) => self.tick(index, paths, on),
            RepoMessage::TicksWritten(result) => self.ticks_written(index, *result),

            RepoMessage::StageRequested(paths)
                if !repo.status.new_repositories(&paths).is_empty() =>
            {
                let nested = repo.status.new_repositories(&paths);
                let go = RepoMessage::StageConfirmed(paths);
                let ask = ask_about_nested(&nested, &self.app.text, Message::Repo(index, go));
                self.app.confirming = Some(ask);
                Task::none()
            }

            RepoMessage::StageRequested(paths) | RepoMessage::StageConfirmed(paths) => {
                self.stage(index, &paths, true)
            }

            RepoMessage::UnstageRequested(paths) => self.stage(index, &paths, false),

            // Discarding does not act. It asks, naming what will be lost —
            // there is no undo behind this one, so a generic confirmation
            // would be the wrong shape.
            RepoMessage::Ignored(rule) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.ignore(&rule))
            }

            RepoMessage::DiscardRequested(_) | RepoMessage::DiscardAllRequested(_) => {
                let (paths, whole) = match message {
                    RepoMessage::DiscardRequested(paths) => (paths, false),
                    // A merge that is half thrown away is neither made nor given up.
                    _ if !repo.can_discard_all() => return Task::none(),
                    RepoMessage::DiscardAllRequested(Some(paths)) => (paths, true),
                    _ => {
                        let files = repo.changed_files();
                        (files.iter().map(|file| file.path.clone()).collect(), true)
                    }
                };
                // Git leaves another repository as it is, and says nothing.
                let status = &repo.status;
                let (left, paths): (Vec<_>, Vec<_>) =
                    paths.into_iter().partition(|path| status.is_nested(path));
                if paths.is_empty() {
                    if !left.is_empty() {
                        self.app.note(
                            "toast.discard-nested.title",
                            "toast.discard-nested.body",
                            &[],
                        );
                    }
                    return Task::none();
                }
                let text = &self.app.text;
                let fates = match whole {
                    true => repo.status.fates_to_the_commit(),
                    false => repo.status.fates(),
                };
                let (title, mut body, confirm) = describe_discard(&paths, &fates, text);
                if !left.is_empty() {
                    let files = some_of(&left, text);
                    let left = text.fill("dialog.discard.nested", &[("files", &files)]);
                    body = format!("{body}\n\n{left}");
                }
                if whole {
                    let staged = repo.status.staged.iter().map(|change| &change.path);
                    let staged: HashSet<_> = staged.collect();
                    let is_staged = paths.iter().any(|path| staged.contains(path));
                    let can_stash = !matches!(repo.head, Head::Unborn { .. });
                    let more = [
                        (is_staged, "dialog.discard.all.staged"),
                        (can_stash, "dialog.discard.all.stash"),
                    ];
                    for (_, key) in more.into_iter().filter(|(is_so, _)| *is_so) {
                        body = format!("{body}\n\n{}", text.get(key));
                    }
                }
                self.app.confirming = Some(Confirmation {
                    title,
                    body,
                    confirm_label: confirm,
                    action: Box::new(Message::Repo(
                        index,
                        match whole {
                            true => RepoMessage::DiscardAllConfirmed(paths),
                            false => RepoMessage::DiscardConfirmed(paths),
                        },
                    )),
                });
                Task::none()
            }

            RepoMessage::DiscardConfirmed(paths) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.discard(&borrowed(&paths)))
            }

            RepoMessage::DiscardAllConfirmed(paths) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.discard_all(&borrowed(&paths)))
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

            RepoMessage::CheckoutRequested(target) => {
                // A repository mid-rebase must not be asked to switch branches:
                // the operation owns HEAD until it is finished or aborted.
                if !repo.can_switch_branches() {
                    return Task::none();
                }
                let backend = Arc::clone(&repo.backend);
                let to = crate::working::name_of(&target);
                let label = self.app.text.fill("operation.checkout", &[("name", &to)]);
                started(label, move || backend.checkout(&target), written, index)
            }

            RepoMessage::BranchCreateRequested { name, from } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.create_branch(&name, &from))
            }

            RepoMessage::BranchRenameRequested { from, to } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.rename_branch(&from, &to))
            }

            // Deleting does not act. It asks, and it says what is at stake —
            // which for an unmerged branch is commits nothing else points at.
            RepoMessage::BranchDeleteRequested { name } => {
                let unmerged = repo
                    .divergence_of(&format!("refs/heads/{name}"))
                    .is_none_or(|drift| drift.ahead > 0);

                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.delete-branch.title", &[("name", &name)]),
                    body: if unmerged {
                        self.app
                            .text
                            .fill("dialog.delete-branch.unmerged", &[("name", &name)])
                    } else {
                        self.app
                            .text
                            .fill("dialog.delete-branch.level", &[("name", &name)])
                    },
                    confirm_label: self.app.text.get("dialog.delete-branch.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        // Never forced from here: the safe form runs first, and
                        // Git's own refusal is what offers the choice.
                        RepoMessage::BranchDeleteConfirmed { name, force: false },
                    )),
                });
                Task::none()
            }

            RepoMessage::BranchDeleteConfirmed { name, force } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.delete_branch(&name, force))
            }

            // ---- worktrees ----
            RepoMessage::WorktreeRemoveRequested { path } => {
                let name = path.display().to_string();
                let held = repo
                    .worktrees
                    .iter()
                    .find(|w| w.path == path)
                    .and_then(|w| match &w.head {
                        Some(Head::Branch { name, .. }) => Some(name.short.clone()),
                        _ => None,
                    });

                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.remove-worktree.title", &[("name", &name)]),
                    // Says what comes back as well as what goes: the branch is
                    // the thing the user is likely to want, and "it stays" is
                    // the reassurance that makes this safe to accept.
                    body: match held {
                        Some(branch) => self.app.text.fill(
                            "dialog.remove-worktree.branch-stays",
                            &[("branch", &branch)],
                        ),
                        None => self.app.text.get("dialog.remove-worktree.body").to_owned(),
                    },
                    confirm_label: self
                        .app
                        .text
                        .get("dialog.remove-worktree.confirm")
                        .to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        // Never forced from here: the safe form runs first, and
                        // Git's own refusal is what reaches the user.
                        RepoMessage::WorktreeRemoveConfirmed { path, force: false },
                    )),
                });
                Task::none()
            }

            RepoMessage::WorktreeRemoveConfirmed { path, force } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.remove_worktree(&path, force))
            }

            // The platform's own picker rather than a second text field, for the
            // reason cloning uses one: pointing at a directory beats typing a
            // path, and the picker is the part of this the OS does better.
            RepoMessage::WorktreeDestinationRequested(branch) => {
                pick_folder(self.app.text.get("picker.worktree").to_owned()).map(move |picked| {
                    Message::Repo(
                        index,
                        RepoMessage::WorktreeDestinationPicked(branch.clone(), picked),
                    )
                })
            }

            RepoMessage::WorktreeDestinationPicked(branch, Some(parent)) => {
                // Into a folder named after the branch, inside the one that was
                // picked — checking out straight into a directory chosen for
                // other reasons is how a home folder acquires a `.git`. The
                // last segment, because `feat/graph` is not a directory name.
                let leaf = branch.rsplit('/').next().unwrap_or(&branch);
                let into = parent.join(leaf);
                let spec = WorktreeSpec {
                    // The branch already exists — that is where this was
                    // offered from — so nothing is being created here.
                    new_branch: None,
                    start: StartPoint::Ref(branch),
                };

                let backend = Arc::clone(&repo.backend);
                let label = self.app.text.get("operation.worktree").to_owned();
                let work = move || backend.add_worktree(&into, &spec);
                started(label, work, written, index)
            }

            // A cancelled picker is not an event worth reporting.
            RepoMessage::WorktreeDestinationPicked(_, None) => Task::none(),

            RepoMessage::WorktreePruneRequested => {
                let backend = Arc::clone(&repo.backend);
                // No confirmation. Pruning removes registrations whose directory
                // is already gone — there is nothing left to lose — and a
                // locked one is left alone whatever this asks for.
                write_task(index, move || backend.prune_worktrees())
            }

            // ---- submodules ----
            RepoMessage::SubmoduleUpdateRequested { path, init } => {
                let backend = Arc::clone(&repo.backend);
                let label = if init {
                    self.app
                        .text
                        .fill("operation.submodule.set-up", &[("path", &path.display())])
                } else {
                    self.app
                        .text
                        .fill("operation.submodule.update", &[("path", &path.display())])
                };
                let opts = SubmoduleUpdate {
                    init,
                    // Not recursive. A submodule's own submodules are its
                    // business, and pulling in a tree of them from one row is
                    // more than the row said it would do.
                    recursive: false,
                };

                // Whether it settled is decided here rather than in the message
                // handler, because only this closure knows which path was asked
                // for: `update_submodules` answers with every submodule, not
                // only the one it was pointed at.
                let wanted = path.clone();
                self.start_operation(index, label, move |progress, cancel| {
                    backend
                        .update_submodules(&[&wanted], opts, progress, cancel)
                        .map(|after| {
                            let settled = after
                                .iter()
                                .find(|s| s.path == wanted)
                                .is_some_and(|s| s.state() == SubmoduleState::Current);
                            OperationOutcome::SubmodulesUpdated {
                                path: wanted,
                                settled,
                            }
                        })
                })
            }

            // ---- remotes ----
            RepoMessage::FetchRequested => {
                let backend = Arc::clone(&repo.backend);
                // Every remote, pruning as it goes: a tracking ref for a branch
                // someone deleted is the sidebar telling a lie, and there is no
                // reason to make the user ask for the truth separately.
                let opts = FetchOpts {
                    prune: true,
                    tags: false,
                    all_remotes: true,
                };
                let asks_as = {
                    let from = repo.remote_names();
                    self.app
                        .text
                        .fill("operation.fetch-from", &[("remote", &from)])
                };
                self.start_asking_as(
                    index,
                    self.app.text.get("operation.fetch").to_owned(),
                    asks_as,
                    move |progress, cancel| {
                        backend
                            .fetch("", &opts, progress, cancel)
                            .map(OperationOutcome::Fetched)
                    },
                )
            }

            RepoMessage::PullRequested => self.pull(index, PullOpts::default()),
            RepoMessage::PullAllowed(opts) => self.pull(index, opts),

            // A plain push acts. A forced one asks first, and names the branch and
            // the remote rather than leaving them to be assumed.
            RepoMessage::PushRequested { force } => {
                let Some(target) = repo.push_target() else {
                    return Task::none();
                };
                if !target.is_doubtful {
                    return self.push_chosen(index, force, target);
                }
                let chosen =
                    |force, target| Message::Repo(index, RepoMessage::PushChosen { force, target });
                // Started from another branch, or renamed since. Only one of the two
                // is meant for the branch of everybody else.
                let own = format!("{}/{}", target.remote, target.branch);
                let other = format!("{}/{}", target.remote, target.on_remote);
                let text = &self.app.text;
                self.app.sheet = Some(
                    ActionSheet::new(text.fill(
                        "sheet.push.title",
                        &[("branch", &target.branch), ("other", &other)],
                    ))
                    // Never by force: what is there under that name is not what this
                    // branch came from.
                    .item(
                        text.fill("sheet.push.own", &[("own", &own)]),
                        chosen(ForceMode::None, target.under_its_own_name()),
                    )
                    .item(
                        text.fill("sheet.push.other", &[("other", &other)]),
                        chosen(force, target),
                    ),
                );
                Task::none()
            }

            RepoMessage::PushChosen { force, target } => self.push_chosen(index, force, target),

            RepoMessage::PushConfirmed { force, target } => {
                let backend = Arc::clone(&repo.backend);
                let spec = PushSpec {
                    refspec: target.refspec(),
                    force,
                    set_upstream: target.set_upstream,
                };
                let remote = target.remote;
                let label = self
                    .app
                    .text
                    .fill("operation.push-to", &[("remote", &remote)]);

                self.start_operation(index, label, move |progress, cancel| {
                    backend
                        .push(&remote, &spec, progress, cancel)
                        .map(OperationOutcome::Pushed)
                })
            }

            // Seen to by `crate::working`, around all of this.
            RepoMessage::WorkNoticed(_) => Task::none(),

            RepoMessage::OperationProgress(id, update) => {
                // Ignored unless it belongs to the operation on screen: a cancelled
                // one's last report can arrive after its replacement has started.
                if let Some(pending) = &mut repo.pending
                    && pending.id == id
                {
                    pending.progress = Some(update);
                }
                Task::none()
            }

            RepoMessage::OperationFinished(id, result) => {
                if repo.pending.as_ref().is_none_or(|p| p.id != id) {
                    // A late result from something already cancelled and replaced.
                    return Task::none();
                }
                repo.pending = None;

                match *result {
                    Ok(outcome) => {
                        // Success is otherwise silent — the refresh is the result —
                        // but a push that was partly refused must not be, because a
                        // push that appears to have worked and did not is a lie.
                        if let OperationOutcome::Pushed(push) = &outcome
                            && !push.rejected.is_empty()
                        {
                            let rejected = push.rejected.join(", ");
                            let what: [(&str, &dyn std::fmt::Display); 2] = [
                                ("updated", &push.updated.join(", ")),
                                ("refused", &rejected),
                            ];
                            let (title, body) =
                                ("toast.push-refused.title", "toast.push-refused.body");
                            self.app.complain(title, body, &what);
                        }
                        // The same principle as a partly refused push: an
                        // operation that reported success and changed nothing
                        // must not look like one that worked.
                        if let OperationOutcome::SubmodulesUpdated {
                            path,
                            settled: false,
                        } = &outcome
                        {
                            let (title, body) =
                                ("toast.submodule-stuck.title", "toast.submodule-stuck.body");
                            (self.app).complain(title, body, &[("path", &path.display())]);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::StashKept(_), _) = &outcome {
                            self.app
                                .note("toast.autostash.title", "toast.autostash.body", &[]);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::WouldOverwrite(files), opts) =
                            &outcome
                        {
                            let go = Message::Repo(
                                index,
                                RepoMessage::PullAllowed(PullOpts {
                                    overwrite: true,
                                    ..opts.clone()
                                }),
                            );
                            let ask = ask_to_overwrite(files, &self.app.text, go);
                            self.app.confirming = Some(ask);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::Diverged, opts) = &outcome {
                            let sheet = {
                                let repo = &self.app.repos[index];
                                ask_how_to_pull(repo, index, opts, &self.app.text)
                            };
                            self.app.sheet = Some(sheet);
                        }
                        if let OperationOutcome::Pulled(PullOutcome::Conflicted(conflicts), _) =
                            &outcome
                        {
                            // Not an error, and not silent either: the repository is
                            // now in a state the user has to finish, and the banner
                            // that says so needs the refresh to appear.
                            tracing::info!(
                                paths = conflicts.len(),
                                "the pull conflicted; the repository is mid-merge"
                            );
                        }
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                    Err(error) => {
                        // Cancelling is what was asked for, so it is silent — unless
                        // the killed `git` left a lock behind, which the user has to
                        // know about because hideGit will not delete it.
                        if error.kind == (ErrorKind::Cancelled { left_a_lock: false }) {
                            return Task::done(Message::Repo(
                                index,
                                RepoMessage::RepositoryChanged(Change::Repository),
                            ));
                        }
                        self.app.toast(&error);
                        // Refreshed even on failure: a fetch that failed part-way
                        // may still have moved some refs.
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                }
            }

            RepoMessage::OperationCancelled => {
                // Only asks. The worker notices, kills the subprocess, and reports
                // back through `OperationFinished` like any other ending — so the
                // banner clears in exactly one place.
                if let Some(pending) = &repo.pending {
                    pending.cancel.cancel();
                }
                Task::none()
            }

            // ---- the stash ----
            RepoMessage::StashRequested(op) => {
                let backend = Arc::clone(&repo.backend);
                let asked = op.clone();
                blocking(move || backend.stash(&op)).map(move |result| {
                    let done = RepoMessage::StashFinished(asked.clone(), Box::new(result));
                    Message::Repo(index, done)
                })
            }

            RepoMessage::StashFinished(op, result) => {
                // The refresh says that it worked, and shows the conflicts. That a
                // pop kept the stash because of them is seen nowhere.
                if let (StashOp::Pop(_), Ok(StashOutcome::Conflicted(_))) = (&op, &*result) {
                    self.app
                        .note("toast.pop-kept.title", "toast.pop-kept.body", &[]);
                }
                Task::done(Message::Repo(
                    index,
                    RepoMessage::WriteFinished(Box::new(result.map(|_| ()))),
                ))
            }

            RepoMessage::StashDropRequested(at) => {
                let Some(entry) = repo.stashes.get(at) else {
                    return Task::none();
                };
                let (id, describe) = (entry.id, entry.message.clone());

                self.app.confirming = Some(Confirmation {
                    title: self.app.text.get("dialog.drop-stash.title").to_owned(),
                    body: self
                        .app
                        .text
                        .fill("dialog.drop-stash.body", &[("message", &describe)]),
                    confirm_label: self.app.text.get("dialog.drop-stash.confirm").to_owned(),
                    action: Box::new(Message::Repo(index, RepoMessage::StashDropConfirmed(id))),
                });
                Task::none()
            }

            RepoMessage::StashDropConfirmed(id) => {
                // The selection is cleared first: dropping shifts every later
                // entry down by one, so `Stash(at)` would then be showing a
                // different stash's diff under the same heading.
                let dropped = repo.stashes.iter().position(|entry| entry.id == id);
                if let (Some(Selection::Stash(open)), Some(dropped)) = (&repo.selection, dropped)
                    && *open >= dropped
                {
                    repo.selection = None;
                    repo.detail = DetailPane::Empty;
                }
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.stash(&StashOp::Drop(id)).map(|_| ()))
            }

            RepoMessage::SearchRequested => {
                repo.search.get_or_insert_with(Default::default);
                // Focused on open: a search you have to click into before
                // typing costs a click every single time.
                Task::request(UiRequest::Focus(crate::state::SEARCH_FIELD_ID))
            }

            RepoMessage::SearchDismissed => {
                repo.search = None;
                Task::none()
            }

            RepoMessage::SearchChanged(query) => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                search.query = query.clone();
                search.selected = 0;

                if query.trim().is_empty() {
                    // Clearing the box clears the list rather than leaving the
                    // last search's hits under an empty query.
                    search.results = Default::default();
                    search.running = false;
                    return Task::none();
                }

                search.under_way = UntilDropped::default();
                // From here on what is listed answers another question, also while
                // nothing walks yet.
                search.running = true;

                // Not searched here. Searching walks the entire history, and a
                // ten-letter word typed at speed is one request for results, not
                // ten — the stale-result guard on `SearchFinished` stopped the
                // wrong answers from landing, but every one of those walks still
                // ran.
                Task::future(async move {
                    tokio::time::sleep(SEARCH_DEBOUNCE).await;
                    Message::Repo(index, RepoMessage::SearchDebounceElapsed(query))
                })
            }

            RepoMessage::SearchDebounceElapsed(query) => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                // Typed past. A later timer is already pending for whatever is
                // in the box now, so this one has nothing to do — and this is
                // the arm that does the saving.
                if search.query != query {
                    return Task::none();
                }

                // There is one for the same word when it was typed, changed and typed again.
                search.under_way = UntilDropped::default();
                let cancel = search.under_way.0.clone();
                let backend = Arc::clone(&repo.backend);
                let answered = query.clone();
                blocking(move || {
                    let query = SearchQuery {
                        text: query,
                        limit: SEARCH_LIMIT,
                    };
                    backend.search(&query, &cancel)
                })
                .map(move |results| {
                    Message::Repo(
                        index,
                        RepoMessage::SearchFinished {
                            query: answered.clone(),
                            results: Box::new(results),
                        },
                    )
                })
            }

            RepoMessage::SearchFinished { query, results } => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                // A slow search for a query the user has already moved on from
                // must not overwrite the results of a newer one. Typing is
                // faster than a walk of a large history, so this happens.
                let is_stopped = matches!(
                    &*results,
                    Err(error) if matches!(error.kind, ErrorKind::Cancelled { .. })
                );
                if search.query != query || is_stopped {
                    return Task::none();
                }
                search.running = false;
                match *results {
                    Ok(found) => {
                        search.results = found;
                        search.selected = 0;
                    }
                    Err(error) => {
                        search.results = Default::default();
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::SearchStepped(delta) => {
                let Some(search) = &mut repo.search else {
                    return Task::none();
                };
                // Zero is `Enter`: the key binding cannot know which commit is
                // under the selection, so it asks the state that does.
                if delta == 0 {
                    return match search.selected_commit() {
                        Some(id) => {
                            Task::done(Message::Repo(index, RepoMessage::SearchAccepted(id)))
                        }
                        None => Task::none(),
                    };
                }
                search.step(delta);
                Task::none()
            }

            RepoMessage::SearchAccepted(id) => {
                repo.search = None;
                // Selecting scrolls the graph to it, which is the whole point:
                // a search that found a commit and left you looking somewhere
                // else has not finished the job.
                // `restore_anchor` puts the row at the top of the viewport,
                // which is what a jump wants — the selection alone would leave
                // the commit off screen if it is far from where you were.
                repo.graph.restore_anchor(id);
                Task::done(Message::Repo(
                    index,
                    RepoMessage::Selected(Selection::Commit(id)),
                ))
            }

            RepoMessage::BlameRequested { path, at } => {
                let backend = Arc::clone(&repo.backend);
                let wanted = path.clone();
                blocking(move || {
                    let blame = backend.blame(&wanted, at)?;

                    // The commits the lines point at, so the gutter can show
                    // who and when. Distinct ids only — a file blames to a
                    // handful of commits however many lines it has — and read
                    // through `log`, which hydrates metadata without computing
                    // the tree diff that `commit` would.
                    let mut seen = std::collections::HashSet::new();
                    let mut commits = Vec::new();
                    for line in &blame.lines {
                        if !seen.insert(line.commit) {
                            continue;
                        }
                        // One unreadable commit costs its gutter entry, not the
                        // whole view.
                        if let Ok(mut found) = backend
                            .log(&RevSpec::Commit(line.commit), LogPage { skip: 0, limit: 1 })
                            && let Some(commit) = found.pop()
                        {
                            commits.push(commit);
                        }
                    }
                    Ok(crate::message::BlameLoad {
                        path: wanted,
                        at,
                        lines: blame.lines,
                        commits,
                    })
                })
                .map(move |result| Message::Repo(index, RepoMessage::BlameLoaded(Box::new(result))))
            }

            RepoMessage::BlameLoaded(result) => {
                match *result {
                    Ok(loaded) => {
                        repo.blame = Some(crate::state::BlameView {
                            path: loaded.path,
                            at: loaded.at,
                            lines: loaded.lines,
                            commits: loaded.commits.into_iter().map(|c| (c.id, c)).collect(),
                        });
                    }
                    Err(error) => {
                        repo.blame = None;
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::BlameDismissed => {
                repo.blame = None;
                Task::none()
            }

            // ---- history operations ----
            RepoMessage::CommitActionsRequested(id) => {
                // Every one of these moves or rewrites history, and none of them
                // is legal while an operation already owns HEAD.
                let why = "commit.blocked.in-progress";
                let why = repo.state.is_in_progress().then(|| self.app.text.get(why));
                self.app.sheet = Some(commit_sheet(index, id, &self.app.text).off(why));
                Task::none()
            }

            RepoMessage::BranchDropped { source, target } => {
                // Before the rest: a rebase has no branch checked out either, and that
                // is not what somebody has to do something about.
                if repo.state.is_in_progress() {
                    self.app
                        .note("toast.drop-busy.title", "commit.blocked.in-progress", &[]);
                    return Task::none();
                }

                // Both operations act on the branch that is checked out, so a
                // drop between two branches you are not on has no meaning
                // without a checkout first — and doing that silently is exactly
                // the unintended thing the gesture has to avoid.
                let head = match &repo.head {
                    hidegit_core::model::Head::Branch { name, .. } => name.short.clone(),
                    _ => {
                        self.app
                            .note("toast.detached.title", "toast.detached.body", &[]);
                        return Task::none();
                    }
                };

                let other = if target == head {
                    source.clone()
                } else if source == head {
                    target.clone()
                } else {
                    self.app.note(
                        "toast.neither-branch.title",
                        "toast.neither-branch.body",
                        &[("source", &source), ("target", &target)],
                    );
                    return Task::none();
                };

                // Both operations act on the branch that is checked out, so the
                // *direction* of the drag does not change what is on offer —
                // only which two branches were named. The title shows the drag
                // as it happened; every entry names both branches in full,
                // because a gesture is exactly the thing whose direction people
                // misread.
                self.app.sheet = Some(
                    ActionSheet::new(self.app.text.fill(
                        "sheet.branches.title",
                        &[("source", &source), ("target", &target)],
                    ))
                    .item(
                        self.app.text.fill(
                            "sheet.branches.merge",
                            &[("other", &other), ("head", &head)],
                        ),
                        Message::Repo(index, RepoMessage::MergeRequested(other.clone())),
                    )
                    .item(
                        self.app.text.fill(
                            "sheet.branches.rebase",
                            &[("head", &head), ("other", &other)],
                        ),
                        Message::Repo(
                            index,
                            RepoMessage::RebaseRequested {
                                onto: other.clone(),
                                autosquash: false,
                            },
                        ),
                    )
                    .item(
                        self.app.text.fill(
                            "sheet.branches.rebase-interactively",
                            &[("head", &head), ("other", &other)],
                        ),
                        Message::Repo(index, RepoMessage::RebasePlanRequested(other)),
                    ),
                );
                Task::none()
            }

            RepoMessage::MergeRequested(from) => {
                let backend = Arc::clone(&repo.backend);
                let operation = self.app.text.fill("operation.merge", &[("branch", &from)]);
                started(
                    operation,
                    move || backend.merge(&from, &MergeOpts::default()),
                    |index, result| {
                        Message::Repo(index, RepoMessage::MergeFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::MergeFinished(result) => match *result {
                Ok(outcome) => {
                    if let MergeOutcome::StashKept(_) = outcome {
                        self.app
                            .note("toast.autostash.title", "toast.autostash.body", &[]);
                    }
                    // A conflict is reported by the refreshed state — the banner
                    // and the conflicted list — rather than by a toast, because
                    // the next thing to do is on screen, not in a message.
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
                Err(error) => {
                    self.app.toast(&error);
                    // It may have got part of the way.
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
            },

            RepoMessage::RebaseRequested { onto, autosquash } => {
                let by = Incoming::Rebase {
                    onto: onto.clone(),
                    ordinary: !autosquash,
                };
                let files = looked(Arc::clone(&repo.backend), by);
                let backend = Arc::clone(&repo.backend);
                let to = onto.clone();
                let found = async move {
                    let merges = tokio::task::spawn_blocking(move || backend.flattens(&to));
                    // Not known is not said. A branch that is not there is refused
                    // by the rebase, in Git's words.
                    let merges = merges.await.ok().and_then(Result::ok).unwrap_or_default();
                    (files.await, merges)
                };
                Task::perform(found, move |(files, merges)| {
                    let found = RepoMessage::RebaseFound {
                        onto,
                        autosquash,
                        files,
                        merges,
                    };
                    Message::Repo(index, found)
                })
            }

            RepoMessage::RebaseFound {
                onto,
                autosquash,
                files,
                merges,
            } => {
                let mut rewritten = self.app.text.fill("dialog.rebase.body", &[("onto", &onto)]);
                if merges > 0 {
                    let say = &self.app.text;
                    let flat = say.plural(merges, "plan.merges.one", "plan.merges.other");
                    let flat = flat.replace("{count}", &merges.to_string());
                    rewritten = format!("{rewritten} {flat}");
                }
                self.app.confirming = Some(Confirmation {
                    title: if autosquash {
                        self.app
                            .text
                            .fill("dialog.rebase.title-autosquash", &[("onto", &onto)])
                    } else {
                        self.app
                            .text
                            .fill("dialog.rebase.title", &[("onto", &onto)])
                    },
                    // The extra sentence, not a different one: squashing is a
                    // rebase plus a reordering, and the warning about rewritten
                    // ids applies just as much.
                    body: with_overwritten(
                        if autosquash {
                            self.app.text.fill(
                                "dialog.rebase.body-autosquash",
                                &[("rewritten", &rewritten)],
                            )
                        } else {
                            rewritten
                        },
                        &files,
                        &self.app.text,
                    ),
                    confirm_label: self.app.text.get("dialog.rebase.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        RepoMessage::RebaseConfirmed { onto, autosquash },
                    )),
                });
                Task::none()
            }

            RepoMessage::RebaseConfirmed { onto, autosquash } => {
                let backend = Arc::clone(&repo.backend);
                // Never `Steps` from here: that plan comes from the editor,
                // which starts its rebase itself.
                let plan = if autosquash {
                    RebasePlan::Autosquash
                } else {
                    RebasePlan::Ordinary
                };
                let operation = self.app.text.fill("operation.rebase", &[("onto", &onto)]);
                started(
                    operation,
                    move || backend.rebase(&onto, &plan),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::RebasePlanRequested(onto) => {
                let backend = Arc::clone(&repo.backend);
                let named = onto.clone();
                blocking(move || backend.rebase_preview(&onto).map(|c| (named, c))).map(
                    move |result| {
                        Message::Repo(index, RepoMessage::RebasePlanLoaded(Box::new(result)))
                    },
                )
            }

            RepoMessage::RebasePlanLoaded(result) => {
                match *result {
                    Ok((onto, preview)) => repo.plan = Some(RebaseEditor::new(onto, preview)),
                    Err(error) => {
                        repo.plan = None;
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::PlanRowSelected(at) => {
                if let Some(plan) = &mut repo.plan {
                    plan.select(at);
                }
                Task::none()
            }

            RepoMessage::PlanActionChosen(at, action) => {
                if let Some(plan) = &mut repo.plan {
                    plan.set_action(at, action);
                    // Choosing an action also moves the selection there, so the
                    // move buttons act on the row just touched rather than on
                    // whatever was selected before.
                    plan.select(at);
                }
                Task::none()
            }

            RepoMessage::PlanMessageChanged(at, message) => {
                if let Some(plan) = &mut repo.plan {
                    plan.set_message(at, message);
                }
                Task::none()
            }

            RepoMessage::PlanRowDragStarted(at) => {
                if let Some(plan) = &mut repo.plan {
                    // Armed, not moved. A press that never leaves its row is a
                    // click, and it has already selected the row it landed on.
                    plan.dragging = Some(at);
                }
                Task::none()
            }

            RepoMessage::PlanRowDraggedOver(at) => {
                if let Some(plan) = &mut repo.plan
                    && let Some(from) = plan.dragging
                {
                    // Reordered as the pointer crosses each row rather than on
                    // release: the list under the cursor is the preview, and a
                    // drag that only rearranged at the end would give no sign
                    // of where the row is about to land. The drag follows the
                    // step, so the next row it crosses moves it again.
                    plan.move_step(from, at);
                    plan.dragging = Some(at);
                }
                Task::none()
            }

            RepoMessage::PlanRowDropped => {
                if let Some(plan) = &mut repo.plan {
                    plan.dragging = None;
                }
                Task::none()
            }

            RepoMessage::PlanRowMoved(delta) => {
                if let Some(plan) = &mut repo.plan {
                    plan.move_selected(delta);
                }
                Task::none()
            }

            RepoMessage::PlanDismissed => {
                // Nothing has run, so closing costs nothing and needs no
                // confirmation. That is the point of planning before acting.
                repo.plan = None;
                Task::none()
            }

            RepoMessage::PlanStarted => {
                let Some(editor) = &repo.plan else {
                    return Task::none();
                };
                if editor.blocked().is_some() {
                    return Task::none();
                }

                let onto = editor.onto.clone();
                let plan = editor.plan();
                let messages = editor.messages();
                repo.plan = None;
                // Kept for when it is continued after a conflict.
                repo.rewords.clone_from(&messages);
                let backend = Arc::clone(&repo.backend);
                let operation = self.app.text.fill("operation.rebase", &[("onto", &onto)]);
                started(
                    operation,
                    move || reword::rebase(&*backend, &onto, &plan, &messages),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::CherryPickRequested(id) if repo.graph.is_merge(id) => {
                let go = RepoMessage::MergePickConfirmed(id);
                let ask = ask_about_merge(repo, id, true, &self.app.text, index, go);
                self.app.confirming = Some(ask);
                Task::none()
            }

            RepoMessage::RevertRequested(id) if repo.graph.is_merge(id) => {
                let go = RepoMessage::MergeRevertConfirmed(id);
                let ask = ask_about_merge(repo, id, false, &self.app.text, index, go);
                self.app.confirming = Some(ask);
                Task::none()
            }

            RepoMessage::CherryPickRequested(id) | RepoMessage::MergePickConfirmed(id) => {
                let backend = Arc::clone(&repo.backend);
                let operation = self
                    .app
                    .text
                    .fill("operation.cherry-pick", &[("commit", &id.short(7))]);
                started(
                    operation,
                    move || backend.cherry_pick(&[id]),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::RevertRequested(id) | RepoMessage::MergeRevertConfirmed(id) => {
                let backend = Arc::clone(&repo.backend);
                let operation = self
                    .app
                    .text
                    .fill("operation.revert", &[("commit", &id.short(7))]);
                started(
                    operation,
                    move || backend.revert(&[id]),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::ResetRequested { to, mode } => {
                // Only a hard reset destroys anything. Confirming the other two
                // would teach people to click through the warning that matters.
                if !mode.is_destructive() {
                    return Task::done(Message::Repo(
                        index,
                        RepoMessage::ResetConfirmed { to, mode },
                    ));
                }

                let backend = Arc::clone(&repo.backend);
                Task::perform(looked(backend, Incoming::HardReset(to)), move |files| {
                    Message::Repo(index, RepoMessage::HardResetFound { to, files })
                })
            }

            RepoMessage::HardResetFound { to, files } => {
                // Untracked files are left alone, but for those that are named.
                let status = &repo.status;
                let changes = status.staged.len() + status.unstaged.len() + status.conflicted.len();
                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.hard-reset.title", &[("commit", &to.short(7))]),
                    body: with_overwritten(
                        if changes == 0 {
                            self.app.text.get("dialog.hard-reset.clean").to_owned()
                        } else {
                            // Naming the count is the difference between a warning
                            // and a warning someone reads.
                            self.app.text.fill(
                                if changes == 1 {
                                    "dialog.hard-reset.one"
                                } else {
                                    "dialog.hard-reset.many"
                                },
                                &[("count", &changes)],
                            )
                        },
                        &files,
                        &self.app.text,
                    ),
                    confirm_label: self.app.text.get("dialog.hard-reset.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        RepoMessage::ResetConfirmed {
                            to,
                            mode: ResetMode::Hard,
                        },
                    )),
                });
                Task::none()
            }

            RepoMessage::ResetConfirmed { to, mode } => {
                let backend = Arc::clone(&repo.backend);
                let commit = to.short(7);
                let label = self
                    .app
                    .text
                    .fill("operation.reset", &[("commit", &commit)]);
                let work = move || backend.reset(&StartPoint::Commit(to), mode);
                started(label, work, written, index)
            }

            // ---- the conflict resolver ----
            RepoMessage::ConflictOpenRequested(path) => {
                // Already open on this file: reopening would throw away every
                // decision made so far, which is the one thing the resolver
                // must never do.
                if repo.resolver.as_ref().is_some_and(|r| r.path == path) {
                    return Task::none();
                }
                read_conflict(index, repo, path, false)
            }

            RepoMessage::ConflictReadAgain => match &repo.resolver {
                Some(open) => read_conflict(index, repo, open.path.clone(), false),
                None => Task::none(),
            },

            RepoMessage::ConflictWholeRequested => match &repo.resolver {
                Some(open) => read_conflict(index, repo, open.path.clone(), true),
                None => Task::none(),
            },

            RepoMessage::ConflictWholeLoaded(whole) => {
                repo.park_resolver();
                repo.whole = Some(*whole);
                Task::none()
            }

            RepoMessage::ConflictTaken(take) => {
                let Some(open) = repo.whole.as_ref().filter(|open| open.can_take(take)) else {
                    return Task::none();
                };
                let path = open.path.clone();
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.take(&path, take).map(|()| path)).map(move |result| {
                    Message::Repo(index, RepoMessage::ConflictSaved(Box::new(result)))
                })
            }

            RepoMessage::ConflictTakenAsIs => {
                let ready = |open: &&conflicts::Whole| open.disk == conflicts::OnDisk::Ready;
                let Some(open) = repo.whole.as_ref().filter(ready) else {
                    return Task::none();
                };
                let path = open.path.clone();
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.stage(&[path.as_path()]).map(|()| path)).map(
                    move |result| {
                        Message::Repo(index, RepoMessage::ConflictSaved(Box::new(result)))
                    },
                )
            }

            RepoMessage::ConflictFileLoaded(result) => {
                match *result {
                    Ok((path, file)) => {
                        repo.close_conflict();
                        repo.resolver = Some(repo.unpark_resolver(path, file));
                    }
                    Err(error) => {
                        // Leaving the file alone is the honest answer: it may
                        // have been hand-edited into a shape Git never writes,
                        // and rewriting it from a half-understood parse would
                        // lose a side.
                        repo.close_conflict();
                        self.app.toast(&error);
                    }
                }
                Task::none()
            }

            RepoMessage::ConflictResolved(at, resolution) => {
                if let Some(resolver) = &mut repo.resolver {
                    resolver.decide(at, resolution);
                }
                Task::none()
            }

            RepoMessage::ConflictUndone => {
                // The key is heard all over the window, and nothing changes out of sight.
                let is_shown = repo.resolving().is_some();
                if let Some(resolver) = repo.resolver.as_mut().filter(|_| is_shown) {
                    resolver.undo();
                }
                Task::none()
            }

            RepoMessage::ConflictLeftRequested => {
                if let Some(resolver) = &mut repo.resolver
                    && let Some(next) = resolver.next_left()
                {
                    resolver.show(next);
                }
                Task::none()
            }

            RepoMessage::ConflictStepped(delta) => {
                if let Some(resolver) = &mut repo.resolver {
                    resolver.step(delta);
                }
                Task::none()
            }

            RepoMessage::ConflictEditToggled => {
                if let Some(resolver) = &mut repo.resolver {
                    if resolver.editor.is_some() {
                        resolver.editor = None;
                    } else if let Some(region) = resolver.focused_region() {
                        // Seeded with what the current choice would produce, so
                        // editing starts from a preset rather than from blank.
                        let current = resolver
                            .resolutions
                            .get(resolver.focused)
                            .cloned()
                            .unwrap_or_default();
                        let seed = match current {
                            Resolution::Unresolved => region.ours.concat(),
                            other => region.resolved_lines(&other).concat(),
                        };
                        resolver.editor = Some(seed);
                    }
                }
                Task::none()
            }

            RepoMessage::ConflictEdited(text) => {
                // Text arriving after the pane closed belongs to a conflict that
                // is no longer being edited.
                if let Some(resolver) = &mut repo.resolver
                    && resolver.editor.is_some()
                {
                    let eol = resolver.focused_region();
                    let eol = eol.map_or("\n", |region| region.eol.as_str());
                    resolver.write(split_kept(&text, eol));
                    resolver.editor = Some(text);
                }
                Task::none()
            }

            RepoMessage::ConflictMarkedResolved => {
                let Some(resolver) = &repo.resolver else {
                    return Task::none();
                };
                if !resolver.is_resolved() {
                    return Task::none();
                }

                let contents = resolver.rendered();
                let relative = resolver.path.clone();
                let (file, workdir) = (resolver.file.clone(), repo.path.clone());
                let backend = Arc::clone(&repo.backend);

                blocking(move || {
                    conflicts::save(&*backend, &workdir, &relative, &file, &contents)?;
                    Ok(relative)
                })
                .map(move |result| {
                    Message::Repo(index, RepoMessage::ConflictSaved(Box::new(result)))
                })
            }

            RepoMessage::ConflictSaved(result) => match *result {
                Ok(path) => {
                    // The file is no longer conflicted, so the resolver has
                    // nothing left to show, unless another file was opened in it
                    // meanwhile. The refresh repopulates the list.
                    if repo.resolver.as_ref().is_some_and(|r| r.path == path) {
                        repo.resolver = None;
                    }
                    if repo.whole.as_ref().is_some_and(|open| open.path == path) {
                        repo.whole = None;
                    }
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
                Err(error) => {
                    // Said where the file is, with the way on beside it.
                    match &mut repo.resolver {
                        Some(open) if error.kind == ErrorKind::FileChanged => open.changed = true,
                        _ => self.app.toast(&error),
                    }
                    Task::none()
                }
            },

            RepoMessage::SequenceControlRequested(control) => {
                if control == SequenceControl::Abort {
                    // Abort throws away every resolution made so far and moves
                    // HEAD back. It says what it will do before doing it.
                    let verb = operation_verb(repo.state);
                    self.app.confirming = Some(Confirmation {
                        title: self
                            .app
                            .text
                            .fill("dialog.abort.title", &[("operation", &verb)]),
                        body: self
                            .app
                            .text
                            .fill("dialog.abort.body", &[("operation", &verb)]),
                        confirm_label: self
                            .app
                            .text
                            .fill("dialog.abort.confirm", &[("operation", &verb)]),
                        action: Box::new(Message::Repo(index, RepoMessage::SequenceAbortConfirmed)),
                    });
                    return Task::none();
                }

                let backend = Arc::clone(&repo.backend);
                let messages = repo.rewords.clone();
                let operation = self.app.text.fill(
                    "operation.continue",
                    &[("operation", &operation_verb(repo.state))],
                );
                started(
                    operation,
                    move || reword::control(&*backend, control, &messages),
                    |index, result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::SequenceAbortConfirmed => {
                repo.resolver = None;
                repo.whole = None;
                repo.parked.clear();
                repo.rewords.clear();
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.control_sequence(SequenceControl::Abort)).map(
                    move |result| {
                        Message::Repo(index, RepoMessage::SequenceFinished(Box::new(result)))
                    },
                )
            }

            RepoMessage::SequenceFinished(result) => {
                match *result {
                    Ok(outcome) => {
                        // Whatever stops next conflicts over something else.
                        repo.parked.clear();
                        // Stopping again is ordinary: a rebase hits conflicts on
                        // one commit after another, and each stop is a new file
                        // to resolve rather than a failure to report.
                        match outcome {
                            SequenceOutcome::Stopped { .. } => {
                                repo.resolver = None;
                                repo.whole = None;
                            }
                            SequenceOutcome::Completed(remarks) => {
                                repo.rewords.clear();
                                if remarks.stash_kept {
                                    self.app.note(
                                        "toast.autostash.title",
                                        "toast.autostash.body",
                                        &[],
                                    );
                                }
                                if remarks.dropped > 0 {
                                    let count = [("count", &remarks.dropped as &dyn Display)];
                                    let title = if remarks.dropped == 1 {
                                        "toast.dropped.title.one"
                                    } else {
                                        "toast.dropped.title.other"
                                    };
                                    self.app.note(title, "toast.dropped.body", &count);
                                }
                            }
                        }
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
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

            // ---- remotes and tags ----
            RepoMessage::RemoteAddRequested { name, url } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.add_remote(&name, &url))
            }

            RepoMessage::RemoteUrlChangeRequested { name, url } => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.set_remote_url(&name, &url))
            }

            RepoMessage::RemoteRemoveRequested(name) => {
                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.remove-remote.title", &[("name", &name)]),
                    body: self
                        .app
                        .text
                        .fill("dialog.remove-remote.body", &[("name", &name)]),
                    confirm_label: self.app.text.get("dialog.remove-remote.confirm").to_owned(),
                    action: Box::new(Message::Repo(
                        index,
                        RepoMessage::RemoteRemoveConfirmed(name),
                    )),
                });
                Task::none()
            }

            RepoMessage::RemoteRemoveConfirmed(name) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.remove_remote(&name))
            }

            RepoMessage::TagCreateRequested { name, at, message } => {
                let backend = Arc::clone(&repo.backend);
                let spec = TagSpec { name, at, message };
                let operation = self.app.text.fill("operation.tag", &[("name", &spec.name)]);
                started(
                    operation,
                    move || backend.create_tag(&spec),
                    |index, result| {
                        Message::Repo(index, RepoMessage::WriteFinished(Box::new(result)))
                    },
                    index,
                )
            }

            RepoMessage::TagDeleteRequested(name) => {
                self.app.confirming = Some(Confirmation {
                    title: self
                        .app
                        .text
                        .fill("dialog.delete-tag.title", &[("name", &name)]),
                    body: self
                        .app
                        .text
                        .fill("dialog.delete-tag.body", &[("name", &name)]),
                    confirm_label: self.app.text.get("dialog.delete-tag.confirm").to_owned(),
                    action: Box::new(Message::Repo(index, RepoMessage::TagDeleteConfirmed(name))),
                });
                Task::none()
            }

            RepoMessage::TagDeleteConfirmed(name) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.delete_tag(&name))
            }

            RepoMessage::TagPushRequested { remote, name } => {
                let backend = Arc::clone(&repo.backend);
                // Fully qualified on both sides, so a tag and a branch of the same
                // name cannot be confused for one another on either end.
                let spec = PushSpec {
                    refspec: format!("refs/tags/{name}:refs/tags/{name}"),
                    force: ForceMode::None,
                    set_upstream: false,
                };
                let label = self
                    .app
                    .text
                    .fill("operation.push", &[("name", &name), ("remote", &remote)]);

                self.start_operation(index, label, move |progress, cancel| {
                    backend
                        .push(&remote, &spec, progress, cancel)
                        .map(OperationOutcome::Pushed)
                })
            }

            RepoMessage::DivergenceLoaded(result) => {
                match *result {
                    Ok(divergence) => repo.divergence = divergence,
                    // A failure here costs an indicator, not a feature. Saying so
                    // in a toast would be a dialog about an arrow.
                    Err(error) => {
                        tracing::warn!(
                            summary = %error.summary,
                            "could not compute ahead/behind"
                        );
                    }
                }
                Task::none()
            }

            RepoMessage::StagingRowSelected(row) => {
                if let DetailPane::WorkingDirectory {
                    selected, lines, ..
                } = &mut repo.detail
                {
                    // Indices are relative to the open file's diff, so opening
                    // a different one makes them meaningless rather than stale.
                    if *selected != Some(row) {
                        lines.clear();
                    }
                    *selected = Some(row);
                    repo.hunk = 0;
                }

                // A conflicted row opens the resolver on its file; any other row
                // closes it, so the decisions on screen always belong to the
                // file named above them.
                match row.section {
                    Section::Conflicted => {
                        match repo
                            .status
                            .conflicted
                            .get(row.index)
                            .map(|c| c.path.clone())
                        {
                            Some(path) => Task::done(Message::Repo(
                                index,
                                RepoMessage::ConflictOpenRequested(path),
                            )),
                            None => Task::none(),
                        }
                    }
                    _ => {
                        repo.close_conflict();
                        Task::none()
                    }
                }
            }

            RepoMessage::SubjectChanged(text) => {
                repo.draft.editing = true;
                // Newlines are how a subject stops being a subject. Pasting a
                // whole message into the field folds the rest into the body
                // rather than silently producing a one-line commit.
                match text.split_once('\n') {
                    Some((subject, rest)) => {
                        repo.draft.subject = subject.to_owned();
                        if !rest.trim().is_empty() {
                            if !repo.draft.body.is_empty() {
                                repo.draft.body.push('\n');
                            }
                            repo.draft.body.push_str(rest.trim_start_matches('\n'));
                        }
                    }
                    None => repo.draft.subject = text,
                }
                Task::none()
            }

            RepoMessage::BodyChanged(text) => {
                repo.draft.editing = true;
                repo.draft.body = text;
                Task::none()
            }

            RepoMessage::AmendToggled(on) => {
                repo.draft.amend = on;
                // Amending starts from the message being replaced, the way
                // `git commit --amend` opens an editor already holding it. Read
                // from `HEAD`: the graph is of every branch, and may begin with
                // the commit of another.
                if !on || !repo.draft.subject.trim().is_empty() {
                    return Task::none();
                }
                let backend = Arc::clone(&repo.backend);
                let read = move || match backend.head()?.target() {
                    Some(id) => backend.commit(id).map(Some),
                    None => Ok(None),
                };
                blocking(read).map(move |result| {
                    Message::Repo(index, RepoMessage::AmendedRead(Box::new(result)))
                })
            }

            RepoMessage::AmendedRead(result) => match *result {
                Ok(Some(head)) => {
                    // Something may have been typed since, or the box cleared.
                    if repo.draft.amend && repo.draft.subject.trim().is_empty() {
                        repo.draft.subject = head.commit.summary;
                        repo.draft.body = head.commit.body.unwrap_or_default();
                    }
                    Task::none()
                }
                Ok(None) => Task::none(),
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },

            RepoMessage::SignOffToggled(on) => {
                repo.draft.sign_off = on;
                Task::none()
            }

            RepoMessage::EditingChanged(editing) => {
                repo.draft.editing = editing;
                Task::none()
            }

            // With a push it is two operations, not one: a commit that succeeds is kept
            // even when the push fails, which is the common case since the push is the
            // half that needs a network and a credential.
            request @ (RepoMessage::CommitRequested | RepoMessage::CommitAndPushRequested) => {
                // A repository mid-rebase does not offer to commit, and an
                // empty subject is not a message Git will accept.
                if repo.state.is_in_progress() || !repo.draft.is_ready() {
                    return Task::none();
                }
                if repo.ticks.is_busy() {
                    repo.ticks.wait_with(request);
                    return Task::none();
                }
                // Of this commit alone. One that did not start leaves nothing to push later.
                repo.draft.push_after_commit =
                    matches!(request, RepoMessage::CommitAndPushRequested);
                if !repo.commits_index() {
                    return self.commit_ticked(index, false);
                }
                repo.ticks.by_hand();

                let message = repo.draft.message();
                let opts = CommitOpts {
                    amend: repo.draft.amend,
                    sign_off: repo.draft.sign_off,
                    allow_empty: false,
                    ..CommitOpts::default()
                };
                let backend = Arc::clone(&repo.backend);

                let operation = self.app.text.get("operation.commit").to_owned();
                started(
                    operation,
                    move || backend.create_commit(&message, opts),
                    |index, result| Message::Repo(index, RepoMessage::Committed(Box::new(result))),
                    index,
                )
            }

            RepoMessage::CommitAllRequested => {
                repo.draft.push_after_commit = false;
                self.commit_ticked(index, false)
            }
            RepoMessage::CommitAllConfirmed => self.commit_ticked(index, true),

            RepoMessage::Committed(result) => {
                repo.ticks.commit_ends();
                // Begun before the commit was made, they would show its files once more.
                repo.reading_status.outdate();
                repo.rereading.outdate();
                match *result {
                    Ok(id) => {
                        let then_push = repo.draft.push_after_commit;
                        // The draft is only cleared once the commit actually
                        // landed. A failed hook must not cost the user the message
                        // they wrote.
                        let draft = std::mem::take(&mut repo.draft);
                        // Undoing an amend would have to bring the replaced commit
                        // back, and the first commit has nothing to go back to.
                        let first = matches!(repo.head, Head::Unborn { .. });
                        repo.last_commit = (!draft.amend && !then_push && !first)
                            .then_some(LastCommit { id, draft });
                        let mut tasks = vec![Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))];
                        if then_push {
                            tasks.push(Task::done(Message::Repo(
                                index,
                                RepoMessage::PushRequested {
                                    force: ForceMode::None,
                                },
                            )));
                        }
                        Task::batch(tasks)
                    }
                    Err(error) => {
                        // The push is abandoned with it: pushing a commit that was
                        // never made is not what was asked for.
                        repo.draft.push_after_commit = false;
                        self.app.toast(&error);
                        // It may have got part of the way.
                        Task::done(Message::Repo(
                            index,
                            RepoMessage::RepositoryChanged(Change::Repository),
                        ))
                    }
                }
            }

            RepoMessage::WhitespaceToggled => self.toggle_whitespace(index),
            RepoMessage::DiffsRead(number, result) => self.diffs_read(index, number, *result),

            RepoMessage::WhitespaceRead(asked, result) => {
                self.whitespace_read(index, asked, *result)
            }

            RepoMessage::PreviewLoaded(of, result) => {
                // Another file may have been opened since.
                if let Some(preview) = &mut repo.preview
                    && preview.of == *of
                {
                    match *result {
                        Ok(content) => preview.content = content,
                        // The pane says there is nothing to show, which is so.
                        Err(error) => {
                            tracing::warn!(error = %error.summary, "no preview of the open file");
                            preview.content = None;
                        }
                    }
                }
                Task::none()
            }

            RepoMessage::OpenIn(kind, file) => {
                let folder = repo.path.clone();
                let file = file.map(|file| folder.join(file));
                let tool = self.app.tool(kind);
                tools::open(kind, tool, folder, file)
            }

            RepoMessage::UndoCommitRequested => {
                let Some(last) = repo.undoable() else {
                    self.app.toast(&GitError::NotUndoable.into());
                    return Task::none();
                };
                let id = last.id;
                let backend = Arc::clone(&repo.backend);
                blocking(move || backend.undo_commit(id)).map(move |result| {
                    Message::Repo(index, RepoMessage::CommitUndone(Box::new(result)))
                })
            }

            RepoMessage::CommitUndone(result) => match *result {
                Ok(()) => {
                    // A message begun since the commit is the newer one, and
                    // stays. The old one is still in the reflog.
                    if let Some(last) = repo.last_commit.take()
                        && repo.draft.subject.trim().is_empty()
                        && repo.draft.body.trim().is_empty()
                    {
                        repo.draft = Draft {
                            editing: repo.draft.editing,
                            ..last.draft
                        };
                    }
                    Task::done(Message::Repo(
                        index,
                        RepoMessage::RepositoryChanged(Change::Repository),
                    ))
                }
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },

            RepoMessage::LinesPicked(places, picked) => {
                if crate::whitespace::is_abridged(repo) {
                    // They are places in another diff.
                } else if repo.ticks_lines() {
                    repo.tick_lines(places, picked);
                } else if let DetailPane::WorkingDirectory { lines, .. } = &mut repo.detail {
                    for place in places {
                        if picked {
                            lines.insert(place);
                        } else {
                            lines.remove(&place);
                        }
                    }
                }
                Task::none()
            }

            RepoMessage::HunkDiscardRequested(hunk) => {
                self.ask_to_discard(index, &PatchSelection::hunk(hunk));
                Task::none()
            }

            RepoMessage::SelectedLinesDiscardRequested => {
                // Where a tick is for the commit, those without one.
                let selection = match repo.ticks_lines() {
                    true => crate::ticks::selection(repo.lines_left_out()),
                    false => picked_lines(repo),
                };
                self.ask_to_discard(index, &selection);
                Task::none()
            }

            RepoMessage::PatchDiscardConfirmed(patch) => {
                let backend = Arc::clone(&repo.backend);
                write_task(index, move || backend.discard_patch(&patch))
            }

            RepoMessage::HunkStageRequested(hunk) => {
                self.apply_patch(index, PatchSelection::hunk(hunk))
            }

            RepoMessage::SelectedLinesStageRequested => {
                let selection = picked_lines(repo);
                self.apply_patch(index, selection)
            }

            // Reread and apply in place. Reopening would push a *second* entry
            // for the same repository and reset the user's scroll and
            // selection — every write, and eventually every file save once the
            // watcher exists.
            // A file save cannot move a ref, so it must not cost a walk of the
            // whole history. `invalidate` drops the memoised topological order,
            // and rebuilding it is benchmarked at about a second against
            // 100,000 commits — which is what every editor save used to pay,
            // continuously, on a large repository.
            RepoMessage::RepositoryChanged(Change::Worktree) => {
                if !repo.reading_status.begin() {
                    return Task::none();
                }
                repo.read_status(index)
            }

            RepoMessage::RepositoryChanged(Change::Repository) => {
                repo.backend.invalidate();
                if !repo.rereading.begin() {
                    return Task::none();
                }
                let backend = Arc::clone(&repo.backend);
                // The working directory is read next then, with its diffs.
                let with_status = !matches!(repo.selection, Some(Selection::WorkingDirectory));
                blocking(move || reread(backend.as_ref(), with_status)).map(move |result| {
                    Message::Repo(index, RepoMessage::Refreshed(Box::new(result)))
                })
            }

            RepoMessage::Refreshed(result) => {
                // Shown even if it is out of date already, or a repository that never
                // rests would not be shown at all.
                let once_more = repo.rereading.end().then(|| {
                    let changed = RepoMessage::RepositoryChanged(Change::Repository);
                    Task::done(Message::Repo(index, changed))
                });
                let refreshed = match *result {
                    Ok(refreshed) => refreshed,
                    Err(error) => {
                        return once_more.unwrap_or_else(|| {
                            self.app.toast(&error);
                            Task::none()
                        });
                    }
                };

                // History is only another one once a reference is at a commit that it has
                // not. A checkout and a new branch leave it as it is.
                let targets = refreshed.refs.targets(&refreshed.head);
                let is_moved =
                    repo.refs.targets(&repo.head) != targets && !repo.graph.has_all(&targets);
                let is_renamed = repo.refs != refreshed.refs;
                let is_other = *repo.areas != refreshed.areas;
                *repo.areas = refreshed.areas;
                repo.head = refreshed.head;
                repo.refs = refreshed.refs;
                repo.state = refreshed.state;
                // The view of the working directory is about to be read again,
                // status and diffs together. Until then its open row is an index
                // into the status it came with.
                let mut left_out = None;
                if !matches!(repo.detail, DetailPane::WorkingDirectory { .. }) {
                    match refreshed.status {
                        Some(status) => repo.take_status(status, once_more.is_none()),
                        // They went on to something else meanwhile.
                        None => {
                            let changed = RepoMessage::RepositoryChanged(Change::Worktree);
                            left_out = Some(Task::done(Message::Repo(index, changed)));
                        }
                    }
                }
                repo.stashes = refreshed.stashes;
                // A remote may have been added, removed or repointed, so which
                // forge repository this is can change without the app
                // restarting.
                let origin = forge::Origin::of(&refreshed.remotes);
                let known = &repo.prs.origin;
                let is_repointed = (&origin.own, &origin.upstream) != (&known.own, &known.upstream);
                let mut is_elsewhere = false;
                if is_repointed {
                    repo.prs.origin = origin;
                    let login = self.app.forge.login();
                    is_elsewhere = repo.prs.settle(&self.app.forks, login);
                }
                repo.remotes = refreshed.remotes;
                repo.submodules = refreshed.submodules;
                repo.worktrees = refreshed.worktrees;

                // It stays as it is while no reference moved, however long it is. The number
                // tells of a clone that got more of its history.
                let is_new = is_moved
                    || repo
                        .graph
                        .needs_reading(refreshed.total, &refreshed.first_page);
                if is_new {
                    let old = repo.graph.read_again(refreshed.first_page, refreshed.total);
                    elsewhere(old);
                }
                if is_renamed {
                    repo.graph.name_after(&repo.refs);
                    if let Some(below) = &mut repo.below {
                        below.view.name_after(&repo.refs);
                    }
                }

                let gone = self.leave_what_is_gone(index);
                let repo = &self.app.repos[index];
                // What was done has an entry, and may have lost or found a commit.
                let reflog = repo.reflog.as_ref().map(|_| repo.read_reflog(index));
                let is_read = !self.app.repos[index].graph.read_now().loading_more;
                let history = match (is_new, is_read) {
                    (false, _) => Task::none(),
                    (true, true) => self.checkpoint_task(index),
                    (true, false) => self.load_more_task(index),
                };
                let mut tasks = vec![
                    history,
                    // Refs may have moved, so ahead/behind may have changed. It
                    // rides along here rather than inside `reread` so a slow
                    // count never delays the branch list and the graph.
                    self.divergence_task(index),
                ];
                tasks.extend(gone);
                // The staging view holds diffs, which the write just changed.
                // Reselecting reloads them through the one path that knows how.
                if matches!(
                    self.app.repos[index].selection,
                    Some(Selection::WorkingDirectory)
                ) {
                    tasks.push(Task::done(Message::Repo(
                        index,
                        RepoMessage::Selected(Selection::WorkingDirectory),
                    )));
                }
                tasks.extend(reflog);
                tasks.extend(once_more);
                tasks.extend(left_out);
                if is_elsewhere {
                    tasks.push(self.poll_other(index));
                }
                if is_moved || is_other {
                    tasks.push(self.read_area_again(index));
                }
                Task::batch(tasks)
            }

            // ---- pull requests ----
            RepoMessage::PrsRefreshRequested => {
                if repo.prs.repo.is_some() {
                    repo.prs.state = PrState::Loading;
                }
                self.poll_task(index)
            }

            RepoMessage::PrsOfForkChosen(shows) => {
                let Some(own) = &repo.prs.origin.own else {
                    return Task::none();
                };
                self.app.forks.choose(own, shows);
                // A fork can be open more than once.
                let login = self.app.forge.login();
                let all = self.app.repos.iter_mut().enumerate();
                let other = all.filter_map(|(at, repo)| {
                    let is_other = repo.prs.settle(&self.app.forks, login);
                    is_other.then_some((at, repo.serial))
                });
                let other: Vec<_> = other.collect();
                let polls = other.into_iter();
                let polls =
                    polls.map(|(at, serial)| Self::begun(Some(serial), self.poll_other(at)));
                Task::batch(polls.collect::<Vec<_>>())
            }

            RepoMessage::PrsLoaded(number, result) => {
                if !repo.prs.takes(number) {
                    return Task::none();
                }
                match *result {
                    Ok(PrsLoad::Lineage(lineage)) => {
                        repo.prs.origin.lineage = lineage;
                        let login = self.app.forge.login();
                        return match repo.prs.settle(&self.app.forks, login) {
                            true => self.poll_other(index),
                            false => self.poll_task(index),
                        };
                    }
                    Ok(PrsLoad::Loaded { items, budget }) => {
                        repo.prs.schedule.succeeded(budget);
                        // hideGit may see it by now, so GitHub can say what it is a fork of.
                        let origin = &mut repo.prs.origin;
                        if origin.lineage == forge::Lineage::Unknown && origin.own == repo.prs.repo
                        {
                            origin.lineage = forge::Lineage::Unasked;
                        }
                        // Compared *before* the list is replaced, because the
                        // comparison is against what was there.
                        let observed = repo.prs.watcher.observe(&items);
                        repo.prs.items = items;
                        repo.prs.state = PrState::Loaded;
                        // The one on screen, or it would say that its checks are
                        // running until it is selected again.
                        if let DetailPane::PullRequest(open) = &mut repo.detail
                            && let Some(now) = repo.prs.find(open.pr.number)
                        {
                            open.pr = now.clone();
                        }

                        let forge_repo = repo.prs.repo.clone();

                        self.app.notify(&observed.alerts, index);

                        // Each ending costs one more request, and only for pull
                        // requests you wrote.
                        let Some((client, forge_repo)) =
                            self.app.forge.client.clone().zip(forge_repo)
                        else {
                            return Task::none();
                        };
                        return Task::batch(observed.vanished.into_iter().map(|number| {
                            forge::ending(Arc::clone(&client), index, forge_repo.clone(), number)
                        }));
                    }
                    // Its own state rather than a toast: it is about this
                    // repository, it persists until somebody installs the app,
                    // and its action belongs in the panel where the question
                    // comes up.
                    Ok(PrsLoad::NotInstalled { install_url }) => {
                        repo.prs.items.clear();
                        repo.prs.state = PrState::NotInstalled { install_url };
                    }
                    Ok(PrsLoad::NotPermitted { settings_url, said }) => {
                        repo.prs.items.clear();
                        repo.prs.state = PrState::NotPermitted { settings_url, said };
                    }
                    // A failed poll updates an indicator; it never raises a
                    // dialog and never clears what was last known. `items` is
                    // deliberately left alone so the panel goes stale rather
                    // than empty.
                    Err(error) => {
                        repo.prs.schedule.failed();
                        tracing::debug!(error = %error.summary, "a poll failed");
                        repo.prs.state = PrState::Stale(error.summary);
                        // It stays that way until somebody signs in, and so do the
                        // alerts. Said once: every other repository hears the same.
                        if error.kind == ErrorKind::SignedOut
                            && self.app.forge.identity.take().is_some()
                        {
                            let (title, body) = ("toast.signed-out.title", "toast.signed-out.body");
                            self.app.note(title, body, &[]);
                        }
                    }
                }
                Task::none()
            }

            RepoMessage::PrEndingLoaded(number, result) => {
                // Never the poll's trouble: the pull request is gone from the list
                // either way. How it ended is asked again with the next one.
                let Ok(detail) = *result else {
                    repo.prs.watcher.ending_unknown(number);
                    return Task::none();
                };

                let event = match detail.lifecycle {
                    hidegit_forge::Lifecycle::Merged => hidegit_forge::AlertEvent::PrMerged,
                    hidegit_forge::Lifecycle::Closed => hidegit_forge::AlertEvent::PrClosed,
                    // It is open after all — it fell off the page rather than
                    // ending, which a repository with more than `PAGE` open
                    // pull requests can do. Not an event.
                    hidegit_forge::Lifecycle::Open => return Task::none(),
                };

                self.app.notify(
                    &[hidegit_forge::Alert {
                        event,
                        number: detail.pr.number,
                        title: detail.pr.title.clone(),
                        url: detail.pr.url.clone(),
                    }],
                    index,
                );
                Task::none()
            }

            RepoMessage::PrDetailLoaded(result) => {
                // Something else may have been selected while GitHub answered.
                let Some(Selection::PullRequest(wanted)) = repo.selection else {
                    return Task::none();
                };
                match *result {
                    Ok(detail) if detail.pr.number == wanted => {
                        repo.detail = DetailPane::PullRequest(Box::new(detail));
                    }
                    Err(error) if matches!(repo.detail, DetailPane::Loading) => {
                        repo.detail = DetailPane::Failed(error);
                    }
                    Ok(_) | Err(_) => {}
                }
                Task::none()
            }

            RepoMessage::PrOpenRequested(number) => {
                let (Some(client), Some(forge_repo)) =
                    (self.app.forge.client.as_ref(), repo.prs.repo.as_ref())
                else {
                    return Task::none();
                };

                // The pull request's own URL when it is known, because a
                // repository that has been renamed still answers on its old
                // path and an assembled URL would not.
                let url = repo.prs.find(number).map_or_else(
                    || forge::web_url(client, forge_repo, WebTarget::PullRequest(number)),
                    |pr| pr.url.clone(),
                );
                Task::done(Message::OpenUrl(url))
            }

            RepoMessage::PrCreateRequested {
                head,
                base,
                title,
                body,
            } => {
                let (Some(client), Some(forge_repo)) =
                    (self.app.forge.client.clone(), repo.prs.repo.clone())
                else {
                    return Task::none();
                };

                let fork = forge::fork_of(&forge_repo, repo.pushes_to());
                forge::create(
                    client,
                    index,
                    forge_repo,
                    NewPullRequest {
                        title,
                        body,
                        head,
                        fork,
                        base,
                        draft: false,
                    },
                )
            }

            RepoMessage::PrToBrowser(url) => {
                let (title, body) = ("toast.pr-browser.title", "toast.pr-browser.body");
                self.app.note(title, body, &[]);
                Task::done(Message::OpenUrl(url))
            }

            // It is shown as one that was opened, and what was typed is not in it.
            RepoMessage::PrFound(there) => {
                let (title, body) = ("toast.pr-there.title", "toast.pr-there.body");
                self.app.note(title, body, &[]);
                Task::done(Message::Repo(
                    index,
                    RepoMessage::PrCreated(Box::new(Ok(*there))),
                ))
            }

            RepoMessage::PrCreated(result) => match *result {
                Ok(created) => {
                    let number = created.number;
                    // Inserted rather than waited for: the poll that would have
                    // brought it may be minutes away, and a pull request that
                    // does not appear after being opened reads as a failure.
                    repo.prs.items.retain(|pr| pr.number != number);
                    repo.prs.items.insert(0, created);
                    repo.prs.state = PrState::Loaded;

                    Task::done(Message::Repo(
                        index,
                        RepoMessage::Selected(Selection::PullRequest(number)),
                    ))
                }
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },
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

        watches.chain(polls).chain(updates).collect()
    }

    /// Which modal, if any, currently owns the keyboard.
    ///
    /// Topmost first, matching the order `overlay::wrap` stacks them: a
    /// confirmation raised from a sheet sits over that sheet, so `Esc` has to
    /// dismiss the confirmation rather than the thing underneath it.
    fn modal_keys(&self) -> Option<Modal> {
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
fn bound(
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

fn shortcut(key: &keyboard::Key, modifiers: keyboard::Modifiers, cx: KeyContext) -> Message {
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
fn modal_shortcut(key: &keyboard::Key, modal: Modal) -> Message {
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

/// Reads a path in conflict, to be settled by its parts when it has any, or as a
/// `whole` when that is asked for.
fn read_conflict(index: usize, repo: &OpenRepo, path: PathBuf, whole: bool) -> Task<Message> {
    let mut conflicted = repo.status.conflicted.iter();
    let Some(kind) = conflicted.find(|c| c.path == path).map(|c| c.kind) else {
        return Task::none();
    };
    let (backend, workdir) = (Arc::clone(&repo.backend), repo.path.clone());
    blocking(move || {
        let opened = conflicts::open(&*backend, &workdir, &path, kind, whole)?;
        Ok((path, opened))
    })
    .map(move |result| {
        let message = match result {
            Ok((path, conflicts::Opened::Parts(file))) => {
                RepoMessage::ConflictFileLoaded(Box::new(Ok((path, file))))
            }
            Ok((_, conflicts::Opened::Whole(whole))) => {
                RepoMessage::ConflictWholeLoaded(Box::new(whole))
            }
            Err(error) => RepoMessage::ConflictFileLoaded(Box::new(Err(error))),
        };
        Message::Repo(index, message)
    })
}

/// Opens a repository and reads enough to render its first screen.
///
/// One blocking unit of work rather than five chained messages: the screen is
/// not useful until all of it has arrived, and five round trips would show four
/// intermediate states nobody wants to see.
fn open_repository(
    path: &std::path::Path,
    known: &[PathBuf],
    say: &dyn Fn(crate::state::OpenPhase),
) -> Result<OpenedRepository, GitError> {
    use crate::state::OpenPhase;

    say(OpenPhase::Opening);
    let backend = HybridBackend::open(path)?;

    say(OpenPhase::Refs);
    let head = backend.head()?;
    let refs = backend.refs()?;

    say(OpenPhase::Worktree);
    let state = backend.repo_state()?;
    let status = backend.status()?;
    let stashes = backend.stashes()?;
    let remotes = backend.remotes()?;
    let submodules = backend.submodules()?;
    let worktrees = backend.worktrees()?;
    // Both halves at open and never again. Installing `git-lfs` while a
    // repository is on screen is not a thing that happens, and a toast that
    // came back on every file save would be worse than what it reports.
    let needs_lfs = backend.uses_lfs()? && !hidegit_core::process::lfs_available();

    say(OpenPhase::Counting);
    let total = backend.commit_count(&RevSpec::All)?;

    say(OpenPhase::History);
    let first_page = backend.log(&RevSpec::All, LogPage::first(PAGE_SIZE))?;

    let areas = backend.areas()?;
    let path = backend.workdir().to_path_buf();
    // It opens without it too.
    let workspace = hidegit_core::workspace_of(&path, known).unwrap_or_else(|error| {
        tracing::warn!(?path, ?error, "the folders could not be looked at");
        None
    });

    Ok(OpenedRepository {
        path,
        backend: Arc::new(backend),
        head,
        refs,
        state,
        status,
        stashes,
        remotes,
        submodules,
        worktrees,
        needs_lfs,
        workspace,
        areas,
        total,
        first_page,
    })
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
fn commit_sheet(index: usize, id: ObjectId, text: &Catalogue) -> ActionSheet {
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

/// Splits text into lines that keep their own terminators.
///
/// The counterpart to what `hidegit_core::conflict` does when it parses, so a
/// hand-typed resolution goes back through `render` in the same shape every
/// other side is in. Without it a custom resolution would arrive as one line
/// containing newlines, and joining it to another side would glue them.
///
/// Text fields hold `\n` alone, so every line is given the file's own `eol`.
fn split_kept(text: &str, eol: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace('\n', eol);
    let mut lines = Vec::new();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(at) => {
                lines.push(rest[..=at].to_owned());
                rest = &rest[at + 1..];
            }
            None => {
                lines.push(rest.to_owned());
                break;
            }
        }
    }
    lines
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

/// Merge or rebase, for a pull that finds commits on both sides and nothing in the
/// configuration about what to do then.
fn ask_how_to_pull(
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

fn written(index: usize, result: Result<(), UiError>) -> Message {
    Message::Repo(index, RepoMessage::WriteFinished(Box::new(result)))
}

fn write_task<F>(index: usize, f: F) -> Task<Message>
where
    F: FnOnce() -> Result<(), GitError> + Send + 'static,
{
    blocking(f).map(move |result| written(index, result))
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

/// The lines picked out of the open file, as part of a patch.
fn picked_lines(repo: &OpenRepo) -> PatchSelection {
    let DetailPane::WorkingDirectory { lines, .. } = &repo.detail else {
        return PatchSelection::default();
    };
    crate::ticks::selection(lines.iter().copied())
}

/// The folder name a clone of `url` should land in.
///
/// The last path segment with any `.git` suffix removed, which is what `git clone`
/// itself does. Falls back to `repository` for a URL with nothing usable in it,
/// rather than cloning into a folder called `""`.
pub(crate) fn repository_name(url: &str) -> String {
    // A folder on Windows can be one too.
    let last = url
        .rsplit(['/', ':', '\\'])
        .find(|segment| !segment.is_empty())
        .unwrap_or("");
    let name = last.strip_suffix(".git").unwrap_or(last);

    if name.is_empty() {
        "repository".to_owned()
    } else {
        name.to_owned()
    }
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

/// The first few of `files`, one to a line because a name can have spaces and commas
/// in it, and how many more there are.
fn some_of(files: &[PathBuf], text: &Catalogue) -> String {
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
fn with_overwritten(body: String, files: &[PathBuf], text: &Catalogue) -> String {
    if files.is_empty() {
        return body;
    }
    let files = some_of(files, text);
    let also = text.fill("dialog.overwrite.also", &[("files", &files)]);
    format!("{body}\n\n{also}")
}

/// Asks whether to pick or revert a merge, which takes everything that it brought
/// into its first parent.
fn ask_about_merge(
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
fn ask_about_nested(nested: &[PathBuf], text: &Catalogue, go: Message) -> Confirmation {
    let files = some_of(nested, text);
    Confirmation {
        title: text.get("dialog.stage-nested.title").to_owned(),
        body: text.fill("dialog.stage-nested.body", &[("files", &files)]),
        confirm_label: text.get("dialog.stage-nested.confirm").to_owned(),
        action: Box::new(go),
    }
}

fn ask_to_overwrite(files: &[PathBuf], text: &Catalogue, go: Message) -> Confirmation {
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
fn describe_discard(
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

/// Rereads everything a change to the repository can affect.
///
/// The counterpart to `open_repository`, and deliberately separate from it:
/// opening creates an entry, refreshing updates one.
fn reread(backend: &dyn GitBackend, with_status: bool) -> Result<Refreshed, GitError> {
    Ok(Refreshed {
        head: backend.head()?,
        refs: backend.refs()?,
        state: backend.repo_state()?,
        status: with_status.then(|| backend.status()).transpose()?,
        // One ref and one reflog, which is cheap enough for the watcher path —
        // unlike ahead/behind, which is a walk per branch and has its own task.
        stashes: backend.stashes()?,
        // Read here rather than in its own task: it is a config read, not a walk,
        // and a remote that was just added has to appear at once.
        remotes: backend.remotes()?,
        // Free for the overwhelming majority of repositories, which have no
        // `.gitmodules` at all and stop at that one lookup. Where there are
        // submodules it costs a repository open each, which is the price of
        // knowing where the nested checkouts actually are — and a submodule
        // that moved has to stop looking current the moment it does.
        submodules: backend.submodules()?,
        // One directory listing when there are none, which is every repository
        // nobody has run `git worktree add` in. It is on this path rather than
        // its own because a worktree added from another terminal holds a branch
        // this one can no longer check out, and a stale list makes that
        // refusal look like a bug.
        worktrees: backend.worktrees()?,
        // The index and the manifests at the root: a millisecond for forty packages.
        areas: backend.areas()?,
        total: backend.commit_count(&RevSpec::All)?,
        first_page: backend.log(&RevSpec::All, LogPage::first(PAGE_SIZE))?,
    })
}

/// The page of history after the first `there` commits, the `last` of which it begins with
/// to see that it is still the same history. A commit that was made between two pages would
/// have one of the others there twice, and be missing itself.
fn page_after(
    backend: &dyn GitBackend,
    there: usize,
    last: Option<ObjectId>,
    total: usize,
    reading: u64,
) -> Result<Page, GitError> {
    let again = usize::from(last.is_some());
    let page = LogPage {
        skip: there - again,
        limit: PAGE_SIZE + again,
    };
    let mut commits = backend.log(&RevSpec::All, page)?;
    let is_other = last.is_some() && commits.first().map(|one| one.id) != last;
    match is_other {
        true => commits.clear(),
        false => _ = commits.drain(..again),
    }
    let more = there + commits.len() < total && !commits.is_empty();
    Ok(Page {
        reading,
        commits,
        more,
        is_other,
    })
}

fn below_of(below: &mut Option<Below>) -> Option<&mut GraphView> {
    below.as_mut().map(|below| &mut below.view)
}

fn load_commit(backend: &dyn GitBackend, id: ObjectId) -> Result<CommitLoad, GitError> {
    let detail = backend.commit(id)?;
    let diff = backend.diff(&DiffTarget::Commit(id))?;

    Ok(CommitLoad { id, detail, diff })
}

#[cfg(test)]
mod tests {
    mod drive;

    use super::*;
    use crate::fixtures::*;
    use crate::message::StatusLoad;
    use hidegit_core::FakeBackend;
    use hidegit_core::model::{
        ChangeStatus, Commit, Diff, DiffLine, FileDiff, Head, Hunk, LineKind, RefKind, RefName,
        Refs, RepoState, WorktreeStatus,
    };
    use hidegit_core::ops::RebaseAction;
    use time::OffsetDateTime;

    #[test]
    fn dropping_a_branch_asks_before_anything_runs() {
        let mut app = app_with_branches();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BranchDropped {
                source: "feature".to_owned(),
                target: "main".to_owned(),
            },
        ));

        let sheet = app.app.sheet.as_ref().expect("a drop asks first");
        let labels: Vec<&str> = sheet.items.iter().map(|i| i.label.as_str()).collect();
        // Every entry names both branches: a gesture is exactly the thing whose
        // direction people misread.
        assert!(
            labels.contains(&"Merge feature into main"),
            "got {labels:?}"
        );
        assert!(
            labels.contains(&"Rebase main onto feature…"),
            "got {labels:?}"
        );
        assert_eq!(sheet.title, "feature → main");
    }

    #[test]
    fn the_drag_direction_does_not_change_what_is_offered() {
        // Both operations act on the checked-out branch, so dragging `main`
        // onto `feature` offers exactly what the reverse does. Only the title
        // records which way the hand moved.
        let mut app = app_with_branches();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BranchDropped {
                source: "main".to_owned(),
                target: "feature".to_owned(),
            },
        ));

        let sheet = app.app.sheet.as_ref().expect("a drop asks first");
        let labels: Vec<&str> = sheet.items.iter().map(|i| i.label.as_str()).collect();
        assert!(
            labels.contains(&"Merge feature into main"),
            "got {labels:?}"
        );
        assert_eq!(sheet.title, "main → feature");
    }

    #[test]
    fn a_drop_between_two_branches_you_are_not_on_says_so() {
        // Both operations need a checkout first, and doing that silently is the
        // unintended thing the gesture has to avoid.
        let mut app = app_with_branches();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BranchDropped {
                source: "one".to_owned(),
                target: "two".to_owned(),
            },
        ));

        assert!(app.app.sheet.is_none());
        assert_eq!(app.app.toasts.len(), 1);
        assert!(
            app.app.toasts[0].summary.contains("checked out"),
            "got {:?}",
            app.app.toasts[0].summary
        );
    }

    #[test]
    fn a_drop_mid_operation_says_what_is_in_the_way() {
        let mut app = app_with_branches();
        {
            let repo = app.app.repos.get_mut(0).unwrap();
            repo.state = RepoState::Rebasing;
        }

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BranchDropped {
                source: "feature".to_owned(),
                target: "main".to_owned(),
            },
        ));

        // A rebase owns HEAD until it is finished or aborted.
        assert!(app.app.sheet.is_none());
        let said: Vec<_> = app.app.toasts.iter().map(|toast| &toast.advice).collect();
        assert_eq!(said, [app.app.text.get("commit.blocked.in-progress")]);
    }

    #[test]
    fn a_hard_reset_names_what_it_will_destroy() {
        let mut app = app_with(3);
        {
            let repo = app.app.repos.get_mut(0).unwrap();
            *repo.status = dirty();
        }
        let id = app.app.active_repo().unwrap().graph.commits[1].id;

        drive::settle(
            &mut app,
            Message::Repo(
                0,
                RepoMessage::ResetRequested {
                    to: id,
                    mode: ResetMode::Hard,
                },
            ),
        );

        let confirming = app.app.confirming.as_ref().expect("a hard reset confirms");
        // A warning that counts what is at stake is one people read. The untracked
        // file is not: a hard reset leaves it where it is.
        assert!(
            confirming.body.contains('2'),
            "it names how much is at stake, got {:?}",
            confirming.body
        );
        assert_eq!(confirming.confirm_label, "Hard reset");
    }

    #[test]
    fn the_gentler_resets_do_not_confirm() {
        // Confirming a soft reset would teach people to click through the
        // warning that matters.
        for mode in [ResetMode::Soft, ResetMode::Mixed] {
            let mut app = app_with(3);
            let id = app.app.active_repo().unwrap().graph.commits[1].id;

            let _ = app.update(Message::Repo(
                0,
                RepoMessage::ResetRequested { to: id, mode },
            ));

            assert!(
                app.app.confirming.is_none(),
                "{mode:?} keeps the work as changes and needs no warning"
            );
        }
    }

    #[test]
    fn rebasing_confirms_because_it_rewrites_history() {
        let mut app = app_with(3);

        drive::settle(
            &mut app,
            Message::Repo(
                0,
                RepoMessage::RebaseRequested {
                    onto: "main".to_owned(),
                    autosquash: false,
                },
            ),
        );

        let confirming = app.app.confirming.as_ref().expect("a rebase confirms");
        assert!(
            confirming.body.contains("new id"),
            "it says the commits are rewritten, got {:?}",
            confirming.body
        );
        // And confirming runs a rebase onto the branch that was asked for. The
        // body being right about *what* happens is worth little if the button
        // underneath carries a different branch.
        assert!(
            matches!(
                &*confirming.action,
                Message::Repo(
                    0,
                    RepoMessage::RebaseConfirmed {
                        onto,
                        autosquash: false
                    }
                ) if onto == "main"
            ),
            "the confirm button carries {:?}",
            confirming.action
        );
    }

    #[test]
    fn asking_to_squash_fixups_says_so_in_the_dialog_and_carries_it_through() {
        // The two rebases differ in how many commits they rewrite, so which one
        // is about to run has to be visible before it does — and the answer has
        // to survive the dialog rather than being decided afterwards.
        let mut app = app_with(3);

        drive::settle(
            &mut app,
            Message::Repo(
                0,
                RepoMessage::RebaseRequested {
                    onto: "main".to_owned(),
                    autosquash: true,
                },
            ),
        );

        let confirming = app.app.confirming.as_ref().expect("a rebase confirms");
        assert!(
            confirming.body.contains("fixup!"),
            "the dialog says what squashing does, got {:?}",
            confirming.body
        );
        assert!(
            confirming.body.contains("new id"),
            "and still warns that commits are rewritten, got {:?}",
            confirming.body
        );
        assert!(
            matches!(
                &*confirming.action,
                Message::Repo(
                    0,
                    RepoMessage::RebaseConfirmed {
                        autosquash: true,
                        ..
                    }
                )
            ),
            "the confirm button carries {:?}",
            confirming.action
        );
    }

    #[test]
    fn the_drop_sheet_offers_the_interactive_rebase_by_its_own_message() {
        // Three entries, three different operations. The plain rebase and the
        // interactive one differ only in the message they carry, so a sheet that
        // wired both to the same one would look right and do the wrong thing.
        let mut app = app_with_branches();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BranchDropped {
                source: "feature".to_owned(),
                target: "main".to_owned(),
            },
        ));

        let sheet = app.app.sheet.as_ref().expect("a drop asks first");
        let interactive = sheet
            .items
            .iter()
            .find(|item| item.label.contains("interactively"))
            .expect("the sheet offers an interactive rebase");

        assert!(
            matches!(
                &interactive.message,
                Message::Repo(0, RepoMessage::RebasePlanRequested(onto)) if onto == "feature"
            ),
            "the interactive entry carries {:?}",
            interactive.message
        );
    }

    #[test]
    fn a_plan_that_could_not_be_read_closes_the_editor_and_says_so() {
        // Otherwise the editor sits open over the graph with no steps in it,
        // which reads as a rebase with nothing to do rather than as a failure.
        let mut app = app_planning();
        assert!(app.app.active_repo().unwrap().plan.is_some());

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::RebasePlanLoaded(Box::new(Err(UiError::new("not a valid ref", "")))),
        ));

        assert!(
            app.app.active_repo().unwrap().plan.is_none(),
            "a failed preview must not leave an empty editor open"
        );
        assert_eq!(app.app.toasts.len(), 1, "and it has to be reported");
    }

    #[test]
    fn a_commit_mid_operation_says_why_it_offers_nothing() {
        // A merge or rebase owns HEAD until it is finished or aborted, and every
        // action on the sheet moves it.
        let mut app = app_with(3);
        {
            let repo = app.app.repos.get_mut(0).unwrap();
            repo.state = RepoState::Merging;
        }
        let id = app.app.active_repo().unwrap().graph.commits[0].id;

        let _ = app.update(Message::Repo(0, RepoMessage::CommitActionsRequested(id)));

        let why = app.app.text.get("commit.blocked.in-progress").to_owned();
        let sheet = sheet_of(&app);
        assert_eq!(sheet.items.len(), 6);
        assert!(
            sheet
                .items
                .iter()
                .all(|item| item.off.as_ref() == Some(&why))
        );

        let _ = app.update(Message::SheetStepped(1));
        assert_eq!(sheet_of(&app).selected, None, "there is nothing to choose");
    }

    #[test]
    fn the_commit_sheet_spells_the_three_resets_out() {
        let mut app = app_with(3);
        let id = app.app.active_repo().unwrap().graph.commits[0].id;

        let _ = app.update(Message::Repo(0, RepoMessage::CommitActionsRequested(id)));

        let sheet = app.app.sheet.as_ref().expect("the sheet opens");
        let labels: Vec<&str> = sheet.items.iter().map(|i| i.label.as_str()).collect();

        assert!(labels.iter().any(|l| l.starts_with("Cherry-pick")));
        assert!(labels.contains(&"Revert"));
        // Three separate entries, not one "Reset" behind a mode picker: the
        // difference between them is the difference between keeping your work
        // and losing it.
        assert_eq!(
            labels.iter().filter(|l| l.starts_with("Reset")).count(),
            3,
            "got {labels:?}"
        );
        // And only the destroying one is marked destructive.
        assert_eq!(sheet.items.iter().filter(|i| i.destructive).count(), 1);
    }

    #[test]
    fn a_rewrite_that_deletes_the_open_commit_moves_the_selection() {
        // Dropping a commit in a rebase, squashing one, resetting past one —
        // all leave the detail pane rendering a commit that no longer exists
        // from the copy it already holds, which reads as "still there".
        let mut app = app_with(5);
        let doomed = app.app.active_repo().unwrap().graph.commits[2].id;
        {
            let repo = app.app.repos.get_mut(0).unwrap();
            repo.selection = Some(Selection::Commit(doomed));
        }

        // A refresh whose history no longer contains it.
        let survivors: Vec<_> = commits(5).into_iter().filter(|c| c.id != doomed).collect();
        let refreshed = Refreshed {
            head: opened(5).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(WorktreeStatus::default()),
            stashes: Vec::new(),
            remotes: Vec::new(),
            submodules: Vec::new(),
            worktrees: Vec::new(),
            areas: Vec::new(),
            total: survivors.len(),
            first_page: survivors,
        };
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(refreshed))),
        ));

        let repo = app.app.active_repo().unwrap();
        assert_ne!(
            repo.selection,
            Some(Selection::Commit(doomed)),
            "the pane must not go on showing a commit that was rewritten away"
        );
        assert!(matches!(repo.selection, Some(Selection::Commit(_))));
    }

    #[test]
    fn a_commit_merely_not_paged_in_yet_keeps_its_selection() {
        // The counterpart: on a large repository the graph is paged, and a
        // commit missing from the loaded window has usually just not been
        // walked to. Clearing then would fight the user on every refresh.
        let mut app = app_with(5);
        let chosen = app.app.active_repo().unwrap().graph.commits[2].id;
        {
            let repo = app.app.repos.get_mut(0).unwrap();
            repo.selection = Some(Selection::Commit(chosen));
        }

        let refreshed = Refreshed {
            head: opened(5).head,
            refs: Refs::default(),
            state: RepoState::Clean,
            status: Some(WorktreeStatus::default()),
            stashes: Vec::new(),
            remotes: Vec::new(),
            submodules: Vec::new(),
            worktrees: Vec::new(),
            // More history exists than arrived, so the graph is still loading.
            areas: Vec::new(),
            total: 5_000,
            first_page: commits(2),
        };
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(refreshed))),
        ));

        assert_eq!(
            app.app.active_repo().unwrap().selection,
            Some(Selection::Commit(chosen)),
        );
    }

    fn plan_of(app: &Hidegit) -> &crate::state::RebaseEditor {
        app.app.active_repo().unwrap().plan.as_ref().unwrap()
    }

    /// The summaries in plan order, which is what a reorder is about.
    fn plan_order(app: &Hidegit) -> Vec<String> {
        plan_of(app)
            .steps
            .iter()
            .map(|s| s.commit.summary.clone())
            .collect()
    }

    // ---- dividers ----

    /// Presses a divider, moves the pointer twice — the first movement is the
    /// anchor — and lets go, the way the window delivers a drag.
    fn drag_divider(app: &mut Hidegit, split: crate::layout::Split, extent: f32, by: f32) {
        let _ = app.update(Message::Layout(LayoutMessage::Grabbed(split, extent)));
        let _ = app.update(Message::Layout(LayoutMessage::Dragged(500.0)));
        let _ = app.update(Message::Layout(LayoutMessage::Dragged(500.0 + by)));
        let _ = app.update(Message::Layout(LayoutMessage::Released));
    }

    #[test]
    fn dragging_the_sidebar_divider_resizes_the_sidebar() {
        let mut app = app_with(3);

        drag_divider(&mut app, crate::layout::Split::Sidebar, 1440.0, 60.0);

        assert_eq!(
            app.app.layout.sidebar(),
            crate::layout::Layout::SIDEBAR + 60.0
        );
    }

    #[test]
    fn a_divider_addresses_the_window_rather_than_the_repository_it_was_dragged_in() {
        // Two tabs, a drag in the second: the sidebar is the window's, so
        // switching back must not switch the width back with it.
        let mut app = app_with_tabs(2);

        drag_divider(&mut app, crate::layout::Split::Sidebar, 1440.0, 40.0);
        let dragged = app.app.layout.sidebar();
        let _ = app.update(Message::OpenRepository(PathBuf::from("/fake/repo-0")));

        assert_eq!(app.app.layout.sidebar(), dragged);
    }

    #[test]
    fn the_pointer_is_only_followed_while_a_divider_is_held() {
        // What decides whether the subscription that reports every pointer
        // movement exists at all.
        let mut app = app_with(3);
        assert!(!app.app.layout.is_dragging());

        let _ = app.update(Message::Layout(LayoutMessage::Grabbed(
            crate::layout::Split::Files,
            900.0,
        )));
        assert!(app.app.layout.is_dragging());

        let _ = app.update(Message::Layout(LayoutMessage::Released));
        assert!(!app.app.layout.is_dragging());
    }

    #[test]
    fn double_clicking_a_divider_puts_it_back() {
        let mut app = app_with(3);
        drag_divider(&mut app, crate::layout::Split::Sidebar, 1440.0, 120.0);
        assert_ne!(app.app.layout.sidebar(), crate::layout::Layout::SIDEBAR);

        let _ = app.update(Message::Layout(LayoutMessage::Reset(
            crate::layout::Split::Sidebar,
        )));

        assert_eq!(app.app.layout.sidebar(), crate::layout::Layout::SIDEBAR);
    }

    #[test]
    fn dragging_a_row_across_the_list_moves_only_that_row() {
        // Remove-and-insert, not a swap. Swapping the ends would send the first
        // commit to the bottom — reordering a row nobody touched — and for a
        // rebase plan that is a different history.
        let mut app = app_planning();
        let before = plan_order(&app);
        assert_eq!(before.len(), 3);

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(2)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(0)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));

        assert_eq!(
            plan_order(&app),
            vec![before[2].clone(), before[0].clone(), before[1].clone()],
            "the dragged row landed at the top and the other two shifted down"
        );
    }

    #[test]
    fn a_press_that_never_leaves_its_row_reorders_nothing() {
        // Pressing arms a drag; it does not perform one. Otherwise every click
        // on a row would be a reorder waiting for a twitch.
        let mut app = app_planning();
        let before = plan_order(&app);

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(2)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));

        assert_eq!(plan_order(&app), before);
    }

    #[test]
    fn crossing_a_row_without_a_drag_in_progress_changes_nothing() {
        // `on_enter` fires whenever the pointer crosses a row, drag or no drag.
        // Acting on it unconditionally would reorder the plan on hover.
        let mut app = app_planning();
        let before = plan_order(&app);
        // A row other than the selected one, or a reorder "from the selection"
        // would be a no-op and this would pass against a broken guard.
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(0)));

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(2)));

        assert_eq!(plan_order(&app), before);
    }

    #[test]
    fn the_selection_follows_the_row_being_dragged() {
        // The row under the cursor is the one still being thought about, so the
        // move buttons and the keyboard must act on it rather than on wherever
        // the selection happened to be.
        let mut app = app_planning();
        // Away from both ends of the drag, so the assertion below is about the
        // selection *moving* rather than about where it already was.
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(1)));
        assert_eq!(plan_of(&app).selected, 1);

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(2)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(0)));

        assert_eq!(plan_of(&app).selected, 0);
    }

    #[test]
    fn a_drag_that_crosses_several_rows_keeps_following_the_pointer() {
        // The drag is re-armed at each crossing, so the row keeps moving with
        // the cursor instead of stopping after the first one.
        let mut app = app_planning();
        let before = plan_order(&app);

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(0)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(1)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(2)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));

        assert_eq!(
            plan_order(&app),
            vec![before[1].clone(), before[2].clone(), before[0].clone()],
            "the row travelled the whole way rather than stopping at the first crossing"
        );
    }

    #[test]
    fn releasing_ends_the_drag_so_the_next_hover_does_not_reorder() {
        let mut app = app_planning();

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDragStarted(0)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDropped));
        let after_release = plan_order(&app);

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowDraggedOver(2)));

        assert_eq!(plan_order(&app), after_release);
        assert_eq!(plan_of(&app).dragging, None);
    }

    #[test]
    fn a_loaded_plan_starts_as_all_picks() {
        let app = app_planning();
        let plan = plan_of(&app);

        assert_eq!(plan.steps.len(), 3);
        assert_eq!(plan.kept(), 3);
        assert!(
            plan.steps
                .iter()
                .all(|s| matches!(s.action, RebaseAction::Pick))
        );
        // All picks is exactly an ordinary rebase, so it is runnable as it
        // stands — opening the editor must not require editing anything.
        assert!(plan.blocked().is_none());
    }

    #[test]
    fn moving_a_step_carries_the_selection_with_it() {
        let mut app = app_planning();
        let first = plan_of(&app).steps[0].commit.id;

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(1)));

        let plan = plan_of(&app);
        assert_eq!(plan.steps[1].commit.id, first, "the step moved down one");
        assert_eq!(
            plan.selected, 1,
            "the selection follows it, or the next move acts on a different commit"
        );
    }

    #[test]
    fn moving_is_clamped_at_both_ends() {
        // A step that jumped from the top to the bottom would be a reorder
        // nobody asked for.
        let mut app = app_planning();
        let before: Vec<_> = plan_of(&app).steps.iter().map(|s| s.commit.id).collect();

        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(0)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(-1)));

        let after: Vec<_> = plan_of(&app).steps.iter().map(|s| s.commit.id).collect();
        assert_eq!(before, after);
        assert_eq!(plan_of(&app).selected, 0);
    }

    #[test]
    fn a_message_typed_in_the_plan_is_only_given_by_a_reword() {
        let mut app = app_planning();
        let id = plan_of(&app).steps[1].commit.id;
        for message in [
            RepoMessage::PlanActionChosen(1, RebaseAction::Reword),
            RepoMessage::PlanMessageChanged(1, "better".to_owned()),
        ] {
            let _ = app.update(Message::Repo(0, message));
        }
        assert_eq!(
            plan_of(&app).messages(),
            HashMap::from([(id, "better".to_owned())])
        );

        // Moved, the step takes its message along.
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(-1)));
        assert_eq!(plan_of(&app).steps[0].message.as_deref(), Some("better"));

        let choose = |action| Message::Repo(0, RepoMessage::PlanActionChosen(0, action));
        let _ = app.update(choose(RebaseAction::Pick));
        assert!(plan_of(&app).messages().is_empty());
        let _ = app.update(choose(RebaseAction::Reword));
        assert_eq!(plan_of(&app).messages().len(), 1, "it was kept");

        let blank = RepoMessage::PlanMessageChanged(0, " \n".to_owned());
        let _ = app.update(Message::Repo(0, blank));
        assert_eq!(plan_of(&app).blocked(), Some("plan.blocked.no-message"));
    }

    #[test]
    fn a_rebase_keeps_its_messages_until_it_is_over() {
        let mut app = app_planning();
        for message in [
            RepoMessage::PlanActionChosen(1, RebaseAction::Reword),
            RepoMessage::PlanMessageChanged(1, "better".to_owned()),
            RepoMessage::Allowed(Box::new(RepoMessage::PlanStarted)),
        ] {
            let _ = app.update(Message::Repo(0, message));
        }
        let finished = |outcome| {
            let result = Box::new(Ok(outcome));
            Message::Repo(0, RepoMessage::SequenceFinished(result))
        };
        let at = app.app.repos[0].graph.commits[0].id;
        let _ = app.update(finished(SequenceOutcome::Stopped {
            at,
            conflicts: Vec::new(),
        }));
        assert_eq!(app.app.repos[0].rewords.len(), 1);
        let _ = app.update(finished(SequenceOutcome::DONE));
        assert!(app.app.repos[0].rewords.is_empty());
    }

    #[test]
    fn a_plan_that_squashes_first_says_why_it_cannot_run() {
        // `squash` folds into the commit above, and the first step has none.
        // Git refuses it outright, so the editor does too — with the sentence,
        // because a greyed button that explains nothing is a dead end.
        let mut app = app_planning();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PlanActionChosen(0, RebaseAction::Squash),
        ));

        let why = plan_of(&app).blocked().expect("it cannot run");
        assert!(why == "plan.blocked.first", "got {why:?}");
    }

    #[test]
    fn dropping_everything_is_refused() {
        let mut app = app_planning();
        for at in 0..3 {
            let _ = app.update(Message::Repo(
                0,
                RepoMessage::PlanActionChosen(at, RebaseAction::Drop),
            ));
        }

        let plan = plan_of(&app);
        assert_eq!(plan.kept(), 0);
        assert!(
            plan.blocked() == Some("plan.blocked.all-dropped"),
            "a branch with every commit dropped is not what anyone means"
        );
    }

    #[test]
    fn starting_a_blocked_plan_does_nothing_and_keeps_the_editor_open() {
        let mut app = app_planning();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PlanActionChosen(0, RebaseAction::Squash),
        ));

        let _ = app.update(Message::Repo(0, RepoMessage::PlanStarted));

        assert!(
            app.app.active_repo().unwrap().plan.is_some(),
            "a refused start must not close the screen and lose the plan"
        );
    }

    #[test]
    fn cancelling_needs_no_confirmation_because_nothing_has_run() {
        let mut app = app_planning();

        let _ = app.update(Message::Repo(0, RepoMessage::PlanDismissed));

        assert!(app.app.active_repo().unwrap().plan.is_none());
        assert!(
            app.app.confirming.is_none(),
            "nothing touched the repository, so there is nothing to warn about"
        );
    }

    #[test]
    fn the_plan_keeps_the_order_on_screen() {
        // The editor shows oldest first, which is todo order. If `plan()` did
        // not preserve it, every reorder would be silently inverted.
        let mut app = app_planning();
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowSelected(2)));
        let _ = app.update(Message::Repo(0, RepoMessage::PlanRowMoved(-1)));

        let editor = plan_of(&app);
        let on_screen: Vec<_> = editor.steps.iter().map(|s| s.commit.id).collect();
        let handed_over: Vec<_> = editor.plan().steps().iter().map(|s| s.commit).collect();

        assert_eq!(on_screen, handed_over);
    }

    #[test]
    fn only_a_question_about_a_loss_is_marked_as_one() {
        let mut app = app_with(3);
        let (repo, text) = (&app.app.repos[0], &app.app.text);
        let id = repo.graph.commits[0].id;
        let picks = RepoMessage::MergePickConfirmed(id);
        let reverts = RepoMessage::MergeRevertConfirmed(id);
        let nested = [PathBuf::from("vendor/thing")];
        let stages = RepoMessage::StageConfirmed(nested.to_vec());
        for asked in [
            ask_about_merge(repo, id, true, text, 0, picks),
            ask_about_merge(repo, id, false, text, 0, reverts),
            ask_about_nested(&nested, text, Message::Repo(0, stages)),
            ask_about_nested(
                &nested,
                text,
                Message::Repo(0, RepoMessage::CommitAllConfirmed),
            ),
        ] {
            assert!(!asked.loses(), "{}", asked.title);
        }
        let paths = vec![PathBuf::from("changed.txt")];
        let _ = app.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
        assert!(app.app.confirming.expect("it is asked").loses());
    }

    #[test]
    fn a_loaded_conflict_starts_undecided() {
        let app = app_resolving();
        let resolver = app.app.active_repo().unwrap().resolver.as_ref().unwrap();

        assert_eq!(resolver.conflict_count(), 1);
        assert_eq!(resolver.remaining(), 1);
        assert!(
            !resolver.is_resolved(),
            "nothing is decided until the user decides it"
        );
        // Rendering an untouched file must reproduce it, or merely opening the
        // resolver would rewrite the working tree.
        assert_eq!(resolver.rendered(), MARKED);
    }

    #[test]
    fn choosing_a_side_resolves_that_conflict() {
        let mut app = app_resolving();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictResolved(0, Resolution::Theirs),
        ));

        let resolver = app.app.active_repo().unwrap().resolver.as_ref().unwrap();
        assert!(resolver.is_resolved());
        assert_eq!(resolver.remaining(), 0);
        assert_eq!(resolver.rendered(), "before\ntheirs\nafter\n");
    }

    /// A file with four conflicts, and what was sent about it.
    fn resolving_four(messages: &[RepoMessage]) -> Hidegit {
        let mut app = app_resolving();
        let file = hidegit_core::conflict::parse(&MARKED.repeat(4)).unwrap();
        let loaded = Box::new(Ok((PathBuf::from("shared.txt"), file)));
        let _ = app.update(Message::Repo(0, RepoMessage::ConflictFileLoaded(loaded)));
        for message in messages {
            let _ = app.update(Message::Repo(0, message.clone()));
        }
        app
    }

    #[test]
    fn a_decision_goes_on_to_the_next_conflict_without_one() {
        let take = |at| RepoMessage::ConflictResolved(at, Resolution::Ours);
        let at = |messages: &[RepoMessage]| resolver_of(&resolving_four(messages)).focused;
        let to = RepoMessage::ConflictStepped;
        assert_eq!(at(&[take(0)]), 1);
        // Over one that is decided already.
        assert_eq!(at(&[to(1), take(1), to(-3), take(0)]), 2);
        // From the last to one further up, and from there to the next.
        assert_eq!(at(&[to(3), take(3)]), 0);
        assert_eq!(at(&[to(3), take(3), take(0)]), 1);
        // With nothing left it stays.
        let all = [to(3), take(3), take(0), take(1), take(2)];
        assert_eq!(at(&all), 2);
        assert!(resolver_of(&resolving_four(&all)).is_resolved());
    }

    #[test]
    fn another_decision_about_the_same_conflict_moves_nothing() {
        let changed = [
            RepoMessage::ConflictResolved(0, Resolution::Ours),
            RepoMessage::ConflictStepped(-1),
            RepoMessage::ConflictResolved(0, Resolution::Theirs),
        ];
        let app = resolving_four(&changed);
        assert_eq!(resolver_of(&app).focused, 0);
        assert_eq!(resolver_of(&app).resolutions[0], Resolution::Theirs);

        // Neither does typing, which is not over with its first letter.
        let typed = [
            RepoMessage::ConflictEditToggled,
            RepoMessage::ConflictEdited("a".to_owned()),
        ];
        assert_eq!(resolver_of(&resolving_four(&typed)).focused, 0);
    }

    #[test]
    fn taking_a_decision_back_goes_to_its_conflict() {
        let mut app = resolving_four(&[
            RepoMessage::ConflictResolved(0, Resolution::Ours),
            RepoMessage::ConflictResolved(1, Resolution::Theirs),
            RepoMessage::ConflictStepped(-1),
            RepoMessage::ConflictResolved(1, Resolution::Both),
            RepoMessage::ConflictStepped(-1),
            RepoMessage::ConflictEditToggled,
            RepoMessage::ConflictEdited("a".to_owned()),
            RepoMessage::ConflictEdited("ab".to_owned()),
            RepoMessage::ConflictStepped(3),
        ]);
        let left = Resolution::Unresolved;
        for (at, before) in [
            (0, Resolution::Ours),
            (1, Resolution::Theirs),
            (1, left.clone()),
            (0, left.clone()),
            // There is nothing more.
            (0, left),
        ] {
            let _ = app.update(Message::Repo(0, RepoMessage::ConflictUndone));
            assert_eq!(resolver_of(&app).focused, at);
            assert_eq!(resolver_of(&app).resolutions[at], before);
        }

        // From elsewhere, too.
        let back = [
            RepoMessage::ConflictResolved(0, Resolution::Ours),
            RepoMessage::ConflictResolved(0, Resolution::Unresolved),
        ];
        assert_eq!(resolver_of(&resolving_four(&back)).focused, 0);
    }

    #[test]
    fn nothing_is_taken_back_out_of_sight() {
        let mut app = resolving_four(&[RepoMessage::ConflictResolved(0, Resolution::Ours)]);
        let commit = app.app.repos[0].graph.commits[0].id;
        app.app.repos[0].selection = Some(Selection::Commit(commit));
        let _ = app.update(Message::Repo(0, RepoMessage::ConflictUndone));
        assert_eq!(resolver_of(&app).resolutions[0], Resolution::Ours);
    }

    #[test]
    fn the_conflicts_that_are_left_are_gone_round() {
        let left = RepoMessage::ConflictLeftRequested;
        let mut app = resolving_four(&[
            RepoMessage::ConflictStepped(1),
            RepoMessage::ConflictResolved(1, Resolution::Ours),
        ]);
        for expected in [3, 0, 2] {
            let _ = app.update(Message::Repo(0, left.clone()));
            assert_eq!(resolver_of(&app).focused, expected);
        }
    }

    #[test]
    fn a_conflict_is_shown_with_the_lines_around_it() {
        let file = "one\ntwo\nthree\n<<<<<<< a\nx\n=======\ny\n>>>>>>> b\n\
                    <<<<<<< a\nx\n=======\ny\n>>>>>>> b\nfour\n";
        let file = hidegit_core::conflict::parse(file).unwrap();
        let mut open = crate::state::Resolver::new("f".into(), file);
        assert_eq!(open.around(), [&["two\n", "three\n"][..], &[]]);
        open.step(1);
        assert_eq!(open.around(), [&[][..], &["four\n"]]);
    }

    #[test]
    fn a_failed_parse_leaves_no_resolver_and_says_so() {
        let mut app = app_with(3);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictFileLoaded(Box::new(Err(UiError::new(
                "line 4 has a `=======` outside any conflict",
                "",
            )))),
        ));

        // Leaving the file alone is the honest answer: rewriting it from a
        // half-understood parse could lose a side.
        assert!(app.app.active_repo().unwrap().resolver.is_none());
        assert_eq!(app.app.toasts.len(), 1);
    }

    #[test]
    fn stepping_is_clamped_rather_than_wrapping() {
        // Wrapping past the last conflict looks identical to having finished,
        // and the difference is the whole point of the screen.
        let mut app = app_resolving();

        let _ = app.update(Message::Repo(0, RepoMessage::ConflictStepped(1)));
        assert_eq!(
            app.app
                .active_repo()
                .unwrap()
                .resolver
                .as_ref()
                .unwrap()
                .focused,
            0
        );

        let _ = app.update(Message::Repo(0, RepoMessage::ConflictStepped(-1)));
        assert_eq!(
            app.app
                .active_repo()
                .unwrap()
                .resolver
                .as_ref()
                .unwrap()
                .focused,
            0
        );
    }

    #[test]
    fn selecting_a_different_row_closes_the_resolver() {
        let mut app = app_resolving();
        {
            let repo = app.app.repos.get_mut(0).unwrap();
            repo.status.unstaged = vec![change("changed.txt", ChangeStatus::Modified)];
        }

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StagingRowSelected(crate::state::StagingRow {
                section: Section::Unstaged,
                index: 0,
            }),
        ));

        // The decisions on screen must always belong to the file named above
        // them.
        assert!(app.app.active_repo().unwrap().resolver.is_none());
    }

    #[test]
    fn reopening_the_same_file_keeps_the_decisions_made_so_far() {
        // The watcher refreshes status on every save, and the spec says
        // navigation must never lose a partial resolution.
        let mut app = app_resolving();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictResolved(0, Resolution::Ours),
        ));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictOpenRequested(PathBuf::from("shared.txt")),
        ));

        let resolver = app.app.active_repo().unwrap().resolver.as_ref().unwrap();
        assert!(
            resolver.is_resolved(),
            "reopening the file already open must not discard the decision"
        );
    }

    #[test]
    fn going_to_another_file_and_back_keeps_the_decisions() {
        let load = |app: &mut Hidegit, path: &str, marked: &str| {
            let file = hidegit_core::conflict::parse(marked).expect("it parses");
            let loaded = Ok((PathBuf::from(path), file));
            let _ = app.update(Message::Repo(
                0,
                RepoMessage::ConflictFileLoaded(Box::new(loaded)),
            ));
        };
        let decided = |app: &Hidegit| app.app.repos[0].resolver.as_ref().unwrap().is_resolved();
        let mut app = app_resolving();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictResolved(0, Resolution::Ours),
        ));

        load(&mut app, "other.txt", MARKED);
        assert!(!decided(&app));
        load(&mut app, "shared.txt", MARKED);
        assert!(decided(&app), "the first file's decision came back");

        // The file is not what it was, so neither is what was decided about it.
        load(&mut app, "other.txt", MARKED);
        load(&mut app, "shared.txt", &MARKED.replace("theirs", "changed"));
        assert!(!decided(&app));
    }

    #[test]
    fn a_file_that_changed_on_disk_is_read_again_and_keeps_what_still_holds() {
        let two = |first: &str| {
            let second = MARKED.replace("ours", "ours too");
            hidegit_core::conflict::parse(&format!("{first}{second}")).unwrap()
        };
        let mut app = app_resolving();
        let mut send = |message| {
            let _ = app.update(Message::Repo(0, message));
            let open = app.app.repos[0].resolver.as_ref().expect("still open");
            (open.changed, open.resolutions.clone(), open.focused)
        };
        let loaded = |file| {
            RepoMessage::ConflictFileLoaded(Box::new(Ok((PathBuf::from("shared.txt"), file))))
        };
        send(loaded(two(MARKED)));
        send(RepoMessage::ConflictResolved(0, Resolution::Ours));
        send(RepoMessage::ConflictResolved(1, Resolution::Theirs));
        send(RepoMessage::ConflictStepped(1));

        let path = PathBuf::from("shared.txt");
        let refused = UiError::from(GitError::FileChanged(path));
        let (changed, kept, _) = send(RepoMessage::ConflictSaved(Box::new(Err(refused))));
        assert!(changed);
        assert_eq!(kept, [Resolution::Ours, Resolution::Theirs]);

        // The first conflict was edited, and the second is as it was.
        let edited = two(&MARKED.replace("theirs", "theirs, edited"));
        let (changed, kept, at) = send(loaded(edited));
        assert!(!changed);
        assert_eq!(kept, [Resolution::Unresolved, Resolution::Theirs]);
        assert_eq!(at, 1);
        assert!(app.app.toasts.is_empty(), "said beside the file");
    }

    #[test]
    fn a_finished_operation_forgets_the_decisions() {
        let mut app = app_resolving();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictResolved(0, Resolution::Ours),
        ));
        app.app.repos[0].park_resolver();
        assert_eq!(app.app.repos[0].parked.len(), 1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Allowed(Box::new(RepoMessage::SequenceAbortConfirmed)),
        ));
        assert!(app.app.repos[0].parked.is_empty());
    }

    #[test]
    fn a_file_saved_does_not_close_the_one_opened_meanwhile() {
        let mut app = app_resolving();
        let saved = |path: &str| {
            Message::Repo(
                0,
                RepoMessage::ConflictSaved(Box::new(Ok(PathBuf::from(path)))),
            )
        };
        let _ = app.update(saved("other.txt"));
        assert!(app.app.repos[0].resolver.is_some());
        let _ = app.update(saved("shared.txt"));
        assert!(app.app.repos[0].resolver.is_none());
    }

    #[test]
    fn typed_text_keeps_the_line_endings_of_the_file() {
        let mut app = app_resolving();
        let file = hidegit_core::conflict::parse(&MARKED.replace('\n', "\r\n")).unwrap();
        app.app.repos[0].resolver = Some(crate::state::Resolver::new("shared.txt".into(), file));
        for message in [
            RepoMessage::ConflictEditToggled,
            RepoMessage::ConflictEdited("one\ntwo".to_owned()),
        ] {
            let _ = app.update(Message::Repo(0, message));
        }
        let rendered = app.app.repos[0].resolver.as_ref().unwrap().rendered();
        assert_eq!(rendered, "before\r\none\r\ntwo\r\nafter\r\n");
    }

    #[test]
    fn a_file_settled_elsewhere_is_not_being_resolved() {
        let mut app = app_resolving();
        app.app.repos[0].selection = Some(Selection::WorkingDirectory);
        assert!(app.app.repos[0].resolving().is_some());
        app.app.repos[0].status.conflicted.clear();
        assert!(app.app.repos[0].resolving().is_none());
    }

    #[test]
    fn aborting_confirms_before_it_throws_anything_away() {
        let mut app = app_resolving();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SequenceControlRequested(SequenceControl::Abort),
        ));

        let confirming = app.app.confirming.as_ref().expect("abort confirms first");
        assert!(
            confirming.title.contains("merge"),
            "it names the operation being abandoned, got {:?}",
            confirming.title
        );
        assert!(
            app.app.active_repo().unwrap().resolver.is_some(),
            "nothing is discarded until the confirmation is accepted"
        );
    }

    #[test]
    fn a_custom_resolution_keeps_its_line_terminators() {
        // A hand-typed resolution goes back through `render` alongside the
        // other sides, so it has to arrive in the same shape: one entry per
        // line, terminator included.
        assert_eq!(
            split_kept("one\ntwo\n", "\n"),
            vec!["one\n".to_owned(), "two\n".to_owned()]
        );
        // A last line with no terminator stays that way.
        assert_eq!(
            split_kept("one\ntwo", "\n"),
            vec!["one\n".to_owned(), "two".to_owned()]
        );
        assert!(split_kept("", "\n").is_empty());
    }

    fn app_searching() -> Hidegit {
        let mut app = app_with(5);
        let _ = app.update(Message::Repo(0, RepoMessage::SearchRequested));
        app
    }

    fn search_of(app: &Hidegit) -> &crate::state::Search {
        app.app.active_repo().unwrap().search.as_ref().unwrap()
    }

    #[test]
    fn a_search_stops_when_it_is_overtaken_and_nothing_is_said_of_that() {
        let mut app = app_searching();
        let type_in = |app: &mut Hidegit, text: &str| {
            let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged(text.into())));
        };
        let begin = |app: &mut Hidegit, text: &str| {
            let waited = RepoMessage::SearchDebounceElapsed(text.into());
            let _ = app.update(Message::Repo(0, waited));
            search_of(app).under_way.0.clone()
        };
        type_in(&mut app, "ab");
        let first = begin(&mut app, "ab");
        assert!(!first.is_cancelled());
        type_in(&mut app, "abc");
        assert!(first.is_cancelled());

        // The same word again, when the answer of the one that was stopped arrives.
        type_in(&mut app, "ab");
        let second = begin(&mut app, "ab");
        let stopped = GitError::Cancelled { stale_lock: None };
        let answer = RepoMessage::SearchFinished {
            query: "ab".into(),
            results: Box::new(Err(stopped.into())),
        };
        let _ = app.update(Message::Repo(0, answer));
        assert!(app.app.toasts.is_empty() && search_of(&app).running);
        assert!(!second.is_cancelled());

        let _ = app.update(Message::Repo(0, RepoMessage::SearchDismissed));
        assert!(second.is_cancelled(), "nobody waits for it");
    }

    #[test]
    fn a_stale_search_result_never_overwrites_a_newer_one() {
        // Typing is faster than a walk of a large history, so a search for
        // "par" can land after the user has already typed "parser". Without the
        // query travelling with the result, the older answer wins.
        let mut app = app_searching();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SearchChanged("parser".into()),
        ));
        // The debounce is what puts the search in flight now; typing alone only
        // starts a timer.
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SearchDebounceElapsed("parser".into()),
        ));

        let stale = hidegit_core::ops::SearchResults {
            hits: vec![hidegit_core::ops::SearchHit {
                commit: commits(1).remove(0),
                field: hidegit_core::ops::SearchField::Summary,
            }],
            truncated: false,
        };
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SearchFinished {
                query: "par".into(),
                results: Box::new(Ok(stale)),
            },
        ));

        assert!(
            search_of(&app).results.hits.is_empty(),
            "a result for a query nobody is asking any more is dropped"
        );
        assert!(
            search_of(&app).running,
            "the newer search is still in flight"
        );
    }

    #[test]
    fn the_geometry_switch_flips_both_ways() {
        // The interface never acts on this — the shell reads it back out — so
        // the flag is the whole behaviour on this side.
        let mut app = app_with(1);
        assert!(app.app.remember_geometry, "on by default");

        let _ = app.update(Message::RememberGeometryToggled);
        assert!(!app.app.remember_geometry);

        let _ = app.update(Message::RememberGeometryToggled);
        assert!(app.app.remember_geometry);
    }

    #[test]
    fn muting_a_repository_adds_it_and_muting_again_removes_it() {
        // A checkbox, so the same message has to do both — and the list is what
        // `AlertPrefs::allows` consults, so getting the toggle wrong silences
        // the wrong repository rather than failing visibly.
        let mut app = app_with(1);
        assert!(app.app.alerts.muted.is_empty());

        let _ = app.update(Message::RepositoryMuteToggled("youhide/noisy".to_owned()));
        assert_eq!(app.app.alerts.muted, vec!["youhide/noisy".to_owned()]);

        let _ = app.update(Message::RepositoryMuteToggled("youhide/noisy".to_owned()));
        assert!(app.app.alerts.muted.is_empty(), "the same click unmutes");
    }

    #[test]
    fn the_muted_list_is_kept_sorted() {
        // It is written to a file people read and edit. An order that depended
        // on the sequence somebody clicked in would show up as noise in a diff
        // of a dotfiles repository.
        let mut app = app_with(1);

        for name in ["youhide/zebra", "youhide/apple", "youhide/mango"] {
            let _ = app.update(Message::RepositoryMuteToggled(name.to_owned()));
        }

        assert_eq!(
            app.app.alerts.muted,
            vec![
                "youhide/apple".to_owned(),
                "youhide/mango".to_owned(),
                "youhide/zebra".to_owned()
            ]
        );
    }

    // ---- the conflict edit-and-save path ---------------------------------
    //
    // The resolver's parser is thoroughly covered in `hidegit-core`. The path
    // from "the user typed in the result pane" to "the file is written and
    // staged" was not covered anywhere: four of its messages had never been
    // dispatched by a test.

    #[test]
    fn opening_the_editor_seeds_it_rather_than_starting_blank() {
        // Editing starts from what the current choice would produce. A blank
        // pane would make the common case — take one side, then fix a line —
        // into retyping the whole hunk.
        let mut app = app_resolving();
        assert!(resolver_of(&app).editor.is_none());

        let _ = app.update(Message::Repo(0, RepoMessage::ConflictEditToggled));

        let editor = resolver_of(&app)
            .editor
            .as_ref()
            .expect("toggling opens the editor");
        assert!(
            editor.contains("ours"),
            "an undecided conflict seeds from our side, got {editor:?}"
        );

        // And toggling again closes it.
        let _ = app.update(Message::Repo(0, RepoMessage::ConflictEditToggled));
        assert!(resolver_of(&app).editor.is_none());
    }

    #[test]
    fn typing_in_the_result_pane_becomes_the_resolution() {
        let mut app = app_resolving();
        let _ = app.update(Message::Repo(0, RepoMessage::ConflictEditToggled));

        let typed = format!("!{}", resolver_of(&app).editor.as_deref().unwrap());
        let _ = app.update(Message::Repo(0, RepoMessage::ConflictEdited(typed)));

        assert!(
            resolver_of(&app).is_resolved(),
            "text the user typed is a decision"
        );
        assert!(
            resolver_of(&app).rendered().contains('!'),
            "and it is what gets written"
        );
    }

    #[test]
    fn an_undecided_conflict_cannot_be_marked_resolved() {
        // Nothing is written until every region has been decided. Writing a
        // file that still carries an undecided region would stage Git's own
        // markers into the index.
        let mut app = app_resolving();
        assert!(!resolver_of(&app).is_resolved());

        let _ = app.update(Message::Repo(0, RepoMessage::ConflictMarkedResolved));

        assert!(
            app.app.active_repo().unwrap().resolver.is_some(),
            "the resolver stays open on a file nobody has finished"
        );
    }

    #[test]
    fn a_saved_conflict_closes_the_resolver_and_a_failed_one_keeps_it() {
        let mut app = app_resolving();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictSaved(Box::new(Err(UiError::new("permission denied", "")))),
        ));
        assert!(
            app.app.active_repo().unwrap().resolver.is_some(),
            "a write that failed must not look like it worked"
        );
        assert_eq!(app.app.toasts.len(), 1);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::ConflictSaved(Box::new(Ok(PathBuf::from("shared.txt")))),
        ));
        assert!(
            app.app.active_repo().unwrap().resolver.is_none(),
            "a staged file is no longer conflicted, so there is nothing to show"
        );
    }

    // ---- blame ---------------------------------------------------------
    //
    // Every blame message was unreachable from the test suite: the feature was
    // covered in `hidegit-core`, where the attribution happens, and not at all
    // in the layer that decides when to ask and what to do with the answer.

    #[test]
    fn a_loaded_blame_keeps_the_revision_it_was_taken_at() {
        // Blame answers a different question at every revision, so the view has
        // to carry which one it used — a pane that showed an answer without
        // saying what it answered would be worse than showing nothing.
        let mut app = app_with(2);
        let load = blame_load("src/main.rs");
        let at = load.at;

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BlameLoaded(Box::new(Ok(load))),
        ));

        let blame = app
            .app
            .active_repo()
            .unwrap()
            .blame
            .as_ref()
            .expect("a loaded blame opens the pane");
        assert_eq!(blame.path, PathBuf::from("src/main.rs"));
        assert_eq!(blame.at, at);
        assert_eq!(blame.lines.len(), 2);
        // Keyed by id, so the gutter can look a line's commit up rather than
        // scanning the list per line.
        assert_eq!(blame.commits.len(), 2);
    }

    #[test]
    fn a_blame_that_failed_leaves_no_pane_and_says_so() {
        let mut app = app_with(2);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BlameLoaded(Box::new(Err(UiError::new(
                "no such path in that revision",
                "",
            )))),
        ));

        assert!(
            app.app.active_repo().unwrap().blame.is_none(),
            "a failure must not leave an empty pane over the diff"
        );
        assert_eq!(app.app.toasts.len(), 1, "and it has to be reported");
    }

    #[test]
    fn dismissing_blame_closes_it() {
        let mut app = app_with(2);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BlameLoaded(Box::new(Ok(blame_load("src/main.rs")))),
        ));
        assert!(app.app.active_repo().unwrap().blame.is_some());

        let _ = app.update(Message::Repo(0, RepoMessage::BlameDismissed));

        assert!(app.app.active_repo().unwrap().blame.is_none());
    }

    #[test]
    fn what_was_found_before_is_no_answer_to_what_is_typed_now() {
        let mut app = app_searching();
        let found = |query: &str| {
            let hit = hidegit_core::ops::SearchHit {
                commit: commits(1).remove(0),
                field: hidegit_core::ops::SearchField::Summary,
            };
            let results = hidegit_core::ops::SearchResults {
                hits: vec![hit],
                truncated: false,
            };
            let query = query.to_owned();
            let results = Box::new(Ok(results));
            Message::Repo(0, RepoMessage::SearchFinished { query, results })
        };
        let enter = || Message::Repo(0, RepoMessage::SearchStepped(0));

        // From the first letter, before anything has been looked at.
        let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("p".into())));
        assert!(search_of(&app).running);
        let _ = app.update(found("p"));
        assert!(!search_of(&app).running);

        let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("pa".into())));
        assert!(search_of(&app).running);
        assert_eq!(search_of(&app).results.hits.len(), 1, "it does not blink");
        assert!(app.update(enter()).into_stream().is_none());

        let _ = app.update(found("pa"));
        assert!(app.update(enter()).into_stream().is_some());
    }

    #[test]
    fn a_timer_the_user_typed_past_searches_for_nothing() {
        // Every keystroke leaves a timer behind. All but the last describe a
        // query nobody is asking for any more, and this is the arm that makes
        // the difference between one walk and one per letter.
        let mut app = app_searching();
        let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("p".into())));
        let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("par".into())));

        let walk = app.update(Message::Repo(
            0,
            RepoMessage::SearchDebounceElapsed("p".into()),
        ));
        assert!(
            walk.into_stream().is_none(),
            "a timer for an abandoned query started a walk"
        );

        // The one that still describes the box does run.
        let walk = app.update(Message::Repo(
            0,
            RepoMessage::SearchDebounceElapsed("par".into()),
        ));
        assert!(
            walk.into_stream().is_some(),
            "the query actually in the box has to be searched for"
        );
    }

    #[test]
    fn clearing_the_box_clears_the_results() {
        // Otherwise the last search's hits sit under an empty query, which
        // reads as "these match nothing".
        let mut app = app_searching();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SearchFinished {
                query: String::new(),
                results: Box::new(Ok(hidegit_core::ops::SearchResults {
                    hits: vec![hidegit_core::ops::SearchHit {
                        commit: commits(1).remove(0),
                        field: hidegit_core::ops::SearchField::Summary,
                    }],
                    truncated: false,
                })),
            },
        ));
        assert_eq!(search_of(&app).results.hits.len(), 1);

        let _ = app.update(Message::Repo(0, RepoMessage::SearchChanged("   ".into())));

        assert!(search_of(&app).results.hits.is_empty());
        assert!(!search_of(&app).running, "and nothing is left running");
    }

    #[test]
    fn shift_j_and_shift_k_step_hunks_like_the_unshifted_pair() {
        // UI_SPEC writes these as `J` / `K`. With Shift held, most layouts have
        // a toolkit report the *shifted* character, so an exact comparison made the
        // documented binding do nothing at all.
        let shift = keyboard::Modifiers::SHIFT;
        let context = || KeyContext {
            active: Some(0),
            ..KeyContext::default()
        };

        for (key, step) in [("J", 1), ("K", -1)] {
            let pressed = keyboard::Key::Character(key.into());
            let message = shortcut(&pressed, shift, context());
            assert!(
                matches!(
                    message,
                    Message::Repo(0, RepoMessage::HunkStepped(n)) if n == step
                ),
                "Shift+{key} produced {message:?}"
            );
        }

        // And the unshifted pair still works, which is the binding people use.
        for (key, step) in [("j", 1), ("k", -1)] {
            let pressed = keyboard::Key::Character(key.into());
            assert!(matches!(
                shortcut(&pressed, keyboard::Modifiers::default(), context()),
                Message::Repo(0, RepoMessage::HunkStepped(n)) if n == step
            ));
        }
    }

    #[test]
    fn an_unknown_theme_name_is_said_on_screen_rather_than_only_to_the_log() {
        // A theme that silently does not apply reads as the setting being
        // ignored — and the person it reads that way to is looking at a window,
        // not at stderr under `HIDEGIT_LOG`.
        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            hidegit_forge::AlertPrefs::default(),
            "hidegit-solarized",
            crate::theme::Custom::default(),
            crate::keymap::Keymap::default(),
            crate::i18n::Catalogue::default(),
        );

        assert_eq!(
            app.app.theme.name,
            crate::theme::Theme::DARK_NAME,
            "an unknown name falls back rather than refusing to start"
        );
        let toast = app
            .app
            .toasts
            .first()
            .expect("an ignored theme setting has to be visible");
        assert!(
            toast.summary.contains("hidegit-solarized"),
            "the toast names what was asked for: {:?}",
            toast.summary
        );
        assert!(
            toast.advice.contains(crate::theme::Theme::LIGHT_NAME),
            "and says what the real options are: {:?}",
            toast.advice
        );
    }

    #[test]
    fn a_theme_that_exists_raises_nothing() {
        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            hidegit_forge::AlertPrefs::default(),
            crate::theme::Theme::LIGHT_NAME,
            crate::theme::Custom::default(),
            crate::keymap::Keymap::default(),
            crate::i18n::Catalogue::default(),
        );

        assert_eq!(app.app.theme.name, crate::theme::Theme::LIGHT_NAME);
        assert!(app.app.toasts.is_empty(), "nothing went wrong to report");
    }

    /// A theme directory with one usable file in it.
    fn one_custom_theme() -> crate::theme::Custom {
        crate::theme::Custom {
            themes: vec![
                crate::theme::Theme::from_toml("zinc", "based_on = \"hidegit-light\"").unwrap(),
            ],
            problems: Vec::new(),
        }
    }

    #[test]
    fn a_custom_theme_can_be_the_one_the_config_file_names() {
        // The point of the feature: a file dropped in the themes directory is
        // selectable the same way the two that ship are.
        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            hidegit_forge::AlertPrefs::default(),
            "zinc",
            one_custom_theme(),
            crate::keymap::Keymap::default(),
            crate::i18n::Catalogue::default(),
        );

        assert_eq!(app.app.theme.name, "zinc");
        assert_eq!(
            app.app.theme.palette.background,
            crate::theme::Palette::LIGHT.background,
            "and it is the palette from the file, not the default"
        );
        assert!(app.app.toasts.is_empty(), "nothing went wrong to report");
    }

    #[test]
    fn a_custom_theme_can_be_chosen_from_the_panel() {
        let mut app = app_with(1);
        app.app.themes.extend(one_custom_theme().themes);

        let _ = app.update(Message::ThemeChosen("zinc".to_owned()));

        assert_eq!(app.app.theme.name, "zinc");
    }

    #[test]
    fn a_theme_file_that_failed_to_parse_says_why_rather_than_only_that_it_is_missing() {
        // Without this the only signal is "no theme called zinc", which is true
        // and useless: the file is right there, and the reason it was skipped
        // is the one thing the person editing it needs.
        let custom = crate::theme::Custom {
            themes: Vec::new(),
            problems: vec![crate::theme::Problem {
                file: "zinc.toml".to_owned(),
                reason: "`accent` is not a colour".to_owned(),
            }],
        };

        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            hidegit_forge::AlertPrefs::default(),
            "zinc",
            custom,
            crate::keymap::Keymap::default(),
            crate::i18n::Catalogue::default(),
        );

        let reported = app
            .app
            .toasts
            .iter()
            .find(|toast| toast.summary.contains("zinc.toml"))
            .expect("the file that failed is named");
        assert!(
            reported.advice.contains("`accent` is not a colour"),
            "and says why: {:?}",
            reported.advice
        );
    }

    #[test]
    fn cmd_f_opens_the_search_and_cmd_shift_f_still_fetches() {
        let f = keyboard::Key::Character("f".into());
        let command = keyboard::Modifiers::COMMAND;
        let command_shift = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;

        assert!(matches!(
            shortcut(
                &f,
                command,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::SearchRequested)
        ));
        // The shifted form has fetched every remote since M3 and must keep it.
        assert!(matches!(
            shortcut(
                &f,
                command_shift,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::FetchRequested)
        ));
        // With Shift held, most layouts report the shifted character.
        let upper = keyboard::Key::Character("F".into());
        assert!(matches!(
            shortcut(
                &upper,
                command_shift,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::FetchRequested)
        ));
    }

    #[test]
    fn the_search_owns_the_keyboard_and_the_arrows_drive_the_list() {
        let down = keyboard::Key::Named(keyboard::key::Named::ArrowDown);
        let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
        let j = keyboard::Key::Character("j".into());
        let none = keyboard::Modifiers::default();

        assert!(matches!(
            shortcut(
                &down,
                none,
                KeyContext {
                    active: Some(0),
                    searching: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::SearchStepped(1))
        ));
        assert!(matches!(
            shortcut(
                &escape,
                none,
                KeyContext {
                    active: Some(0),
                    searching: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::SearchDismissed)
        ));
        // A bare letter belongs to the box being typed into, not to the hunks
        // behind the panel.
        assert!(matches!(
            shortcut(
                &j,
                none,
                KeyContext {
                    active: Some(0),
                    searching: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::ToastDismissed(_)
        ));
    }

    #[test]
    fn accepting_a_hit_closes_the_search_and_scrolls_to_the_commit() {
        // A search that found a commit and left you looking somewhere else has
        // not finished the job. The selection itself travels as a follow-up
        // message, which this harness does not run — what is asserted here is
        // what `update` does synchronously.
        // A history long enough that scrolling means something: with everything
        // on screen at once, clamping correctly pins the scroll at zero and the
        // assertion would be vacuous.
        let mut app = app_with(500);
        let _ = app.update(Message::Repo(0, RepoMessage::ViewportChanged(20)));
        let _ = app.update(Message::Repo(0, RepoMessage::SearchRequested));
        let wanted = app.app.active_repo().unwrap().graph.commits[200].id;

        let _ = app.update(Message::Repo(0, RepoMessage::SearchAccepted(wanted)));

        let repo = app.app.active_repo().unwrap();
        assert!(repo.search.is_none(), "the panel closes");
        assert_eq!(
            repo.graph.scroll, 200.0,
            "and the graph moves to the commit rather than leaving it off screen"
        );
    }

    #[test]
    fn stepping_is_clamped_to_the_hits_that_exist() {
        let mut app = app_searching();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SearchFinished {
                query: String::new(),
                results: Box::new(Ok(hidegit_core::ops::SearchResults {
                    hits: commits(2)
                        .into_iter()
                        .map(|commit| hidegit_core::ops::SearchHit {
                            commit,
                            field: hidegit_core::ops::SearchField::Summary,
                        })
                        .collect(),
                    truncated: false,
                })),
            },
        ));

        let _ = app.update(Message::Repo(0, RepoMessage::SearchStepped(-1)));
        assert_eq!(search_of(&app).selected, 0);

        for _ in 0..5 {
            let _ = app.update(Message::Repo(0, RepoMessage::SearchStepped(1)));
        }
        assert_eq!(search_of(&app).selected, 1, "clamped to the last hit");
    }

    #[test]
    fn the_settings_panel_opens_on_its_shortcut_and_closes_on_escape() {
        // `Cmd+,` has been in the shortcut table since M1 with nothing behind
        // it, and the light theme was unreachable without editing a file the
        // application never creates.
        let mut app = app_with(3);
        let comma = keyboard::Key::Character(",".into());
        assert!(matches!(
            shortcut(
                &comma,
                keyboard::Modifiers::COMMAND,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::SettingsRequested
        ));

        let _ = app.update(Message::SettingsRequested);
        assert!(app.app.settings_open);

        let _ = app.update(Message::SettingsDismissed);
        assert!(!app.app.settings_open);
    }

    // ---- opening a repository --------------------------------------------

    #[test]
    fn opening_says_what_it_is_doing_before_anything_is_on_screen() {
        // Over a second of it on a large repository: the walk-and-order pass
        // alone measures 1.19 s at a hundred thousand commits, and the window
        // used to sit on whatever it was showing with nothing to say why.
        let mut app = Hidegit::default();

        let _ = app.update(Message::OpenRepository(PathBuf::from("/fake/deep")));

        let opening = app.app.opening.first().expect("an open is in flight");
        assert_eq!(opening.path, PathBuf::from("/fake/deep"));
        assert_eq!(opening.phase, crate::state::OpenPhase::Opening);
    }

    #[test]
    fn the_phase_moves_and_the_banner_outlives_the_result() {
        // The order matters: clearing on `RepositoryOpened` would blank the
        // banner a frame before the repository appeared.
        let mut app = Hidegit::default();
        let _ = app.update(Message::OpenRepository(PathBuf::from("/fake")));
        let id = app.app.opening[0].id;

        let _ = app.update(Message::OpeningProgress(
            id,
            crate::state::OpenPhase::Counting,
        ));
        assert_eq!(app.app.opening[0].phase, crate::state::OpenPhase::Counting);

        let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened(1)))));
        assert_eq!(app.app.opening.len(), 1, "still on screen with the result");

        let _ = app.update(Message::OpeningFinished(id));
        assert!(app.app.opening.is_empty());
    }

    #[test]
    fn two_repositories_opening_at_once_keep_their_own_phases() {
        // Two paths on the command line are read at the same time, so a single
        // slot would show whichever reported last.
        let mut app = Hidegit::default();
        let _ = app.update(Message::OpenRepository(PathBuf::from("/one")));
        let _ = app.update(Message::OpenRepository(PathBuf::from("/two")));

        let (first, second) = (app.app.opening[0].id, app.app.opening[1].id);
        assert_ne!(first, second, "each open is told apart from the other");

        let _ = app.update(Message::OpeningProgress(
            second,
            crate::state::OpenPhase::History,
        ));

        assert_eq!(app.app.opening[0].phase, crate::state::OpenPhase::Opening);
        assert_eq!(app.app.opening[1].phase, crate::state::OpenPhase::History);

        let _ = app.update(Message::OpeningFinished(first));
        assert_eq!(app.app.opening.len(), 1, "only the one that finished went");
        assert_eq!(app.app.opening[0].id, second);
    }

    #[test]
    fn a_repository_already_open_switches_to_it_without_a_banner() {
        // Nothing is read, so there is nothing to report — and a banner that
        // flashed on a tab switch would be noise.
        let mut app = app_with(1);
        let path = app.app.repos[0].path.clone();

        let _ = app.update(Message::OpenRepository(path));

        assert!(app.app.opening.is_empty());
    }

    #[test]
    fn every_phase_of_an_open_says_something() {
        use crate::state::OpenPhase;

        for phase in [
            OpenPhase::Opening,
            OpenPhase::Refs,
            OpenPhase::Worktree,
            OpenPhase::Counting,
            OpenPhase::History,
        ] {
            assert!(!phase.key().is_empty(), "{phase:?}");
        }
    }

    // ---- what the arrows reach -------------------------------------------

    #[test]
    fn the_arrows_move_the_graph() {
        let mut app = app_staging();

        let sent = tests::drive::update_and_drive(
            &mut app,
            Message::Repo(0, RepoMessage::SelectionMoved(1)),
        );

        assert!(
            matches!(
                sent.first(),
                Some(Message::Repo(
                    0,
                    RepoMessage::Selected(Selection::Commit(_))
                ))
            ),
            "got {sent:?}"
        );
    }

    // ---- the file filter -------------------------------------------------

    #[test]
    fn typing_a_filter_records_it_and_takes_the_keyboard() {
        // The second half matters as much as the first: without it, `j` in the
        // filter box steps a hunk behind the pane.
        let mut app = app_showing_a_commit();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::FileFilterChanged("src/".to_owned()),
        ));

        assert_eq!(app.app.repos[0].file_filter, "src/");
        assert!(app.app.repos[0].draft.editing, "the box has the keys");
    }

    #[test]
    fn clicking_a_file_gives_the_keyboard_back() {
        // Otherwise using the filter leaves `J` and `K` typing into nothing for
        // the rest of the session.
        let mut app = app_showing_a_commit();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::FileFilterChanged("src".to_owned()),
        ));

        let _ = app.update(Message::Repo(0, RepoMessage::FileSelected(1)));

        assert!(!app.app.repos[0].draft.editing);
    }

    #[test]
    fn a_filter_does_not_survive_the_commit_it_was_written_for() {
        // It would hide most of the next commit's files with nothing on screen
        // saying why.
        let mut app = app_showing_a_commit();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::FileFilterChanged("theme".to_owned()),
        ));

        let id = app.app.repos[0].graph.commits[1].id;
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::Commit(id)),
        ));

        assert!(app.app.repos[0].file_filter.is_empty());
    }

    // ---- remapped shortcuts ----------------------------------------------

    #[test]
    fn a_remapped_chord_reaches_the_keyboard_and_the_old_one_stops() {
        // The whole feature, at the layer that decides: an explicit line in the
        // file beats a default, and the default it replaced goes quiet.
        let keymap = crate::keymap::Keymap::parse([("push", "Cmd+U")]);
        let cx = KeyContext {
            active: Some(0),
            ..KeyContext::default()
        };
        let u = keyboard::Key::Character("u".into());

        assert!(matches!(
            bound(&keymap, &u, keyboard::Modifiers::COMMAND, cx),
            Message::Repo(0, RepoMessage::PushRequested { .. })
        ));
        assert!(matches!(
            bound(
                &keymap,
                &u,
                keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
                cx
            ),
            Message::ToastDismissed(_)
        ));
    }

    #[test]
    fn an_untouched_binding_is_unaffected_by_a_remap_of_something_else() {
        let keymap = crate::keymap::Keymap::parse([("push", "Cmd+U")]);
        let cx = KeyContext {
            active: Some(0),
            ..KeyContext::default()
        };
        let f = keyboard::Key::Character("f".into());

        assert!(matches!(
            bound(
                &keymap,
                &f,
                keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
                cx
            ),
            Message::Repo(0, RepoMessage::FetchRequested)
        ));
    }

    #[test]
    fn a_remap_cannot_take_a_key_a_panel_owns() {
        // Esc closing a panel is how you get *out*. A config file that can
        // strand you inside one can lock you out of the application.
        let keymap = crate::keymap::Keymap::parse([("push", "Esc")]);
        let escape = keyboard::Key::Named(keyboard::key::Named::Escape);

        for cx in [
            KeyContext {
                active: Some(0),
                settings_open: true,
                ..KeyContext::default()
            },
            KeyContext {
                active: Some(0),
                palette_open: true,
                ..KeyContext::default()
            },
            KeyContext {
                active: Some(0),
                searching: Some(0),
                ..KeyContext::default()
            },
        ] {
            assert!(
                !matches!(
                    bound(&keymap, &escape, keyboard::Modifiers::default(), cx),
                    Message::Repo(0, RepoMessage::PushRequested { .. })
                ),
                "a panel kept its own Escape"
            );
        }
    }

    #[test]
    fn a_bare_remap_does_not_fire_while_a_message_is_being_typed() {
        // The same rule the built-in bindings follow — and the reason a
        // modified remap still works mid-message, which is when Push is wanted.
        let keymap = crate::keymap::Keymap::parse([("push", "Q"), ("pull", "Cmd+Y")]);
        let cx = KeyContext {
            active: Some(0),
            editing: true,
            ..KeyContext::default()
        };

        assert!(matches!(
            bound(
                &keymap,
                &keyboard::Key::Character("q".into()),
                keyboard::Modifiers::default(),
                cx
            ),
            Message::ToastDismissed(_)
        ));
        assert!(matches!(
            bound(
                &keymap,
                &keyboard::Key::Character("y".into()),
                keyboard::Modifiers::COMMAND,
                cx
            ),
            Message::Repo(0, RepoMessage::PullRequested)
        ));
    }

    #[test]
    fn a_shortcut_line_that_could_not_be_used_is_said_on_screen() {
        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            hidegit_forge::AlertPrefs::default(),
            crate::theme::Theme::DARK_NAME,
            crate::theme::Custom::default(),
            crate::keymap::Keymap::parse([("shove", "Cmd+U")]),
            crate::i18n::Catalogue::default(),
        );

        let toast = app
            .app
            .toasts
            .first()
            .expect("a shortcut that was ignored has to be visible");
        assert!(toast.summary.contains("shove"), "{:?}", toast.summary);
    }

    // ---- chords ----------------------------------------------------------

    #[test]
    fn g_then_w_goes_to_the_working_directory() {
        let mut app = app_with(1);
        let g = keyboard::Key::Character("g".into());
        let w = keyboard::Key::Character("w".into());
        let none = keyboard::Modifiers::default();
        let cx = |chord| KeyContext {
            active: Some(0),
            chord,
            ..KeyContext::default()
        };

        // `G` alone does nothing but arm the next key.
        assert!(matches!(
            shortcut(&g, none, cx(None)),
            Message::ChordStarted('g')
        ));
        let _ = app.update(Message::ChordStarted('g'));
        assert_eq!(app.app.chord, Some('g'));

        let resolved = shortcut(&w, none, cx(Some('g')));
        let Message::ChordResolved(inner) = resolved else {
            panic!("got {resolved:?}");
        };
        assert!(matches!(
            *inner,
            Message::Repo(0, RepoMessage::Selected(Selection::WorkingDirectory))
        ));

        // And resolving it both clears the prefix and runs what it meant.
        let sent = tests::drive::update_and_drive(&mut app, Message::ChordResolved(inner));
        assert_eq!(app.app.chord, None);
        assert!(
            matches!(
                sent.first(),
                Some(Message::Repo(
                    0,
                    RepoMessage::Selected(Selection::WorkingDirectory)
                ))
            ),
            "got {sent:?}"
        );
    }

    #[test]
    fn a_key_that_completes_nothing_cancels_instead_of_acting() {
        // Otherwise `G` then `J` would step a hunk *and* leave the chord armed,
        // so the key after that would be read as the second half of a chord
        // nobody is still typing.
        let mut app = app_with(1);
        let j = keyboard::Key::Character("j".into());
        let cx = KeyContext {
            active: Some(0),
            chord: Some('g'),
            ..KeyContext::default()
        };

        assert!(matches!(
            shortcut(&j, keyboard::Modifiers::default(), cx),
            Message::ChordCancelled
        ));

        let _ = app.update(Message::ChordStarted('g'));
        let _ = app.update(Message::ChordCancelled);
        assert_eq!(app.app.chord, None);
    }

    #[test]
    fn a_chord_survives_anything_that_is_not_a_keystroke() {
        // A poll landing or a page arriving between `G` and `W` must not eat
        // the chord — which is why the prefix is cleared by the key that
        // completes it rather than by every message that passes through.
        let mut app = app_with(1);
        let _ = app.update(Message::ChordStarted('g'));

        let _ = app.update(Message::Repo(0, RepoMessage::PrsRefreshRequested));

        assert_eq!(app.app.chord, Some('g'), "still armed");
    }

    #[test]
    fn the_chord_prefix_does_not_fire_while_a_message_is_being_typed() {
        // `G` is bare, so it is guarded the way `J` and `K` are: without this,
        // typing "Go to sleep" into a commit message arms a chord and the `o`
        // after it cancels one.
        let g = keyboard::Key::Character("g".into());

        assert!(matches!(
            shortcut(
                &g,
                keyboard::Modifiers::default(),
                KeyContext {
                    active: Some(0),
                    editing: true,
                    ..KeyContext::default()
                }
            ),
            Message::ToastDismissed(_)
        ));
    }

    // ---- the command palette ---------------------------------------------

    #[test]
    fn a_theme_is_the_systems_to_choose_until_somebody_does() {
        let mut app = Hidegit::default();
        assert_eq!(app.app.theme_name(), "system");

        let _ = app.update(Message::ThemeChosen("hidegit-light".to_owned()));
        assert_eq!(app.app.theme_name(), "hidegit-light");

        let _ = app.update(Message::ThemeChosen("system".to_owned()));
        assert_eq!(app.app.theme_name(), "system");
        assert!(app.app.toasts.is_empty(), "it is not a theme nobody has");
    }

    #[test]
    fn the_palette_matches_a_fragment_of_a_title_in_any_case() {
        use crate::commands as palette;

        let text = Catalogue::default();
        let titles = |query: &str| -> Vec<&str> {
            palette::matching(query, Some(0), &text)
                .into_iter()
                .map(|command| text.get(command.title))
                .collect()
        };

        assert_eq!(titles("PUSH"), ["Push", "Commit and push"]);
        // Substring, so "Search commits" is a match for "commit" — which is
        // the behaviour wanted: somebody typing a word gets everything that
        // word appears in, not only the rows that start with it.
        assert_eq!(
            titles("  commit  "),
            [
                "Commit",
                "Commit and push",
                "Undo the last commit",
                "Search commits"
            ]
        );
        assert!(titles("").len() > 10, "an empty query offers everything");
        assert!(titles("zzz").is_empty());
    }

    #[test]
    fn a_command_with_no_repository_to_act_on_is_absent_rather_than_inert() {
        // Offering a row that does nothing when pressed is worse than not
        // offering it: it reads as the application being broken.
        use crate::commands as palette;

        let without = palette::matching("", None, &Catalogue::default());
        assert!(
            without.iter().all(|command| command.id != "push"),
            "Push needs a repository"
        );
        assert!(
            without.iter().any(|command| command.id == "settings"),
            "Settings does not"
        );
        assert!(
            palette::matching("", Some(0), &Catalogue::default())
                .iter()
                .any(|command| command.id == "push")
        );
    }

    #[test]
    fn accepting_dispatches_the_command_the_keyboard_would_have() {
        // The palette runs the same message the shortcut does rather than a
        // second implementation of the action.
        let mut app = app_with(1);
        app.app.repos[0].remotes = vec![origin()];
        let _ = app.update(Message::PaletteRequested);
        let _ = app.update(Message::PaletteQueryChanged("fetch".to_owned()));

        let sent = tests::drive::update_and_drive(&mut app, Message::PaletteAccepted);

        assert!(
            matches!(
                sent.first(),
                Some(Message::Repo(0, RepoMessage::FetchRequested))
            ),
            "got {sent:?}"
        );
        assert!(app.app.palette.is_none(), "and it closed behind itself");
    }

    #[test]
    fn accepting_nothing_closes_the_palette_without_running_anything() {
        let mut app = app_with(1);
        let _ = app.update(Message::PaletteRequested);
        let _ = app.update(Message::PaletteQueryChanged("zzz".to_owned()));

        let sent = tests::drive::update_and_drive(&mut app, Message::PaletteAccepted);

        assert!(sent.is_empty(), "got {sent:?}");
        assert!(app.app.palette.is_none());
    }

    #[test]
    fn the_palette_selection_is_clamped_and_reset_by_typing() {
        let mut app = app_with(1);
        let _ = app.update(Message::PaletteRequested);

        let _ = app.update(Message::PaletteStepped(-1));
        assert_eq!(
            app.app.palette.as_ref().unwrap().selected,
            0,
            "clamped at the top rather than wrapping to the bottom"
        );

        for _ in 0..50 {
            let _ = app.update(Message::PaletteStepped(1));
        }
        let front = app.app.front();
        let last = crate::commands::matching("", front, &Catalogue::default()).len() - 1;
        assert_eq!(app.app.palette.as_ref().unwrap().selected, last);

        // The old index pointed into a list that no longer exists; keeping it
        // would leave the highlight on whatever happened to be in that slot.
        let _ = app.update(Message::PaletteQueryChanged("p".to_owned()));
        assert_eq!(app.app.palette.as_ref().unwrap().selected, 0);
    }

    #[test]
    fn every_chord_the_palette_prints_is_one_the_reference_lists() {
        // Two tables naming the same bindings. This is what stops the palette
        // teaching a chord the keyboard does not have.
        let listed: std::collections::BTreeSet<&str> = crate::shortcuts::REFERENCE
            .iter()
            .flat_map(|group| group.bindings)
            .flat_map(|binding| binding.chords)
            .copied()
            .collect();

        for command in crate::commands::COMMANDS {
            if let Some(chord) = command.chord {
                assert!(
                    listed.contains(chord),
                    "“{}” prints {chord}, which no binding has",
                    command.title
                );
            }
        }
    }

    #[test]
    fn cmd_p_opens_the_palette_and_cmd_shift_p_still_pulls() {
        // The one collision worth checking: match arms are tried in order and
        // the unshifted arm matches a shifted press too.
        let p = keyboard::Key::Character("p".into());
        let command = keyboard::Modifiers::COMMAND;
        let command_shift = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;
        let cx = KeyContext {
            active: Some(0),
            ..KeyContext::default()
        };

        assert!(matches!(
            shortcut(&p, command, cx),
            Message::PaletteRequested
        ));
        assert!(matches!(
            shortcut(&p, command_shift, cx),
            Message::Repo(0, RepoMessage::PullRequested)
        ));
    }

    // ---- the shortcut reference, and keeping it honest -------------------

    /// One chord as written in the reference, as a key and its modifiers.
    fn parse_chord(chord: &str) -> (keyboard::Key, keyboard::Modifiers) {
        use keyboard::key::{Key, Named};

        let mut modifiers = keyboard::Modifiers::default();
        let mut key = None;

        for part in chord.split('+') {
            match part {
                "Cmd" => modifiers |= keyboard::Modifiers::COMMAND,
                "Shift" => modifiers |= keyboard::Modifiers::SHIFT,
                "Enter" => key = Some(Key::Named(Named::Enter)),
                "Esc" => key = Some(Key::Named(Named::Escape)),
                "Space" => key = Some(Key::Named(Named::Space)),
                "Tab" => key = Some(Key::Named(Named::Tab)),
                "Backspace" => key = Some(Key::Named(Named::Backspace)),
                "Up" => key = Some(Key::Named(Named::ArrowUp)),
                "Down" => key = Some(Key::Named(Named::ArrowDown)),
                "PageUp" => key = Some(Key::Named(Named::PageUp)),
                "PageDown" => key = Some(Key::Named(Named::PageDown)),
                one => {
                    assert_eq!(one.chars().count(), 1, "unparsed chord part “{one}”");
                    key = Some(Key::Character(one.to_lowercase()));
                }
            }
        }

        (key.expect("a chord names a key"), modifiers)
    }

    /// A chord written back out in one form, so two spellings of the same
    /// binding compare equal.
    ///
    /// Shift is dropped when the unshifted press does the same thing: `Shift+J`
    /// and `J` are one binding, because with Shift held the character that
    /// reports is the shifted one on most layouts. `Cmd+Shift+U` keeps it,
    /// because `Cmd+U` is not bound to that.
    fn canonical(key: &keyboard::Key, modifiers: keyboard::Modifiers, cx: KeyContext) -> String {
        use keyboard::key::{Key, Named};

        let mut modifiers = modifiers;
        if modifiers.shift() {
            let unshifted = modifiers - keyboard::Modifiers::SHIFT;
            if format!("{:?}", shortcut(key, unshifted, cx))
                == format!("{:?}", shortcut(key, modifiers, cx))
            {
                modifiers = unshifted;
            }
        }

        let name = match key {
            Key::Character(c) => c.to_uppercase(),
            Key::Named(Named::Enter) => "Enter".to_owned(),
            Key::Named(Named::Escape) => "Esc".to_owned(),
            Key::Named(Named::Space) => "Space".to_owned(),
            Key::Named(Named::Tab) => "Tab".to_owned(),
            Key::Named(Named::Backspace) => "Backspace".to_owned(),
            Key::Named(Named::ArrowUp) => "Up".to_owned(),
            Key::Named(Named::ArrowDown) => "Down".to_owned(),
            Key::Named(Named::PageUp) => "PageUp".to_owned(),
            Key::Named(Named::PageDown) => "PageDown".to_owned(),
            other => format!("{other:?}"),
        };

        let mut out = String::new();
        if modifiers.command() {
            out.push_str("Cmd+");
        }
        if modifiers.shift() {
            out.push_str("Shift+");
        }
        out.push_str(&name);
        out
    }

    /// Every chord worth trying: the keys a keyboard has, against the modifier
    /// combinations hideGit binds.
    fn every_candidate_chord() -> Vec<(keyboard::Key, keyboard::Modifiers)> {
        use keyboard::key::{Key, Named};

        let named = [
            Named::Enter,
            Named::Escape,
            Named::Space,
            Named::Tab,
            Named::Backspace,
            Named::Delete,
            Named::ArrowUp,
            Named::ArrowDown,
            Named::ArrowLeft,
            Named::ArrowRight,
            Named::PageUp,
            Named::PageDown,
            Named::Home,
            Named::End,
        ];
        let characters = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\
                          0123456789,./;'[]\\-=`<>?:\"{}|_+)(*&^%$#@!~";
        let combinations = [
            keyboard::Modifiers::default(),
            keyboard::Modifiers::SHIFT,
            keyboard::Modifiers::COMMAND,
            keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
        ];

        let mut chords = Vec::new();
        for modifiers in combinations {
            for name in named {
                chords.push((Key::Named(name), modifiers));
            }
            for c in characters.chars() {
                chords.push((Key::Character(c.to_string()), modifiers));
            }
        }
        chords
    }

    /// What the keyboard actually does in a context, as canonical chords.
    fn bound_in(cx: KeyContext) -> std::collections::BTreeSet<String> {
        every_candidate_chord()
            .into_iter()
            .filter(|(key, modifiers)| {
                // `ChordCancelled` is the way out of a half-typed chord, not a
                // binding: after `G`, every key that is not `W` produces it,
                // and listing all of them would say nothing.
                !matches!(
                    shortcut(key, *modifiers, cx),
                    Message::ToastDismissed(id) if id == u64::MAX
                ) && !matches!(shortcut(key, *modifiers, cx), Message::ChordCancelled)
            })
            .map(|(key, modifiers)| canonical(&key, modifiers, cx))
            .collect()
    }

    /// What the reference claims about a context, as canonical chords.
    fn listed_in(context: crate::shortcuts::Context) -> std::collections::BTreeSet<String> {
        let cx = KeyContext {
            active: Some(0),
            open_repos: 9,
            ..KeyContext::default()
        };

        crate::shortcuts::REFERENCE
            .iter()
            .flat_map(|group| group.bindings)
            .filter(|binding| binding.context == context)
            .flat_map(|binding| binding.chords)
            .map(|chord| {
                let (key, modifiers) = parse_chord(chord);
                canonical(&key, modifiers, cx)
            })
            .collect()
    }

    #[test]
    fn the_reference_and_the_keyboard_agree_in_both_directions() {
        // The whole reason the reference is a table rather than prose. A row
        // for a binding that does not exist fails here, and so does a binding
        // added without a row — a reference that quietly drifts is worse than
        // none, because it is believed.
        use crate::shortcuts::Context;

        let screen = KeyContext {
            active: Some(0),
            open_repos: 9,
            ..KeyContext::default()
        };
        assert_eq!(bound_in(screen), listed_in(Context::Screen));

        let searching = KeyContext {
            active: Some(0),
            searching: Some(0),
            ..KeyContext::default()
        };
        assert_eq!(bound_in(searching), listed_in(Context::Search));

        let palette = KeyContext {
            active: Some(0),
            palette_open: true,
            ..KeyContext::default()
        };
        assert_eq!(bound_in(palette), listed_in(Context::Command));

        let planning = KeyContext {
            active: Some(0),
            planning: Some(Planning {
                index: 0,
                selected: 1,
                last: 2,
            }),
            ..KeyContext::default()
        };
        assert_eq!(bound_in(planning), listed_in(Context::Plan));

        let chord = KeyContext {
            active: Some(0),
            chord: Some('g'),
            ..KeyContext::default()
        };
        assert_eq!(bound_in(chord), listed_in(Context::Chord));

        for panel in [
            KeyContext {
                active: Some(0),
                settings_open: true,
                ..KeyContext::default()
            },
            KeyContext {
                active: Some(0),
                shortcuts_open: true,
                ..KeyContext::default()
            },
        ] {
            assert_eq!(bound_in(panel), listed_in(Context::Panel));
        }
    }

    #[test]
    fn a_row_that_stands_for_one_chord_prints_that_chord() {
        // The two fields can only differ where a row deliberately covers
        // several presses — the nine tab keys, or the two characters a layout
        // reports for the same physical key.
        for binding in crate::shortcuts::REFERENCE
            .iter()
            .flat_map(|group| group.bindings)
        {
            if binding.chords.len() == 1 {
                assert_eq!(
                    binding.shown, binding.chords[0],
                    "“{}” prints one thing and means another",
                    binding.what
                );
            }
        }
    }

    #[test]
    fn cmd_slash_opens_the_reference_and_escape_closes_it() {
        let mut app = app_with(1);
        let slash = keyboard::Key::Character("/".into());

        assert!(matches!(
            shortcut(
                &slash,
                keyboard::Modifiers::COMMAND,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::ShortcutsRequested
        ));

        let _ = app.update(Message::ShortcutsRequested);
        assert!(app.app.shortcuts_open);

        let _ = app.update(Message::ShortcutsDismissed);
        assert!(!app.app.shortcuts_open);
    }

    #[test]
    fn the_reference_is_closed_before_the_settings_panel_behind_it() {
        // It can be opened from in front of settings, so Escape has to close
        // the one on top or the panel underneath disappears first.
        let escape = keyboard::Key::Named(keyboard::key::Named::Escape);

        assert!(matches!(
            shortcut(
                &escape,
                keyboard::Modifiers::default(),
                KeyContext {
                    active: Some(0),
                    settings_open: true,
                    shortcuts_open: true,
                    ..KeyContext::default()
                }
            ),
            Message::ShortcutsDismissed
        ));
    }

    #[test]
    fn the_open_panel_owns_the_keyboard() {
        // Otherwise `j` steps through hunks behind it, the way it would behind
        // any other layer over the screen.
        let j = keyboard::Key::Character("j".into());
        let none = keyboard::Modifiers::default();

        assert!(matches!(
            shortcut(
                &j,
                none,
                KeyContext {
                    active: Some(0),
                    settings_open: true,
                    ..KeyContext::default()
                }
            ),
            Message::ToastDismissed(_)
        ));
        let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
        assert!(matches!(
            shortcut(
                &escape,
                none,
                KeyContext {
                    active: Some(0),
                    settings_open: true,
                    ..KeyContext::default()
                }
            ),
            Message::SettingsDismissed
        ));
    }

    #[test]
    fn choosing_a_theme_applies_it_immediately() {
        // A theme you have to restart to see is a theme you cannot choose
        // between.
        let mut app = app_with(3);
        assert_eq!(app.app.theme.palette, crate::theme::Palette::DARK);

        let _ = app.update(Message::ThemeChosen(
            crate::theme::Theme::LIGHT_NAME.to_owned(),
        ));

        assert_eq!(app.app.theme.palette, crate::theme::Palette::LIGHT);
    }

    #[test]
    fn turning_alerts_off_keeps_the_per_event_choices() {
        // So turning them back on restores the set you chose rather than a
        // default. The screen makes the rows unavailable; it must not clear
        // them.
        let mut app = app_with(3);
        let _ = app.update(Message::AlertToggled(
            crate::message::AlertToggle::ChecksPassed,
        ));
        let chosen = app.app.alerts.events.checks_passed;

        let _ = app.update(Message::AlertToggled(crate::message::AlertToggle::Enabled));
        assert!(!app.app.alerts.enabled);
        assert_eq!(app.app.alerts.events.checks_passed, chosen);
    }

    #[test]
    fn the_configured_theme_is_applied_and_a_typo_falls_back() {
        // The config has carried a theme name since M1 and nothing read it, so
        // setting one did nothing at all.
        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            Default::default(),
            "hidegit-light",
            crate::theme::Custom::default(),
            crate::keymap::Keymap::default(),
            crate::i18n::Catalogue::default(),
        );
        assert_eq!(app.app.theme.palette, crate::theme::Palette::LIGHT);

        let (app, _) = Hidegit::new(
            Vec::new(),
            Vec::new(),
            Default::default(),
            "hidegit-nope",
            crate::theme::Custom::default(),
            crate::keymap::Keymap::default(),
            crate::i18n::Catalogue::default(),
        );
        assert_eq!(
            app.app.theme.palette,
            crate::theme::Palette::DARK,
            "a typo falls back rather than leaving the window unthemed"
        );
    }

    fn sheet_of(app: &Hidegit) -> &ActionSheet {
        app.app.sheet.as_ref().expect("a sheet is open")
    }

    fn open_sheet(app: &mut Hidegit) {
        let sheet = ActionSheet::new("feat/graph")
            .item("Checkout", Message::ToastDismissed(1))
            .item("Rename…", Message::ToastDismissed(2))
            .destructive("Delete", Message::ToastDismissed(3));
        app.app.sheet = Some(sheet);
    }

    #[test]
    fn a_sheet_opens_with_nothing_chosen_and_enter_does_nothing() {
        // Every per-item action in the sidebar goes through a sheet, and one of
        // a sheet's rows may be "Delete". `Enter` before you have moved to a row
        // must not pick one for you.
        let mut app = app_with(3);
        open_sheet(&mut app);
        assert_eq!(sheet_of(&app).selected, None);

        let _ = app.update(Message::SheetAccepted);

        assert!(
            app.app.sheet.is_some(),
            "nothing was chosen, so the sheet is still up"
        );
    }

    #[test]
    fn the_arrows_walk_a_sheet_and_wrap() {
        // Without this a sheet is reachable only with a mouse, which puts every
        // branch, tag, remote and stash action behind one.
        let mut app = app_with(3);
        open_sheet(&mut app);

        let _ = app.update(Message::SheetStepped(1));
        assert_eq!(sheet_of(&app).selected, Some(0), "down lands on the first");

        let _ = app.update(Message::SheetStepped(-1));
        assert_eq!(sheet_of(&app).selected, Some(2), "and wraps to the last");

        let _ = app.update(Message::SheetStepped(1));
        assert_eq!(sheet_of(&app).selected, Some(0));
    }

    #[test]
    fn the_arrows_pass_over_a_row_that_is_off() {
        let mut app = app_with(3);
        open_sheet(&mut app);
        let sheet = app.app.sheet.as_mut().expect("a sheet is open");
        sheet.items[1].off = Some("not now".to_owned());

        let _ = app.update(Message::SheetStepped(1));
        let _ = app.update(Message::SheetStepped(1));
        assert_eq!(sheet_of(&app).selected, Some(2));

        let sheet = app.app.sheet.as_mut().expect("a sheet is open");
        sheet.selected = Some(1);
        assert!(sheet.chosen().is_none());
    }

    #[test]
    fn up_from_nothing_lands_on_the_last_row() {
        let mut app = app_with(3);
        open_sheet(&mut app);

        let _ = app.update(Message::SheetStepped(-1));

        assert_eq!(sheet_of(&app).selected, Some(2));
    }

    #[test]
    fn the_sheet_keys_are_bound_on_the_modal_layer() {
        let down = keyboard::Key::Named(keyboard::key::Named::ArrowDown);
        let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
        let tab = keyboard::Key::Named(keyboard::key::Named::Tab);

        assert!(matches!(
            modal_shortcut(&down, Modal::Sheet),
            Message::SheetStepped(1)
        ));
        assert!(matches!(
            modal_shortcut(&enter, Modal::Sheet),
            Message::SheetAccepted
        ));
        // A two-field prompt was otherwise reachable only with a mouse: the
        // global `Tab` cycles panes, and modals swallow what they do not name.
        assert!(matches!(
            modal_shortcut(&tab, Modal::Prompt),
            Message::PromptFieldStepped
        ));
    }

    #[test]
    fn opening_a_repository_that_is_already_open_switches_to_its_tab() {
        // Two tabs on one repository would each hold their own idea of its
        // state, and the one you were not looking at would be wrong the moment
        // you committed in the other.
        let mut app = app_with_tabs(2);
        assert_eq!(app.app.active, Some(1));

        let _ = app.update(Message::OpenRepository(PathBuf::from("/fake/repo-0")));

        assert_eq!(app.app.repos.len(), 2, "no second copy was opened");
        assert_eq!(app.app.active, Some(0));
    }

    #[test]
    fn closing_a_tab_lands_on_its_neighbour_not_the_last() {
        // Closing the first of three and landing on the third is the kind of
        // jump that makes you lose your place.
        let mut app = app_with_tabs(3);

        let _ = app.update(Message::CloseRepository(0));

        assert_eq!(app.app.repos.len(), 2);
        assert_eq!(app.app.active, Some(0));
        assert_eq!(
            app.app.repos[0].path,
            PathBuf::from("/fake/repo-1"),
            "the tab that took its place"
        );
    }

    #[test]
    fn closing_the_last_tab_falls_back_to_the_one_before_it() {
        let mut app = app_with_tabs(3);

        let _ = app.update(Message::CloseRepository(2));

        assert_eq!(app.app.active, Some(1));
    }

    #[test]
    fn every_open_repository_is_watched_and_nothing_else_runs() {
        // Signed out, so there is nothing to poll, and no divider is held.
        let app = app_with_tabs(2);

        let watched: Vec<PathBuf> = app
            .running()
            .into_iter()
            .map(|running| match running {
                Running::Watch(target) => target.workdir,
                other => panic!("nothing asked for {other:?}"),
            })
            .collect();

        let open: Vec<PathBuf> = app.app.repos.iter().map(|r| r.path.clone()).collect();
        assert_eq!(watched, open);
    }

    #[test]
    fn closing_the_only_tab_goes_back_to_the_welcome_screen() {
        let mut app = app_with_tabs(1);

        let _ = app.update(Message::CloseRepository(0));

        assert_eq!(app.app.active, None);
    }

    #[test]
    fn the_number_keys_switch_tabs_and_stop_at_the_last() {
        let two = KeyContext {
            open_repos: 3,
            ..KeyContext::default()
        };
        let digit = |d: &str| keyboard::Key::Character(d.into());
        let command = keyboard::Modifiers::COMMAND;

        assert!(matches!(
            shortcut(&digit("2"), command, two),
            Message::RepositorySelected(1)
        ));
        // Past the last tab does nothing rather than clamping: `4` and `3` are
        // adjacent keys, and landing somewhere unintended is worse.
        assert!(matches!(
            shortcut(&digit("4"), command, two),
            Message::ToastDismissed(_)
        ));
    }

    #[test]
    fn opening_a_repository_switches_screens_and_shows_the_working_directory() {
        let app = app_with(10);

        assert_eq!(app.app.active, Some(0));

        let repo = app.app.active_repo().unwrap();
        assert_eq!(repo.graph.commits.len(), 10);
        assert!(matches!(repo.selection, Some(Selection::WorkingDirectory)));
    }

    #[test]
    fn a_failure_to_open_raises_a_toast_and_stays_on_the_welcome_screen() {
        let mut app = Hidegit::default();
        let _ = app.update(Message::RepositoryOpened(Box::new(Err(UiError::new(
            "/tmp is not a Git repository",
            "",
        )))));

        assert_eq!(app.app.active, None);
        assert_eq!(app.app.toasts.len(), 1);
        assert!(app.app.toasts[0].summary.contains("not a Git repository"));
    }

    #[test]
    fn arrow_keys_move_the_selection_and_stop_at_the_ends() {
        let mut app = app_with(5);

        let _ = app.update(Message::Repo(0, RepoMessage::SelectionMoved(2)));
        assert_eq!(app.app.active_repo().unwrap().graph.selected, 2);

        let _ = app.update(Message::Repo(0, RepoMessage::SelectionMoved(-99)));
        assert_eq!(app.app.active_repo().unwrap().graph.selected, 0);

        let _ = app.update(Message::Repo(0, RepoMessage::SelectionMoved(99)));
        assert_eq!(
            app.app.active_repo().unwrap().graph.selected,
            4,
            "the selection stops at the last row rather than running off the end"
        );
    }

    #[test]
    fn scrolling_cannot_leave_the_loaded_history() {
        let mut app = app_with(100);
        let _ = app.update(Message::Repo(0, RepoMessage::ViewportChanged(20)));

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolled(-10_000.0)));
        assert_eq!(app.app.active_repo().unwrap().graph.scroll, 0.0);

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolled(1_000_000.0)));
        assert_eq!(
            app.app.active_repo().unwrap().graph.scroll,
            80.0,
            "the last screenful stays on screen"
        );
    }

    #[test]
    fn a_page_that_does_not_go_on_from_the_one_before_is_not_taken() {
        let all = commits(30);
        let ids = |commits: &[Commit]| commits.iter().map(|one| one.id).collect::<Vec<_>>();
        let backend = FakeBackend::new().with_commits(all[1..].to_vec());
        let page = page_after(&backend, 10, Some(all[10].id), 29, 7).unwrap();
        assert_eq!(ids(&page.commits), ids(&all[11..]));
        assert_eq!((page.reading, page.more, page.is_other), (7, false, false));

        // Another commit is on top of them now.
        let backend = FakeBackend::new().with_commits(all.clone());
        let page = page_after(&backend, 10, Some(all[10].id), 29, 0).unwrap();
        assert!(page.is_other && page.commits.is_empty());

        let mut app = app_with(30);
        app.app.repos[0].graph.loading_more = true;
        let loaded = RepoMessage::CommitsLoaded(Box::new(Ok(page)));
        let again = drive::update_and_drive(&mut app, Message::Repo(0, loaded));
        let changed = |one: &Message| {
            matches!(
                one,
                Message::Repo(0, RepoMessage::RepositoryChanged(Change::Repository))
            )
        };
        assert!(again.iter().any(changed));
        let graph = &app.app.repos[0].graph;
        assert_eq!((graph.commits.len(), graph.is_cut_short), (30, true));
    }

    #[test]
    fn a_new_page_of_history_does_not_move_the_users_place() {
        let mut app = app_with(50);
        let _ = app.update(Message::Repo(0, RepoMessage::ViewportChanged(10)));
        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolled(20.0)));

        let anchor = app.app.active_repo().unwrap().graph.anchor().unwrap();

        let more = commits(50);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::CommitsLoaded(Box::new(Ok(Page {
                reading: 0,
                commits: more,
                more: false,
                is_other: false,
            }))),
        ));

        assert_eq!(
            app.app.active_repo().unwrap().graph.anchor(),
            Some(anchor),
            "scroll is anchored to a commit id, not to a row index"
        );
    }

    #[test]
    fn a_stale_detail_result_does_not_replace_a_newer_selection() {
        let mut app = app_with(5);
        let history = commits(5);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::Commit(history[3].id)),
        ));

        // A result for a commit the user has already moved away from.
        let stale = CommitLoad {
            id: history[0].id,
            detail: hidegit_core::model::CommitDetail {
                commit: history[0].clone(),
                changes: Vec::new(),
                stats: Default::default(),
            },
            diff: Default::default(),
        };
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DetailLoaded(Box::new(Ok(stale))),
        ));

        assert!(
            matches!(app.app.active_repo().unwrap().detail, DetailPane::Loading),
            "the pane still waits for the selection the user actually made"
        );
    }

    #[test]
    fn selecting_the_working_directory_loads_it_rather_than_showing_nothing() {
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));

        assert!(
            matches!(app.app.active_repo().unwrap().detail, DetailPane::Loading),
            "the pane says it is working rather than pretending the tree is clean"
        );
    }

    #[test]
    fn a_loaded_status_fills_the_staging_view_and_the_sidebar_badge() {
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
                status: dirty(),
                staged: Diff::default(),
                unstaged: Diff::default(),
                ..StatusLoad::default()
            }))),
        ));

        let repo = app.app.active_repo().unwrap();
        assert_eq!(repo.status.change_count(), 3);
        assert!(matches!(
            repo.detail,
            DetailPane::WorkingDirectory {
                selected: Some(_),
                ..
            }
        ));
    }

    /// The first new file was shown, below a banner that said to resolve the conflict.
    #[test]
    fn a_repository_in_the_middle_of_a_merge_opens_at_its_conflict() {
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        let mut status = crate::fixtures::conflicted();
        status.untracked = vec![PathBuf::from("brand-new.txt")];
        let read = |status: &WorktreeStatus| {
            let load = StatusLoad {
                status: status.clone(),
                staged: Diff::default(),
                unstaged: Diff::default(),
                ..StatusLoad::default()
            };
            Message::Repo(0, RepoMessage::StatusLoaded(Box::new(Ok(load))))
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let sent = |task: Task<Message>| match task.into_stream() {
            Some(stream) => runtime.block_on(stream.collect::<Vec<_>>()).len(),
            None => 0,
        };
        assert_eq!(
            sent(app.update(read(&status))),
            1,
            "it asks for the resolver"
        );
        let open = Some((Section::Conflicted, PathBuf::from("shared.txt")));
        assert_eq!(open_file(&app), open);
        assert_eq!(
            sent(app.update(read(&status))),
            0,
            "once, and not at every read"
        );
        assert_eq!(open_file(&app), open);
    }

    #[test]
    fn a_status_that_arrives_after_the_user_moved_on_does_not_replace_the_commit() {
        // The same guard the commit detail has, in the other direction: the
        // status is slower than a click on the graph.
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));

        let id = app.app.active_repo().unwrap().graph.commits[1].id;
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::Commit(id)),
        ));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
                status: dirty(),
                staged: Diff::default(),
                unstaged: Diff::default(),
                ..StatusLoad::default()
            }))),
        ));

        let repo = app.app.active_repo().unwrap();
        assert!(
            !matches!(repo.detail, DetailPane::WorkingDirectory { .. }),
            "the pane belongs to the commit the user selected since"
        );
        assert_eq!(
            repo.status.change_count(),
            3,
            "the status itself is still worth keeping — the sidebar badge uses it"
        );
    }

    /// Opens the staging view with `dirty()` loaded and a row selected.
    fn staging(section: crate::state::Section, index: usize) -> Hidegit {
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
                status: dirty(),
                staged: Diff::default(),
                unstaged: Diff::default(),
                ..StatusLoad::default()
            }))),
        ));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StagingRowSelected(crate::state::StagingRow { section, index }),
        ));
        app
    }

    #[test]
    fn space_asks_about_focus_rather_than_staging_outright() {
        // Focus is known only to the field that has it, and `editing` only turns
        // true once a key has arrived, so a click into the message field
        // followed by `Space` would otherwise stage a file.
        let space = keyboard::Key::Named(keyboard::key::Named::Space);
        assert!(matches!(
            shortcut(
                &space,
                keyboard::Modifiers::default(),
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::StageToggleRequested)
        ));
    }

    /// An app on a `FakeBackend` the test keeps a handle to, so it can ask what
    /// the backend was actually asked to do.
    fn app_on_fake(fake: &Arc<FakeBackend>) -> Hidegit {
        let mut app = Hidegit::default();
        let mut opened = opened(3);
        opened.backend = Arc::clone(fake) as Arc<dyn GitBackend>;
        let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));
        app
    }

    #[test]
    fn saving_a_file_does_not_reread_the_whole_history() {
        // `invalidate` drops the memoised topological order, and rebuilding it
        // is benchmarked at about a second against 100,000 commits. Paying that
        // on every editor save pins a core continuously while somebody types —
        // and a file save cannot have moved a ref, so it buys nothing.
        let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
        let mut app = app_on_fake(&fake);
        let before = fake.invalidations();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::RepositoryChanged(Change::Worktree),
        ));

        assert_eq!(
            fake.invalidations(),
            before,
            "a worktree change threw away the memoised walk"
        );
    }

    /// Every result came back by the place in the list, which the next one has as soon
    /// as a repository is closed.
    #[test]
    fn what_was_read_of_a_closed_repository_is_not_shown_in_its_neighbour() {
        let of = |count| Arc::new(FakeBackend::new().with_commits(commits(count)));
        let (closed, stays) = (of(3), of(5));
        let mut app = app_on_fake(&closed);
        let mut other = app_on_fake(&stays);
        let mut neighbour = other.app.repos.remove(0);
        neighbour.graph.total = 5;
        app.app.repos.push(OpenRepo {
            serial: 99,
            ..neighbour
        });
        let first = app.app.repos[0].serial;

        let refreshed = |fake: &FakeBackend| Box::new(reread(fake, true).map_err(UiError::from));
        let _ = app.update(Message::CloseRepository(0));
        let late = Message::Repo(0, RepoMessage::Refreshed(refreshed(&closed)));
        let _ = app.update(Message::Begun(first, Box::new(late)));
        assert_eq!(app.app.repos[0].graph.total, 5);

        // And its own finds it, though it moved.
        let own = Message::Repo(1, RepoMessage::Refreshed(refreshed(&closed)));
        let _ = app.update(Message::Begun(99, Box::new(own)));
        assert_eq!(app.app.repos[0].graph.total, 3);
    }

    #[test]
    fn changes_during_a_refresh_ask_for_one_more_and_not_for_one_each() {
        let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
        let mut app = app_on_fake(&fake);
        let changed = || Message::Repo(0, RepoMessage::RepositoryChanged(Change::Repository));
        assert!(app.update(changed()).into_stream().is_some());
        for _ in 0..3 {
            assert!(app.update(changed()).into_stream().is_none());
        }
        let result = Box::new(reread(fake.as_ref(), true).map_err(UiError::from));
        let _ = app.update(Message::Repo(0, RepoMessage::Refreshed(result)));
        // The one more, and then it rests.
        assert!(app.update(changed()).into_stream().is_some());
        assert!(!app.app.repos[0].rereading.end());
    }

    #[test]
    fn a_ref_moving_underneath_still_rereads_everything() {
        // The other half, and the reason this cannot simply be made cheaper for
        // everything: a commit made in a terminal *does* move history, and a
        // graph that kept its memo would go on showing the commit before it.
        let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
        let mut app = app_on_fake(&fake);
        let before = fake.invalidations();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::RepositoryChanged(Change::Repository),
        ));

        assert_eq!(
            fake.invalidations(),
            before + 1,
            "a repository change has to drop the memoised walk"
        );
    }

    #[test]
    fn space_stages_only_when_nothing_holds_focus() {
        // The safety-critical half: `false` means a field has focus, and the key
        // belongs to it. Staging then would put a file in the index in the
        // middle of a sentence.
        let fake = Arc::new(FakeBackend::new().with_commits(commits(3)));
        let mut app = Hidegit::default();
        let mut opened = opened(3);
        opened.backend = Arc::clone(&fake) as Arc<dyn GitBackend>;
        opened.status = dirty();
        let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StagingRowSelected(crate::state::StagingRow {
                section: Section::Unstaged,
                index: 0,
            }),
        ));

        let _ = app.update(Message::Repo(0, RepoMessage::StageToggleResolved(false)));
        assert!(
            fake.writes().is_empty(),
            "a focused field owns the key, so nothing is staged"
        );
    }

    #[test]
    fn space_does_not_mark_a_conflict_resolved() {
        // Staging one tells Git it is settled, with its markers still in it.
        let (mut app, sent) = (app_staging(), RepoMessage::StageToggleResolved(true));
        app.app.repos[0].status.staged = vec![change("staged.rs", ChangeStatus::Modified)];
        let row = |section| crate::state::StagingRow { section, index: 0 };
        let stages = |app: &mut Hidegit, section| {
            if let DetailPane::WorkingDirectory { selected, .. } = &mut app.app.repos[0].detail {
                *selected = Some(row(section));
            }
            let sent = tests::drive::update_and_drive(app, Message::Repo(0, sent.clone()));
            sent.iter()
                .any(|m| matches!(m, Message::Repo(_, RepoMessage::TicksWritten(_))))
        };
        assert!(stages(&mut app, Section::Unstaged));
        assert!(!stages(&mut app, Section::Conflicted));
    }

    #[test]
    fn the_commit_and_push_shortcut_is_checked_before_the_plain_one() {
        // Both are `Cmd`+`Enter`; without the shifted arm first the plain one
        // would swallow it and the push would never happen.
        let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
        let command_shift = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;

        assert!(matches!(
            shortcut(
                &enter,
                command_shift,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::CommitAndPushRequested)
        ));
        assert!(matches!(
            shortcut(
                &enter,
                keyboard::Modifiers::COMMAND,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::CommitRequested)
        ));
    }

    /// The next commit was pushed too, which nobody had asked for by then.
    #[test]
    fn a_commit_that_never_started_leaves_no_push_for_the_next_one() {
        let mut app = app_with(3);
        let wants_push = |app: &Hidegit| app.app.repos[0].draft.push_after_commit;
        let _ = app.update(Message::Repo(0, RepoMessage::CommitAndPushRequested));
        assert!(!wants_push(&app), "there is no message to commit with");

        app.app.repos[0].draft.subject = "fix".into();
        app.app.repos[0].draft.push_after_commit = true;
        let _ = app.update(Message::Repo(0, RepoMessage::CommitRequested));
        assert!(!wants_push(&app));
    }

    #[test]
    fn a_failed_commit_abandons_the_push_that_was_asked_for() {
        // Pushing a commit that was never made is not what was asked for.
        let mut app = app_with(3);
        app.app.repos[0].draft.subject = "fix".into();
        let _ = app.update(Message::Repo(0, RepoMessage::CommitAndPushRequested));
        assert!(app.app.active_repo().unwrap().draft.push_after_commit);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Committed(Box::new(Err(UiError::new("a hook refused it", "")))),
        ));

        assert!(!app.app.active_repo().unwrap().draft.push_after_commit);
    }

    /// Commits "one" and lets the refresh find it at `HEAD`.
    fn app_that_committed() -> Hidegit {
        let mut app = app_with(3);
        let id = ObjectId::from_hex(&"a".repeat(40)).unwrap();
        app.app.repos[0].draft = Draft {
            subject: "one".to_owned(),
            body: "why".to_owned(),
            sign_off: true,
            ..Draft::default()
        };
        let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));
        if let Head::Branch { target, .. } = &mut app.app.repos[0].head {
            *target = id;
        }
        app
    }

    #[test]
    fn undoing_a_commit_puts_its_message_back() {
        let mut app = app_that_committed();
        assert!(app.app.repos[0].draft.subject.is_empty());
        assert!(app.app.repos[0].undoable().is_some());

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::CommitUndone(Box::new(Ok(()))),
        ));
        let repo = &app.app.repos[0];
        assert_eq!(repo.draft.subject, "one");
        assert_eq!(repo.draft.body, "why");
        assert!(repo.draft.sign_off);
        assert!(repo.undoable().is_none(), "it is gone");
    }

    #[test]
    fn undoing_a_commit_keeps_a_message_begun_since() {
        let mut app = app_that_committed();
        app.app.repos[0].draft.subject = "two".to_owned();
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::CommitUndone(Box::new(Ok(()))),
        ));
        assert_eq!(app.app.repos[0].draft.subject, "two");
    }

    #[test]
    fn a_commit_that_left_or_was_built_on_is_not_offered_for_undoing() {
        let id = ObjectId::from_hex(&"a".repeat(40)).unwrap();

        let mut app = app_that_committed();
        app.app.repos[0].refs.remotes.push(hidegit_core::Branch {
            name: RefName {
                full: "refs/remotes/origin/main".to_owned(),
                short: "origin/main".to_owned(),
                kind: hidegit_core::RefKind::RemoteBranch,
            },
            target: id,
            upstream: None,
            push: Default::default(),
        });
        assert!(app.app.repos[0].undoable().is_none(), "pushed");

        let mut app = app_that_committed();
        if let Head::Branch { target, .. } = &mut app.app.repos[0].head {
            *target = ObjectId::from_hex(&"b".repeat(40)).unwrap();
        }
        assert!(app.app.repos[0].undoable().is_none(), "no longer the last");

        let mut app = app_with(3);
        app.app.repos[0].draft.amend = true;
        let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));
        assert!(app.app.repos[0].last_commit.is_none(), "an amend");
    }

    #[test]
    fn the_bracket_keys_step_between_conflicts() {
        let command = keyboard::Modifiers::COMMAND;
        let close = keyboard::Key::Character("]".into());
        let open = keyboard::Key::Character("[".into());

        assert!(matches!(
            shortcut(
                &close,
                command,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::ConflictStepped(1))
        ));
        assert!(matches!(
            shortcut(
                &open,
                command,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::ConflictStepped(-1))
        ));
    }

    #[test]
    fn a_focused_text_field_swallows_the_bare_letter_shortcuts() {
        // Presses arrive from the whole window and `j`/`k` are bound unmodified, so
        // without this, typing a commit message steps through hunks.
        let j = keyboard::Key::Character("j".into());
        let space = keyboard::Key::Named(keyboard::key::Named::Space);
        let mods = keyboard::Modifiers::default();

        assert!(matches!(
            shortcut(
                &j,
                mods,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::HunkStepped(1))
        ));
        assert!(matches!(
            shortcut(
                &j,
                mods,
                KeyContext {
                    active: Some(0),
                    editing: true,
                    ..KeyContext::default()
                }
            ),
            Message::ToastDismissed(_)
        ));

        // `Space` is bound now, but it *asks* rather than acting: the `editing`
        // guard above is not enough for it, because a click into a field
        // followed by `Space` arrives before any keystroke has set the flag.
        // The answer comes back as `StageToggleResolved`.
        assert!(matches!(
            shortcut(
                &space,
                mods,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::StageToggleRequested)
        ));
        // And while the flag *is* set, it never even asks.
        assert!(matches!(
            shortcut(
                &space,
                mods,
                KeyContext {
                    active: Some(0),
                    editing: true,
                    ..KeyContext::default()
                }
            ),
            Message::ToastDismissed(_)
        ));
    }

    #[test]
    fn a_command_shortcut_still_works_while_typing() {
        // `Cmd+Enter` has to commit from inside the message field, which is
        // where the user's hands already are.
        let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
        let command = keyboard::Modifiers::COMMAND;

        assert!(matches!(
            shortcut(
                &enter,
                command,
                KeyContext {
                    active: Some(0),
                    editing: true,
                    ..KeyContext::default()
                }
            ),
            Message::Repo(0, RepoMessage::CommitRequested)
        ));
    }

    #[test]
    fn a_draft_becomes_the_message_git_stores() {
        let mut draft = Draft {
            subject: "  The subject  ".into(),
            body: "  The body.  ".into(),
            ..Draft::default()
        };
        assert_eq!(draft.message(), "The subject\n\nThe body.\n");

        draft.body = String::new();
        assert_eq!(
            draft.message(),
            "The subject",
            "no trailing blank line when there is no body"
        );
    }

    #[test]
    fn committing_needs_a_subject_and_a_repository_that_is_not_mid_operation() {
        let mut app = app_with(3);

        // No subject yet.
        let _ = app.update(Message::Repo(0, RepoMessage::CommitRequested));
        assert!(app.app.toasts.is_empty(), "nothing was attempted");

        app.app.repos[0].draft.subject = "Subject".into();
        app.app.repos[0].state = RepoState::Rebasing;
        let _ = app.update(Message::Repo(0, RepoMessage::CommitRequested));
        assert!(
            app.app.toasts.is_empty(),
            "a repository mid-rebase does not offer to commit"
        );
    }

    #[test]
    fn a_failed_commit_keeps_the_message_the_user_wrote() {
        // A rejected hook must not cost them the text.
        let mut app = app_with(3);
        app.app.repos[0].draft.subject = "Subject".into();
        app.app.repos[0].draft.body = "Body".into();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Committed(Box::new(Err(UiError::new(
                "the pre-commit hook failed",
                "",
            )))),
        ));

        let draft = &app.app.active_repo().unwrap().draft;
        assert_eq!(draft.subject, "Subject");
        assert_eq!(draft.body, "Body");
        assert_eq!(app.app.toasts.len(), 1);
    }

    #[test]
    fn a_successful_commit_clears_the_draft() {
        let mut app = app_with(3);
        app.app.repos[0].draft.subject = "Subject".into();
        app.app.repos[0].draft.amend = true;

        let id = ObjectId::from_hex(&format!("{:040x}", 7)).unwrap();
        let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));

        let draft = &app.app.active_repo().unwrap().draft;
        assert!(draft.subject.is_empty());
        assert!(!draft.amend, "and stops amending");
    }

    #[test]
    fn a_pasted_message_folds_its_extra_lines_into_the_body() {
        // Newlines are how a subject stops being a subject.
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::SubjectChanged("Subject line\nand the rest".into()),
        ));

        let draft = &app.app.active_repo().unwrap().draft;
        assert_eq!(draft.subject, "Subject line");
        assert_eq!(draft.body, "and the rest");
    }

    #[test]
    fn picked_lines_are_kept_until_they_are_let_go() {
        let mut app = staging(crate::state::Section::Unstaged, 0);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::LinesPicked(vec![(0, 2)], true),
        ));
        let DetailPane::WorkingDirectory { lines, .. } = &app.app.active_repo().unwrap().detail
        else {
            panic!("the staging view is open");
        };
        assert!(lines.contains(&(0, 2)));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::LinesPicked(vec![(0, 2)], false),
        ));
        let DetailPane::WorkingDirectory { lines, .. } = &app.app.active_repo().unwrap().detail
        else {
            panic!("the staging view is open");
        };
        assert!(lines.is_empty());
    }

    /// It showed the files of the commit again until the next one, ticked.
    #[test]
    fn a_status_begun_before_a_commit_does_not_end_it() {
        let lines = [(LineKind::Added, "x")];
        let both = || vec![edited("a.rs", &lines), edited("b.rs", &lines)];
        let id = ObjectId::from_hex(&"a".repeat(40)).unwrap();
        let mut app = app_with(3);
        let _ = app.update(status_of(vec![], both()));
        let out = RepoMessage::Ticked(vec!["b.rs".into()], false);
        let _ = app.update(Message::Repo(0, out));
        app.app.repos[0].draft.subject = "one".to_owned();
        let _ = app.update(Message::Repo(0, RepoMessage::CommitAllRequested));

        let saved = RepoMessage::RepositoryChanged(Change::Worktree);
        let _ = app.update(Message::Repo(0, saved));
        let _ = app.update(Message::Repo(0, RepoMessage::Committed(Box::new(Ok(id)))));
        let _ = app.update(status_of(vec![], both()));
        assert!(
            app.app.repos[0].ticks.is_committing(),
            "that was the old one"
        );

        let _ = app.update(status_of(vec![], vec![edited("b.rs", &lines)]));
        let repo = &app.app.repos[0];
        assert!(!repo.ticks.is_committing());
        assert!(repo.ticked().is_empty(), "b.rs was left out, and still is");
    }

    /// A one-hunk edit of `path`, with `lines` of `(kind, text)`.
    fn edited(path: &str, lines: &[(LineKind, &str)]) -> FileDiff {
        let count = |skip| lines.iter().filter(|(kind, _)| *kind != skip).count() as u32;
        FileDiff {
            modes: Default::default(),
            path: path.into(),
            status: ChangeStatus::Modified,
            content: FileDiffContent::Text {
                hunks: vec![Hunk {
                    old_start: 1,
                    old_lines: count(LineKind::Added),
                    new_start: 1,
                    new_lines: count(LineKind::Removed),
                    header: String::new(),
                    lines: lines
                        .iter()
                        .map(|(kind, text)| DiffLine {
                            kind: *kind,
                            old_lineno: None,
                            new_lineno: None,
                            text: (*text).to_owned(),
                            bytes: None,
                            no_newline: false,
                        })
                        .collect(),
                }],
            },
        }
    }

    /// A status in which every file is edited, `staged` or not.
    fn status_of(staged: Vec<FileDiff>, unstaged: Vec<FileDiff>) -> Message {
        let changes = |files: &[FileDiff]| {
            files
                .iter()
                .map(|file| change(&file.path.to_string_lossy(), file.status.clone()))
                .collect()
        };
        let load = StatusLoad {
            status: WorktreeStatus {
                nested: Vec::new(),
                staged: changes(&staged),
                unstaged: changes(&unstaged),
                ..WorktreeStatus::default()
            },
            staged: Diff {
                files: staged,
                ..Diff::default()
            },
            unstaged: Diff {
                files: unstaged,
                ..Diff::default()
            },
            ..StatusLoad::default()
        };
        Message::Repo(0, RepoMessage::StatusLoaded(Box::new(Ok(load))))
    }

    fn open_file(app: &Hidegit) -> Option<(Section, PathBuf)> {
        selected_path(app.app.active_repo().unwrap())
    }

    /// A diff that hides changes of whitespace is there to be read.
    #[test]
    fn no_hunk_is_taken_from_a_diff_that_leaves_something_out() {
        use LineKind::{Added, Removed};
        let mut file = edited("a.rs", &[(Removed, "a"), (Added, "b")]);
        file.content = FileDiffContent::Abridged {
            hunks: file.content.hunks().to_vec(),
            before: Default::default(),
        };
        for asked in [
            RepoMessage::HunkStageRequested(0),
            RepoMessage::HunkDiscardRequested(0),
        ] {
            let mut app = app_with(1);
            let of = RepoMessage::Selected(Selection::WorkingDirectory);
            let _ = app.update(Message::Repo(0, of));
            let _ = app.update(status_of(vec![], vec![file.clone()]));
            let _ = app.update(Message::Repo(0, asked));
            assert!(app.app.confirming.is_none());
            let said = &app.app.toasts[0].summary;
            assert!(said.contains("leaves out changes of whitespace"), "{said}");
        }
    }

    #[test]
    fn the_open_file_is_remembered_by_name_when_the_lists_move() {
        use LineKind::{Added, Removed};
        let lines = [(Removed, "a"), (Added, "b")];
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        let _ = app.update(status_of(
            vec![],
            vec![edited("a.rs", &lines), edited("b.rs", &lines)],
        ));
        assert_eq!(
            open_file(&app),
            Some((Section::Unstaged, "a.rs".into())),
            "the first file opens by itself"
        );

        // `a.rs` is staged whole. What was the first row is now `b.rs`, and the
        // next button pressed would have acted on it.
        let _ = app.update(status_of(
            vec![edited("a.rs", &lines)],
            vec![edited("b.rs", &lines)],
        ));
        assert_eq!(open_file(&app), Some((Section::Staged, "a.rs".into())));

        // Committed, so there is no such file any more.
        let _ = app.update(status_of(vec![], vec![edited("b.rs", &lines)]));
        assert_eq!(open_file(&app), Some((Section::Unstaged, "b.rs".into())));
    }

    #[test]
    fn picked_lines_survive_a_refresh_that_changed_nothing_about_the_file() {
        use LineKind::{Added, Removed};
        let lines = [(Removed, "a"), (Added, "b")];
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        // Something is staged, or a tick would be for the commit.
        let staged = || vec![edited("staged.rs", &lines)];
        let _ = app.update(status_of(staged(), vec![edited("b.rs", &lines)]));
        let open = crate::state::StagingRow {
            section: Section::Unstaged,
            index: 0,
        };
        let _ = app.update(Message::Repo(0, RepoMessage::StagingRowSelected(open)));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::LinesPicked(vec![(0, 0), (0, 1)], true),
        ));
        let picked = |app: &Hidegit| match &app.app.active_repo().unwrap().detail {
            DetailPane::WorkingDirectory { lines, .. } => lines.len(),
            _ => panic!("the working directory is open"),
        };

        // Another file was saved, and sorts before this one.
        let _ = app.update(status_of(
            staged(),
            vec![edited("a.rs", &lines), edited("b.rs", &lines)],
        ));
        assert_eq!(open_file(&app).unwrap().1, PathBuf::from("b.rs"));
        assert_eq!(picked(&app), 2);

        // This one was, so the places mean something else.
        let _ = app.update(status_of(
            staged(),
            vec![edited("b.rs", &[(Added, "new"), (Added, "b")])],
        ));
        assert_eq!(picked(&app), 0);
    }

    #[test]
    fn discarding_a_hunk_asks_first_and_says_how_much_goes() {
        use LineKind::{Added, Context, Removed};
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        // A line that starts with dashes of its own is still one line.
        let lines = [
            (Context, "x"),
            (Removed, "-- old"),
            (Added, "new"),
            (Added, ""),
        ];
        let _ = app.update(status_of(vec![], vec![edited("b.rs", &lines)]));
        let _ = app.update(Message::Repo(0, RepoMessage::HunkDiscardRequested(0)));

        let asked = app.app.confirming.take().expect("nothing was asked");
        assert!(
            asked.body.contains("3 changed lines in b.rs"),
            "{}",
            asked.body
        );
        let Message::Repo(0, RepoMessage::PatchDiscardConfirmed(patch)) = *asked.action else {
            panic!("the dialog does something else");
        };
        assert!(patch.reverse);
        let text = String::from_utf8(patch.text).unwrap();
        assert!(text.contains("--- old\n+new\n+\n"), "{text}");
    }

    #[test]
    fn what_is_staged_cannot_be_discarded() {
        let lines = [(LineKind::Added, "b")];
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        let _ = app.update(status_of(vec![edited("b.rs", &lines)], vec![]));
        let _ = app.update(Message::Repo(0, RepoMessage::HunkDiscardRequested(0)));
        assert!(app.app.confirming.is_none());
    }

    #[test]
    fn opening_a_different_file_drops_the_line_selection() {
        // The indices meant something about the previous file's diff. Carrying
        // them over would stage whatever happened to sit at those positions.
        let mut app = staging(crate::state::Section::Unstaged, 0);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::LinesPicked(vec![(0, 1)], true),
        ));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StagingRowSelected(crate::state::StagingRow {
                section: crate::state::Section::Staged,
                index: 0,
            }),
        ));

        let DetailPane::WorkingDirectory { lines, .. } = &app.app.active_repo().unwrap().detail
        else {
            panic!("the staging view is open");
        };
        assert!(lines.is_empty());
    }

    #[test]
    fn a_refresh_keeps_the_open_file_but_drops_the_line_selection() {
        // Staging one hunk of a file should leave you looking at the rest of
        // it, not back at the list — but the line indices describe a diff that
        // no longer exists.
        let mut app = staging(crate::state::Section::Unstaged, 0);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::LinesPicked(vec![(0, 1)], true),
        ));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
                status: dirty(),
                staged: Diff::default(),
                unstaged: Diff::default(),
                ..StatusLoad::default()
            }))),
        ));

        let DetailPane::WorkingDirectory {
            selected, lines, ..
        } = &app.app.active_repo().unwrap().detail
        else {
            panic!("the staging view is open");
        };
        assert_eq!(
            *selected,
            Some(crate::state::StagingRow {
                section: crate::state::Section::Unstaged,
                index: 0
            }),
            "the file the user was working through stayed open"
        );
        assert!(lines.is_empty(), "but its line selection did not");
    }

    #[test]
    fn staging_a_hunk_of_a_file_with_no_diff_loaded_does_nothing() {
        // `dirty()` carries no diffs, so there is no patch to build. The guard
        // matters because an empty patch is an error to `git apply`, not a
        // no-op.
        let mut app = staging(crate::state::Section::Unstaged, 0);
        let _ = app.update(Message::Repo(0, RepoMessage::HunkStageRequested(0)));

        assert!(
            app.app.toasts.is_empty(),
            "and it does not report a failure"
        );
    }

    #[test]
    fn a_refresh_updates_the_repository_rather_than_opening_a_second_one() {
        // The bug this guards: `RepositoryChanged` used to reopen, and opening
        // pushes a new entry. Every write appended a copy of the repository and
        // reset the user's place — and the filesystem watcher will fire this on
        // every file save.
        // More commits than the viewport is tall, or the scroll position
        // clamps to zero and there is nothing to preserve.
        let mut app = app_with(100);
        let anchor = app.app.active_repo().unwrap().graph.commits[50].id;
        app.app.repos[0].graph.scroll = 50.0;
        app.app.repos[0].graph.selected = 50;

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(Refreshed {
                head: opened(100).head,
                refs: Refs::default(),
                state: RepoState::Clean,
                status: Some(dirty()),
                stashes: Vec::new(),
                remotes: Vec::new(),
                submodules: Vec::new(),
                worktrees: Vec::new(),
                areas: Vec::new(),
                total: 100,
                first_page: commits(100),
            }))),
        ));

        assert_eq!(app.app.repos.len(), 1, "one repository, not two");
        let repo = app.app.active_repo().unwrap();
        assert_eq!(
            repo.graph.commits[repo.graph.first_visible()].id,
            anchor,
            "the viewport stayed where the user left it"
        );
        assert_eq!(repo.graph.selected, 50, "and so did the selection");
        assert_eq!(repo.status.change_count(), 3, "the new status was applied");
    }

    #[test]
    fn a_refresh_keeps_the_users_place_even_when_a_commit_arrived_at_head() {
        // Row indices all shift by one; the anchor is a commit id for exactly
        // this reason.
        let mut app = app_with(100);
        let anchor = app.app.active_repo().unwrap().graph.commits[50].id;
        app.app.repos[0].graph.scroll = 50.0;

        // A history one longer, with the same commits pushed down by a new one.
        let mut grown = vec![Commit {
            id: ObjectId::from_hex(&format!("{:040x}", 999)).unwrap(),
            parents: vec![commits(100)[0].id],
            summary: "brand new".into(),
            body: None,
            author: commits(1)[0].author.clone(),
            committer: commits(1)[0].committer.clone(),
            time: OffsetDateTime::UNIX_EPOCH,
            refs: Vec::new(),
        }];
        grown.extend(commits(100));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(Refreshed {
                head: opened(100).head,
                refs: Refs::default(),
                state: RepoState::Clean,
                status: Some(WorktreeStatus::default()),
                stashes: Vec::new(),
                remotes: Vec::new(),
                submodules: Vec::new(),
                worktrees: Vec::new(),
                areas: Vec::new(),
                total: 101,
                first_page: grown,
            }))),
        ));

        let repo = app.app.active_repo().unwrap();
        assert_eq!(
            repo.graph.commits[repo.graph.first_visible()].id,
            anchor,
            "the same commit is at the top, one row further down than before"
        );
        assert_eq!(repo.graph.first_visible(), 51);
    }

    #[test]
    fn discarding_asks_before_it_acts_and_names_what_is_lost() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DiscardRequested(vec![PathBuf::from("changed.txt")]),
        ));

        let confirmation = app
            .app
            .confirming
            .as_ref()
            .expect("discarding raises a confirmation rather than acting");
        assert!(
            confirmation.body.contains("changed.txt"),
            "it names the file: {}",
            confirmation.body
        );
        assert!(confirmation.body.contains("cannot be undone"));
        assert_eq!(
            confirmation.confirm_label, "Discard",
            "the button says what it does, not OK"
        );
    }

    /// Git has no copy of a new file, and the question said only that its changes
    /// would be lost.
    #[test]
    fn a_new_file_is_said_to_be_deleted_and_not_only_changed() {
        let changed = |path: &str| hidegit_core::model::FileChange {
            path: path.into(),
            status: ChangeStatus::Modified,
        };
        let asked = |paths: &[&str]| {
            let mut app = app_with(1);
            let status = &mut app.app.repos[0].status;
            status.untracked = vec!["new.txt".into(), "other.txt".into(), "folder/".into()];
            status.unstaged = vec![changed("changed.txt"), changed("too.txt")];
            let paths = paths.iter().map(PathBuf::from).collect();
            let _ = app.update(Message::Repo(0, RepoMessage::DiscardRequested(paths)));
            let asked = app.app.confirming.take().expect("a question");
            (asked.title, asked.body, asked.confirm_label)
        };

        let (title, body, button) = asked(&["new.txt"]);
        assert_eq!((&*title, &*button), ("Delete for good?", "Delete"));
        assert_eq!(
            body,
            "The new file new.txt will be deleted, and Git cannot bring it back."
        );
        let (_, body, button) = asked(&["folder/"]);
        assert!(body.contains("new folder folder/ will be deleted with all that is in it"));
        assert_eq!(button, "Delete");
        let (_, body, button) = asked(&["new.txt", "other.txt"]);
        assert!(body.starts_with("2 new files will be deleted"), "{body}");
        assert!(body.ends_with("new.txt\nother.txt"), "{body}");
        assert_eq!(button, "Delete");
        let (_, body, _) = asked(&["new.txt", "folder/"]);
        assert!(body.starts_with("2 new files and folders will"), "{body}");

        let all = ["changed.txt", "new.txt", "other.txt", "too.txt"];
        let (title, body, button) = asked(&all);
        let (new, old) = body.split_once("\n\nChanges to 2 files").expect(&body);
        assert!(new.starts_with("2 new files") && new.ends_with("new.txt\nother.txt"));
        assert!(old.ends_with("changed.txt\ntoo.txt"), "{old}");
        assert!(title.contains("Discard") && title.contains("delete"));
        assert_eq!(button, "Discard and delete");
    }

    fn all_kinds_changed() -> Hidegit {
        let changed = |path: &str, status| hidegit_core::model::FileChange {
            path: path.into(),
            status,
        };
        let mut app = app_with(1);
        *app.app.repos[0].status = WorktreeStatus {
            staged: vec![changed("added.txt", ChangeStatus::Added)],
            unstaged: vec![changed("changed.txt", ChangeStatus::Modified)],
            untracked: vec!["new.txt".into()],
            ..WorktreeStatus::default()
        };
        app
    }

    /// What is staged goes as well, so a file that is only staged is a file deleted.
    #[test]
    fn discarding_all_asks_first_and_says_that_what_is_staged_goes() {
        let mut app = all_kinds_changed();
        let _ = app.update(Message::Repo(0, RepoMessage::DiscardAllRequested(None)));
        let asked = app.app.confirming.take().expect("a question");
        assert!(asked.loses());
        let (new, rest) = asked.body.split_once("\n\nChanges to").expect(&asked.body);
        assert!(new.starts_with("2 new files"), "{new}");
        assert!(
            new.contains("added.txt") && new.contains("new.txt"),
            "{new}"
        );
        assert!(rest.contains("changed.txt"), "{rest}");
        assert!(rest.contains("What is staged goes too"), "{rest}");
        assert!(rest.ends_with("stash them instead."), "{rest}");
        let Message::Repo(0, RepoMessage::DiscardAllConfirmed(paths)) = *asked.action else {
            panic!("{:?}", asked.action);
        };
        assert_eq!(paths.len(), 3);
    }

    /// A filter hides files, and what it hides is not thrown away unseen.
    #[test]
    fn discarding_what_is_shown_is_only_about_that() {
        let mut app = all_kinds_changed();
        let shown = Some(vec!["changed.txt".into()]);
        let _ = app.update(Message::Repo(0, RepoMessage::DiscardAllRequested(shown)));
        let asked = app.app.confirming.take().expect("a question");
        assert!(!asked.body.contains("new.txt"), "{}", asked.body);
        assert!(!asked.body.contains("staged"), "{}", asked.body);
    }

    #[test]
    fn nothing_is_discarded_as_a_whole_in_the_middle_of_a_merge() {
        let asks = |change: fn(&mut OpenRepo)| {
            let mut app = all_kinds_changed();
            change(&mut app.app.repos[0]);
            let _ = app.update(Message::Repo(0, RepoMessage::DiscardAllRequested(None)));
            app.app.confirming.is_some()
        };
        assert!(asks(|_| {}));
        assert!(asks(|repo| repo.state = RepoState::Bisecting));
        assert!(!asks(|repo| repo.state = RepoState::Merging));
        assert!(!asks(|repo| *repo.status = WorktreeStatus::default()));
    }

    #[test]
    fn dismissing_a_confirmation_drops_the_action_entirely() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DiscardRequested(vec![PathBuf::from("changed.txt")]),
        ));
        let _ = app.update(Message::ConfirmationDismissed);

        assert!(app.app.confirming.is_none());
    }

    #[test]
    fn a_failed_write_becomes_a_toast_carrying_gits_own_words() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::WriteFinished(Box::new(Err(UiError::new(
                "git add failed",
                "fatal: pathspec did not match any files",
            )))),
        ));

        assert_eq!(app.app.toasts.len(), 1);
        assert_eq!(
            app.app.toasts[0].details, "fatal: pathspec did not match any files",
            "the toast keeps stderr verbatim rather than paraphrasing it"
        );
    }

    #[test]
    fn the_selected_row_is_resolved_from_the_section_it_sits_in() {
        // `Cmd+Backspace` and the row buttons both need the path behind the
        // open row, and the same path can sit in two sections at once.
        let app = staging(crate::state::Section::Unstaged, 0);
        let repo = app.app.active_repo().unwrap();
        assert_eq!(
            selected_path(repo),
            Some((
                crate::state::Section::Unstaged,
                PathBuf::from("changed.txt")
            ))
        );

        let app = staging(crate::state::Section::Staged, 0);
        let repo = app.app.active_repo().unwrap();
        assert_eq!(
            selected_path(repo),
            Some((crate::state::Section::Staged, PathBuf::from("staged.txt")))
        );
    }

    #[test]
    fn discarding_a_staged_row_by_keyboard_does_nothing() {
        // Throwing away a staged change is unstage-then-destroy: two decisions,
        // so one key must not stand for both.
        let mut app = staging(crate::state::Section::Staged, 0);
        let _ = app.update(Message::Repo(0, RepoMessage::DiscardSelectedRequested));

        assert!(app.app.confirming.is_none());
    }

    // ---- action sheets and prompts ----
    //
    // These assert what the UI *asked the backend for*, which is all the UI is
    // responsible for. Whether the argument vector is right is `HybridBackend`'s
    // job and is tested against a real repository in `hidegit-core`.

    #[test]
    fn a_sheet_is_dismissed_by_state_alone() {
        let mut app = app_with(1);

        let sheet = crate::state::ActionSheet::new("feat/graph");
        app.app.sheet = Some(sheet.item("Checkout", Message::ToastDismissed(0)));

        let _ = app.update(Message::SheetDismissed);
        assert!(app.app.sheet.is_none());
    }

    #[test]
    fn choosing_an_item_closes_the_sheet_before_the_action_runs() {
        // Found by eye: without this the sheet sat over the toast reporting that
        // the checkout it had just started was refused — which is the one thing
        // the user needed to read.
        let mut app = app_with(1);
        app.app.sheet = Some(crate::state::ActionSheet::new("feat/graph"));

        let _ = app.update(Message::SheetChosen(Box::new(Message::Repo(
            0,
            RepoMessage::CheckoutRequested(CheckoutTarget::Branch("main".to_owned())),
        ))));

        assert!(app.app.sheet.is_none());
    }

    #[test]
    fn a_prompt_raised_from_a_sheet_leaves_no_layer_behind() {
        // Two answers to the same question. Stacking them would leave a dead
        // layer over whatever the user does next.
        let mut app = app_with(1);
        app.app.sheet = Some(crate::state::ActionSheet::new("feat/graph"));

        // The route a sheet item actually takes.
        let _ = app.update(Message::SheetChosen(Box::new(Message::PromptRequested(
            Box::new(rename_prompt("old")),
        ))));
        let _ = app.update(Message::PromptRequested(Box::new(rename_prompt("old"))));

        assert!(app.app.sheet.is_none());
        assert!(app.app.prompt.is_some());
    }

    fn rename_prompt(from: &str) -> Prompt {
        Prompt {
            kind: PromptKind::RenameBranch {
                from: from.to_owned(),
            },
            title: format!("Rename {from}"),
            confirm_label: "Rename".to_owned(),
            fields: vec![crate::state::PromptField::prefilled("New name", from)],
        }
    }

    /// The action a prompt would produce, without running the task that does it.
    ///
    /// A `Task` is carried out by a view, which a unit test does not
    /// have, so the assertion is on the pure function that decides *what* to ask
    /// for. Whether the backend then builds the right argument vector is
    /// `HybridBackend`'s job, tested against a real repository in `hidegit-core`.
    fn action_of(app: &Hidegit) -> Option<RepoMessage> {
        let prompt = app.app.prompt.clone()?;
        match app.prompt_action(&prompt)? {
            Message::Repo(_, message) => Some(message),
            other => {
                panic!("a prompt produced something other than a repository action: {other:?}")
            }
        }
    }

    #[test]
    fn a_prompt_builds_its_action_from_what_was_typed() {
        // The whole reason `Prompt` is not a `Confirmation`: the action cannot be
        // known until the typing is done.
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(rename_prompt("old"))));
        let _ = app.update(Message::PromptChanged(0, "new".to_owned()));

        match action_of(&app) {
            Some(RepoMessage::BranchRenameRequested { from, to }) => {
                assert_eq!((from.as_str(), to.as_str()), ("old", "new"));
            }
            other => panic!("expected a rename, got {other:?}"),
        }

        let _ = app.update(Message::PromptAccepted);
        assert!(app.app.prompt.is_none(), "accepting closes the prompt");
    }

    /// A "new branch" prompt, as the sidebar raises it.
    fn new_branch_prompt(checkout: bool) -> Prompt {
        Prompt {
            kind: PromptKind::NewBranch {
                from: hidegit_core::ops::StartPoint::Head,
                checkout,
            },
            title: "New branch".to_owned(),
            confirm_label: "Create".to_owned(),
            fields: vec![crate::state::PromptField::new("Name", "feat/something")],
        }
    }

    #[test]
    fn a_prompt_accepted_empty_does_nothing_at_all() {
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(true))));

        assert!(
            !app.app.prompt.as_ref().unwrap().is_ready(),
            "the button is unavailable, and Enter must not act either"
        );
        assert!(action_of(&app).is_none(), "nothing to attempt");

        let _ = app.update(Message::PromptAccepted);
        assert!(app.app.prompt.is_none(), "it still closes");
    }

    #[test]
    fn a_name_typed_with_stray_whitespace_is_trimmed_before_it_reaches_git() {
        // Git refuses a ref name with a trailing space, and the refusal would be
        // about whitespace the user cannot see.
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(false))));
        let _ = app.update(Message::PromptChanged(0, "  feat/spaced  ".to_owned()));

        match action_of(&app) {
            Some(RepoMessage::BranchCreateRequested { name, from }) => {
                assert_eq!(name, "feat/spaced");
                assert_eq!(from, hidegit_core::ops::StartPoint::Head);
            }
            other => panic!("expected a create, got {other:?}"),
        }
    }

    #[test]
    fn a_name_that_is_only_whitespace_is_not_a_name() {
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(true))));
        let _ = app.update(Message::PromptChanged(0, "   ".to_owned()));

        assert!(!app.app.prompt.as_ref().unwrap().is_ready());
        assert!(action_of(&app).is_none());
    }

    #[test]
    fn renaming_a_branch_to_the_name_it_already_has_is_nothing_to_do() {
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(rename_prompt("main"))));

        // The field opens prefilled, so accepting without typing means "no
        // change" — not a failure to report, just nothing.
        assert!(
            app.app.prompt.as_ref().unwrap().is_ready(),
            "prefilled, so the button is available"
        );
        assert!(action_of(&app).is_none());
    }

    #[test]
    fn a_new_branch_that_is_checked_out_is_one_command_not_two() {
        // `git switch --create` is atomic. Creating and then switching would show
        // an intermediate state and could half-fail.
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(new_branch_prompt(true))));
        let _ = app.update(Message::PromptChanged(0, "feat/graph".to_owned()));

        match action_of(&app) {
            Some(RepoMessage::CheckoutRequested(CheckoutTarget::NewBranch { name, from })) => {
                assert_eq!(name, "feat/graph");
                assert_eq!(from, hidegit_core::ops::StartPoint::Head);
            }
            other => panic!("expected one atomic checkout, got {other:?}"),
        }
    }

    // ---- branches ----

    #[test]
    fn deleting_a_branch_asks_before_it_acts_and_never_forces() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::BranchDeleteRequested {
                name: "feat/graph".to_owned(),
            },
        ));

        let confirmation = app
            .app
            .confirming
            .as_ref()
            .expect("deleting a branch confirms");
        assert!(
            confirmation.title.contains("feat/graph"),
            "names the branch"
        );
        assert_eq!(confirmation.confirm_label, "Delete");

        match confirmation.action.as_ref() {
            Message::Repo(0, RepoMessage::BranchDeleteConfirmed { name, force }) => {
                assert_eq!(name, "feat/graph");
                // The safe form runs first; Git's own refusal is what offers the
                // choice to force.
                assert!(!force, "the confirmation must never pre-select --force");
            }
            other => panic!("expected a guarded delete, got {other:?}"),
        }
    }

    #[test]
    fn a_repository_mid_operation_does_not_switch_branches() {
        // A rebase owns HEAD until it is finished or aborted, and the rule the
        // view reads to disable a control is the same one `update` reads before
        // acting on one.
        let mut app = app_with(1);
        assert!(app.app.repos[0].can_switch_branches());

        for state in [
            RepoState::Rebasing,
            RepoState::Merging,
            RepoState::CherryPicking,
        ] {
            app.app.repos[0].state = state;
            assert!(
                !app.app.repos[0].can_switch_branches(),
                "{state:?} owns HEAD"
            );
        }
    }

    #[test]
    fn a_failed_ahead_behind_count_costs_an_indicator_not_a_dialog() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DivergenceLoaded(Box::new(Err(UiError::new("counting failed", "")))),
        ));

        assert!(
            app.app.toasts.is_empty(),
            "a dialog about an arrow would be worse than no arrow"
        );
        assert!(app.app.repos[0].divergence.is_empty());
    }

    #[test]
    fn ahead_and_behind_arrive_and_are_kept_per_branch() {
        let mut app = app_with(1);
        let mut counts = HashMap::new();
        counts.insert(
            "refs/heads/main".to_owned(),
            hidegit_core::model::Divergence {
                ahead: 2,
                behind: 1,
            },
        );

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DivergenceLoaded(Box::new(Ok(counts))),
        ));

        let repo = &app.app.repos[0];
        assert_eq!(
            repo.divergence_of("refs/heads/main"),
            Some(hidegit_core::model::Divergence {
                ahead: 2,
                behind: 1
            })
        );
        assert_eq!(
            repo.divergence_of("refs/heads/never-pushed"),
            None,
            "absent is not the same as level with a remote"
        );
    }

    // ---- network operations ----

    /// Puts an operation on screen without running one.
    fn pending(app: &mut Hidegit, id: u64) -> CancelToken {
        let cancel = CancelToken::new();
        app.app.repos[0].pending = Some(Operation {
            id,
            label: "Fetching".to_owned(),
            cancel: cancel.clone(),
            progress: None,
        });
        cancel
    }

    #[test]
    fn only_one_network_operation_runs_at_a_time() {
        // The toolbar hides its buttons while one is in flight, so the only way
        // here is a shortcut — and a second fetch racing the first for the same
        // refs is not worth supporting.
        let mut app = app_with(1);
        let cancel = pending(&mut app, 7);

        let _ = app.update(Message::Repo(0, RepoMessage::FetchRequested));

        let still = app.app.repos[0].pending.as_ref().expect("still running");
        assert_eq!(still.id, 7, "the first operation was not replaced");
        assert!(!cancel.is_cancelled(), "nor cancelled behind its back");
    }

    #[test]
    fn cancelling_asks_rather_than_clearing_the_banner_itself() {
        // The worker notices, kills the subprocess and reports back like any other
        // ending, so the banner clears in exactly one place. Clearing it here would
        // say the operation had stopped before it had.
        let mut app = app_with(1);
        let cancel = pending(&mut app, 1);

        let _ = app.update(Message::Repo(0, RepoMessage::OperationCancelled));

        assert!(cancel.is_cancelled());
        assert!(
            app.app.repos[0].pending.is_some(),
            "the banner stays up until the worker confirms"
        );
    }

    #[test]
    fn a_late_message_from_a_replaced_operation_is_ignored() {
        // The bug the id exists to prevent: cancel a fetch, start a push, and the
        // fetch's last report or its ending must not touch the push's banner.
        let mut app = app_with(1);
        let _ = pending(&mut app, 1);
        app.app.repos[0].pending.as_mut().unwrap().id = 2;

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationProgress(
                1,
                ProgressUpdate {
                    phase: "Receiving objects".to_owned(),
                    done: 5,
                    total: Some(10),
                },
            ),
        ));
        assert!(
            app.app.repos[0]
                .pending
                .as_ref()
                .unwrap()
                .progress
                .is_none(),
            "the stale report did not redraw the current banner"
        );

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationFinished(
                1,
                Box::new(Ok(OperationOutcome::Fetched(Default::default()))),
            ),
        ));
        assert!(
            app.app.repos[0].pending.is_some(),
            "and the stale ending did not clear it"
        );
    }

    #[test]
    fn progress_reaches_the_banner_and_reads_in_a_real_unit() {
        let mut app = app_with(1);
        let _ = pending(&mut app, 3);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationProgress(
                3,
                ProgressUpdate {
                    phase: "Receiving objects".to_owned(),
                    done: 42,
                    total: Some(100),
                },
            ),
        ));

        let banner = app.app.repos[0].pending.as_ref().expect("still running");
        assert_eq!(
            banner.detail(&Catalogue::default()),
            "Receiving objects 42/100"
        );
        assert_eq!(banner.fraction(), Some(0.42));
    }

    #[test]
    fn a_banner_with_no_report_yet_says_so_rather_than_inventing_a_number() {
        let mut app = app_with(1);
        let _ = pending(&mut app, 1);

        let banner = app.app.repos[0].pending.as_ref().unwrap();
        assert_eq!(banner.detail(&Catalogue::default()), "starting…");
        assert_eq!(
            banner.fraction(),
            None,
            "no total means no bar — an indeterminate one is what UI_SPEC rules out"
        );
    }

    #[test]
    fn a_finished_operation_clears_the_banner_and_says_nothing_on_success() {
        let mut app = app_with(1);
        let _ = pending(&mut app, 5);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationFinished(
                5,
                Box::new(Ok(OperationOutcome::Fetched(Default::default()))),
            ),
        ));

        assert!(app.app.repos[0].pending.is_none());
        assert!(
            app.app.toasts.is_empty(),
            "the refresh that follows is the result"
        );
    }

    #[test]
    fn a_partly_refused_push_is_reported_because_a_silent_one_would_be_a_lie() {
        let mut app = app_with(1);
        let _ = pending(&mut app, 5);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationFinished(
                5,
                Box::new(Ok(OperationOutcome::Pushed(
                    hidegit_core::ops::PushOutcome {
                        updated: vec!["main".to_owned()],
                        rejected: vec!["feat/graph".to_owned()],
                    },
                ))),
            ),
        ));

        let toast = app.app.toasts.first().expect("a refusal is reported");
        assert!(
            toast.summary.contains("feat/graph"),
            "it names what was refused: {}",
            toast.summary
        );
    }

    /// Git would have asked. Here it is said what to run where it can.
    #[test]
    fn a_remote_that_lets_nobody_in_says_what_to_do_in_the_language_of_the_window() {
        use hidegit_core::{AuthError, AuthProblem};

        let said_by = |remote: &str, said: &str| {
            let mut app = app_with(1);
            app.app.text = crate::i18n::Catalogue::for_locale("pt-BR");
            app.app.toast(&UiError::from(GitError::Auth(AuthError {
                problem: AuthProblem::UnknownHost,
                remote: remote.to_owned(),
                said: said.to_owned(),
            })));
            app.app.toasts.remove(0)
        };
        let refused = |remote: &str| said_by(remote, "Host key verification failed.\r\n");
        let toast = refused("work");
        assert_eq!(toast.summary, "O ssh ainda não conhece o servidor de work");
        assert!(
            toast.advice.contains("`git fetch work`"),
            "{}",
            toast.advice
        );
        assert!(toast.details.ends_with("Host key verification failed."));
        // There is no remote yet while it is cloned.
        let toast = refused("git@h.example:a/b.git");
        assert!(
            toast
                .advice
                .contains("`git ls-remote git@h.example:a/b.git`")
        );
        // As Git LFS 3.8 says it, whose server a fetch does not ask.
        let no = "batch response: Git credentials for https://h.example not found.";
        let toast = said_by("work", &format!("Error downloading object: a.bin: {no}"));
        assert!(toast.advice.contains("`git lfs fetch`"), "{}", toast.advice);
        assert!(said_by("work", no).advice.contains("`git push work`"));
    }

    #[test]
    fn a_cancelled_operation_is_silent_because_it_is_what_was_asked_for() {
        let mut app = app_with(1);
        let _ = pending(&mut app, 5);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationFinished(
                5,
                Box::new(Err(UiError::from(GitError::Cancelled { stale_lock: None }))),
            ),
        ));

        assert!(app.app.repos[0].pending.is_none());
        assert!(app.app.toasts.is_empty(), "no dialog about a Cancel click");
    }

    #[test]
    fn a_cancellation_that_left_a_lock_behind_says_so() {
        // hideGit will not delete it, so the user has to be told it is there.
        let mut app = app_with(1);
        let _ = pending(&mut app, 5);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationFinished(
                5,
                Box::new(Err(UiError::from(GitError::Cancelled {
                    stale_lock: Some(PathBuf::from("/repo/.git/index.lock")),
                }))),
            ),
        ));

        let toast = app.app.toasts.first().expect("a stale lock is reported");
        assert!(
            toast.details.contains("index.lock"),
            "it names the file: {}",
            toast.details
        );
    }

    #[test]
    fn a_failed_operation_toasts_gits_own_words() {
        let mut app = app_with(1);
        let _ = pending(&mut app, 5);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::OperationFinished(
                5,
                Box::new(Err(UiError::from(GitError::Command {
                    argv: vec!["push".to_owned(), "origin".to_owned()],
                    status: Some(1),
                    stderr: "hint: Updates were rejected because the remote contains work\n"
                        .to_owned(),
                }))),
            ),
        ));

        let toast = app.app.toasts.first().expect("a failure is reported");
        assert!(
            toast.details.contains("Updates were rejected"),
            "verbatim, not paraphrased: {}",
            toast.details
        );
    }

    #[test]
    fn a_force_push_asks_first_and_names_the_branch_and_the_remote() {
        let mut app = app_with(1);
        // A branch with an upstream, so there is somewhere to push.
        app.app.repos[0].refs = tracking_refs();
        app.app.repos[0].head = head_on("main");

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PushRequested {
                force: ForceMode::WithLease,
            },
        ));

        let confirmation = app
            .app
            .confirming
            .as_ref()
            .expect("forcing a push confirms");
        assert!(
            confirmation.title.contains("main"),
            "{}",
            confirmation.title
        );
        assert!(
            confirmation.title.contains("origin"),
            "{}",
            confirmation.title
        );
        assert!(
            confirmation.body.contains("refuses if there are commits"),
            "a lease says what protects you: {}",
            confirmation.body
        );
    }

    #[test]
    fn a_plain_push_does_not_ask() {
        let mut app = app_with(1);
        app.app.repos[0].refs = tracking_refs();
        app.app.repos[0].head = head_on("main");

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PushRequested {
                force: ForceMode::None,
            },
        ));

        assert!(app.app.confirming.is_none());
    }

    #[test]
    fn a_bare_force_warns_that_someone_elses_commits_would_be_lost() {
        let mut app = app_with(1);
        app.app.repos[0].refs = tracking_refs();
        app.app.repos[0].head = head_on("main");

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PushRequested {
                force: ForceMode::Force,
            },
        ));

        let body = &app.app.confirming.as_ref().expect("it confirms").body;
        assert!(
            body.contains("unreachable"),
            "the difference from a lease has to be stated: {body}"
        );
    }

    /// A repository with `main` tracking `origin/main`.
    fn tracking_refs() -> Refs {
        Refs {
            locals: vec![hidegit_core::model::Branch {
                name: RefName {
                    kind: RefKind::LocalBranch,
                    full: "refs/heads/main".into(),
                    short: "main".into(),
                },
                target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
                upstream: Some("refs/remotes/origin/main".into()),
                push: Default::default(),
            }],
            remotes: vec![hidegit_core::model::Branch {
                name: RefName {
                    kind: RefKind::RemoteBranch,
                    full: "refs/remotes/origin/main".into(),
                    short: "origin/main".into(),
                },
                target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
                upstream: None,
                push: Default::default(),
            }],
            tags: Vec::new(),
        }
    }

    fn head_on(branch: &str) -> Head {
        Head::Branch {
            name: RefName {
                kind: RefKind::LocalBranch,
                full: format!("refs/heads/{branch}"),
                short: branch.to_owned(),
            },
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
        }
    }

    #[test]
    fn a_push_knows_where_to_go_from_the_branchs_own_upstream() {
        let mut app = app_with(1);
        app.app.repos[0].refs = tracking_refs();
        app.app.repos[0].head = head_on("main");

        let target = app.app.repos[0]
            .push_target()
            .expect("a tracking branch has somewhere to go");

        assert_eq!(target.remote, "origin");
        assert_eq!(target.refspec(), "refs/heads/main:refs/heads/main");
        assert!(
            !target.set_upstream,
            "it already has one; recording it again would be noise"
        );
    }

    #[test]
    fn a_renamed_branch_pushes_to_the_branch_it_tracks_not_to_its_own_name() {
        // Found by eye. Renaming leaves the upstream pointing at the old name,
        // which is the ordinary state — and pushing to the local name instead
        // quietly created a *second* branch on the remote rather than updating the
        // one being tracked.
        let mut app = app_with(1);
        let mut refs = tracking_refs();
        refs.locals[0].name = RefName {
            kind: RefKind::LocalBranch,
            full: "refs/heads/main-renamed".into(),
            short: "main-renamed".into(),
        };
        app.app.repos[0].refs = refs;
        app.app.repos[0].head = head_on("main-renamed");

        let target = app.app.repos[0]
            .push_target()
            .expect("it tracks origin/main");

        assert_eq!(target.remote, "origin");
        assert_eq!(
            target.refspec(),
            "refs/heads/main-renamed:refs/heads/main",
            "the destination is the tracked branch, not the local name"
        );
        assert!(!target.set_upstream);

        // Git refuses this one. Which of the two is meant is asked.
        let push = RepoMessage::PushRequested {
            force: ForceMode::WithLease,
        };
        let _ = app.update(Message::Repo(0, push.clone()));
        let sheet = app.app.sheet.take().expect("it asks");
        assert!(sheet.items[0].label.contains("origin/main-renamed"));
        assert!(sheet.items[1].label.ends_with("origin/main"));
        match &sheet.items[0].message {
            Message::Repo(0, RepoMessage::PushChosen { force, target }) => {
                assert_eq!(*force, ForceMode::None);
                assert!(target.set_upstream);
                assert_eq!(
                    target.refspec(),
                    "refs/heads/main-renamed:refs/heads/main-renamed"
                );
            }
            other => panic!("{other:?}"),
        }
        // The question before the force names what is replaced.
        let _ = app.update(sheet.items[1].message.clone());
        let title = &app.app.confirming.take().unwrap().title;
        assert!(title.contains("Force push main to origin"), "{title}");

        // Set to go there, so it is what was asked for.
        app.app.repos[0].refs.locals[0].push.into_upstream = true;
        let _ = app.update(Message::Repo(0, push));
        assert!(app.app.sheet.is_none());
    }

    #[test]
    fn an_upstream_branch_name_containing_slashes_survives_intact() {
        // `origin/release/1.x` is remote `origin` and branch `release/1.x`, not
        // remote `origin` and branch `release`.
        let mut app = app_with(1);
        let mut refs = tracking_refs();
        refs.locals[0].upstream = Some("refs/remotes/origin/release/1.x".into());
        app.app.repos[0].refs = refs;
        app.app.repos[0].head = head_on("main");

        let target = app.app.repos[0].push_target().expect("it tracks something");
        assert_eq!(target.refspec(), "refs/heads/main:refs/heads/release/1.x");
    }

    #[test]
    fn a_branch_with_no_upstream_pushes_to_the_default_remote_and_records_it() {
        let mut app = app_with(1);
        app.app.repos[0].refs = tracking_refs();
        app.app.repos[0].head = head_on("feat/graph");

        let target = app.app.repos[0].push_target().expect("origin exists");

        assert_eq!(target.remote, "origin");
        assert_eq!(
            target.refspec(),
            "refs/heads/feat/graph:refs/heads/feat/graph"
        );
        assert!(
            target.set_upstream,
            "so the sidebar has ahead/behind from the first push"
        );
    }

    #[test]
    fn a_detached_head_has_nothing_to_push_from() {
        let mut app = app_with(1);
        app.app.repos[0].refs = tracking_refs();
        app.app.repos[0].head = Head::Detached {
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
        };

        assert!(app.app.repos[0].push_target().is_none());
    }

    #[test]
    fn a_repository_with_no_remote_has_nowhere_to_push() {
        let app = app_with(1);
        assert_eq!(app.app.repos[0].default_remote(), None);
        assert!(app.app.repos[0].push_target().is_none());
    }

    #[test]
    fn origin_wins_over_other_remotes_because_that_is_what_it_means() {
        let mut app = app_with(1);
        let mut refs = tracking_refs();
        refs.remotes.push(hidegit_core::model::Branch {
            name: RefName {
                kind: RefKind::RemoteBranch,
                full: "refs/remotes/upstream/main".into(),
                short: "upstream/main".into(),
            },
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            upstream: None,
            push: Default::default(),
        });
        app.app.repos[0].refs = refs;

        assert_eq!(app.app.repos[0].default_remote().as_deref(), Some("origin"));
    }

    #[test]
    fn the_only_remote_is_used_even_when_it_is_not_called_origin() {
        let mut app = app_with(1);
        app.app.repos[0].refs = Refs {
            remotes: vec![hidegit_core::model::Branch {
                name: RefName {
                    kind: RefKind::RemoteBranch,
                    full: "refs/remotes/fork/main".into(),
                    short: "fork/main".into(),
                },
                target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
                upstream: None,
                push: Default::default(),
            }],
            ..Refs::default()
        };

        assert_eq!(app.app.repos[0].default_remote().as_deref(), Some("fork"));
    }

    #[test]
    fn the_remote_shortcuts_are_all_modified_so_they_work_while_typing() {
        // `Cmd+Shift+U` is wanted precisely while a commit message is being
        // written, and the `editing` guard only lets modified keys through.
        let mods = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;

        for (character, expected) in [("f", "Fetch"), ("p", "Pull"), ("u", "Push")] {
            let key = keyboard::Key::Character(character.into());
            let message = shortcut(
                &key,
                mods,
                KeyContext {
                    active: Some(0),
                    editing: true,
                    ..KeyContext::default()
                },
            );
            let described = format!("{message:?}");
            assert!(
                described.contains(expected),
                "{character} while editing should still {expected}, got {described}"
            );
        }
    }

    #[test]
    fn the_remote_shortcuts_survive_a_layout_that_reports_a_capital() {
        // With Shift held, what arrives is whichever character the layout produces.
        let mods = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;
        let key = keyboard::Key::Character("U".into());

        let described = format!(
            "{:?}",
            shortcut(
                &key,
                mods,
                KeyContext {
                    active: Some(0),
                    ..KeyContext::default()
                }
            )
        );
        assert!(described.contains("Push"), "got {described}");
    }

    // ---- the stash ----

    fn stash_entry(index: usize, message: &str) -> hidegit_core::model::StashEntry {
        hidegit_core::model::StashEntry {
            index,
            id: ObjectId::from_hex(&format!("{index:040x}")).unwrap(),
            message: message.to_owned(),
            time: time::OffsetDateTime::UNIX_EPOCH,
            branch: Some("main".to_owned()),
        }
    }

    #[test]
    fn dropping_a_stash_asks_first_and_names_what_is_lost() {
        let mut app = app_with(1);
        app.app.repos[0].stashes = vec![stash_entry(0, "half-finished lane colours")];

        let _ = app.update(Message::Repo(0, RepoMessage::StashDropRequested(0)));

        let confirmation = app.app.confirming.as_ref().expect("dropping confirms");
        assert!(
            confirmation.body.contains("half-finished lane colours"),
            "it names the stash rather than asking generically: {}",
            confirmation.body
        );
        assert!(confirmation.body.contains("cannot be undone"));
        assert_eq!(confirmation.confirm_label, "Drop");
    }

    #[test]
    fn dropping_the_open_stash_closes_the_pane_first() {
        // Dropping shifts every later entry down by one, so `Stash(at)` would then
        // be showing a *different* stash's diff under the same heading.
        let mut app = app_with(1);
        app.app.repos[0].stashes = vec![stash_entry(0, "first"), stash_entry(1, "second")];
        app.app.repos[0].selection = Some(Selection::Stash(0));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StashDropConfirmed(stash_entry(0, "").id),
        ));

        assert_eq!(app.app.repos[0].selection, None);
        assert!(matches!(app.app.repos[0].detail, DetailPane::Empty));
    }

    #[test]
    fn dropping_a_stash_that_is_not_open_leaves_the_selection_alone() {
        let mut app = app_with(1);
        app.app.repos[0].stashes = vec![stash_entry(0, "first"), stash_entry(1, "second")];
        app.app.repos[0].selection = Some(Selection::WorkingDirectory);

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StashDropConfirmed(stash_entry(1, "").id),
        ));

        assert_eq!(
            app.app.repos[0].selection,
            Some(Selection::WorkingDirectory)
        );
    }

    #[test]
    fn selecting_a_stash_that_is_no_longer_there_does_nothing() {
        // The list can shrink under the selection — a `git stash pop` in a
        // terminal, picked up by the watcher — and an index past the end must not
        // panic or load someone else's diff.
        let mut app = app_with(1);
        app.app.repos[0].stashes = vec![stash_entry(0, "only one")];

        let _ = app.update(Message::Repo(0, RepoMessage::Selected(Selection::Stash(5))));

        assert!(!matches!(app.app.repos[0].detail, DetailPane::Loading));
    }

    #[test]
    fn a_stashs_diff_is_accepted_when_it_arrives() {
        // Found by eye: the pane sat on "Loading…" for ever, because the staleness
        // guard only recognised `Selection::Commit` and a stash arrives through the
        // same path — it *is* a commit.
        let mut app = app_with(1);
        let entry = stash_entry(0, "half-finished lane colours");
        let id = entry.id;
        app.app.repos[0].stashes = vec![entry];
        app.app.repos[0].selection = Some(Selection::Stash(0));

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DetailLoaded(Box::new(Ok(CommitLoad {
                id,
                detail: hidegit_core::model::CommitDetail {
                    commit: commits(1).remove(0),
                    changes: Vec::new(),
                    stats: Default::default(),
                },
                diff: Diff::default(),
            }))),
        ));

        assert!(
            matches!(app.app.repos[0].detail, DetailPane::Commit { .. }),
            "the diff has to land, not be discarded as stale"
        );
    }

    #[test]
    fn a_diff_for_a_stash_the_user_has_moved_on_from_is_still_discarded() {
        let mut app = app_with(1);
        app.app.repos[0].stashes = vec![stash_entry(0, "one"), stash_entry(1, "two")];
        app.app.repos[0].selection = Some(Selection::Stash(1));

        // The id belongs to entry 0, but entry 1 is open.
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::DetailLoaded(Box::new(Ok(CommitLoad {
                id: stash_entry(0, "one").id,
                detail: hidegit_core::model::CommitDetail {
                    commit: commits(1).remove(0),
                    changes: Vec::new(),
                    stats: Default::default(),
                },
                diff: Diff::default(),
            }))),
        ));

        assert!(!matches!(
            app.app.repos[0].detail,
            DetailPane::Commit { .. }
        ));
    }

    #[test]
    fn a_stash_refresh_replaces_the_whole_list() {
        let mut app = app_with(1);
        app.app.repos[0].stashes = vec![stash_entry(0, "stale")];

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(Refreshed {
                head: opened(1).head,
                refs: Refs::default(),
                state: RepoState::Clean,
                status: Some(WorktreeStatus::default()),
                stashes: vec![stash_entry(0, "fresh")],
                remotes: Vec::new(),
                submodules: Vec::new(),
                worktrees: Vec::new(),
                areas: Vec::new(),
                total: 1,
                first_page: commits(1),
            }))),
        ));

        let stashes = &app.app.repos[0].stashes;
        assert_eq!(stashes.len(), 1);
        assert_eq!(stashes[0].message, "fresh");
    }

    #[test]
    fn opening_a_repository_that_needs_git_lfs_says_which_tool_is_missing() {
        // The symptom arrives before the question does: pointer text where the
        // content should be reads as corruption, and naming what is missing is
        // the whole fix.
        let mut app = Hidegit::default();
        let mut opened = opened(1);
        opened.needs_lfs = true;

        let _ = app.update(Message::RepositoryOpened(Box::new(Ok(opened))));

        let toast = app.app.toasts.last().expect("it does not open in silence");
        assert!(
            toast.summary.contains("git-lfs"),
            "it names the tool rather than describing the symptom: {}",
            toast.summary
        );
        assert!(
            toast.advice.contains("git lfs pull"),
            "and says what to run once it is installed: {}",
            toast.advice
        );
    }

    #[test]
    fn a_repository_that_does_not_need_git_lfs_opens_in_silence() {
        // Every repository that has no `.gitattributes`, and every one whose
        // user already has the tool.
        let app = app_with(1);

        assert!(app.app.toasts.is_empty());
    }

    #[test]
    fn a_refresh_replaces_the_worktree_list_too() {
        // `git worktree add` in another terminal holds a branch this checkout
        // can no longer switch to, and a stale list makes that refusal look
        // like a bug in hideGit.
        let mut app = app_with(1);
        assert_eq!(
            app.app.repos[0].worktrees.len(),
            0,
            "the fixture starts bare"
        );

        let added = hidegit_core::model::Worktree {
            path: PathBuf::from("/elsewhere/side"),
            head: None,
            is_current: false,
            is_main: false,
            locked: None,
            prunable: false,
        };
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(Refreshed {
                head: opened(1).head,
                refs: Refs::default(),
                state: RepoState::Clean,
                status: Some(WorktreeStatus::default()),
                stashes: Vec::new(),
                remotes: Vec::new(),
                submodules: Vec::new(),
                worktrees: vec![added],
                areas: Vec::new(),
                total: 1,
                first_page: commits(1),
            }))),
        ));

        assert_eq!(
            app.app.repos[0].worktrees.len(),
            1,
            "the refresh brought the worktree that appeared while hideGit was open"
        );
    }

    #[test]
    fn a_refresh_replaces_the_submodule_list_too() {
        // A submodule that moved has to stop looking current the moment the
        // watcher notices, which means the refresh path has to carry them and
        // not only the open path.
        let mut app = app_with(1);
        let stale = hidegit_core::model::Submodule {
            name: "vendor/lib".to_owned(),
            path: PathBuf::from("vendor/lib"),
            url: "https://example.invalid/lib.git".to_owned(),
            branch: None,
            recorded: ObjectId::from_hex(&"a".repeat(40)),
            checked_out: ObjectId::from_hex(&"a".repeat(40)),
        };
        app.app.repos[0].submodules = vec![stale.clone()];

        let moved = hidegit_core::model::Submodule {
            checked_out: ObjectId::from_hex(&"b".repeat(40)),
            ..stale
        };
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Refreshed(Box::new(Ok(Refreshed {
                head: opened(1).head,
                refs: Refs::default(),
                state: RepoState::Clean,
                status: Some(WorktreeStatus::default()),
                stashes: Vec::new(),
                remotes: Vec::new(),
                submodules: vec![moved],
                worktrees: Vec::new(),
                areas: Vec::new(),
                total: 1,
                first_page: commits(1),
            }))),
        ));

        let submodules = &app.app.repos[0].submodules;
        assert_eq!(submodules.len(), 1);
        assert_eq!(
            submodules[0].state(),
            hidegit_core::model::SubmoduleState::Moved,
            "the refresh brought the new checkout, not the one the open read"
        );
    }

    // ---- remotes, tags and clone ----

    fn remote(name: &str, url: &str) -> hidegit_core::model::Remote {
        hidegit_core::model::Remote {
            name: name.to_owned(),
            fetch_url: url.to_owned(),
            push_url: None,
        }
    }

    fn remote_branch(short: &str) -> hidegit_core::model::Branch {
        hidegit_core::model::Branch {
            name: RefName {
                kind: RefKind::RemoteBranch,
                full: format!("refs/remotes/{short}"),
                short: short.to_owned(),
            },
            target: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            upstream: None,
            push: Default::default(),
        }
    }

    #[test]
    fn a_remote_that_has_never_been_fetched_still_appears_in_the_tree() {
        // Grouping only by tracking-ref name would hide it, and a remote you cannot
        // see is a remote you cannot fetch from or remove.
        let mut app = app_with(1);
        app.app.repos[0].remotes = vec![remote("origin", "https://example.invalid/repo.git")];

        let grouped = app.app.repos[0].remotes_with_branches();

        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].0.name, "origin");
        assert!(grouped[0].1.is_empty());
    }

    #[test]
    fn branches_group_under_the_remote_they_belong_to() {
        let mut app = app_with(1);
        app.app.repos[0].remotes = vec![
            remote("fork", "https://example.invalid/fork.git"),
            remote("origin", "https://example.invalid/repo.git"),
        ];
        app.app.repos[0].refs = Refs {
            remotes: vec![
                remote_branch("origin/main"),
                remote_branch("fork/main"),
                remote_branch("origin/feat/graph"),
            ],
            ..Refs::default()
        };

        let grouped = app.app.repos[0].remotes_with_branches();
        let names = |at: usize| -> Vec<&str> {
            grouped[at]
                .1
                .iter()
                .map(|b| b.name.short.as_str())
                .collect()
        };

        assert_eq!(grouped[0].0.name, "fork");
        assert_eq!(names(0), vec!["fork/main"]);
        assert_eq!(grouped[1].0.name, "origin");
        assert_eq!(names(1), vec!["origin/main", "origin/feat/graph"]);
    }

    #[test]
    fn a_remote_does_not_collect_another_whose_name_starts_the_same() {
        // `origin` must not swallow `origin-mirror/main`, which is why the match is
        // on the whole first segment.
        let mut app = app_with(1);
        app.app.repos[0].remotes = vec![
            remote("origin", "https://example.invalid/a.git"),
            remote("origin-mirror", "https://example.invalid/b.git"),
        ];
        app.app.repos[0].refs = Refs {
            remotes: vec![
                remote_branch("origin/main"),
                remote_branch("origin-mirror/main"),
            ],
            ..Refs::default()
        };

        let grouped = app.app.repos[0].remotes_with_branches();
        assert_eq!(grouped[0].1.len(), 1, "origin has exactly its own");
        assert_eq!(grouped[0].1[0].name.short, "origin/main");
        assert_eq!(grouped[1].1[0].name.short, "origin-mirror/main");
    }

    #[test]
    fn removing_a_remote_asks_first_and_says_what_it_touches_and_what_it_does_not() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::RemoteRemoveRequested("origin".to_owned()),
        ));

        let confirmation = app.app.confirming.as_ref().expect("removing confirms");
        assert!(confirmation.title.contains("origin"));
        assert!(
            confirmation.body.contains("Nothing on the remote itself"),
            "the scope has to be stated: {}",
            confirmation.body
        );
    }

    #[test]
    fn deleting_a_tag_says_the_remote_keeps_it_until_that_is_pushed() {
        let mut app = app_with(1);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::TagDeleteRequested("v0.1.0".to_owned()),
        ));

        let confirmation = app.app.confirming.as_ref().expect("deleting confirms");
        assert!(
            confirmation.body.contains("keeps it until"),
            "{}",
            confirmation.body
        );
    }

    #[test]
    fn a_clone_lands_in_a_folder_named_after_the_repository() {
        // The same name `git clone` itself picks, so a clone into the folder someone
        // chose does not scatter a repository across it.
        for (url, expected) in [
            ("https://github.com/owner/repo.git", "repo"),
            ("https://github.com/owner/repo", "repo"),
            ("https://github.com/owner/repo/", "repo"),
            ("git@github.com:owner/repo.git", "repo"),
            ("ssh://git@example.com:22/owner/repo.git", "repo"),
            ("/srv/git/local-repo.git", "local-repo"),
            ("../sibling", "sibling"),
        ] {
            assert_eq!(repository_name(url), expected, "for {url}");
        }
    }

    #[test]
    fn a_url_with_nothing_usable_in_it_still_gets_a_folder_name() {
        // Better than cloning into a directory called "".
        assert_eq!(repository_name(""), "repository");
        assert_eq!(repository_name("/"), "repository");
        assert_eq!(repository_name(r"C:\work\api"), "api");
    }

    #[test]
    fn a_clone_prompt_produces_a_clone_even_with_no_repository_open() {
        // Cloning is the one action that has to work from the welcome screen, so it
        // must not be routed through the active repository.
        let mut app = Hidegit::default();
        assert!(app.app.active.is_none());

        let _ = app.update(Message::PromptRequested(Box::new(Prompt {
            kind: PromptKind::Clone,
            title: "Clone a repository".to_owned(),
            confirm_label: "Choose a folder…".to_owned(),
            fields: vec![crate::state::PromptField::new("URL", "…")],
        })));
        let _ = app.update(Message::PromptChanged(
            0,
            "https://example.invalid/repo.git".to_owned(),
        ));

        let prompt = app.app.prompt.clone().expect("a prompt is up");
        match app.prompt_action(&prompt) {
            Some(Message::CloneRequested(url)) => {
                assert_eq!(url, "https://example.invalid/repo.git");
            }
            other => panic!("expected a clone, got {other:?}"),
        }
    }

    #[test]
    fn a_stash_prompt_may_be_accepted_with_nothing_typed() {
        // Git writes its own `WIP on …`, so requiring a message would be hideGit
        // inventing a rule Git does not have.
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(Prompt {
            kind: PromptKind::StashPush {
                include_untracked: true,
            },
            title: "Stash changes".to_owned(),
            confirm_label: "Stash".to_owned(),
            fields: vec![crate::state::PromptField::new("Message (optional)", "…")],
        })));

        let prompt = app.app.prompt.clone().expect("a prompt is up");
        assert!(
            prompt.is_ready(),
            "the button is available with nothing typed"
        );

        match app.prompt_action(&prompt) {
            Some(Message::Repo(
                0,
                RepoMessage::StashRequested(StashOp::Push {
                    message,
                    include_untracked,
                }),
            )) => {
                assert_eq!(message, None, "no message means Git writes its own");
                assert!(include_untracked);
            }
            other => panic!("expected a stash, got {other:?}"),
        }
    }

    #[test]
    fn a_pull_request_needs_a_title_and_no_description() {
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(Prompt {
            kind: PromptKind::NewPullRequest {
                head: "feature".to_owned(),
                base: "main".to_owned(),
            },
            title: String::new(),
            confirm_label: String::new(),
            fields: vec![crate::state::PromptField::new("", ""); 2],
        })));
        assert!(!app.app.prompt.as_ref().unwrap().is_ready());
        let _ = app.update(Message::PromptChanged(0, "Why".to_owned()));
        let prompt = app.app.prompt.clone().unwrap();
        assert!(prompt.is_ready());
        let action = app.prompt_action(&prompt);
        assert!(
            matches!(&action, Some(Message::Repo(0, RepoMessage::PrCreateRequested { title, body, .. }))
                if title == "Why" && body.is_empty()),
            "{action:?}"
        );
    }

    #[test]
    fn every_other_prompt_needs_all_of_its_fields() {
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(Prompt {
            kind: PromptKind::AddRemote,
            title: "Add a remote".to_owned(),
            confirm_label: "Add".to_owned(),
            fields: vec![
                crate::state::PromptField::new("Name", "origin"),
                crate::state::PromptField::new("URL", "…"),
            ],
        })));
        let _ = app.update(Message::PromptChanged(0, "origin".to_owned()));

        let prompt = app.app.prompt.clone().expect("a prompt is up");
        assert!(
            !prompt.is_ready(),
            "a remote with no URL is not a remote to add"
        );

        let _ = app.update(Message::PromptChanged(
            1,
            "https://example.invalid/repo.git".to_owned(),
        ));
        let prompt = app.app.prompt.clone().unwrap();
        assert!(prompt.is_ready());

        match app.prompt_action(&prompt) {
            Some(Message::Repo(0, RepoMessage::RemoteAddRequested { name, url })) => {
                assert_eq!(name, "origin");
                assert_eq!(url, "https://example.invalid/repo.git");
            }
            other => panic!("expected an add, got {other:?}"),
        }
    }

    #[test]
    fn a_lightweight_tag_prompt_sends_no_message() {
        let mut app = app_with(1);
        let _ = app.update(Message::PromptRequested(Box::new(Prompt {
            kind: PromptKind::NewTag {
                at: hidegit_core::ops::StartPoint::Head,
                annotated: false,
            },
            title: "New tag".to_owned(),
            confirm_label: "Create".to_owned(),
            fields: vec![crate::state::PromptField::new("Name", "v1.0.0")],
        })));
        let _ = app.update(Message::PromptChanged(0, "v1.0.0".to_owned()));

        let prompt = app.app.prompt.clone().unwrap();
        match app.prompt_action(&prompt) {
            Some(Message::Repo(0, RepoMessage::TagCreateRequested { name, message, .. })) => {
                assert_eq!(name, "v1.0.0");
                assert_eq!(message, None, "lightweight means no object and no message");
            }
            other => panic!("expected a tag, got {other:?}"),
        }
    }

    #[test]
    fn cmd_shift_o_clones_rather_than_opening() {
        // Checked before the unshifted `o`, or the shortcut would open a picker.
        let mods = keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT;
        let described = format!(
            "{:?}",
            shortcut(
                &keyboard::Key::Character("o".into()),
                mods,
                KeyContext::default()
            )
        );
        assert!(described.contains("Clone"), "got {described}");

        let plain = format!(
            "{:?}",
            shortcut(
                &keyboard::Key::Character("o".into()),
                keyboard::Modifiers::COMMAND,
                KeyContext::default()
            )
        );
        assert!(plain.contains("OpenDialogRequested"), "got {plain}");
    }

    #[test]
    fn a_modal_dialog_owns_the_keyboard() {
        // Staging something behind an unanswered "discard?" would be the worst
        // possible moment to act on a stray key.
        let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
        let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
        let space = keyboard::Key::Named(keyboard::key::Named::Space);

        assert!(matches!(
            modal_shortcut(&escape, Modal::Confirmation),
            Message::ConfirmationDismissed
        ));
        assert!(matches!(
            modal_shortcut(&enter, Modal::Confirmation),
            Message::ConfirmationAccepted
        ));
        assert!(matches!(
            modal_shortcut(&space, Modal::Confirmation),
            Message::ToastDismissed(_)
        ));
    }

    #[test]
    fn each_modal_layer_answers_escape_and_enter_for_itself() {
        let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
        let enter = keyboard::Key::Named(keyboard::key::Named::Enter);

        assert!(matches!(
            modal_shortcut(&escape, Modal::Prompt),
            Message::PromptDismissed
        ));
        assert!(matches!(
            modal_shortcut(&enter, Modal::Prompt),
            Message::PromptAccepted
        ));
        assert!(matches!(
            modal_shortcut(&escape, Modal::Sheet),
            Message::SheetDismissed
        ));
        // A sheet still has no default action, but the guarantee moved: `Enter`
        // now asks the sheet what is highlighted, and a freshly opened sheet
        // highlights nothing. `a_sheet_opens_with_nothing_chosen_and_enter_does_nothing`
        // is where that is asserted now — it has to be, because binding `Enter`
        // to nothing at all is what made sheets mouse-only.
        assert!(matches!(
            modal_shortcut(&enter, Modal::Sheet),
            Message::SheetAccepted
        ));
    }

    #[test]
    fn the_topmost_modal_is_the_one_that_owns_the_keyboard() {
        // A destructive sheet item raises a confirmation *over* the sheet, so
        // `Esc` has to back out of the question rather than the list behind it.
        let mut app = app_with(1);
        app.app.sheet = Some(crate::state::ActionSheet::new("feat/graph"));
        assert_eq!(app.modal_keys(), Some(Modal::Sheet));

        app.app.confirming = Some(Confirmation {
            title: "Delete feat/graph?".to_owned(),
            body: String::new(),
            confirm_label: "Delete".to_owned(),
            action: Box::new(Message::ToastDismissed(0)),
        });
        assert_eq!(app.modal_keys(), Some(Modal::Confirmation));
    }

    #[test]
    fn selecting_a_staging_row_remembers_which_list_it_came_from() {
        // The same path can be staged and changed at once, so the row identity
        // has to carry its section rather than just its index.
        let mut app = app_with(3);
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::Selected(Selection::WorkingDirectory),
        ));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::StatusLoaded(Box::new(Ok(StatusLoad {
                status: dirty(),
                staged: Diff::default(),
                unstaged: Diff::default(),
                ..StatusLoad::default()
            }))),
        ));

        let row = crate::state::StagingRow {
            section: crate::state::Section::Unstaged,
            index: 0,
        };
        let _ = app.update(Message::Repo(0, RepoMessage::StagingRowSelected(row)));

        let DetailPane::WorkingDirectory { selected, .. } = &app.app.active_repo().unwrap().detail
        else {
            panic!("the staging view is open");
        };
        assert_eq!(*selected, Some(row));
    }

    #[test]
    fn the_diff_mode_toggles_and_is_remembered() {
        let mut app = app_with(3);
        assert_eq!(
            app.app.active_repo().unwrap().diff_mode,
            crate::state::DiffMode::Unified
        );

        let _ = app.update(Message::Repo(0, RepoMessage::DiffModeToggled));
        assert_eq!(
            app.app.active_repo().unwrap().diff_mode,
            crate::state::DiffMode::SideBySide
        );

        let _ = app.update(Message::DiffFitted { is_narrow: true });
        let _ = app.update(Message::Repo(0, RepoMessage::DiffModeToggled));
        let mode = app.app.repos[0].diff_mode;
        assert_eq!(mode, crate::state::DiffMode::SideBySide, "nobody saw it");
        assert!(!app.app.front().can_split);
    }

    #[test]
    fn closing_the_last_repository_returns_to_the_welcome_screen() {
        let mut app = app_with(3);
        let _ = app.update(Message::CloseRepository(0));

        assert!(app.app.repos.is_empty());
        assert_eq!(app.app.active, None);
    }

    #[test]
    fn the_repository_on_screen_is_the_first_of_the_list() {
        let mut app = app_with_tabs(3);
        let paths: Vec<_> = app.app.repos.iter().map(|repo| repo.path.clone()).collect();
        let _ = app.update(Message::RepositorySelected(1));
        assert_eq!(app.app.recents.first(), Some(&paths[1]));
        let _ = app.update(Message::OpenRepository(paths[0].clone()));
        assert_eq!(app.app.recents[..2], [paths[0].clone(), paths[1].clone()]);

        let _ = app.update(Message::CloseRepository(0));
        let shown = app.app.active_repo().expect("another one").path.clone();
        assert_eq!(app.app.recents.first(), Some(&shown));

        let _ = app.update(Message::RepositoryForgotten(paths[0].clone()));
        assert!(!app.app.recents.contains(&paths[0]));
    }

    #[test]
    fn repositories_given_together_open_in_their_order_whichever_is_read_first() {
        use crate::task::Item;
        use hidegit_core::fixture::fixture;
        let slow = fixture().generate(2_000, 10).build();
        let quick = fixture().commit("a").build();
        let paths = [&slow, &quick].map(|repo| repo.path().canonicalize().unwrap());

        let mut app = Hidegit::default();
        let task = app.open_in_order(paths.to_vec());
        assert_eq!(app.app.opening.len(), 2, "both say so at once");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let messages = runtime.block_on(task.into_stream().unwrap().collect::<Vec<_>>());
        // What reading them asks for in turn does not matter here.
        let _guard = runtime.enter();
        for item in messages {
            if let Item::Message(message) = item {
                let _ = app.update(message);
            }
        }
        // Windows has two ways to write a path, and `canonicalize` gives the longer one.
        let opened = app.app.repos.iter().map(|repo| &repo.path);
        let opened: Vec<_> = opened.map(|path| path.canonicalize().unwrap()).collect();
        assert_eq!(opened, paths);
        assert_eq!(app.app.active, Some(1), "the last one is on screen");
    }

    #[test]
    fn opening_a_repository_records_it_as_recent() {
        let app = app_with(3);
        assert_eq!(app.app.recents, vec![PathBuf::from("/fake")]);
    }

    #[test]
    fn command_o_opens_the_picker_from_anywhere() {
        let key = keyboard::Key::Character("o".into());
        let mods = keyboard::Modifiers::COMMAND;

        assert!(matches!(
            shortcut(&key, mods, KeyContext::default()),
            Message::OpenDialogRequested
        ));
    }

    #[test]
    fn arrow_keys_do_nothing_when_no_repository_is_open() {
        let key = keyboard::Key::Named(keyboard::key::Named::ArrowDown);

        assert!(matches!(
            shortcut(&key, keyboard::Modifiers::default(), KeyContext::default()),
            Message::ToastDismissed(_)
        ));
    }

    // ---- pull requests ---------------------------------------------------

    fn github_repo() -> hidegit_forge::RepoRef {
        hidegit_forge::RepoRef {
            host: "github.com".into(),
            owner: "youhide".into(),
            name: "hideGit".into(),
        }
    }

    fn pull_request(number: u64) -> hidegit_forge::PullRequest {
        hidegit_forge::PullRequest {
            number,
            title: "feat: something".into(),
            url: format!("https://github.com/youhide/hideGit/pull/{number}"),
            author: "youhide".into(),
            head: "feat/x".into(),
            head_repo: None,
            base: "main".into(),
            draft: false,
            updated: OffsetDateTime::UNIX_EPOCH,
            roles: [hidegit_forge::PrRole::Author].into_iter().collect(),
            review: hidegit_forge::ReviewState::Required,
            checks: hidegit_forge::CheckState::Passing,
            merge: hidegit_forge::MergeState::Mergeable,
            comments: 0,
        }
    }

    /// GitHub's answer to one pull request being selected.
    fn answered(number: u64) -> Message {
        let detail = hidegit_forge::PullRequestDetail {
            pr: pull_request(number),
            lifecycle: hidegit_forge::Lifecycle::Open,
            body: String::new(),
            reviews: Vec::new(),
            commits: 1,
            changed_files: 1,
            additions: 1,
            deletions: 0,
        };
        Message::Repo(0, RepoMessage::PrDetailLoaded(Box::new(Ok(detail))))
    }

    #[test]
    fn a_pull_request_that_arrives_late_does_not_replace_what_was_selected_since() {
        let mut app = app_with(2);
        let commit = app.app.repos[0].graph.commits[0].id;
        app.app.repos[0].selection = Some(Selection::Commit(commit));
        let _ = app.update(answered(7));
        assert!(!matches!(
            app.app.repos[0].detail,
            DetailPane::PullRequest(_)
        ));

        app.app.repos[0].selection = Some(Selection::PullRequest(8));
        let _ = app.update(answered(7));
        assert!(!matches!(
            app.app.repos[0].detail,
            DetailPane::PullRequest(_)
        ));
        let _ = app.update(answered(8));
        assert!(matches!(
            app.app.repos[0].detail,
            DetailPane::PullRequest(_)
        ));
    }

    #[test]
    fn a_poll_brings_the_open_pull_request_up_to_date() {
        let mut app = app_with(2);
        app.app.repos[0].selection = Some(Selection::PullRequest(7));
        let _ = app.update(answered(7));
        let mut now = pull_request(7);
        now.checks = hidegit_forge::CheckState::Failing;
        let _ = polled(&mut app, Ok(loaded(vec![now])));
        let DetailPane::PullRequest(open) = &app.app.repos[0].detail else {
            panic!("it is still open");
        };
        assert_eq!(open.pr.checks, hidegit_forge::CheckState::Failing);
    }

    /// An open repository whose remotes name a GitHub repository.
    fn app_with_forge_repo() -> Hidegit {
        let mut app = app_with(3);
        app.app.repos[0].prs.repo = Some(github_repo());
        // Notifications go to a recorder rather than to a notification daemon,
        // which no CI runner has.
        app.app.notifier = Arc::new(hidegit_forge::Recorder::default());
        app
    }

    fn full_budget() -> hidegit_forge::RateBudget {
        hidegit_forge::RateBudget {
            limit: 5_000,
            remaining: 5_000,
            reset: OffsetDateTime::UNIX_EPOCH,
        }
    }

    /// The answer to a poll of the first repository.
    fn polled(app: &mut Hidegit, answer: Result<PrsLoad, UiError>) -> Task<Message> {
        let number = asked(app);
        app.update(Message::Repo(
            0,
            RepoMessage::PrsLoaded(number, Box::new(answer)),
        ))
    }

    /// As if one had been sent.
    fn asked(app: &mut Hidegit) -> u64 {
        app.app.forge.polls += 1;
        app.app.repos[0].prs.asked.insert(app.app.forge.polls);
        app.app.forge.polls
    }

    fn loaded(items: Vec<hidegit_forge::PullRequest>) -> PrsLoad {
        PrsLoad::Loaded {
            items,
            budget: full_budget(),
        }
    }

    #[test]
    fn a_repository_with_no_forge_remote_never_enters_a_pull_request_state() {
        // Every remote in hideGit's own suite is a path on disk, so this is the
        // common case. Such a repository has no pull requests to have, which is
        // not the same as having none.
        let app = app_with(3);

        assert_eq!(app.app.repos[0].prs.repo, None);
        assert_eq!(app.app.repos[0].prs.state, PrState::Idle);
    }

    #[test]
    fn a_failed_poll_goes_stale_rather_than_empty() {
        // What was last known stays on screen. A network blip must not look
        // like every pull request having been closed.
        let mut app = app_with_forge_repo();

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
        assert_eq!(app.app.repos[0].prs.items.len(), 1);

        let _ = polled(
            &mut app,
            Err(UiError::new("could not reach github.com", "")),
        );

        assert_eq!(
            app.app.repos[0].prs.items.len(),
            1,
            "the previous result survives a failed poll"
        );
        assert!(matches!(app.app.repos[0].prs.state, PrState::Stale(_)));
        assert!(
            app.app.toasts.is_empty(),
            "a failed poll updates an indicator; it never raises a dialog"
        );
    }

    #[test]
    fn not_installed_is_a_state_with_an_action_rather_than_an_empty_list() {
        let mut app = app_with_forge_repo();

        let _ = polled(
            &mut app,
            Ok(PrsLoad::NotInstalled {
                install_url: "https://github.com/apps/hidegit/installations/new".into(),
            }),
        );

        match &app.app.repos[0].prs.state {
            PrState::NotInstalled { install_url } => {
                assert!(install_url.contains("installations/new"));
            }
            other => panic!("expected NotInstalled, got {other:?}"),
        }
        assert!(app.app.toasts.is_empty(), "it is not a failure to report");
    }

    #[test]
    fn what_hidegit_may_not_do_in_one_repository_ends_no_session() {
        let mut app = app_with_forge_repo();
        app.app.forge.identity = Some(hidegit_forge::Identity {
            login: "youhide".into(),
            name: None,
            avatar_url: None,
        });
        let _ = polled(
            &mut app,
            Ok(PrsLoad::NotPermitted {
                settings_url: "https://github.com/apps/hidegit/installations/new".into(),
                said: "Resource not accessible by integration".into(),
            }),
        );
        assert!(app.app.forge.identity.is_some() && app.app.toasts.is_empty());
        let state = &app.app.repos[0].prs.state;
        assert!(matches!(state, PrState::NotPermitted { .. }));

        // One can still be opened, by whoever is signed in in the browser.
        let page = "https://github.com/youhide/hideGit/compare/main...a?expand=1";
        let _ = app.update(Message::Repo(0, RepoMessage::PrToBrowser(page.into())));
        assert!(app.app.toasts[0].is_note, "and why it is there");
    }

    #[test]
    fn signing_out_clears_every_repositorys_panel_and_any_pull_request_on_screen() {
        // The session is application-wide, so one sign-out empties them all —
        // and a pull request in the detail pane came from a session that no
        // longer exists.
        let mut app = app_with_forge_repo();
        app.app.forge.identity = Some(hidegit_forge::Identity {
            login: "youhide".into(),
            name: None,
            avatar_url: None,
        });

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
        app.app.repos[0].selection = Some(Selection::PullRequest(47));

        let _ = app.update(Message::ForgeSignedOut(Box::new(Ok(()))));

        assert!(!app.app.forge.is_connected());
        assert!(app.app.repos[0].prs.items.is_empty());
        assert_eq!(app.app.repos[0].prs.state, PrState::Idle);
        assert_eq!(app.app.repos[0].selection, None);
        assert!(matches!(app.app.repos[0].detail, DetailPane::Empty));
    }

    #[test]
    fn a_missing_keychain_disables_the_panel_without_raising_a_toast() {
        // There is nothing to retry and nothing to dismiss. The panel says so
        // where somebody would look for pull requests.
        let mut app = Hidegit::default();

        // Building a client builds an HTTP stack, which wants a reactor. In the
        // application it is built inside a `Task`, which already has one.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();

        let _ = app.update(Message::ForgeClientBuilt(
            Arc::new(hidegit_forge::GitHub::public(Arc::new(
                hidegit_forge::MemoryStore::default(),
            ))),
            Box::new(Err(UiError::from(hidegit_forge::ForgeError::NoKeychain))),
        ));

        assert!(app.app.forge.no_keychain);
        assert!(app.app.toasts.is_empty());
    }

    #[test]
    fn a_new_pull_request_appears_without_waiting_for_the_next_poll() {
        // A poll may be minutes away, and a pull request that does not show up
        // after being opened reads as a failure.
        let mut app = app_with_forge_repo();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PrCreated(Box::new(Ok(pull_request(48)))),
        ));

        assert_eq!(app.app.repos[0].prs.items.len(), 1);
        assert_eq!(app.app.repos[0].prs.items[0].number, 48);
        assert_eq!(app.app.repos[0].prs.state, PrState::Loaded);
    }

    #[test]
    fn a_pull_request_that_a_poll_also_brought_is_not_listed_twice() {
        let mut app = app_with_forge_repo();

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(48)])));
        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PrCreated(Box::new(Ok(pull_request(48)))),
        ));

        assert_eq!(app.app.repos[0].prs.items.len(), 1);
    }

    fn code_issued() -> Message {
        Message::DeviceCodeIssued(Box::new(hidegit_forge::DeviceCode {
            user_code: "WDJB-MJHT".into(),
            verification_uri: "https://github.com/login/device".into(),
            expires_in: std::time::Duration::from_secs(900),
        }))
    }

    fn refused() -> Message {
        let error = UiError::new("the code expired before it was approved", "");
        Message::ForgeConnected(Box::new(Err(error)))
    }

    /// The ways to sign in used to float over the window, away from what asked for them.
    #[test]
    fn signing_in_is_in_the_settings_and_not_over_the_window() {
        let mut app = Hidegit::default();
        let _ = app.update(Message::ConnectRequested);
        assert!(app.app.settings_open && app.app.settings_on_account);
        assert!(app.app.sheet.is_none() && app.app.prompt.is_none());

        let _ = app.update(Message::SettingsDismissed);
        let _ = app.update(Message::SettingsRequested);
        assert!(!app.app.settings_on_account, "only when it was asked for");

        let _ = app.update(code_issued());
        assert!(app.modal_keys().is_none(), "the window goes on working");
    }

    #[test]
    fn a_code_can_be_given_up_and_its_end_is_not_reported() {
        let mut app = Hidegit::default();
        let _ = app.update(code_issued());
        assert!(matches!(app.app.forge.sign_in, SignIn::Code(_)));

        let _ = app.update(Message::DeviceCodeDismissed);
        assert!(matches!(app.app.forge.sign_in, SignIn::Idle));
        let _ = app.update(refused());
        assert!(matches!(app.app.forge.sign_in, SignIn::Idle));
    }

    #[test]
    fn a_refusal_takes_the_place_of_the_code() {
        // Leaving it up would show a code that can no longer be typed.
        let mut app = Hidegit::default();
        let _ = app.update(code_issued());
        let _ = app.update(refused());

        let SignIn::Refused(error) = &app.app.forge.sign_in else {
            panic!("{:?}", app.app.forge.sign_in);
        };
        assert!(error.summary.contains("expired"));
        assert!(!app.app.forge.is_connected());
        assert!(app.app.toasts.is_empty(), "it is said where the button is");
    }

    #[test]
    fn the_first_poll_after_launch_notifies_about_nothing() {
        // Otherwise opening a repository alerts about every pull request that
        // already needed attention, which is all of them.
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();

        let mut failing = pull_request(47);
        failing.checks = hidegit_forge::CheckState::Failing;

        let _ = polled(&mut app, Ok(loaded(vec![failing])));

        assert!(recorder.shown().is_empty());
    }

    #[test]
    fn a_change_after_the_baseline_reaches_the_notifier() {
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));

        let mut failing = pull_request(47);
        failing.checks = hidegit_forge::CheckState::Failing;
        let _ = polled(&mut app, Ok(loaded(vec![failing])));

        let shown = recorder.shown();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].0.contains("Checks failed on #47"), "{shown:?}");
        assert!(shown[0].1.contains("youhide/hideGit"), "{shown:?}");
    }

    /// A worktree is open beside the repository it is of, and both have its pull requests.
    #[test]
    fn a_repository_that_is_open_twice_alerts_once() {
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        let mut other = app_with_forge_repo();
        app.app.repos.append(&mut other.app.repos);
        app.app.notifier = recorder.clone();
        let mut failing = pull_request(47);
        failing.checks = hidegit_forge::CheckState::Failing;
        for item in [pull_request(47), failing] {
            for at in [0, 1] {
                app.app.forge.polls += 1;
                let number = app.app.forge.polls;
                app.app.repos[at].prs.asked.insert(number);
                let answer = Box::new(Ok(loaded(vec![item.clone()])));
                let _ = app.update(Message::Repo(at, RepoMessage::PrsLoaded(number, answer)));
            }
        }
        assert_eq!(recorder.shown().len(), 1, "{:?}", recorder.shown());
    }

    #[test]
    fn an_event_turned_off_reaches_no_notifier() {
        // `checks_passed` is off by default, which is the one preference a user
        // is most likely to notice not having changed.
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();

        let mut failing = pull_request(47);
        failing.checks = hidegit_forge::CheckState::Failing;
        let _ = polled(&mut app, Ok(loaded(vec![failing])));

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));

        assert!(
            recorder.shown().is_empty(),
            "checks passing is the absence of a problem, and is off by default"
        );
    }

    #[test]
    fn a_muted_repository_stays_silent_while_the_panel_keeps_working() {
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();
        app.app.alerts.muted = vec!["youhide/hideGit".to_owned()];

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
        let mut failing = pull_request(47);
        failing.checks = hidegit_forge::CheckState::Failing;
        let _ = polled(&mut app, Ok(loaded(vec![failing])));

        assert!(recorder.shown().is_empty());
        assert_eq!(
            app.app.repos[0].prs.items.len(),
            1,
            "muting silences the desktop, not the panel"
        );
    }

    #[test]
    fn a_failed_poll_never_notifies() {
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();

        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));
        let _ = polled(
            &mut app,
            Err(UiError::new("could not reach github.com", "")),
        );

        assert!(recorder.shown().is_empty());
    }

    #[test]
    fn a_merged_pull_request_is_reported_as_merged_rather_than_as_closed() {
        // The poll asks only for open pull requests, so an ending arrives as an
        // absence — and the absence cannot say which of the two it was.
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PrEndingLoaded(
                47,
                Box::new(Ok(hidegit_forge::PullRequestDetail {
                    pr: pull_request(47),
                    lifecycle: hidegit_forge::Lifecycle::Merged,
                    body: String::new(),
                    reviews: Vec::new(),
                    commits: 1,
                    changed_files: 1,
                    additions: 1,
                    deletions: 0,
                })),
            ),
        ));

        let shown = recorder.shown();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].0.contains("merged"), "{shown:?}");
    }

    #[test]
    fn a_pull_request_that_fell_off_the_page_is_not_an_ending() {
        // A repository with more than one page of open pull requests can drop
        // one out of the window without anything having happened to it.
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();

        let _ = app.update(Message::Repo(
            0,
            RepoMessage::PrEndingLoaded(
                47,
                Box::new(Ok(hidegit_forge::PullRequestDetail {
                    pr: pull_request(47),
                    lifecycle: hidegit_forge::Lifecycle::Open,
                    body: String::new(),
                    reviews: Vec::new(),
                    commits: 1,
                    changed_files: 1,
                    additions: 1,
                    deletions: 0,
                })),
            ),
        ));

        assert!(recorder.shown().is_empty());
    }

    #[test]
    fn an_answer_that_was_overtaken_says_nothing_twice() {
        let recorder = Arc::new(hidegit_forge::Recorder::default());
        let mut app = app_with_forge_repo();
        app.app.notifier = recorder.clone();
        let mut failing = pull_request(47);
        failing.checks = hidegit_forge::CheckState::Failing;
        let _ = polled(&mut app, Ok(loaded(vec![pull_request(47)])));

        let (slow, quick) = (asked(&mut app), asked(&mut app));
        let answer = |number, pr| {
            let load = Box::new(Ok(loaded(vec![pr])));
            Message::Repo(0, RepoMessage::PrsLoaded(number, load))
        };
        let _ = app.update(answer(quick, failing.clone()));
        let _ = app.update(answer(slow, pull_request(47)));
        let _ = polled(&mut app, Ok(loaded(vec![failing])));
        assert_eq!(recorder.shown().len(), 1);
    }

    #[test]
    fn a_token_that_is_not_accepted_any_more_is_said_once_and_nothing_is_asked_with_it() {
        let mut app = app_with_forge_repo();
        app.app.forge.identity = Some(hidegit_forge::Identity {
            login: "youhide".to_owned(),
            name: None,
            avatar_url: None,
        });
        for _ in 0..2 {
            let over = hidegit_forge::ForgeError::NotAuthenticated(hidegit_forge::ForgeId::GitHub);
            let _ = polled(&mut app, Err(UiError::from(over)));
        }
        assert_eq!(app.app.toasts.len(), 1);
        assert!(!app.app.forge.is_connected());
    }

    #[test]
    fn dragging_the_scrollbar_to_the_end_lands_on_the_last_screenful() {
        // Not on the last row at the top of an empty window: the scrollable
        // range is the history minus one screenful.
        let mut app = app_with(100);
        app.app.repos[0].graph.viewport_rows = 10;

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(1.0)));
        assert_eq!(app.app.repos[0].graph.scroll, 90.0);

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(0.0)));
        assert_eq!(app.app.repos[0].graph.scroll, 0.0);

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(0.5)));
        assert_eq!(app.app.repos[0].graph.scroll, 45.0);
    }

    #[test]
    fn a_fraction_outside_the_bar_is_clamped_rather_than_trusted() {
        // The pointer goes past both ends of the track while dragging.
        let mut app = app_with(100);
        app.app.repos[0].graph.viewport_rows = 10;

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(4.0)));
        assert_eq!(app.app.repos[0].graph.scroll, 90.0);

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(-2.0)));
        assert_eq!(app.app.repos[0].graph.scroll, 0.0);
    }

    #[test]
    fn a_history_that_fits_on_screen_does_not_scroll() {
        let mut app = app_with(5);
        app.app.repos[0].graph.viewport_rows = 40;

        let _ = app.update(Message::Repo(0, RepoMessage::GraphScrolledTo(1.0)));
        assert_eq!(app.app.repos[0].graph.scroll, 0.0);
    }

    #[test]
    fn copying_a_failure_takes_what_was_attempted_along_with_the_detail() {
        // Details alone are often a wall of stderr with no statement of what
        // was being tried, which is the half a bug report needs most.
        let mut app = Hidegit::default();
        app.app.toast(&UiError::new(
            "git push origin failed",
            "! [rejected] main -> main (stale info)",
        ));

        let id = app.app.toasts[0].id;
        let _ = app.update(Message::ToastCopied(id));

        assert_eq!(app.app.toasts.len(), 1, "copying does not dismiss it");
    }

    #[test]
    fn a_forge_failure_carries_something_worth_copying() {
        // `DeviceFlow(Disabled)` on a clipboard is a shrug. The detail is what
        // someone pastes into a message asking for help.
        let error = UiError::from(hidegit_forge::ForgeError::DeviceFlow(
            hidegit_forge::DeviceFlowError::Disabled,
        ));

        assert_eq!(error.summary, "this app does not have device flow enabled");
        assert!(error.details.contains("Enable Device Flow"), "{error:?}");
        assert!(!error.details.contains("DeviceFlow("), "{error:?}");
    }
}
