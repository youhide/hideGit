//! Inputs and outcomes for the operations that write.
//!
//! The write half of [`crate::GitBackend`] carries its full signature from M1 so
//! the read/write split is auditable in one file, and each operation is designed
//! properly in the milestone that implements it. Staging landed in M2 and
//! branches, remotes and the stash in M3; **the types for history rewriting —
//! [`MergeOpts`], [`RebasePlan`] and their outcomes — are still provisional and
//! will be refined in M5** rather than treated as settled.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ask::Conversation;
use crate::model::{Commit, Conflict, Divergence, ObjectId, RepoState, WorktreeStatus};

/// How a commit differs from a plain one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommitOpts {
    /// Replace the current `HEAD` commit rather than adding one.
    pub amend: bool,
    /// Append a `Signed-off-by` trailer.
    pub sign_off: bool,
    /// Allow a commit that changes nothing.
    pub allow_empty: bool,
    /// Keep the author and the date of this commit, for one that replaces it.
    pub author_of: Option<ObjectId>,
}

/// A patch to apply to part of a file: to the index, for hunk- and line-level
/// staging, or to the working directory, to discard.
///
/// Staging part of a file is done by feeding `git apply --cached` a patch
/// rather than by rewriting the index directly: the same code path handles
/// hunks, line selections and reverse application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub file: PathBuf,
    /// The patch text, in unified diff format.
    ///
    /// Built by [`crate::patch::serialize`], or by
    /// [`crate::patch::serialize_reverse`] when `reverse` is set, from the diff
    /// the staging view is already showing, so what is applied is what was on
    /// screen.
    ///
    /// Bytes, because a file is not always UTF-8 and has to come back as it was.
    pub text: Vec<u8>,
    /// Apply in reverse — how unstaging and discarding are expressed.
    pub reverse: bool,
}

/// Where a new branch or tag starts.
///
/// A commit id and a ref name are not interchangeable: `git branch feat main`
/// records `main`'s commit, but naming the ref is what the user asked for and is
/// what Git's own reflog will say. Keeping them distinct also means a caller does
/// not have to resolve a ref before it can use one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPoint {
    /// Wherever `HEAD` is now.
    Head,
    Commit(ObjectId),
    /// A ref name, full or short — whatever the user picked from.
    Ref(String),
}

/// What `checkout` should switch to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutTarget {
    Branch(String),
    /// Results in a detached `HEAD`.
    Commit(ObjectId),
    NewBranch {
        name: String,
        from: StartPoint,
    },
    /// A remote-tracking branch, as a new local branch that tracks it.
    ///
    /// The most common single action in a day's work, and not expressible as
    /// [`CheckoutTarget::NewBranch`]: that would create a branch at the same
    /// commit with no upstream, so the first push would need `--set-upstream`
    /// and the sidebar would show no ahead/behind.
    TrackRemote {
        /// The remote-tracking ref, e.g. `origin/feat`.
        remote_ref: String,
        /// The local branch to create, e.g. `feat`.
        local: String,
    },
}

/// A tag to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSpec {
    pub name: String,
    pub at: StartPoint,
    /// `Some` makes it an annotated tag carrying this message; `None` makes it a
    /// lightweight tag, which is just a ref.
    pub message: Option<String>,
}

/// How hard a push is allowed to push.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ForceMode {
    #[default]
    None,
    /// `--force-with-lease --force-if-includes`: refuses if the remote moved since
    /// the last fetch, and if that fetch brought commits this branch never had. The
    /// lease alone holds again as soon as anything has fetched.
    /// The default whenever a force is requested at all.
    WithLease,
    /// `--force`. Has to be selected deliberately; never a fallback for a
    /// failed lease.
    Force,
}

/// What to push where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSpec {
    pub refspec: String,
    pub force: ForceMode,
    pub set_upstream: bool,
}

/// How much of a remote to fetch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchOpts {
    /// Delete remote-tracking refs whose remote branch is gone.
    pub prune: bool,
    /// Fetch tags reachable from the fetched refs.
    pub tags: bool,
    /// Every configured remote rather than one named one.
    pub all_remotes: bool,
}

