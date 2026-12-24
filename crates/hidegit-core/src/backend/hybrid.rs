//! The single production [`GitBackend`], routing each method to `gix` or to
//! the system `git` binary.
//!
//! Which side a method sits on is a decision, not an accident, and this file is
//! where that decision is visible. Reads run on gitoxide because they are fast
//! and need no subprocess; writes shell out because gitoxide does not implement
//! `push` and because delegating gives hideGit credential helpers, hooks,
//! submodules and LFS for free. See `docs/adr/0002-git-backend-hybrid.md`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError,
};
use std::time::Instant;

use super::overwrites::Plan;
use super::refresh::Refresh;
use super::{GitBackend, areas, gix_read};
use crate::error::{GitError, SigningProblem, classify_remote_failure, classify_signing_failure};
use crate::ignore::IgnoreRule;
use crate::model::{
    Blob, ChangeStatus, Commit, CommitDetail, Diff, DiffTarget, Discarded, Divergence, FileChange,
    FileDiff, Head, LogPage, ObjectId, ReflogEntry, Refs, Remote, RepoState, RevSpec, Sides,
    StageKind, Stages, StashEntry, Stretch, Submodule, Whitespace, Worktree, WorktreeStatus,
    both_names,
};
use crate::ops::{
    Blame, CancelToken, CheckoutTarget, CommitOpts, FastForward, FetchOpts, FetchOutcome,
    ForceMode, Incoming, MergeOpts, MergeOutcome, Patch, ProgressSink, PullOpts, PullOutcome,
    PushOutcome, PushSpec, RebaseAction, RebasePaused, RebasePlan, RebasePreview, RebaseStep,
    Reconcile, Remarks, ResetMode, SearchQuery, SearchResults, SequenceControl, SequenceOutcome,
    StartPoint, StashOp, StashOutcome, SubmoduleUpdate, TagSpec, Take, WorktreeSpec,
};
use crate::process::{GitCommand, GitOutput};

/// A repository, opened once and shared.
///
/// Cheap to clone into a task: the underlying handle is reference-counted, so
/// the UI never holds a lock across an await.
#[derive(Debug)]
pub struct HybridBackend {
    /// The gitoxide handle, behind a lock because it is *replaced* on
    /// invalidation, not just consulted.
    ///
    /// gitoxide reads `.git/config` when a repository is opened and caches the
    /// result. A `git` command that rewrites config — renaming a branch, adding a
    /// remote, `push --set-upstream` — therefore leaves this handle answering from
    /// the old file, and the symptom is subtle: the renamed branch silently
    /// appears to track nothing. Reopening is what keeps the read side honest.
    repo: RwLock<gix::ThreadSafeRepository>,
    workdir: PathBuf,
    git_dir: PathBuf,
    /// How many commits the rebase in progress has left out so far.
    dropped: AtomicUsize,
    /// Memoised traversals, keyed by what was walked.
    ///
    /// Computing topological order is the expensive part of drawing a graph and
    /// it does not change until the repository does, so it is computed once and
    /// only the visible page is hydrated into full commits. After
    /// [`GitBackend::invalidate`] it is only used again if it would begin at the same
    /// commits.
    walks: Mutex<HashMap<RevSpec, Walked>>,
    /// How often the repository may have changed.
    changes: AtomicUsize,
    refresh: Mutex<Refresh>,
    /// Read by whatever writes, and written while the index is refreshed.
    refreshing: RwLock<()>,
}

/// A traversal that is kept.
#[derive(Debug, Clone)]
struct Walked {
    entries: Arc<Vec<gix_read::WalkEntry>>,
    from: gix_read::Origins,
    /// After which of the changes `from` was still so.
    checked: usize,
}

/// `paths` in stretches that are no longer than `limit` bytes together, but for one that
/// is longer by itself.
fn in_shares<'a, 'p>(paths: &'a [&'p Path], limit: usize) -> Vec<&'a [&'p Path]> {
    let mut shares = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (at, path) in paths.iter().enumerate() {
        // With the quotes and the space that Windows puts around it.
        let length = path.as_os_str().len() + 3;
        if at > start && size + length > limit {
            shares.push(&paths[start..at]);
            (start, size) = (at, 0);
        }
        size += length;
    }
    if start < paths.len() {
        shares.push(&paths[start..]);
    }
    shares
}

/// Whether a signature of one of the kinds that `gpg.format` can name begins here.
fn begins_signature(line: &str) -> bool {
    matches!(
        line,
        "-----BEGIN PGP SIGNATURE-----"
            | "-----BEGIN PGP MESSAGE-----"
            | "-----BEGIN SIGNED MESSAGE-----"
            | "-----BEGIN SSH SIGNATURE-----"
    )
}

impl HybridBackend {
    /// Takes the walk cache, recovering it if a panic poisoned the lock.
    ///
    /// Both locks in this type guard a **cache**, and both are reached from
    /// blocking tasks the UI spawns. Honouring a poison would mean one panicked
    /// task turns every later read into a panic of its own, for the life of the
    /// process — a repository that fails everything until the application is
    /// restarted, which is a far worse outcome than whatever caused the first
    /// panic. Recovery is safe here for the ordinary reason it usually is not:
    /// this is safe Rust, so the map is structurally sound whatever happened to
    /// the thread that held it, and the worst a recovered entry can be is
    /// stale — which is precisely what [`GitBackend::invalidate`] already exists
    /// to clear.
    fn walks(&self) -> MutexGuard<'_, HashMap<RevSpec, Walked>> {
        self.walks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The gitoxide handle for reading, recovered from poisoning for the same
    /// reason as [`Self::walks`].
    fn repo_read(&self) -> RwLockReadGuard<'_, gix::ThreadSafeRepository> {
        self.repo.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// The gitoxide handle for replacement, recovered the same way.
    fn repo_write(&self) -> RwLockWriteGuard<'_, gix::ThreadSafeRepository> {
        self.repo.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Borrows a thread-local view of the repository.
    ///
    /// `gix::Repository` carries per-thread caches and is deliberately not
    /// `Sync`; the thread-safe handle hands out a local one per call.
    fn repo(&self) -> gix::Repository {
        self.repo_read().to_thread_local()
    }

