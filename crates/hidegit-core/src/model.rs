//! The domain model.
//!
//! These are plain data types with no `gix` types in their public signatures.
//! Translation happens at the backend boundary, which is what allows a method
//! to move from the CLI to gix — or back — without the rest of the application
//! noticing. See `docs/ARCHITECTURE.md#domain-model`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use time::OffsetDateTime;

/// A Git object hash.
///
/// Stores the raw bytes rather than a hex string: comparison and hashing are
/// what the graph layout does constantly, and doing them on 20 bytes is
/// cheaper than on 40 characters. Both SHA-1 and SHA-256 repositories are
/// representable, so a future object-format migration is not a breaking change
/// to every type that carries an id.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId {
    bytes: [u8; 32],
    len: u8,
}

impl ObjectId {
    /// Builds an id from raw hash bytes.
    ///
    /// Returns `None` unless the length is one Git actually uses (20 bytes for
    /// SHA-1, 32 for SHA-256).
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 20 && bytes.len() != 32 {
            return None;
        }
        let mut buf = [0u8; 32];
        buf[..bytes.len()].copy_from_slice(bytes);
        Some(Self {
            bytes: buf,
            len: bytes.len() as u8,
        })
    }

    /// Parses a full hex hash. Abbreviated hashes are not accepted — resolving
    /// those needs the object database, so it belongs on the backend.
    pub fn from_hex(hex: &str) -> Option<Self> {
        if hex.len() != 40 && hex.len() != 64 {
            return None;
        }
        let mut buf = [0u8; 32];
        // Byte pairs, rather than string slices through `from_str_radix`.
        // Reading the digits directly removes the UTF-8 question entirely: any
        // byte of a multi-byte character is above 0x7f and is simply not a hex
        // digit, so it is refused here without a boundary check.
        let mut bytes = hex.bytes();
        for slot in buf.iter_mut().take(hex.len() / 2) {
            let high = hex_digit(bytes.next()?)?;
            let low = hex_digit(bytes.next()?)?;
            *slot = high * 16 + low;
        }
        Some(Self {
            bytes: buf,
            len: (hex.len() / 2) as u8,
        })
    }

    /// The raw hash bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    /// The full hash as lowercase hex.
    pub fn to_hex(self) -> String {
        let mut s = String::with_capacity(self.len as usize * 2);
        for byte in self.as_bytes() {
            use fmt::Write as _;
            let _ = write!(s, "{byte:02x}");
        }
        s
    }

    /// The first `n` hex characters, for display. Not guaranteed unique — that
    /// is a repository-wide question and this type does not have the database.
    pub fn short(self, n: usize) -> String {
        let mut hex = self.to_hex();
        hex.truncate(n.min(self.len as usize * 2));
        hex
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjectId({})", self.short(8))
    }
}

/// The value of one hex digit, upper or lower case.
///
/// `None` for anything else, which is what refuses a malformed id.
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// An author or committer identity with the timestamp it was recorded at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub email: String,
    pub time: OffsetDateTime,
}

/// What kind of thing a reference points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
    /// `HEAD` itself, and other pseudo-refs.
    Special,
}

/// A reference, carrying both the full name and the name to show a user.
///
/// The full name is kept because it is what disambiguates: a local branch and
/// a tag may both be called `release`, and only `refs/heads/release` versus
/// `refs/tags/release` says which is which.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RefName {
    pub kind: RefKind,
    /// The fully qualified name, e.g. `refs/remotes/origin/main`.
    pub full: String,
    /// The name to display, e.g. `origin/main`.
    pub short: String,
}

/// A branch and, if it has one, the upstream it tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: RefName,
    pub target: ObjectId,
    /// Full name of the upstream ref, when one is configured.
    pub upstream: Option<String>,
    pub push: PushSetting,
}

/// What the configuration says about pushing a branch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushSetting {
    /// The remote it goes to, when `branch.<name>.pushRemote` or
    /// `remote.pushDefault` says so. With a fork that is not the one it follows.
    pub remote: Option<String>,
    /// Whether `push.default` is `upstream`: into the branch it follows, whatever
    /// that is called.
    pub into_upstream: bool,
}

/// How far a branch has drifted from the upstream it tracks.
///
/// Deliberately not a field on [`Branch`]: computing it costs a commit walk per
/// branch, and [`crate::GitBackend::refs`] runs on every file save through the
/// filesystem watcher. Ahead/behind only changes when a ref moves, so it is read
/// separately and cached.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Divergence {
    /// Commits on the branch that the upstream does not have.
    pub ahead: usize,
    /// Commits on the upstream that the branch does not have.
    pub behind: usize,
}

impl Divergence {
    /// True when the branch and its upstream point at the same commit.
    pub fn is_in_sync(self) -> bool {
        self.ahead == 0 && self.behind == 0
    }

    /// True when both sides have commits the other does not — a push will be
    /// rejected and a pull will have to merge or rebase.
    pub fn has_diverged(self) -> bool {
        self.ahead > 0 && self.behind > 0
    }
}

