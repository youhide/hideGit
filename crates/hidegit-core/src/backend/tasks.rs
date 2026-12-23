//! One task in several repositories: a branch, commits and pushes in each by itself. See
//! ADR-0018.
//!
//! Each of these does one repository, says what came of it, and touches no other.

use std::path::Path;

use super::members::{Trust, begin, look_over, open};
use super::{GitBackend as _, HybridBackend, gix_read};
use crate::error::GitError;
use crate::model::{Head, ObjectId, Refs, Remote, RepoState, both_names};
use crate::ops::{CancelToken, CheckoutTarget, CommitOpts, Done, ForceMode, Incoming, LeftAlone};
use crate::ops::{ProgressSink, PushSpec, StartPoint, ToCommit};

/// The names that the branch others are merged into goes by, the likeliest first.
const TRUNKS: [&str; 4] = ["main", "master", "trunk", "develop"];

/// The branch that others are merged into: what the remote says, or by its name.
pub(super) fn trunk(repo: &gix::Repository) -> Option<String> {
    let remote = home(repo);
    let head = format!("refs/remotes/{remote}/HEAD");
    let said = repo.try_find_reference(head.as_str()).ok().flatten();
    let said = said.and_then(|head| {
        let full = head.target().try_name()?.as_bstr().to_string();
        let name = full.strip_prefix(&format!("refs/remotes/{remote}/"))?;
        Some(name.to_owned())
    });
    let is_there = |full: String| matches!(repo.try_find_reference(full.as_str()), Ok(Some(_)));
    let named = |folder: String| {
        let mut names = TRUNKS.iter();
        let found = names.find(|name| is_there(format!("{folder}/{name}")));
        found.map(|name| (*name).to_owned())
    };
    said.or_else(|| named(format!("refs/remotes/{remote}")))
        .or_else(|| named("refs/heads".to_owned()))
}

/// The remote that a new branch goes to: `origin`, or the first there is.
fn home(repo: &gix::Repository) -> String {
    let names = repo.remote_names();
    let origin = names.iter().find(|name| **name == "origin");
    let name = origin.or_else(|| names.iter().next());
    name.map_or_else(|| "origin".to_owned(), ToString::to_string)
}

/// The remote that a push of a task's `branch` goes to, and whether the branch follows
/// itself there.
///
/// What is set for pushing comes first, which is how a fork is set up. Then the remote
/// where it follows a branch of its own name: one that was made from `origin/main` can
/// follow that, and it is not where it goes.
fn goes_to(repo: &gix::Repository, refs: &Refs, branch: &str) -> (String, bool) {
    let here = refs.locals.iter().find(|one| one.name.short == branch);
    let follows = |remote: &str| {
        let own = there(remote, branch);
        here.is_some_and(|here| here.upstream.as_deref() == Some(own.as_str()))
    };
    let remote = here
        .and_then(|here| here.push.remote.clone())
        .or_else(|| gix_read::followed_remote(repo, branch).filter(|remote| follows(remote)))
        .unwrap_or_else(|| home(repo));
    let is_followed = follows(&remote);
    (remote, is_followed)
}

/// `branch` of `remote`, as it was last seen from here.
fn there(remote: &str, branch: &str) -> String {
    format!("refs/remotes/{remote}/{branch}")
}

/// What a branch can start from in a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bases {
    /// The branch others are merged into, as it was last fetched, such as
    /// `origin/main`.
    pub usual: Option<String>,
    pub locals: Vec<String>,
    /// With the name of the remote before them.
    pub remotes: Vec<String>,
}

impl Bases {
    /// Whether there is a branch called `name`, here or on a remote.
    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// `name` itself, or `origin/name`.
    fn find(&self, name: &str) -> Option<&str> {
        let below = |branch: &&String| {
            let inside = branch.split_once('/');
            inside.is_some_and(|(_, inside)| inside == name)
        };
        let here = self.locals.iter().find(|branch| *branch == name);
        here.or_else(|| self.remotes.iter().find(below))
            .map(String::as_str)
    }
}