    /// Refuses to write while another Git process holds the index.
    ///
    /// Checked rather than discovered: `git` would fail with a message about a
    /// lock file, which is true but reads as a crash. `IndexLocked` names the
    /// file so the UI can say which process to look for — and hideGit never
    /// deletes a lock it did not create, because the process holding it may
    /// still be working.
    ///
    /// Waits for a refresh of the index that hideGit is doing itself. None begins while
    /// what this returns is kept.
    fn guard_index(&self) -> Result<RwLockReadGuard<'_, ()>, GitError> {
        let writing = self.refreshing.read();
        match crate::process::index_lock(&self.git_dir) {
            Some(lock) => Err(GitError::IndexLocked(lock)),
            None => Ok(writing.unwrap_or_else(PoisonError::into_inner)),
        }
    }

    fn refresh(&self) -> MutexGuard<'_, Refresh> {
        self.refresh.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether Git was asked to refresh the index.
    fn ask_for_a_refresh(&self) -> Result<bool, GitError> {
        // Nobody waits for this one, so it does not wait either. What writes may be in
        // itself again, and that is only safe while nobody is in line.
        let _refreshing = match self.refreshing.try_write() {
            Ok(refreshing) => refreshing,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return Ok(false),
        };
        let is_locked = crate::process::index_lock(&self.git_dir).is_some();
        if is_locked || gix_read::has_a_monitor(&self.repo()) {
            return Ok(false);
        }
        // Git compares first and takes the lock at the end, for as long as it takes to
        // write, or does without. `update-index --refresh` has it all the time.
        GitCommand::new("-c")
            .arg("core.fsmonitor=false")
            // Nobody asked for this, so nothing of the repository is started for it.
            .args(["-c", "core.hooksPath=/dev/null", "status"])
            .args(["--porcelain", "--untracked-files=no", "--no-renames"])
            .args(["--ignore-submodules=all", "--no-ahead-behind"])
            .cwd(&self.workdir)
            .takes_locks()
            .run()?;
        Ok(true)
    }

    /// Runs a command that changes the repository, then drops stale reads.
    ///
    /// Everything that writes goes through here, so the two things every write
    /// owes the rest of the application happen in one place: the index lock is
    /// taken honestly, and the memoised walk is invalidated so the next read
    /// sees what just happened.
    fn write(&self, command: GitCommand) -> Result<(), GitError> {
        command.cwd(&self.workdir).takes_locks().run()?;
        self.invalidate();
        Ok(())
    }

    /// Like [`Self::write`], with what the command reads.
    fn feed(&self, command: GitCommand, input: &[u8]) -> Result<(), GitError> {
        let command = command.cwd(&self.workdir).takes_locks();
        command.run_with_stdin(Some(input))?;
        self.invalidate();
        Ok(())
    }

    /// Like [`Self::write`], for a command that takes files, however many.
    fn write_paths(&self, command: GitCommand, paths: &[&Path]) -> Result<(), GitError> {
        let mut names = Vec::new();
        for path in paths {
            let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(*path));
            names.extend_from_slice(&name);
            names.push(0);
        }
        self.feed(command.paths_on_stdin(), &names)
    }

    /// Whether the configuration says that `name` is so.
    fn is_set(&self, name: &str) -> bool {
        let repo = self.repo();
        repo.config_snapshot().boolean(name).unwrap_or_default()
    }

    /// Makes sense of a command that made no commit. If that is because it could not be
    /// signed, what it left behind is put in order, so that it can go on from there.
    ///
    /// Only to be called right after `subcommand`: what is in the index then is what Git
    /// has put there.
    fn unsigned(&self, subcommand: &str, error: GitError) -> GitError {
        let error = classify_signing_failure(self.is_set("commit.gpgSign"), error);
        // An end put to it in the dialog comes to the same. One put to a pull that is
        // still at the server does not.
        let refused = crate::ask::present().is_some_and(|there| there.was_refused());
        if (refused || matches!(error, GitError::Signing(_)))
            && let Err(error) = self.clear_unsigned(subcommand)
        {
            tracing::warn!(%error, "what was not signed is still in the index");
        }
        self.invalidate();
        error
    }

    /// Takes the changes of a commit that was not made out of the index, where Git is
    /// going to make it again from the start, or has forgotten about it.
    ///
    /// - A rebase puts the commit back on its list, and then refuses to go on because
    ///   of what is staged. What somebody has settled in one is not on the list any
    ///   more, and has to stay.
    /// - A revert of a single commit is not remembered at all.
    /// - The others commit what is in the index when they go on.
    fn clear_unsigned(&self, subcommand: &str) -> Result<(), GitError> {
        let clears = match self.repo_state()? {
            RepoState::Rebasing => {
                let steps = |name: &str| {
                    let steps = std::fs::read_to_string(self.git_dir.join(name));
                    let steps = steps.unwrap_or_default();
                    let steps = steps.lines().filter(|step| !step.starts_with('#'));
                    steps.map(str::to_owned).collect::<Vec<_>>()
                };
                let (done, next) = (
                    steps("rebase-merge/done"),
                    steps("rebase-merge/git-rebase-todo"),
                );
                !next.is_empty() && next.first() == done.last()
            }
            // It does not start with anything staged, so all of that is its own.
            RepoState::Clean => subcommand == "revert",
            _ => false,
        };
        if !clears || !gix_read::status(&self.repo())?.conflicted.is_empty() {
            return Ok(());
        }
        // `--merge` keeps what is changed and not staged, and gives up if it cannot.
        self.write(GitCommand::new("reset").args(["--quiet", "--merge", "HEAD"]))
    }

    /// Makes a tag with a message, and sees to it that it is signed if it has to be.
    ///
    /// Git with an SSH key does not: it says what went wrong, makes the tag without a
    /// signature and ends as if all was well. Seen in 2.43.
    fn signed_tag(&self, name: &str, tag: &GitCommand, message: &str) -> Result<(), GitError> {
        let signs = self.is_set("tag.gpgSign");
        let made = tag
            .run_with_stdin(Some(message.as_bytes()))
            .map_err(|error| classify_signing_failure(signs, error))?;
        if !signs {
            return Ok(());
        }
        let name = format!("refs/tags/{name}");
        let show = GitCommand::new("cat-file").args(["tag", &name]);
        let object = show.cwd(&self.workdir).run()?.stdout;
        // The message can hold some of its own, that somebody pasted into it.
        let signatures = |text: &str| text.lines().filter(|line| begins_signature(line)).count();
        if signatures(&String::from_utf8_lossy(&object)) > signatures(message) {
            return Ok(());
        }
        self.write(GitCommand::new("update-ref").args(["-d", &name]))?;
        if crate::ask::present().is_some_and(|there| there.was_refused()) {
            return Err(GitError::Cancelled { stale_lock: None });
        }
        let error = GitError::Command {
            argv: tag.argv(),
            status: Some(0),
            stderr: format!("{}\nerror: unable to sign the tag", made.stderr.trim_end()),
        };
        Err(classify_signing_failure(signs, error))
    }

    /// Whether to do again what a mistyped passphrase has stopped.
    fn may_sign_again(error: &GitError) -> bool {
        let mistyped = matches!(
            error,
            GitError::Signing(error) if error.problem == SigningProblem::WrongPassphrase
        );
        mistyped && crate::ask::present().is_some_and(|there| there.may_sign_again())
    }

    /// Applies a patch with `command`, which is `git apply` and where to.
    fn apply(&self, command: GitCommand, patch: &Patch) -> Result<(), GitError> {
        // A user who has told Git to fix whitespace, or to refuse it, meant the
        // patches they receive. This one is their own file, given back as it is.
        let mut command = command.arg("--whitespace=nowarn");
        if patch.reverse {
            command = command.arg("--reverse");
        }

        // The patch arrives on stdin rather than through a temporary file:
        // nothing to name, nothing to clean up, and no window in which a path
        // built from repository content reaches the filesystem. `-` is the
        // operand meaning stdin, and it goes after `--` like any other so a
        // patch can never be mistaken for a flag.
        command
            .operands(["-"])
            .cwd(&self.workdir)
            .takes_locks()
            .run_with_stdin(Some(&patch.text))?;
        self.invalidate();
        Ok(())
    }

    /// Where a stash is in the list now, which is how Git wants it named.
    fn stash_position(&self, id: ObjectId) -> Result<usize, GitError> {
        let stashes = gix_read::stashes(&self.repo())?;
        let entry = stashes.iter().find(|entry| entry.id == id);
        Ok(entry.ok_or(GitError::NoSuchStash)?.index)
    }

    /// What Git would delete to put a file at `path`.
    fn in_the_way(&self, path: &Path) -> Option<PathBuf> {
        let kind = |path: &Path| std::fs::symlink_metadata(self.workdir.join(path)).ok();
        let above = path.ancestors().skip(1);
        let instead = above
            .filter(|folder| !folder.as_os_str().is_empty())
            .find(|folder| kind(folder).is_some_and(|what| !what.is_dir()));
        if let Some(instead) = instead {
            return Some(instead.to_path_buf());
        }
        let is_folder = kind(path).is_some_and(|what| what.is_dir());
        // A submodule is a folder, and is where it belongs.
        (is_folder && !gix_read::is_submodule(&self.repo(), path)).then(|| path.to_path_buf())
    }

    /// A start point as the single operand `git` takes for one.
    ///
    /// `HEAD` is spelled out rather than omitted so every command that takes a
    /// start point takes exactly one operand, which keeps the argument vectors
    /// uniform and leaves no branch where a user-supplied name could land in a
    /// different position.
    fn start_point(from: &StartPoint) -> String {
        match from {
            StartPoint::Head => "HEAD".to_owned(),
            StartPoint::Commit(id) => id.to_hex(),
            StartPoint::Ref(name) => name.clone(),
        }
    }

    /// What keeps a new branch from following the one of a remote it starts from,
    /// unless it has that one's name.
    ///
    /// Git makes it follow, and then refuses to push it because the names differ.
    /// hideGit pushes to what a branch follows, which would put the work in a
    /// `topic` started from `origin/main` straight into `main`.
    fn following(name: &str, from: &StartPoint) -> Option<&'static str> {
        let StartPoint::Ref(from) = from else {
            return None;
        };
        let (_, theirs) = from.strip_prefix("refs/remotes/")?.split_once('/')?;
        (theirs != name).then_some("--no-track")
    }

    /// The commit `HEAD` currently points at.
    ///
    /// Read through `git rev-parse` rather than gitoxide because every caller
    /// asks *after* a write, and the point is to see what that write produced —
    /// including whatever the user's hooks and GPG signing did to it.
    fn head_id(&self) -> Result<ObjectId, GitError> {
        let head = GitCommand::new("rev-parse")
            .arg("HEAD")
            .cwd(&self.workdir)
            .run()?;
        ObjectId::from_hex(head.trimmed_stdout().trim())
            .ok_or_else(|| GitError::RefNotFound("HEAD".to_owned()))
    }

    /// The branch of that name, named so that it can be nothing else: in full, if there is
    /// a tag of the same name. Otherwise as it is, because it ends up in the message of a merge.
    fn branch_called<'a>(&self, name: &'a str) -> Cow<'a, str> {
        let repo = self.repo();
        let has = |full: &str| matches!(repo.try_find_reference(full), Ok(Some(_)));
        if name.starts_with("refs/") || !has(&format!("refs/tags/{name}")) {
            return Cow::Borrowed(name);
        }
        let mut branches = ["heads", "remotes"]
            .map(|of| format!("refs/{of}/{name}"))
            .into_iter();
        branches
            .find(|full| has(full))
            .map_or(Cow::Borrowed(name), Cow::Owned)
    }

    /// What Git writes for a merge of the branch `name`, of which `full` is the whole name.
    fn merge_message(&self, name: &str, full: &str) -> Result<String, GitError> {
        let kind = match full.starts_with("refs/remotes/") {
            true => "remote-tracking branch",
            false => "branch",
        };
        // As Git's own `FETCH_HEAD` has it.
        let line = format!("{}\t\t{kind} '{name}' of .\n", self.commit_of(full)?);
        let said = GitCommand::new("fmt-merge-msg")
            .cwd(&self.workdir)
            .run_with_stdin(Some(line.as_bytes()))?;
        Ok(said.trimmed_stdout().to_owned())
    }

    /// The commit a revision names, looking through an annotated tag.
    fn commit_of(&self, revision: &str) -> Result<ObjectId, GitError> {
        let found = GitCommand::new("rev-parse")
            .arg("--verify")
            .revisions([format!("{revision}^{{commit}}")])
            .cwd(&self.workdir)
            .run()?;
        ObjectId::from_hex(found.trimmed_stdout().trim())
            .ok_or_else(|| GitError::RefNotFound(revision.to_owned()))
    }

    /// True when `id` has more than one parent.
    ///
    /// This is how a merge tells a fast-forward from a merge commit: the two
    /// differ in the shape of the commit that came out, and reading that is
    /// stable in a way that parsing `git merge`'s localised summary is not.
    fn is_merge_commit(&self, id: ObjectId) -> Result<bool, GitError> {
        Ok(gix_read::parent_count(&self.repo(), id)? > 1)
    }

    /// The commit a stopped sequence is sitting on, if it is stopped at all.
    ///
    /// Git records it in a pseudo-ref whose name depends on the operation —
    /// `CHERRY_PICK_HEAD`, `REVERT_HEAD`, `REBASE_HEAD` — and none of them
    /// exists when nothing is in progress, so a missing ref is a plain `None`
    /// rather than a failure.
    fn stopped_at(&self) -> Result<Option<ObjectId>, GitError> {
        // Read as the files they are, which is all that they can be.
        for name in ["CHERRY_PICK_HEAD", "REVERT_HEAD", "REBASE_HEAD"] {
            let found = match std::fs::read_to_string(self.git_dir.join(name)) {
                Ok(found) => found,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if let Some(id) = ObjectId::from_hex(found.trim()) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// The commits of the rebase in progress, when it folds some of them together.
    fn squashing(&self) -> Result<Vec<ObjectId>, GitError> {
        let mut squashes = false;
        let mut commits = Vec::new();
        for name in ["rebase-merge/done", "rebase-merge/git-rebase-todo"] {
            let steps = std::fs::read_to_string(self.git_dir.join(name)).unwrap_or_default();
            for step in steps.lines() {
                let mut words = step.split_whitespace();
                let verb = words.next().unwrap_or_default();
                squashes |= matches!(verb, "squash" | "s" | "fixup" | "f");
                let id = words.find(|word| !word.starts_with('-'));
                commits.extend(id.and_then(|id| self.commit_of(id).ok()));
            }
        }
        Ok(if squashes { commits } else { Vec::new() })
    }

    /// A command that opens an editor on the messages of `commits`, one after the
    /// other, with comments of Git's in between that are taken out again.
    ///
    /// Any line of a message that looks like a comment goes with them, and "#42 fix"
    /// is a subject. So Git is given a mark that begins no line of theirs.
    fn marking_comments(
        &self,
        commits: &[ObjectId],
        subcommand: &'static str,
    ) -> Result<GitCommand, GitError> {
        Ok(match self.other_mark(commits)? {
            Some(mark) => GitCommand::new("-c")
                .arg(format!("core.commentChar={mark}"))
                .arg(subcommand),
            None => GitCommand::new(subcommand),
        })
    }

    /// `None` when the usual mark is in nobody's way, or when each is in somebody's.
    fn other_mark(&self, commits: &[ObjectId]) -> Result<Option<char>, GitError> {
        let repo = self.repo();
        let mut begins = std::collections::HashSet::new();
        for id in commits {
            let message = gix_read::raw_message(&repo, *id)?;
            begins.extend(message.lines().filter_map(|line| line.chars().next()));
        }
        let usual = gix_read::comment_mark(&repo);
        if !begins.iter().any(|first| usual.starts_with(*first)) {
            return Ok(None);
        }
        // Those that Git itself chooses from when it is left to.
        Ok(";@!$%^&|:#".chars().find(|mark| !begins.contains(mark)))
    }

    /// Commits what was resolved, where `--continue` would spoil the message.
    ///
    /// Git takes the lines that begin with `#` out of it, and "#42 fix" is a
    /// subject. That is meant for the names of the files in conflict, which it
    /// added itself, and there is no option to keep the rest.
    fn commit_as_written(&self, state: RepoState) -> Result<bool, GitError> {
        // One of several reverts that could not be signed. Git has it neither in
        // `REVERT_HEAD` nor in what is left to do, and refuses to go on because of what
        // is staged.
        let forgotten = state == RepoState::Reverting && !self.git_dir.join("REVERT_HEAD").exists();
        if !forgotten && !matches!(state, RepoState::CherryPicking | RepoState::Rebasing) {
            return Ok(false);
        }
        // Several messages in one, which Git divides with comments of its own.
        let squashes = std::fs::read(self.git_dir.join("rebase-merge/current-fixups"));
        if squashes.is_ok_and(|squashes| !squashes.is_empty()) {
            return Ok(false);
        }
        let status = self.status()?;
        if !status.conflicted.is_empty() || status.staged.is_empty() {
            return Ok(false);
        }

        let paused = self.rebase_paused()?;
        let amend = paused.is_some_and(|paused| paused.applied);
        let mark = gix_read::comment_mark(&self.repo());
        let message = if amend {
            // Something was committed on top since, which is for Git to refuse.
            let stopped_at = std::fs::read_to_string(self.git_dir.join("rebase-merge/amend"))?;
            if stopped_at.trim() != self.head_id()?.to_hex() {
                return Ok(false);
            }
            let show = GitCommand::new("show").args(["--no-patch", "--format=%B", "HEAD"]);
            show.cwd(&self.workdir).run()?.stdout
        } else {
            match std::fs::read(self.git_dir.join("MERGE_MSG")) {
                Ok(message) => message,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            }
        };
        let Ok(message) = String::from_utf8(message) else {
            return Ok(false);
        };
        // A rebase that squashes may have been given another mark.
        let message = match self.other_mark(&self.squashing()?)? {
            Some(other) => without_conflicts(&message, &other.to_string()),
            None => without_conflicts(&message, &mark),
        };
        if !forgotten && !message.lines().any(|line| line.starts_with(&mark)) {
            return Ok(false);
        }

        let author_of = paused.filter(|_| !amend).map(|paused| paused.at);
        let opts = CommitOpts {
            amend,
            author_of,
            ..CommitOpts::default()
        };
        self.create_commit(message, opts)?;
        Ok(true)
    }

    fn newest_stash(&self) -> Result<Option<ObjectId>, GitError> {
        let stashes = gix_read::stashes(&self.repo())?;
        Ok(stashes.first().map(|entry| entry.id))
    }

    /// The changes Git put away for an operation and could not put back without
    /// conflicts. It makes an ordinary stash of them only then.
    fn stash_kept(&self, before: Option<ObjectId>) -> Result<Option<ObjectId>, GitError> {
        Ok(self.newest_stash()?.filter(|now| Some(*now) != before))
    }

    /// The outcome of a rebase, and what was left of the changes it put away.
    fn with_stash(
        &self,
        outcome: SequenceOutcome,
        before: Option<ObjectId>,
    ) -> Result<SequenceOutcome, GitError> {
        let SequenceOutcome::Completed(mut remarks) = outcome else {
            return Ok(outcome);
        };
        remarks.stash_kept = self.stash_kept(before)?.is_some();
        Ok(SequenceOutcome::Completed(remarks))
    }

    /// Counts the commits that Git says it left out. It has no other way to tell
    /// them from those that were in the plan to be dropped, and one that says it in
    /// other words only means that nothing is said about it here.
    fn count_dropped(&self, result: &Result<GitOutput, GitError>) {
        let said = match result {
            Ok(output) => &output.stderr,
            Err(GitError::Command { stderr, .. }) => stderr,
            Err(_) => return,
        };
        let is_dropped = |line: &&str| {
            line.starts_with("dropping ") && line.ends_with(" -- patch contents already upstream")
        };
        let count = said.split(['\r', '\n']).filter(is_dropped).count();
        self.dropped.fetch_add(count, Ordering::Relaxed);
    }

    /// Whether a sequence that just ran is finished or stopped part-way.
    ///
    /// Both look like a successful `git` invocation — a cherry-pick that stops
    /// on an `edit` step exits zero — so the repository is asked rather than
    /// the exit status believed.
    fn sequence_state(&self) -> Result<SequenceOutcome, GitError> {
        if !self.repo_state()?.is_in_progress() {
            let dropped = self.dropped.swap(0, Ordering::Relaxed);
            return Ok(SequenceOutcome::Completed(Remarks {
                dropped,
                ..Remarks::default()
            }));
        }
        Ok(SequenceOutcome::Stopped {
            at: self.stopped_at()?.unwrap_or(self.head_id()?),
            conflicts: gix_read::status(&self.repo())?.conflicted,
        })
    }

    /// Runs `cherry-pick` or `revert` over `ids`, in the order given.
    ///
    /// The two commands take the same arguments and stop the same way, so they
    /// share this; what differs is only which commit the user is reasoning
    /// about, and that is the caller's distinction to keep.
    fn sequence(
        &self,
        subcommand: &'static str,
        ids: &[ObjectId],
    ) -> Result<SequenceOutcome, GitError> {
        let _writing = self.guard_index()?;
        // A rebase may have been given up in a terminal.
        self.dropped.store(0, Ordering::Relaxed);

        if ids.is_empty() {
            // Git would take an empty argument list as "no commits given" and
            // fail with a usage message about the command rather than about
            // what was asked. Nothing to do is not an error.
            return Ok(SequenceOutcome::DONE);
        }

        let mut command = GitCommand::new(subcommand);
        for id in ids {
            if !self.is_merge_commit(*id)? {
                continue;
            }
            // Git would refuse it when it comes to it, after the ones before.
            if ids.len() > 1 {
                return Err(GitError::MergeAmongSeveral(*id));
            }
            // The first parent is the branch that was merged into, so this is what
            // the merge brought.
            command = command.arg("--mainline=1");
        }

        let result = command
            // Without this, a multi-commit sequence opens an editor per commit.
            .env("GIT_EDITOR", "true")
            .operands(ids.iter().map(|id| id.to_hex()))
            .cwd(&self.workdir)
            .takes_locks()
            .may_ask()
            .run();
        self.invalidate();

        if let Err(error) = result {
            let conflicts = gix_read::status(&self.repo())?.conflicted;
            if !conflicts.is_empty() {
                return Ok(SequenceOutcome::Stopped {
                    at: self.stopped_at()?.unwrap_or(self.head_id()?),
                    conflicts,
                });
            }
            let error = self.unsigned(subcommand, error);
            if Self::may_sign_again(&error) {
                return if self.repo_state()?.is_in_progress() {
                    self.control_sequence(SequenceControl::Continue)
                } else {
                    self.sequence(subcommand, ids)
                };
            }
            return Err(error);
        }

        self.sequence_state()
    }

    /// Returns the memoised walk for `spec`, computing it if needed.
    fn walk(&self, spec: &RevSpec) -> Result<Arc<Vec<gix_read::WalkEntry>>, GitError> {
        // Looked at before anything is read: what changes from here on is not in it.
        let checked = self.changes.load(Ordering::Acquire);
        let kept = self.walks().get(spec).cloned();
        if let Some(kept) = &kept
            && kept.checked == checked
        {
            return Ok(Arc::clone(&kept.entries));
        }

        let repo = self.repo();
        let from = gix_read::origins(&repo, spec)?;
        // Most of what changes a repository moves no branch: a fetch that brings nothing,
        // a checkout, a stash. Or a branch comes and goes at a commit that others have
        // too. Putting a hundred thousand commits in order takes a second.
        let entries = match kept {
            Some(kept) if from.find_what(&kept.from, &kept.entries) => kept.entries,
            _ => Arc::new(gix_read::walk(&repo, &from)?),
        };
        let walked = Walked {
            entries: Arc::clone(&entries),
            from,
            checked,
        };
        self.walks().insert(spec.clone(), walked);

        Ok(entries)
    }
}

impl GitBackend for HybridBackend {
    fn open(path: &Path) -> Result<Self, GitError> {
        let repo = gix_read::open(path)?;
        let local = repo.to_thread_local();

        let git_dir = local.path().to_path_buf();
        let workdir = local
            .workdir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| git_dir.clone());

        // Git writes to the one that it finds where the files are, so that is this one or none.
        if local.workdir().is_some() && !gix_read::is_of(&workdir, &git_dir) {
            return Err(GitError::FilesElsewhere(path.to_path_buf()));
        }

        Ok(Self {
            repo: RwLock::new(repo),
            workdir,
            git_dir,
            dropped: AtomicUsize::new(0),
            walks: Mutex::new(HashMap::new()),
            changes: AtomicUsize::new(0),
            refresh: Mutex::default(),
            refreshing: RwLock::default(),
        })
    }

    // ---- read: gix ---------------------------------------------------

    fn workdir(&self) -> &Path {
        &self.workdir
    }

    fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    fn head(&self) -> Result<Head, GitError> {
        gix_read::head(&self.repo())
    }

    fn refs(&self) -> Result<Refs, GitError> {
        gix_read::refs(&self.repo())
    }

    fn repo_state(&self) -> Result<RepoState, GitError> {
        Ok(gix_read::repo_state(&self.repo()))
    }

    fn log(&self, spec: &RevSpec, page: LogPage) -> Result<Vec<Commit>, GitError> {
        let entries = self.walk(spec)?;
        let start = page.skip.min(entries.len());
        let end = start.saturating_add(page.limit).min(entries.len());

        let repo = self.repo();
        let refs = gix_read::refs(&repo)?;
        gix_read::hydrate(&repo, &entries[start..end], &refs)
    }

    fn commit_count(&self, spec: &RevSpec) -> Result<usize, GitError> {
        Ok(self.walk(spec)?.len())
    }

    fn areas(&self) -> Result<Vec<PathBuf>, GitError> {
        areas::find(&self.repo())
    }

    fn log_below(&self, spec: &RevSpec, folder: &Path, from: usize) -> Result<Stretch, GitError> {
        let entries = self.walk(spec)?;
        // Not under the lock: a write that has to open the repository again would wait
        // for all of it.
        let repo = self.repo().into_sync();
        areas::below(&repo, &entries, folder, from)
    }

    fn commit(&self, id: ObjectId) -> Result<Commit, GitError> {
        gix_read::commit(&self.repo(), id)
    }

    fn commit_with_diff(&self, id: ObjectId) -> Result<(CommitDetail, Diff), GitError> {
        gix_read::commit_with_diff(&self.repo(), id)
    }

    fn diff_with(&self, target: &DiffTarget, whitespace: Whitespace) -> Result<Diff, GitError> {
        gix_read::diff(&self.repo(), target, whitespace)
    }

    fn diff_of(
        &self,
        target: &DiffTarget,
        files: &[FileChange],
        whitespace: Whitespace,
    ) -> Result<Vec<FileDiff>, GitError> {
        gix_read::worktree_diff(&self.repo(), target, files, whitespace)
    }

    fn sides(&self, target: &DiffTarget, from: &Path, path: &Path) -> Result<Sides, GitError> {
        gix_read::sides(&self.repo(), target, from, path)
    }

    fn untracked(&self, path: &Path) -> Result<Option<FileDiff>, GitError> {
        gix_read::untracked(&self.repo(), path)
    }

    fn read_blob(&self, id: ObjectId) -> Result<Blob, GitError> {
        gix_read::read_blob(&self.repo(), id)
    }

    fn flattens(&self, onto: &str) -> Result<usize, GitError> {
        let repo = self.repo();
        let config = repo.config_snapshot();
        let kept = config.string("rebase.rebaseMerges");
        if kept.is_some_and(|kept| !matches!(&**kept, b"false" | b"no" | b"off" | b"0")) {
            return Ok(0);
        }
        let Some(head) = gix_read::head(&repo)?.target() else {
            return Ok(0);
        };
        let own = gix_read::only_in(&repo, head, self.commit_of(onto)?)?;
        gix_read::merges_of(&repo, &own)
    }

    fn overwrites(&self, by: &Incoming) -> Result<Vec<PathBuf>, GitError> {
        let repo = self.repo();
        let head = gix_read::head(&repo)?.target();
        let mut plan = Plan::default();
        match by {
            Incoming::Checkout(target) => {
                let start = match target {
                    CheckoutTarget::Branch(name) => &StartPoint::Ref(format!("refs/heads/{name}")),
                    CheckoutTarget::Commit(id) => &StartPoint::Commit(*id),
                    CheckoutTarget::NewBranch { from, .. } => from,
                    CheckoutTarget::TrackRemote { remote_ref, .. } => {
                        &StartPoint::Ref(format!("refs/remotes/{remote_ref}"))
                    }
                };
                plan.checkouts
                    .push(self.commit_of(&Self::start_point(start))?);
            }
            Incoming::HardReset(id) => {
                plan.checkouts.push(*id);
                plan.hard = true;
            }
            Incoming::Merge(from) => {
                plan.merge(&repo, head, self.commit_of(&self.branch_called(from))?);
            }
            Incoming::Rebase { onto, ordinary } => {
                let onto = self.commit_of(&self.branch_called(onto))?;
                let Some(head) = head else {
                    return Ok(Vec::new());
                };
                let own = gix_read::only_in(&repo, head, onto)?;
                // On top of it already, unless there is a merge to flatten.
                let done = *ordinary
                    && gix_read::is_ancestor(&repo, onto, head)?
                    && gix_read::merges_of(&repo, &own)? == 0;
                if !done {
                    plan.checkouts.push(onto);
                    for id in own {
                        plan.replay(&repo, id, false)?;
                    }
                }
            }
            Incoming::CherryPick(ids) => {
                for id in ids {
                    plan.replay(&repo, *id, false)?;
                }
            }
            Incoming::Revert(ids) => {
                for id in ids {
                    plan.replay(&repo, *id, true)?;
                }
            }
            Incoming::Stash(id) => plan.replay(&repo, *id, false)?,
            Incoming::Control(control) => plan.rest(&repo, *control)?,
        }
        plan.losses(&repo)
    }

    fn status(&self) -> Result<WorktreeStatus, GitError> {
        let (status, read_again) = gix_read::status_and_read_again(&self.repo())?;
        self.refresh().found(read_again);
        Ok(status)
    }

    fn is_index_behind(&self) -> bool {
        self.refresh().is_due(Instant::now())
    }

    fn refresh_index(&self) -> Result<(), GitError> {
        let done = self.ask_for_a_refresh();
        let was_done = !matches!(done, Ok(false));
        self.refresh().is_over(Instant::now(), was_done);
        done.map(drop)
    }

    fn remotes(&self) -> Result<Vec<Remote>, GitError> {
        gix_read::remotes(&self.repo())
    }

    fn stashes(&self) -> Result<Vec<StashEntry>, GitError> {
        gix_read::stashes(&self.repo())
    }

    fn submodules(&self) -> Result<Vec<Submodule>, GitError> {
        gix_read::submodules(&self.repo())
    }

    fn worktrees(&self) -> Result<Vec<Worktree>, GitError> {
        gix_read::worktrees(&self.repo())
    }

    fn uses_lfs(&self) -> Result<bool, GitError> {
        Ok(gix_read::declares_lfs(&self.workdir.join(".gitattributes"))
            || gix_read::declares_lfs(&self.git_dir.join("info").join("attributes")))
    }

    fn divergence(&self) -> Result<HashMap<String, Divergence>, GitError> {
        gix_read::divergence(&self.repo())
    }

    fn blame(&self, path: &Path, at: ObjectId) -> Result<Blame, GitError> {
        gix_read::blame(&self.repo(), path, at)
    }

    fn invalidate(&self) {
        // The one of everything is what is on screen. Others would only pile up.
        self.walks().retain(|spec, _| *spec == RevSpec::All);

        // Reopened, not just cleared. gitoxide caches `.git/config` from the
        // moment a repository is opened, so a rename or a remote change would
        // otherwise be invisible to every subsequent read.
        match gix_read::open(&self.workdir) {
            Ok(reopened) => {
                *self.repo_write() = reopened;
            }
            // Keeping the old handle is strictly better than having none: the
            // repository may be mid-operation, and a stale read beats a panic
            // in a method that cannot report an error.
            Err(error) => {
                tracing::warn!(
                    path = %self.workdir.display(),
                    %error,
                    "could not reopen the repository after a write; reads may be stale"
                );
            }
        }
        // Last, so that nobody takes what the old handle says for what is so now.
        self.changes.fetch_add(1, Ordering::Release);
    }

    // ---- write: git CLI ----------------------------------------------
    //
    // Every one of these goes through `crate::process`, never by building a
    // command as a shell string: a branch name or a path from an untrusted
    // repository must never reach a shell. Arguments go in a vector and paths
    // go after `--`.

    fn stage(&self, paths: &[&Path]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        let _writing = self.guard_index()?;

        // `--all` so a path that names a deleted file records the deletion
        // rather than being skipped for not existing.
        self.write_paths(GitCommand::new("add").arg("--all"), paths)
    }

    fn stage_patch(&self, patch: &Patch) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        self.apply(GitCommand::new("apply").arg("--cached"), patch)
    }

    fn unstage(&self, paths: &[&Path]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        let _writing = self.guard_index()?;

        // `git restore --staged` needs something to restore *from*, and an
        // unborn HEAD has no commit to name. `git rm --cached` is the only way
        // to take a path back out of a first commit that does not exist yet.
        if matches!(gix_read::head(&self.repo())?, Head::Unborn { .. }) {
            // Git refuses a file that was edited again after it was staged, and
            // only the index is touched either way.
            let forget = GitCommand::new("rm").args(["--cached", "--quiet", "--force", "-r"]);
            return self.write_paths(forget, paths);
        }

        let restore = GitCommand::new("restore").args(["--staged", "--source=HEAD"]);
        self.write_paths(restore, paths)
    }

    fn discard(&self, paths: &[&Path]) -> Result<(), GitError> {
        if paths.is_empty() {
            return Ok(());
        }
        let _writing = self.guard_index()?;

        // Two different operations wear one name. A tracked file is restored
        // from the index; an untracked one has no index entry to restore from
        // and has to be deleted outright. `git restore` fails on the latter,
        // so they are separated first rather than discovered by failure.
        let status = gix_read::status(&self.repo())?;
        // A renamed file goes back to the name it had, and is not just deleted.
        let owned: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        let paths = both_names(&owned, &status.unstaged);
        let fates = status.fates();
        let is_new = |path: &Path| fates.of(path) != Discarded::Restored;
        let (untracked, tracked): (Vec<&Path>, Vec<&Path>) = paths
            .iter()
            .map(PathBuf::as_path)
            .partition(|path| is_new(path));

        // Before anything is touched.
        for path in &tracked {
            if let Some(there) = self.in_the_way(path)
                && !untracked.contains(&there.as_path())
            {
                return Err(GitError::InTheWay(there));
            }
        }

        // `git clean` leaves alone what the index has the name of, and `git restore`
        // would put back the nothing that goes with it.
        let named = |path: &&Path| gix_read::is_only_named(&self.repo(), path);
        let named: Vec<&Path> = untracked.iter().copied().filter(named).collect();
        if !named.is_empty() {
            let forget = GitCommand::new("rm").args(["--cached", "--quiet"]);
            self.write_paths(forget, &named)?;
        }

        // `git clean` takes names as arguments only, and Windows takes so many of them.
        for some in in_shares(&untracked, 16_000) {
            // `-d` because an untracked entry may be a whole directory: the
            // status walk collapses one into a single row.
            self.write(
                GitCommand::new("clean")
                    .args(["--force", "-d", "--quiet"])
                    .paths(some),
            )?;
        }
        if !tracked.is_empty() {
            self.write_paths(GitCommand::new("restore").arg("--worktree"), &tracked)?;
        }

        Ok(())
    }

    fn discard_all(&self, paths: &[&Path]) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        let status = gix_read::status(&self.repo())?;
        let owned: Vec<PathBuf> = paths.iter().map(|path| path.to_path_buf()).collect();
        let owned = both_names(&owned, &status.staged);

        // Out of the index first. What is in the working directory is untouched by
        // it, so if Git stops there, nothing is lost.
        let names = status.staged.iter().flat_map(|change| {
            let before = match &change.status {
                ChangeStatus::Renamed { from } => Some(from),
                _ => None,
            };
            before.into_iter().chain([&change.path])
        });
        let staged: HashSet<&PathBuf> = names.collect();
        let staged = owned.iter().filter(|path| staged.contains(path));
        self.unstage(&staged.map(PathBuf::as_path).collect::<Vec<_>>())?;

        // One that was only in the index is nowhere now, and Git would not know it. And
        // a repository in this one is not reached into.
        let status = gix_read::status(&self.repo())?;
        let fates = status.fates();
        let left: Vec<&Path> = owned
            .iter()
            .map(PathBuf::as_path)
            .filter(|path| fates.knows(path) && !status.is_nested(path))
            .collect();
        self.discard(&left)
    }

    fn ignore(&self, rule: &IgnoreRule) -> Result<(), GitError> {
        crate::ignore::add(&self.workdir, rule)
    }

    fn discard_patch(&self, patch: &Patch) -> Result<(), GitError> {
        self.apply(GitCommand::new("apply"), patch)
    }

    fn create_commit(&self, message: &str, opts: CommitOpts) -> Result<ObjectId, GitError> {
        let _writing = self.guard_index()?;

        // `--file -` rather than `-m`: a commit message is arbitrary text from
        // the user, and passing it on stdin means no length limit, no encoding
        // surprises, and no argument that could begin with a `-`.
        let mut command = GitCommand::new("commit").args(["--file", "-"]);
        if opts.amend {
            command = command.arg("--amend");
        }
        if opts.sign_off {
            command = command.arg("--signoff");
        }
        if opts.allow_empty {
            command = command.arg("--allow-empty");
        }
        // Git strips comment lines and trailing whitespace from a message it
        // reads from a file. hideGit's editor is not Git's, so a line the user
        // typed starting with `#` is theirs to keep.
        command = command.arg("--cleanup=whitespace");

        if let Some(id) = opts.author_of {
            let author = GitCommand::new("show")
                .args(["--no-patch", "--date=raw", "--format=%an%x00%ae%x00%ad"])
                .arg(id.to_hex())
                .cwd(&self.workdir)
                .run()?;
            let author = author.trimmed_stdout();
            let mut fields = author.splitn(3, '\0');
            let mut next = || fields.next().unwrap_or_default();
            command = command
                .env("GIT_AUTHOR_NAME", next())
                .env("GIT_AUTHOR_EMAIL", next())
                // Without the `@` Git reads a small number as a calendar date.
                .env("GIT_AUTHOR_DATE", format!("@{}", next()));
        }

        let command = command.cwd(&self.workdir).takes_locks().may_ask();
        while let Err(error) = command.run_with_stdin(Some(message.as_bytes())) {
            // Nothing is taken out of the index: it is what somebody has staged.
            let error = classify_signing_failure(self.is_set("commit.gpgSign"), error);
            if !Self::may_sign_again(&error) {
                return Err(error);
            }
        }
        self.invalidate();

        // Hooks and GPG signing are the user's `git` doing its job, which is
        // half the reason writes shell out at all — so the new commit's id is
        // read back rather than assumed.
        let head = GitCommand::new("rev-parse")
            .arg("HEAD")
            .cwd(&self.workdir)
            .run()?;
        ObjectId::from_hex(head.trimmed_stdout().trim())
            .ok_or_else(|| GitError::RefNotFound("HEAD".to_owned()))
    }

    fn checkout(&self, target: &CheckoutTarget) -> Result<(), GitError> {
        let _writing = self.guard_index()?;

        // `git switch`, not `git checkout`. `switch` only ever switches
        // branches, so a ref named like a path cannot be read as one — the
        // ambiguity that makes `checkout` dangerous with names that came from a
        // repository someone else controls. It has been available since 2.23,
        // well under the 2.30 hideGit already requires.
        let command = match target {
            CheckoutTarget::Branch(name) => GitCommand::new("switch").operands([name]),

            CheckoutTarget::Commit(id) => GitCommand::new("switch")
                // Detaching is stated rather than stumbled into: without
                // `--detach`, `switch` refuses a commit outright.
                .arg("--detach")
                .operands([id.to_hex()]),

            // The new name goes in `--create=<name>` rather than as an operand.
            // `switch` accepts exactly one reference after `--` — it takes no
            // paths, so `--` separates nothing else — and passing two makes it
            // fail with "only one reference expected". Attaching the name to the
            // option keeps it a single argv element either way, so a name
            // starting with `-` is still a value and never a flag.
            CheckoutTarget::NewBranch { name, from } => GitCommand::new("switch")
                .arg(format!("--create={name}"))
                .args(Self::following(name, from))
                .operands([Self::start_point(from)]),

            // `--track` is what makes the new branch's upstream the remote
            // branch rather than nothing, which is the whole difference from
            // `NewBranch` at the same commit.
            CheckoutTarget::TrackRemote { remote_ref, local } => GitCommand::new("switch")
                .arg(format!("--create={local}"))
                .arg("--track")
                .operands([format!("refs/remotes/{remote_ref}")]),
        };

        // Local changes that would be overwritten make this fail, and Git's own
        // message says which files. hideGit does not stash on the user's behalf:
        // that moves their work somewhere they never asked for.
        self.write(command.may_ask())
    }

    fn create_branch(&self, name: &str, from: &StartPoint) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        self.write(
            GitCommand::new("branch")
                .args(Self::following(name, from))
                .operands([name.to_owned(), Self::start_point(from)]),
        )
    }

    fn rename_branch(&self, from: &str, to: &str) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        // Without `--force`, which is deliberate: renaming onto a name that
        // already exists would destroy that branch, and nothing in the UI asks
        // for that.
        self.write(GitCommand::new("branch").arg("--move").operands([from, to]))
    }

    fn delete_branch(&self, name: &str, force: bool) -> Result<(), GitError> {
        let _writing = self.guard_index()?;

        let mut command = GitCommand::new("branch").arg("--delete");
        if force {
            command = command.arg("--force");
        }
        // When `force` is false and the branch is unmerged, Git refuses and says
        // so. That refusal is surfaced rather than retried with `--force`:
        // losing commits has to be something the user chose.
        self.write(command.operands([name]))
    }

    fn create_tag(&self, spec: &TagSpec) -> Result<(), GitError> {
        let _writing = self.guard_index()?;

        let start = Self::start_point(&spec.at);
        match &spec.message {
            // Annotated: it becomes an object of its own, carrying a message and
            // an identity. The message goes on stdin like a commit's, because
            // arbitrary user text must never become an argv element.
            Some(message) => {
                let tag = GitCommand::new("tag")
                    .args(["--annotate", "--file", "-"])
                    // Git strips comment lines from a message read from a file.
                    // hideGit's editor is not Git's, so a line the user typed
                    // starting with `#` is theirs to keep.
                    .arg("--cleanup=whitespace")
                    .operands([spec.name.clone(), start])
                    .cwd(&self.workdir)
                    .takes_locks()
                    .may_ask();
                while let Err(error) = self.signed_tag(&spec.name, &tag, message) {
                    if !Self::may_sign_again(&error) {
                        return Err(error);
                    }
                }
                self.invalidate();
                Ok(())
            }
            // Lightweight: just a ref.
            // Said so, because `tag.gpgSign` would make it an annotated one, and
            // Git would ask for its message in an editor.
            None => {
                let tag = GitCommand::new("tag").arg("--no-sign");
                self.write(tag.operands([spec.name.clone(), start]))
            }
        }
    }

    fn delete_tag(&self, name: &str) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        self.write(GitCommand::new("tag").arg("--delete").operands([name]))
    }

    fn add_worktree(&self, path: &Path, spec: &WorktreeSpec) -> Result<(), GitError> {
        let _writing = self.guard_index()?;

        let mut command = GitCommand::new("worktree").arg("add");
        if let Some(branch) = &spec.new_branch {
            // `-b<name>`, glued. `git worktree add` has **no long form** for
            // `-b` — `--branch=` is rejected outright — so the usual
            // `--opt=value` shape is unavailable here, and `-b` followed by the
            // name as a separate argument is not equivalent: git's option
            // parser reads a dash-leading next argument as a flag rather than
            // as the value. Gluing keeps the name one argv element and one
            // *value*, which is the property that matters.
            command = command.arg(format!("-b{branch}"));
        }

        // `worktree add` takes a path and then a commit-ish, and it does accept
        // `--` before them — checked against `git` rather than assumed. Both
        // come from the user, so both belong after the separator.
        let start = Self::start_point(&spec.start);
        let operands = [path.as_os_str(), start.as_ref()];
        self.write(command.may_ask().operands(operands))
    }

    fn remove_worktree(&self, path: &Path, force: bool) -> Result<(), GitError> {
        let _writing = self.guard_index()?;

        let mut command = GitCommand::new("worktree").arg("remove");
        if force {
            command = command.arg("--force");
        }
        self.write(command.operands([path]))
    }

    fn prune_worktrees(&self) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        // No operands at all, so no separator: `git worktree prune` takes none,
        // and a bare `--` on a command that accepts nothing after it is noise.
        //
        // No flags either. `prune` offers only `-n`, `-v` and `--expire`, and
        // none of them overrides a lock — so "a locked worktree survives being
        // pruned" is a guarantee of git's rather than a choice made here, and
        // there is no argument this could pass that would change it.
        self.write(GitCommand::new("worktree").arg("prune"))
    }

    fn add_remote(&self, name: &str, url: &str) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        // A URL comes from whatever the user pasted, so it goes after `--` like
        // any other operand — one beginning with `-` must not become a flag.
        self.write(GitCommand::new("remote").arg("add").operands([name, url]))
    }

    fn set_remote_url(&self, name: &str, url: &str) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        self.write(
            GitCommand::new("remote")
                .arg("set-url")
                .operands([name, url]),
        )
    }

    fn remove_remote(&self, name: &str) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        // Takes the remote's tracking refs and its `branch.*.remote` config with
        // it, which is why the gitoxide snapshot has to be dropped afterwards —
        // `write` does that.
        //
        // `git remote remove` parses no options on 2.34, which Ubuntu 22.04 has,
        // nor on 2.30, and answers `--` with its usage. Only a name with a leading
        // dash could be read as an option, so only that one is separated: 2.39
        // removes it, and the older two refuse it rather than misreading it.
        let command = GitCommand::new("remote").arg("remove");
        self.write(if name.starts_with('-') {
            command.operands([name])
        } else {
            command.arg(name)
        })
    }

    fn fetch(
        &self,
        remote: &str,
        opts: &FetchOpts,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<FetchOutcome, GitError> {
        let mut command = GitCommand::new("fetch").arg("--progress");
        if opts.prune {
            command = command.arg("--prune");
        }
        if opts.tags {
            command = command.arg("--tags");
        }
        command = if opts.all_remotes {
            command.arg("--all")
        } else {
            command.operands([remote])
        };

        // A fetch does not take the index lock, so it is not routed through
        // `write` — but it does move refs, so the memoised walk and the config
        // snapshot still have to be dropped afterwards. Also when it failed: of all
        // remotes one is enough for that, and the others have been fetched.
        let output = command
            .cwd(&self.workdir)
            .takes_locks()
            .run_streaming(progress, cancel);
        self.invalidate();
        let output = output.map_err(|error| classify_remote_failure(remote, error))?;

        Ok(parse_fetch(&output.stderr))
    }

    fn pull(
        &self,
        opts: &PullOpts,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PullOutcome, GitError> {
        let _writing = self.guard_index()?;

        let before = self.head()?.target();
        // For what to say when it cannot be reached.
        let upstream = gix_read::upstream_remote(&self.repo());

        // What comes is only known once it is here. Then Git is asked for the pull
        // as a whole, so that it stays the user's own: a merge or a rebase of ours
        // would not be the same one.
        if !opts.overwrite {
            let mut fetch = GitCommand::new("fetch").arg("--progress");
            if let Some(remote) = &opts.remote {
                fetch = fetch.operands([remote]);
            }
            let fetched = fetch.cwd(&self.workdir).run_streaming(progress, cancel);
            self.invalidate();
            fetched.map_err(|error| {
                let remote = opts.remote.as_deref().unwrap_or(&upstream);
                classify_remote_failure(remote, error)
            })?;
            // With no upstream there is nothing to pull, and Git says so below.
            if let Ok(theirs) = self.commit_of("@{upstream}") {
                let repo = self.repo();
                if let Some(before) = before
                    && opts.reconcile.is_none()
                    && !super::overwrites::says_how_to_pull(&repo)
                    && !gix_read::is_ancestor(&repo, theirs, before)?
                    && !gix_read::is_ancestor(&repo, before, theirs)?
                {
                    return Ok(PullOutcome::Diverged);
                }
                let plan = Plan::pull(&repo, before, theirs, opts.reconcile)?;
                let lost = plan.losses(&repo)?;
                if !lost.is_empty() {
                    return Ok(PullOutcome::WouldOverwrite(lost));
                }
                if let Some(before) = before
                    && gix_read::is_ancestor(&repo, theirs, before)?
                {
                    return Ok(PullOutcome::UpToDate);
                }
            }
        }

        let stash = self.newest_stash()?;

        // No strategy flag of ours. `pull.rebase`, `pull.ff` and `rebase.autoStash`
        // are the user's own configuration, and carrying it is half the reason writes
        // shell out — a pull that behaved differently here than in the same
        // user's terminal is the surprise this whole design avoids. Where it says
        // nothing, the answer to the question does.
        let mut command = GitCommand::new("pull").arg("--progress");
        command = match opts.reconcile {
            Some(Reconcile::Merge) => command.arg("--no-rebase"),
            Some(Reconcile::Rebase) => command.arg("--rebase"),
            None => command,
        };
        if let Some(remote) = &opts.remote {
            command = command.operands([remote]);
        }

        let outcome = command
            .cwd(&self.workdir)
            .takes_locks()
            .run_streaming(progress, cancel);
        self.invalidate();

        if let Err(error) = outcome {
            // A conflicted merge or rebase exits non-zero, and it is an outcome
            // rather than a failure: it routes to the conflict UI, not to a
            // toast. Anything with no conflicts behind it really did fail.
            let conflicts = self.status()?.conflicted;
            if !conflicts.is_empty() {
                return Ok(PullOutcome::Conflicted(conflicts));
            }
            return Err(classify_remote_failure(
                opts.remote.as_deref().unwrap_or(&upstream),
                self.unsigned("pull", error),
            ));
        }

        if let Some(kept) = self.stash_kept(stash)? {
            return Ok(PullOutcome::StashKept(kept));
        }
        let after = self.head()?.target();
        match (before, after) {
            (Some(before), Some(after)) if before == after => Ok(PullOutcome::UpToDate),
            (Some(before), Some(after)) => {
                let repo = self.repo();
                // A merge commit means it was integrated rather than
                // fast-forwarded, and so does a new HEAD the old one is not an
                // ancestor of — which is what a rebase produces.
                let merged = gix_read::commit(&repo, after)?.is_merge();
                if merged || !gix_read::is_ancestor(&repo, before, after)? {
                    Ok(PullOutcome::Integrated(after))
                } else {
                    Ok(PullOutcome::FastForwarded(after))
                }
            }
            // An unborn branch that just gained its first history.
            (None, Some(after)) => Ok(PullOutcome::FastForwarded(after)),
            (_, None) => Ok(PullOutcome::UpToDate),
        }
    }

    fn push(
        &self,
        remote: &str,
        spec: &PushSpec,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<PushOutcome, GitError> {
        // **A deliberate exception to preferring machine formats.**
        // `git push --porcelain` puts a stable tab-separated result on stdout,
        // and that would be the obvious choice — except that it also *moves the
        // failure detail off stderr*. Asked to push a stale lease, plain `git
        // push` writes `! [rejected] main -> main (stale info)` and a hint saying
        // what to do; with `--porcelain` those go to stdout and stderr keeps only
        // `error: failed to push some refs`. Since Git's own message is the most
        // useful thing hideGit has to say when a command fails, losing it costs
        // more than parsing the human summary does — and this parser fails soft,
        // so a wording change costs a summary line rather than correctness.
        let mut command = GitCommand::new("push").arg("--progress");

        command = match spec.force {
            ForceMode::None => command,
            // The default whenever a force is requested at all: it refuses if the
            // remote moved since the last fetch.
            ForceMode::WithLease => command.args(["--force-with-lease", "--force-if-includes"]),
            // Never a fallback for a failed lease. Reaching this means the user
            // selected it deliberately.
            ForceMode::Force => command.arg("--force"),
        };
        if spec.set_upstream {
            command = command.arg("--set-upstream");
        }

        let result = command
            .operands([remote, spec.refspec.as_str()])
            .cwd(&self.workdir)
            .takes_locks()
            .run_streaming(progress, cancel);
        // `--set-upstream` writes `branch.*.merge` into config, so the gitoxide
        // snapshot has to be dropped whether the push succeeded or not.
        self.invalidate();

        match result {
            Ok(output) => Ok(parse_push(&output.stderr)),
            Err(error) => {
                // Pushing several refs can update some and be refused others, and
                // reporting only the failure would hide what did land. Nothing
                // landing at all is a plain failure, and Git's own hint — which
                // says exactly what to do about a non-fast-forward — is then the
                // most useful thing hideGit can show.
                if let GitError::Command { stderr, .. } = &error {
                    let outcome = parse_push(stderr);
                    if !outcome.updated.is_empty() {
                        return Ok(outcome);
                    }
                    let theirs = ["(stale info)", "(remote ref updated since checkout)"];
                    if theirs.iter().any(|why| stderr.contains(why)) {
                        return Err(GitError::LeaseRefused {
                            said: stderr.clone(),
                        });
                    }
                }
                Err(classify_remote_failure(remote, error))
            }
        }
    }

    fn update_submodules(
        &self,
        paths: &[&Path],
        opts: SubmoduleUpdate,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<Vec<Submodule>, GitError> {
        let mut command = GitCommand::new("submodule").args(["update", "--progress"]);
        if opts.init {
            command = command.arg("--init");
        }
        if opts.recursive {
            command = command.arg("--recursive");
        }

        // `--` even with nothing after it, which `git submodule update` reads as
        // "every submodule" — the same answer as omitting the separator, and
        // uniform argument vectors are worth more than saving one element.
        // Paths, not revisions, so it is `operands` rather than `revisions`.
        let updated = command
            .operands(paths)
            .cwd(&self.workdir)
            .takes_locks()
            .run_streaming(progress, cancel);

        // `--init` writes `submodule.<name>.url` into `.git/config`, and
        // gitoxide answers from the snapshot it took when the repository was
        // opened until the handle is replaced.
        //
        // No test fails when this line is removed, and that was checked rather
        // than assumed. Everything the read-back below looks at is either the
        // worktree `.gitmodules`, a filesystem stat, or a nested repository
        // opened fresh — none of it comes from the cached config, so a stale
        // snapshot is invisible *here*. It is not invisible to the next caller,
        // and this is the rule that exists because the symptom is quiet.
        self.invalidate();
        updated.map_err(|error| classify_remote_failure("", error))?;

        // Read back, because success here does not mean anything happened.
        gix_read::submodules(&self.repo())
    }

    fn stash(&self, op: &StashOp) -> Result<StashOutcome, GitError> {
        let _writing = self.guard_index()?;

        match op {
            StashOp::Push {
                message,
                include_untracked,
            } => {
                let before = self.newest_stash()?;

                let mut command = GitCommand::new("stash").arg("push");
                if *include_untracked {
                    command = command.arg("--include-untracked");
                }
                if let Some(message) = message {
                    // `--message=<text>` as one argument, not `--message -`:
                    // unlike `git commit --file -`, `git stash push` does not read
                    // its message from stdin — it takes `-` as the literal message,
                    // which is how this was found. Attaching the text to the option
                    // keeps it a single argv element, so a message that begins with
                    // a dash is a message and never a flag.
                    command = command.arg(format!("--message={message}"));
                }

                command.cwd(&self.workdir).takes_locks().run()?;
                self.invalidate();

                // Read back rather than assumed: `git stash push` with nothing to
                // stash succeeds and creates nothing, and claiming an entry that
                // does not exist would leave the sidebar pointing at nothing.
                Ok(match self.newest_stash()? {
                    Some(id) if Some(id) != before => StashOutcome::Created(id),
                    _ => StashOutcome::Nothing,
                })
            }

            StashOp::Apply(id) | StashOp::Pop(id) => {
                let index = self.stash_position(*id)?;
                let verb = if matches!(op, StashOp::Apply(_)) {
                    "apply"
                } else {
                    "pop"
                };
                let result = GitCommand::new("stash")
                    .arg(verb)
                    .operands([format!("stash@{{{index}}}")])
                    .cwd(&self.workdir)
                    .takes_locks()
                    .run();
                self.invalidate();

                if let Err(error) = result {
                    // A stash that conflicts is an outcome, not a failure: the
                    // entry survives, the worktree has markers in it, and the user
                    // has to resolve them. `pop` deliberately keeps the entry in
                    // that case, which is Git's own behaviour.
                    let conflicts = gix_read::status(&self.repo())?.conflicted;
                    if !conflicts.is_empty() {
                        return Ok(StashOutcome::Conflicted(conflicts));
                    }
                    return Err(error);
                }
                Ok(StashOutcome::Applied)
            }

            StashOp::Drop(id) => {
                let index = self.stash_position(*id)?;
                self.write(
                    GitCommand::new("stash")
                        .arg("drop")
                        .operands([format!("stash@{{{index}}}")]),
                )?;
                Ok(StashOutcome::Dropped)
            }
        }
    }

    fn merge(&self, from: &str, opts: &MergeOpts) -> Result<MergeOutcome, GitError> {
        let _writing = self.guard_index()?;

        // On a branch with no commit yet, Git takes the other one as it is.
        let before = gix_read::head(&self.repo())?.target();
        let stash = self.newest_stash()?;

        let mut command = GitCommand::new("merge");
        match opts.fast_forward {
            FastForward::Allow => {}
            FastForward::Only => command = command.arg("--ff-only"),
            FastForward::Never => command = command.arg("--no-ff"),
        }
        let branch = self.branch_called(from);
        // Git would say the full name.
        let own = match (&branch, &opts.message) {
            (Cow::Owned(full), None) => Some(self.merge_message(from, full)?),
            _ => None,
        };
        if let Some(message) = opts.message.as_ref().or(own.as_ref()) {
            // `--file=-` is not available on `git merge`, so the message is
            // attached to its option instead. One argv element either way, so a
            // message beginning with a dash stays a message.
            command = command.arg(format!("--message={message}"));
        }

        let result = command
            .operands([branch.as_ref()])
            .cwd(&self.workdir)
            .takes_locks()
            .may_ask()
            .run();
        self.invalidate();

        if let Err(error) = result {
            // A merge that conflicts is the outcome the user asked for arriving
            // in the state that needs resolving, not a failure. Anything else —
            // an unknown ref, a refused `--ff-only` — is a real error and keeps
            // Git's own message.
            let conflicts = gix_read::status(&self.repo())?.conflicted;
            if !conflicts.is_empty() {
                return Ok(MergeOutcome::Conflicted(conflicts));
            }
            let error = self.unsigned("merge", error);
            if Self::may_sign_again(&error) {
                self.control_sequence(SequenceControl::Continue)?;
                return Ok(MergeOutcome::Merged(self.head_id()?));
            }
            return Err(error);
        }

        // Which of the three success shapes happened is read back from the
        // repository rather than parsed out of `git merge`'s human summary,
        // whose wording is localised and has changed between versions.
        let after = self.head_id()?;
        if let Some(kept) = self.stash_kept(stash)? {
            return Ok(MergeOutcome::StashKept(kept));
        }
        if before == Some(after) {
            return Ok(MergeOutcome::UpToDate);
        }
        if before.is_some() && self.is_merge_commit(after)? {
            Ok(MergeOutcome::Merged(after))
        } else {
            Ok(MergeOutcome::FastForwarded(after))
        }
    }

    fn rebase(&self, onto: &str, plan: &RebasePlan) -> Result<SequenceOutcome, GitError> {
        let _writing = self.guard_index()?;
        let onto = &*self.branch_called(onto);

        let squashed = match plan {
            RebasePlan::Ordinary => Vec::new(),
            RebasePlan::Autosquash => {
                let (repo, onto) = (self.repo(), self.commit_of(onto)?);
                gix_read::only_in(&repo, self.head_id()?, onto)?
            }
            RebasePlan::Steps(steps) => steps.iter().map(|step| step.commit).collect(),
        };
        let mut command = self
            .marking_comments(&squashed, "rebase")?
            // Without this, a `reword` or a conflict opens an editor hideGit
            // cannot see, and the task hangs forever with no way to answer it.
            .env("GIT_EDITOR", "true");

        command = match plan {
            // An ordinary rebase needs no todo list and no sequence editor.
            RebasePlan::Ordinary => command.operands([onto]),

            // Git generates the todo, moves the `fixup!` and `squash!` commits
            // under the ones they name, and hands the result to the sequence
            // editor. `true` accepts that file unedited, which is the whole
            // point: the reordering is Git's, so it is identical to what the
            // same user gets in a terminal. A plan here would overwrite the
            // file and throw away exactly what `--autosquash` did.
            //
            // Still a constant string literal, so ADR-0007 holds: nothing from
            // the repository reaches `sh`.
            RebasePlan::Autosquash => command
                .args(["--interactive", "--autosquash", "--empty=drop"])
                .env("GIT_SEQUENCE_EDITOR", "true")
                .operands([onto]),

            // The plan goes in an environment variable and the sequence editor
            // is a fixed string that copies it into the todo file Git hands it.
            // The alternative — interpolating the plan into the editor command —
            // would put commit ids and actions through `sh`. Keeping the code
            // constant and the data in a variable means nothing from the plan is
            // ever parsed as shell syntax. See ADR-0007.
            //
            // Without `--empty` an interactive rebase stops at a commit that comes
            // to nothing, where an ordinary one leaves it out.
            RebasePlan::Steps(steps) => command
                .args(["--interactive", "--empty=drop"])
                .env("HIDEGIT_REBASE_TODO", plan_to_todo(steps))
                .env(
                    "GIT_SEQUENCE_EDITOR",
                    r#"printf "%s" "$HIDEGIT_REBASE_TODO" >"#,
                )
                .operands([onto]),
        };

        self.dropped.store(0, Ordering::Relaxed);
        let stash = self.newest_stash()?;
        let result = command.cwd(&self.workdir).takes_locks().may_ask().run();
        self.invalidate();
        self.count_dropped(&result);

        if let Err(error) = result {
            let conflicts = gix_read::status(&self.repo())?.conflicted;
            if !conflicts.is_empty() {
                return Ok(SequenceOutcome::Stopped {
                    at: self.stopped_at()?.unwrap_or(self.head_id()?),
                    conflicts,
                });
            }
            let error = self.unsigned("rebase", error);
            if Self::may_sign_again(&error) {
                return self.control_sequence(SequenceControl::Continue);
            }
            return Err(error);
        }

        // A rebase that stops on an `edit` step exits zero, so finished and
        // stopped look identical from here and the repository is asked instead.
        self.with_stash(self.sequence_state()?, stash)
    }

    fn search(&self, query: &SearchQuery, cancel: &CancelToken) -> Result<SearchResults, GitError> {
        if query.text.trim().is_empty() {
            return Ok(SearchResults::default());
        }
        let entries = self.walk(&RevSpec::All)?;
        gix_read::search(&self.repo(), &entries, query, cancel)
    }

    fn rebase_preview(&self, onto: &str) -> Result<RebasePreview, GitError> {
        gix_read::rebase_preview(&self.repo(), &self.branch_called(onto))
    }

    fn cherry_pick(&self, ids: &[ObjectId]) -> Result<SequenceOutcome, GitError> {
        self.sequence("cherry-pick", ids)
    }

    fn revert(&self, ids: &[ObjectId]) -> Result<SequenceOutcome, GitError> {
        self.sequence("revert", ids)
    }

    fn reset(&self, target: &StartPoint, mode: ResetMode) -> Result<(), GitError> {
        let _writing = self.guard_index()?;

        // By id, never by name. A name that begins with a dash would be read as
        // an option, and `git reset` refused the `--end-of-options` that says
        // otherwise as late as 2.43. An object id cannot be mistaken for an
        // option on any version.
        let id = match target {
            StartPoint::Commit(id) => *id,
            StartPoint::Head | StartPoint::Ref(_) => self.commit_of(&Self::start_point(target))?,
        };

        // The `--` comes *after* the commit and nothing follows it: this is the
        // whole-tree reset, and it stays one when a file happens to be named
        // like the commit. A path-scoped `git reset` means something different —
        // it unstages — and that is `unstage`, which is a separate method for
        // exactly that reason.
        self.write(
            GitCommand::new("reset")
                .may_ask()
                .arg(mode.flag())
                .arg(id.to_hex())
                .arg("--"),
        )
    }

    fn control_sequence(&self, control: SequenceControl) -> Result<SequenceOutcome, GitError> {
        let _writing = self.guard_index()?;

        let state = self.repo_state()?;
        // Git has no single verb for "continue what is in progress", so the
        // pairing is made here from the state hideGit already reads. Asking the
        // caller to pass it would let the UI send `rebase --continue` to a
        // repository that is mid-merge.
        let subcommand = match state {
            RepoState::Merging => "merge",
            RepoState::Rebasing => "rebase",
            RepoState::CherryPicking => "cherry-pick",
            RepoState::Reverting => "revert",
            // Bisect has its own vocabulary — `git bisect good`, not
            // `--continue` — and is not part of this milestone.
            RepoState::Bisecting | RepoState::Clean => {
                return Err(GitError::NothingInProgress(state));
            }
        };

        let flag = match control {
            SequenceControl::Continue => "--continue",
            SequenceControl::Abort => "--abort",
            SequenceControl::Skip => "--skip",
        };

        // A merge is one step, so there is nothing to skip past; Git rejects it
        // and the message is about `git merge` rather than about what the user
        // clicked. Refusing here says the useful thing instead.
        if control == SequenceControl::Skip && state == RepoState::Merging {
            return Err(GitError::NotSkippable);
        }

        if control == SequenceControl::Continue && self.commit_as_written(state)? {
            // That was all, unless there are more to come.
            if !self.repo_state()?.is_in_progress() {
                return Ok(SequenceOutcome::DONE);
            }
        }

        let stash = self.newest_stash()?;
        let marked = self.squashing()?;
        let result = self
            .marking_comments(&marked, subcommand)?
            .arg(flag)
            // `--continue` opens an editor for the commit message unless told
            // not to, and an editor hideGit cannot see would hang the task
            // forever. The message Git already prepared is the right one: the
            // user edits it in the resolver, not in `vi`.
            .env("GIT_EDITOR", "true")
            .cwd(&self.workdir)
            .takes_locks()
            .may_ask()
            .run();
        self.invalidate();
        if state == RepoState::Rebasing {
            self.count_dropped(&result);
        }

        if let Err(error) = result {
            // Continuing with conflicts still unresolved leaves the repository
            // exactly where it was, which is a state to report rather than an
            // error to raise.
            let conflicts = gix_read::status(&self.repo())?.conflicted;
            if !conflicts.is_empty() {
                return Ok(SequenceOutcome::Stopped {
                    at: self.stopped_at()?.unwrap_or(self.head_id()?),
                    conflicts,
                });
            }
            let error = self.unsigned(subcommand, error);
            if Self::may_sign_again(&error) {
                return self.control_sequence(control);
            }
            return Err(error);
        }

        // An abort finishes by definition; anything else may have stopped again
        // on the next commit in the sequence.
        if control == SequenceControl::Abort {
            self.dropped.store(0, Ordering::Relaxed);
            return self.with_stash(SequenceOutcome::DONE, stash);
        }
        self.with_stash(self.sequence_state()?, stash)
    }

    fn conflict_stages(&self, path: &Path) -> Result<Stages, GitError> {
        gix_read::conflict_stages(&self.repo(), path)
    }

    fn take(&self, path: &Path, take: Take) -> Result<(), GitError> {
        let _writing = self.guard_index()?;
        let stages = self.conflict_stages(path)?;
        let stage = match take {
            Take::Ours => stages.ours,
            Take::Theirs => stages.theirs,
            Take::Neither => {
                let remove = GitCommand::new("rm").args(["--force", "--quiet"]);
                return self.write(remove.paths([path]));
            }
        };
        let stage = stage.ok_or_else(|| GitError::NoSuchSide(path.to_owned()))?;

        let there = self.workdir().join(path);
        if stage.kind() != StageKind::Submodule
            && std::fs::symlink_metadata(&there).is_ok_and(|what| what.is_dir())
        {
            return Err(GitError::InTheWay(path.to_owned()));
        }

        // The index first, by id. `git checkout --ours` and an `add` would do for
        // a file, but adding a submodule records the commit that is checked out
        // in it, whichever side was asked for.
        let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path));
        let id = stage.id.to_hex();
        let mut entries = format!("0 {}\t", "0".repeat(id.len())).into_bytes();
        entries.extend_from_slice(&name);
        entries.extend_from_slice(format!("\0{:06o} {id} 0\t", stage.mode).as_bytes());
        entries.extend_from_slice(&name);
        entries.push(0);
        self.feed(
            GitCommand::new("update-index").args(["-z", "--index-info"]),
            &entries,
        )?;

        // And from there to the disk, through whatever filters the file has. A
        // submodule keeps the commit it has checked out, as after any merge.
        let mut names = name.to_vec();
        names.push(0);
        self.feed(
            GitCommand::new("checkout-index").args(["--force", "-z", "--stdin"]),
            &names,
        )
    }

    fn rebase_paused(&self) -> Result<Option<RebasePaused>, GitError> {
        if self.repo_state()? != RepoState::Rebasing {
            return Ok(None);
        }
        // Git leaves this file only where it stopped for the commit to be
        // changed. It holds what `HEAD` was then, which `--continue` checks.
        let applied = self.git_dir.join("rebase-merge").join("amend").exists();
        let at = self.stopped_at()?;
        Ok(at.map(|at| RebasePaused { at, applied }))
    }

    fn reflog(&self, ref_name: &str, limit: usize) -> Result<Vec<ReflogEntry>, GitError> {
        gix_read::reflog(&self.repo(), ref_name, limit)
    }
}

/// A message without the list of files in conflict that Git puts at its end.
fn without_conflicts<'a>(message: &'a str, mark: &str) -> &'a str {
    let Some(at) = message.rfind(&format!("{mark} Conflicts:\n")) else {
        return message;
    };
    let is_name = |line: &str| {
        line.strip_prefix(mark)
            .is_some_and(|name| name.starts_with('\t'))
    };
    if (at == 0 || message[..at].ends_with('\n')) && message[at..].lines().skip(1).all(is_name) {
        &message[..at]
    } else {
        message
    }
}