/// A named remote, as `git remote` lists it.
///
/// Distinct from the remote-tracking branches in [`Refs::remotes`]: a remote
/// that has been added but never fetched has no tracking refs at all, and
/// leaving it out of the sidebar would be saying it does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub fetch_url: String,
    /// Set only when `remote.<name>.pushurl` differs from the fetch URL.
    pub push_url: Option<String>,
}

/// One checkout of this repository, as `git worktree list` shows it.
///
/// Worktrees exist to have two branches checked out at once, which is also
/// where their one hard rule comes from: **a branch checked out in one worktree
/// cannot be checked out in another**. That rule is why `head` is carried
/// rather than only the path — without it, "why can I not switch to this
/// branch" has no answer visible anywhere in the interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The directory the checkout lives in.
    pub path: PathBuf,
    /// What `HEAD` is on there, or `None` when the checkout could not be read —
    /// a directory that was deleted or moved without `git worktree remove`.
    pub head: Option<Head>,
    /// The worktree the repository was opened from.
    ///
    /// Not a property of the repository but of this session, and it is what
    /// stops the interface offering to remove the directory the user is
    /// standing in.
    pub is_current: bool,
    /// The main worktree, which is the one the repository was cloned into.
    ///
    /// It cannot be removed or locked, and it is absent entirely from a bare
    /// repository — a bare repository can have linked worktrees and no main
    /// one, which is why this is a flag rather than "the first entry".
    pub is_main: bool,
    /// The reason `git worktree lock` was given, `Some("")` when it was locked
    /// without one.
    ///
    /// A locked worktree refuses to be pruned or removed, which is what makes
    /// it safe to keep one on a drive that is not always plugged in.
    pub locked: Option<String>,
    /// The registration is still there and the directory is not.
    ///
    /// `git worktree prune` is what clears these. Listing them rather than
    /// hiding them is deliberate: a stale registration still holds its branch,
    /// so it is the answer to a checkout that is being refused for no visible
    /// reason.
    pub prunable: bool,
}

/// A submodule, as the superproject records it.
///
/// A submodule is two facts that can disagree: the commit the superproject's
/// index points at, and the commit the nested checkout is actually on. Keeping
/// both — rather than one "is it up to date" boolean — is what lets the UI say
/// *which* commit is wrong, which is the whole difficulty of submodules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    /// The `.gitmodules` section name. Usually the path, but not necessarily:
    /// it survives a `git mv`, which is why Git keys configuration on it.
    pub name: String,
    /// Where it sits in the superproject's worktree, relative to the root.
    pub path: PathBuf,
    /// The URL `.gitmodules` records. Empty rather than absent when the entry
    /// has none — a submodule with no URL is broken, not missing.
    pub url: String,
    /// The branch `.gitmodules` names, for the submodules that track one.
    pub branch: Option<String>,
    /// The commit the superproject's index points at. `None` for an entry in
    /// `.gitmodules` with nothing staged at its path, which is what a
    /// half-removed submodule looks like.
    pub recorded: Option<ObjectId>,
    /// Where the nested checkout's own `HEAD` is. `None` when there is no
    /// checkout to ask.
    pub checked_out: Option<ObjectId>,
}

impl Submodule {
    /// What `git submodule status` would print in its first column.
    ///
    /// The same three states, deliberately: someone who has read `-`, `+` or a
    /// space in a terminal should not have to learn a second vocabulary here.
    pub fn state(&self) -> SubmoduleState {
        match (self.recorded, self.checked_out) {
            (_, None) => SubmoduleState::Uninitialised,
            (Some(recorded), Some(checked_out)) if recorded != checked_out => SubmoduleState::Moved,
            _ => SubmoduleState::Current,
        }
    }
}

/// Whether a submodule's checkout agrees with the superproject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleState {
    /// No checkout on disk — cloning the superproject does not clone these, so
    /// this is the state every submodule starts in. `git submodule status`
    /// prints `-`.
    Uninitialised,
    /// Checked out at the commit the superproject records. `git submodule
    /// status` prints a space.
    Current,
    /// Checked out at some other commit, so committing the superproject now
    /// would move the recorded pointer. `git submodule status` prints `+`.
    Moved,
}

/// One entry on the stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashEntry {
    /// Position from the top, which is the `n` in the `stash@{n}` that every
    /// stash subcommand takes.
    pub index: usize,
    /// The commit the entry is stored as. A stash is a commit, so its contents
    /// are readable with an ordinary [`DiffTarget::Commit`].
    pub id: ObjectId,
    /// What to show in a list: the user's own message when they gave one, and
    /// otherwise the `WIP on …` line Git wrote.
    pub message: String,
    pub time: OffsetDateTime,
    /// The branch the stash was made on, when the reflog subject names one.
    pub branch: Option<String>,
}

