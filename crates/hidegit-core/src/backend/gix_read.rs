//! The read half of the hybrid backend, implemented over gitoxide.
//!
//! Nothing here shells out. Everything that reads a repository — refs, log,
//! commit, diff, blob — runs in-process on `gix`, which is what makes the read
//! path fast enough to lay out a 100,000-commit graph and what removes the C
//! toolchain from the build. See `docs/adr/0002-git-backend-hybrid.md`.

use std::borrow::Cow;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;
use gix::diff::blob::unified_diff::{ConsumeHunk, ContextSize, DiffLineKind, HunkHeader};
use gix::diff::blob::{Algorithm, InternedInput, UnifiedDiff, sources::byte_lines};
use gix::dir::walk::EmissionMode;

use super::whitespace;
use crate::error::GitError;
use crate::model::{
    Blob, Branch, ChangeStatus, Commit, CommitDetail, Conflict, ConflictKind, Diff, DiffLine,
    DiffStats, DiffTarget, Divergence, FileChange, FileDiff, FileDiffContent, Head, Hunk,
    LfsPointer, LineKind, Modes, ObjectId, PushSetting, RefKind, RefName, ReflogEntry, Refs,
    Remote, RepoState, RevSpec, Sides, Signature, Stage, Stages, StashEntry, Submodule, Tag,
    Whitespace, Worktree, WorktreeStatus,
};
use crate::ops::{
    Blame, BlameLine, CancelToken, RebasePreview, SearchField, SearchHit, SearchQuery,
    SearchResults,
};

/// Files past this size get a placeholder instead of a diff.
///
/// Rendering a multi-megabyte file line by line is a hang, and a hang is worse
/// than an honest "not shown".
const MAX_DIFF_BYTES: u64 = 5 * 1024 * 1024;

/// Lines of context around each hunk, matching `git diff`'s default.
const DIFF_CONTEXT: u32 = 3;

/// One commit as the traversal sees it: enough to order the graph, without
/// paying to decode messages and identities for commits nobody has scrolled to.
#[derive(Debug, Clone)]
pub(crate) struct WalkEntry {
    pub(crate) id: ObjectId,
    pub(crate) parents: Vec<ObjectId>,
    pub(crate) time: i64,
}

/// Opens the repository containing `path`, searching upward.
pub(crate) fn open(path: &Path) -> Result<gix::ThreadSafeRepository, GitError> {
    match gix::ThreadSafeRepository::discover(path) {
        Ok(repo) => Ok(repo),
        Err(gix::discover::Error::Discover(_)) => Err(GitError::NotARepository(path.to_path_buf())),
        Err(e) => Err(GitError::gix("opening the repository", e)),
    }
}

/// Whether the repository of the files in `folder` is the one at `git_dir`.
pub(crate) fn is_of(folder: &Path, git_dir: &Path) -> bool {
    let Ok((found, _)) = gix::discover::upwards(folder) else {
        return false;
    };
    let (found, _) = found.into_repository_and_work_tree_directories();
    match (found.canonicalize(), git_dir.canonicalize()) {
        (Ok(found), Ok(git_dir)) => found == git_dir,
        _ => false,
    }
}

/// Whether `folder` itself is a repository, without opening it. One above it does not
/// count.
pub fn is_repository(folder: &Path) -> bool {
    // A worktree has a file there.
    let git = folder.join(".git");
    git.is_file() || gix::discover::is_git(&git).is_ok() || gix::discover::is_git(folder).is_ok()
}

pub(crate) fn to_id(id: &gix::hash::oid) -> ObjectId {
    ObjectId::from_bytes(id.as_bytes()).expect("gix only produces sha-1 and sha-256 hashes")
}

/// The counterpart to [`to_id`], for handing an id back to gitoxide.
///
/// Infallible in practice: a domain [`ObjectId`] only ever holds a length Git
/// uses, and hex round-trips exactly.
pub(crate) fn to_gix_id(id: ObjectId) -> gix::ObjectId {
    gix::ObjectId::from_hex(id.to_hex().as_bytes()).expect("a domain id is always valid hex")
}

fn to_ref_name(name: &gix::refs::FullNameRef) -> RefName {
    let kind = match name.category() {
        Some(gix::refs::Category::LocalBranch) => RefKind::LocalBranch,
        Some(gix::refs::Category::RemoteBranch) => RefKind::RemoteBranch,
        Some(gix::refs::Category::Tag) => RefKind::Tag,
        _ => RefKind::Special,
    };

    RefName {
        kind,
        full: name.as_bstr().to_str_lossy().into_owned(),
        short: name.shorten().to_str_lossy().into_owned(),
    }
}

/// Converts a Git timestamp into an offset-aware one.
///
/// Git records seconds since the epoch plus the committer's UTC offset, and
/// both are needed: displaying a commit in the reader's timezone loses the
/// information that it was made at 2am local time.
fn to_time(time: gix::date::Time) -> time::OffsetDateTime {
    let offset = time::UtcOffset::from_whole_seconds(time.offset).unwrap_or(time::UtcOffset::UTC);
    let at = |seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok();
    let there = at(time.seconds).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    // At the very ends of what is a date it stays in UTC.
    let is_a_date = at(time.seconds.saturating_add(time.offset.into())).is_some();
    if is_a_date {
        there.to_offset(offset)
    } else {
        there
    }
}

fn to_signature(sig: gix::actor::SignatureRef<'_>) -> Signature {
    Signature {
        name: sig.name.to_str_lossy().trim().to_owned(),
        email: sig.email.to_str_lossy().trim().to_owned(),
        time: sig
            .time()
            .map(to_time)
            .unwrap_or(time::OffsetDateTime::UNIX_EPOCH),
    }
}

pub(crate) fn head(repo: &gix::Repository) -> Result<Head, GitError> {
    let head = repo.head().map_err(|e| GitError::gix("reading HEAD", e))?;

    if head.is_unborn() {
        // A freshly initialised repository. Not an error: the UI has to render
        // it, and the branch name is the one the first commit will create.
        let name = head
            .referent_name()
            .map(to_ref_name)
            .unwrap_or_else(|| RefName {
                kind: RefKind::LocalBranch,
                full: "refs/heads/main".to_owned(),
                short: "main".to_owned(),
            });
        return Ok(Head::Unborn { name });
    }

    let target = head
        .id()
        .map(|id| to_id(&id))
        .ok_or_else(|| GitError::RefNotFound("HEAD".to_owned()))?;

    Ok(match head.referent_name() {
        Some(name) => Head::Branch {
            name: to_ref_name(name),
            target,
        },
        None => Head::Detached { target },
    })
}

pub(crate) fn refs(repo: &gix::Repository) -> Result<Refs, GitError> {
    let platform = repo
        .references()
        .map_err(|e| GitError::gix("listing references", e))?;
    let iter = platform
        .all()
        .map_err(|e| GitError::gix("listing references", e))?;

    let mut out = Refs::default();

    for reference in iter {
        let mut reference = match reference {
            Ok(r) => r,
            // A single broken ref must not blank the whole sidebar.
            Err(e) => {
                tracing::warn!(error = %e, "skipping unreadable reference");
                continue;
            }
        };

        let name = to_ref_name(reference.name());

        // `origin/HEAD` is symbolic: a pointer at another ref, not a branch of
        // its own. Listing it would duplicate whatever it points at under a
        // name nobody checks out.
        let unpeeled = match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(target) => {
                tracing::debug!(ref_name = %name.full, target = %target.as_bstr(), "skipping symbolic reference");
                continue;
            }
        };

        let peeled = match reference.peel_to_id() {
            Ok(id) => to_id(&id),
            Err(e) => {
                tracing::warn!(ref_name = %name.full, error = %e, "skipping unpeelable reference");
                continue;
            }
        };

        match name.kind {
            RefKind::LocalBranch => {
                let upstream = repo
                    .branch_remote_tracking_ref_name(
                        reference.name(),
                        gix::remote::Direction::Fetch,
                    )
                    .and_then(|r| r.ok())
                    .map(|name| name.as_bstr().to_str_lossy().into_owned());
                let config = repo.config_snapshot();
                let own = format!("branch.{}.pushRemote", name.short);
                let push = PushSetting {
                    remote: config
                        .string(own.as_str())
                        .or_else(|| config.string("remote.pushDefault"))
                        .map(|remote| remote.to_str_lossy().into_owned()),
                    // The second is what it was called before.
                    into_upstream: config
                        .string("push.default")
                        .is_some_and(|set| matches!(&**set, b"upstream" | b"tracking")),
                };
                out.locals.push(Branch {
                    name,
                    target: peeled,
                    upstream,
                    push,
                });
            }
            RefKind::RemoteBranch => out.remotes.push(Branch {
                name,
                target: peeled,
                upstream: None,
                push: PushSetting::default(),
            }),
            RefKind::Tag => {
                // An annotated tag has its own object, so the ref points at a
                // tag rather than straight at the commit.
                let annotated = to_id(&unpeeled) != peeled;
                out.tags.push(Tag {
                    name,
                    target: peeled,
                    annotated,
                });
            }
            RefKind::Special => {}
        }
    }

    out.locals.sort_by(|a, b| a.name.short.cmp(&b.name.short));
    out.remotes.sort_by(|a, b| a.name.short.cmp(&b.name.short));
    out.tags.sort_by(|a, b| a.name.short.cmp(&b.name.short));

    Ok(out)
}

/// Ahead/behind for every local branch that has an upstream.
///
/// Two counted walks per branch, each hiding the other side: the commits a
/// branch has that its upstream does not, and the reverse. Bounded by how far the
/// two have actually drifted, because they share history up to their merge base —
/// which is what makes this cheap for the ordinary case of a branch a few commits
/// ahead, and why it is nonetheless kept out of [`refs`], which the filesystem
/// watcher rereads on every file save.
///
/// A branch whose upstream no longer exists — the remote branch was deleted and
/// the tracking ref pruned — is skipped rather than reported as infinitely ahead.
pub(crate) fn divergence(repo: &gix::Repository) -> Result<HashMap<String, Divergence>, GitError> {
    let refs = refs(repo)?;
    let mut out = HashMap::new();

    for branch in &refs.locals {
        let Some(upstream) = &branch.upstream else {
            continue;
        };
        // Resolved through the ref list already in hand rather than with another
        // `rev_parse`: a configured upstream whose ref is gone is a normal state
        // after a prune, not an error to propagate.
        let Some(target) = refs
            .remotes
            .iter()
            .find(|r| &r.name.full == upstream)
            .map(|r| r.target)
        else {
            tracing::debug!(
                branch = %branch.name.full,
                %upstream,
                "skipping ahead/behind for a branch whose upstream ref is gone"
            );
            continue;
        };

        out.insert(
            branch.name.full.clone(),
            apart(repo, branch.target, target)?,
        );
    }

    Ok(out)
}

/// How far a branch at `here` is from an upstream at `there`.
pub(crate) fn apart(
    repo: &gix::Repository,
    here: ObjectId,
    there: ObjectId,
) -> Result<Divergence, GitError> {
    if here == there {
        return Ok(Divergence::default());
    }
    Ok(Divergence {
        ahead: count_excluding(repo, here, there)?,
        behind: count_excluding(repo, there, here)?,
    })
}

