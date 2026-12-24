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
    Discarded, Fates, FileDiffContent, Head, LogPage, ObjectId, RepoState, RevSpec, SubmoduleState,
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
                next.push(self.refresh_index(index));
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
                    // handful of commits however many lines it has.
                    let mut seen = std::collections::HashSet::new();
                    let mut commits = Vec::new();
                    for line in &blame.lines {
                        if !seen.insert(line.commit) {
                            continue;
                        }
                        // One unreadable commit costs its gutter entry, not the
                        // whole view.
                        commits.extend(backend.commit(line.commit));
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
                        repo.draft.subject = head.summary;
                        repo.draft.body = head.body.unwrap_or_default();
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
                tasks.push(self.refresh_index(index));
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
    let (detail, diff) = backend.commit_with_diff(id)?;
    Ok(CommitLoad { id, detail, diff })
}

#[cfg(test)]
mod tests;
