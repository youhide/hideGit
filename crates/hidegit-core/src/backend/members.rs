//! Repositories in the folders of another one. See ADR-0016.
//!
//! None of them was opened by anybody, so looking for them and summing them up runs no
//! program that one of them names. The one read that would is that of the working tree,
//! and it goes through a handle of its own: see [`Trust`].
//!
//! [`fetch_one`] and [`pull_one`] are different. Somebody asked for them, and they are
//! `git`, with the hooks and the helpers that it has there.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::tasks::trunk;
use super::{GitBackend as _, HybridBackend, gix_read};
use crate::error::GitError;
use crate::listed;
use crate::model::{Head, MemberSummary, ObjectId, RepoState, Workspace, WorktreeStatus};
use crate::ops::{CancelToken, Done, FastForward, FetchOpts, Incoming, LeftAlone};
use crate::ops::{MergeOpts, MergeOutcome, ProgressSink};

/// What the configuration of the repository itself is believed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trust {
    /// Everything, for what runs no program, such as references.
    Settings,
    /// Nothing that matters. A status read runs the filters of a file whose time
    /// changed, and then only those of the user's own configuration do. gitoxide does
    /// not tell a filter from a remote here, so this one does not know the upstream.
    Nothing,
}

/// How many levels of folders are looked at.
pub(crate) const DEPTH: usize = 2;

/// Folders that are looked into by nobody: they are large, and what is in them was
/// put there by a tool.
const SKIPPED: [&str; 3] = [".git", "node_modules", "target"];

/// Whether nobody looks into folders of this name.
pub(crate) fn is_skipped(name: &str) -> bool {
    SKIPPED
        .iter()
        .any(|skipped| name.eq_ignore_ascii_case(skipped))
}

/// Whether the repository at `root` ignores the folder or the file at `path` in it.
pub(crate) fn is_ignored(root: &Path, path: &Path, is_folder: bool) -> Result<bool, GitError> {
    let repo = open(root, Trust::Settings)?;
    let index = gix_read::index_of(&repo)?;
    let mut ignored = repo
        .excludes(&index, None, Default::default())
        .map_err(|e| GitError::gix("reading what is ignored", e))?;
    let mode = match is_folder {
        true => gix::index::entry::Mode::DIR,
        false => gix::index::entry::Mode::FILE,
    };
    Ok(ignored.at_path(path, Some(mode))?.is_excluded())
}

/// Where the repository at `path` is cloned from: its `origin`, or its only remote.
pub(crate) fn origin(path: &Path) -> Result<Option<String>, GitError> {
    let repo = open(path, Trust::Settings)?;
    let names = repo.remote_names();
    let named = names.iter().find(|name| **name == "origin");
    let only = names.iter().next().filter(|_| names.len() == 1);
    let Some(name) = named.or(only) else {
        return Ok(None);
    };
    // As it is written, and not as `url.<base>.insteadOf` has it: that is a setting of
    // this machine, and can have a token in it.
    let url = repo.config_snapshot().string(&format!("remote.{name}.url"));
    let url = url.map(|url| url.to_string());
    // A path from there leads elsewhere from here.
    Ok(url.filter(|url| url.contains(':') || Path::new(url).is_absolute()))
}

/// The workspace that `path` is in, whether it is the repository around the others or
/// one of them.
///
/// The way up goes only to the repositories in `known`: a home folder that is one
/// should not make a workspace of all that is below it.
pub fn workspace_of(path: &Path, known: &[PathBuf]) -> Result<Option<Workspace>, GitError> {
    let members = members(path)?;
    let list = listed::read(path);
    // What was cloned a moment ago has only the list.
    if !members.is_empty() || !list.is_empty() {
        let root = path.to_path_buf();
        return Ok(Some(Workspace {
            root,
            members,
            list,
        }));
    }
    for above in path.ancestors().skip(1).take(DEPTH) {
        if !known.iter().any(|known| known == above) || !gix_read::is_repository(above) {
            continue;
        }
        let members = self::members(above)?;
        if members.iter().any(|member| member == path) {
            let root = above.to_path_buf();
            let list = listed::read(above);
            return Ok(Some(Workspace {
                root,
                members,
                list,
            }));
        }
    }
    Ok(None)
}

