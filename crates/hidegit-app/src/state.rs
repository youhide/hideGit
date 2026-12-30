//! Application state.
//!
//! Shaped as `docs/UI_SPEC.md#application-state` describes it, including the
//! parts M1 does not use yet: `repos` is a vector with an `active` index from
//! the start, because multi-repository tabs are M6 and retrofitting them into a
//! single-repository shape would be a rewrite rather than an addition.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::areas::Below;
use crate::asking::Asking;
use crate::commands::Front;
use crate::conflicts::Whole;
use crate::counted::Counted;
use hidegit_core::conflict::{ConflictFile, ConflictRegion, Resolution, Segment};
use hidegit_core::graph::{Checkpoints, GraphLayout, LaneState, layout_window};
use hidegit_core::model::{
    Commit, CommitDetail, Diff, Divergence, Head, ObjectId, Refs, Remote, RepoState, StashEntry,
    Submodule, Worktree, WorktreeStatus,
};
use hidegit_core::ops::{
    BlameLine, CancelToken, ProgressUpdate, RebaseAction, RebasePlan, RebasePreview, RebaseStep,
    SearchHit, SearchResults, StartPoint,
};
use hidegit_core::reword::Messages;
use hidegit_core::{AuthProblem, GitBackend, SigningProblem};
use hidegit_forge::{
    Activity, Alert, AlertPrefs, DeviceCode, ForkPrefs, ForkShows, GitHub, Identity, Notifier,
    PrRole, Project, PullRequest, PullRequestDetail, RepoRef, Schedule, Watcher,
};

use crate::forge::{Lineage, Origin};
use crate::i18n::Catalogue;
use crate::message::{ErrorKind, Message, RepoMessage, UiError};
use crate::theme::Theme;
use crate::updates::UpdateMessage;
use crate::workspaces::making::{Gathering, Pick, why_not};
use crate::workspaces::pulls::Proposal;
use crate::workspaces::tasks::{Plan, Starting};

/// How many commits one background load fetches.
///
/// Large enough that a page is worth a task, small enough that the first
/// screenful appears without waiting for a full traversal.
pub const PAGE_SIZE: usize = 2_000;

/// Rows laid out beyond the viewport, so a fast scroll does not reveal a gap
/// before the next frame.
pub const OVERSCAN: usize = 16;

/// The height of a graph row, in logical pixels.
///
/// Fixed on purpose: it is what lets a scroll position map to a row index
/// arithmetically, and that arithmetic is what keeps scrolling a
/// 100,000-commit history cheap. Variable heights would allow richer rows and
/// cost exactly that.
pub const ROW_HEIGHT: f32 = 24.0;

/// What the detail pane is showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// The repositories of the workspace that this one is around.
    Overview,
    /// The staging view: what is staged, changed and untracked right now.
    WorkingDirectory,
    Commit(ObjectId),
    /// A stash entry, by position from the top.
    ///
    /// Carries the index rather than the commit id because the index is what every
    /// stash subcommand takes, and it is what the list is keyed by. The id is
    /// looked up from `stashes` when the diff is loaded.
    Stash(usize),
    /// A pull request, by number.
    ///
    /// The number rather than a position, because the list is reordered by every
    /// poll and a position would select a different pull request each time one
    /// is updated.
    PullRequest(u64),
}

/// Unified or side-by-side, remembered per user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiffMode {
    #[default]
    Unified,
    SideBySide,
}

impl DiffMode {
    pub fn toggled(self) -> Self {
        match self {
            DiffMode::Unified => DiffMode::SideBySide,
            DiffMode::SideBySide => DiffMode::Unified,
        }
    }
}

/// The detail pane's contents.
#[derive(Debug, Clone, Default)]
pub enum DetailPane {
    #[default]
    Empty,
    Loading,
    Commit {
        detail: Box<CommitDetail>,
        diff: Box<Diff>,
        /// Which file's diff is expanded.
        file: usize,
    },
    /// The staging view. Both diffs are held at once because the pane shows
    /// both lists, and a file can legitimately appear in each.
    WorkingDirectory {
        staged: Box<Diff>,
        unstaged: Box<Diff>,
        /// Which row of the combined list is open, if any.
        selected: Option<StagingRow>,
        /// Changed lines picked out of the open file's diff, as `(hunk, line)`
        /// indices. Cleared whenever the open row changes, because the indices
        /// mean nothing against a different diff.
        lines: BTreeSet<(usize, usize)>,
    },
    /// A pull request, read from the forge rather than from the repository.
    PullRequest(Box<PullRequestDetail>),
    Failed(UiError),
}

/// The forge session, which is application-wide rather than per repository.
///
/// One token signs you in to every repository you have open, so this does not
/// live on `OpenRepo` — and a second repository from the same host must not
/// prompt for a second sign-in.
#[derive(Debug, Default)]
pub struct ForgeSession {
    /// Built at boot; `None` only before the first task has run.
    pub client: Option<Arc<GitHub>>,
    /// Who the stored token belongs to. `None` means signed out.
    pub identity: Option<Identity>,
    /// How far signing in has come.
    pub sign_in: SignIn,
    /// Set when there is no OS keychain.
    ///
    /// Forge features are disabled rather than downgraded to a file, so the UI
    /// has to say which of the two it is: "sign in" and "hideGit cannot store a
    /// token on this machine" call for entirely different next actions.
    pub no_keychain: bool,
    /// How many polls there have been, which numbers them.
    pub polls: u64,
}

/// Signing in, as the settings show it.
#[derive(Debug, Clone, Default)]
pub enum SignIn {
    #[default]
    Idle,
    /// GitHub has been asked and has not answered.
    Asking,
    /// The code to type on its page, while hideGit waits for that.
    Code(DeviceCode),
    /// It was refused, or could not be asked.
    Refused(crate::message::UiError),
}

impl ForgeSession {
    pub fn login(&self) -> Option<&str> {
        self.identity
            .as_ref()
            .map(|identity| identity.login.as_str())
    }

    pub fn is_connected(&self) -> bool {
        self.identity.is_some()
    }
}

/// Pull requests for one repository.
#[derive(Debug, Default)]
pub struct PrPanel {
    /// Whose pull requests these are, and where a new one goes.
    ///
    /// `None` when no remote names one — a repository with only a local remote
    /// has no pull requests to have, which is different from having none.
    pub repo: Option<RepoRef>,
    /// What the remotes name, and the project that is a fork of. `repo` is one of the two.
    pub origin: Origin,
    /// The last successful poll's list, kept across a failed one so the panel
    /// can go stale rather than empty.
    pub items: Vec<PullRequest>,
    pub state: PrState,
    /// When to ask next: the interval, the backoff and the budget.
    pub schedule: Schedule,
    /// What was seen last time, so a poll produces *transitions* rather than
    /// state. Per repository, because the numbers are.
    pub watcher: Watcher,
    /// The polls that have not been answered.
    pub asked: BTreeSet<u64>,
}

impl PrPanel {
    /// Whether the answer to a poll still counts. One that comes after the answer to
    /// a later poll is older than what is known: compared with it, everything would
    /// have changed back, and be news again next time.
    pub fn takes(&mut self, answer: u64) -> bool {
        let counts = self.asked.contains(&answer);
        if counts {
            self.asked = self.asked.split_off(&(answer + 1));
        }
        counts
    }

    /// Starts again for somebody else, who has other roles. That difference is not
    /// news, and neither is what was asked for the one before.
    pub fn forget(&mut self) {
        self.watcher.reset();
        self.asked.clear();
        if self.origin.lineage == Lineage::Unknown {
            self.origin.lineage = Lineage::Unasked;
        }
    }

    /// Decides whose pull requests are shown, and says whether that is another repository
    /// than before. Its numbers mean other pull requests then, so nothing is kept.
    pub fn settle(&mut self, forks: &ForkPrefs, login: Option<&str>) -> bool {
        let now = self.origin.chosen(forks, login).map(|project| project.repo);
        if self.repo == now {
            return false;
        }
        self.repo = now;
        self.items.clear();
        self.watcher.reset();
        self.asked.clear();
        self.state = PrState::Idle;
        true
    }

    /// The branch of `repo` that others are merged into, where GitHub has said it.
    pub fn trunk(&self) -> Option<String> {
        self.project_shown()?.trunk
    }

    /// The project that the repository is a fork of, if that is the one shown.
    pub fn project_shown(&self) -> Option<Project> {
        let project = self.origin.project()?;
        (self.repo.as_ref() == Some(&project.repo)).then_some(project)
    }

    /// The two that there are to choose from, in a fork.
    pub fn fork(&self) -> Option<ForkChoice> {
        let (project, fork) = (self.origin.project()?.repo, self.origin.own.clone()?);
        Some(ForkChoice {
            shows_own: self.repo.as_ref() == Some(&fork),
            project,
            fork,
        })
    }

    pub fn find(&self, number: u64) -> Option<&PullRequest> {
        self.items.iter().find(|pr| pr.number == number)
    }

    /// The pull requests under each heading, strongest role first.
    ///
    /// A pull request appears once, under its strongest role, because listing
    /// one you wrote *and* were assigned to under two headings would make the
    /// panel's counts disagree with its contents.
    pub fn grouped(&self) -> Vec<(PrRole, Vec<&PullRequest>)> {
        [PrRole::Author, PrRole::Reviewer, PrRole::Assignee]
            .into_iter()
            .filter_map(|role| {
                let items: Vec<&PullRequest> = self
                    .items
                    .iter()
                    .filter(|pr| pr.primary_role() == Some(role))
                    .collect();
                (!items.is_empty()).then_some((role, items))
            })
            .collect()
    }
}

/// In a fork: the pull requests of the project, or those of the fork itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkChoice {
    pub project: RepoRef,
    pub fork: RepoRef,
    /// Whether those of the fork are the ones on screen.
    pub shows_own: bool,
}

impl ForkChoice {
    /// Whose are on screen, in a line.
    pub fn said(&self, text: &Catalogue) -> String {
        self.fill("pr.fork.shows-project", "pr.fork.shows-own", text)
    }

    /// The name of what [`Self::other`] does.
    pub fn offer(&self, text: &Catalogue) -> String {
        self.fill("pr.fork.show-own", "pr.fork.show-project", text)
    }

    /// Shows those of the other one.
    pub fn other(&self) -> RepoMessage {
        RepoMessage::PrsOfForkChosen(match self.shows_own {
            true => ForkShows::Project,
            false => ForkShows::Own,
        })
    }

    fn fill(&self, project: &str, own: &str, text: &Catalogue) -> String {
        let key = if self.shows_own { own } else { project };
        text.fill(key, &[("project", &self.project), ("fork", &self.fork)])
    }
}

