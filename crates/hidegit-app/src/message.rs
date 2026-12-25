//! Everything that can happen, as data.
//!
//! hideGit follows the Elm architecture, so every user intent and every completed
//! background operation arrives here as a `Message`. Nothing in `update`
//! blocks: a message returns a `Task`, the work happens off the UI thread, and
//! its result comes back as another message.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::conflicts::Whole;
use hidegit_core::ask::Secret;
use hidegit_core::conflict::{ConflictFile, Resolution};
use hidegit_core::gather::Unmovable;
use hidegit_core::graph::Checkpoints;
use hidegit_core::model::{
    Commit, CommitDetail, Diff, Divergence, Head, ObjectId, Refs, Remote, RepoState, StashEntry,
    Stretch, Submodule, Worktree, WorktreeStatus,
};
use hidegit_core::ops::{
    BlameLine, CheckoutTarget, FetchOutcome, ForceMode, MergeOutcome, Patch, ProgressUpdate,
    PullOpts, PullOutcome, PushOutcome, RebaseAction, ResetMode, SearchResults, SequenceControl,
    SequenceOutcome, StartPoint, StashOp, StashOutcome,
};
use hidegit_core::ops::{RebasePreview, Take};
use hidegit_core::{AuthProblem, GitBackend, GitError, SigningProblem};
use hidegit_forge::{
    DeviceCode, ForgeError, GitHub, Identity, PullRequest, PullRequestDetail, RateBudget,
    SecretString,
};

use crate::asking::Asking;
use crate::state::{Prompt, PushTarget, Selection, StagingRow};

/// A failure, in the shape the UI shows it.
///
/// `GitError` is deliberately not `Clone` — it carries an `io::Error` — while
/// messages must be. The conversion happens once, at the task boundary,
/// and keeps Git's own words: `details` is what a "copy details" action puts on
/// the clipboard, and it contains the argument vector and raw stderr rather
/// than a paraphrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiError {
    pub kind: ErrorKind,
    pub summary: String,
    pub details: String,
    /// The remote that did not let anybody in, or the command that failed.
    pub about: String,
}

/// What `update` has to know about a failure besides how to show it.
///
/// A decision is made on this and never on `summary`: that is prose, and prose
/// gets reworded and translated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ErrorKind {
    /// Nothing depends on which failure it was.
    #[default]
    Other,
    /// The user stopped it. `left_a_lock` when killing `git` left an
    /// `index.lock` behind, which hideGit names rather than deletes.
    Cancelled { left_a_lock: bool },
    /// This machine has nowhere to keep a token.
    NoKeychain,
    /// The system has nothing to ask for a folder with.
    NoFolderPicker,
    /// A file changed on disk since it was read, and was not written over.
    FileChanged,
    /// The folder, or what it is in, is not a repository.
    NotARepository,
    /// It belongs to another user.
    NotOwned,
    /// Its own configuration has its files in another folder.
    FilesElsewhere,
    /// Something is where a repository was to be put.
    InTheWay,
    /// A name that no folder of a workspace can have.
    BadPlace,
    /// The list of a workspace is not written as one.
    BrokenList,
    /// A repository that stays where it is.
    Unmovable(Unmovable),
    /// The forge does not accept the token.
    SignedOut,
    /// The forge knows hideGit there, and does not let it do this.
    NotPermitted,
    /// A commit or a tag had to be signed, and could not be.
    Signing(SigningProblem),
    /// A forced push would have thrown away commits of somebody else.
    LeaseRefused,
    /// A `git` command failed, and there is nothing to add to what it said. Which one is
    /// said in the language of the interface.
    Command,
    /// A remote did not let anybody in. What to do about it is said in the language
    /// of the interface, over what Git said.
    Auth(AuthProblem),
}

impl UiError {
    /// A failure nothing but the user has to tell from any other.
    pub fn new(summary: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Other,
            summary: summary.into(),
            details: details.into(),
            about: String::new(),
        }
    }
}

impl From<GitError> for UiError {
    fn from(error: GitError) -> Self {
        let kind = match &error {
            GitError::Cancelled { stale_lock } => ErrorKind::Cancelled {
                left_a_lock: stale_lock.is_some(),
            },
            GitError::FileChanged(_) => ErrorKind::FileChanged,
            GitError::NotARepository(_) => ErrorKind::NotARepository,
            GitError::NotOwned(_) => ErrorKind::NotOwned,
            GitError::FilesElsewhere(_) => ErrorKind::FilesElsewhere,
            GitError::InTheWay(_) => ErrorKind::InTheWay,
            GitError::BadPlace(_) => ErrorKind::BadPlace,
            GitError::BrokenList(_) => ErrorKind::BrokenList,
            GitError::Unmovable(_, why) => ErrorKind::Unmovable(*why),
            GitError::Auth(auth) => ErrorKind::Auth(auth.problem),
            GitError::LeaseRefused { .. } => ErrorKind::LeaseRefused,
            GitError::Signing(signing) => ErrorKind::Signing(signing.problem),
            GitError::Command { .. } => ErrorKind::Command,
            _ => ErrorKind::Other,
        };
        let details = match &error {
            GitError::Command {
                argv,
                status,
                stderr,
            } => format!(
                "git {}\nexit status: {}\n\n{stderr}",
                argv.join(" "),
                status.map_or_else(|| "killed by a signal".to_owned(), |s| s.to_string()),
            ),
            GitError::Auth(auth) => auth.said.clone(),
            GitError::BrokenList(said) => said.clone(),
            GitError::LeaseRefused { said } => said.clone(),
            GitError::Signing(signing) => signing.said.trim().to_owned(),
            GitError::Cancelled {
                stale_lock: Some(lock),
            } => lock.display().to_string(),
            other => what_is_under(other),
        };
        let about = match &error {
            GitError::Auth(auth) => auth.remote.clone(),
            GitError::NotARepository(path)
            | GitError::FilesElsewhere(path)
            | GitError::InTheWay(path) => path.display().to_string(),
            GitError::BadPlace(name) => name.clone(),
            GitError::Command { argv, .. } => format!("git {}", subcommand(argv)),
            _ => String::new(),
        };
        // All that Git said is in the details, and once is enough.
        let summary = match &error {
            GitError::Command { .. } => format!("{about} failed"),
            other => other.to_string(),
        };

        Self {
            kind,
            summary,
            details,
            about,
        }
    }
}