/// Renders a [`RebasePlan`] as the todo list `git rebase --interactive` reads.
///
/// Only the action and the full commit id are written. Git accepts a trailing
/// subject and ignores it, and leaving it out keeps a commit message — which is
/// untrusted text from a repository that may have been cloned from anywhere —
/// out of a file whose format is line-oriented.
///
/// `Reword` is written as `edit`. Git's own `reword` opens `GIT_EDITOR` at that
/// point in the sequence, and hideGit runs with the editor stubbed out, so it
/// would silently keep the old message — the one thing a reword must not do.
/// `edit` stops after applying the commit, which hands control back so the
/// message can be changed by an amend from hideGit's own editor.
fn plan_to_todo(steps: &[RebaseStep]) -> String {
    let mut todo = String::new();
    for step in steps {
        let verb = match step.action {
            RebaseAction::Pick => "pick",
            RebaseAction::Reword | RebaseAction::Edit => "edit",
            RebaseAction::Squash => "squash",
            RebaseAction::Fixup => "fixup",
            RebaseAction::Drop => "drop",
        };
        todo.push_str(verb);
        todo.push(' ');
        todo.push_str(&step.commit.to_hex());
        todo.push('\n');
    }
    todo
}

/// The flag `git` puts in the first column of a fetch or push result line.
///
/// One space means an ordinary fast-forward, which is why the flag is read from
/// the trimmed line rather than from a fixed column: leading whitespace varies and
/// a summary like `a3f9c21..b7e2d10` starts with none of these characters.
fn ref_flag(line: &str) -> char {
    let trimmed = line.trim_start();
    match trimmed.chars().next() {
        Some(c @ ('+' | '-' | 't' | '*' | '!' | '=')) if trimmed[1..].starts_with(' ') => c,
        _ => ' ',
    }
}

