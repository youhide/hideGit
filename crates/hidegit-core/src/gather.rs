//! Making a workspace: the repository around the others, and each of them in its place.
//!
//! Not on [`crate::GitBackend`], for the reason cloning is not: most of this happens
//! before there is a repository to ask. What is written is what somebody asked for in a
//! dialog, and nothing that is there already is written over.

use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use gix::validate::path::component;

use crate::backend::{self, HybridBackend};
use crate::error::GitError;
use crate::model::MemberSummary;
use crate::ops::{CancelToken, ProgressSink};
use crate::process::GitCommand;

/// Where in a workspace a member is: one or two plain names of folders.
///
/// What a list says comes from a repository that anybody may have written, so there is
/// no other way to make one than [`Self::new`], and none that leads out of the
/// workspace or into a `.git`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place(String);

impl Place {
    /// From `api` or `site/docs`, on every system with `/`.
    pub fn new(said: &str) -> Result<Self, GitError> {
        let bad = || GitError::BadPlace(said.to_owned());
        let parts: Vec<&str> = said.split('/').collect();
        if parts.len() > backend::DEPTH {
            return Err(bad());
        }
        for part in &parts {
            // On all systems what is not possible on one of them. A list is shared.
            component((*part).into(), None, component::Options::default()).map_err(|_| bad())?;
            // Nobody would look for it there.
            if backend::is_skipped(part) {
                return Err(bad());
            }
        }
        Ok(Self(said.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// In the workspace around `root`.
    pub fn below(&self, root: &Path) -> PathBuf {
        self.0
            .split('/')
            .fold(root.to_path_buf(), |at, part| at.join(part))
    }

    /// The same, once it is sure that something can be put there: nothing is, and no
    /// link on the way leads somewhere else.
    fn free(&self, root: &Path) -> Result<PathBuf, GitError> {
        let path = self.below(root);
        let mut at = root.to_path_buf();
        for part in self.0.split('/') {
            at.push(part);
            match fs::symlink_metadata(&at) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
                Err(error) => return Err(error.into()),
                // In another repository nobody would look for it.
                Ok(about) if about.is_dir() && !at.join(".git").exists() => {}
                Ok(_) => return Err(GitError::InTheWay(at)),
            }
        }
        // It is there. An empty folder is nothing, and Git would say the same.
        match fs::remove_dir(&path) {
            Ok(()) => Ok(path),
            Err(_) => Err(GitError::InTheWay(path)),
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Makes the repository around the others at `root`, with a line in its `.gitignore`
/// for each of `places`, and `readme` for whoever finds it. Nothing is committed.
pub fn make_workspace(root: &Path, places: &[Place], readme: &str) -> Result<(), GitError> {
    match fs::read_dir(root) {
        Ok(mut inside) => {
            if inside.next().is_some() {
                return Err(GitError::InTheWay(root.to_path_buf()));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir_all(root)?,
        Err(_) => return Err(GitError::InTheWay(root.to_path_buf())),
    }
    GitCommand::new("init")
        .arg("--quiet")
        .operands([root.as_os_str()])
        .run()?;
    let lines: String = places.iter().map(|place| line_for(place) + "\n").collect();
    fs::write(root.join(IGNORE), lines)?;
    fs::write(root.join("README.md"), readme)?;
    Ok(())
}

const IGNORE: &str = ".gitignore";

/// What ignores the folder at `place` and nothing else.
fn line_for(place: &Place) -> String {
    let mut line = String::from("/");
    for letter in place.as_str().chars() {
        // The others that mean something there are in no `Place`.
        if letter == '[' {
            line.push('\\');
        }
        line.push(letter);
    }
    line + "/"
}

/// Has the repository at `root` ignore the member at `place`. Says whether a line was
/// written, which it is not where the rules that are there cover it.
///
/// The line is added at the end. Everything else in the file stays as it is.
pub fn ignore(root: &Path, place: &Place) -> Result<bool, GitError> {
    if backend::is_ignored(root, Path::new(place.as_str()), true)? {
        return Ok(false);
    }
    add_rule(root, &line_for(place))?;
    Ok(true)
}

/// Lets the file `name` of the repository at `root` be committed, if a rule there
/// ignores it.
pub(crate) fn unignore(root: &Path, name: &str) -> Result<(), GitError> {
    if backend::is_ignored(root, Path::new(name), false)? {
        add_rule(root, &format!("!/{name}"))?;
    }
    Ok(())
}

/// Adds a line at the end of `.gitignore`. The last rule that fits a path wins.
fn add_rule(root: &Path, rule: &str) -> Result<(), GitError> {
    let path = root.join(IGNORE);
    let before = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
        // Git does not follow a link there either.
        Ok(about) if !about.is_file() => return Err(GitError::InTheWay(path)),
        Ok(_) => fs::read(&path)?,
    };
    let end = match before.windows(2).any(|two| two == b"\r\n") {
        true => "\r\n",
        false => "\n",
    };
    let mut line = String::new();
    if !before.is_empty() && !before.ends_with(b"\n") {
        line.push_str(end);
    }
    line.push_str(rule);
    line.push_str(end);
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?;
    file.write_all(line.as_bytes())?;
    Ok(())
}

/// Clones `url` to `place`, which the workspace ignores from then on.
pub fn clone_member(
    root: &Path,
    place: &Place,
    url: &str,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    let from = crate::clone::From {
        url,
        branch: None,
        is_typed: true,
    };
    bring(root, place, &from, progress, cancel)
}

/// The same, from wherever the address is.
pub(crate) fn bring(
    root: &Path,
    place: &Place,
    from: &crate::clone::From<'_>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    if cancel.is_cancelled() {
        return Err(GitError::Cancelled { stale_lock: None });
    }
    let path = place.free(root)?;
    // First, so that the workspace never shows it as something to commit.
    ignore(root, place)?;
    crate::clone::clone_into(from, &path, progress, cancel)?;
    Ok(())
}

/// Why a repository on this machine stays where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmovable {
    /// Other checkouts of it know it by its path.
    HasWorktrees,
    /// It is a checkout of another one, or a submodule.
    IsPartOfAnother,
    /// The workspace is in it, or it is in the workspace.
    Around,
    /// Moving there would be copying it and deleting the original.
    OnAnotherDisk,
}

/// What is known of a repository on this machine that is to be in a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDisk {
    /// Its folder, without the links on the way there.
    pub path: PathBuf,
    /// What stays behind when it is cloned instead of moved.
    pub summary: MemberSummary,
    /// Where it comes from, to clone it from there.
    pub url: Option<String>,
    pub unmovable: Option<Unmovable>,
}

/// Looks at the repository at `path`, without opening it for anything else.
pub fn look(path: &Path) -> Result<OnDisk, GitError> {
    let path = plain(&path.canonicalize()?);
    let summary = backend::summary(&path)?;
    let git = path.join(".git");
    let unmovable = if !git.is_dir() {
        Some(Unmovable::IsPartOfAnother)
    } else if fs::read_dir(git.join("worktrees")).is_ok_and(|mut all| all.next().is_some()) {
        Some(Unmovable::HasWorktrees)
    } else {
        None
    };
    Ok(OnDisk {
        url: backend::origin(&path)?,
        summary,
        unmovable,
        path,
    })
}

/// Without the `\\?\` that Windows puts before it, which Git does not take.
fn plain(path: &Path) -> PathBuf {
    let said = path.to_string_lossy();
    match said.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Moves the repository at `from` to `place`. All of it goes along: what is not
/// committed, the stash, its settings.
///
/// It is one step for the file system, so it is either here or there.
pub fn move_member(root: &Path, place: &Place, from: &Path) -> Result<(), GitError> {
    let stays = |why| GitError::Unmovable(from.to_path_buf(), why);
    let about = look(from)?;
    if let Some(why) = about.unmovable {
        return Err(stays(why));
    }
    let around = plain(&root.canonicalize()?);
    if around.starts_with(&about.path) || about.path.starts_with(&around) {
        return Err(stays(Unmovable::Around));
    }
    let to = place.free(root)?;
    ignore(root, place)?;
    if let Some(above) = to.parent() {
        fs::create_dir_all(above)?;
    }
    fs::rename(&about.path, &to).map_err(|error| match error.kind() {
        io::ErrorKind::CrossesDevices => stays(Unmovable::OnAnotherDisk),
        _ => error.into(),
    })?;
    // What it was opened as is gone, and this says whether it is one here.
    <HybridBackend as crate::GitBackend>::open(&to).map(|_| ())
}