/// What the panel last learned.
///
/// The four non-empty states read almost alike in a sidebar and mean entirely
/// different things, which is why they are distinct rather than a bool and a
/// list: "not signed in", "signed in but hideGit cannot see this repository",
/// "nothing open", and "this is what it looked like before the network went".
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum PrState {
    /// Nothing has been asked for — no forge repository, or not signed in.
    #[default]
    Idle,
    Loading,
    Loaded,
    /// Authenticated, but the app is not installed on this repository.
    NotInstalled {
        install_url: String,
    },
    /// The app is there, and was not given leave to read pull requests.
    NotPermitted {
        settings_url: String,
        /// Why, in the words of the forge.
        said: String,
    },
    /// The last poll failed. `items` still holds the previous result.
    Stale(String),
}

/// A row in the staging view, identifying which list it came from.
///
/// The list matters as much as the path: the same file can sit in `staged` and
/// in `unstaged` at once, showing a different diff and offering a different
/// action in each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StagingRow {
    pub section: Section,
    pub index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Staged,
    Unstaged,
    Untracked,
    Conflicted,
}

/// A destructive action, waiting to be confirmed.
///
/// `UI_SPEC` is explicit that these name what will be lost rather than asking
/// a generic "are you sure?", so the body is built by whoever raises it and
/// carries the count and the paths.
#[derive(Debug, Clone)]
pub struct Confirmation {
    pub title: String,
    pub body: String,
    /// The verb on the button that goes ahead — "Discard", never "OK".
    pub confirm_label: String,
    /// Dispatched if the user accepts. Nothing happens until then.
    pub action: Box<Message>,
}

impl Confirmation {
    /// Whether something is lost by it. Some questions are only about what one may not
    /// expect, and what is new here counts as a loss until it is named.
    pub fn loses(&self) -> bool {
        !matches!(
            &*self.action,
            Message::Repo(
                _,
                RepoMessage::MergePickConfirmed(_)
                    | RepoMessage::MergeRevertConfirmed(_)
                    | RepoMessage::StageConfirmed(_)
                    | RepoMessage::CommitAllConfirmed
            )
        )
    }
}

/// A list of things that can be done to one item.
///
/// Deliberately a **centred card, not a positioned context menu.** The toolkit
/// gives a button's press no cursor coordinates and has no popover widget, so
/// anchoring a menu where the click happened would mean writing a custom
/// widget with its own overlay layer. A sheet titled with the item it acts on —
/// `feat/graph` — says the same thing, works from the keyboard, and is the one
/// mechanism behind per-item actions for branches, tags, remotes and stashes.
#[derive(Debug, Clone)]
pub struct ActionSheet {
    /// The item being acted on, e.g. `feat/graph`.
    pub title: String,
    pub items: Vec<SheetItem>,
    /// Which row the keyboard is on.
    ///
    /// `None` until an arrow key moves it, which is deliberate: a sheet has no
    /// default action, and one of its rows may be "Delete". `Enter` before you
    /// have chosen a row must not pick one for you.
    pub selected: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct SheetItem {
    pub label: String,
    /// Dispatched when it is chosen. The sheet closes first, so an action that
    /// raises a confirmation of its own is not fighting for the same layer.
    pub message: Message,
    /// Rendered distinctly, per `UI_SPEC.md`: destructive actions must not look
    /// like the rest.
    pub destructive: bool,
    /// Why it cannot be chosen now. It is shown all the same, with this beside it.
    pub off: Option<String>,
}

impl ActionSheet {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            items: Vec::new(),
            selected: None,
        }
    }

    /// Moves the highlight by `delta`, wrapping.
    ///
    /// From nothing selected, down lands on the first row and up on the last —
    /// which is what every menu does, and what a hand reaching for the arrow
    /// keys expects. Only rows that can be chosen count.
    pub fn step(&mut self, delta: i32) {
        let rows = self.items.iter().enumerate();
        let on = rows.filter_map(|(at, item)| item.off.is_none().then_some(at));
        let on: Vec<usize> = on.collect();
        if on.is_empty() {
            return;
        }
        let len = on.len() as i32;
        let now = on.iter().position(|at| Some(*at) == self.selected);
        self.selected = Some(match now {
            None if delta > 0 => on[0],
            None => on[on.len() - 1],
            Some(at) => on[(at as i32 + delta).rem_euclid(len) as usize],
        });
    }

    /// The message the highlighted row would dispatch, if one is highlighted.
    pub fn chosen(&self) -> Option<Message> {
        self.items
            .get(self.selected?)
            .filter(|item| item.off.is_none())
            .map(|item| item.message.clone())
    }

    /// Turns every row off if there is a reason for it.
    #[must_use]
    pub fn off(mut self, why: Option<&str>) -> Self {
        for item in &mut self.items {
            item.off = why.map(str::to_owned);
        }
        self
    }

    pub fn item(mut self, label: impl Into<String>, message: Message) -> Self {
        self.items.push(SheetItem {
            label: label.into(),
            message,
            destructive: false,
            off: None,
        });
        self
    }

    pub fn destructive(mut self, label: impl Into<String>, message: Message) -> Self {
        self.items.push(SheetItem {
            label: label.into(),
            message,
            destructive: true,
            off: None,
        });
        self
    }
}

/// A modal that collects text before acting.
///
/// A sibling of [`Confirmation`] rather than an extension of it:
/// `Confirmation::action` is a fixed [`Message`], and an action that depends on
/// what the user types cannot be one. So the *kind* is stored instead, and
/// `update` builds the real message from the kind plus the current field values
/// when it is accepted. That keeps `Message` cloneable and keeps closures out of
/// application state.
#[derive(Debug, Clone)]
pub struct Prompt {
    pub kind: PromptKind,
    pub title: String,
    /// The verb on the button that goes ahead — "Create", never "OK".
    pub confirm_label: String,
    pub fields: Vec<PromptField>,
}

/// One field, and the widget id that lets it be focused.
///
/// A correction to what M2 concluded: focus is not *observable* from here, but it
/// is *settable*, by asking the view. So raising a prompt can put the
/// cursor in the first field, and the user does not have to click the thing they
/// just asked for.
#[derive(Debug, Clone)]
pub struct PromptField {
    pub label: String,
    pub placeholder: String,
    pub value: String,
}

impl PromptField {
    pub fn new(label: impl Into<String>, placeholder: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            placeholder: placeholder.into(),
            value: String::new(),
        }
    }

    /// A field that starts from an existing value — renaming opens holding the
    /// current name, the way `git commit --amend` opens holding the old message.
    pub fn prefilled(label: impl Into<String>, value: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            label: label.into(),
            placeholder: value.clone(),
            value,
        }
    }
}

/// Widget ids for the prompt's fields, so they can be focused.
///
/// Static because a prompt never has more than two: naming them is simpler than
/// carrying a generated id through application state.
pub const PROMPT_FIELD_IDS: [&str; 2] = ["hidegit-prompt-field-0", "hidegit-prompt-field-1"];

/// The commit composer's two fields.
///
/// They carry ids because `find_focused` — which is how the `Space` binding
/// asks whether a field is being typed into — **ignores widgets that have
/// none**. Without these it would report nothing focused while a commit message
/// was being written, and `Space` would stage a file mid-sentence.
/// The search box.
///
/// Carries an id so it can be focused when the panel opens — a search you have
/// to click into before typing is a search that costs a click every time.
pub const SEARCH_FIELD_ID: &str = "hidegit-search-field";
pub const COMMAND_FIELD_ID: &str = "hidegit-command-field";
/// The file filter above a commit's file list. Carries an id so the `Space`
/// binding can find out it has focus; see [`COMPOSER_FIELD_IDS`].
pub const FILE_FILTER_ID: &str = "hidegit-file-filter";

/// The box that narrows the files of the working directory, which is on screen
/// at the same time as [`FILE_FILTER_ID`].
pub const CHANGES_FILTER_ID: &str = "hidegit-changes-filter";

pub const COMPOSER_FIELD_IDS: [&str; 2] = ["hidegit-composer-subject", "hidegit-composer-body"];

/// What a [`Prompt`] is collecting text for.
///
/// The prompt is always about the active repository — it is modal, so nothing can
/// change which one that is while it is up — so the index is not carried here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptKind {
    /// One field: the new branch's name.
    NewBranch { from: StartPoint, checkout: bool },
    /// One field: the new name.
    RenameBranch { from: String },
    /// One field: the tag's name. A message makes it annotated.
    NewTag { at: StartPoint, annotated: bool },
    /// Two fields: name, then URL.
    AddRemote,
    /// One field: the new URL.
    EditRemote { name: String },
    /// One field: the message. Optional — an empty one is Git's own `WIP on …`.
    StashPush { include_untracked: bool },
    /// One field: the URL. The destination is chosen with the platform's picker
    /// afterwards, because typing a path is worse than pointing at one.
    Clone,
    /// Two fields: title, then body. The branches are already decided — you
    /// open a pull request *from* where you are standing.
    NewPullRequest { head: String, base: String },
}

