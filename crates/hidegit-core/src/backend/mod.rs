//! The one seam every Git access goes through.
//!
//! There is exactly one production implementation, [`HybridBackend`], which
//! routes each method to either `gix` or the system `git` binary. The trait
//! exists for three concrete reasons, none of them speculative abstraction:
//!
//! 1. **It is the migration path.** As gitoxide lands `push` and a complete
//!    rebase workflow, methods move from the CLI side to the gix side one at a
//!    time, and this trait's test suite is the contract that says the move did
//!    not change behaviour.
//! 2. **It makes the split auditable.** One file answers "what do we shell out
//!    for, and why is this one still on the CLI side?"
//! 3. **It enables a fake.** [`FakeBackend`] lets `hidegit-app` be tested
//!    against scripted repository states, including error states that are
//!    painful to produce with a real repository.
//!
//! See `docs/ARCHITECTURE.md#the-gitbackend-seam`.

mod areas;
pub(crate) mod gix_read;
mod hybrid;
mod members;
mod overwrites;
mod refresh;
mod tasks;
mod whitespace;

#[cfg(any(test, feature = "fake"))]
mod fake;

pub use gix_read::is_repository;
pub use hybrid::HybridBackend;
pub(crate) use members::{DEPTH, is_ignored, is_skipped, origin};
pub use members::{fetch_one, look_over, members, pull_one, summary, workspace_of};
pub use tasks::{Bases, Published, bases, begin_one, commit_one, published, push_one};

#[cfg(any(test, feature = "fake"))]
pub use fake::{Failure, FakeBackend, WriteCall};

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::error::GitError;
use crate::ignore::IgnoreRule;
use crate::model::{
    Blob, Commit, CommitDetail, Diff, DiffTarget, Divergence, FileChange, FileDiff, Head, LogPage,
    ObjectId, ReflogEntry, Refs, Remote, RepoState, RevSpec, Sides, Stages, StashEntry, Stretch,
    Submodule, Whitespace, Worktree, WorktreeStatus,
};
use crate::ops::{
    Blame, CancelToken, CheckoutTarget, CommitOpts, FetchOpts, FetchOutcome, Incoming, MergeOpts,
    MergeOutcome, Patch, ProgressSink, PullOpts, PullOutcome, PushOutcome, PushSpec, RebasePaused,
    RebasePlan, RebasePreview, ResetMode, SearchQuery, SearchResults, SequenceControl,
    SequenceOutcome, StartPoint, StashOp, StashOutcome, SubmoduleUpdate, TagSpec, Take,
    WorktreeSpec,
};

/// Everything hideGit can ask of a repository.
///
/// The read half runs on `gix`; the write half shells out to `git`.
///
/// The whole surface was declared from M1 and filled in milestone by milestone,
/// with the unlanded methods returning [`GitError::NotImplementedYet`] so the
/// shape stayed visible in one file. As of M6 **every method is implemented**,
/// and that variant is no longer produced here — it stays in the error type for
/// whatever a later backend cannot do.
pub trait GitBackend: Send + Sync + std::fmt::Debug {
    /// Opens a repository, searching upward from `path` for one.
    fn open(path: &Path) -> Result<Self, GitError>
    where
        Self: Sized;

    // ---- read: gix ---------------------------------------------------

    /// The worktree root, or the repository directory for a bare repository.
    fn workdir(&self) -> &Path;

    /// The `.git` directory.
    fn git_dir(&self) -> &Path;

    fn head(&self) -> Result<Head, GitError>;

    fn refs(&self) -> Result<Refs, GitError>;

    /// Which operation, if any, the repository is in the middle of.
    ///
    /// Read separately from [`GitBackend::status`] because it is cheap — a
    /// handful of `stat` calls — and the UI consults it before rendering any
    /// action at all.
    fn repo_state(&self) -> Result<RepoState, GitError>;

    /// One page of history.
    ///
    /// Commits come back newest first, in topological order with commit date
    /// as the tiebreak: a commit always precedes its parents, and the layout
    /// does not re-sort. Sorting by date alone would produce a graph with
    /// edges pointing upward, because commit dates lie — clock skew and
    /// rebases both produce out-of-order timestamps.
    fn log(&self, spec: &RevSpec, page: LogPage) -> Result<Vec<Commit>, GitError>;