/// Reads what a branch of the repository at `path` can start from.
pub fn bases(path: &Path) -> Result<Bases, GitError> {
    let repo = open(path, Trust::Settings)?;
    let refs = gix_read::refs(&repo)?;
    let names = |of: &[crate::model::Branch]| -> Vec<String> {
        let names = of.iter().map(|branch| branch.name.short.clone());
        names.filter(|name| !name.ends_with("/HEAD")).collect()
    };
    let (locals, remotes) = (names(&refs.locals), names(&refs.remotes));
    let usual = trunk(&repo).and_then(|trunk| {
        let fetched = format!("{}/{trunk}", home(&repo));
        let is_there = |name: &String| remotes.contains(name) || locals.contains(name);
        [fetched, trunk].into_iter().find(is_there)
    });
    Ok(Bases {
        usual,
        locals,
        remotes,
    })
}

/// Checks out the branch of a task in the repository at `path`: the one that is there, or
/// a new one from `base`.
///
/// What is not committed goes along, as `git switch` has it. If it cannot, Git says so and
/// nothing changes.
pub fn begin_one(
    path: &Path,
    branch: &str,
    base: Option<&str>,
    cancel: &CancelToken,
) -> Result<Done, GitError> {
    begin(cancel)?;
    let left = |why| Ok(Done::Left(why));
    let (now, _) = look_over(path)?;
    if now.state != RepoState::Clean {
        return left(LeftAlone::InProgress(now.state));
    }
    if is_on(&now.head, branch) {
        return Ok(Done::Branched { is_new: false });
    }
    let known = bases(path)?;
    let target = match (known.find(branch), base) {
        (Some(here), _) if here == branch => CheckoutTarget::Branch(branch.to_owned()),
        (Some(remote), _) => CheckoutTarget::TrackRemote {
            remote_ref: remote.to_owned(),
            local: branch.to_owned(),
        },
        (None, Some(base)) => CheckoutTarget::NewBranch {
            name: branch.to_owned(),
            // From the commit, because a branch that is made from one of a remote
            // follows it, and this is not where it goes.
            from: tip(path, base)?.map_or(StartPoint::Ref(base.to_owned()), StartPoint::Commit),
        },
        (None, None) => return left(LeftAlone::NoBranch),
    };
    let is_new = matches!(target, CheckoutTarget::NewBranch { .. });
    let repo = HybridBackend::open(path)?;
    let lost = repo.overwrites(&Incoming::Checkout(target.clone()))?;
    if !lost.is_empty() {
        return left(LeftAlone::WouldOverwrite(lost));
    }
    begin(cancel)?;
    repo.checkout(&target)?;
    Ok(Done::Branched { is_new })
}

/// Where the branch `name` of the repository at `path` is, with a remote before it or not.
fn tip(path: &Path, name: &str) -> Result<Option<ObjectId>, GitError> {
    let refs = gix_read::refs(&open(path, Trust::Settings)?)?;
    let mut all = refs.remotes.iter().chain(&refs.locals);
    let found = all.find(|branch| branch.name.short == name);
    Ok(found.map(|branch| branch.target))
}

fn is_on(head: &Head, branch: &str) -> bool {
    matches!(head, Head::Branch { name, .. } | Head::Unborn { name } if name.short == branch)
}