/// Every named remote, with its URLs.
///
/// Separate from [`Refs::remotes`], which holds remote-*tracking* branches: a
/// remote that has been added but never fetched has no tracking refs at all, and
/// leaving it out of the sidebar would be saying it does not exist.
pub(crate) fn remotes(repo: &gix::Repository) -> Result<Vec<Remote>, GitError> {
    let mut out = Vec::new();

    for name in repo.remote_names() {
        let name = name.as_bstr().to_str_lossy().into_owned();

        // A remote whose URL will not parse is still a remote the user configured,
        // and hiding it would make "why is my push failing" unanswerable. It is
        // listed with whatever is there.
        let Some(Ok(remote)) = repo.try_find_remote(name.as_str()) else {
            tracing::warn!(%name, "listing a remote whose configuration would not parse");
            out.push(Remote {
                name,
                fetch_url: String::new(),
                push_url: None,
            });
            continue;
        };

        let url = |direction| {
            remote
                .url(direction)
                .map(|url| url.to_bstring().to_str_lossy().into_owned())
        };
        let fetch_url = url(gix::remote::Direction::Fetch).unwrap_or_default();
        let push = url(gix::remote::Direction::Push);

        out.push(Remote {
            name,
            // Only set when it actually differs: gitoxide reports the fetch URL
            // for both directions when no `pushurl` is configured, and showing
            // the same string twice would imply a distinction that is not there.
            push_url: push.filter(|push| *push != fetch_url),
            fetch_url,
        });
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// The stash, newest entry first.
///
/// A stash is not a branch: `refs/stash` points only at the most recent entry, and
/// the older ones live in that ref's *reflog*, which is what `stash@{n}` indexes
/// into. So this reads the reflog rather than walking commits — walking would
/// follow each entry's parents into ordinary history instead.
///
/// A repository that has never stashed has no `refs/stash` at all, which is an
/// empty list rather than an error.
pub(crate) fn stashes(repo: &gix::Repository) -> Result<Vec<StashEntry>, GitError> {
    let Some(reference) = repo
        .try_find_reference("refs/stash")
        .map_err(|e| GitError::gix("looking for the stash", e))?
    else {
        return Ok(Vec::new());
    };

    let mut platform = reference.log_iter();
    // Reverse order is newest first, which is the order `stash@{0}` means and the
    // order the sidebar shows.
    let Some(entries) = platform
        .rev()
        .map_err(|e| GitError::gix("reading the stash reflog", e))?
    else {
        // The ref exists but its log does not, which a hand-written ref can
        // produce. Nothing to list.
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for (index, entry) in entries.enumerate() {
        let line = match entry {
            Ok(line) => line,
            // One unreadable entry must not blank the whole list.
            Err(e) => {
                tracing::warn!(error = %e, index, "skipping unreadable stash entry");
                continue;
            }
        };

        let (branch, message) = parse_stash_subject(line.message.to_str_lossy().as_ref());
        out.push(StashEntry {
            index,
            id: to_id(&line.new_oid),
            message,
            // An owned reflog signature carries its time directly, unlike the
            // borrowed kind a commit hands out.
            time: to_time(line.signature.time),
            branch,
        });
    }

    Ok(out)
}

/// The largest `.gitattributes` that is looked into.
const MAX_ATTRIBUTES: u64 = 4 * 1024 * 1024;

/// Whether an attributes file hands anything to Git LFS.
///
/// Looks for `filter=lfs`, which is the attribute that actually routes a file
/// through the clean and smudge filters — `diff=lfs` and `merge=lfs` are
/// written alongside it by `git lfs track`, but neither is what makes a file
/// stored as a pointer, and a repository could set them without LFS being
/// involved at all.
///
/// A missing file is not an error: most repositories have no `.gitattributes`,
/// and a repository with none tracks nothing with LFS.
pub(crate) fn declares_lfs(path: &Path) -> bool {
    // As Git does, a file and no link. And one of a size that such a file has.
    let is_read = |about: std::fs::Metadata| about.is_file() && about.len() <= MAX_ATTRIBUTES;
    if !path.symlink_metadata().is_ok_and(is_read) {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };

    text.lines()
        .map(str::trim)
        // A comment mentioning the attribute is not a rule that sets it.
        .filter(|line| !line.starts_with('#'))
        .any(|line| {
            line.split_whitespace()
                .skip(1)
                .any(|attribute| attribute == "filter=lfs")
        })
}

/// Every checkout of this repository, the main one first.
///
/// gitoxide lists **linked** worktrees only — the main one is deliberately not
/// counted as linked — so it is prepended here. `git worktree list` shows it
/// first too, and leaving it out would make the list disagree with the command
/// the user already knows.
///
/// A bare repository has no main worktree at all, which is not an error and not
/// an empty entry: it simply has none, and may still have linked ones.
///
/// Costs a repository open per worktree, because `HEAD` is a property of the
/// checkout rather than of the registration. That is the whole reason to read
/// them: a branch checked out in one worktree cannot be checked out in another,
/// and without `HEAD` that rule is invisible.
pub(crate) fn worktrees(repo: &gix::Repository) -> Result<Vec<Worktree>, GitError> {
    /// Whether two paths name the same directory.
    ///
    /// Not `==`. gitoxide builds a linked worktree's git directory out of
    /// `common_dir`, which it leaves unnormalised, so the proxy for the
    /// worktree hideGit is *standing in* comes back as
    /// `…/worktrees/side/../../worktrees/side` while the repository itself
    /// reports `…/worktrees/side`. Comparing the strings says they are
    /// different checkouts, and the current one then never marks itself.
    ///
    /// Canonicalising touches the filesystem, which is why it falls back rather
    /// than unwrapping: a git directory that cannot be resolved is not a reason
    /// to fail listing the worktrees.
    fn same_dir(a: &Path, b: &Path) -> bool {
        match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => a == b,
        }
    }

    /// The main worktree, and whether it is the one in hand.
    ///
    /// `main_repo` opens a repository — config parse, ref store and all — and
    /// this runs on every file save through the watcher, so it is skipped when
    /// the repository in hand already *is* the main one, which is the case for
    /// every repository that has never had `git worktree add` run in it. The
    /// two directories being the same is exactly what "this is the main
    /// worktree" means.
    fn main_of(repo: &gix::Repository) -> Option<(gix::Repository, bool)> {
        if same_dir(repo.git_dir(), repo.common_dir()) {
            return Some((repo.clone(), true));
        }
        match repo.main_repo() {
            Ok(main) => Some((main, false)),
            // Not fatal: the linked worktrees are still worth listing, and a
            // repository whose main one cannot be opened is exactly the case
            // where knowing what else exists helps.
            Err(e) => {
                tracing::warn!(error = %e, "the main worktree would not open");
                None
            }
        }
    }

    let mut out = Vec::new();
    let here = repo.git_dir();

    if let Some((main, is_current)) = main_of(repo)
        && let Some(workdir) = main.workdir()
    {
        let path = workdir.to_path_buf();
        out.push(Worktree {
            is_current,
            head: head(&main).ok(),
            prunable: !path.is_dir(),
            path,
            is_main: true,
            // The main worktree cannot be locked. `git worktree lock` refuses
            // it, so `None` is the only honest answer.
            locked: None,
        });
    }

    let linked = repo
        .worktrees()
        .map_err(|e| GitError::gix("listing worktrees", e))?;

    for proxy in linked {
        let git_dir = proxy.git_dir().to_path_buf();
        let locked = proxy
            .is_locked()
            .then(|| proxy.lock_reason().unwrap_or_default().to_string());
        let base = proxy.base().ok();

        // The inaccessible variant on purpose: a registration whose directory
        // was deleted is precisely the entry worth showing, because it is still
        // holding a branch nothing can check out.
        let head = proxy
            .into_repo_with_possibly_inaccessible_worktree()
            .ok()
            .and_then(|repo| self::head(&repo).ok());

        let path = base.unwrap_or_else(|| git_dir.clone());
        out.push(Worktree {
            is_current: same_dir(&git_dir, here),
            prunable: !path.is_dir(),
            path,
            head,
            is_main: false,
            locked,
        });
    }

    Ok(out)
}

/// Whether the object a pointer names is in the repository's local LFS store.
///
/// Verified against `git-lfs` 3.7.1 rather than assumed, because the whole
/// value of the answer is that it is right: the store is
/// `<storage>/objects/<oid[0..2]>/<oid[2..4]>/<oid>`, and `<storage>` is
/// `lfs.storage` when it is set — resolved against the `.git` directory when
/// relative, taken as-is when absolute — and `.git/lfs` when it is not.
///
/// Read from disk rather than by asking `git lfs`: the question is worth
/// answering precisely when the tool is missing, since a repository whose
/// objects were never fetched looks exactly like one whose files are corrupt.
///
/// A present *file* is taken as a present object. Verifying it would mean
/// hashing every large file to render a diff header, which is the cost the
/// pointer exists to avoid.
fn lfs_object_present(repo: &gix::Repository, pointer: &LfsPointer) -> bool {
    // The oid as it appears in the pointer is `sha256:<hex>`; the path uses the
    // hex alone.
    let Some(hex) = pointer.oid.rsplit(':').next() else {
        return false;
    };
    if hex.len() < 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }

    let git_dir = repo.common_dir();
    let storage = repo
        .config_snapshot()
        .string("lfs.storage")
        .map(gix::path::from_bstring)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                git_dir.join(path)
            }
        })
        .unwrap_or_else(|| git_dir.join("lfs"));

    storage
        .join("objects")
        .join(&hex[0..2])
        .join(&hex[2..4])
        .join(hex)
        .is_file()
}

/// The submodules `.gitmodules` declares, in path order.
///
/// Two commits per entry, and they are read from different places on purpose.
/// `recorded` comes from the superproject's *index*, which is what
/// `git submodule status` compares against and what a commit would write.
/// `checked_out` comes from opening the nested repository and asking its own
/// `HEAD` — no amount of reading the superproject answers that, which is the
/// reason this method costs a repository open per submodule.
///
/// Nothing here is fatal per entry. A submodule whose URL will not parse, or
/// whose checkout is a directory Git cannot open, is still one the user
/// configured; it is listed with whatever could be read, because a list that
/// silently drops the broken entry makes "why is my submodule missing"
/// unanswerable.
pub(crate) fn submodules(repo: &gix::Repository) -> Result<Vec<Submodule>, GitError> {
    // `None` is a repository with no `.gitmodules` at all — the overwhelming
    // majority — and is an empty list rather than an error.
    let Some(found) = repo
        .submodules()
        .map_err(|e| GitError::gix("reading .gitmodules", e))?
    else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for submodule in found {
        let name = submodule.name().to_str_lossy().into_owned();

        let path = match submodule.path() {
            Ok(path) => gix::path::from_bstring(path),
            Err(e) => {
                tracing::warn!(%name, error = %e, "submodule with no readable path");
                PathBuf::from(&name)
            }
        };

        let url = submodule
            .url()
            .map(|url| url.to_bstring().to_str_lossy().into_owned())
            .unwrap_or_default();

        // `.` in `.gitmodules` means "whatever the superproject is on", which is
        // a rule rather than a branch name. It is spelled out rather than
        // passed through, because `.` in a branch column reads as a typo.
        let branch = submodule
            .branch()
            .ok()
            .flatten()
            .map(|branch| match branch {
                gix::submodule::config::Branch::CurrentInSuperproject => {
                    "the superproject's branch".to_owned()
                }
                gix::submodule::config::Branch::Name(name) => name.to_str_lossy().into_owned(),
            });

        let recorded = submodule.index_id().ok().flatten().map(|id| to_id(&id));

        // Gated on there being a worktree, which is not the same question as
        // the repository existing. `git submodule deinit` empties the checkout
        // but keeps the repository in `.git/modules`, so opening it still
        // succeeds and still answers with a `HEAD` — one that describes a
        // directory the user is looking at as empty. Git itself prints `-` for
        // that state, and so does this.
        let checked_out = match submodule.state() {
            Ok(state) if state.worktree_checkout => match submodule.open() {
                Ok(Some(nested)) => nested.head_id().ok().map(|id| to_id(&id.detach())),
                Ok(None) => None,
                Err(e) => {
                    tracing::warn!(%name, error = %e, "submodule checkout would not open");
                    None
                }
            },
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(%name, error = %e, "submodule state would not read");
                None
            }
        };

        out.push(Submodule {
            name,
            path,
            url,
            branch,
            recorded,
            checked_out,
        });
    }

    // Path order rather than `.gitmodules` order: the file's order is whatever
    // sequence they were added in, and the sidebar shows a tree.
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The commits a rebase onto `onto` would replay, **oldest first**.
///
/// `onto..HEAD` — everything reachable from `HEAD` that `onto` cannot reach.
/// Oldest first because that is todo order: `git rebase --interactive` lists
/// the commit it applies first at the top, and a plan editor that showed them
/// newest-first like the graph would invert every reorder the user made.
///
/// Merges are left out, as Git leaves them out: a `pick` of one stops the rebase
/// halfway, with the branch already moved.
///
/// An empty result is the ordinary answer for a branch with nothing to replay,
/// not an error.
pub(crate) fn rebase_preview(
    repo: &gix::Repository,
    onto: &str,
) -> Result<RebasePreview, GitError> {
    let head = match repo.head_id() {
        Ok(id) => id.detach(),
        // An unborn HEAD has nothing to rebase.
        Err(_) => return Ok(RebasePreview::default()),
    };

    let onto_id = repo
        .rev_parse_single(onto)
        .map_err(|_| GitError::RefNotFound(onto.to_owned()))?
        .detach();

    let walk = repo
        .rev_walk([head])
        .with_hidden([onto_id])
        .all()
        .map_err(|e| GitError::gix("listing the commits a rebase would replay", e))?;

    let mut found = HashMap::new();
    for entry in walk {
        let info =
            entry.map_err(|e| GitError::gix("listing the commits a rebase would replay", e))?;
        let commit = repo
            .find_commit(info.id)
            .map_err(|e| GitError::gix("reading a commit a rebase would replay", e))?;
        let entry = WalkEntry {
            id: to_id(&info.id),
            parents: commit.parent_ids().map(|p| to_id(&p)).collect(),
            time: commit.time().map(|t| t.seconds).unwrap_or_default(),
        };
        found.insert(entry.id, entry);
    }

    let mut entries = parents_first(to_id(&head), found);
    let all = entries.len();
    entries.retain(|entry| entry.parents.len() < 2);

    let refs = refs(repo)?;
    Ok(RebasePreview {
        merges: all - entries.len(),
        commits: hydrate(repo, &entries, &refs)?,
    })
}