/// What an error was made of, the outermost first. Its own words are the title.
fn what_is_under(error: &dyn std::error::Error) -> String {
    let causes = std::iter::successors(error.source(), |cause| cause.source());
    let causes: Vec<_> = causes.map(ToString::to_string).collect();
    causes.join("\n")
}

/// The part of a command that says what it does: `rebase` in `-c a=b rebase --continue`.
fn subcommand(argv: &[String]) -> &str {
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-c" => drop(words.next()),
            word if word.starts_with('-') => {}
            word => return word,
        }
    }
    ""
}

/// A forge failure, in the shape the UI shows it.
///
/// Kept separate from the `GitError` conversion because a forge failure is
/// nearly always recoverable and has a next action attached — sign in, install
/// the app, wait for the budget — where a `git` failure mostly wants Git's own
/// words shown verbatim.
impl From<ForgeError> for UiError {
    fn from(error: ForgeError) -> Self {
        let kind = match &error {
            ForgeError::NoKeychain => ErrorKind::NoKeychain,
            ForgeError::NotAuthenticated(_) => ErrorKind::SignedOut,
            ForgeError::NotPermitted { .. } => ErrorKind::NotPermitted,
            _ => ErrorKind::Other,
        };
        let details = match &error {
            // The one family where the `Debug` form says nothing a person can
            // act on: `DeviceFlow(Disabled)` on a clipboard is not a bug
            // report, it is a shrug.
            ForgeError::DeviceFlow(flow) => flow.next_step().to_owned(),
            // Not installed already carries the URL that fixes it, and the
            // panel offers it as a row — the detail is for a bug report, so it
            // names the repository rather than repeating the instruction.
            ForgeError::NotInstalled { repo, install_url } => {
                format!("{repo}\n{install_url}")
            }
            ForgeError::NotPermitted { said, .. } => said.clone(),
            other => what_is_under(other),
        };
        let about = match &error {
            ForgeError::NotPermitted { repo, .. } => repo.to_string(),
            _ => String::new(),
        };

        Self {
            kind,
            summary: error.to_string(),
            details,
            about,
        }
    }
}

/// Which end of the quiet-hours window an hour was chosen for.
///
/// Named rather than a bool, because "from" and "to" are not symmetrical to a
/// reader and `QuietHourChosen(true, 22)` says nothing about which is which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuietBound {
    From,
    To,
}

/// Which alert switch a [`Message::AlertToggled`] flipped.
///
/// An enum rather than a closure or a field path, because messages have to be
/// `Clone` and the shell inspects them to know when to write settings back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertToggle {
    /// The master switch.
    Enabled,
    Sound,
    ReviewRequested,
    ReviewSubmitted,
    PrCommented,
    ChecksFailed,
    ChecksPassed,
    PrConflicting,
    PrMerged,
    PrClosed,
}

impl AlertToggle {
    /// Every switch, in the order the screen lists them: how, and then about what.
    pub const ALL: [Self; 10] = [
        Self::Enabled,
        Self::Sound,
        Self::ReviewRequested,
        Self::ReviewSubmitted,
        Self::PrCommented,
        Self::ChecksFailed,
        Self::ChecksPassed,
        Self::PrConflicting,
        Self::PrMerged,
        Self::PrClosed,
    ];

    /// The catalogue key of its label, which is in the second person: these are things that
    /// happen to *you*, which is why they are worth a notification at all.
    pub fn key(self) -> &'static str {
        match self {
            Self::Enabled => "alert.enabled",
            Self::Sound => "alert.sound",
            Self::ReviewRequested => "alert.review-requested",
            Self::ReviewSubmitted => "alert.review-submitted",
            Self::PrCommented => "alert.commented",
            Self::ChecksFailed => "alert.checks-failed",
            Self::ChecksPassed => "alert.checks-passed",
            Self::PrConflicting => "alert.conflicting",
            Self::PrMerged => "alert.merged",
            Self::PrClosed => "alert.closed",
        }
    }

    pub fn get(self, prefs: &hidegit_forge::AlertPrefs) -> bool {
        match self {
            Self::Enabled => prefs.enabled,
            Self::Sound => prefs.sound,
            Self::ReviewRequested => prefs.events.review_requested,
            Self::ReviewSubmitted => prefs.events.review_submitted,
            Self::PrCommented => prefs.events.pr_commented,
            Self::ChecksFailed => prefs.events.checks_failed,
            Self::ChecksPassed => prefs.events.checks_passed,
            Self::PrConflicting => prefs.events.pr_conflicting,
            Self::PrMerged => prefs.events.pr_merged,
            Self::PrClosed => prefs.events.pr_closed,
        }
    }

    pub fn toggle(self, prefs: &mut hidegit_forge::AlertPrefs) {
        let slot = match self {
            Self::Enabled => &mut prefs.enabled,
            Self::Sound => &mut prefs.sound,
            Self::ReviewRequested => &mut prefs.events.review_requested,
            Self::ReviewSubmitted => &mut prefs.events.review_submitted,
            Self::PrCommented => &mut prefs.events.pr_commented,
            Self::ChecksFailed => &mut prefs.events.checks_failed,
            Self::ChecksPassed => &mut prefs.events.checks_passed,
            Self::PrConflicting => &mut prefs.events.pr_conflicting,
            Self::PrMerged => &mut prefs.events.pr_merged,
            Self::PrClosed => &mut prefs.events.pr_closed,
        };
        *slot = !*slot;
    }
}

/// One file blamed, with everything the view needs to render it.
///
/// A named shape rather than a tuple: four fields in a message is where a
/// reader starts counting positions to work out which is which.
#[derive(Debug, Clone)]
pub struct BlameLoad {
    pub path: PathBuf,
    /// The revision blamed, which is not necessarily `HEAD`.
    pub at: ObjectId,
    pub lines: Vec<BlameLine>,
    /// Metadata for the distinct commits `lines` point at.
    pub commits: Vec<Commit>,
}