impl Prompt {
    /// Asks for the name of a new branch, checked out once it is made.
    pub fn new_branch(from: StartPoint, text: &Catalogue) -> Self {
        let place = Self::place(&from, text);
        Self {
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

    /// Where something new begins, for a sentence.
    pub fn place(at: &StartPoint, text: &Catalogue) -> String {
        match at {
            StartPoint::Head => text.get("branch.new.current-commit").to_owned(),
            StartPoint::Commit(id) => id.short(7),
            StartPoint::Ref(name) => name
                .trim_start_matches("refs/heads/")
                .trim_start_matches("refs/tags/")
                .to_owned(),
        }
    }

    /// The first field's value, trimmed. `None` when it is empty.
    ///
    /// Trimmed because a branch name with a trailing space is a name Git will
    /// refuse, and the refusal would be about whitespace the user cannot see.
    pub fn first(&self) -> Option<&str> {
        self.field(0)
    }

    /// A field's value, trimmed, or `None` when it is empty.
    pub fn field(&self, at: usize) -> Option<&str> {
        let value = self.fields.get(at)?.value.trim();
        (!value.is_empty()).then_some(value)
    }

    /// Is there enough here to act on?
    ///
    /// Every field is required except a stash's message, which Git will invent, and
    /// the description of a pull request, whose label says that it is optional.
    pub fn is_ready(&self) -> bool {
        match self.kind {
            PromptKind::StashPush { .. } => true,
            PromptKind::NewPullRequest { .. } => self.first().is_some(),
            _ => (0..self.fields.len()).all(|at| self.field(at).is_some()),
        }
    }
}

/// A long operation in flight.
///
/// One at a time per repository, which is why the toolbar replaces its buttons
/// with a banner rather than queueing: two fetches racing for the same refs is not
/// a thing worth supporting, and `id` is what keeps a *cancelled* operation's late
/// result from clearing the banner of the one that replaced it.
#[derive(Debug, Clone)]
pub struct Operation {
    pub id: u64,
    /// What to call it in the banner — "Fetching", "Pushing to origin".
    pub label: String,
    /// Set by the Cancel button. The worker polls it and kills the subprocess.
    pub cancel: CancelToken,
    /// The most recent report, or `None` before the first one arrives.
    pub progress: Option<ProgressUpdate>,
}

impl Operation {
    /// The phase, and a real unit once there is one.
    ///
    /// `UI_SPEC.md` requires a real unit rather than an indeterminate spinner, so
    /// before the first report this says what it is waiting for rather than
    /// inventing a number.
    pub fn how_far(&self, text: &Catalogue) -> (String, Option<String>) {
        match &self.progress {
            None => (text.get("operation.starting").to_owned(), None),
            Some(update) => {
                let count = match update.total {
                    Some(total) => format!("{}/{total}", update.done),
                    None => update.done.to_string(),
                };
                (update.phase.clone(), Some(count))
            }
        }
    }

    /// The same in one piece.
    pub fn detail(&self, text: &Catalogue) -> String {
        match self.how_far(text) {
            (phase, Some(count)) => format!("{phase} {count}"),
            (phase, None) => phase,
        }
    }

    /// Progress as a fraction, when the total is known.
    pub fn fraction(&self) -> Option<f32> {
        self.progress.as_ref().and_then(ProgressUpdate::fraction)
    }
}

/// Something that is read again whenever it may have changed. One at a time: what
/// changes meanwhile asks for one more after it, and not for one each.
#[derive(Debug, Clone, Copy, Default)]
pub struct Reading {
    under_way: bool,
    again: bool,
}

impl Reading {
    /// Whether to begin now.
    pub fn begin(&mut self) -> bool {
        self.again = self.under_way;
        !std::mem::replace(&mut self.under_way, true)
    }

    pub fn is_under_way(&self) -> bool {
        self.under_way
    }

    /// Something has changed, so what is being read now is not the last of it.
    pub fn outdate(&mut self) {
        self.again |= self.under_way;
    }

    /// Whether what has just been read is out of date already.
    pub fn end(&mut self) -> bool {
        self.under_way = false;
        std::mem::take(&mut self.again)
    }
}

/// Where a push would go, and under what name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushTarget {
    pub remote: String,
    pub branch: String,
    /// What it is called there.
    pub on_remote: String,
    /// True when the branch has no upstream yet, so the push should record one.
    pub set_upstream: bool,
    /// Whether the two names differ and nothing in the configuration says that this
    /// is meant. Git refuses such a push.
    pub is_doubtful: bool,
}

impl PushTarget {
    /// Fully qualified on both sides, so a branch whose name also matches a tag
    /// cannot be resolved to the wrong thing on either end.
    pub fn refspec(&self) -> String {
        format!("refs/heads/{}:refs/heads/{}", self.branch, self.on_remote)
    }

    /// The same branch under its own name, which it follows from then on.
    pub fn under_its_own_name(&self) -> Self {
        Self {
            on_remote: self.branch.clone(),
            set_upstream: true,
            is_doubtful: false,
            ..self.clone()
        }
    }
}

/// A transient message.
#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub summary: String,
    /// What hideGit has to say about it, such as what to do.
    pub advice: String,
    /// What Git said, or the forge or the system.
    pub details: String,
    /// Whether nothing failed.
    pub is_note: bool,
    /// What a note has buttons for.
    pub offers: Vec<Offer>,
}

/// What a note about a newer hideGit offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// Its page, by its address.
    Page(String),
    Install,
    /// The same, after it failed.
    Retry,
    Cancel,
    Restart,
}

impl Offer {
    /// What its button says, by its key.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Page(_) => "toast.update.open",
            Self::Install => "toast.update.install",
            Self::Retry => "toast.update.retry",
            Self::Cancel => "toast.update.cancel",
            Self::Restart => "toast.update.restart",
        }
    }

    pub fn message(&self) -> Message {
        match self {
            Self::Page(url) => Message::OpenUrl(url.clone()),
            Self::Install | Self::Retry => UpdateMessage::InstallRequested.into(),
            Self::Cancel => UpdateMessage::CancelRequested.into(),
            Self::Restart => UpdateMessage::RestartRequested.into(),
        }
    }
}

/// Loaded history, plus where the viewport sits in it.
#[derive(Debug, Default)]
pub struct GraphView {
    /// Every commit loaded so far, newest first.
    pub commits: Vec<Commit>,
    /// Ids of everything loaded, so a commit whose parents are simply not
    /// loaded yet is not mistaken for a shallow boundary.
    pub known: HashSet<ObjectId>,
    /// Total reachable commits, for sizing the scrollbar before loading
    /// finishes.
    pub total: usize,
    pub checkpoints: Option<Checkpoints>,
    /// Scroll position, as a fractional row index.
    pub scroll: f32,
    /// How many whole rows fit in the viewport.
    pub viewport_rows: usize,
    /// The selected row.
    pub selected: usize,
    /// Whether another page is still coming.
    pub loading_more: bool,
    /// Which reading of history this is of. The next one has the next number.
    pub reading: u64,
    /// Whether a page was asked for and has not arrived.
    pub is_asked: bool,
    /// A page could not be read, so there may be more than there is here.
    pub is_cut_short: bool,
    /// The next reading, until it has come far enough to take the place of this one.
    pub fresh: Option<Box<GraphView>>,
}

impl GraphView {
    pub fn append(&mut self, commits: Vec<Commit>) {
        self.known.extend(commits.iter().map(|c| c.id));
        self.commits.extend(commits);
    }

    pub fn is_empty(&self) -> bool {
        self.commits.is_empty()
    }

    /// Whether a commit is a merge, as far as it is loaded.
    pub fn is_merge(&self, id: ObjectId) -> bool {
        let commit = self.commits.iter().find(|commit| commit.id == id);
        commit.is_some_and(Commit::is_merge)
    }

    /// The first row the viewport shows.
    pub fn first_visible(&self) -> usize {
        self.scroll.max(0.0) as usize
    }

    /// The range of rows to lay out: what is visible, plus overscan.
    pub fn visible_range(&self) -> std::ops::Range<usize> {
        let start = self.first_visible().saturating_sub(OVERSCAN);
        let end = (self.first_visible() + self.viewport_rows + OVERSCAN).min(self.commits.len());
        start..end.max(start)
    }

    /// Lays out just the rows the viewport needs.
    ///
    /// Resumes from the nearest checkpoint rather than replaying from `HEAD`,
    /// so the cost is bounded by the checkpoint interval no matter how far
    /// down the history the viewport has scrolled.
    pub fn layout_visible(&self) -> (usize, GraphLayout) {
        let range = self.visible_range();
        if range.is_empty() {
            return (0, GraphLayout::default());
        }

        let (from, mut state) = match &self.checkpoints {
            Some(checkpoints) => checkpoints.resume_at(range.start),
            None => (0, LaneState::new()),
        };

        let layout = layout_window(&self.commits[from..range.end], &self.known, &mut state);
        (from, layout)
    }

    /// Clamps the scroll position to the loaded history.
    pub fn clamp_scroll(&mut self) {
        let max = self.commits.len().saturating_sub(self.viewport_rows.max(1)) as f32;
        self.scroll = self.scroll.clamp(0.0, max.max(0.0));
    }

    /// Scrolls just enough to bring the selected row into view.
    pub fn scroll_to_selection(&mut self) {
        let first = self.first_visible();
        let last = first + self.viewport_rows.saturating_sub(1);

        if self.selected < first {
            self.scroll = self.selected as f32;
        } else if self.selected > last {
            self.scroll = (self.selected + 1).saturating_sub(self.viewport_rows) as f32;
        }
        self.clamp_scroll();
    }

    /// The commit the viewport is anchored to.
    ///
    /// Scroll position is restored by commit id rather than by row index: new
    /// commits arriving at `HEAD` shift every row down, and a background fetch
    /// must not silently move the user's place.
    pub fn anchor(&self) -> Option<ObjectId> {
        self.commits.get(self.first_visible()).map(|c| c.id)
    }

    /// Restores an anchor recorded by [`GraphView::anchor`].
    pub fn restore_anchor(&mut self, anchor: ObjectId) {
        if let Some(row) = self.commits.iter().position(|c| c.id == anchor) {
            // How far into the row the viewport starts is kept as well, or
            // every page that arrives would nudge the list.
            self.scroll = row as f32 + self.scroll.max(0.0).fract();
            self.clamp_scroll();
        }
    }

    /// Where the scrollbar's thumb is on a track of `height`.
    ///
    /// `None` when everything fits, which is also when no scrollbar is drawn.
    /// Measured against every reachable commit and not only the loaded ones, so
    /// the thumb does not jump as pages arrive.
    pub fn thumb(&self, viewport_rows: usize, height: f32) -> Option<Thumb> {
        let total = self.total.max(self.commits.len()).max(1) as f32;
        let visible = viewport_rows.max(1) as f32;
        if visible >= total {
            return None;
        }

        let thumb = (visible / total * height).max(Thumb::SHORTEST);
        let travel = (height - thumb).max(0.0);
        let progress = (self.scroll / (total - visible)).clamp(0.0, 1.0);
        Some(Thumb {
            top: progress * travel,
            height: thumb,
            travel,
        })
    }
}

/// The part of a scrollbar that moves, in pixels from the top of its track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thumb {
    pub top: f32,
    pub height: f32,
    /// How far `top` can go, so a position maps back to a fraction.
    travel: f32,
}

impl Thumb {
    /// At a hundred thousand commits the proportional height is under a pixel,
    /// and a thumb nobody can grab is the same as no thumb.
    const SHORTEST: f32 = 24.0;

    /// Where inside the thumb a press at `y` takes hold.
    ///
    /// A press on the track holds the middle: the thumb jumps under the pointer
    /// and follows it from there.
    pub fn grab(&self, y: f32) -> f32 {
        if (self.top..self.top + self.height).contains(&y) {
            y - self.top
        } else {
            self.height / 2.0
        }
    }

    /// How far through history a thumb whose top is at `y` would be.
    pub fn fraction_at(&self, y: f32) -> f32 {
        if self.travel <= 0.0 {
            return 0.0;
        }
        (y / self.travel).clamp(0.0, 1.0)
    }
}