/// The commits of `found` in the order of Git's todo: none before its parents, and
/// what the first parent brought before what the second did.
///
/// The walk's own order is not enough once there is a merge: it goes down both
/// sides at the same time.
fn parents_first(head: ObjectId, mut found: HashMap<ObjectId, WalkEntry>) -> Vec<WalkEntry> {
    let mut order = Vec::with_capacity(found.len());
    // Not recursive, because a branch can be longer than a stack is deep. An entry
    // waits here until everything below it is in place.
    let mut waiting: Vec<(WalkEntry, usize)> = Vec::new();
    waiting.extend(found.remove(&head).map(|entry| (entry, 0)));
    while let Some((entry, next)) = waiting.last_mut() {
        if let Some(parent) = entry.parents.get(*next) {
            *next += 1;
            let parent = found.remove(parent);
            waiting.extend(parent.map(|entry| (entry, 0)));
        } else {
            order.extend(waiting.pop().map(|(entry, _)| entry));
        }
    }
    order
}

/// Walks history looking for `query`, newest first.
///
/// Every field is searched — summary, body, author name and email, and the id
/// as a prefix — because people type a fragment and expect it found, not to
/// first classify it. The field that matched travels with the hit so the list
/// can say why a commit is in it.
///
/// The walk stops at the limit, and says so. A search with no matches still
/// walks the whole history: the cap bounds the result, not the work, and
/// pretending otherwise would report "no matches" for a search that simply gave
/// up early.
pub(crate) fn search(
    repo: &gix::Repository,
    entries: &[WalkEntry],
    query: &SearchQuery,
    cancel: &CancelToken,
) -> Result<SearchResults, GitError> {
    let needle = query.text.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(SearchResults::default());
    }

    let refs = refs(repo)?;

    let mut hits = Vec::new();
    let mut truncated = false;

    // Hydrated in batches: decoding every commit in a 100,000-commit history to
    // look at its message is the expensive part, and most searches match
    // something long before the end.
    for chunk in entries.chunks(512) {
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled { stale_lock: None });
        }
        for commit in hydrate(repo, chunk, &refs)? {
            let Some(field) = matches(&commit, &needle) else {
                continue;
            };
            if hits.len() == query.limit {
                truncated = true;
                break;
            }
            hits.push(SearchHit { commit, field });
        }
        if truncated {
            break;
        }
    }

    Ok(SearchResults { hits, truncated })
}

/// Which field of `commit` contains `needle`, already lowercased.
///
/// Ordered by what a reader would consider the reason: a summary match is the
/// answer they wanted, and a hash match is the answer they get when they pasted
/// an id.
fn matches(commit: &Commit, needle: &str) -> Option<SearchField> {
    if commit.summary.to_lowercase().contains(needle) {
        return Some(SearchField::Summary);
    }
    if commit
        .body
        .as_deref()
        .is_some_and(|body| body.to_lowercase().contains(needle))
    {
        return Some(SearchField::Body);
    }
    if commit.author.name.to_lowercase().contains(needle)
        || commit.author.email.to_lowercase().contains(needle)
    {
        return Some(SearchField::Author);
    }
    // A prefix, not a substring: an id is looked up by its start, and a
    // substring match would put unrelated commits in the list whenever somebody
    // searched for a short hex string like `abc`.
    if commit.id.to_hex().starts_with(needle) {
        return Some(SearchField::Hash);
    }
    None
}

/// Who last touched each line of `path` as of `at`.
///
/// gitoxide reports blame as *hunks* — a run of consecutive lines introduced by
/// one commit — and this flattens them to one entry per line. The view needs
/// per-line answers anyway, and flattening here means the widget never has to
/// know that a hunk is a thing.
///
/// Line numbers are 1-based and count the file **as of `at`**, not as of the
/// commit that introduced each line: they are what a reader compares against
/// the file in front of them.
pub(crate) fn blame(repo: &gix::Repository, path: &Path, at: ObjectId) -> Result<Blame, GitError> {
    // Git stores paths with forward slashes whatever the platform, and a
    // Windows path arriving with backslashes silently matches nothing — the
    // blame comes back empty rather than failing, which is the worst shape of
    // wrong.
    let spec = path
        .to_str()
        .ok_or_else(|| GitError::RefNotFound(path.display().to_string()))?
        .replace('\\', "/");

    let outcome = repo
        .blame_file(
            spec.as_str().into(),
            to_gix_id(at),
            gix::repository::blame_file::Options {
                // Rename detection is off by default, and without it a renamed
                // file's whole history collapses to the rename: every line
                // shows the commit that moved the file rather than the commit
                // that wrote it, which is a blame that answers the wrong
                // question entirely.
                rewrites: Some(gix::diff::Rewrites::default()),
                ..Default::default()
            },
        )
        .map_err(|e| GitError::gix("blaming a file", e))?;

    let mut lines = Vec::new();
    for (entry, texts) in outcome.entries_with_lines() {
        for (offset, text) in texts.iter().enumerate() {
            lines.push(BlameLine {
                commit: to_id(&entry.commit_id),
                lineno: entry.start_in_blamed_file + offset as u32 + 1,
                // The terminator is dropped: a blame is read, never written
                // back, so unlike `conflict` — which reconstructs files and has
                // to preserve them exactly — carrying it would only mean every
                // caller trimming it again.
                text: text
                    .to_str_lossy()
                    .trim_end_matches(['\r', '\n'])
                    .to_owned(),
            });
        }
    }

    // gitoxide yields hunks in the order it resolved them, which is not file
    // order. A blame view reads top to bottom.
    lines.sort_by_key(|line| line.lineno);

    Ok(Blame { lines })
}

/// How many parents `id` has.
///
/// Deliberately not [`commit_detail`], which computes a full tree diff: telling
/// a fast-forward from a merge commit needs one field of the commit header, and
/// paying for a diff to read it would make every merge slower for nothing.
pub(crate) fn parent_count(repo: &gix::Repository, id: ObjectId) -> Result<usize, GitError> {
    let commit = repo
        .find_commit(to_gix_id(id))
        .map_err(|e| GitError::gix("reading a commit to count its parents", e))?;
    Ok(commit.parent_ids().count())
}

/// Reads up to `limit` reflog entries for `ref_name`, most recent first.
///
/// A reference with no log is not an error — a branch created by a tool that
/// does not write one, or a repository with `core.logAllRefUpdates` off, simply
/// has nothing to show — so it comes back empty rather than failing.
pub(crate) fn reflog(
    repo: &gix::Repository,
    ref_name: &str,
    limit: usize,
) -> Result<Vec<ReflogEntry>, GitError> {
    let Some(reference) = repo
        .try_find_reference(ref_name)
        .map_err(|e| GitError::gix("looking for a reference to read its reflog", e))?
    else {
        return Err(GitError::RefNotFound(ref_name.to_owned()));
    };

    let mut platform = reference.log_iter();
    // Newest first, which is the order `HEAD@{0}` means and the order the view
    // shows: the entry you want after a mistake is almost always the last one.
    let Some(entries) = platform
        .rev()
        .map_err(|e| GitError::gix("reading a reflog", e))?
    else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for (index, entry) in entries.enumerate() {
        if out.len() >= limit {
            break;
        }
        let line = match entry {
            Ok(line) => line,
            // One unreadable entry must not blank the whole log — the entries
            // around it are still what makes a mistake recoverable.
            Err(e) => {
                tracing::warn!(error = %e, index, ref_name, "skipping unreadable reflog entry");
                continue;
            }
        };

        out.push(ReflogEntry {
            index,
            old_id: to_id(&line.previous_oid),
            new_id: to_id(&line.new_oid),
            who: Signature {
                name: line.signature.name.to_str_lossy().trim().to_owned(),
                email: line.signature.email.to_str_lossy().trim().to_owned(),
                // An owned reflog signature carries its time directly, unlike
                // the borrowed kind a commit hands out.
                time: to_time(line.signature.time),
            },
            message: line.message.to_str_lossy().trim().to_owned(),
            summary: summary_of(repo, line.new_oid),
            is_lost: false,
        });
    }

    let mut kept: Vec<_> = out.iter().filter(|entry| entry.summary.is_some()).collect();
    kept.sort_by_key(|entry| entry.new_id);
    kept.dedup_by_key(|entry| entry.new_id);
    let kept = kept.into_iter().map(|entry| to_gix_id(entry.new_id));
    let lost = lost(repo, kept.collect())?;
    for entry in &mut out {
        entry.is_lost = entry.summary.is_some() && lost.contains(&entry.new_id);
    }

    Ok(out)
}

/// Pulls the branch and the message out of a stash reflog subject.
///
/// Git writes `WIP on <branch>: <sha> <summary>` when it invented the message, and
/// `On <branch>: <message>` when the user supplied one. Anything else — a reflog
/// written by another tool, or a wording change — is kept whole rather than
/// mangled, because a message shown verbatim is never wrong.
fn parse_stash_subject(subject: &str) -> (Option<String>, String) {
    for prefix in ["WIP on ", "On "] {
        if let Some(rest) = subject.strip_prefix(prefix)
            && let Some((branch, message)) = rest.split_once(": ")
        {
            return (Some(branch.to_owned()), message.trim().to_owned());
        }
    }
    (None, subject.trim().to_owned())
}

/// Is `ancestor` reachable from `descendant`?
///
/// Used to tell a fast-forward from an integration: after a pull, a new `HEAD`
/// that the old one is an ancestor of was fast-forwarded, and one it is not was
/// merged or rebased.
pub(crate) fn is_ancestor(
    repo: &gix::Repository,
    ancestor: ObjectId,
    descendant: ObjectId,
) -> Result<bool, GitError> {
    // Everything reachable from `ancestor` is painted unwanted by hiding
    // `descendant` exactly when `descendant` already contains all of it.
    Ok(count_excluding(repo, ancestor, descendant)? == 0)
}

/// How many of `commits` are merges.
pub(crate) fn merges_of(repo: &gix::Repository, commits: &[ObjectId]) -> Result<usize, GitError> {
    let mut merges = 0;
    for id in commits {
        merges += usize::from(parent_count(repo, *id)? > 1);
    }
    Ok(merges)
}