/// A repository, opened and read far enough to render its first screen.
#[derive(Debug, Clone)]
pub struct OpenedRepository {
    pub path: PathBuf,
    pub backend: Arc<dyn GitBackend>,
    pub head: Head,
    pub refs: Refs,
    pub state: RepoState,
    pub status: WorktreeStatus,
    pub stashes: Vec<StashEntry>,
    pub remotes: Vec<Remote>,
    pub submodules: Vec<Submodule>,
    pub worktrees: Vec<Worktree>,
    /// The repository tracks something with Git LFS **and** `git lfs` is not
    /// installed. Read once, at open: neither half changes while a repository
    /// is on screen, and a toast that reappeared on every file save would be
    /// worse than the problem it reports.
    pub needs_lfs: bool,
    /// What it is part of. Looked for on the way in, because what is shown first
    /// depends on it.
    pub workspace: Option<hidegit_core::Workspace>,
    pub areas: Vec<PathBuf>,
    pub total: usize,
    pub first_page: Vec<Commit>,
}

/// One page of history, and whether more follows.
#[derive(Debug, Clone)]
pub struct Page {
    /// The reading of history that it is a page of.
    pub reading: u64,
    pub commits: Vec<Commit>,
    pub more: bool,
    /// History was put in order again meanwhile, and this does not go on from the page
    /// before it.
    pub is_other: bool,
}

/// What a drag on a pane divider does, from press to release.
///
/// Its own enum rather than four variants on [`Message`], because the same four
/// are needed on [`RepoMessage`] too and writing them twice is how the two
/// copies end up meaning different things.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LayoutMessage {
    /// A divider was pressed, carrying the size of the space it divides — which
    /// only the view that laid it out can know.
    Grabbed(crate::layout::Split, f32),
    /// The pointer moved, to this `x` of the window. Only sent while a divider is
    /// held.
    Dragged(f32),
    /// The pointer was released, wherever it happened to be.
    Released,
    /// A divider was double-clicked: put it back where it shipped.
    Reset(crate::layout::Split),
    /// Whether the history takes the whole window, or the column beside the
    /// commit.
    HistoryWidened(bool),
}

#[derive(Debug, Clone)]
pub enum Message {
    /// `Cmd+O`: ask for a repository with the platform's own picker.
    OpenDialogRequested,
    /// Whether the diff on screen has room for only one column, which its window knows.
    DiffFitted {
        is_narrow: bool,
    },
    /// The confirmation dialog was accepted, dismissed, or never raised.
    ConfirmationAccepted,
    ConfirmationDismissed,
    /// An item was chosen: the sheet closes and its message is dispatched.
    ///
    /// Wrapped rather than dispatched directly so closing the sheet happens in
    /// one place. Without it, choosing an action leaves the sheet sitting over
    /// whatever the action produced — including a toast reporting that it failed.
    SheetChosen(Box<Message>),
    /// `↑` / `↓` in a sheet.
    SheetStepped(i32),
    /// `Enter` in a sheet: choose the highlighted row, if one is highlighted.
    SheetAccepted,
    SheetDismissed,
    /// `Cmd+Shift+O`: ask what to clone. A message of its own because its prompt
    /// has text in it, which only `update` can look up.
    ClonePromptRequested,
    /// Raises a modal that collects text before acting.
    PromptRequested(Box<Prompt>),
    /// A prompt field changed, by index.
    PromptChanged(usize, String),
    /// `Enter`, or the prompt's own button. `update` turns the prompt's kind and
    /// its current values into the message that does the work.
    /// `Tab` in a prompt: move to the next field, wrapping.
    PromptFieldStepped,
    PromptAccepted,
    PromptDismissed,
    OpenRepository(PathBuf),
    RepositoryOpened(Box<Result<OpenedRepository, UiError>>),
    /// An open in flight reached a new step.
    OpeningProgress(u64, crate::state::OpenPhase),
    /// An open in flight is over, whichever way it went. Separate from
    /// `RepositoryOpened` so that message keeps its shape, and sent after it, so
    /// the banner clears once the repository is actually on screen.
    OpeningFinished(u64),
    /// It has been on screen for a moment, and hideGit is still there.
    OpeningProven(u64),
    /// A URL to clone. The destination is asked for next, with the platform's own
    /// picker — pointing at a folder beats typing a path.
    CloneRequested(String),
    /// The URL and the folder the user picked. `None` means they cancelled.
    CloneDestinationPicked(String, Option<PathBuf>),
    /// Nobody was asked for a folder, and why.
    FolderPickerFailed(String),
    /// Progress from the clone in flight.
    CloneProgress(ProgressUpdate),
    /// Git or `ssh` wants to know something of whoever started an operation.
    Asked(Box<Asking>),
    /// The question of that number is answered. Another can have taken its place since,
    /// and a password must not go to that one.
    Answered(u64, Secret),
    /// The server that the question of that number is about is the right one.
    Trusted(u64),
    /// No answer to the one on screen, and no operation.
    AnswerRefused,
    /// Nobody waits for the answer to that one any more.
    AskedTooLong(u64),
    /// The clone ended. On success its path is opened.
    CloneFinished(Box<Result<PathBuf, UiError>>),
    /// The Cancel button on the clone banner.
    CloneCancelled,
    /// `Cmd+1` … `Cmd+9`, or a click on a tab.
    RepositorySelected(usize),
    /// Takes one that is not open off the list. Its folder stays.
    RepositoryForgotten(PathBuf),
    CloseRepository(usize),
    Repo(usize, RepoMessage),
    /// What came of something begun for the repository with this serial number, which
    /// may have another place in the list by now, or none.
    Begun(u64, Box<Message>),
    ToastDismissed(u64),
    /// Puts a failure's details on the clipboard.
    ///
    /// `UI_SPEC` has asked for this since M1 and it was never built, so the one
    /// thing a bug report needs — the argument vector, Git's own stderr, the
    /// forge's own message — could be read on screen and not taken anywhere.
    ToastCopied(u64),