/// The destination ref of a `<from> -> <to>` line.
fn destination(line: &str) -> Option<String> {
    let (_, to) = line.rsplit_once("-> ")?;
    let to = to.split_whitespace().next()?;
    (!to.is_empty()).then(|| to.to_owned())
}

/// What a fetch brought back, from its stderr.
///
/// `git fetch` has no machine format before 2.41, so this reads the human output
/// — the one place in hideGit that does. It is written to fail soft: a line it
/// does not recognise is skipped, and an outcome that comes back empty means "the
/// fetch worked and we could not summarise it", never an error. The refs
/// themselves are read from the repository afterwards regardless.
fn parse_fetch(stderr: &str) -> FetchOutcome {
    let mut outcome = FetchOutcome::default();

    for line in stderr.lines() {
        let Some(to) = destination(line) else {
            continue;
        };
        match ref_flag(line) {
            '-' => outcome.pruned.push(to),
            // `=` is "already up to date", which is not something that changed.
            '=' => {}
            // `!` is a rejected fetch, which `git` also reports non-zero for.
            '!' => {}
            _ => outcome.updated.push(to),
        }
    }

    outcome
}

/// What a push did, from its stderr summary.
///
/// The same shape as a fetch's, and read the same way, for the reason given at the
/// `--progress`-without-`--porcelain` decision in [`GitBackend::push`]: the
/// machine format would move the failure detail off stderr, and that detail is
/// what the user needs. Also fails soft — an unrecognised line costs a summary
/// entry, never the operation.
fn parse_push(stderr: &str) -> PushOutcome {
    let mut outcome = PushOutcome::default();

    for line in stderr.lines() {
        let Some(to) = destination(line) else {
            continue;
        };
        match ref_flag(line) {
            '!' => outcome.rejected.push(to),
            // `=` is up to date: nothing moved, and saying it did would be a lie.
            '=' => {}
            _ => outcome.updated.push(to),
        }
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_is_not_refreshed_while_something_writes() {
        let repo = crate::fixture::fixture().commit("one").build();
        let backend = repo.backend();
        let writing = backend.guard_index().unwrap();
        assert!(!backend.ask_for_a_refresh().unwrap());
        // What writes can do so in steps that ask for themselves.
        drop((backend.guard_index().unwrap(), writing));
        let is_monitored = gix_read::has_a_monitor(&backend.repo());
        assert_eq!(backend.ask_for_a_refresh().unwrap(), !is_monitored);
    }

    #[test]
    fn names_go_to_a_command_in_shares_that_fit() {
        let names = ["aa", "bb", "a long one", "c"].map(Path::new);
        assert_eq!(
            in_shares(&names, 10),
            [&names[..2], &names[2..3], &names[3..]]
        );
        assert_eq!(in_shares(&names, 1000), [&names[..]]);
        assert!(in_shares(&[], 10).is_empty());
    }

    /// The failure this guards against is not a crash.
    ///
    /// A blocking task that panics while holding one of the backend's cache
    /// locks poisons it. With `lock().expect(…)`, every subsequent read would
    /// then panic in turn — so one bad task becomes a repository tab that fails
    /// everything it is asked for the life of the process, with no way back
    /// short of restarting. Each panic is caught individually by the UI, which
    /// is what makes it so quiet: the symptom is a toast on every click, not a
    /// crash anyone would report.
    ///
    /// Needs a real repository, so it runs under `--all-features` — which is
    /// what CI uses.
    #[cfg(feature = "fixture")]
    #[test]
    fn a_panic_holding_a_cache_lock_does_not_break_the_backend_forever() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let repo = crate::fixture::fixture().commit("A").commit("B").build();
        let backend = repo.backend();

        assert_eq!(
            backend.commit_count(&RevSpec::All).expect("a fresh read"),
            2
        );

        // Dies while the guard is live, which is the only way a lock gets
        // poisoned — a task that merely panics after releasing it is harmless.
        let died = catch_unwind(AssertUnwindSafe(|| {
            let _guard = backend.walks();
            panic!("a background task died holding the walk cache");
        }));
        assert!(died.is_err(), "the closure was supposed to panic");

        assert_eq!(
            backend
                .commit_count(&RevSpec::All)
                .expect("reads survive a panicked task"),
            2
        );
        assert_eq!(
            backend
                .log(&RevSpec::All, LogPage::first(10))
                .expect("reads survive a panicked task")
                .len(),
            2
        );

        // And the path that takes the write half of the repository lock.
        backend.invalidate();
        assert_eq!(
            backend
                .commit_count(&RevSpec::All)
                .expect("invalidate survives it too"),
            2
        );
    }

    #[test]
    fn a_fetch_summary_separates_what_moved_from_what_was_pruned() {
        // Captured from a real `git fetch --progress --prune`.
        let stderr = "\
From /tmp/remote
   a3f9c21..b7e2d10  main         -> origin/main
 * [new branch]      feat/graph   -> origin/feat/graph
 + f00dcafe...deadbee forced      -> origin/forced  (forced update)
 - [deleted]         (none)       -> origin/gone
 = [up to date]      release      -> origin/release
 * [new tag]         v0.2.0       -> v0.2.0
";
        let outcome = parse_fetch(stderr);

        assert_eq!(
            outcome.updated,
            vec![
                "origin/main",
                "origin/feat/graph",
                "origin/forced",
                "v0.2.0"
            ]
        );
        assert_eq!(outcome.pruned, vec!["origin/gone"]);
    }

    #[test]
    fn a_fetch_that_brought_nothing_back_is_an_empty_summary_not_a_failure() {
        assert_eq!(parse_fetch(""), FetchOutcome::default());
        // Progress output and nothing else: the fetch worked, there was no news.
        assert_eq!(
            parse_fetch("remote: Enumerating objects: 100% (5/5), done.\n"),
            FetchOutcome::default()
        );
    }

    #[test]
    fn a_line_shape_git_may_change_is_skipped_rather_than_guessed_at() {
        // The reason this parser fails soft: Git's human output is not an
        // interface. Something unrecognised must cost a summary line, never the
        // whole operation.
        let outcome = parse_fetch("From /tmp/remote\nsomething entirely new\n");
        assert_eq!(outcome, FetchOutcome::default());
    }

    #[test]
    fn a_push_summary_reports_the_destination_ref() {
        // Captured from a real `git push --progress`.
        let stderr = "\
To /tmp/remote
   a3f9c21..b7e2d10  main -> main
 * [new branch]      feat -> feat
 = [up to date]      old -> old
";
        let outcome = parse_push(stderr);

        assert_eq!(outcome.updated, vec!["main", "feat"]);
        assert!(outcome.rejected.is_empty());
    }

    #[test]
    fn a_stale_lease_is_reported_as_a_rejection_like_any_other() {
        // The reason `--porcelain` is not used: with it, this line and Git's hint
        // go to stdout and stderr keeps only "failed to push some refs", so the
        // user loses the only part that says what to do.
        let stderr = "\
To /tmp/remote
 ! [rejected]        main -> main (stale info)
error: failed to push some refs to '/tmp/remote'
";
        let outcome = parse_push(stderr);

        assert!(outcome.updated.is_empty());
        assert_eq!(outcome.rejected, vec!["main"]);
    }

    /// Putting the history in order takes a second when it is long, and that was done again
    /// after a checkout and after a fetch that brought nothing.
    #[test]
    fn the_order_of_history_is_kept_while_it_begins_at_the_same_commits() {
        let repo = crate::fixture::fixture()
            .commit("A")
            .commit("B")
            .commit("C")
            .branch("side")
            .build();
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            let done = git.args(args).current_dir(repo.path()).output().unwrap();
            assert!(done.status.success(), "{args:?}");
        };
        let backend = repo.backend();
        let walk = || {
            backend.invalidate();
            backend.walk(&RevSpec::All).unwrap()
        };
        let first = walk();
        git(&["switch", "-q", "side"]);
        assert!(Arc::ptr_eq(&first, &walk()));
        git(&["tag", "here"]);
        assert!(Arc::ptr_eq(&first, &walk()), "it is at the same commit");
        git(&["branch", "old", "HEAD~2"]);
        assert!(Arc::ptr_eq(&first, &walk()), "others have that one too");
        git(&["branch", "-D", "old"]);
        assert!(Arc::ptr_eq(&first, &walk()));

        let named = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
        let commit = ["commit", "-q", "--allow-empty", "-m", "D"];
        git(&[&named[..], &commit].concat());
        let second = walk();
        assert_eq!(second.len(), 4);
        // It is in no branch any more.
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        assert_eq!(walk().len(), 3);
        git(&["reset", "-q", "--hard", &second[0].id.to_hex()]);
        assert_eq!(walk().len(), 4);

        // The tips are the same with this, and what is behind them is not.
        let id = repo.id("B").to_hex();
        std::fs::write(repo.path().join(".git/shallow"), format!("{id}\n")).unwrap();
        assert_eq!(walk().len(), 3);
        std::fs::remove_file(repo.path().join(".git/shallow")).unwrap();
        assert_eq!(walk().len(), 4);
    }

    #[test]
    fn a_wholly_rejected_push_reports_nothing_as_updated() {
        // This is what decides between an error carrying Git's hint and a partial
        // success, so it has to be exact.
        let stderr = "\
To /tmp/remote
 ! [rejected]        main -> main (non-fast-forward)
error: failed to push some refs to '/tmp/remote'
hint: Updates were rejected because the tip of your current branch is behind
";
        let outcome = parse_push(stderr);

        assert!(outcome.updated.is_empty(), "got {:?}", outcome.updated);
        assert_eq!(outcome.rejected, vec!["main"]);
    }

    #[test]
    fn a_partly_rejected_push_reports_both_halves() {
        let stderr = "\
To /tmp/remote
   a3f9c21..b7e2d10  ok -> ok
 ! [rejected]        no -> no (non-fast-forward)
";
        let outcome = parse_push(stderr);

        assert_eq!(outcome.updated, vec!["ok"]);
        assert_eq!(outcome.rejected, vec!["no"]);
    }

    #[test]
    fn a_summary_that_merely_starts_with_a_flag_character_is_not_a_flag() {
        // `t` and `-` are flags, but only followed by a space. A summary like
        // `tags/v1..HEAD` must not be read as a tag update.
        assert_eq!(ref_flag("   a3f9c21..b7e2d10  main -> origin/main"), ' ');
        assert_eq!(ref_flag(" t [tag update]      v1 -> v1"), 't');
        assert_eq!(ref_flag(" - [deleted]         (none) -> origin/gone"), '-');
        assert_eq!(ref_flag("total nonsense"), ' ');
    }
}