/// The commits `from` reaches that `hidden` does not.
pub(crate) fn only_in(
    repo: &gix::Repository,
    from: ObjectId,
    hidden: ObjectId,
) -> Result<Vec<ObjectId>, GitError> {
    let walk = repo
        .rev_walk([to_gix_id(from)])
        .with_hidden([to_gix_id(hidden)])
        .all()
        .map_err(|e| GitError::gix("listing commits", e))?;
    walk.map(|entry| match entry {
        Ok(entry) => Ok(to_id(&entry.id)),
        Err(e) => Err(GitError::gix("listing commits", e)),
    })
    .collect()
}

/// How many commits `from` reaches that `hidden` does not.
fn count_excluding(
    repo: &gix::Repository,
    from: ObjectId,
    hidden: ObjectId,
) -> Result<usize, GitError> {
    let walk = repo
        .rev_walk([to_gix_id(from)])
        .with_hidden([to_gix_id(hidden)])
        .all()
        .map_err(|e| GitError::gix("counting ahead/behind", e))?;

    let mut count = 0;
    for entry in walk {
        entry.map_err(|e| GitError::gix("counting ahead/behind", e))?;
        count += 1;
    }
    Ok(count)
}

pub(crate) fn repo_state(repo: &gix::Repository) -> RepoState {
    use gix::state::InProgress;

    match repo.state() {
        // A `git commit` of the one that stopped takes its `HEAD` away, and the
        // rest are still listed.
        None => {
            let todo = std::fs::read_to_string(repo.git_dir().join("sequencer/todo"));
            match todo.unwrap_or_default().split_whitespace().next() {
                Some("pick" | "p") => RepoState::CherryPicking,
                Some("revert") => RepoState::Reverting,
                _ => RepoState::Clean,
            }
        }
        Some(state) => match state {
            InProgress::Merge => RepoState::Merging,
            InProgress::Rebase | InProgress::RebaseInteractive => RepoState::Rebasing,
            InProgress::ApplyMailbox | InProgress::ApplyMailboxRebase => RepoState::Rebasing,
            InProgress::CherryPick | InProgress::CherryPickSequence => RepoState::CherryPicking,
            InProgress::Revert | InProgress::RevertSequence => RepoState::Reverting,
            InProgress::Bisect => RepoState::Bisecting,
        },
    }
}

/// The first line of a commit, or `None` if there is no such commit any more.
fn summary_of(repo: &gix::Repository, id: gix::ObjectId) -> Option<String> {
    let commit = repo.try_find_object(id).ok()??.try_into_commit().ok()?;
    let message = commit.message_raw().ok()?;
    let summary = gix::objs::commit::MessageRef::from_bytes(message).summary();
    Some(summary.to_str_lossy().into_owned())
}

/// Those of `commits` that no branch, no tag and not `HEAD` lead to.
fn lost(
    repo: &gix::Repository,
    commits: Vec<gix::ObjectId>,
) -> Result<HashSet<ObjectId>, GitError> {
    let failed = |e| GitError::gix("looking for what no branch leads to", e);
    if commits.is_empty() {
        return Ok(HashSet::new());
    }
    let wanted: HashSet<_> = commits.iter().copied().collect();
    let walk = repo
        .rev_walk(commits)
        .with_hidden(tips(repo, &RevSpec::All)?)
        .all()
        .map_err(failed)?;
    let mut lost = HashSet::new();
    for info in walk {
        let id = info
            .map_err(|e| GitError::gix("looking for what no branch leads to", e))?
            .id;
        if wanted.contains(&id) {
            lost.insert(to_id(&id));
        }
    }
    Ok(lost)
}

/// Resolves a [`RevSpec`] to the commits a walk should start from.
fn tips(repo: &gix::Repository, spec: &RevSpec) -> Result<Vec<gix::ObjectId>, GitError> {
    match spec {
        RevSpec::Head => match repo.head_id() {
            Ok(id) => Ok(vec![id.detach()]),
            // An unborn HEAD has no history yet; an empty walk, not an error.
            Err(_) => Ok(Vec::new()),
        },
        RevSpec::All => {
            let refs = refs(repo)?;
            let mut ids: Vec<gix::ObjectId> = refs
                .locals
                .iter()
                .chain(&refs.remotes)
                .map(|b| b.target)
                .filter_map(|id| gix::ObjectId::from_hex(id.to_hex().as_bytes()).ok())
                .collect();
            // A tag can be of anything, such as a key, and only a commit has a history.
            ids.extend(
                refs.tags
                    .iter()
                    .map(|tag| to_gix_id(tag.target))
                    .filter(|id| {
                        let kind = repo.find_header(*id).map(|header| header.kind());
                        kind.is_ok_and(|kind| kind == gix::object::Kind::Commit)
                    }),
            );

            // HEAD may be detached and therefore reachable from no ref at all.
            if let Ok(head) = repo.head_id() {
                ids.push(head.detach());
            }

            ids.sort();
            ids.dedup();
            Ok(ids)
        }
        RevSpec::Ref(name) => {
            let id = repo
                .rev_parse_single(name.as_str())
                .map_err(|_| GitError::RefNotFound(name.clone()))?;
            Ok(vec![id.detach()])
        }
        RevSpec::Commit(id) => {
            let oid = gix::ObjectId::from_hex(id.to_hex().as_bytes())
                .map_err(|_| GitError::RefNotFound(id.to_hex()))?;
            Ok(vec![oid])
        }
    }
}

/// What decides which commits a walk finds, and nothing else does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origins {
    tips: Vec<gix::ObjectId>,
    /// Where a shallow clone ends.
    ends: Vec<gix::ObjectId>,
}

impl Origins {
    /// Whether a walk from here finds the commits of `entries`, which is what the one from
    /// `before` found.
    ///
    /// It finds none but those if it begins at some of them, and all of them if it still
    /// begins at each that is no parent of another.
    pub(crate) fn find_what(&self, before: &Self, entries: &[WalkEntry]) -> bool {
        if self == before {
            return true;
        }
        let only_in = |one: &Self, other: &Self| -> HashSet<ObjectId> {
            let others: HashSet<_> = other.tips.iter().collect();
            let tips = one.tips.iter().filter(|tip| !others.contains(tip));
            tips.map(|tip| to_id(tip)).collect()
        };
        let (mut new, mut gone) = (only_in(self, before), only_in(before, self));
        for entry in entries {
            new.remove(&entry.id);
            for parent in &entry.parents {
                gone.remove(parent);
            }
        }
        self.ends == before.ends && new.is_empty() && gone.is_empty()
    }
}

pub(crate) fn origins(repo: &gix::Repository, spec: &RevSpec) -> Result<Origins, GitError> {
    let ends = repo
        .shallow_commits()
        .map_err(|e| GitError::gix("reading where a shallow clone ends", e))?;
    Ok(Origins {
        tips: tips(repo, spec)?,
        ends: ends.map_or_else(Vec::new, |ends| ends.iter().copied().collect()),
    })
}

/// Walks from `origins` and returns every reachable commit in display order.
///
/// The order is topological with commit date as the tiebreak — a commit always
/// precedes its parents. gitoxide offers date order and breadth-first order but
/// not topological order, so the date-ordered walk here is corrected by a
/// Kahn-style pass afterwards. Date order alone is not enough: clock skew and
/// rebases both produce commits whose timestamps predate their children, which
/// would draw edges pointing upward.
pub(crate) fn walk(repo: &gix::Repository, origins: &Origins) -> Result<Vec<WalkEntry>, GitError> {
    let tips = origins.tips.clone();
    if tips.is_empty() {
        return Ok(Vec::new());
    }

    let walk = repo
        .rev_walk(tips)
        .sorting(gix::revision::walk::Sorting::ByCommitTime(
            gix::traverse::commit::simple::CommitTimeOrder::NewestFirst,
        ))
        .all()
        .map_err(|e| GitError::gix("walking history", e))?;

    let mut entries = Vec::new();
    for info in walk {
        let info = info.map_err(|e| GitError::gix("walking history", e))?;
        entries.push(WalkEntry {
            id: to_id(&info.id),
            parents: info.parent_ids.iter().map(|p| to_id(p)).collect(),
            time: info.commit_time.unwrap_or_default(),
        });
    }

    Ok(topological_order(entries))
}

/// Reorders a date-ordered walk so every commit precedes its parents.
///
/// Kahn's algorithm over the child→parent edges, with a max-heap on
/// `(commit time, id)` deciding between commits that are simultaneously ready.
/// The id participates so the result is deterministic: the same input always
/// produces the same layout, which both the tests and a stable view across
/// refreshes depend on.
fn topological_order(entries: Vec<WalkEntry>) -> Vec<WalkEntry> {
    let n = entries.len();
    let index: HashMap<ObjectId, usize> =
        entries.iter().enumerate().map(|(i, e)| (e.id, i)).collect();

    // How many commits in this set have `entries[i]` as a parent.
    let mut children = vec![0usize; n];
    for entry in &entries {
        for parent in &entry.parents {
            if let Some(&i) = index.get(parent) {
                children[i] += 1;
            }
        }
    }

    let mut ready: BinaryHeap<(i64, ObjectId, usize)> = entries
        .iter()
        .enumerate()
        .filter(|(i, _)| children[*i] == 0)
        .map(|(i, e)| (e.time, e.id, i))
        .collect();

    let mut ordered = Vec::with_capacity(n);
    let mut emitted = vec![false; n];

    while let Some((_, _, i)) = ready.pop() {
        emitted[i] = true;
        for parent in &entries[i].parents {
            if let Some(&j) = index.get(parent) {
                children[j] -= 1;
                if children[j] == 0 {
                    ready.push((entries[j].time, entries[j].id, j));
                }
            }
        }
        ordered.push(entries[i].clone());
    }

    // Defensive: a cycle would leave commits unemitted. Git histories are
    // acyclic, but a corrupt repository must still render rather than silently
    // lose rows.
    if ordered.len() != n {
        tracing::warn!(
            expected = n,
            ordered = ordered.len(),
            "history did not sort topologically; appending the remainder in date order"
        );
        for (i, entry) in entries.into_iter().enumerate() {
            if !emitted[i] {
                ordered.push(entry);
            }
        }
    }

    ordered
}

/// Loads the full commit objects for one page of a walk.
///
/// Separated from [`walk`] because ordering the graph needs only ids, parents
/// and timestamps, while messages and identities are what a screenful of rows
/// actually displays. Decoding those for 100,000 commits to draw 40 of them is
/// the difference between a fast first screen and a stall.
pub(crate) fn hydrate(
    repo: &gix::Repository,
    entries: &[WalkEntry],
    refs: &Refs,
) -> Result<Vec<Commit>, GitError> {
    entries
        .iter()
        .map(|entry| {
            let oid = gix::ObjectId::from_hex(entry.id.to_hex().as_bytes())
                .map_err(|_| GitError::RefNotFound(entry.id.to_hex()))?;
            let commit = repo
                .find_commit(oid)
                .map_err(|e| GitError::gix("reading a commit", e))?;

            let message = commit
                .message()
                .map_err(|e| GitError::gix("decoding a commit message", e))?;
            let author = commit
                .author()
                .map_err(|e| GitError::gix("decoding a commit author", e))?;
            let committer = commit
                .committer()
                .map_err(|e| GitError::gix("decoding a commit committer", e))?;
            let committer = to_signature(committer);

            Ok(Commit {
                id: entry.id,
                parents: entry.parents.clone(),
                summary: message.summary().to_str_lossy().into_owned(),
                body: message
                    .body
                    .map(|b| b.to_str_lossy().trim().to_owned())
                    .filter(|b| !b.is_empty()),
                author: to_signature(author),
                time: committer.time,
                committer,
                refs: refs.pointing_at(entry.id),
            })
        })
        .collect()
}