    /// `Cmd+,`, or the toolbar.
    SettingsRequested,
    SettingsDismissed,
    /// A theme was picked. Applied immediately — a theme you have to restart to
    /// see is a theme you cannot choose between.
    ThemeChosen(String),
    /// One alert switch was flipped.
    AlertToggled(AlertToggle),
    /// What was too much to show at once can be shown.
    HeldNotificationsDue,
    /// Somebody wants to see a notification.
    TestNotificationRequested,
    /// A notification was clicked, which was about this.
    NotificationClicked(hidegit_forge::Subject),
    /// Quiet hours were turned on or off.
    QuietHoursToggled,
    /// One end of the quiet-hours window was set to an hour.
    QuietHourChosen(QuietBound, u8),
    /// A repository was muted or unmuted, keyed as `owner/name`.
    /// A chord prefix was pressed, and the next key completes it.
    ChordStarted(char),
    /// The key after a chord prefix did not complete one.
    ChordCancelled,
    /// A chord completed. Clears the pending prefix and dispatches what it
    /// meant, so the chord and the shortcut run the same message.
    ChordResolved(Box<Message>),
    /// The command palette was asked for.
    PaletteRequested,
    /// …and dismissed.
    PaletteDismissed,
    /// The palette's query changed.
    PaletteQueryChanged(String),
    /// The palette selection moved by this many rows.
    PaletteStepped(i32),
    /// The selected command was chosen.
    PaletteAccepted,
    /// The keyboard shortcut reference was asked for.
    ShortcutsRequested,
    /// …and dismissed.
    ShortcutsDismissed,
    /// Panic reports were switched on or off.
    PanicReportsToggled,
    /// The update check was switched on or off.
    UpdateCheckToggled,
    /// The window should — or should no longer — reopen where it was left.
    RememberGeometryToggled,
    ReduceMotionToggled,
    /// The editors and terminals that are installed here.
    ToolsFound(crate::tools::Installed),
    /// Which one to open things with, by its name in `config.toml`.
    ToolChosen(crate::tools::Kind, String),
    GitChosen(hidegit_core::program::Preference),
    /// The `git` in use from now on, or `None` when none would do and the one
    /// before it stays.
    GitFound(Option<hidegit_core::program::Git>),
    RepositoryMuteToggled(String),

    /// A divider was grabbed, dragged or released, or the history widened. The
    /// application's and not a repository's: the column is as wide whichever one
    /// is in front.
    Layout(LayoutMessage),

    // ---- the forge ----
    /// The client exists, and a stored session was restored if there was one.
    ///
    /// `Ok(None)` is a first run, not a failure. The client arrives with it
    /// rather than being built on the UI thread, because building it reads the
    /// keychain.
    ForgeClientBuilt(Arc<GitHub>, Box<Result<Option<Identity>, UiError>>),
    /// Opens the settings where one signs in, and out.
    ConnectRequested,
    /// Start the device flow.
    DeviceFlowRequested,
    /// GitHub issued a code. Raised from inside the flow, which keeps polling
    /// afterwards — so this arrives *while* `ForgeConnected` is still pending,
    /// which is the whole reason it is a message of its own.
    DeviceCodeIssued(Box<DeviceCode>),
    /// Back to the ways to sign in.
    ///
    /// Does **not** cancel the flow: who approves the code after all is signed in.
    DeviceCodeDismissed,
    /// A pasted token.
    TokenSubmitted(SecretString),
    ForgeConnected(Box<Result<Identity, UiError>>),
    /// Signs out. Nothing is lost by it, and the button says what it does.
    DisconnectRequested,
    ForgeSignedOut(Box<Result<(), UiError>>),
    /// Hand a URL to the platform's browser.
    OpenUrl(String),
    /// It did not open. Reported, because a control that looks like it worked
    /// and did not is worse than one that says it could not.
    OpenUrlFailed(Box<UiError>),
    /// The window gained or lost focus, which is what decides how often
    /// hideGit polls. A minimised window asking every minute is exactly what
    /// the interval table exists to prevent.
    WindowFocused(bool),
    /// The repositories around the ones that are open.
    Workspace(Box<crate::workspaces::WorkspaceMessage>),
    /// Hearing of a newer hideGit, and getting it.
    Update(Box<crate::updates::UpdateMessage>),
}

impl Message {
    /// Whether this is the message that says nothing happened.
    ///
    /// Dismissing a toast that was never raised is how a key bound to nothing
    /// answers, and a view has to be able to tell, to leave the key to whatever
    /// else might want it.
    pub fn is_nothing(&self) -> bool {
        matches!(self, Self::ToastDismissed(u64::MAX))
    }
}