    /// How many commits `spec` reaches, for sizing the scrollbar.
    fn commit_count(&self, spec: &RevSpec) -> Result<usize, GitError>;

    /// The folders of the packages of a repository that has several, by path. Empty
    /// for one that has fewer than two.
    fn areas(&self) -> Result<Vec<PathBuf>, GitError>;

    /// The commits of `spec` that changed something below `folder`.
    ///
    /// Reads one stretch of history from the commit at `from` on, and says how far it
    /// got: on a large repository all of it takes a second or more.
    fn log_below(&self, spec: &RevSpec, folder: &Path, from: usize) -> Result<Stretch, GitError>;

    /// One commit alone, without looking at any file.
    fn commit(&self, id: ObjectId) -> Result<Commit, GitError>;

    /// One commit with the file list the detail pane shows, and the diff that the list
    /// is made of.
    fn commit_with_diff(&self, id: ObjectId) -> Result<(CommitDetail, Diff), GitError>;

    fn diff(&self, target: &DiffTarget) -> Result<Diff, GitError> {
        self.diff_with(target, Whitespace::Shown)
    }

    /// The same, with changes of whitespace left out if `whitespace` says so. The files
    /// are the same ones in the same order either way.
    fn diff_with(&self, target: &DiffTarget, whitespace: Whitespace) -> Result<Diff, GitError>;

    /// The diffs of some files of the working directory, out of a [`GitBackend::status`],
    /// in the same order. `target` says whether what is staged of them or what is not.
    fn diff_of(
        &self,
        target: &DiffTarget,
        files: &[FileChange],
        whitespace: Whitespace,
    ) -> Result<Vec<FileDiff>, GitError> {
        let mut all = self.diff_with(target, whitespace)?.files;
        all.retain(|file| files.iter().any(|one| one.path == file.path));
        Ok(all)
    }

    /// The whole of a file on both sides of `target`, for what is not shown as
    /// lines. `from` is what it is called on the old side.
    fn sides(&self, target: &DiffTarget, from: &Path, path: &Path) -> Result<Sides, GitError>;

    /// The diff that adding an untracked file would make, or `None` when `path`
    /// is a folder.
    fn untracked(&self, path: &Path) -> Result<Option<FileDiff>, GitError>;

    fn read_blob(&self, id: ObjectId) -> Result<Blob, GitError>;

    /// How many merges an ordinary rebase onto `onto` would flatten: what they brought
    /// is replayed, and they are not. None when `rebase.rebaseMerges` keeps them.
    fn flattens(&self, onto: &str) -> Result<usize, GitError>;

    /// The files Git would write over without refusing, if it did `by` now. They are
    /// in no commit: untracked for a hard reset, and ignored for everything else,
    /// where Git refuses over the others itself.
    ///
    /// Looked at just before, and nothing holds them still in between.
    fn overwrites(&self, by: &Incoming) -> Result<Vec<PathBuf>, GitError>;

    /// Working directory state.
    fn status(&self) -> Result<WorktreeStatus, GitError>;

    /// Whether the last [`Self::status`] read files that did not change, because the index
    /// has another time for them. Who gets `true` calls [`Self::refresh_index`], and nobody
    /// else is told until then.
    fn is_index_behind(&self) -> bool;

    /// Writes the times of such files to the index, as `git status` does. It does nothing
    /// if the index is locked. `git` runs for it, with nothing the repository would start
    /// but the filters of those files, which [`Self::status`] runs as well.
    fn refresh_index(&self) -> Result<(), GitError>;

    /// The remotes `git remote` would list, with their URLs.
    ///
    /// Separate from [`Refs::remotes`], which holds remote-*tracking* branches: a
    /// remote that has been added but never fetched has no tracking refs, and
    /// leaving it out would be saying it does not exist.
    fn remotes(&self) -> Result<Vec<Remote>, GitError>;

    /// The stash, newest entry first.
    ///
    /// An empty vector for a repository that has never stashed — `refs/stash`
    /// simply does not exist, which is not an error.
    fn stashes(&self) -> Result<Vec<StashEntry>, GitError>;

