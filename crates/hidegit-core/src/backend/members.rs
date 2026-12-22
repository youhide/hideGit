//! Repositories in the folders of another one. See ADR-0016.
//!
//! None of them was opened by anybody, so nothing here runs a program that one of them
//! names. The one read that would is that of the working tree, and it goes through a
//! handle of its own: see [`Trust`].

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::gix_read;
use crate::error::GitError;
use crate::model::{Head, MemberSummary, ObjectId, Workspace};

/// What the configuration of the repository itself is believed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trust {
    /// Everything, for what runs no program, such as references.
    Settings,
    /// Nothing that matters. A status read runs the filters of a file whose time
    /// changed, and then only those of the user's own configuration do. gitoxide does
    /// not tell a filter from a remote here, so this one does not know the upstream.
    Nothing,
}

/// How many levels of folders are looked at.
const DEPTH: usize = 2;

/// Folders that are looked into by nobody: they are large, and what is in them was
/// put there by a tool.
const SKIPPED: [&str; 3] = [".git", "node_modules", "target"];

/// The workspace that `path` is in, whether it is the repository around the others or
/// one of them.
///
/// The way up goes only to the repositories in `known`: a home folder that is one
/// should not make a workspace of all that is below it.
pub fn workspace_of(path: &Path, known: &[PathBuf]) -> Result<Option<Workspace>, GitError> {
    let members = members(path)?;
    if !members.is_empty() {
        let root = path.to_path_buf();
        return Ok(Some(Workspace { root, members }));
    }
    for above in path.ancestors().skip(1).take(DEPTH) {
        if !known.iter().any(|known| known == above) || !gix_read::is_repository(above) {
            continue;
        }
        let members = self::members(above)?;
        if members.iter().any(|member| member == path) {
            let root = above.to_path_buf();
            return Ok(Some(Workspace { root, members }));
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
    Ok(MemberSummary {
        head,
        state: status.state,
        changes: status.change_count(),
        has_remote: !repo.remote_names().is_empty(),
        upstream,
        divergence,
        fetched: fetched
            .and_then(|file| file.modified().ok())
            .map(Into::into),
    })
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

/// Opens the repository at `path`, and not one above it, for reading and nothing else.
fn open(path: &Path, trust: Trust) -> Result<gix::Repository, GitError> {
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