/// One open repository.
#[derive(Debug)]
pub struct OpenRepo {
    pub path: PathBuf,
    pub backend: Arc<dyn GitBackend>,
    pub head: Head,
    pub refs: Refs,
    /// Consulted before rendering any action: a repository mid-rebase does not
    /// offer "commit" as though nothing is happening.
    pub state: RepoState,
    /// The working directory as the staging view shows it.
    pub status: Counted<WorktreeStatus>,
    /// The stash, newest first.
    ///
    /// Read as part of a refresh, unlike `divergence`: it is one ref and one
    /// reflog, which is cheap enough for the watcher path.
    pub stashes: Vec<StashEntry>,
    /// Every configured remote, with its URLs.
    ///
    /// Read alongside `refs`, because a remote that has never been fetched has no
    /// tracking refs and would otherwise be invisible.
    pub remotes: Vec<Remote>,
    /// The submodules `.gitmodules` declares, in path order.
    ///
    /// Read on the same path as `remotes`, and empty for almost every
    /// repository — which is why the sidebar shows the section only when there
    /// is one, the way it treats stashes.
    pub submodules: Vec<Submodule>,
    /// Every checkout of this repository, the main one first.
    ///
    /// Never empty for a repository with a working directory: the one hideGit
    /// is looking at is a worktree. Read on the same path as `remotes`, because
    /// `git worktree add` in another terminal has to show up.
    pub worktrees: Vec<Worktree>,
    /// Ahead/behind per local branch, keyed by full ref name.
    ///
    /// Loaded by its own task rather than as part of a refresh: it costs a commit
    /// walk per tracking branch, and a refresh runs on every file save through
    /// the watcher. A branch that tracks nothing is absent, which is different
    /// from being level with a remote and has to render differently.
    pub divergence: HashMap<String, Divergence>,
    /// Its own for as long as it is open, unlike its place in the list.
    pub serial: u64,
    /// Reading all of it again, and only what is not committed.
    pub rereading: Reading,
    pub reading_status: Reading,
    /// The network operation in flight, if any.
    pub pending: Option<Operation>,
    /// What is being done on this machine, once it has taken long enough to say so.
    pub work: Option<crate::working::Work>,
    pub graph: GraphView,
    /// The folders of its packages. Empty for a repository that is one thing.
    pub areas: Counted<Vec<PathBuf>>,
    /// The area whose history is shown, instead of all of it.
    pub below: Option<Below>,
    /// The area whose changes are shown, instead of all of them.
    pub changes_in: Option<PathBuf>,
    pub selection: Option<Selection>,
    pub detail: DetailPane,
    /// What the open file's diff has no lines for.
    pub preview: Option<crate::preview::Preview>,
    pub without_whitespace: crate::whitespace::Without,
    pub asked: crate::shown_diffs::Asked,
    pub diff_mode: DiffMode,
    /// Which hunk `J`/`K` last stepped to, so the diff view can scroll to it.
    pub hunk: usize,
    /// Which files go into the next commit, beside what the index says.
    pub ticks: Counted<crate::ticks::Ticks>,
    /// The files of the status with their ticks, as they were put together last.
    pub files: crate::ticks::Kept,
    /// The commit message being written, and whether it is being amended.
    pub draft: Draft,
    /// The commit hideGit made last, while nothing else has been asked for.
    /// [`OpenRepo::undoable`] says whether it can still be taken back.
    pub last_commit: Option<LastCommit>,
    /// Pull requests for this repository, and what the last poll learned.
    pub prs: PrPanel,
    /// The conflicted file open in the resolver, if one is.
    pub resolver: Option<Resolver>,
    /// The path in conflict that is settled as a whole, if one is open. Never at
    /// the same time as the resolver.
    pub whole: Option<Whole>,
    /// Files with decisions already made that something else was opened over.
    pub parked: Vec<Resolver>,
    /// The interactive rebase being planned, if one is.
    pub plan: Option<RebaseEditor>,
    /// The messages the rebase in progress still has to give.
    pub rewords: Messages,
    /// The file open in the blame view, if one is.
    pub blame: Option<BlameView>,
    /// The commit search, if it is open.
    pub search: Option<Search>,
    /// What `HEAD` was, while the history column shows that.
    pub reflog: Option<crate::reflog::Reflog>,
    /// Narrows the file list of the commit being looked at.
    ///
    /// Cleared whenever the selection changes: a filter left over from the last
    /// commit, hiding files in this one, is a list that looks wrong with
    /// nothing on screen to explain it.
    pub file_filter: String,
}

/// How many repositories are remembered. The list is the way back to each of them,
/// and it has a search field.
const MOST_RECENTS: usize = 100;

/// How far along opening a repository is.
///
/// Named steps rather than a bar: nothing here knows how long counting a
/// hundred thousand commits will take, and a bar that has to guess is the
/// indeterminate spinner `UI_SPEC` rules out. What it can say honestly is which
/// of five things it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenPhase {
    Opening,
    Refs,
    Worktree,
    Counting,
    History,
}

impl OpenPhase {
    /// The catalogue key of what it says.
    pub fn key(self) -> &'static str {
        match self {
            Self::Opening => "opening.start",
            Self::Refs => "opening.refs",
            Self::Worktree => "opening.worktree",
            // The expensive one on a large repository: a topological walk of
            // the whole history, measured at 1.19 s over a hundred thousand
            // commits. It is named because it is where the wait happens.
            Self::Counting => "opening.counting",
            Self::History => "opening.history",
        }
    }
}

/// A repository being opened, and what it is doing.
#[derive(Debug, Clone)]
pub struct Opening {
    /// Identifies this open among any others in flight, since two paths given
    /// on the command line are read at the same time.
    pub id: u64,
    pub path: PathBuf,
    pub phase: OpenPhase,
}

/// The command palette, while it is up.
///
/// The query and the selection, and nothing else: the list of matches is
/// derived from the query every frame rather than stored, because it is fifteen
/// rows filtered by a substring — caching it would be more state to keep right
/// than work to save.
#[derive(Debug, Default)]
pub struct CommandPalette {
    pub query: String,
    /// Which match the keyboard is on, as an index into the filtered list.
    pub selected: usize,
}

/// The commit search.
///
/// The query and its results are separate on purpose: typing runs a new search,
/// and the previous results stay on screen until the new ones arrive rather than
/// blinking empty on every keystroke.
#[derive(Debug, Default)]
pub struct Search {
    pub query: String,
    pub results: SearchResults,
    /// `query` has no answer yet: `results` are those of an earlier one.
    ///
    /// Shown as a quiet marker rather than a spinner: on most repositories the
    /// walk finishes between keystrokes, and a spinner that flashes on every
    /// letter is worse than no spinner.
    pub running: bool,
    /// Which hit the keyboard is on.
    pub selected: usize,
    /// Stops the search that is being done. It would read the whole history for an
    /// answer that nobody waits for.
    pub under_way: UntilDropped,
}

/// A token that is cancelled when another one takes its place, or when what holds it goes.
#[derive(Debug, Default)]
pub struct UntilDropped(pub CancelToken);

impl Drop for UntilDropped {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Search {
    /// Moves the selection, clamped to the hits that exist.
    pub fn step(&mut self, delta: i32) {
        if self.results.hits.is_empty() {
            return;
        }
        let last = self.results.hits.len() as i32 - 1;
        self.selected = (self.selected as i32 + delta).clamp(0, last) as usize;
    }

    /// The one `Enter` would go to. None while the list is of an earlier query.
    pub fn marked(&self) -> Option<&SearchHit> {
        let hit = self.results.hits.get(self.selected);
        hit.filter(|_| !self.running)
    }

    pub fn selected_commit(&self) -> Option<ObjectId> {
        self.marked().map(|h| h.commit.id)
    }
}

/// One file, with the commit that last touched each line.
#[derive(Debug)]
pub struct BlameView {
    pub path: PathBuf,
    /// The revision blamed. Not necessarily `HEAD`: blaming an older commit is
    /// most of the point of having the view.
    pub at: ObjectId,
    pub lines: Vec<BlameLine>,
    /// Metadata for the commits the lines point at, so the gutter can show who
    /// and when rather than only a hash.
    ///
    /// Loaded alongside the blame in the same task. Absent for a commit that
    /// could not be read, which the gutter renders as the hash alone rather
    /// than as blank.
    pub commits: HashMap<ObjectId, Commit>,
}

/// An interactive rebase being planned, before anything has been run.
///
/// Nothing here has touched the repository yet: the plan is built, reordered
/// and only then handed to `git rebase --interactive` in one go. That is what
/// makes the whole screen abandonable — closing it costs nothing, because
/// nothing has happened.
#[derive(Debug)]
pub struct RebaseEditor {
    /// The branch or commit being rebased onto.
    pub onto: String,
    /// The plan, in the order it will be applied — **oldest first**, which is
    /// the order `git rebase --interactive` writes its todo list in.
    pub steps: Vec<PlannedStep>,
    /// How many merges Git leaves out of it.
    pub merges: usize,
    /// Which row the keyboard and the move buttons act on.
    pub selected: usize,
    /// The row a drag started on, while one is in progress.
    ///
    /// Held here rather than in the widget because the drop lands on a
    /// *different* row than the press did, so no single row can know both ends
    /// of the gesture.
    pub dragging: Option<usize>,
}

/// One commit in the plan, with what to do to it.
#[derive(Debug, Clone)]
pub struct PlannedStep {
    pub commit: Commit,
    pub action: RebaseAction,
    /// What to call the commit, once somebody has typed something. A reword
    /// without one stops at the commit and leaves the message to them.
    pub message: Option<String>,
}

impl RebaseEditor {
    pub fn new(onto: String, preview: RebasePreview) -> Self {
        Self {
            onto,
            merges: preview.merges,
            steps: preview
                .commits
                .into_iter()
                .map(|commit| PlannedStep {
                    commit,
                    action: RebaseAction::Pick,
                    message: None,
                })
                .collect(),
            selected: 0,
            dragging: None,
        }
    }

    /// Moves the step at `from` so that it sits at `to`.
    ///
    /// Remove-and-insert, not a swap. A swap is only the same thing for
    /// adjacent rows: dragging the last commit to the top by swapping would
    /// send the first commit to the bottom, reordering a row nobody touched.
    /// Everything between the two ends shifts by one instead, which is what
    /// dragging a row looks like.
    ///
    /// The selection follows the step rather than the position, because the
    /// row the user is holding is the one they are still thinking about.
    pub fn move_step(&mut self, from: usize, to: usize) {
        if from >= self.steps.len() || to >= self.steps.len() || from == to {
            return;
        }
        let step = self.steps.remove(from);
        self.steps.insert(to, step);
        self.selected = to;
    }