pub(crate) fn commit(repo: &gix::Repository, id: ObjectId) -> Result<Commit, GitError> {
    let refs = refs(repo)?;
    let oid = gix::ObjectId::from_hex(id.to_hex().as_bytes())
        .map_err(|_| GitError::RefNotFound(id.to_hex()))?;
    let commit = repo
        .find_commit(oid)
        .map_err(|e| GitError::gix("reading a commit", e))?;

    let entry = WalkEntry {
        id,
        parents: commit.parent_ids().map(|p| to_id(&p)).collect(),
        time: commit.time().map(|t| t.seconds).unwrap_or_default(),
    };
    let mut commits = hydrate(repo, std::slice::from_ref(&entry), &refs)?;
    Ok(commits
        .pop()
        .expect("hydrating one entry yields one commit"))
}

pub(crate) fn commit_with_diff(
    repo: &gix::Repository,
    id: ObjectId,
) -> Result<(CommitDetail, Diff), GitError> {
    let commit = commit(repo, id)?;
    let diff = diff(repo, &DiffTarget::Commit(id), Whitespace::Shown)?;
    let changes = diff
        .files
        .iter()
        .map(|f| FileChange {
            path: f.path.clone(),
            status: f.status.clone(),
        })
        .collect();

    let detail = CommitDetail {
        commit,
        changes,
        stats: diff.stats,
    };
    Ok((detail, diff))
}

/// The versions of a path in conflict that the index holds.
pub(crate) fn conflict_stages(repo: &gix::Repository, path: &Path) -> Result<Stages, GitError> {
    use gix::index::entry::Stage as Side;

    let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path));
    let index = index_of(repo)?;
    let stage = |side| {
        let entry = index.entry_by_path_and_stage(name.as_ref(), side)?;
        Some(Stage {
            id: to_id(&entry.id),
            mode: entry.mode.bits(),
            bytes: repo.find_header(entry.id).map_or(0, |header| header.size()),
        })
    };
    Ok(Stages {
        ours: stage(Side::Ours),
        theirs: stage(Side::Theirs),
    })
}

pub(crate) fn read_blob(repo: &gix::Repository, id: ObjectId) -> Result<Blob, GitError> {
    let oid = gix::ObjectId::from_hex(id.to_hex().as_bytes())
        .map_err(|_| GitError::RefNotFound(id.to_hex()))?;
    let object = repo
        .find_object(oid)
        .map_err(|e| GitError::gix("reading a blob", e))?;

    Ok(Blob {
        id,
        bytes: object.into_blob().data.clone(),
    })
}

pub(crate) fn diff(
    repo: &gix::Repository,
    target: &DiffTarget,
    whitespace: Whitespace,
) -> Result<Diff, GitError> {
    let (old, new) = match target {
        DiffTarget::Commit(id) => {
            let oid = gix::ObjectId::from_hex(id.to_hex().as_bytes())
                .map_err(|_| GitError::RefNotFound(id.to_hex()))?;
            let commit = repo
                .find_commit(oid)
                .map_err(|e| GitError::gix("reading a commit", e))?;
            // A root commit diffs against nothing, so every file reads as
            // added — which is what `git show` does too.
            // So does the commit a shallow clone ends at. It names a parent that
            // was not fetched.
            let shallow = repo
                .shallow_commits()
                .map_err(|e| GitError::gix("reading where a shallow clone ends", e))?;
            let is_last = shallow.is_some_and(|commits| commits.contains(&oid));
            let parent = commit.parent_ids().next().map(|p| p.detach());
            let parent = parent.filter(|_| !is_last);
            (parent, Some(commit.id().detach()))
        }
        DiffTarget::Range { from, to } => {
            let from = gix::ObjectId::from_hex(from.to_hex().as_bytes())
                .map_err(|_| GitError::RefNotFound(from.to_hex()))?;
            let to = gix::ObjectId::from_hex(to.to_hex().as_bytes())
                .map_err(|_| GitError::RefNotFound(to.to_hex()))?;
            (Some(from), Some(to))
        }
        DiffTarget::Staged | DiffTarget::Unstaged => {
            let status = status(repo)?;
            let changes = match target {
                DiffTarget::Staged => &status.staged,
                _ => &status.unstaged,
            };
            let mut files = worktree_diff(repo, target, changes, whitespace)?;
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let stats = summarise(&files);
            return Ok(Diff { files, stats });
        }
    };

    let old_tree = match old {
        Some(id) => Some(
            repo.find_commit(id)
                .map_err(|e| GitError::gix("reading a commit", e))?
                .tree()
                .map_err(|e| GitError::gix("reading a tree", e))?,
        ),
        None => None,
    };
    let new_tree = match new {
        Some(id) => Some(
            repo.find_commit(id)
                .map_err(|e| GitError::gix("reading a commit", e))?
                .tree()
                .map_err(|e| GitError::gix("reading a tree", e))?,
        ),
        None => None,
    };

    let changes = repo
        .diff_tree_to_tree(old_tree.as_ref(), new_tree.as_ref(), None)
        .map_err(|e| GitError::gix("diffing two trees", e))?;

    let mut files = Vec::with_capacity(changes.len());
    for change in changes {
        if is_directory(&change) {
            continue;
        }
        files.push(to_file_diff(repo, change, whitespace)?);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let stats = summarise(&files);
    Ok(Diff { files, stats })
}

pub(crate) fn path_from(location: &gix::bstr::BStr) -> PathBuf {
    // A name is bytes to Git, and to every system but Windows: one that is not
    // UTF-8 has to come out as it is, or nothing can be done to the file.
    gix::path::try_from_bstr(location)
        .map(Cow::into_owned)
        .unwrap_or_else(|_| PathBuf::from(location.to_str_lossy().into_owned()))
}

/// What kind of thing a path holds, coarsely enough to answer "did the type
/// change?".
///
/// Git reports `T` for a regular file that became a symlink or a submodule, but
/// plain `M` for one that merely gained the executable bit — a permission
/// change is a modification, not a change of type. Comparing gitoxide's entry
/// kinds directly would conflate the two, because it separates `Blob` from
/// `BlobExecutable`.
#[derive(PartialEq, Eq)]
enum PathKind {
    File,
    Link,
    Submodule,
    Directory,
}

fn path_kind(mode: gix::object::tree::EntryMode) -> PathKind {
    use gix::object::tree::EntryKind as K;

    match mode.kind() {
        K::Blob | K::BlobExecutable => PathKind::File,
        K::Link => PathKind::Link,
        K::Commit => PathKind::Submodule,
        K::Tree => PathKind::Directory,
    }
}

/// Does this change describe a directory rather than a file?
///
/// A tree diff reports the directories along a changed file's path as changes
/// in their own right: a commit touching `a/b/c.rs` also reports `a` and
/// `a/b`. Git reports only the file, and so does this — a directory has no
/// text to show, so it would otherwise render as a binary file and inflate the
/// changed-file count.
fn is_directory(change: &gix::diff::tree_with_rewrites::Change) -> bool {
    use gix::diff::tree_with_rewrites::Change as C;

    match change {
        C::Addition { entry_mode, .. } | C::Deletion { entry_mode, .. } => entry_mode.is_tree(),
        // A directory replaced by a file of the same name is a real change and
        // stays; only tree-to-tree is the path-component noise above.
        C::Modification {
            previous_entry_mode,
            entry_mode,
            ..
        } => previous_entry_mode.is_tree() && entry_mode.is_tree(),
        // Rewrite tracking pairs blobs; it never reports a tree.
        C::Rewrite { .. } => false,
    }
}

fn to_file_diff(
    repo: &gix::Repository,
    change: gix::diff::tree_with_rewrites::Change,
    whitespace: Whitespace,
) -> Result<FileDiff, GitError> {
    use gix::diff::tree_with_rewrites::Change as C;

    let (path, status, old, new) = match change {
        C::Addition {
            location,
            entry_mode,
            id,
            ..
        } => (
            path_from(location.as_ref()),
            ChangeStatus::Added,
            None,
            Some((id, entry_mode)),
        ),
        C::Deletion {
            location,
            entry_mode,
            id,
            ..
        } => (
            path_from(location.as_ref()),
            ChangeStatus::Deleted,
            Some((id, entry_mode)),
            None,
        ),
        C::Modification {
            location,
            previous_entry_mode,
            previous_id,
            entry_mode,
            id,
        } => {
            let status = if path_kind(previous_entry_mode) == path_kind(entry_mode) {
                ChangeStatus::Modified
            } else {
                ChangeStatus::TypeChange
            };
            (
                path_from(location.as_ref()),
                status,
                Some((previous_id, previous_entry_mode)),
                Some((id, entry_mode)),
            )
        }
        C::Rewrite {
            source_location,
            source_entry_mode,
            source_id,
            location,
            entry_mode,
            id,
            copy,
            ..
        } => {
            let from = path_from(source_location.as_ref());
            let status = if copy {
                ChangeStatus::Copied { from }
            } else {
                ChangeStatus::Renamed { from }
            };
            (
                path_from(location.as_ref()),
                status,
                Some((source_id, source_entry_mode)),
                Some((id, entry_mode)),
            )
        }
    };

    let modes = Modes {
        old: old.map(|(_, mode)| mode.value().into()),
        new: new.map(|(_, mode)| mode.value().into()),
    };
    let mut diff = assemble(
        repo,
        path,
        status,
        load_side(repo, old)?,
        load_side(repo, new)?,
        whitespace,
    )?;
    diff.modes = modes;
    Ok(diff)
}

/// Turns two loaded sides into a file's diff, or into the placeholder that
/// stands in for one.
fn assemble(
    repo: &gix::Repository,
    path: PathBuf,
    status: ChangeStatus,
    old: Side,
    new: Side,
    whitespace: Whitespace,
) -> Result<FileDiff, GitError> {
    let content = match (&old, &new) {
        (Side::TooLarge(bytes), _) | (_, Side::TooLarge(bytes)) => {
            FileDiffContent::TooLarge { bytes: *bytes }
        }
        (Side::Binary, _) | (_, Side::Binary) => FileDiffContent::Binary,
        // Checked before diffing rather than after. What Git stores for an
        // LFS-tracked file *is* the pointer, so the alternative is three lines
        // of `oid sha256:…` presented as though they were the change — which
        // is showing the plumbing and calling it the content.
        (Side::Text(old), Side::Text(new))
            if LfsPointer::parse(old).is_some() || LfsPointer::parse(new).is_some() =>
        {
            let new = LfsPointer::parse(new);
            FileDiffContent::Lfs {
                old: LfsPointer::parse(old),
                fetched: new.as_ref().map(|p| lfs_object_present(repo, p)),
                new,
            }
        }
        // The path that a link holds is no other version of the lines of a file.
        (Side::Text(old), Side::Text(new))
            if whitespace == Whitespace::Ignored && status != ChangeStatus::TypeChange =>
        {
            whitespace::ignored(old, new)?
        }
        (Side::Text(old), Side::Text(new)) => FileDiffContent::Text {
            hunks: hunks(old, new)?,
        },
    };

    Ok(FileDiff {
        path,
        status,
        modes: Modes::default(),
        content,
    })
}

/// Which of the two working-directory diffs is being asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Half {
    /// `HEAD` against the index — what a commit would contain.
    Staged,
    /// The index against the working tree — what a commit would leave behind.
    Unstaged,
}