/// Commits `what` in the repository at `path`, if that is still what there is.
pub fn commit_one(
    path: &Path,
    branch: &str,
    what: &ToCommit,
    message: &str,
    opts: CommitOpts,
    cancel: &CancelToken,
) -> Result<Done, GitError> {
    begin(cancel)?;
    let left = |why| Ok(Done::Left(why));
    let (now, status) = look_over(path)?;
    if now.state != RepoState::Clean {
        return left(LeftAlone::InProgress(now.state));
    }
    if !is_on(&now.head, branch) {
        return left(LeftAlone::OtherBranch);
    }
    match ToCommit::of(&status) {
        None => return left(LeftAlone::NothingToCommit),
        Some(found) if !what.is_of(&found) => return left(LeftAlone::NotAsShown),
        Some(_) => {}
    }
    let repo = HybridBackend::open(path)?;
    if what.is_staged {
        return repo.create_commit(message, opts).map(Done::Committed);
    }
    let paths = both_names(&what.paths, &status.unstaged);
    let paths: Vec<&Path> = paths.iter().map(AsRef::as_ref).collect();
    let is_whole = |path: &&Path| !what.parts.iter().any(|part| part.file == *path);
    let whole: Vec<&Path> = paths.iter().copied().filter(is_whole).collect();
    // Nothing was staged before, so nothing is after a commit that was refused.
    let made = repo
        .stage(&whole)
        .and_then(|()| {
            what.parts
                .iter()
                .try_for_each(|part| repo.stage_patch(part))
        })
        .and_then(|()| repo.create_commit(message, opts));
    if made.is_err()
        && let Err(error) = repo.unstage(&paths)
    {
        tracing::warn!(%error, "what was staged for the commit stays so");
    }
    made.map(Done::Committed)
}

/// Pushes the branch of a task from the repository at `path`, under its own name.
pub fn push_one(
    path: &Path,
    branch: &str,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<Done, GitError> {
    begin(cancel)?;
    let left = |why| Ok(Done::Left(why));
    let (now, _) = look_over(path)?;
    if !now.has_remote {
        return left(LeftAlone::NoRemote);
    }
    if !matches!(&now.head, Head::Branch { name, .. } if name.short == branch) {
        return left(LeftAlone::OtherBranch);
    }
    let handle = open(path, Trust::Settings)?;
    let refs = gix_read::refs(&handle)?;
    let (remote, is_followed) = goes_to(&handle, &refs, branch);
    match now.divergence.filter(|_| is_followed) {
        Some(apart) if apart.ahead == 0 => return Ok(Done::UpToDate),
        Some(apart) if apart.behind > 0 => return left(LeftAlone::Diverged(apart)),
        _ => {}
    }
    let spec = PushSpec {
        refspec: format!("refs/heads/{branch}:refs/heads/{branch}"),
        force: ForceMode::None,
        set_upstream: !is_followed || now.divergence.is_none(),
    };
    HybridBackend::open(path)?.push(&remote, &spec, progress, cancel)?;
    Ok(Done::Pushed)
}

/// What a pull request from the branch of a task needs to be known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Published {
    pub remotes: Vec<Remote>,
    /// The one of them that a push of it goes to.
    pub to: Option<Remote>,
    /// Whether that one has the branch, as far as is known here. Another that has one of
    /// the same name does not count: it can be anybody's.
    pub is_there: bool,
    /// How many commits it does not have.
    pub ahead: usize,
    /// The branch it would be merged into.
    pub into: Option<String>,
}

/// Reads whether the branch of a task was pushed from the repository at `path`, and where.
pub fn published(path: &Path, branch: &str) -> Result<Published, GitError> {
    let repo = open(path, Trust::Settings)?;
    let refs = gix_read::refs(&repo)?;
    let here = refs.locals.iter().find(|one| one.name.short == branch);
    let (to, _) = goes_to(&repo, &refs, branch);
    let own = there(&to, branch);
    let there = refs.remotes.iter().find(|one| one.name.full == own);
    let apart = here.zip(there);
    let apart = apart.map(|(here, there)| gix_read::apart(&repo, here.target, there.target));
    let remotes = gix_read::remotes(&repo)?;
    Ok(Published {
        to: remotes.iter().find(|remote| remote.name == to).cloned(),
        remotes,
        is_there: there.is_some(),
        ahead: apart.transpose()?.map_or(0, |apart| apart.ahead),
        into: trunk(&repo),
    })
}