    /// Moves the selected step by `delta`, carrying the selection with it.
    ///
    /// Clamped rather than wrapping: a step that jumped from the top to the
    /// bottom would be a reorder nobody asked for, and reordering is the one
    /// thing here that is hard to undo by eye.
    pub fn move_selected(&mut self, delta: i32) {
        if self.steps.is_empty() {
            return;
        }
        let target = (self.selected as i32 + delta).clamp(0, self.steps.len() as i32 - 1) as usize;
        if target != self.selected {
            self.steps.swap(self.selected, target);
            self.selected = target;
        }
    }

    pub fn select(&mut self, at: usize) {
        if at < self.steps.len() {
            self.selected = at;
        }
    }

    pub fn set_action(&mut self, at: usize, action: RebaseAction) {
        if let Some(step) = self.steps.get_mut(at) {
            step.action = action;
        }
    }

    /// The plan as the backend takes it.
    pub fn plan(&self) -> RebasePlan {
        RebasePlan::Steps(
            self.steps
                .iter()
                .map(|s| RebaseStep {
                    action: s.action,
                    commit: s.commit.id,
                })
                .collect(),
        )
    }

    pub fn set_message(&mut self, at: usize, message: String) {
        if let Some(step) = self.steps.get_mut(at) {
            step.message = Some(message);
        }
    }

    /// The messages to give on the way. One typed for a step that is no longer a
    /// reword stays with it, and is not given.
    pub fn messages(&self) -> Messages {
        self.steps
            .iter()
            .filter(|step| step.action == RebaseAction::Reword)
            .filter_map(|step| Some((step.commit.id, step.message.clone()?)))
            .collect()
    }

    /// How many commits survive the plan.
    pub fn kept(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| !matches!(s.action, RebaseAction::Drop))
            .count()
    }

    /// Why the plan cannot be run, if it cannot.
    ///
    /// Returned as the sentence to show rather than a bool, because "Start" is
    /// disabled for two quite different reasons and a user staring at a greyed
    /// button deserves to know which.
    pub fn blocked(&self) -> Option<&'static str> {
        if self.steps.is_empty() {
            return Some("plan.blocked.empty");
        }
        // `squash` and `fixup` fold into the commit above them, so a plan that
        // opens with one has nothing to fold into and Git refuses it outright.
        if matches!(
            self.steps.first().map(|s| s.action),
            Some(RebaseAction::Squash) | Some(RebaseAction::Fixup)
        ) {
            return Some("plan.blocked.first");
        }
        if self.kept() == 0 {
            return Some("plan.blocked.all-dropped");
        }
        // Git refuses a commit without one, half way through the rebase.
        if self.messages().values().any(|text| text.trim().is_empty()) {
            return Some("plan.blocked.no-message");
        }
        None
    }
}

/// One conflicted file, and the decisions made about it so far.
///
/// Kept on the repository rather than in the widget for the same reason the
/// commit draft is: the watcher refreshes status on every file save, and a
/// resolver that lived in the view would lose a half-finished resolution every
/// time it fired. The spec names that failure mode explicitly.
#[derive(Debug)]
pub struct Resolver {
    pub path: PathBuf,
    pub file: ConflictFile,
    /// One per conflict in `file`, in the same order.
    pub resolutions: Vec<Resolution>,
    /// Which conflict the action bar acts on.
    pub focused: usize,
    /// The text in the result pane's editor, open only while the focused conflict
    /// is being edited by hand.
    ///
    /// `None` means the presets are driving it. The editor is not kept open
    /// across a move between conflicts, because its content belongs to the
    /// conflict it was opened on.
    pub editor: Option<String>,
    /// What was decided, oldest first: which conflict, and what it had before.
    done: Vec<(usize, Resolution)>,
    /// The file changed on disk since, so what was decided was not written.
    pub changed: bool,
}

/// How many lines around a conflict are shown with it.
const AROUND: usize = 2;

impl Resolver {
    pub fn new(path: PathBuf, file: ConflictFile) -> Self {
        let resolutions = vec![Resolution::Unresolved; file.conflict_count()];
        Self {
            path,
            file,
            resolutions,
            focused: 0,
            editor: None,
            done: Vec::new(),
            changed: false,
        }
    }

    /// Takes over what `before` had decided about the conflicts that are the same
    /// here. The two are readings of one file, so they come in the same order.
    fn carry_over(&mut self, before: &Self) {
        let decided: Vec<_> = before.file.conflicts().zip(&before.resolutions).collect();
        let mut from = 0;
        for (region, resolution) in self.file.conflicts().zip(&mut self.resolutions) {
            let same = decided[from..].iter().position(|(was, _)| *was == region);
            if let Some(at) = same {
                resolution.clone_from(decided[from + at].1);
                from += at + 1;
            }
        }
        self.focused = before.focused.min(self.conflict_count().saturating_sub(1));
    }

    pub fn conflict_count(&self) -> usize {
        self.file.conflict_count()
    }

    /// How many conflicts still have no decision.
    ///
    /// Shown next to a disabled Continue, because "you cannot continue yet" is
    /// only useful with "and here is how much is left".
    pub fn remaining(&self) -> usize {
        self.resolutions.iter().filter(|r| !r.is_resolved()).count()
    }

    pub fn is_resolved(&self) -> bool {
        self.file.is_resolved(&self.resolutions)
    }

    /// The region the action bar acts on.
    pub fn focused_region(&self) -> Option<&ConflictRegion> {
        self.file.conflicts().nth(self.focused)
    }

    /// The last lines before the conflict on screen, and the first after it, which both
    /// sides have. They say where in the file it is.
    pub fn around(&self) -> [&[String]; 2] {
        let mut conflicts = 0;
        let here = self.file.segments.iter().position(|segment| {
            let is_conflict = matches!(segment, Segment::Conflict(_));
            conflicts += usize::from(is_conflict);
            is_conflict && conflicts == self.focused + 1
        });
        let lines = |at: Option<usize>| match at.and_then(|at| self.file.segments.get(at)) {
            Some(Segment::Context(lines)) => lines.as_slice(),
            _ => &[],
        };
        let before = lines(here.and_then(|here| here.checked_sub(1)));
        let after = lines(here.map(|here| here + 1));
        [
            &before[before.len().saturating_sub(AROUND)..],
            &after[..after.len().min(AROUND)],
        ]
    }

    /// The next conflict without a decision, from the top again after the last. Not the
    /// one on screen.
    pub fn next_left(&self) -> Option<usize> {
        let count = self.conflict_count();
        let after = (self.focused + 1..count).chain(0..self.focused);
        let mut left =
            after.filter(|&at| !self.resolutions.get(at).is_some_and(|r| r.is_resolved()));
        left.next()
    }

    /// Puts the conflict at `at` on screen.
    pub fn show(&mut self, at: usize) {
        if at != self.focused && at < self.conflict_count() {
            self.focused = at;
            // The editor's content belongs to the conflict it was opened on.
            self.editor = None;
        }
    }

    /// Decides one conflict. The first decision about it goes on to the next that has
    /// none. Another one, or taking it back, shows the conflict it is about.
    pub fn decide(&mut self, at: usize, resolution: Resolution) {
        let Some(slot) = self.resolutions.get_mut(at) else {
            return;
        };
        if *slot == resolution {
            return;
        }
        let is_first = !slot.is_resolved() && resolution.is_resolved();
        let before = std::mem::replace(slot, resolution);
        self.done.push((at, before));
        self.show(at);
        // It showed the choice before this one.
        self.editor = None;
        if is_first && let Some(next) = self.next_left() {
            self.show(next);
        }
    }

    /// Takes the last decision back, and shows the conflict it was about.
    pub fn undo(&mut self) {
        if let Some((at, before)) = self.done.pop()
            && let Some(slot) = self.resolutions.get_mut(at)
        {
            *slot = before;
            self.show(at);
            self.editor = None;
        }
    }

    /// Takes what was typed for the conflict on screen, which goes nowhere: there may be
    /// more to type.
    pub fn write(&mut self, lines: Vec<String>) {
        let Some(slot) = self.resolutions.get_mut(self.focused) else {
            return;
        };
        let before = std::mem::replace(slot, Resolution::Custom(lines));
        // All that is typed in one go is one decision.
        let goes_on = matches!(before, Resolution::Custom(_))
            && self.done.last().is_some_and(|(at, _)| *at == self.focused);
        if !goes_on {
            self.done.push((self.focused, before));
        }
    }

    /// Moves the focus by `delta`, clamped to the conflicts that exist.
    ///
    /// Clamped rather than wrapping: wrapping past the last conflict looks
    /// identical to having finished, and the difference matters when the point
    /// of the screen is knowing whether you are done.
    pub fn step(&mut self, delta: i32) {
        let count = self.conflict_count();
        if count == 0 {
            return;
        }
        let target = (self.focused as i32 + delta).clamp(0, count as i32 - 1);
        self.show(target as usize);
    }

    /// The file as it would be written right now.
    pub fn rendered(&self) -> String {
        self.file.render(&self.resolutions)
    }
}

/// The commit message in progress.
///
/// Kept on the repository rather than in the widget so it survives a refresh:
/// staging another hunk halfway through writing a message must not throw the
/// message away.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Draft {
    pub subject: String,
    pub body: String,
    pub amend: bool,
    pub sign_off: bool,
    /// `Cmd+Shift+Enter` asked for a push once the commit lands.
    ///
    /// Held here rather than passed through the commit task because the push
    /// must only happen if the commit actually succeeded, and only the result
    /// knows that.
    pub push_after_commit: bool,
    /// A text field has keyboard focus, so bare-letter shortcuts must not fire.
    ///
    /// Without this, typing "jk" into a commit message steps through hunks:
    /// `keyboard::listen()` is global and `j`/`k` are bound unmodified.
    pub editing: bool,
}

impl Draft {
    /// The message as Git stores it: subject, blank line, body.
    pub fn message(&self) -> String {
        let subject = self.subject.trim();
        let body = self.body.trim();
        if body.is_empty() {
            subject.to_owned()
        } else {
            format!("{subject}\n\n{body}\n")
        }
    }

    /// Is there enough here to commit?
    ///
    /// A subject is the one part Git will not invent: an empty message aborts
    /// the commit, which reads as nothing happening.
    pub fn is_ready(&self) -> bool {
        !self.subject.trim().is_empty()
    }
}