/// Diffs these files of one half of the working directory, and none for a `target` that
/// is not one.
///
/// The changed paths come from [`status`] rather than from a second
/// traversal, so the staging view's file list and the diff it shows for a file
/// can never disagree about what changed. Content for each side is then loaded
/// per path: from a tree, from the index, or from disk.
pub(crate) fn worktree_diff(
    repo: &gix::Repository,
    target: &DiffTarget,
    changes: &[FileChange],
    whitespace: Whitespace,
) -> Result<Vec<FileDiff>, GitError> {
    let half = match target {
        DiffTarget::Staged => Half::Staged,
        DiffTarget::Unstaged => Half::Unstaged,
        DiffTarget::Commit(_) | DiffTarget::Range { .. } => return Ok(Vec::new()),
    };
    let head_tree = match repo.head_tree_id_or_empty() {
        Ok(id) => Some(
            repo.find_tree(id)
                .map_err(|e| GitError::gix("reading the HEAD tree", e))?,
        ),
        // An unborn HEAD has no tree; everything staged reads as an addition.
        Err(_) => None,
    };
    let index = index_of(repo)?;

    let mut filters = (half == Half::Unstaged).then(|| Filters::new(repo));
    let mut files = Vec::with_capacity(changes.len());
    for change in changes {
        // A rename's old content lives under its old path.
        let old_path = match &change.status {
            ChangeStatus::Renamed { from } | ChangeStatus::Copied { from } => from.as_path(),
            _ => change.path.as_path(),
        };

        let (old, new) = match &mut filters {
            None => (
                tree_side(repo, head_tree.as_ref(), old_path)?,
                index_side(repo, &index, &change.path)?,
            ),
            Some(filters) => (
                index_side(repo, &index, old_path)?,
                disk_side(repo, filters, &change.path)?,
            ),
        };

        let in_index = |path: &Path| index_entry(&index, path).map(|entry| entry.mode.bits());
        let modes = match half {
            Half::Staged => Modes {
                old: tree_mode(head_tree.as_ref(), old_path)?,
                new: in_index(&change.path),
            },
            Half::Unstaged => {
                let old = in_index(old_path);
                let new = disk_mode(repo, &change.path, old);
                Modes { old, new }
            }
        };
        let (path, status) = (change.path.clone(), change.status.clone());
        let mut diff = assemble(repo, path, status, old, new, whitespace)?;
        diff.modes = modes;
        files.push(diff);
    }
    Ok(files)
}

/// The content a path has in a tree, or nothing if it is absent from it.
fn tree_side(
    repo: &gix::Repository,
    tree: Option<&gix::Tree<'_>>,
    path: &Path,
) -> Result<Side, GitError> {
    let Some(tree) = tree else {
        return Ok(Side::Text(Vec::new()));
    };
    let entry = tree
        .clone()
        .peel_to_entry_by_path(path)
        .map_err(|e| GitError::gix("looking a path up in a tree", e))?;

    match entry {
        Some(entry) => load_side(repo, Some((entry.object_id(), entry.mode()))),
        None => Ok(Side::Text(Vec::new())),
    }
}

fn tree_mode(tree: Option<&gix::Tree<'_>>, path: &Path) -> Result<Option<u32>, GitError> {
    let Some(tree) = tree else { return Ok(None) };
    let entry = tree
        .lookup_entry_by_path(path)
        .map_err(|e| GitError::gix("looking a path up in a tree", e))?;
    Ok(entry.map(|entry| entry.mode().value().into()))
}

/// The mode Git would give what is on disk. Where the file system does not keep
/// whether a file can be run, or Git was told not to look, that is as it was.
fn disk_mode(repo: &gix::Repository, path: &Path, was: Option<u32>) -> Option<u32> {
    const FILE: u32 = 0o100_644;

    let about = std::fs::symlink_metadata(repo.workdir()?.join(path)).ok()?;
    if about.is_symlink() {
        return Some(0o120_000);
    }
    if !about.is_file() {
        return None;
    }
    let looks = repo.config_snapshot().boolean("core.fileMode");
    #[cfg(unix)]
    if looks.unwrap_or(true) {
        use std::os::unix::fs::PermissionsExt as _;

        let runs = about.permissions().mode() & 0o100 != 0;
        return Some(if runs { 0o100_755 } else { FILE });
    }
    let _ = looks;
    Some(was.unwrap_or(FILE))
}

fn index_entry<'a>(index: &'a gix::index::File, path: &Path) -> Option<&'a gix::index::Entry> {
    let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path));
    index.entry_by_path(name.as_ref())
}

/// What a line of a message begins with to be a comment to Git.
pub(crate) fn comment_mark(repo: &gix::Repository) -> String {
    let config = repo.config_snapshot();
    let set = ["core.commentString", "core.commentChar"]
        .into_iter()
        .find_map(|key| config.string(key));
    match set {
        // With `auto`, what Git adds itself still begins with this.
        Some(mark) if !mark.is_empty() && **mark != *b"auto" => mark.to_str_lossy().into_owned(),
        _ => "#".to_owned(),
    }
}

/// The file that says what is ignored in all repositories of a user, whether it is there or
/// not.
pub(crate) fn ignored_everywhere(workdir: &Path) -> Option<PathBuf> {
    let repo = open(workdir).ok()?.to_thread_local();
    let said = repo.config_snapshot().trusted_path("core.excludesFile");
    let usual = || gix::path::env::xdg_config("ignore", &mut |name| std::env::var_os(name));
    said.ok()?.or_else(usual)
}

/// Whether Git asks a program which files changed. What that said is kept in the index.
pub(crate) fn has_a_monitor(repo: &gix::Repository) -> bool {
    let config = repo.config_snapshot();
    // It is a program or a boolean.
    let said = config.string("core.fsmonitor");
    said.is_some() && config.boolean("core.fsmonitor") != Some(false)
}

/// The index, with every file as an entry of its own.
///
/// A sparse one has a folder that is not checked out as a single entry, which
/// gitoxide reads and then refuses to compare. The files are filled in from the
/// tree of that folder, in memory: the one on disk stays as Git wrote it.
pub(crate) fn index_of(
    repo: &gix::Repository,
) -> Result<gix::worktree::IndexPersistedOrInMemory, GitError> {
    use gix::index::{File, State, entry::Flags};

    let index = repo
        .index_or_empty()
        .map_err(|e| GitError::gix("reading the index", e))?;
    if !index.is_sparse() {
        return Ok(index.into());
    }
    let mut full = State::new(repo.object_hash());
    full.set_timestamp(index.timestamp());
    for entry in index.entries() {
        let path = entry.path(&index);
        if !entry.mode.is_sparse() {
            full.dangerously_push_entry(entry.stat, entry.id, entry.flags, entry.mode, path);
            continue;
        }
        let folder = repo
            .index_from_tree(&entry.id)
            .map_err(|e| GitError::gix("reading a folder that is not checked out", e))?;
        for file in folder.entries() {
            // The entry of a folder ends in a slash.
            let path = [&**path, &**file.path(&folder)].concat();
            let flags = Flags::SKIP_WORKTREE;
            full.dangerously_push_entry(file.stat, file.id, flags, file.mode, path[..].into());
        }
    }
    full.sort_entries();
    Ok(File::from_state(full, repo.index_path()).into())
}

/// A message as it is stored, to the last line.
pub(crate) fn raw_message(repo: &gix::Repository, id: ObjectId) -> Result<String, GitError> {
    let commit = repo
        .find_commit(to_gix_id(id))
        .map_err(|e| GitError::gix("reading a commit", e))?;
    let message = commit
        .message_raw()
        .map_err(|e| GitError::gix("reading a commit message", e))?;
    Ok(message.to_str_lossy().into_owned())
}

/// The remote that a pull into the branch checked out comes from.
pub(crate) fn upstream_remote(repo: &gix::Repository) -> String {
    let branch = repo.head_name().ok().flatten();
    let set = branch.and_then(|branch| followed_remote(repo, &branch.shorten().to_string()));
    set.unwrap_or_else(|| "origin".to_owned())
}

/// The remote whose branch the local `branch` follows.
pub(crate) fn followed_remote(repo: &gix::Repository, branch: &str) -> Option<String> {
    let key = format!("branch.{branch}.remote");
    let set = repo.config_snapshot().string(key.as_str())?;
    Some(set.to_str_lossy().into_owned())
}

/// Whether the index has only the name of `path`, as `--intent-to-add` leaves it.
pub(crate) fn is_only_named(repo: &gix::Repository, path: &Path) -> bool {
    index_of(repo).is_ok_and(|index| {
        let named = gix::index::entry::Flags::INTENT_TO_ADD;
        index_entry(&index, path).is_some_and(|entry| entry.flags.contains(named))
    })
}

/// Whether the index has a submodule at `path`.
pub(crate) fn is_submodule(repo: &gix::Repository, path: &Path) -> bool {
    index_of(repo)
        .is_ok_and(|index| index_entry(&index, path).is_some_and(|entry| entry.mode.is_submodule()))
}

/// The content a path has in the index, or nothing if it is absent from it.
fn index_side(
    repo: &gix::Repository,
    index: &gix::index::File,
    path: &Path,
) -> Result<Side, GitError> {
    match index_entry(index, path) {
        Some(entry) => {
            let mode = entry.mode.to_tree_entry_mode();
            load_side(repo, mode.map(|mode| (entry.id, mode)))
        }
        None => Ok(Side::Text(Vec::new())),
    }
}

/// The content a path has on disk, as Git would store it, or nothing if there is
/// no file there any more.
fn disk_side(
    repo: &gix::Repository,
    filters: &mut Filters<'_>,
    path: &Path,
) -> Result<Side, GitError> {
    match on_disk(repo, path, MAX_DIFF_BYTES) {
        Ok(None) => Ok(Side::Text(Vec::new())),
        Ok(Some(OnDisk::Link(to))) => Ok(classify(to)),
        Ok(Some(OnDisk::File(data))) => Ok(classify(filters.stored(path, data))),
        Err(GitError::TooLarge { bytes }) => Ok(Side::TooLarge(bytes)),
        Err(error) => Err(error),
    }
}

/// What Git does to a file on its way into the repository: line endings, an
/// encoding, a `clean` command.
///
/// Both sides of a diff have to be what is stored. With `core.autocrlf`, which
/// Git for Windows turns on, a file on disk ends its lines in CRLF and the index
/// does not, so comparing the two as they are changes every line, and staging one
/// of them stores the CRLF.
pub(crate) struct Filters<'repo> {
    /// `None` when they could not be read, which is said once.
    pipeline: Option<(
        gix::filter::Pipeline<'repo>,
        gix::worktree::IndexPersistedOrInMemory,
    )>,
}

impl<'repo> Filters<'repo> {
    pub(crate) fn new(repo: &'repo gix::Repository) -> Self {
        let pipeline = repo.filter_pipeline(None);
        if let Err(error) = &pipeline {
            tracing::warn!(%error, "files are compared as they are on disk");
        }
        Self {
            pipeline: pipeline.ok(),
        }
    }

    /// `data` as it would be stored. As it is, when Git would refuse to store it
    /// or the command for it is not there: that is for staging it to say.
    pub(crate) fn stored(&mut self, path: &Path, data: Vec<u8>) -> Vec<u8> {
        use gix::filter::plumbing::pipeline::convert::ToGitOutcome;

        let Some((pipeline, index)) = &mut self.pipeline else {
            return data;
        };
        let converted = match pipeline.convert_to_git(data.as_slice(), path, index) {
            Ok(ToGitOutcome::Unchanged(_)) => return data,
            Ok(ToGitOutcome::Buffer(stored)) => Ok(stored.to_vec()),
            Ok(ToGitOutcome::Process(mut output)) => {
                let mut stored = Vec::new();
                output
                    .read_to_end(&mut stored)
                    .map(|_| stored)
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        converted.unwrap_or_else(|error| {
            tracing::warn!(%error, "a file is compared as it is on disk");
            data
        })
    }
}

/// The largest file that is handed over whole.
pub(crate) const MAX_WHOLE_BYTES: u64 = 20 * 1024 * 1024;

fn at_most(most: u64, bytes: u64) -> Result<(), GitError> {
    if bytes > most {
        return Err(GitError::TooLarge { bytes });
    }
    Ok(())
}

pub(crate) fn sides(
    repo: &gix::Repository,
    target: &DiffTarget,
    from: &Path,
    path: &Path,
) -> Result<Sides, GitError> {
    let commit = |id: gix::ObjectId, path: &Path| -> Result<Option<Vec<u8>>, GitError> {
        let tree = repo
            .find_commit(id)
            .map_err(|e| GitError::gix("reading a commit", e))?
            .tree()
            .map_err(|e| GitError::gix("reading a tree", e))?;
        in_tree(repo, tree, path)
    };
    let index = || index_of(repo);
    let staged = |path: &Path| -> Result<Option<Vec<u8>>, GitError> {
        let rela = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path));
        let index = index()?;
        let id = index.entry_by_path(rela.as_ref()).map(|entry| entry.id);
        id.map_or(Ok(None), |id| blob(repo, id))
    };
    let oid = |id: &ObjectId| {
        gix::ObjectId::from_hex(id.to_hex().as_bytes())
            .map_err(|_| GitError::RefNotFound(id.to_hex()))
    };