/// One entry in a reference's reflog.
///
/// The reflog is how a rewritten history stays recoverable: every operation in
/// M5 that moves a branch leaves an entry naming where it was, and that old
/// commit stays reachable until it is garbage-collected. It is the difference
/// between a hard reset being frightening and being reversible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflogEntry {
    /// Position from the top, which is the `n` in `HEAD@{n}`.
    pub index: usize,
    /// What the reference pointed at *before* this entry's operation.
    pub old_id: ObjectId,
    /// What it pointed at after.
    pub new_id: ObjectId,
    /// Who made the change, and when.
    pub who: Signature,
    /// Git's own description — `commit: …`, `rebase (finish): …`, `reset: …`.
    ///
    /// Shown verbatim rather than re-worded: the vocabulary is Git's, and a
    /// user who searches for what it says will find Git's documentation.
    pub message: String,
    /// The first line of the commit it pointed at after. `None` once Git has cleaned
    /// that commit away, and then there is nothing left to go back to.
    pub summary: Option<String>,
    /// The commit is there and no branch or tag leads to it: this log is what still
    /// knows it, until Git cleans it away.
    pub is_lost: bool,
}

/// A tag. Annotated tags carry their own object; lightweight ones do not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: RefName,
    /// The commit the tag ultimately resolves to.
    pub target: ObjectId,
    pub annotated: bool,
}

/// Every reference in a repository, grouped the way the sidebar shows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refs {
    pub locals: Vec<Branch>,
    pub remotes: Vec<Branch>,
    pub tags: Vec<Tag>,
}

impl Refs {
    /// Where they are, and where `head` is. As long as that is the same, history has the
    /// same commits in the same order.
    pub fn targets(&self, head: &Head) -> HashSet<ObjectId> {
        let branches = self.locals.iter().chain(&self.remotes);
        let targets = branches.map(|branch| branch.target);
        let tags = self.tags.iter().map(|tag| tag.target);
        targets.chain(tags).chain(head.target()).collect()
    }

    /// Writes to each of `commits` what [`Refs::pointing_at`] says of it.
    pub fn name(&self, commits: &mut [Commit]) {
        let branches = self.locals.iter().chain(&self.remotes);
        let branches = branches.map(|branch| (branch.target, &branch.name));
        let tags = self.tags.iter().map(|tag| (tag.target, &tag.name));
        let mut all: HashMap<_, Vec<_>> = HashMap::new();
        for (target, name) in branches.chain(tags) {
            all.entry(target).or_default().push(name.clone());
        }
        for commit in commits {
            commit.refs = all.remove(&commit.id).unwrap_or_default();
        }
    }

    /// Every ref pointing at `id`, for the badges drawn on a graph row.
    pub fn pointing_at(&self, id: ObjectId) -> Vec<RefName> {
        let locals = self.locals.iter().chain(&self.remotes);
        locals
            .filter(|b| b.target == id)
            .map(|b| b.name.clone())
            .chain(
                self.tags
                    .iter()
                    .filter(|t| t.target == id)
                    .map(|t| t.name.clone()),
            )
            .collect()
    }
}

/// Where `HEAD` currently points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// A branch that exists but has no commits yet — a freshly initialised
    /// repository. Not an error, and the UI has to render it.
    Unborn { name: RefName },
    /// Attached to a branch.
    Branch { name: RefName, target: ObjectId },
    /// Detached at a specific commit.
    Detached { target: ObjectId },
}

impl Head {
    /// The commit `HEAD` resolves to, or `None` in an unborn repository.
    pub fn target(&self) -> Option<ObjectId> {
        match self {
            Head::Unborn { .. } => None,
            Head::Branch { target, .. } | Head::Detached { target } => Some(*target),
        }
    }
}

/// A commit as the graph and the sidebar need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: ObjectId,
    pub parents: Vec<ObjectId>,
    /// The first line of the message.
    pub summary: String,
    /// Everything after the first blank line, when there is any.
    pub body: Option<String>,
    pub author: Signature,
    pub committer: Signature,
    /// The commit time, duplicated out of `committer` because ordering and
    /// display both reach for it constantly.
    pub time: OffsetDateTime,
    /// Branches and tags pointing at this commit.
    pub refs: Vec<RefName>,
}

impl Commit {
    /// The whole message, as Git stores it.
    pub fn message(&self) -> String {
        match &self.body {
            Some(body) => format!("{}\n\n{body}", self.summary),
            None => self.summary.clone(),
        }
    }

    /// A commit with more than one parent.
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

/// A commit plus the file list that only the detail pane needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub commit: Commit,
    pub changes: Vec<FileChange>,
    pub stats: DiffStats,
}

/// What happened to one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    /// `from` is the path the file had before.
    Renamed {
        from: PathBuf,
    },
    Copied {
        from: PathBuf,
    },
    /// A regular file became a symlink, or gained/lost the executable bit.
    TypeChange,
}

impl ChangeStatus {
    /// The single-letter code Git uses, for a compact file list.
    pub fn code(&self) -> char {
        match self {
            ChangeStatus::Added => 'A',
            ChangeStatus::Modified => 'M',
            ChangeStatus::Deleted => 'D',
            ChangeStatus::Renamed { .. } => 'R',
            ChangeStatus::Copied { .. } => 'C',
            ChangeStatus::TypeChange => 'T',
        }
    }
}

/// One changed path in a status or commit listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub status: ChangeStatus,
}