    /// The submodules `.gitmodules` declares, in path order.
    ///
    /// An empty vector for the overwhelming majority of repositories, which
    /// have no `.gitmodules` at all — absence is not an error.
    ///
    /// Costs one repository open per submodule, because "where is the nested
    /// checkout actually at" can only be answered by the nested repository.
    /// That is why this is its own method rather than part of
    /// [`GitBackend::refs`], which the filesystem watcher rereads on every
    /// file save.
    fn submodules(&self) -> Result<Vec<Submodule>, GitError>;

    /// Every checkout of this repository, the main one first.
    ///
    /// Never empty for a repository with a working directory: the one hideGit
    /// is looking at is a worktree, and a list that started empty would be
    /// saying otherwise. A bare repository can legitimately have none.
    ///
    /// Costs a repository open per worktree, because `HEAD` is a property of
    /// the checkout rather than of the registration — which is the whole point
    /// of reading them, since a branch checked out in one worktree cannot be
    /// checked out in another.
    fn worktrees(&self) -> Result<Vec<Worktree>, GitError>;

    /// Whether anything in this repository is tracked with Git LFS.
    ///
    /// Reads the attribute files rather than asking `git lfs`, because the
    /// question is what the *repository* declares and that is answerable with
    /// or without the tool installed — which is exactly the situation worth
    /// reporting.
    ///
    /// The root `.gitattributes` and `.git/info/attributes` only. `git lfs
    /// track` writes to the first and a user may have written the second;
    /// attribute files in subdirectories are legal and not scanned, because
    /// walking the tree on every open to answer a yes/no question is not worth
    /// what it costs. A repository that tracks LFS only from a nested file
    /// therefore answers `false` — stated here rather than discovered.
    fn uses_lfs(&self) -> Result<bool, GitError>;

    /// Ahead/behind for every local branch that has an upstream, keyed by the
    /// branch's full ref name.
    ///
    /// One call rather than one per branch, so the UI spends one task and one
    /// message on it. Deliberately **not** folded into [`GitBackend::refs`]: this
    /// costs a commit walk per branch, `refs` is reread on every file save
    /// through the filesystem watcher, and ahead/behind only changes when a ref
    /// moves.
    fn divergence(&self) -> Result<HashMap<String, Divergence>, GitError>;

    /// Line-by-line authorship. Lands in M6.
    fn blame(&self, path: &Path, at: ObjectId) -> Result<Blame, GitError>;

    /// Drops everything cached about the repository, after something changed it.
    ///
    /// Two things are cached, and both have to go. The history walk is memoised
    /// because computing topological order is the expensive part of drawing a
    /// graph. And gitoxide caches `.git/config` from the moment a repository is
    /// opened, so a `git` command that rewrites it — a branch rename, a remote
    /// change, `push --set-upstream` — leaves the read side describing the old
    /// file. That second one fails quietly: an upstream simply disappears.
    fn invalidate(&self);

    // ---- write: git CLI ----------------------------------------------

    fn stage(&self, paths: &[&Path]) -> Result<(), GitError>;

    /// Applies a patch to the index, which is how hunk- and line-level staging is
    /// expressed — and, applied in reverse, how unstaging is.
    fn stage_patch(&self, patch: &Patch) -> Result<(), GitError>;

    fn unstage(&self, paths: &[&Path]) -> Result<(), GitError>;

    /// Puts files back to what the index has, and deletes the new ones.
    fn discard(&self, paths: &[&Path]) -> Result<(), GitError>;

    /// Puts files back to what the last commit has, whether their changes are staged or
    /// not, and deletes the ones it does not have.
    fn discard_all(&self, paths: &[&Path]) -> Result<(), GitError>;

    /// Adds a line to the `.gitignore` at the top of the repository. What Git tracks
    /// already stays tracked.
    fn ignore(&self, rule: &IgnoreRule) -> Result<(), GitError>;

    /// Applies a patch to the working directory and leaves the index alone:
    /// discarding part of a file, when the patch is a reversed one.
    fn discard_patch(&self, patch: &Patch) -> Result<(), GitError>;

    /// Returns the new commit's id, read back rather than assumed: a hook or a
    /// signature can change what was actually recorded.
    fn create_commit(&self, message: &str, opts: CommitOpts) -> Result<ObjectId, GitError>;