    let (old, new) = match target {
        DiffTarget::Commit(id) => {
            let id = oid(id)?;
            let parent = repo
                .find_commit(id)
                .map_err(|e| GitError::gix("reading a commit", e))?
                .parent_ids()
                .next()
                .map(|parent| parent.detach());
            let old = parent.map_or(Ok(None), |parent| commit(parent, from))?;
            (old, commit(id, path)?)
        }
        DiffTarget::Range { from: a, to: b } => (commit(oid(a)?, from)?, commit(oid(b)?, path)?),
        DiffTarget::Staged => {
            let old = match repo.head_tree_id_or_empty() {
                Ok(id) => {
                    let tree = repo
                        .find_tree(id)
                        .map_err(|e| GitError::gix("reading the HEAD tree", e))?;
                    in_tree(repo, tree, from)?
                }
                Err(_) => None,
            };
            (old, staged(path)?)
        }
        DiffTarget::Unstaged => (
            staged(from)?,
            on_disk(repo, path, MAX_WHOLE_BYTES)?.map(OnDisk::into_data),
        ),
    };
    Ok(Sides { old, new })
}

fn in_tree(
    repo: &gix::Repository,
    tree: gix::Tree<'_>,
    path: &Path,
) -> Result<Option<Vec<u8>>, GitError> {
    let entry = tree
        .lookup_entry_by_path(path)
        .map_err(|e| GitError::gix("looking a path up in a tree", e))?;
    entry.map_or(Ok(None), |entry| blob(repo, entry.object_id()))
}

/// What a blob holds. Its size is asked for first, so that a huge one is never
/// unpacked.
fn blob(repo: &gix::Repository, id: gix::ObjectId) -> Result<Option<Vec<u8>>, GitError> {
    let header = repo
        .find_header(id)
        .map_err(|e| GitError::gix("reading a blob", e))?;
    if header.kind() != gix::object::Kind::Blob {
        return Ok(None);
    }
    at_most(MAX_WHOLE_BYTES, header.size())?;
    let object = repo
        .find_object(id)
        .map_err(|e| GitError::gix("reading a blob", e))?;
    Ok(Some(object.into_blob().data.clone()))
}

/// What there is at a path in the working directory. A link is not followed: it may
/// lead out of the repository, and what Git would add is the link itself.
pub(crate) enum OnDisk {
    File(Vec<u8>),
    Link(Vec<u8>),
}

impl OnDisk {
    fn into_data(self) -> Vec<u8> {
        match self {
            Self::File(data) | Self::Link(data) => data,
        }
    }
}

pub(crate) fn on_disk(
    repo: &gix::Repository,
    path: &Path,
    most: u64,
) -> Result<Option<OnDisk>, GitError> {
    let absolute = repo
        .workdir()
        .ok_or_else(|| GitError::NotARepository(repo.git_dir().to_path_buf()))?
        .join(path);
    let about = match std::fs::symlink_metadata(&absolute) {
        Ok(about) => about,
        // The other one is a file where a folder of the path used to be.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(GitError::Io(e)),
    };
    if about.is_symlink() {
        let to = std::fs::read_link(&absolute)?;
        let to = gix::path::into_bstr(to).into_owned();
        return Ok(Some(OnDisk::Link(to.into())));
    }
    // Neither a folder nor a pipe, which would never finish.
    if !about.is_file() {
        return Ok(None);
    }
    at_most(most, about.len())?;
    Ok(Some(OnDisk::File(std::fs::read(&absolute)?)))
}

pub(crate) fn untracked(repo: &gix::Repository, path: &Path) -> Result<Option<FileDiff>, GitError> {
    let new = match on_disk(repo, path, MAX_DIFF_BYTES) {
        Ok(Some(OnDisk::File(data))) => classify(Filters::new(repo).stored(path, data)),
        Ok(Some(OnDisk::Link(to))) => classify(to),
        Ok(None) => return Ok(None),
        Err(GitError::TooLarge { bytes }) => Side::TooLarge(bytes),
        Err(error) => return Err(error),
    };
    let old = Side::Text(Vec::new());
    let (path, added) = (path.to_path_buf(), ChangeStatus::Added);
    assemble(repo, path, added, old, new, Whitespace::Shown).map(Some)
}

/// One side of a file diff, after the checks that decide whether it can be
/// rendered as text at all.
enum Side {
    Text(Vec<u8>),
    Binary,
    TooLarge(u64),
}

fn load_side(
    repo: &gix::Repository,
    entry: Option<(gix::ObjectId, gix::object::tree::EntryMode)>,
) -> Result<Side, GitError> {
    let Some((id, mode)) = entry else {
        return Ok(Side::Text(Vec::new()));
    };
    if mode.is_commit() {
        // A submodule. Its commit is in a repository of its own, and there is no
        // text either way.
        return Ok(Side::Binary);
    }

    let failed = |e| GitError::gix("reading a blob", e);
    let about = repo.find_header(id).map_err(failed)?;
    if about.kind() != gix::object::Kind::Blob {
        // A submodule entry points at a commit, not a blob; there is no text.
        return Ok(Side::Binary);
    }
    // Only what is shown is read.
    if about.size() > MAX_DIFF_BYTES {
        return Ok(Side::TooLarge(about.size()));
    }
    let object = repo
        .find_object(id)
        .map_err(|e| GitError::gix("reading a blob", e))?;
    Ok(classify(object.into_blob().take_data()))
}

/// Decides whether some bytes can be shown as text, by size and by content.
fn classify(data: Vec<u8>) -> Side {
    if data.len() as u64 > MAX_DIFF_BYTES {
        return Side::TooLarge(data.len() as u64);
    }
    // The same heuristic Git uses: a NUL byte in the first 8000 bytes.
    if data[..data.len().min(8000)].contains(&0) {
        return Side::Binary;
    }

    Side::Text(data)
}

/// What the model keeps of a line: its text, its bytes where they are not UTF-8, and
/// whether it lacks a newline.
pub(super) fn text_of(raw: &[u8]) -> (String, Option<Vec<u8>>, bool) {
    // A line that does not end in a newline is the last line of its side of a file
    // that has none. That has to survive into the model: a patch built without the
    // `\ No newline at end of file` marker silently appends one.
    let no_newline = !raw.ends_with(b"\n");
    let line = raw.strip_suffix(b"\n").unwrap_or(raw);
    match String::from_utf8_lossy(line) {
        Cow::Borrowed(text) => (text.to_owned(), None, no_newline),
        Cow::Owned(shown) => (shown, Some(line.to_vec()), no_newline),
    }
}

/// Collects unified-diff hunks into the domain model.
#[derive(Default)]
struct HunkCollector {
    hunks: Vec<Hunk>,
}

impl ConsumeHunk for HunkCollector {
    type Out = Vec<Hunk>;

    fn consume_hunk(
        &mut self,
        header: HunkHeader,
        lines: &[(DiffLineKind, &[u8])],
    ) -> std::io::Result<()> {
        let mut old_lineno = header.before_hunk_start;
        let mut new_lineno = header.after_hunk_start;

        let lines = lines
            .iter()
            .map(|(kind, raw)| {
                let (text, bytes, no_newline) = text_of(raw);
                match kind {
                    DiffLineKind::Context => {
                        let line = DiffLine {
                            kind: LineKind::Context,
                            old_lineno: Some(old_lineno),
                            new_lineno: Some(new_lineno),
                            text,
                            bytes,
                            no_newline,
                        };
                        old_lineno += 1;
                        new_lineno += 1;
                        line
                    }
                    DiffLineKind::Remove => {
                        let line = DiffLine {
                            kind: LineKind::Removed,
                            old_lineno: Some(old_lineno),
                            new_lineno: None,
                            text,
                            bytes,
                            no_newline,
                        };
                        old_lineno += 1;
                        line
                    }
                    DiffLineKind::Add => {
                        let line = DiffLine {
                            kind: LineKind::Added,
                            old_lineno: None,
                            new_lineno: Some(new_lineno),
                            text,
                            bytes,
                            no_newline,
                        };
                        new_lineno += 1;
                        line
                    }
                }
            })
            .collect();

        self.hunks.push(Hunk {
            old_start: header.before_hunk_start,
            old_lines: header.before_hunk_len,
            new_start: header.after_hunk_start,
            new_lines: header.after_hunk_len,
            header: format!(
                "@@ -{},{} +{},{} @@",
                header.before_hunk_start,
                header.before_hunk_len,
                header.after_hunk_start,
                header.after_hunk_len
            ),
            lines,
        });

        Ok(())
    }

    fn finish(self) -> Self::Out {
        self.hunks
    }
}

fn hunks(old: &[u8], new: &[u8]) -> Result<Vec<Hunk>, GitError> {
    whole(&InternedInput::new(byte_lines(old), byte_lines(new)))
}

/// All that changed between two lists of lines.
pub(super) fn whole(input: &InternedInput<&[u8]>) -> Result<Vec<Hunk>, GitError> {
    let diff = gix::diff::blob::diff_with_slider_heuristics(Algorithm::Histogram, input);
    drawn(&diff, input)
}

/// The hunks of `diff` with the lines of `input`, and those of the old side as context.
pub(super) fn drawn(
    diff: &gix::diff::blob::Diff,
    input: &InternedInput<&[u8]>,
) -> Result<Vec<Hunk>, GitError> {
    UnifiedDiff::new(
        diff,
        input,
        HunkCollector::default(),
        ContextSize::symmetrical(DIFF_CONTEXT),
    )
    .consume()
    .map_err(GitError::Io)
}

fn summarise(files: &[FileDiff]) -> DiffStats {
    let mut stats = DiffStats {
        files_changed: files.len(),
        ..DiffStats::default()
    };

    for file in files {
        for line in file.content.hunks().iter().flat_map(|hunk| &hunk.lines) {
            match line.kind {
                LineKind::Added => stats.insertions += 1,
                LineKind::Removed => stats.deletions += 1,
                LineKind::Context => {}
            }
        }
    }

    stats
}

/// The working directory, as three lists plus whatever is conflicted.
///
/// One traversal produces both halves: `HEAD` against the index — what a commit
/// would contain — and the index against the working tree, alongside a
/// directory walk for untracked files. gitoxide runs them in parallel and so
/// emits them interleaved, which is why each list is sorted at the end: the UI
/// needs a stable order, and "whichever thread finished first" is not one.
///
/// A file modified in the index *and* changed again on disk appears in both
/// `staged` and `unstaged`. That is not double-counting — those are two
/// different diffs, and the staging view offers a different action for each.
pub(crate) fn status(repo: &gix::Repository) -> Result<WorktreeStatus, GitError> {
    Ok(status_and_read_again(repo)?.0)
}