/// A commit made here, and the message it was made with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastCommit {
    pub id: ObjectId,
    /// What goes back into the composer. Kept rather than read back out of the
    /// commit, which also holds what `--signoff` and the hooks added.
    pub draft: Draft,
}

impl OpenRepo {
    /// Whether all changes can be thrown away. In the middle of a merge or a rebase what
    /// is there is not only one's own, and giving that up is another thing to ask for.
    pub fn can_discard_all(&self) -> bool {
        let is_busy = self.state.is_in_progress() && self.state != RepoState::Bisecting;
        !is_busy && self.status.conflicted.is_empty() && !self.status.is_clean()
    }

    /// The commit that can be taken back: the one just made here, while it is
    /// where `HEAD` is and only on this machine.
    pub fn undoable(&self) -> Option<&LastCommit> {
        let last = self.last_commit.as_ref()?;
        let id = last.id;
        let pushed = self.refs.remotes.iter().any(|branch| branch.target == id);
        (self.head.target() == Some(id) && !pushed && !self.state.is_in_progress()).then_some(last)
    }

    /// The branch name to show in the toolbar.
    pub fn head_label(&self, text: &Catalogue) -> String {
        head_label(&self.head, text)
    }

    /// The conflicted file to show, while the working directory is what is
    /// selected. A file settled in a terminal meanwhile is not one any more.
    pub fn resolving(&self) -> Option<&Resolver> {
        let open = self.resolver.as_ref();
        open.filter(|open| self.is_conflicted_here(&open.path))
    }

    /// Like [`Self::resolving`], for a path that is settled as a whole.
    pub fn choosing(&self) -> Option<&Whole> {
        let open = self.whole.as_ref();
        open.filter(|open| self.is_conflicted_here(&open.path))
    }

    fn is_conflicted_here(&self, path: &Path) -> bool {
        let here = matches!(self.selection, Some(Selection::WorkingDirectory) | None);
        here && self.status.conflicted.iter().any(|c| c.path == path)
    }

    /// Closes whatever file in conflict is open.
    pub fn close_conflict(&mut self) {
        self.park_resolver();
        self.whole = None;
    }

    /// Closes the resolver and keeps what was decided in it.
    pub fn park_resolver(&mut self) {
        let Some(resolver) = self.resolver.take() else {
            return;
        };
        self.parked.retain(|parked| parked.path != resolver.path);
        if resolver.resolutions.iter().any(Resolution::is_resolved) {
            self.parked.push(resolver);
        }
    }

    /// The resolver for a file, with what was decided in it before. In one that
    /// has changed since, only what was decided about the same text.
    pub fn unpark_resolver(&mut self, path: PathBuf, file: ConflictFile) -> Resolver {
        let parked = self.parked.iter().position(|parked| parked.path == path);
        let mut open = Resolver::new(path, file);
        if let Some(parked) = parked.map(|at| self.parked.swap_remove(at)) {
            open.carry_over(&parked);
        }
        open
    }

    /// May `HEAD` be moved right now?
    ///
    /// A merge or rebase in progress owns `HEAD` until it is finished or aborted,
    /// so switching branches mid-operation is not something to offer. Read both by
    /// `update`, before acting, and by the view, to say why a control is disabled —
    /// `UI_SPEC.md` requires those two answers to be the same one.
    pub fn can_switch_branches(&self) -> bool {
        !self.state.is_in_progress()
    }

    /// The remote to reach for when nothing names one.
    ///
    /// `origin` when it exists, because that is what it means; otherwise the first
    /// remote there is, alphabetically, so a repository whose only remote is called
    /// something else still works. Derived from remote-tracking refs, which is all
    /// `refs` carries — `remotes()` arrives with the rest of remote management.
    pub fn default_remote(&self) -> Option<String> {
        let mut names: Vec<&str> = self.remotes.iter().map(|r| r.name.as_str()).collect();

        // Falls back to the names implied by tracking refs, so this still answers
        // before `remotes` has been read — and for a repository whose config
        // gitoxide could not parse.
        if names.is_empty() {
            names = self
                .refs
                .remotes
                .iter()
                .filter_map(|b| b.name.short.split_once('/').map(|(remote, _)| remote))
                .collect();
        }
        names.sort_unstable();
        names.dedup();

        if names.contains(&"origin") {
            return Some("origin".to_owned());
        }
        names.first().map(|n| (*n).to_owned())
    }

    /// Remote-tracking branches grouped under the remote they belong to.
    ///
    /// Every configured remote appears, fetched or not, so the sidebar cannot imply
    /// that a remote which has never been fetched does not exist.
    pub fn remotes_with_branches(&self) -> Vec<(&Remote, Vec<&hidegit_core::model::Branch>)> {
        self.remotes
            .iter()
            .map(|remote| {
                let prefix = format!("{}/", remote.name);
                let branches = self
                    .refs
                    .remotes
                    .iter()
                    // Matched on the whole first segment, so `origin` does not
                    // collect `origin-mirror/main`.
                    .filter(|b| b.name.short.starts_with(&prefix))
                    .collect();
                (remote, branches)
            })
            .collect()
    }

    /// Where a push from the current branch would go.
    ///
    /// `None` when there is nothing to push *from* — a detached `HEAD` or an unborn
    /// branch — or nowhere to push *to*. The toolbar reads this both to decide
    /// whether Push is available and to say why it is not.
    pub fn push_target(&self) -> Option<PushTarget> {
        let Head::Branch { name, .. } = &self.head else {
            return None;
        };
        let branch = name.short.clone();

        // An existing upstream names both the remote *and the branch on it*, and
        // the two are not always the same name. Renaming a local branch leaves its
        // upstream pointing at the old one, which is the ordinary state — pushing
        // to the local name instead would quietly create a second branch on the
        // remote rather than updating the one being tracked.
        let local = self.refs.locals.iter().find(|b| b.name.full == name.full);
        let upstream = local
            .and_then(|b| b.upstream.as_deref())
            .and_then(|full| full.strip_prefix("refs/remotes/"))
            .and_then(|rest| self.remote_and_branch(rest));

        let set_upstream = upstream.is_none();
        let (remote, on_remote) = match (local.and_then(|b| b.push.remote.clone()), upstream) {
            // Set up to go somewhere else than it comes from, which is what a fork
            // is for. There it has its own name, as Git would have it.
            (Some(fork), Some((from, _))) if fork != from => (fork, branch.clone()),
            (_, Some(pair)) => pair,
            // Nothing tracked yet, so it goes out under its own name.
            (Some(remote), None) => (remote, branch.clone()),
            (None, None) => (self.default_remote()?, branch.clone()),
        };

        let into_upstream = local.is_some_and(|b| b.push.into_upstream);
        Some(PushTarget {
            remote,
            set_upstream,
            is_doubtful: on_remote != branch && !into_upstream,
            branch,
            on_remote,
        })
    }

    /// The repository on the forge that the branch which is checked out is pushed to. It
    /// can be a fork of the one whose pull requests are polled.
    pub fn pushes_to(&self) -> Option<RepoRef> {
        let to = self.push_target()?.remote;
        let remote = self.remotes.iter().find(|remote| remote.name == to)?;
        crate::forge::pushed_to(remote)
    }

    /// Every remote, as a fetch goes to them.
    pub fn remote_names(&self) -> String {
        let names: Vec<&str> = self.remotes.iter().map(|r| r.name.as_str()).collect();
        names.join(", ")
    }

    /// The branch of a remote that the one checked out follows, such as `origin/main`.
    pub fn upstream_label(&self) -> String {
        let Head::Branch { name, .. } = &self.head else {
            return String::new();
        };
        let local = self.refs.locals.iter().find(|b| b.name.full == name.full);
        let upstream = local
            .and_then(|b| b.upstream.as_deref())
            .unwrap_or_default();
        let short = upstream.strip_prefix("refs/remotes/").unwrap_or(upstream);
        short.to_owned()
    }

    /// The remote that a pull goes to.
    pub fn pulls_from(&self) -> String {
        let Head::Branch { name, .. } = &self.head else {
            return self.remote_names();
        };
        let local = self.refs.locals.iter().find(|b| b.name.full == name.full);
        local
            .and_then(|b| b.upstream.as_deref()?.strip_prefix("refs/remotes/"))
            .and_then(|rest| self.remote_and_branch(rest))
            .map_or_else(|| self.remote_names(), |(remote, _)| remote)
    }

    /// `origin/release/1.x` as the remote and the branch on it. The name of a remote
    /// can have a slash too, so it is looked for among those there are.
    fn remote_and_branch(&self, short: &str) -> Option<(String, String)> {
        let known = self.remotes.iter().filter_map(|remote| {
            let branch = short.strip_prefix(&remote.name)?.strip_prefix('/')?;
            Some((remote.name.as_str(), branch))
        });
        known
            .max_by_key(|(remote, _)| remote.len())
            .or_else(|| short.split_once('/'))
            .map(|(remote, branch)| (remote.to_owned(), branch.to_owned()))
    }

    /// Ahead/behind for a branch, or `None` when it tracks nothing.
    ///
    /// `None` and `Some(0, 0)` mean different things and must render differently:
    /// one is "there is no remote to compare with", the other is "level with the
    /// remote".
    pub fn divergence_of(&self, full_ref: &str) -> Option<Divergence> {
        self.divergence.get(full_ref).copied()
    }