/// The repositories in the folders of the one at `root`, by path.
///
/// Git records nothing of them, and mostly ignores them, so the folders are looked at.
/// One in the index is a submodule, however it got there.
pub fn members(root: &Path) -> Result<Vec<PathBuf>, GitError> {
    let mut found = Vec::new();
    look_into(root, DEPTH, &mut found);
    if found.is_empty() {
        return Ok(found);
    }
    let recorded = recorded(root)?;
    found.retain(|member| !recorded.contains(member));
    found.sort();
    Ok(found)
}

fn look_into(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    // One that cannot be read has nothing to show, and is no reason to stop.
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        // Not true of a link, whatever it leads to.
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !is_folder || SKIPPED.iter().any(|name| entry.file_name() == *name) {
            continue;
        }
        let path = entry.path();
        match fs::symlink_metadata(path.join(".git")) {
            Ok(git) if git.is_dir() => found.push(path),
            // A worktree, or a submodule.
            Ok(_) => {}
            Err(_) if depth > 1 => look_into(&path, depth - 1, found),
            Err(_) => {}
        }
    }
}

/// The folders that the index of the repository at `root` has as commits.
fn recorded(root: &Path) -> Result<HashSet<PathBuf>, GitError> {
    let repo = open(root, Trust::Settings)?;
    let index = gix_read::index_of(&repo)?;
    let links = index.entries().iter();
    let links = links.filter(|entry| entry.mode.is_submodule());
    Ok(links
        .map(|entry| root.join(gix_read::path_from(entry.path(&index))))
        .collect())
}

/// Sums up the repository at `path`, without opening it for anything else.
pub fn summary(path: &Path) -> Result<MemberSummary, GitError> {
    look_over(path).map(|(summary, _)| summary)
}

/// The same, with the files that it counts.
pub fn look_over(path: &Path) -> Result<(MemberSummary, WorktreeStatus), GitError> {
    let repo = open(path, Trust::Settings)?;
    let head = gix_read::head(&repo)?;
    let (upstream, divergence) = match &head {
        Head::Branch { name, target } => tracked(&repo, &name.full, *target)?,
        Head::Unborn { .. } | Head::Detached { .. } => (None, None),
    };
    let status = gix_read::status(&open(path, Trust::Nothing)?)?;
    // A fetch that failed leaves it empty, and says nothing of the one before.
    let fetched = fs::metadata(repo.git_dir().join("FETCH_HEAD"));
    let fetched = fetched.ok().filter(|file| file.len() > 0);
    let summary = MemberSummary {
        head,
        state: status.state,
        changes: status.change_count(),
        has_remote: !repo.remote_names().is_empty(),
        upstream,
        divergence,
        fetched: fetched
            .and_then(|file| file.modified().ok())
            .map(Into::into),
        trunk: trunk(&repo),
    };
    Ok((summary, status))
}

/// What a branch follows, by its short name, and how far it is from it. There is no
/// distance to a branch that is gone.
fn tracked(
    repo: &gix::Repository,
    branch: &str,
    at: ObjectId,
) -> Result<(Option<String>, Option<crate::model::Divergence>), GitError> {
    let Ok(name) = gix::refs::FullName::try_from(branch) else {
        return Ok((None, None));
    };
    let upstream =
        repo.branch_remote_tracking_ref_name(name.as_ref(), gix::remote::Direction::Fetch);
    let Some(Ok(upstream)) = upstream else {
        return Ok((None, None));
    };
    let short = upstream.shorten().to_string();
    let target = repo.try_find_reference(upstream.as_ref()).ok().flatten();
    let target =
        target.and_then(|mut found| found.peel_to_id().ok().map(|id| gix_read::to_id(&id)));
    let apart = target.map(|target| gix_read::apart(repo, at, target));
    Ok((Some(short), apart.transpose()?))
}