/// With how many files were read although nothing in them changed, because the index has
/// another time for them.
pub(crate) fn status_and_read_again(
    repo: &gix::Repository,
) -> Result<(WorktreeStatus, usize), GitError> {
    let platform = repo
        .status(gix::progress::Discard)
        .map_err(|e| GitError::gix("reading the working tree status", e))?
        // Whole untracked directories collapse to the directory, the way
        // `git status` reports them, rather than listing every file beneath an
        // unopened `target/`.
        .untracked_files(gix::status::UntrackedFiles::Collapsed)
        // Ignored folders have to collapse too, though nothing here lists them. A folder
        // that does not, because all that is in it is ignored, keeps every folder around
        // it from collapsing, and each file beside it becomes a row of its own.
        .dirwalk_options(|walk| walk.emit_ignored(Some(EmissionMode::CollapseDirectory)))
        .index(index_of(repo)?)
        // Rename detection on both halves. Without it a rename reads as a
        // delete plus an unrelated addition, and the diff for it is the whole
        // file twice over.
        .index_worktree_rewrites(Some(gix::diff::Rewrites::default()))
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Given(
            gix::diff::Rewrites::default(),
        ));

    let mut iter = platform
        .into_iter(std::iter::empty())
        .map_err(|e| GitError::gix("walking the working tree", e))?;

    let mut status = WorktreeStatus {
        state: repo_state(repo),
        ..WorktreeStatus::default()
    };

    for item in iter.by_ref() {
        let item = item.map_err(|e| GitError::gix("reading a status entry", e))?;

        match item {
            gix::status::Item::TreeIndex(change) => {
                status.staged.push(staged_change(&change));
            }
            gix::status::Item::IndexWorktree(item) => {
                worktree_item(item, &mut status);
            }
        }
    }

    let read_again = iter.into_outcome().map_or(0, |out| {
        let files = out.index_worktree.tracked_file_modification;
        files.entries_to_update
    });

    for path in moved_repositories(repo)? {
        status.nested.push(path.clone());
        status.unstaged.push(FileChange {
            path,
            status: ChangeStatus::Modified,
        });
    }

    status.staged.sort_by(|a, b| a.path.cmp(&b.path));
    status.unstaged.sort_by(|a, b| a.path.cmp(&b.path));
    // What a merge left of a file that one side deleted is on disk under a name
    // that only the conflict knows. It is that conflict, and not a new file.
    let conflicted = &status.conflicted;
    let is_new = |path: &PathBuf| !conflicted.iter().any(|conflict| conflict.path == *path);
    status.untracked.retain(is_new);
    keep_real_folders(repo, &mut status.untracked)?;
    status.untracked.sort();
    status.conflicted.sort_by(|a, b| a.path.cmp(&b.path));

    Ok((status, read_again))
}

/// Takes out the folders with nothing in them for Git: what is ignored, and empty folders
/// beside it. Because of the first gitoxide does not take such a folder for an empty one,
/// and lists it as new. Git does not, and staging it does nothing.
fn keep_real_folders(repo: &gix::Repository, new: &mut Vec<PathBuf>) -> Result<(), GitError> {
    let is_folder = |path: &Path| path.to_string_lossy().ends_with(std::path::is_separator);
    let Some(workdir) = repo.workdir() else {
        return Ok(());
    };
    if !new.iter().any(|path| is_folder(path)) {
        return Ok(());
    }
    let index = index_of(repo)?;
    let mut ignored = repo
        .excludes(&index, None, Default::default())
        .map_err(|e| GitError::gix("reading what is ignored", e))?;
    let mut holds_a_file = |folder: &Path| -> Result<bool, GitError> {
        let mut waiting = vec![folder.to_path_buf()];
        while let Some(folder) = waiting.pop() {
            // Gone since, or not to be read. The next look says what it is.
            let Ok(entries) = std::fs::read_dir(workdir.join(&folder)) else {
                return Ok(true);
            };
            for entry in entries {
                let entry = entry?;
                let path = folder.join(entry.file_name());
                let is_dir = entry.file_type()?.is_dir();
                let mode = match is_dir {
                    true => gix::index::entry::Mode::DIR,
                    false => gix::index::entry::Mode::FILE,
                };
                if ignored.at_path(&path, Some(mode))?.is_excluded() {
                    continue;
                }
                // A repository in there is one entry, whatever it holds.
                if !is_dir || entry.path().join(".git").exists() {
                    return Ok(true);
                }
                waiting.push(path);
            }
        }
        Ok(false)
    };
    let mut kept = Vec::with_capacity(new.len());
    for path in new.drain(..) {
        if !is_folder(&path) || holds_a_file(&path)? {
            kept.push(path);
        }
    }
    *new = kept;
    Ok(())
}

/// Repositories that are in the index without being in `.gitmodules`, as
/// `git add` leaves them, and are at another commit now. gitoxide only looks at
/// those that are declared.
fn moved_repositories(repo: &gix::Repository) -> Result<Vec<PathBuf>, GitError> {
    let Some(workdir) = repo.workdir() else {
        return Ok(Vec::new());
    };
    let index = index_of(repo)?;
    let mut entries = (index.entries().iter())
        .filter(|entry| entry.mode.is_submodule() && entry.stage_raw() == 0)
        .peekable();
    if entries.peek().is_none() {
        return Ok(Vec::new());
    }
    let declared: Vec<PathBuf> = match repo.submodules() {
        Ok(Some(all)) => all
            .filter_map(|one| Some(path_from(one.path().ok()?.as_ref())))
            .collect(),
        // Not readable is said where the submodules are listed.
        _ => Vec::new(),
    };
    let moved = entries.filter_map(|entry| {
        let path = path_from(entry.path(&index));
        if declared.contains(&path) {
            return None;
        }
        // Without one of its own there, this would find the repository around it.
        let inside = workdir.join(&path);
        inside.join(".git").exists().then_some(())?;
        let at = gix::open(inside).ok()?.head_id().ok()?.detach();
        (at != entry.id).then_some(path)
    });
    Ok(moved.collect())
}

/// A difference between `HEAD` and the index — what a commit would record.
fn staged_change(change: &gix::diff::index::Change) -> FileChange {
    use gix::diff::index::Change as C;

    let (path, status) = match change {
        C::Addition { location, .. } => (location.as_ref(), ChangeStatus::Added),
        C::Deletion { location, .. } => (location.as_ref(), ChangeStatus::Deleted),
        C::Modification {
            location,
            previous_entry_mode,
            entry_mode,
            ..
        } => {
            let same_kind = match (
                previous_entry_mode.to_tree_entry_mode(),
                entry_mode.to_tree_entry_mode(),
            ) {
                (Some(before), Some(after)) => path_kind(before) == path_kind(after),
                // An index entry with no tree equivalent is a sparse
                // placeholder; there is no type to have changed.
                _ => true,
            };
            let status = if same_kind {
                ChangeStatus::Modified
            } else {
                ChangeStatus::TypeChange
            };
            (location.as_ref(), status)
        }
        C::Rewrite {
            source_location,
            location,
            copy,
            ..
        } => {
            let from = path_from(source_location.as_ref());
            let status = if *copy {
                ChangeStatus::Copied { from }
            } else {
                ChangeStatus::Renamed { from }
            };
            (location.as_ref(), status)
        }
    };

    FileChange {
        path: path_from(path),
        status,
    }
}

/// A difference between the index and the working tree, or a file the index has
/// never heard of.
fn worktree_item(item: gix::status::index_worktree::Item, status: &mut WorktreeStatus) {
    use gix::status::index_worktree::Item as I;
    use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

    match item {
        I::Modification {
            rela_path,
            entry,
            status: entry_status,
            ..
        } => match entry_status {
            EntryStatus::Conflict { summary, .. } => status.conflicted.push(Conflict {
                path: path_from(rela_path.as_ref()),
                kind: conflict_kind(summary),
            }),
            EntryStatus::Change(Change::Removed) => status.unstaged.push(FileChange {
                path: path_from(rela_path.as_ref()),
                status: ChangeStatus::Deleted,
            }),
            EntryStatus::Change(Change::Type { .. }) => status.unstaged.push(FileChange {
                path: path_from(rela_path.as_ref()),
                status: ChangeStatus::TypeChange,
            }),
            EntryStatus::Change(Change::Modification { .. })
            | EntryStatus::Change(Change::SubmoduleModification(_)) => {
                if entry.mode.is_submodule() {
                    status.nested.push(path_from(rela_path.as_ref()));
                }
                status.unstaged.push(FileChange {
                    path: path_from(rela_path.as_ref()),
                    status: ChangeStatus::Modified,
                })
            }
            // `git add --intent-to-add` puts the name in the index and nothing of
            // the content, so this is still a new file that no `git add` has seen.
            EntryStatus::IntentToAdd => status.untracked.push(path_from(rela_path.as_ref())),
            // A cache hint, not a change at all.
            EntryStatus::NeedsUpdate(_) => {}
        },
        // Those that are ignored are only there for the others to collapse.
        I::DirectoryContents { entry, .. } => {
            if entry.status == gix::dir::entry::Status::Untracked {
                let path = path_from(entry.rela_path.as_ref());
                if entry.disk_kind == Some(gix::dir::entry::Kind::Repository) {
                    status.nested.push(path.clone());
                    status.untracked.push(path);
                } else if entry.disk_kind == Some(gix::dir::entry::Kind::Directory) {
                    // As Git writes it. The two are the same path to Rust and to Git,
                    // and only this one says that there is more than a file.
                    status.untracked.push(path.join(""));
                } else {
                    status.untracked.push(path);
                }
            }
        }
        I::Rewrite {
            source,
            dirwalk_entry,
            copy,
            ..
        } => {
            let from = path_from(source.rela_path());
            status.unstaged.push(FileChange {
                path: path_from(dirwalk_entry.rela_path.as_ref()),
                status: if copy {
                    ChangeStatus::Copied { from }
                } else {
                    ChangeStatus::Renamed { from }
                },
            });
        }
    }
}

fn conflict_kind(summary: gix::status::plumbing::index_as_worktree::Conflict) -> ConflictKind {
    use gix::status::plumbing::index_as_worktree::Conflict as C;

    match summary {
        C::BothModified => ConflictKind::BothModified,
        C::BothAdded => ConflictKind::BothAdded,
        C::BothDeleted => ConflictKind::BothDeleted,
        C::DeletedByUs => ConflictKind::DeletedByUs,
        C::DeletedByThem => ConflictKind::DeletedByThem,
        C::AddedByUs => ConflictKind::AddedByUs,
        C::AddedByThem => ConflictKind::AddedByThem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u8, parents: &[u8], time: i64) -> WalkEntry {
        let hex = |b: u8| format!("{b:02x}").repeat(20);
        WalkEntry {
            id: ObjectId::from_hex(&hex(id)).unwrap(),
            parents: parents
                .iter()
                .map(|p| ObjectId::from_hex(&hex(*p)).unwrap())
                .collect(),
            time,
        }
    }

    fn ids(entries: &[WalkEntry]) -> Vec<String> {
        entries.iter().map(|e| e.id.short(2)).collect()
    }

    #[test]
    fn a_commit_always_precedes_its_parents() {
        // 3 → 2 → 1, but 2's timestamp lies and predates 1's, the way a
        // rebased or clock-skewed commit does.
        let entries = vec![entry(3, &[2], 300), entry(1, &[], 200), entry(2, &[1], 100)];

        let ordered = topological_order(entries);
        assert_eq!(ids(&ordered), vec!["03", "02", "01"]);
    }

    #[test]
    fn date_breaks_ties_between_independent_branches() {
        // Two tips over a shared root: the newer tip comes first.
        let entries = vec![entry(1, &[3], 100), entry(2, &[3], 500), entry(3, &[], 50)];

        let ordered = topological_order(entries);
        assert_eq!(ids(&ordered), vec!["02", "01", "03"]);
    }

    #[test]
    fn ordering_is_deterministic_when_time_and_topology_both_tie() {
        let entries = vec![entry(1, &[], 100), entry(2, &[], 100), entry(3, &[], 100)];

        let first = ids(&topological_order(entries.clone()));
        let second = ids(&topological_order(entries));
        assert_eq!(first, second);
    }

    #[test]
    fn a_merge_is_emitted_before_both_of_its_parents() {
        let entries = vec![
            entry(4, &[2, 3], 400),
            entry(2, &[1], 300),
            entry(3, &[1], 350),
            entry(1, &[], 100),
        ];

        let ordered = ids(&topological_order(entries));
        let pos = |s: &str| ordered.iter().position(|o| o == s).unwrap();

        assert!(pos("04") < pos("02"));
        assert!(pos("04") < pos("03"));
        assert!(pos("02") < pos("01"));
        assert!(pos("03") < pos("01"));
    }

    #[test]
    fn every_commit_survives_the_reordering() {
        let entries = vec![
            entry(1, &[2], 100),
            entry(2, &[3], 90),
            entry(3, &[], 80),
            entry(9, &[], 70),
        ];

        let ordered = topological_order(entries);
        assert_eq!(ordered.len(), 4, "an orphan tip must not be dropped");
    }
}