/// What a new worktree checks out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeSpec {
    /// A branch to create at the same moment, the `-b` in
    /// `git worktree add -b`.
    ///
    /// `None` checks out `start` as it stands, which detaches when `start` is a
    /// commit. It also means the checkout can be **refused**: a branch already
    /// checked out in another worktree cannot be checked out again, and hideGit
    /// does not paper over that — the refusal is the rule working.
    pub new_branch: Option<String>,
    /// Where the new checkout starts. [`StartPoint::Head`] is what
    /// `git worktree add` uses when given nothing.
    pub start: StartPoint,
}

/// How much a submodule update should do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubmoduleUpdate {
    /// Register submodules that have never been set up, and clone them.
    ///
    /// Not a convenience flag. Without it `git submodule update` **exits 0
    /// having done nothing** for an uninitialised submodule, printing a hint
    /// and no error — so a caller that ignores this would report success for an
    /// operation that changed nothing at all. That is why
    /// [`crate::GitBackend::update_submodules`] answers with the state
    /// afterwards rather than with `()`.
    pub init: bool,
    /// Recurse into submodules that have submodules of their own.
    pub recursive: bool,
}

/// What a fetch brought back.
///
/// The names are as `git` printed them — usually short, like `origin/main` — so
/// they are for showing a person, not for resolving. An empty outcome means the
/// fetch worked and there was nothing to summarise, never that it failed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchOutcome {
    pub updated: Vec<String>,
    pub pruned: Vec<String>,
}

/// What came of an action on one of several repositories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Fetched,
    /// It was moved to its upstream, over so many commits.
    Pulled(usize),
    /// There was nothing to pull.
    UpToDate,
    /// It was not there, and is now.
    Arrived,
    /// The branch of a task is checked out. `is_new` when it was not there before.
    Branched {
        is_new: bool,
    },
    Committed(ObjectId),
    Pushed,
    /// It is as it was.
    Left(LeftAlone),
}

/// Why nothing was done to one of several repositories. None of these is a failure: it
/// takes somebody who looks at that one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeftAlone {
    NoRemote,
    /// In the middle of a merge, a rebase or the like.
    InProgress(RepoState),
    /// Something is not committed.
    Changed(usize),
    /// No branch is checked out, or it has no commit yet.
    NoBranch,
    NoUpstream,
    /// Its upstream was deleted.
    UpstreamGone,
    /// Both sides have commits of their own.
    Diverged(Divergence),
    /// Git would write over these, which it ignores, and not say so.
    WouldOverwrite(Vec<PathBuf>),
    NothingToCommit,
    /// What would be committed is not what somebody looked at any more.
    NotAsShown,
    /// It is not on the branch of the task any more.
    OtherBranch,
}

/// What a commit of a member would take: what is staged, or everything if nothing is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToCommit {
    pub is_staged: bool,
    /// In order, without repeating any.
    pub paths: Vec<PathBuf>,
    /// Changed too, and not to go in.
    pub left_out: Vec<PathBuf>,
    /// Of these `paths` only a part goes in.
    pub parts: Vec<Patch>,
}

impl ToCommit {
    /// `None` when there is nothing, or a conflict to settle first.
    pub fn of(status: &WorktreeStatus) -> Option<Self> {
        if !status.conflicted.is_empty() || status.state.is_in_progress() {
            return None;
        }
        let is_staged = !status.staged.is_empty();
        let mut paths: Vec<PathBuf> = match is_staged {
            true => status.staged.iter().map(|file| file.path.clone()).collect(),
            false => {
                let changed = status.unstaged.iter().map(|file| &file.path);
                let all = changed.chain(&status.untracked);
                // Git would record a commit of a new repository and none of its files,
                // which hardly anybody means.
                let is_new =
                    |path: &&PathBuf| status.is_nested(path) && status.untracked.contains(*path);
                all.filter(|path| !is_new(path)).cloned().collect()
            }
        };
        paths.sort();
        paths.dedup();
        (!paths.is_empty()).then_some(Self {
            is_staged,
            paths,
            left_out: Vec::new(),
            parts: Vec::new(),
        })
    }