/// A path with unresolved conflict markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub path: PathBuf,
    pub kind: ConflictKind,
}

/// Why a path is conflicted. The UI wording differs for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both sides changed the contents.
    BothModified,
    BothAdded,
    /// Deleted on one side, modified on the other.
    DeletedByUs,
    DeletedByThem,
    AddedByUs,
    AddedByThem,
    /// Both sides deleted the path, but left different states behind it.
    BothDeleted,
}

/// What a path is in one version of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageKind {
    File,
    Link,
    /// A submodule, whose id is a commit of another repository.
    Submodule,
}

/// One version of a path in conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage {
    pub id: ObjectId,
    /// As Git writes it in octal: `100755` for an executable file.
    pub mode: u32,
    /// How large it is. Nothing for a submodule, which is not kept here.
    pub bytes: u64,
}

impl Stage {
    pub fn kind(&self) -> StageKind {
        match self.mode {
            0o120_000 => StageKind::Link,
            0o160_000 => StageKind::Submodule,
            _ => StageKind::File,
        }
    }
}

/// The versions Git keeps of a path in conflict. One is missing where that side
/// has no such file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stages {
    pub ours: Option<Stage>,
    pub theirs: Option<Stage>,
}

/// What operation, if any, the repository is in the middle of.
///
/// Not cosmetic: a repository mid-rebase must not offer "commit" as though
/// nothing is happening. The UI reads this to decide which actions are legal
/// at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RepoState {
    #[default]
    Clean,
    Merging,
    Rebasing,
    CherryPicking,
    Reverting,
    Bisecting,
}

impl RepoState {
    /// True when an operation is in progress and needs to be continued or
    /// aborted before anything else is allowed.
    pub fn is_in_progress(self) -> bool {
        !matches!(self, RepoState::Clean)
    }
}

/// What becomes of each file when its changes are thrown away.
///
/// Made once for all that are asked about, because there can be thousands of them.
#[derive(Debug, Clone, Default)]
pub struct Fates<'a> {
    staged: HashMap<&'a Path, &'a ChangeStatus>,
    unstaged: HashMap<&'a Path, &'a ChangeStatus>,
    untracked: HashSet<&'a Path>,
}

impl<'a> Fates<'a> {
    pub fn of(&self, path: &Path) -> Discarded<'a> {
        let staged = self.staged.get(path);
        match staged.or_else(|| self.unstaged.get(path)) {
            // Git has the file under the name it had before.
            Some(ChangeStatus::Renamed { from }) => Discarded::Renamed { from },
            Some(ChangeStatus::Copied { .. }) => Discarded::Deleted,
            // To the index it is nothing new, and to the last commit it is.
            Some(ChangeStatus::Added) if staged.is_some() => Discarded::Deleted,
            Some(_) => Discarded::Restored,
            None if self.is_new(path) => Discarded::Deleted,
            None => Discarded::Restored,
        }
    }

    /// A folder that is new as a whole is one entry, and `path` may be in it.
    fn is_new(&self, path: &Path) -> bool {
        path.ancestors().any(|above| self.untracked.contains(above))
    }

    /// Whether there is anything to throw away.
    pub fn knows(&self, path: &Path) -> bool {
        self.staged.contains_key(path) || self.unstaged.contains_key(path) || self.is_new(path)
    }
}

/// The working directory as the staging view shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeStatus {
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    /// A folder with nothing but new files is one entry, and ends in a slash.
    pub untracked: Vec<PathBuf>,
    pub conflicted: Vec<Conflict>,
    /// Which of the unstaged and untracked entries are repositories of their own: a
    /// submodule that moved, or one that nobody told Git about. Git records the
    /// commit that is checked out in it, and does not touch what is inside.
    pub nested: Vec<PathBuf>,
    pub state: RepoState,
}

/// What throwing away the changes of a path does to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discarded<'a> {
    /// It goes back to what the index has.
    Restored,
    /// It is deleted, and the file is back under the name it had.
    Renamed { from: &'a Path },
    /// It is deleted. Git has no copy of it.
    Deleted,
}

impl WorktreeStatus {
    /// What discarding does to files, which go back to what the index has. It is asked
    /// about with this, and done with it.
    pub fn fates(&self) -> Fates<'_> {
        Fates {
            staged: HashMap::new(),
            ..self.fates_to_the_commit()
        }
    }

    /// The same where what is staged goes too, and files go back to the last commit.
    pub fn fates_to_the_commit(&self) -> Fates<'_> {
        fn by_path(changes: &[FileChange]) -> HashMap<&Path, &ChangeStatus> {
            let changes = changes.iter();
            changes
                .map(|change| (&*change.path, &change.status))
                .collect()
        }
        Fates {
            staged: by_path(&self.staged),
            unstaged: by_path(&self.unstaged),
            untracked: self.untracked.iter().map(PathBuf::as_path).collect(),
        }
    }

    /// Total number of entries, for the badge on the sidebar heading.
    pub fn change_count(&self) -> usize {
        self.staged.len() + self.unstaged.len() + self.untracked.len() + self.conflicted.len()
    }

    pub fn is_clean(&self) -> bool {
        self.change_count() == 0
    }

    pub fn is_nested(&self, path: &Path) -> bool {
        self.nested.iter().any(|nested| nested == path)
    }

    /// The new repositories among `paths`. Staging one records a commit of it, and
    /// none of its files.
    pub fn new_repositories(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let new = self.untracked.iter().filter(|path| self.is_nested(path));
        new.filter(|new| paths.contains(new)).cloned().collect()
    }
}