    /// Switches `HEAD`, and the working tree with it.
    ///
    /// Fails rather than discarding anything when local changes would be
    /// overwritten. hideGit does not stash on the user's behalf: that moves their
    /// work somewhere they did not ask for.
    fn checkout(&self, target: &CheckoutTarget) -> Result<(), GitError>;

    /// Creates a branch without switching to it.
    fn create_branch(&self, name: &str, from: &StartPoint) -> Result<(), GitError>;

    fn rename_branch(&self, from: &str, to: &str) -> Result<(), GitError>;

    /// Deletes a branch. `force` is what allows deleting an unmerged one, and it
    /// is never a silent retry after the safe form was refused.
    fn delete_branch(&self, name: &str, force: bool) -> Result<(), GitError>;

    fn create_tag(&self, spec: &TagSpec) -> Result<(), GitError>;

    fn delete_tag(&self, name: &str) -> Result<(), GitError>;

    /// Creates a checkout at `path`, registered against this repository.
    ///
    /// Fails rather than choosing for the user when the branch is already
    /// checked out somewhere else: that is the one rule worktrees have, and
    /// hiding it would make the second checkout silently a different thing from
    /// what was asked for.
    fn add_worktree(&self, path: &Path, spec: &WorktreeSpec) -> Result<(), GitError>;

    /// Removes a checkout and its registration.
    ///
    /// `force` is what allows removing one with uncommitted changes or a
    /// missing directory, and it is never a silent retry after the safe form
    /// was refused — the same rule [`GitBackend::delete_branch`] follows.
    fn remove_worktree(&self, path: &Path, force: bool) -> Result<(), GitError>;

    /// Clears registrations whose directory is gone.
    ///
    /// Succeeds with nothing to do, because "there was nothing stale" is the
    /// answer rather than a failure. A locked worktree is left alone, which is
    /// what locking one is for.
    fn prune_worktrees(&self) -> Result<(), GitError>;

    fn add_remote(&self, name: &str, url: &str) -> Result<(), GitError>;

    fn set_remote_url(&self, name: &str, url: &str) -> Result<(), GitError>;

    fn remove_remote(&self, name: &str) -> Result<(), GitError>;