    /// The same without the files that `takes` says no to, and with only `parts` of others.
    /// `None` when nothing is left. What is staged is taken as it is.
    pub fn only(self, takes: impl Fn(&Path) -> bool, parts: Vec<Patch>) -> Option<Self> {
        if self.is_staged {
            return Some(self);
        }
        let (paths, left_out): (Vec<_>, _) = self.paths.into_iter().partition(|path| takes(path));
        (!paths.is_empty()).then_some(Self {
            paths,
            left_out,
            parts,
            ..self
        })
    }

    /// Whether it was made from what `now` would take.
    pub(crate) fn is_of(&self, now: &Self) -> bool {
        let mut all: Vec<_> = self.paths.iter().chain(&self.left_out).collect();
        all.sort();
        self.is_staged == now.is_staged && all.into_iter().eq(&now.paths)
    }
}

/// Which remote to pull from.
///
/// There is deliberately no strategy field. `pull.rebase`, `pull.ff` and
/// `rebase.autoStash` are the user's own Git configuration, and carrying that
/// configuration is half the reason writes shell out at all — a pull that
/// behaved differently here than in the same user's terminal would be exactly
/// the surprise the hybrid backend exists to avoid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullOpts {
    /// `None` uses the current branch's configured upstream remote.
    pub remote: Option<String>,
    /// Goes ahead over ignored files, which [`PullOutcome::WouldOverwrite`] named.
    pub overwrite: bool,
    /// How to bring both sides together, where the configuration does not say. Without
    /// it [`PullOutcome::Diverged`] comes back.
    pub reconcile: Option<Reconcile>,
}

/// What a pull does when both sides have commits of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconcile {
    Merge,
    Rebase,
}

/// Something that writes files into the working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    Checkout(CheckoutTarget),
    HardReset(ObjectId),
    Merge(String),
    Rebase {
        onto: String,
        /// Replays the commits as they are, and so does nothing when they are on
        /// `onto` already.
        ordinary: bool,
    },
    CherryPick(Vec<ObjectId>),
    Revert(Vec<ObjectId>),
    /// Applying a stash, or popping it.
    Stash(ObjectId),
    Control(SequenceControl),
}

/// How a pull ended. Conflicts are an outcome, not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullOutcome {
    UpToDate,
    FastForwarded(ObjectId),
    /// A merge or a rebase, depending on the user's configuration, that landed.
    Integrated(ObjectId),
    Conflicted(Vec<Conflict>),
    /// Fetched, and stopped there: Git would write over these, which it ignores,
    /// and not say so.
    WouldOverwrite(Vec<PathBuf>),
    /// Fetched, and stopped there: both sides have commits of their own, and nothing
    /// says whether to merge or to rebase. Git refuses then.
    Diverged,
    /// As [`MergeOutcome::StashKept`], for a merge or a rebase.
    StashKept(ObjectId),
}

/// What a push did, per ref.
///
/// `rejected` is not, by itself, an error: pushing several refs at once can update
/// some and be refused others, and reporting only the failure would hide what did
/// land. A push where *nothing* landed is a plain failure, and Git's own hint —
/// which says exactly what to do about a non-fast-forward — is what gets shown.
///
/// Names are as `git` printed them, so the short form. For display, not for
/// resolving.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushOutcome {
    pub updated: Vec<String>,
    pub rejected: Vec<String>,
}

/// Whether a merge may or must fast-forward.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FastForward {
    #[default]
    Allow,
    /// Fail rather than create a merge commit.
    Only,
    /// Always create a merge commit.
    Never,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeOpts {
    pub fast_forward: FastForward,
    pub message: Option<String>,
}

/// How a merge ended. Conflicts are an outcome, not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    UpToDate,
    FastForwarded(ObjectId),
    Merged(ObjectId),
    Conflicted(Vec<Conflict>),
    /// Done, but the changes that `merge.autoStash` put away before left conflicts
    /// when they were put back. This is the stash, which Git keeps then.
    StashKept(ObjectId),
}

/// What to do with one commit during a rebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    Reword,
    Edit,
    Squash,
    Fixup,
    Drop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseStep {
    pub action: RebaseAction,
    pub commit: ObjectId,
}

/// What `git rebase --interactive` would put in its todo list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RebasePreview {
    /// The commits it would replay, **oldest first**.
    pub commits: Vec<Commit>,
    /// How many merges it would leave out. A rebase flattens them: what each side
    /// brought is replayed, and the merge itself, with any conflict solved in it,
    /// is not.
    pub merges: usize,
}