#[derive(Debug, Clone)]
pub enum RepoMessage {
    // ---- user intent ----
    Selected(Selection),
    /// A wheel or trackpad scroll, in rows. Positive scrolls toward older
    /// history. Rows, because how tall one is depends on the view.
    GraphScrolled(f32),
    /// The scrollbar was dragged, as a fraction of the way through history.
    ///
    /// A fraction rather than a row, because that is what the thumb's position
    /// actually means: the widget knows where the pointer is and the state
    /// knows how many commits there are, and neither should have to learn the
    /// other's units.
    GraphScrolledTo(f32),
    /// Arrow keys: move the selection by rows, scrolling to keep it visible.
    SelectionMoved(i32),
    /// `Cmd+D`: unified ⇄ side-by-side.
    DiffModeToggled,
    /// `J` / `K`: next or previous hunk.
    HunkStepped(i32),
    FileSelected(usize),
    /// A row in the staging view: which list it came from, and where in it.
    StagingRowSelected(StagingRow),
    /// `Space`: stage what is not staged, unstage what is.
    ///
    /// Does not act directly. Focus is known only to the field that has it, so
    /// whether a field is being typed into has to be *asked* — the answer comes
    /// back as [`RepoMessage::StageToggleResolved`].
    StageToggleRequested,
    /// The focus query answered: `true` when no text input holds focus, so the
    /// key belongs to the file list rather than to something being typed.
    StageToggleResolved(bool),
    /// The checkbox of these files: whether they go into the next commit.
    Ticked(Vec<PathBuf>, bool),
    /// What was ticked is in the index, or could not be put there.
    TicksWritten(Box<Result<(), UiError>>),
    /// The button of the open file: stages it, whatever the others are.
    StageRequested(Vec<PathBuf>),
    /// The same, with the repositories among them accepted as what they are.
    StageConfirmed(Vec<PathBuf>),
    UnstageRequested(Vec<PathBuf>),
    /// `Cmd+Backspace`: discard whatever row is selected. Confirms, like every
    /// other route to discarding does.
    DiscardSelectedRequested,
    /// The file filter above a commit's file list changed.
    FileFilterChanged(String),
    /// Changed lines by hunk and index, all ticked or all not. For the commit, or for
    /// the next patch while the index is what is committed.
    LinesPicked(Vec<(usize, usize)>, bool),
    /// `[Stage hunk]`, by hunk index.
    HunkStageRequested(usize),
    /// Acts on exactly the lines picked out so far.
    SelectedLinesStageRequested,
    /// Asks to throw one hunk away. Like every discard, it raises a
    /// confirmation.
    HunkDiscardRequested(usize),
    /// Asks to throw away exactly the lines picked out so far.
    SelectedLinesDiscardRequested,
    /// The confirmation was accepted. It carries the patch it described, so that
    /// a refresh in between cannot change what is thrown away.
    PatchDiscardConfirmed(Box<Patch>),
    // ---- the commit composer ----
    SubjectChanged(String),
    BodyChanged(String),
    AmendToggled(bool),
    /// The commit that amending would replace, for its message. `None` when there
    /// is none yet.
    AmendedRead(Box<Result<Option<Commit>, UiError>>),
    SignOffToggled(bool),
    /// A text field gained or lost focus. Bare-letter shortcuts are suppressed
    /// while it holds it.
    EditingChanged(bool),
    /// `Cmd+Shift+Enter`: commit, then push what was just committed.
    ///
    /// Two operations rather than one, so a commit that succeeds is kept even
    /// when the push that follows fails — which is the common case, since the
    /// push is the half that needs a network and a credential.
    CommitAndPushRequested,
    /// `Cmd+Enter`, or the Commit button.
    CommitRequested,
    /// The Commit button when nothing is staged: stage every change, then commit.
    ///
    /// Its own message because `CommitRequested` must keep meaning *what is
    /// staged*. Only a button that says "all" sends this one.
    CommitAllRequested,
    /// The same, with the repositories in it accepted as what they are.
    CommitAllConfirmed,
    /// The commit landed; its id is read back rather than assumed, because a
    /// hook or a signature can change what was actually recorded.
    Committed(Box<Result<ObjectId, UiError>>),
    /// Take back the commit that was just made, keeping its changes staged and
    /// putting its message back.
    ///
    /// Not confirmed: nothing is lost, and committing again redoes it.
    UndoCommitRequested,
    /// Diffs of the working directory that were missing, and which question they answer.
    DiffsRead(u64, Box<Result<crate::shown_diffs::Files, UiError>>),
    /// Leaves changes of whitespace out of the diffs, or shows them again.
    WhitespaceToggled,
    /// The diff without them, and which question it answers.
    WhitespaceRead(u64, Box<Result<Diff, UiError>>),
    /// What the open file's diff has no lines for was read.
    PreviewLoaded(
        Box<crate::preview::Of>,
        Box<Result<Option<crate::preview::Content>, UiError>>,
    ),
    /// Open the repository, or this file of it, in another program.
    OpenIn(crate::tools::Kind, Option<PathBuf>),
    CommitUndone(Box<Result<(), UiError>>),
    /// Add a line to `.gitignore`. Not confirmed: the line is a change like any other.
    Ignored(hidegit_core::IgnoreRule),
    /// Asks to discard, which raises a confirmation rather than acting.
    DiscardRequested(Vec<PathBuf>),
    /// The confirmation was accepted. Only ever sent by the dialog.
    DiscardConfirmed(Vec<PathBuf>),
    /// Asks to put files back to the last commit, with what of them is staged: these, or
    /// every changed one.
    DiscardAllRequested(Option<Vec<PathBuf>>),
    DiscardAllConfirmed(Vec<PathBuf>),
    /// The graph canvas learned how tall it is, in rows.
    ViewportChanged(usize),

    // ---- branches ----
    /// Switch to a branch, a commit, or a new branch. Fails rather than
    /// discarding anything when local changes are in the way.
    CheckoutRequested(CheckoutTarget),
    /// Create a branch without switching to it.
    BranchCreateRequested {
        name: String,
        from: StartPoint,
    },
    BranchRenameRequested {
        from: String,
        to: String,
    },
    /// Asks to delete, which confirms rather than acting.
    BranchDeleteRequested {
        name: String,
    },
    /// The confirmation was accepted. `force` is only ever true because the user
    /// chose it after the safe form was refused.
    BranchDeleteConfirmed {
        name: String,
        force: bool,
    },

    // ---- worktrees ----
    /// Remove a linked worktree: the checkout and its registration.
    ///
    /// Raises a confirmation first. The directory has files in it that are not
    /// in any other checkout only if the user left them there, but it is still
    /// a directory disappearing, and that is not something to do on one click.
    WorktreeRemoveRequested {
        path: PathBuf,
    },
    /// The confirmation was accepted.
    ///
    /// `force` exists on the backend and is never true from here: the safe form
    /// runs and Git's own refusal is what reaches the user, the same shape
    /// branch deletion uses.
    WorktreeRemoveConfirmed {
        path: PathBuf,
        force: bool,
    },
    /// Ask for a directory, then check `branch` out into a new worktree there.
    ///
    /// Offered from the branch row rather than from the `WORKTREES` heading,
    /// the same way stashing is offered from the working-directory row: a
    /// worktree is made *out of* a branch, and the section is absent on every
    /// repository that has only one checkout — which is exactly the repository
    /// where somebody wants to make a second.
    WorktreeDestinationRequested(String),
    /// The picker closed. `None` means it was cancelled, which is not an event
    /// worth reporting.
    WorktreeDestinationPicked(String, Option<PathBuf>),
    /// Clear registrations whose directory is gone.
    ///
    /// Offered from the stale row rather than from the heading, because that
    /// row is the reason to run it and a heading control would be a button
    /// whose effect is invisible until it has one.
    WorktreePruneRequested,

    // ---- submodules ----
    /// Brings one submodule to the commit the superproject records.
    ///
    /// One path rather than all of them, because that is the granularity the
    /// sidebar row acts at and "update everything" is a decision the user has
    /// not been asked to make. `init` is carried rather than always set: it is
    /// what separates setting up a submodule that has no checkout from moving
    /// one that already has.
    SubmoduleUpdateRequested {
        path: PathBuf,
        init: bool,
    },