    /// Updates remote-tracking refs. Reports progress and can be cancelled.
    ///
    /// On the CLI side despite gitoxide implementing fetch, because fetch and
    /// push share credential handling and two authentication paths is not worth
    /// it. See `docs/adr/0002-git-backend-hybrid.md`.
    fn fetch(
        &self,
        remote: &str,
        opts: &FetchOpts,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<FetchOutcome, GitError>;

    /// Fetches and integrates, using the user's own `pull.rebase` and `pull.ff`
    /// configuration rather than a strategy hideGit chose for them.
    fn pull(
        &self,
        opts: &PullOpts,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PullOutcome, GitError>;

    fn push(
        &self,
        remote: &str,
        spec: &PushSpec,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PushOutcome, GitError>;

    fn stash(&self, op: &StashOp) -> Result<StashOutcome, GitError>;

    /// Brings submodules to the commit the superproject records, cloning the
    /// ones that were never set up when [`SubmoduleUpdate::init`] is set.
    ///
    /// An empty `paths` means every submodule, which is what a bare `--`
    /// separator means to `git submodule update` itself.
    ///
    /// **Returns the state afterwards rather than `()`, read back.** This
    /// command's failure mode is not an error: `git submodule update` without
    /// `--init` exits 0 having done nothing for a submodule that was never set
    /// up, and a caller with only a `Result<(), _>` would report that as a
    /// success. Answering with the submodules as they now are lets the caller
    /// see that nothing moved.
    ///
    /// Reports progress and can be cancelled, because in the general case this
    /// clones: a fresh clone of a superproject has no submodule checkouts at
    /// all, and bringing them in is a network operation.
    fn update_submodules(
        &self,
        paths: &[&Path],
        opts: SubmoduleUpdate,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<Vec<Submodule>, GitError>;

    /// Merges `from` into the current branch.
    ///
    /// A conflict is a [`MergeOutcome`], not a `GitError`: it is what the user
    /// asked for arriving in the state that needs resolving, and it routes to
    /// the conflict UI rather than to an error dialog.
    fn merge(&self, from: &str, opts: &MergeOpts) -> Result<MergeOutcome, GitError>;

    /// Replays the current branch onto `onto`.
    ///
    /// An empty [`RebasePlan`] is an ordinary rebase; a plan with steps drives
    /// `git rebase --interactive`. See
    /// `docs/adr/0007-rebase-plan-through-the-environment.md`.
    fn rebase(&self, onto: &str, plan: &RebasePlan) -> Result<SequenceOutcome, GitError>;

    /// Walks history looking for `query`, newest first.
    ///
    /// Searches the summary, the body, the author's name and email, and the id
    /// as a prefix. The result says which field matched and whether the walk
    /// stopped at the limit rather than at the end of history — a list that
    /// cannot distinguish "these are the matches" from "these are the first
    /// matches" lies by omission.
    ///
    /// Answers [`GitError::Cancelled`] soon after `cancel`: another letter was typed, and
    /// what comes of this one is not wanted.
    fn search(&self, query: &SearchQuery, cancel: &CancelToken) -> Result<SearchResults, GitError>;

    /// The commits a rebase onto `onto` would replay, **oldest first**.
    ///
    /// Oldest first because that is the order `git rebase --interactive` writes
    /// its todo list in, and the plan editor is that list. Showing them
    /// newest-first like the graph would invert every reorder the user made.
    ///
    /// Merges are counted and not listed: Git leaves them out of its own list, and
    /// refuses a `pick` of one after it has begun.
    fn rebase_preview(&self, onto: &str) -> Result<RebasePreview, GitError>;

    /// Applies each of `ids` on top of the current branch, in the order given.
    fn cherry_pick(&self, ids: &[ObjectId]) -> Result<SequenceOutcome, GitError>;

    /// Applies the inverse of each of `ids`, in the order given.
    ///
    /// Separate from [`GitBackend::cherry_pick`] despite the near-identical
    /// shape: the two differ in which commit the user is reasoning about, and
    /// folding them into one method with a direction flag would put that
    /// distinction in a boolean at every call site.
    fn revert(&self, ids: &[ObjectId]) -> Result<SequenceOutcome, GitError>;

    /// Moves `HEAD` to `target`, taking the index and working tree with it as
    /// far as `mode` says.
    fn reset(&self, target: &StartPoint, mode: ResetMode) -> Result<(), GitError>;

    /// Takes back `id`, the commit that was just made: its changes end up staged,
    /// as they were before it.
    ///
    /// Refused unless `id` is still what `HEAD` points at. Anything committed on
    /// top of it since, in a terminal for example, would go with it.
    fn undo_commit(&self, id: ObjectId) -> Result<(), GitError> {
        let pushed = self.refs()?.remotes.iter().any(|b| b.target == id);
        if pushed || self.head()?.target() != Some(id) {
            return Err(GitError::NotUndoable);
        }
        match self.commit(id)?.parents[..] {
            [parent] => self.reset(&StartPoint::Commit(parent), ResetMode::Soft),
            _ => Err(GitError::NotUndoable),
        }
    }

    /// Continues, aborts or skips the operation currently in progress.
    ///
    /// Which `git` command this runs depends on [`RepoState`], because Git has
    /// no single verb for it: a merge in progress is continued by
    /// `git merge --continue` and a rebase by `git rebase --continue`. Reading
    /// the state here rather than asking the caller to pass it means the UI
    /// cannot get the pairing wrong.
    fn control_sequence(&self, control: SequenceControl) -> Result<SequenceOutcome, GitError>;

    /// The versions of a path in conflict.
    fn conflict_stages(&self, path: &Path) -> Result<Stages, GitError>;

    /// Ends the conflict over a path with one version of it, whole, in the index
    /// and on disk. For what has no lines to choose between: a picture, a link, a
    /// submodule, or a file one side deleted.
    fn take(&self, path: &Path, take: Take) -> Result<(), GitError>;

    /// Where the rebase in progress stopped, or `None` when there is none, or it
    /// stopped at no commit in particular.
    fn rebase_paused(&self) -> Result<Option<RebasePaused>, GitError>;

    /// The reflog for `ref_name`, most recent entry first.
    ///
    /// This is what makes the destructive operations in this milestone
    /// recoverable, so it is part of the milestone rather than a later
    /// convenience.
    fn reflog(&self, ref_name: &str, limit: usize) -> Result<Vec<ReflogEntry>, GitError>;
}