/// A repository, and those in its folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The one around the others.
    pub root: PathBuf,
    /// By path. It does not have the one around them.
    pub members: Vec<PathBuf>,
    /// What its `workspace.toml` adds to that.
    pub list: crate::listed::List,
}

/// What there is to know at a glance of a repository that is not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberSummary {
    pub head: Head,
    pub state: RepoState,
    /// How many files the staging view would list.
    pub changes: usize,
    /// Whether there is anywhere to fetch from or push to.
    pub has_remote: bool,
    /// What the branch follows, such as `origin/main`.
    pub upstream: Option<String>,
    /// `None` without an upstream, and for one that is gone.
    pub divergence: Option<Divergence>,
    /// When it was last fetched. `None` when nothing tells.
    pub fetched: Option<time::OffsetDateTime>,
    /// The branch that others are merged into, such as `main`. `None` when nothing
    /// tells.
    pub trunk: Option<String>,
}

/// Whether a branch can be called `name`.
pub fn is_branch_name(name: &str) -> bool {
    let full = format!("refs/heads/{name}");
    // Git has one that begins with `-` for an option, and `HEAD` for something else.
    let is_plain = !name.starts_with('-') && name != "HEAD";
    is_plain && gix::validate::reference::name(full.as_str().into()).is_ok()
}

/// `paths`, and for each that is a renamed file in `changes`, the name it had.
///
/// A rename is one entry and two paths to Git. Given the new one alone, it takes
/// a new file, and the old one stays where it was.
pub fn both_names(paths: &[PathBuf], changes: &[FileChange]) -> Vec<PathBuf> {
    let before = changes.iter().filter_map(|change| match &change.status {
        ChangeStatus::Renamed { from } if paths.contains(&change.path) => Some(from),
        _ => None,
    });
    let mut all: Vec<_> = paths.iter().chain(before).cloned().collect();
    all.sort();
    all.dedup();
    all
}

/// What a diff is being computed between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffTarget {
    /// A commit against its first parent. A root commit diffs against nothing,
    /// so every file reads as added.
    Commit(ObjectId),
    /// An arbitrary pair of commits.
    Range { from: ObjectId, to: ObjectId },
    /// Index against `HEAD` — what a commit would contain.
    Staged,
    /// Working tree against the index — what has not been staged.
    Unstaged,
}

/// What a diff makes of spaces, tabs and the carriage return of a Windows line end.
///
/// `Ignored` is `git diff --ignore-all-space`: two lines are the same when they are once
/// every one of these is taken out, wherever it is. So a line that was indented or
/// wrapped in spaces has not changed, and neither has `a b` that became `ab`, nor the
/// last line of a file that got its newline. A blank line that was added has: it is a
/// line. Other spaces, such as the one that does not break, are letters here as in Git.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Whitespace {
    #[default]
    Shown,
    Ignored,
}

/// Everything a file holds on the two sides of a diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sides {
    /// `None` when there is no file on this side.
    pub old: Option<Vec<u8>>,
    pub new: Option<Vec<u8>>,
}

/// A whole diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub files: Vec<FileDiff>,
    pub stats: DiffStats,
}

/// One file's changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: PathBuf,
    pub status: ChangeStatus,
    pub modes: Modes,
    pub content: FileDiffContent,
}

impl FileDiff {
    /// Whether a part of the change can be taken on its own.
    ///
    /// Not where a file became a link or the other way round: the lines of one are
    /// no version of the other, and a patch would leave a file holding a path. Nor
    /// where the diff leaves something out, see [`FileDiffContent::is_abridged`].
    pub fn is_divisible(&self) -> bool {
        matches!(self.content, FileDiffContent::Text { .. })
            && self.status != ChangeStatus::TypeChange
    }
}

/// What Git keeps about a file beside its content: whether it can be run, or is a
/// link. As in a tree, so `0o100644` for most. `None` where there is no file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modes {
    pub old: Option<u32>,
    pub new: Option<u32>,
}