    // ---- remotes ----
    /// `Cmd+Shift+F`, or the toolbar. Every remote, pruning as it goes.
    FetchRequested,
    /// `Cmd+Shift+P`, or the toolbar. Uses the branch's own upstream, and the
    /// user's own `pull.rebase` decides how it integrates.
    PullRequested,
    /// `Cmd+Shift+U`, or the toolbar.
    PushRequested {
        force: ForceMode,
    },
    /// Where to is settled. What was asked about goes along, because another branch
    /// can be checked out before the answer.
    PushChosen {
        force: ForceMode,
        target: PushTarget,
    },
    /// Nothing is left to ask.
    PushConfirmed {
        force: ForceMode,
        target: PushTarget,
    },
    /// A report from the operation in flight, tagged with which one.
    ///
    /// Tagged because a cancelled operation's last report can arrive after the one
    /// that replaced it has started, and it must not redraw that banner.
    OperationProgress(u64, ProgressUpdate),
    /// What is being done has taken long enough to say so, tagged with which it is.
    WorkNoticed(u64),
    /// The operation ended, tagged with which one.
    OperationFinished(u64, Box<Result<OperationOutcome, UiError>>),
    /// The Cancel button on the progress banner.
    OperationCancelled,

    // ---- the stash ----
    /// Stash, apply, pop. Dropping goes through a confirmation first.
    StashRequested(StashOp),
    /// One of those came to an end, and this says which.
    StashFinished(StashOp, Box<Result<StashOutcome, UiError>>),
    /// Asks to drop, which confirms rather than acting.
    StashDropRequested(usize),
    /// The confirmation was accepted. Only ever sent by the dialog.
    StashDropConfirmed(ObjectId),

    /// `Cmd+F`: open the commit search.
    SearchRequested,
    SearchDismissed,
    /// The query changed. Starts a debounce rather than a search: searching is
    /// a walk of the whole history, and a typed word is not a request for one
    /// search per letter.
    SearchChanged(String),
    /// A debounce timer finished. Carries the query it was started for, so a
    /// timer the user has already typed past runs nothing.
    SearchDebounceElapsed(String),
    /// Results for a query. Carries the query they answer, so a slow search for
    /// an older query cannot overwrite the results of a newer one.
    SearchFinished {
        query: String,
        results: Box<Result<SearchResults, UiError>>,
    },
    /// `↑` / `↓` in the results.
    SearchStepped(i32),
    /// `Enter`, or a click: select the commit and close.
    SearchAccepted(ObjectId),

    /// What `HEAD` was, in place of the history.
    Reflog(crate::reflog::ReflogMessage),

    /// Open the blame view for a path, at the commit being shown.
    BlameRequested {
        path: PathBuf,
        at: ObjectId,
    },
    /// The blame, and the commits its lines point at.
    BlameLoaded(Box<Result<BlameLoad, UiError>>),
    BlameDismissed,

    // ---- what Git would write over ----
    /// Which files in no commit the operation in the second one would replace. It
    /// goes ahead when there are none, and asks when there are.
    OverwritesFound(Box<Result<Vec<PathBuf>, UiError>>, Box<RepoMessage>),
    /// Goes ahead without looking, because it was looked up or allowed.
    Allowed(Box<RepoMessage>),
    /// Pulls again, with the answer to what came up the first time.
    PullAllowed(PullOpts),
    /// The same as `OverwritesFound`, for the questions that are asked anyway.
    HardResetFound {
        to: ObjectId,
        files: Vec<PathBuf>,
    },
    RebaseFound {
        onto: String,
        autosquash: bool,
        files: Vec<PathBuf>,
        /// How many merges come out flat.
        merges: usize,
    },

    // ---- history operations ----
    /// The `⋯` on a commit. `update` builds the sheet, because a sheet is an
    /// application-level `Message` and the detail pane speaks `RepoMessage`.
    CommitActionsRequested(ObjectId),
    /// One branch badge on the graph was dragged onto another.
    ///
    /// Carries short names, which is what every operation here takes and what
    /// the confirmation shows. `update` decides which operations are legal —
    /// both depend on which branch is checked out — and always asks first: the
    /// discoverability of the gesture is the point, but not at the cost of an
    /// unintended rebase.
    BranchDropped {
        source: String,
        target: String,
    },
    /// Merge a branch into the current one.
    ///
    /// Not confirmed: a merge adds a commit and can be undone by resetting, and
    /// the outcome — including a conflict — is reported rather than assumed.
    MergeRequested(String),
    MergeFinished(Box<Result<MergeOutcome, UiError>>),
    /// Asks to rebase the current branch onto `onto`, which confirms first:
    /// rebasing rewrites every commit it moves.
    ///
    /// `autosquash` hands the reordering to Git, which moves each `fixup!` and
    /// `squash!` commit under the one it names. It is carried from the request
    /// through the confirmation rather than decided afterwards, so the dialog
    /// can say which of the two is about to happen.
    RebaseRequested {
        onto: String,
        autosquash: bool,
    },
    /// The confirmation was accepted. Only ever sent by the dialog.
    RebaseConfirmed {
        onto: String,
        autosquash: bool,
    },
    /// Opens the interactive plan editor for a rebase onto this ref. Nothing
    /// runs until the plan is started.
    /// A drag began on this plan row.
    ///
    /// Arming, not moving: the row is only reordered when the pointer is
    /// released somewhere else, so pressing a row and letting go without moving
    /// selects it and changes nothing.
    PlanRowDragStarted(usize),
    /// The pointer entered this plan row while a drag was in progress.
    PlanRowDraggedOver(usize),
    /// The pointer was released, ending any drag in progress.
    PlanRowDropped,
    RebasePlanRequested(String),
    /// The commits the rebase would replay, oldest first.
    RebasePlanLoaded(Box<Result<(String, RebasePreview), UiError>>),
    /// A row in the plan was picked.
    PlanRowSelected(usize),
    /// What to do with one commit, by row.
    PlanActionChosen(usize, RebaseAction),
    /// What to call one commit, by row. The step has to be a reword to use it.
    PlanMessageChanged(usize, String),
    /// Move the selected row up (-1) or down (1).
    PlanRowMoved(i32),
    /// Run the plan as it stands.
    PlanStarted,
    /// Close the editor without running anything.
    PlanDismissed,
    CherryPickRequested(ObjectId),
    RevertRequested(ObjectId),
    /// The commit is a merge, and that it means all of it was accepted.
    MergePickConfirmed(ObjectId),
    MergeRevertConfirmed(ObjectId),
    /// Asks to reset. A hard reset confirms first; the other two do not, because
    /// they keep the work as changes.
    ResetRequested {
        to: ObjectId,
        mode: ResetMode,
    },
    /// The confirmation was accepted. Only ever sent by the dialog.
    ResetConfirmed {
        to: ObjectId,
        mode: ResetMode,
    },