/// What kind of rebase to run.
///
/// An enum rather than a struct with a list and a flag, because two of the
/// three are mutually exclusive by construction and a struct could hold both.
/// `--autosquash` rewrites Git's todo list *before* the sequence editor runs,
/// so a plan that replaced the file would discard exactly what autosquash did —
/// a combination that has to be unrepresentable rather than documented as
/// ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RebasePlan {
    /// Replay the commits as they are. No todo list and no sequence editor.
    #[default]
    Ordinary,
    /// Git's own todo list, with `fixup!` and `squash!` commits moved under the
    /// commits they name, accepted unedited.
    ///
    /// Git computes the ordering and hideGit does not touch it.
    /// [ADR-0007](../../docs/adr/0007-rebase-plan-through-the-environment.md)
    /// rejected re-implementing rebase precisely so that things like this stay
    /// Git's, and stay identical to what the same user gets in a terminal.
    Autosquash,
    /// hideGit's own todo list, in application order, from the plan editor.
    Steps(Vec<RebaseStep>),
}

impl RebasePlan {
    /// The steps this plan carries, empty for the two that carry none.
    pub fn steps(&self) -> &[RebaseStep] {
        match self {
            Self::Steps(steps) => steps,
            Self::Ordinary | Self::Autosquash => &[],
        }
    }
}

/// What becomes of a path in conflict, taken as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    Ours,
    Theirs,
    /// The path goes away.
    Neither,
}

/// The commit a rebase stopped at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebasePaused {
    /// Its id from before the rebase.
    pub at: ObjectId,
    /// Whether it has been committed, and `HEAD` is what it became. Not so after
    /// a conflict, where the resolution is still to be committed.
    pub applied: bool,
}

/// How a rebase, cherry-pick or revert ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceOutcome {
    Completed(Remarks),
    /// Stopped part-way, either on a conflict or on an `edit` step. The
    /// repository stays in this state until it is continued or aborted.
    Stopped {
        at: ObjectId,
        conflicts: Vec<Conflict>,
    },
}

impl SequenceOutcome {
    /// Completed, with nothing to add.
    pub const DONE: Self = Self::Completed(Remarks {
        dropped: 0,
        stash_kept: false,
    });
}

/// What there is to say about an operation that went well.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Remarks {
    /// How many commits a rebase left out, because what they change is there
    /// already and they would have been empty.
    pub dropped: usize,
    /// `rebase.autoStash` put the changes away before, and putting them back left
    /// conflicts. Git keeps the stash then.
    pub stash_kept: bool,
}

/// How far a reset moves, and what it does to the index and working tree.
///
/// The three are spelled out rather than collapsed into a boolean because the
/// difference between them is exactly the difference between losing work and
/// not: `Hard` is the only Git operation in hideGit that destroys uncommitted
/// changes without writing them anywhere first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResetMode {
    /// Move `HEAD`. The index and working tree are left alone, so what the
    /// commits contained shows up as staged changes.
    Soft,
    /// Move `HEAD` and reset the index. Changes survive as unstaged.
    #[default]
    Mixed,
    /// Move `HEAD`, the index *and* the working tree. Uncommitted work is
    /// gone, and no reflog entry brings it back.
    Hard,
}

impl ResetMode {
    /// The `git reset` flag for this mode.
    pub fn flag(self) -> &'static str {
        match self {
            ResetMode::Soft => "--soft",
            ResetMode::Mixed => "--mixed",
            ResetMode::Hard => "--hard",
        }
    }

    /// True when the mode can discard uncommitted work.
    ///
    /// The UI reads this to decide whether the action needs the confirmation
    /// that names what is about to be lost.
    pub fn is_destructive(self) -> bool {
        matches!(self, ResetMode::Hard)
    }
}

/// What to do with an operation the repository is in the middle of.
///
/// Every one of merge, rebase, cherry-pick and revert can stop part-way, and
/// all four are continued and aborted by the same three verbs, so they share
/// one type rather than growing a near-identical enum each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceControl {
    /// Record the resolution and carry on with the remaining steps.
    Continue,
    /// Restore the repository to exactly its state before the operation began.
    Abort,
    /// Drop the current commit and move to the next. Not valid for a merge,
    /// which has a single step to skip.
    Skip,
}