/// Fetches from all remotes of the repository at `path`.
pub fn fetch_one(
    path: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<Done, GitError> {
    begin(cancel)?;
    if !summary(path)?.has_remote {
        return Ok(Done::Left(LeftAlone::NoRemote));
    }
    let opts = FetchOpts {
        prune: true,
        tags: false,
        all_remotes: true,
    };
    HybridBackend::open(path)?.fetch("", &opts, progress, cancel)?;
    Ok(Done::Fetched)
}

/// Moves the branch checked out at `path` to its upstream, if there is nothing to it.
///
/// Only forwards, whatever `pull.rebase` or `pull.ff` say: they are about a pull that
/// somebody looks at. What is not simple is left as it was, with the reason.
pub fn pull_one(
    path: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<Done, GitError> {
    begin(cancel)?;
    let left = |why| Ok(Done::Left(why));
    let before = summary(path)?;
    if !before.has_remote {
        return left(LeftAlone::NoRemote);
    }
    // First, and for any of them: one that is left alone should still say how far
    // behind it is. With pruning, so that an upstream that was deleted is seen to be.
    let repo = HybridBackend::open(path)?;
    let remote = gix_read::upstream_remote(&open(path, Trust::Settings)?);
    let opts = FetchOpts {
        prune: true,
        tags: false,
        all_remotes: before.upstream.is_none(),
    };
    repo.fetch(&remote, &opts, progress, cancel)?;

    let now = summary(path)?;
    if now.state != RepoState::Clean {
        return left(LeftAlone::InProgress(now.state));
    }
    if !matches!(now.head, Head::Branch { .. }) {
        return left(LeftAlone::NoBranch);
    }
    let Some(upstream) = now.upstream else {
        return left(LeftAlone::NoUpstream);
    };
    let Some(apart) = now.divergence else {
        return left(LeftAlone::UpstreamGone);
    };
    // Whatever else there is to say of it, there is nothing to pull.
    if apart.behind == 0 {
        return Ok(Done::UpToDate);
    }
    if now.changes > 0 {
        return left(LeftAlone::Changed(now.changes));
    }
    if apart.ahead > 0 {
        return left(LeftAlone::Diverged(apart));
    }
    let upstream = format!("refs/remotes/{upstream}");
    let lost = repo.overwrites(&Incoming::Merge(upstream.clone()))?;
    if !lost.is_empty() {
        return left(LeftAlone::WouldOverwrite(lost));
    }
    begin(cancel)?;
    let forward = MergeOpts {
        fast_forward: FastForward::Only,
        ..MergeOpts::default()
    };
    Ok(match repo.merge(&upstream, &forward)? {
        MergeOutcome::UpToDate => Done::UpToDate,
        _ => Done::Pulled(apart.behind),
    })
}

/// One that waits for its turn does not begin once somebody has cancelled.
pub(super) fn begin(cancel: &CancelToken) -> Result<(), GitError> {
    match cancel.is_cancelled() {
        true => Err(GitError::Cancelled { stale_lock: None }),
        false => Ok(()),
    }
}

/// Opens the repository at `path`, and not one above it, for reading and nothing else.
pub(super) fn open(path: &Path, trust: Trust) -> Result<gix::Repository, GitError> {
    fn is_the_users(section: &gix::config::file::Metadata) -> bool {
        section.source.kind() != gix::config::source::Kind::Repository
    }
    // Unless `safe.directory` has it.
    let options = gix::open::Options::default().bail_if_untrusted(true);
    let options = match trust {
        Trust::Settings => options,
        Trust::Nothing => options.filter_config_section(is_the_users),
    };
    let repo = gix::open_opts(path, options).map_err(|error| match error {
        gix::open::Error::UnsafeGitDir { .. } => GitError::NotOwned(path.to_path_buf()),
        gix::open::Error::NotARepository { .. } => GitError::NotARepository(path.to_path_buf()),
        error => GitError::gix("opening the repository", error),
    })?;
    // `core.worktree` can name any folder, and reading that one was not asked for.
    let is_here = |files: &Path| match (files.canonicalize(), path.canonicalize()) {
        (Ok(files), Ok(path)) => files == path,
        _ => false,
    };
    if repo.workdir().is_some_and(|files| !is_here(files)) {
        return Err(GitError::FilesElsewhere(path.to_path_buf()));
    }
    Ok(repo)
}