    // ---- the conflict resolver ----
    /// A conflicted file was opened. The file is read and parsed off the UI
    /// thread, so this only asks for it.
    ConflictOpenRequested(PathBuf),
    /// Reads the open file again, after it changed on disk. What was decided
    /// about the conflicts that are still the same is kept.
    ConflictReadAgain,
    /// Settles the open file as a whole, and not by its parts.
    ConflictWholeRequested,
    /// A path in conflict that is settled as a whole was read.
    ConflictWholeLoaded(Box<Whole>),
    /// One side of the open path, or neither, is what is wanted.
    ConflictTaken(Take),
    /// What the working directory has is what is wanted.
    ConflictTakenAsIs,
    /// The file was read and parsed, or could not be.
    ///
    /// A parse failure is not a crash: the file may have been edited by hand
    /// into a shape Git never writes, and the honest answer is to say so and
    /// leave the file alone.
    ConflictFileLoaded(Box<Result<(PathBuf, ConflictFile), UiError>>),
    /// A preset or a hand edit for one conflict, by index.
    ConflictResolved(usize, Resolution),
    /// Takes the last decision back.
    ConflictUndone,
    /// Goes to the next conflict without a decision.
    ConflictLeftRequested,
    /// `Cmd+]` / `Cmd+[`, or the arrows on the action bar.
    ConflictStepped(i32),
    /// The Edit button: opens the result pane for typing, seeded with whatever
    /// the current resolution would produce.
    ConflictEditToggled,
    /// The result pane's text changed, and this is all of it.
    ///
    /// Only the text: where the cursor is belongs to the view, and moving it is
    /// not a decision about the conflict.
    ConflictEdited(String),
    /// Writes the resolved file and stages it, which is what ends the conflict
    /// for this path. Ordinary staging — resolving is not a special write.
    ConflictMarkedResolved,
    /// The file was written and staged.
    ConflictSaved(Box<Result<PathBuf, UiError>>),
    /// Continue, abort or skip whatever the repository is in the middle of.
    ///
    /// Abort confirms first: it throws away every resolution made so far, which
    /// is exactly the kind of thing the spec says must be unmistakable.
    SequenceControlRequested(SequenceControl),
    /// The confirmation was accepted. Only ever sent by the dialog.
    SequenceAbortConfirmed,
    /// The sequence finished, or stopped again on the next commit.
    SequenceFinished(Box<Result<SequenceOutcome, UiError>>),

    // ---- remotes and tags ----
    RemoteAddRequested {
        name: String,
        url: String,
    },
    RemoteUrlChangeRequested {
        name: String,
        url: String,
    },
    /// Asks to remove, which confirms rather than acting.
    RemoteRemoveRequested(String),
    /// The confirmation was accepted. Only ever sent by the dialog.
    RemoteRemoveConfirmed(String),
    TagCreateRequested {
        name: String,
        at: StartPoint,
        /// `Some` makes it annotated.
        message: Option<String>,
    },
    /// Asks to delete, which confirms rather than acting.
    TagDeleteRequested(String),
    /// The confirmation was accepted. Only ever sent by the dialog.
    TagDeleteConfirmed(String),
    /// Pushes one tag to a remote, through the ordinary push path.
    TagPushRequested {
        remote: String,
        name: String,
    },

    // ---- async results ----
    /// Show the history of one area only, or all of it again.
    HistoryNarrowed(Option<PathBuf>),
    /// One more stretch of history was read for the area.
    AreaRead(u64, Box<Result<Stretch, UiError>>),
    /// The same for the changes.
    ChangesNarrowed(Option<PathBuf>),
    CommitsLoaded(Box<Result<Page, UiError>>),
    /// The O(n) pass that makes scrolling to an arbitrary row cheap.
    /// With the reading of history that they are of.
    CheckpointsBuilt(u64, Checkpoints),
    DetailLoaded(Box<Result<CommitLoad, UiError>>),
    /// Both halves of the working-directory diff, loaded together because the
    /// staging view shows both lists at once.
    StatusLoaded(Box<Result<StatusLoad, UiError>>),
    /// A write finished. Carries only its failure: on success the refresh that
    /// follows is the whole result, and a toast per click would be noise.
    WriteFinished(Box<Result<(), UiError>>),
    /// Ahead/behind, loaded separately from a refresh because it costs a commit
    /// walk per tracking branch and a refresh runs on every file save.
    DivergenceLoaded(Box<Result<HashMap<String, Divergence>, UiError>>),
    /// Something changed the repository: reload what the change can have made
    /// stale.
    ///
    /// One code path for "something changed", rather than each operation
    /// remembering which views it invalidated — but carrying *what* changed,
    /// because rereading history costs about a second on a large repository and
    /// a file save cannot have moved a ref.
    RepositoryChanged(hidegit_core::watch::Change),
    /// The reread that `RepositoryChanged` asked for, applied in place.
    Refreshed(Box<Result<Refreshed, UiError>>),