    /// The repository's own name, for a window title or a tab.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// What is checked out, in few words.
pub fn head_label(head: &Head, text: &Catalogue) -> String {
    match head {
        Head::Branch { name, .. } => name.short.clone(),
        Head::Unborn { name } => text.fill("head.unborn", &[("branch", &name.short)]),
        Head::Detached { target } => text.fill("head.detached", &[("commit", &target.short(7))]),
    }
}

/// The whole application.
#[derive(Debug)]
pub struct App {
    pub repos: Vec<OpenRepo>,
    pub active: Option<usize>,
    /// Most recently opened first, deduplicated.
    pub recents: Vec<PathBuf>,
    pub theme: Theme,
    /// Every theme that can be chosen: the two that ship, then whatever was
    /// found in the themes directory. Held rather than recomputed because the
    /// custom ones came off disk once, at startup.
    pub themes: Vec<Theme>,
    pub toasts: Vec<Toast>,
    /// The confirmation currently on screen, if any.
    pub confirming: Option<Confirmation>,
    /// What Git and `ssh` want to know, the first of them on screen. More than one if
    /// two repositories have an operation at the same time.
    pub asking: VecDeque<Asking>,
    /// The action sheet currently on screen, if any.
    /// The settings panel is open.
    ///
    /// A flag rather than a draft: every change applies as it is made, so there
    /// is nothing to hold and nothing to discard on close. Settings that only
    /// take effect on OK are settings people are afraid to explore.
    pub settings_open: bool,
    /// They were asked for to sign in, or to see who is signed in.
    pub settings_on_account: bool,
    /// Every user-facing string, in the language this session is running in.
    ///
    /// Held here so a widget reaches it the way it reaches the palette: through
    /// `App`, with no global and no macro that hides where the text came from.
    pub text: Catalogue,
    /// Whether dark or light is the system's to say, and `theme` only what a view
    /// that cannot ask it falls back to.
    pub follows_system: bool,
    /// The shortcuts the user remapped, in front of the built-in bindings.
    ///
    /// Shared because the key subscription carries it in its identity, and a
    /// subscription's value is cloned per event.
    pub keymap: std::sync::Arc<crate::keymap::Keymap>,
    /// The repositories being opened right now.
    ///
    /// A list rather than one, because two paths on the command line are read
    /// at the same time and a single slot would show whichever reported last.
    pub opening: Vec<Opening>,
    /// Those, and the ones that opened a moment ago. hideGit has not shown yet that it
    /// survives them.
    pub unproven: Vec<(u64, PathBuf)>,
    next_opening: u64,
    /// What the open repositories are part of, where they are part of something.
    pub workspaces: Vec<crate::workspaces::Workspace>,
    /// A chord prefix waiting for the key that completes it.
    ///
    /// `G` on its own means nothing; `G` then `W` goes to the working
    /// directory. Held here because a binding function that maps one press to
    /// one message cannot remember the press before it.
    pub chord: Option<char>,
    /// The command palette, if it is up.
    pub palette: Option<CommandPalette>,
    /// What is to be in a workspace, while the dialog about it is up.
    pub gathering: Option<Gathering>,
    /// What is cloned once somebody has seen from where.
    pub cloning: Option<Vec<Pick>>,
    /// What a task is begun with.
    pub starting: Option<Starting>,
    /// What a commit in several repositories comes to, until somebody agrees.
    pub committing: Option<Plan>,
    /// A pull request in several repositories.
    pub proposing: Option<Proposal>,
    /// The keyboard shortcut reference is open.
    ///
    /// Its own flag rather than a mode of the settings panel: it is opened from
    /// a key, read, and closed, and putting it behind a settings tab would make
    /// the answer to "what was that key again" three keystrokes away.
    pub shortcuts_open: bool,
    /// Why the last settings change did not reach the file, if it did not.
    ///
    /// Set by whoever owns the file — the shell, not the interface — because
    /// `hidegit-app` has no business knowing where `config.toml` lives. Carried
    /// as text rather than a typed error for the same reason: the crate that
    /// writes the file is the one that can say what went wrong, and this crate
    /// only has to show it.
    ///
    /// The panel says settings are saved as they are made. When that is not
    /// true, it has to say so instead — a toggle that visibly flips, a footer
    /// that claims it saved, and a change that is gone on restart is worse than
    /// having no settings screen at all.
    pub settings_error: Option<String>,
    pub sheet: Option<ActionSheet>,
    /// Where the two columns of a diff do not fit it is drawn in one.
    pub diff_is_narrow: bool,
    /// The prompt currently on screen, if any.
    pub prompt: Option<Prompt>,
    /// The forge session: one token, every open repository.
    pub forge: ForgeSession,
    /// Where a notification goes. A trait object because nothing in CI can
    /// receive one, so everything that *decides* to notify is tested against a
    /// recorder instead.
    pub notifier: Arc<dyn Notifier>,
    /// What of it was shown lately, and what waits.
    pub burst: hidegit_forge::notify::Burst,
    /// What was clicked of what `notifier` has shown.
    pub clicks: Option<hidegit_forge::Clicks>,
    /// Whether the window has focus. Half of what decides the poll interval.
    pub focused: bool,
    /// Which alerts to send, and when not to.
    pub alerts: AlertPrefs,
    /// How the window's panes are divided, and the drag that is changing it.
    ///
    /// On `App` rather than on `OpenRepo` because it is a property of the
    /// window: dragging the sidebar wider with one repository in front and
    /// finding it narrow again in the next tab would read as a bug.
    pub layout: crate::layout::Layout,
    /// Write a report to disk when hideGit panics.
    ///
    /// Held here for the same reason as the geometry switch: the panel shows it,
    /// the shell acts on it. Nothing in this crate reads it.
    pub panic_reports: bool,
    /// Ask GitHub whether there is a newer hideGit, now and every hour.
    pub check_for_updates: bool,
    /// The release the user wants to hear no more of.
    pub announced_update: Option<String>,
    pub updates: crate::updates::Updates,
    /// Reopen at the size and position the window was last closed at.
    ///
    /// Held here only so the settings panel can show and change it. The window
    /// itself belongs to the shell — `hidegit-app` never reads it, and nothing
    /// in this crate behaves differently either way.
    pub remember_geometry: bool,
    /// Nothing moves by itself, whatever the system asks for.
    pub reduce_motion: bool,
    /// Whose pull requests to show in a fork, where somebody chose.
    pub forks: ForkPrefs,
    /// The editors and terminals found when hideGit started.
    pub installed: crate::tools::Installed,
    /// Which of them to use.
    pub tools: crate::tools::Chosen,
    pub git: crate::git::Choice,
    next_toast_id: u64,
}

impl Default for App {
    fn default() -> Self {
        Self {
            repos: Vec::new(),
            active: None,
            recents: Vec::new(),
            theme: Theme::default(),
            themes: Theme::built_in(),
            settings_open: false,
            settings_on_account: false,
            text: Catalogue::default(),
            follows_system: true,
            opening: Vec::new(),
            unproven: Vec::new(),
            workspaces: Vec::new(),
            next_opening: 0,
            keymap: std::sync::Arc::default(),
            chord: None,
            palette: None,
            gathering: None,
            cloning: None,
            starting: None,
            committing: None,
            proposing: None,
            shortcuts_open: false,
            settings_error: None,
            toasts: Vec::new(),
            confirming: None,
            asking: VecDeque::new(),
            sheet: None,
            diff_is_narrow: false,
            prompt: None,
            forge: ForgeSession::default(),
            notifier: Arc::new(hidegit_forge::notify::Silent),
            burst: Default::default(),
            clicks: None,
            // Assumed focused until told otherwise: a window that has just
            // opened is being looked at, and focus is reported as it changes
            // rather than on demand.
            focused: true,
            alerts: AlertPrefs::default(),
            layout: crate::layout::Layout::default(),
            remember_geometry: true,
            reduce_motion: false,
            forks: ForkPrefs::default(),
            installed: crate::tools::Installed::default(),
            tools: crate::tools::Chosen::default(),
            git: crate::git::Choice::default(),
            panic_reports: false,
            // Nobody asks GitHub anything until the configuration says so.
            check_for_updates: false,
            announced_update: None,
            updates: crate::updates::Updates::default(),
            next_toast_id: 0,
        }
    }
}

impl App {
    /// The program that `kind` opens with, when there is one.
    pub fn tool(&self, kind: crate::tools::Kind) -> Option<crate::tools::Tool> {
        crate::tools::resolve(kind, &self.tools, &self.installed)
    }

    /// An id for an open in flight, unique for the life of the session.
    pub fn next_opening_id(&mut self) -> u64 {
        self.next_opening = self.next_opening.wrapping_add(1);
        self.next_opening
    }

    pub fn active_repo(&self) -> Option<&OpenRepo> {
        self.active.and_then(|i| self.repos.get(i))
    }

    /// How often to poll, given what is on screen.
    ///
    /// `Foreground` needs somebody actually reading the answer, which is what a
    /// selected pull request means. Being focused with the graph open is
    /// ordinary use, not a reason to ask every minute.
    pub fn activity(&self) -> Activity {
        if !self.focused {
            return Activity::Background;
        }
        let reading = self
            .active_repo()
            .is_some_and(|repo| matches!(repo.selection, Some(Selection::PullRequest(_))));

        if reading {
            Activity::Foreground
        } else {
            Activity::Normal
        }
    }

    /// Sends whatever the preferences allow, for one repository.
    ///
    /// The one place that reads the clock and consults the preferences, so
    /// there is exactly one answer to "why did that not notify me?" — rather
    /// than a filter at each of the two call sites that produce alerts.
    ///
    /// The same one can be open more than once, such as with a worktree, and each polls.
    /// Only the first of them speaks.
    ///
    /// True when some wait, and [`notify_held`](Self::notify_held) has to be called later.
    pub fn notify(&mut self, alerts: &[Alert], index: usize) -> bool {
        let of = |repo: &OpenRepo| repo.prs.repo.clone();
        let Some(about) = self.repos.get(index).and_then(of) else {
            return false;
        };
        let mut before = self.repos.iter().take(index).filter_map(of);
        if before.any(|one| one.is(&about)) {
            return false;
        }
        let allowed: Vec<Alert> = alerts
            .iter()
            .filter(|alert| self.is_to_be_told(&about, alert))
            .cloned()
            .collect();

        let (sound, now) = (self.alerts.sound, std::time::Instant::now());
        let (shown, some_wait) = self.burst.take(&allowed, &about, sound, now);
        for notification in shown {
            self.notifier.notify(notification);
        }
        some_wait
    }

    /// Sends what was too much at once.
    pub fn notify_held(&mut self) {
        let mut burst = std::mem::take(&mut self.burst);
        let still = |about: &RepoRef, alert: &Alert| self.is_to_be_told(about, alert);
        for one in burst.release(still, self.alerts.sound, std::time::Instant::now()) {
            self.notifier.notify(one);
        }
        self.burst = burst;
    }

    fn is_to_be_told(&self, about: &RepoRef, alert: &Alert) -> bool {
        // The local hour, because quiet hours are the user's evening rather
        // than UTC's. A machine with no discoverable offset falls back to UTC:
        // being an hour out on a quiet-hours boundary beats not applying them.
        let hour = time::OffsetDateTime::now_local()
            .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
            .hour();
        self.alerts.allows(alert.event, &about.to_string(), hour)
            && !self.is_looking_at(about, alert.number)
    }

    /// Whether a pull request is in front of somebody: its window has the focus, and shows it.
    pub fn is_looking_at(&self, repository: &RepoRef, number: u64) -> bool {
        self.focused
            && self.active_repo().is_some_and(|front| {
                let is_there = front.prs.repo.as_ref().is_some_and(|r| r.is(repository));
                is_there && front.selection == Some(Selection::PullRequest(number))
            })
    }

    /// The theme as `config.toml` names it.
    pub fn theme_name(&self) -> &str {
        if self.follows_system {
            Theme::SYSTEM_NAME
        } else {
            &self.theme.name
        }
    }