/// The lines that changed, or why there are none to show.
///
/// Binary and oversized files get a placeholder rather than an attempt to
/// render them: the alternative is a hang, and a hang is worse than an honest
/// "not shown".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDiffContent {
    /// All that changed. With no hunks the content is the same on both sides, and it is
    /// the name or the mode that changed.
    Text {
        hunks: Vec<Hunk>,
    },
    /// Text read with [`Whitespace::Ignored`], where that left something out. A file
    /// where it did not is `Text`, the same as without it.
    ///
    /// No patch can be made of this: its context is not what the old side holds.
    Abridged {
        /// Every line as it is in its file. A context line is the one of the new side,
        /// as `git diff` has it, with its number on both.
        hunks: Vec<Hunk>,
        /// What the old side has for a context line that is not the same there, by its
        /// old number. For the left of two columns, see [`FileDiffContent::old_line`].
        before: BTreeMap<u32, DiffLine>,
    },
    /// Read with [`Whitespace::Ignored`], and whitespace is all that changed.
    WhitespaceOnly,
    Binary,
    TooLarge {
        bytes: u64,
    },
    /// Not read yet. The working directory can have thousands of changed files, and one
    /// is looked at.
    Unread,
    /// At least one side is a Git LFS pointer.
    ///
    /// `None` on a side means that side was not a pointer, which is how a file
    /// being moved into or out of LFS reads: the content did not change, the
    /// storage did, and a three-line diff of the pointer would say neither.
    Lfs {
        old: Option<LfsPointer>,
        new: Option<LfsPointer>,
        /// Whether the object `new` names is in the local LFS store.
        ///
        /// `None` when there is nothing to ask about — a deletion, or a file
        /// that moved *out* of LFS, where the content is now in Git itself.
        ///
        /// This is the difference between "this file is 40 MB" and "this file
        /// is 40 MB and you do not have it", which is the state a clone leaves
        /// every LFS object in until something fetches it.
        fetched: Option<bool>,
    },
}

impl FileDiffContent {
    /// The lines there are to show, whether or not they are all that changed.
    pub fn hunks(&self) -> &[Hunk] {
        match self {
            Self::Text { hunks } | Self::Abridged { hunks, .. } => hunks,
            _ => &[],
        }
    }

    /// Whether changes of whitespace were left out of this.
    pub fn is_abridged(&self) -> bool {
        matches!(self, Self::Abridged { .. } | Self::WhitespaceOnly)
    }

    /// `line`, one of these, as the old side has it.
    pub fn old_line<'a>(&'a self, line: &'a DiffLine) -> &'a DiffLine {
        let Self::Abridged { before, .. } = self else {
            return line;
        };
        let differs = line.old_lineno.and_then(|number| before.get(&number));
        differs.unwrap_or(line)
    }
}

/// A contiguous run of changed lines with its surrounding context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// The `@@ … @@` line, kept verbatim so the view does not reconstruct it.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// One line inside a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Line number on the left-hand side, absent on added lines.
    pub old_lineno: Option<u32>,
    /// Line number on the right-hand side, absent on removed lines.
    pub new_lineno: Option<u32>,
    /// The line's content, without its leading `+`/`-`/space marker and
    /// without a trailing newline.
    pub text: String,
    /// What the line really holds, when that is not UTF-8. `text` is then only
    /// good for showing: a patch made of it would write other bytes.
    pub bytes: Option<Vec<u8>>,
    /// This line ends the file and the file does not end with a newline.
    ///
    /// Kept because a patch has to say so — the `\ No newline at end of file`
    /// marker. Dropping it means a patch built from this diff silently appends
    /// a newline to the file it is applied to.
    pub no_newline: bool,
}

impl DiffLine {
    /// The line as it is in the file, without its newline.
    pub fn raw(&self) -> &[u8] {
        self.bytes.as_deref().unwrap_or(self.text.as_bytes())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
}

/// A Git LFS pointer: the three lines Git stores in place of a large file.
///
/// Git LFS replaces a tracked file's content with this on the way *into* the
/// object database, and swaps it back on checkout. hideGit reads the database
/// through gitoxide, so what it sees for an LFS-tracked file is always the
/// pointer — whether or not `git-lfs` is installed, and whether or not the real
/// object has been fetched. Showing those three lines as a diff would be
/// showing the plumbing.
///
/// The format is `git-lfs`'s v1 spec: a `version` line naming the spec, then
/// keys sorted alphabetically, one per line. `oid` and `size` are the two that
/// matter; anything else is carried by the spec and ignored here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsPointer {
    /// The object id, with its algorithm prefix — `sha256:…` — kept whole
    /// because that is how the pointer, the server API and `git lfs` all spell
    /// it, and dropping the prefix would invent a fourth spelling.
    pub oid: String,
    /// The real file's size in bytes. The one number worth showing a person:
    /// it is what the pointer is standing in for.
    pub size: u64,
}

impl LfsPointer {
    /// The version line every pointer starts with, exactly.
    const VERSION: &'static str = "version https://git-lfs.github.com/spec/v1";

    /// Reads `bytes` as a pointer, or `None` when it is not one.
    ///
    /// Strict about the version line and lenient about everything after it: a
    /// file that merely *mentions* the spec URL is not a pointer, but a pointer
    /// carrying keys this does not know about still is one.
    ///
    /// Bails on anything large before looking. A pointer is a few hundred bytes
    /// by construction, and scanning a multi-megabyte file to discover it is
    /// not one is work with a known answer.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        /// Generous next to the ~130 bytes a pointer actually takes, and small
        /// enough that this is never the expensive part of reading a blob.
        const MAX: usize = 1024;