    // ---- pull requests ----
    /// Ask the forge for this repository's open pull requests.
    PrsRefreshRequested,
    /// In a fork: show the pull requests of the fork itself, or those of the project.
    PrsOfForkChosen(hidegit_forge::ForkShows),
    /// The answer to the poll of that number.
    PrsLoaded(u64, Box<Result<PrsLoad, UiError>>),
    /// A pull request of yours that is no longer open, loaded to find out
    /// *how* it ended.
    ///
    /// A poll asks only for open ones, so an ending arrives as an absence and
    /// an absence cannot say whether it was merged or closed. Those are
    /// different events, so each disappearance costs one more request — a
    /// handful a day, not one per poll.
    PrEndingLoaded(u64, Box<Result<PullRequestDetail, UiError>>),
    /// A pull request row. Loads its detail into the detail pane.
    PrDetailLoaded(Box<Result<PullRequestDetail, UiError>>),
    /// Open one in the browser — the trait is narrow, and everything past
    /// reading a pull request is the forge's own website's job.
    PrOpenRequested(u64),
    /// Open a pull request from the current branch into `base`.
    PrCreateRequested {
        head: String,
        base: String,
        title: String,
        body: String,
    },
    /// It opened. The number is selected so the next poll has somewhere to put
    /// its state, and the browser is *not* opened on the user's behalf — that
    /// is an action, and it belongs to the row's own control.
    PrCreated(Box<Result<PullRequest, UiError>>),
    /// There was one between the two branches already.
    PrFound(Box<PullRequest>),
    /// hideGit may not open one here. The page to do it on is filled in.
    PrToBrowser(String),
}

/// How a network operation ended.
///
/// One message for all three, because the banner, the refresh and the error path
/// are the same for each; only what gets *reported* on success differs, and mostly
/// nothing is — the refresh that follows is the result.
#[derive(Debug, Clone)]
pub enum OperationOutcome {
    Fetched(FetchOutcome),
    /// And how it was asked for, to go on from a question.
    Pulled(PullOutcome, PullOpts),
    Pushed(PushOutcome),
    /// A submodule update, and whether the submodule actually ended up where
    /// the superproject says it should be.
    ///
    /// `settled` is carried because `git submodule update` reports success for
    /// a submodule it left exactly as it found it — so "the operation
    /// succeeded" is not the same claim as "the submodule is now current", and
    /// the user is owed the second one.
    SubmodulesUpdated {
        path: PathBuf,
        settled: bool,
    },
}

/// A commit and its diff, loaded together because the detail pane shows both.
#[derive(Debug, Clone)]
pub struct CommitLoad {
    pub id: ObjectId,
    pub detail: CommitDetail,
    pub diff: Diff,
}

/// Everything a refresh rereads.
///
/// Deliberately not `OpenedRepository`: opening *creates* a repository entry,
/// refreshing *updates* one. Conflating them is how a write ends up appending a
/// second copy of the repository and throwing away the user's scroll position.
#[derive(Debug, Clone)]
pub struct Refreshed {
    pub head: Head,
    pub refs: Refs,
    pub state: RepoState,
    /// Left out while the working directory is on screen, which reads it with its diffs.
    pub status: Option<WorktreeStatus>,
    pub stashes: Vec<StashEntry>,
    pub remotes: Vec<Remote>,
    pub submodules: Vec<Submodule>,
    pub worktrees: Vec<Worktree>,
    pub areas: Vec<PathBuf>,
    pub total: usize,
    pub first_page: Vec<Commit>,
}

/// What a poll produced.
///
/// `NotInstalled` is a variant rather than an error because it is not one: the
/// token is good, the request succeeded, and the answer is that hideGit cannot
/// see this repository. It persists until somebody installs the app, it is
/// about this repository rather than about the session, and it carries the URL
/// that fixes it — none of which a toast can express.
#[derive(Debug, Clone)]
pub enum PrsLoad {
    /// Not the pull requests yet, but whose they are.
    Lineage(crate::forge::Lineage),
    Loaded {
        items: Vec<PullRequest>,
        /// What is left of the API budget, which is what the scheduler widens
        /// its interval on. It rides on the result rather than being asked for
        /// separately — see ADR-0006.
        budget: RateBudget,
    },
    NotInstalled {
        install_url: String,
    },
    /// It is known there, and may not read pull requests.
    NotPermitted {
        settings_url: String,
        said: String,
    },
}

/// The working directory, and both of its diffs.
///
/// One unit of work rather than three messages: the staging view is not usable
/// until all of it has arrived, and showing the lists before the diffs would
/// flash an empty pane next to a populated one.
#[derive(Debug, Clone, Default)]
pub struct StatusLoad {
    pub status: WorktreeStatus,
    pub staged: Diff,
    pub unstaged: Diff,
    /// These two are read from the index as well, which is written without anything
    /// else in the repository being another.
    pub submodules: Vec<Submodule>,
    pub areas: Vec<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_its_kind_whatever_its_words_become() {
        let kind = |error: GitError| UiError::from(error).kind;
        assert_eq!(
            kind(GitError::Cancelled { stale_lock: None }),
            ErrorKind::Cancelled { left_a_lock: false }
        );
        assert_eq!(
            kind(GitError::Cancelled {
                stale_lock: Some("/repo/.git/index.lock".into()),
            }),
            ErrorKind::Cancelled { left_a_lock: true }
        );
        assert_eq!(
            UiError::from(ForgeError::NoKeychain).kind,
            ErrorKind::NoKeychain
        );

        // Git's own words can say anything, and used to be able to pass for a
        // cancellation: a branch can be called that.
        let refused = GitError::Command {
            argv: vec!["push".to_owned()],
            status: Some(1),
            stderr: "! [rejected] cancelled -> cancelled".to_owned(),
        };
        let refused = UiError::from(refused);
        assert_eq!(refused.kind, ErrorKind::Command);
        assert_eq!(
            refused.summary, "git push failed",
            "and once is enough for them"
        );
        assert!(refused.details.contains("cancelled -> cancelled"));
    }

    /// A folder that is no repository was shown as `NotARepository("/there")`.
    #[test]
    fn no_error_is_shown_in_the_words_of_the_code() {
        let nothing = UiError::from(GitError::NotARepository("/there".into()));
        assert_eq!(nothing.summary, "/there is not a Git repository");
        assert_eq!(nothing.details, "");

        let source = Box::new(std::io::Error::other("the disk is gone"));
        let context = "could not read the index";
        let under = UiError::from(GitError::Gix { context, source });
        assert_eq!(under.summary, context);
        assert_eq!(under.details, "the disk is gone");
    }
}