    /// What is in front, for a command to act on.
    pub fn front(&self) -> Front {
        Front::of(self)
    }

    /// Raises a toast carrying the error's details for copying.
    pub fn toast(&mut self, error: &UiError) {
        // It is what was asked for.
        if error.kind == (ErrorKind::Cancelled { left_a_lock: false }) {
            return;
        }
        let (summary, advice) = self.explain(error);
        let details = error.details.trim_end().to_owned();
        self.add_toast(summary, advice, details);
    }

    /// What went wrong and what to do about it, in the language of the window.
    pub fn explain(&self, error: &UiError) -> (String, String) {
        match error.kind {
            ErrorKind::Auth(problem) => self.what_to_do(problem, error),
            ErrorKind::Signing(problem) => {
                let say = |key: &str| self.text.get(key).to_owned();
                let what = match problem {
                    SigningProblem::Locked => "sign.locked",
                    SigningProblem::WrongPassphrase => "sign.wrong-passphrase",
                    SigningProblem::NoKey => "sign.no-key",
                    SigningProblem::NoProgram => "sign.no-program",
                    SigningProblem::Other => "sign.other",
                };
                (say("sign.title"), say(what))
            }
            ErrorKind::LeaseRefused => {
                let say = |key: &str| self.text.get(key).to_owned();
                (say("toast.lease.title"), say("toast.lease.body"))
            }
            ErrorKind::NoFolderPicker => {
                let say = |key: &str| self.text.get(key).to_owned();
                let what = match cfg!(target_os = "linux") {
                    true => say("picker.none.body"),
                    false => String::new(),
                };
                (say("picker.none.title"), what)
            }
            ErrorKind::NotARepository => {
                let what = [("path", &error.about as &dyn Display)];
                let title = self.text.fill("toast.not-a-repository.title", &what);
                (title, String::new())
            }
            ErrorKind::NotPermitted => {
                let what = [("repository", &error.about as &dyn Display)];
                let title = self.text.fill("toast.not-permitted.title", &what);
                (title, self.text.get("toast.not-permitted.body").to_owned())
            }
            ErrorKind::InTheWay => {
                let what = [("path", &error.about as &dyn Display)];
                (self.text.fill("toast.in-the-way", &what), String::new())
            }
            ErrorKind::BrokenList => {
                let what = [("file", &hidegit_core::listed::NAME as &dyn Display)];
                (self.text.fill("list.broken", &what), String::new())
            }
            ErrorKind::FilesElsewhere => {
                let what = [("path", &error.about as &dyn Display)];
                let title = self.text.fill("toast.files-elsewhere.title", &what);
                (
                    title,
                    self.text.get("toast.files-elsewhere.body").to_owned(),
                )
            }
            ErrorKind::BadPlace => {
                let what = [("name", &error.about as &dyn Display)];
                (self.text.fill("toast.bad-place", &what), String::new())
            }
            ErrorKind::Unmovable(why) => (why_not(why, &self.text), String::new()),
            ErrorKind::Command => {
                let what = [("command", &error.about as &dyn Display)];
                (self.text.fill("toast.command.title", &what), String::new())
            }
            _ => (error.summary.clone(), String::new()),
        }
    }

    fn add_toast(&mut self, summary: String, advice: String, details: String) -> &mut Toast {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id,
            summary,
            advice,
            details,
            is_note: false,
            offers: Vec::new(),
        });
        self.toasts.last_mut().expect("one was just added")
    }

    /// What happened at a remote that let nobody in, and what to do about it.
    fn what_to_do(&self, problem: AuthProblem, error: &UiError) -> (String, String) {
        let (title, body) = match problem {
            AuthProblem::NoCredentials => ("auth.no-credentials.title", "auth.no-credentials.body"),
            AuthProblem::Rejected => ("auth.rejected.title", "auth.rejected.body"),
            AuthProblem::KeyRefused => ("auth.key-refused.title", "auth.key-refused.body"),
            AuthProblem::KeyLocked => ("auth.key-locked.title", "auth.key-locked.body"),
            AuthProblem::UnknownHost => ("auth.unknown-host.title", "auth.unknown-host.body"),
            AuthProblem::ChangedHost => ("auth.changed-host.title", "auth.changed-host.body"),
            AuthProblem::Certificate => ("auth.certificate.title", "auth.certificate.body"),
        };
        // One where Git can ask. A clone has no remote yet, and no folder to be in.
        let is_url = error.about.contains([':', '/']);
        let verb = if is_url { "ls-remote" } else { "fetch" };
        // Git LFS has a server of its own, which a fetch by hand would not ask.
        let of_lfs = error.details.contains("batch response: ");
        let (remote, command) = if of_lfs && error.details.contains("Error downloading object") {
            (error.about.clone(), "git lfs fetch".to_owned())
        } else if of_lfs {
            (
                error.about.clone(),
                format!("git push {}", for_a_shell(&error.about)),
            )
        } else if error.about.is_empty() {
            let name = self.text.get("auth.some-remote").to_owned();
            (name, "git fetch --all".to_owned())
        } else {
            let about = for_a_shell(&error.about);
            (error.about.clone(), format!("git {verb} {about}"))
        };
        let what = [("remote", &remote as &dyn Display), ("command", &command)];
        let body = self.text.fill(body, &what);
        (self.text.fill(title, &what), body)
    }

    /// Something that is not right and that hideGit noticed itself. `title` and `body`
    /// are keys of the catalogue, and `values` go into both.
    pub fn complain(&mut self, title: &str, body: &str, values: &[(&str, &dyn Display)]) {
        self.say(title, body, values);
    }

    /// Something worth saying when nothing failed, from the catalogue too.
    pub fn note(&mut self, title: &str, body: &str, values: &[(&str, &dyn Display)]) -> &mut Toast {
        let note = self.say(title, body, values);
        note.is_note = true;
        note
    }

    fn say(&mut self, title: &str, body: &str, values: &[(&str, &dyn Display)]) -> &mut Toast {
        let (title, body) = (self.text.fill(title, values), self.text.fill(body, values));
        self.add_toast(title, body, String::new())
    }

    pub fn dismiss_toast(&mut self, id: u64) {
        self.toasts.retain(|t| t.id != id);
    }

    /// Records a repository as recently opened, newest first, without
    /// duplicates.
    pub fn remember(&mut self, path: PathBuf) {
        self.recents.retain(|p| p != &path);
        self.recents.insert(0, path);
        self.recents.truncate(MOST_RECENTS);
    }

    /// The one on screen is the first of the list, and the one hideGit opens with
    /// next time.
    pub(crate) fn remember_active(&mut self) {
        if let Some(repo) = self.active_repo() {
            let path = repo.path.clone();
            self.remember(path);
        }
    }
}

/// `about` if it is one plain word to every shell, and otherwise a gap.
fn for_a_shell(about: &str) -> &str {
    let is_plain = |c: char| c.is_alphanumeric() || "@:/._~+-".contains(c);
    match about.chars().all(is_plain) && !about.starts_with('-') {
        true => about,
        false => "…",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(total: usize, scroll: f32) -> GraphView {
        GraphView {
            total,
            scroll,
            ..GraphView::default()
        }
    }

    #[test]
    fn a_command_to_copy_is_made_of_plain_words() {
        let app = App::default();
        let said = |about: &str| {
            let error = UiError {
                about: about.to_owned(),
                ..UiError::new("no", "")
            };
            app.what_to_do(AuthProblem::NoCredentials, &error).1
        };
        assert!(said("https://h.example/a;b (c)").contains("git ls-remote …"));
        assert!(said("--upload-pack=x").contains("git fetch …"));
        for usual in [
            "git@h.example:~ana/r-1.git",
            "https://h.example:8443/r_2",
            "ação",
        ] {
            assert!(said(usual).contains(usual), "{}", said(usual));
        }
    }

    #[test]
    fn a_scrollbar_exists_only_when_there_is_something_to_scroll() {
        assert!(long(10, 0.0).thumb(20, 400.0).is_none());
        assert!(long(21, 0.0).thumb(20, 400.0).is_some());
    }

    #[test]
    fn the_thumb_reaches_both_ends_and_maps_back_to_where_it_is() {
        let top = long(100_000, 0.0).thumb(40, 800.0).unwrap();
        assert_eq!((top.top, top.height), (0.0, Thumb::SHORTEST));

        let end = long(100_000, 99_960.0).thumb(40, 800.0).unwrap();
        assert_eq!(end.top + end.height, 800.0);
        assert_eq!(end.fraction_at(end.top), 1.0);
        assert_eq!(end.fraction_at(5_000.0), 1.0, "past the end is the end");
    }

    #[test]
    fn a_press_on_the_track_takes_the_thumb_by_its_middle() {
        let thumb = long(100, 0.0).thumb(20, 400.0).unwrap();
        assert_eq!(thumb.grab(10.0), 10.0);
        assert_eq!(thumb.grab(300.0), thumb.height / 2.0);
    }

    #[test]
    fn a_page_that_arrives_does_not_nudge_a_list_scrolled_part_way_into_a_row() {
        let mut view = long(50, 0.0);
        view.append(crate::fixtures::commits(50));
        view.viewport_rows = 10;
        view.scroll = 20.5;
        let anchor = view.anchor().unwrap();
        view.restore_anchor(anchor);
        assert_eq!(view.scroll, 20.5);
    }

    #[test]
    fn recent_repositories_are_newest_first_and_deduplicated() {
        let mut app = App::default();
        app.remember(PathBuf::from("/a"));
        app.remember(PathBuf::from("/b"));
        app.remember(PathBuf::from("/a"));

        assert_eq!(app.recents, vec![PathBuf::from("/a"), PathBuf::from("/b")]);
    }

    #[test]
    fn the_recent_list_does_not_grow_without_bound() {
        let mut app = App::default();
        for i in 0..2 * MOST_RECENTS {
            app.remember(PathBuf::from(format!("/repo{i}")));
        }
        assert_eq!(app.recents.len(), MOST_RECENTS);
        let last = 2 * MOST_RECENTS - 1;
        assert_eq!(app.recents[0], PathBuf::from(format!("/repo{last}")));
    }

    #[test]
    fn a_dismissed_toast_leaves_the_others_alone() {
        let mut app = App::default();
        app.toast(&UiError::new("first", ""));
        app.toast(&UiError::new("second", ""));

        let first = app.toasts[0].id;
        app.dismiss_toast(first);

        assert_eq!(app.toasts.len(), 1);
        assert_eq!(app.toasts[0].summary, "second");
    }
}