        if bytes.len() > MAX {
            return None;
        }
        let text = std::str::from_utf8(bytes).ok()?;

        let mut lines = text.lines();
        if lines.next()? != Self::VERSION {
            return None;
        }

        let mut oid = None;
        let mut size = None;
        for line in lines {
            if let Some(value) = line.strip_prefix("oid ") {
                oid = Some(value.to_owned());
            } else if let Some(value) = line.strip_prefix("size ") {
                size = value.parse().ok();
            }
        }

        Some(Self {
            oid: oid?,
            size: size?,
        })
    }
}

/// Raw object contents, for the diff viewer and future blame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    pub id: ObjectId,
    pub bytes: Vec<u8>,
}

impl Blob {
    /// Whether Git would treat this content as binary.
    ///
    /// The same heuristic Git uses: a NUL byte in the first 8000 bytes.
    pub fn is_binary(&self) -> bool {
        let window = &self.bytes[..self.bytes.len().min(8000)];
        window.contains(&0)
    }
}

/// Which commits a history walk should visit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RevSpec {
    /// From `HEAD` only.
    Head,
    /// From every local branch, remote branch and tag, so branches that are
    /// not checked out still appear in the graph.
    All,
    /// From one named ref.
    Ref(String),
    /// From one commit.
    Commit(ObjectId),
}

/// What one stretch of history has of a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stretch {
    /// Those that changed something in it, newest first.
    pub commits: Vec<Commit>,
    /// How many commits were read up to here, from the newest on.
    pub read: usize,
    pub total: usize,
}

/// Which slice of history to return.
///
/// History is paged rather than loaded whole: the graph only lays out the
/// rows around the viewport, and a 100,000-commit repository must not block
/// on a full traversal to draw its first screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogPage {
    /// Commits to skip from the start of the walk.
    pub skip: usize,
    /// Maximum number of commits to return.
    pub limit: usize,
}

impl LogPage {
    pub fn first(limit: usize) -> Self {
        Self { skip: 0, limit }
    }

    /// The page immediately after this one.
    pub fn next(self) -> Self {
        Self {
            skip: self.skip + self.limit,
            limit: self.limit,
        }
    }
}

#[cfg(test)]
mod tests {
    /// The version line, spelled once so a test cannot drift from the parser.
    const LFS_VERSION: &str = LfsPointer::VERSION;

    use super::*;

    #[test]
    fn object_id_round_trips_through_hex() {
        let hex = "a3f9c2100000000000000000000000000000beef";
        let id = ObjectId::from_hex(hex).expect("valid sha-1 hex");
        assert_eq!(id.to_hex(), hex);
        assert_eq!(id.short(7), "a3f9c21");
        assert_eq!(id.as_bytes().len(), 20);
    }

    #[test]
    fn object_id_accepts_sha256_lengths() {
        let hex = "a".repeat(64);
        let id = ObjectId::from_hex(&hex).expect("valid sha-256 hex");
        assert_eq!(id.as_bytes().len(), 32);
        assert_eq!(id.to_hex(), hex);
    }

    #[test]
    fn object_id_rejects_abbreviated_and_malformed_input() {
        assert!(ObjectId::from_hex("a3f9c21").is_none());
        assert!(ObjectId::from_hex(&"z".repeat(40)).is_none());
        assert!(ObjectId::from_bytes(&[0u8; 16]).is_none());
    }

    #[test]
    fn a_hex_id_is_read_the_same_in_either_case() {
        // `from_str_radix` accepted both and the digits are now read by hand,
        // so the case-insensitivity is this crate's to keep rather than the
        // standard library's to provide.
        let lower = ObjectId::from_hex("abcdef0123456789abcdef0123456789abcdef01");
        let upper = ObjectId::from_hex("ABCDEF0123456789ABCDEF0123456789ABCDEF01");

        assert_eq!(lower, upper, "Git writes lowercase, people paste either");
        assert_eq!(
            lower.expect("valid hex").to_hex(),
            "abcdef0123456789abcdef0123456789abcdef01",
            "and it comes back lowercase, the way Git spells it"
        );
    }

    #[test]
    fn sha1_and_sha256_ids_of_the_same_prefix_are_distinct() {
        let short = ObjectId::from_hex(&"0".repeat(40)).unwrap();
        let long = ObjectId::from_hex(&"0".repeat(64)).unwrap();
        assert_ne!(short, long, "length must participate in equality");
    }

    #[test]
    fn blob_binary_detection_matches_gits_heuristic() {
        let text = Blob {
            id: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            bytes: b"fn main() {}\n".to_vec(),
        };
        assert!(!text.is_binary());

        let binary = Blob {
            id: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            bytes: vec![0x7f, 0x45, 0x4c, 0x46, 0x00, 0x01],
        };
        assert!(binary.is_binary());
    }

    #[test]
    fn a_nul_past_the_first_8000_bytes_does_not_count() {
        let mut bytes = vec![b'a'; 9000];
        bytes[8500] = 0;
        let blob = Blob {
            id: ObjectId::from_hex(&"0".repeat(40)).unwrap(),
            bytes,
        };
        assert!(!blob.is_binary());
    }