/// What to do to the stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StashOp {
    Push {
        message: Option<String>,
        include_untracked: bool,
    },
    /// By the commit it is stored as. A position is only good until the next
    /// `git stash` in a terminal, and dropping what moved into it loses the wrong
    /// one.
    Apply(ObjectId),
    Pop(ObjectId),
    Drop(ObjectId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StashOutcome {
    Created(ObjectId),
    /// There was nothing to put away.
    Nothing,
    Applied,
    Dropped,
    Conflicted(Vec<Conflict>),
}

/// A progress report from a long-running operation.
///
/// Anything that may exceed roughly 300ms reports in a real unit — objects,
/// commits, bytes — rather than an indeterminate spinner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressUpdate {
    pub phase: String,
    pub done: u64,
    /// `None` when the total is not known yet.
    pub total: Option<u64>,
}

/// Where progress reports go.
///
/// A trait object rather than a channel so `hidegit-core` stays free of any
/// particular async runtime; the UI adapts it to a `Subscription`.
pub trait ProgressSink: Send + Sync {
    fn report(&self, update: ProgressUpdate);

    /// The one with the person who started this and is there to be asked. Without it
    /// nobody is, and what would have been asked fails.
    fn conversation(&self) -> Option<&Conversation> {
        None
    }
}

impl ProgressUpdate {
    /// Parses one line of `git --progress` output, if it is one.
    ///
    /// Git writes `Receiving objects:  42% (42/100)`, sometimes prefixed with
    /// `remote: `, and rewrites the line in place with a bare carriage return.
    /// Parsed by hand rather than with a regular expression: this is the only
    /// pattern that needs matching, and `crate::process::parse_version` is the
    /// precedent for keeping the dependency list short.
    ///
    /// Returns `None` for anything else — a summary line, a warning, a hint.
    /// That is not a failure; the caller keeps the text for `stderr` and moves on.
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim().strip_prefix("remote: ").unwrap_or(line.trim());

        // `<phase>: <n>% (<done>/<total>)`. The colon is the anchor, and the
        // phase is everything before it.
        let (phase, rest) = line.split_once(':')?;
        if phase.is_empty() || !phase.chars().all(|c| c.is_alphabetic() || c == ' ') {
            return None;
        }

        // The counts are what carry meaning; the percentage is redundant with
        // them and is skipped rather than parsed twice.
        let open = rest.find('(')?;
        let counts = rest[open + 1..].split(')').next()?;
        let (done, total) = counts.split_once('/')?;

        Some(Self {
            phase: phase.trim().to_owned(),
            done: done.trim().parse().ok()?,
            total: total.trim().parse().ok(),
        })
    }

    /// Progress as a fraction, when the total is known.
    pub fn fraction(&self) -> Option<f32> {
        match self.total {
            Some(total) if total > 0 => Some((self.done as f32 / total as f32).clamp(0.0, 1.0)),
            _ => None,
        }
    }
}

/// Discards progress. For calls that do not display any.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn report(&self, _update: ProgressUpdate) {}
}

/// A cooperative request to stop a long operation.
///
/// An `Arc<AtomicBool>` rather than a channel for the same reason
/// [`ProgressSink`] is a trait object: `hidegit-core` stays free of any
/// particular async runtime. Cloning shares the flag, so the UI keeps one handle
/// and the blocking worker keeps another.
///
/// Setting it does not stop anything by itself — whoever runs the subprocess
/// polls it and kills the child. Cancelling a `git` command can leave
/// `index.lock` behind, which is reported rather than deleted; see
/// [`crate::process::GitCommand::run_streaming`].
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the operation to stop. Idempotent, and never blocks.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// What to look for in history.
///
/// One field rather than a field per kind: people type a fragment and expect it
/// to be found, not to first classify it as a hash or an author. Every field is
/// searched and the caller is told which one matched, so the result list can
/// say *why* a commit is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// Matched case-insensitively against the summary, the body, the author's
    /// name and email, and — as a prefix — the commit id.
    pub text: String,
    /// How many matches to stop at.
    ///
    /// A search with no matches walks the whole history whatever this is; the
    /// cap bounds the *result*, not the work, and the caller says so rather
    /// than implying it found everything.
    pub limit: usize,
}