    #[test]
    fn divergence_distinguishes_being_behind_from_having_diverged() {
        let synced = Divergence::default();
        assert!(synced.is_in_sync());
        assert!(!synced.has_diverged());

        let behind = Divergence {
            ahead: 0,
            behind: 3,
        };
        assert!(!behind.is_in_sync());
        assert!(
            !behind.has_diverged(),
            "being behind fast-forwards; it is not a divergence"
        );

        let diverged = Divergence {
            ahead: 2,
            behind: 3,
        };
        assert!(diverged.has_diverged());
    }

    #[test]
    fn repo_state_gates_actions_only_when_an_operation_is_running() {
        assert!(!RepoState::Clean.is_in_progress());
        assert!(RepoState::Rebasing.is_in_progress());
        assert!(RepoState::Merging.is_in_progress());
    }

    /// A pointer as `git lfs` writes one.
    fn pointer(size: u64) -> String {
        format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {size}\n",
            "a".repeat(64)
        )
    }

    #[test]
    fn a_pointer_is_read_as_its_oid_and_the_size_it_stands_in_for() {
        let parsed = LfsPointer::parse(pointer(4_194_304).as_bytes()).expect("a valid pointer");

        assert_eq!(parsed.oid, format!("sha256:{}", "a".repeat(64)));
        assert_eq!(parsed.size, 4_194_304);
    }

    #[test]
    fn a_file_that_merely_mentions_the_spec_url_is_not_a_pointer() {
        // A README describing how the project uses LFS is a README. The version
        // line has to be the first line and has to be exactly it.
        let prose = format!("We use LFS.\n{}\noid sha256:x\nsize 1\n", LFS_VERSION);
        assert_eq!(LfsPointer::parse(prose.as_bytes()), None);
    }

    #[test]
    fn a_pointer_missing_either_field_is_not_one() {
        // Both are required by the spec, and a pointer with no size cannot be
        // described to a person at all — which is the only thing this is for.
        let no_oid = format!("{LFS_VERSION}\nsize 12\n");
        let no_size = format!("{LFS_VERSION}\noid sha256:abc\n");

        assert_eq!(LfsPointer::parse(no_oid.as_bytes()), None);
        assert_eq!(LfsPointer::parse(no_size.as_bytes()), None);
    }

    #[test]
    fn a_pointer_carrying_keys_this_does_not_know_is_still_a_pointer() {
        // The spec allows extensions, and refusing to recognise a pointer
        // because it has one would show its plumbing as a diff.
        let extended = format!(
            "{LFS_VERSION}\next-0-sha256 abc\noid sha256:{}\nsize 7\n",
            "b".repeat(64)
        );

        assert_eq!(
            LfsPointer::parse(extended.as_bytes()).map(|p| p.size),
            Some(7)
        );
    }

    #[test]
    fn something_far_too_large_to_be_a_pointer_is_not_scanned() {
        // A pointer is a few hundred bytes by construction. Reading a
        // multi-megabyte file to discover it is not one is work with a known
        // answer, so the length is checked first.
        let mut huge = pointer(1);
        huge.push_str(&"x".repeat(2048));

        assert_eq!(LfsPointer::parse(huge.as_bytes()), None);
    }

    #[test]
    fn bytes_that_are_not_text_are_not_a_pointer() {
        assert_eq!(LfsPointer::parse(&[0xff, 0xfe, 0x00]), None);

        // And not only because the version line fails to match. A pointer whose
        // *body* is not valid text is malformed, and coercing it — reading it
        // lossily and carrying on — would accept something `git lfs` would not.
        let mut malformed = pointer(7).into_bytes();
        malformed.extend_from_slice(b"ext-0-name ");
        malformed.push(0xff);
        assert_eq!(LfsPointer::parse(&malformed), None);
    }

    #[test]
    fn a_submodule_state_is_the_column_git_submodule_status_prints() {
        let one = ObjectId::from_hex(&"a".repeat(40)).expect("valid hex");
        let other = ObjectId::from_hex(&"b".repeat(40)).expect("valid hex");

        let submodule = |recorded, checked_out| Submodule {
            name: "vendor/lib".to_owned(),
            path: PathBuf::from("vendor/lib"),
            url: "https://example.invalid/lib.git".to_owned(),
            branch: None,
            recorded,
            checked_out,
        };

        assert_eq!(
            submodule(Some(one), Some(one)).state(),
            SubmoduleState::Current
        );
        assert_eq!(
            submodule(Some(one), Some(other)).state(),
            SubmoduleState::Moved
        );
        assert_eq!(
            submodule(Some(one), None).state(),
            SubmoduleState::Uninitialised
        );
        assert_eq!(
            submodule(None, None).state(),
            SubmoduleState::Uninitialised,
            "an entry with nothing staged and nothing checked out has no commit to disagree about"
        );
        assert_eq!(
            submodule(None, Some(one)).state(),
            SubmoduleState::Current,
            "a submodule staged for removal is not a submodule that moved"
        );
    }
}