/// Why a commit is in the results.
///
/// Shown next to each hit: a list that cannot say whether it matched the
/// message or the author leaves the reader to guess, and guessing wrong sends
/// them back to the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField {
    Summary,
    Body,
    Author,
    Hash,
}

impl SearchField {
    pub fn label(self) -> &'static str {
        match self {
            SearchField::Summary => "summary",
            SearchField::Body => "message body",
            SearchField::Author => "author",
            SearchField::Hash => "hash",
        }
    }
}

/// One commit that matched, and what matched in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub commit: Commit,
    pub field: SearchField,
}

/// What a search found, and whether it found everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// True when the walk stopped at the limit rather than at the end of
    /// history.
    ///
    /// The difference is the difference between "these are the matches" and
    /// "these are the first matches", and a list that does not distinguish them
    /// is a list that lies by omission.
    pub truncated: bool,
}

/// Blame output. Lands in M6.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blame {
    pub lines: Vec<BlameLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    pub commit: ObjectId,
    /// 1-based line number in the file as of the blamed revision.
    pub lineno: u32,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_read_out_of_gits_own_counts() {
        let update = ProgressUpdate::parse("Receiving objects:  42% (42/100)").expect("a count");
        assert_eq!(update.phase, "Receiving objects");
        assert_eq!(update.done, 42);
        assert_eq!(update.total, Some(100));
        assert_eq!(update.fraction(), Some(0.42));
    }

    #[test]
    fn a_remote_prefix_is_the_remotes_progress_not_a_phase_name() {
        let update =
            ProgressUpdate::parse("remote: Counting objects:  50% (3/6)").expect("a count");
        assert_eq!(update.phase, "Counting objects");
        assert_eq!(update.done, 3);
    }

    #[test]
    fn a_finished_phase_still_reports_its_final_counts() {
        // Git appends `, done.` to the last line of a phase. The counts before
        // it are the ones that matter, so the trailing text must not defeat it.
        let update =
            ProgressUpdate::parse("Resolving deltas: 100% (12/12), done.").expect("a count");
        assert_eq!((update.done, update.total), (12, Some(12)));
        assert_eq!(update.fraction(), Some(1.0));
    }

    #[test]
    fn a_rate_after_the_counts_is_ignored_rather_than_confusing_the_parse() {
        let update =
            ProgressUpdate::parse("Receiving objects:  90% (90/100), 1.20 MiB | 500 KiB/s")
                .expect("a count");
        assert_eq!((update.done, update.total), (90, Some(100)));
    }

    #[test]
    fn lines_that_are_not_progress_are_not_an_error() {
        // Everything git writes to stderr comes through this parser. Warnings,
        // hints and summaries are kept for `stderr` and must not be mistaken
        // for counts.
        for line in [
            "",
            "From /tmp/remote",
            "   a3f9c21..b7e2d10  main       -> origin/main",
            "warning: redirecting to https://example.invalid/repo.git/",
            "hint: use --force-with-lease",
            "fatal: could not read Username for 'https://example.invalid'",
        ] {
            assert_eq!(
                ProgressUpdate::parse(line),
                None,
                "{line:?} is not a progress report"
            );
        }
    }

    #[test]
    fn an_unknown_total_still_reports_what_is_done() {
        let update = ProgressUpdate {
            phase: "Enumerating objects".to_owned(),
            done: 17,
            total: None,
        };
        assert_eq!(
            update.fraction(),
            None,
            "no total means no fraction to show"
        );
    }

    #[test]
    fn a_cancel_token_is_shared_by_every_clone_of_it() {
        // The UI holds one and the blocking worker holds another; a cancel on
        // either has to be visible to the other or nothing stops.
        let held_by_ui = CancelToken::new();
        let held_by_worker = held_by_ui.clone();

        assert!(!held_by_worker.is_cancelled());
        held_by_ui.cancel();
        assert!(held_by_worker.is_cancelled());

        // Idempotent: a second click on Cancel is not an error.
        held_by_ui.cancel();
        assert!(held_by_worker.is_cancelled());
    }
}
