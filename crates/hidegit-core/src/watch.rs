//! Watching a repository for changes made outside hideGit.
//!
//! The raw watcher lives here rather than in `hidegit-app` because it is
//! repository knowledge — which paths matter and which are noise — and this
//! crate is where that belongs. It deliberately stops at "something changed":
//! turning that into a message needs to know what a message is, which this crate
//! does not, so `hidegit-app` wraps it.
//!
//! Two things make this harder than watching a directory.
//!
//! **`.git` is mostly noise.** Every `git` command rewrites lock files, object
//! files and logs; forwarding those would refresh the UI hundreds of times
//! during a single fetch. Only the handful of paths that describe *state* are
//! interesting.
//!
//! **One save is several events.** Editors write, rename and chmod; a build
//! touches thousands of files. Events are debounced so a burst becomes one
//! refresh.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

use notify_debouncer_full::notify::event::{AccessKind, AccessMode};
use notify_debouncer_full::notify::{
    self, Config, ErrorKind, Event, EventKind, RecommendedWatcher, RecursiveMode,
};
use notify_debouncer_full::{DebounceEventResult, Debouncer, NoCache, new_debouncer_opt};

use crate::backend::gix_read;
use crate::error::GitError;

mod by_folder;

use by_folder::Watched;

/// Whether each folder takes a watch of its own, of which a user gets only so many.
const BY_FOLDER: bool = cfg!(target_os = "linux");

/// How long the filesystem has to go quiet before a change is reported.
///
/// Long enough to collapse an editor's write-rename-chmod into one event and to
/// ride out a `git` command's churn; short enough that saving a file feels like
/// it updates immediately.
const DEBOUNCE: Duration = Duration::from_millis(400);

/// Files inside `.git` that describe repository state rather than its contents.
///
/// A change to any of these means the answer to "what is staged" or "what is
/// this repository in the middle of" may have changed. Everything else under
/// `.git` — objects, logs, lock files — is churn.
const INTERESTING: &[&str] = &[
    "HEAD",
    "ORIG_HEAD",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
    "BISECT_LOG",
    "MERGE_MSG",
];

/// What changed, and therefore what has gone stale.
///
/// The distinction earns its keep: reading the working directory is cheap and
/// reading history is not. Ordering a full topological walk because somebody
/// saved a file costs about a second on a hundred-thousand-commit repository,
/// and a file save cannot move a ref.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// Files in the working tree, or the index. `status` and the diffs are stale; the
    /// history behind them cannot have moved, so a memoised walk is still correct.
    Worktree,
    /// Something under `.git` that describes state: a ref moved, an operation started or
    /// finished. Anything may be stale.
    ///
    /// Ordered above [`Change::Worktree`] so a burst containing both is
    /// reported as this one.
    Repository,
}

/// A live watch on a repository.
///
/// Dropping it stops the watch. Changes are collected into a channel rather
/// than delivered by callback, so the consumer decides when to look — which is
/// what lets a UI poll it from its own event loop without a lock.
#[derive(Debug)]
pub struct Watch {
    told: Sender<Told>,
    changes: Receiver<Change>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        // It is gone already if the system stopped telling.
        let _ = self.told.send(Told::Enough);
    }
}

/// What the thread of a [`Watch`] waits for.
#[derive(Debug)]
enum Told {
    Happened(Vec<Event>),
    Enough,
}

impl Watch {
    /// Starts watching the working tree and the repository's state files.
    ///
    /// The system gives a user only so many folders to watch. When the working tree needs
    /// more, what Git keeps is watched without it: a commit made elsewhere is still seen.
    pub fn start(workdir: &Path, git_dir: &Path) -> Result<Self, GitError> {
        let folders = Folders::of(workdir, git_dir);
        Self::over(&folders, true).or_else(|error| {
            tracing::warn!(
                path = %workdir.display(),
                %error,
                "not watching the files of this repository, only what Git keeps of it"
            );
            // The system takes back what the first one had, but not at once.
            let mut left = 20;
            loop {
                match Self::over(&folders, false) {
                    Err(_) if left > 0 => left -= 1,
                    done => return done,
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    }

    fn over(folders: &Folders, with_files: bool) -> Result<Self, GitError> {
        let (told, happened) = channel();
        let mut watching = Watching::over(folders, with_files, told.clone())?;
        let (tx, changes) = channel();
        // A new folder is watched from here, because who tells of it cannot be asked for
        // more while telling.
        std::thread::Builder::new()
            .name("hidegit watch".to_owned())
            .spawn(move || {
                while let Ok(Told::Happened(events)) = happened.recv() {
                    // Whoever is not there any more says so by dropping the watch.
                    if let Some(change) = watching.after(&events) {
                        let _ = tx.send(change);
                    }
                }
            })?;
        Ok(Self { told, changes })
    }

    /// Takes every pending change, returning the strongest one seen.
    ///
    /// Draining rather than counting: several bursts still mean one refresh.
    /// The *kind* is kept, though, because it decides how big that refresh has
    /// to be — and a burst that included a repository change is a repository
    /// change even if a hundred file events arrived with it.
    pub fn drain(&self) -> Option<Change> {
        let mut strongest = None;
        loop {
            match self.changes.try_recv() {
                Ok(change) => strongest = strongest.max(Some(change)),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return strongest,
            }
        }
    }
}

/// What the system was asked to tell. Dropping it is the end of that.
struct Watching {
    debouncer: Debouncer<RecommendedWatcher, NoCache>,
    folders: Folders,
    /// Those of the working tree, where each takes a watch of its own.
    files: Option<Watched>,
    /// There were not enough of them, and it was said.
    is_short: bool,
}

impl Watching {
    fn over(folders: &Folders, with_files: bool, told: Sender<Told>) -> Result<Self, GitError> {
        let told = move |result: DebounceEventResult| {
            let events = match result {
                Ok(events) => events,
                // Not worth interrupting the user over: the worst case is a
                // stale view they can refresh by acting. It is worth *logging*,
                // though — this is the only signal that automatic refresh has
                // stopped, and without it a repository that quietly went stale
                // is undiagnosable. `Watch::start` failing already says so.
                Err(errors) => {
                    for error in errors {
                        tracing::warn!(%error, "the filesystem watcher reported an error");
                    }
                    return;
                }
            };
            let events = events.into_iter().map(|event| event.event);
            let changed = events.filter(|event| event.need_rescan() || is_a_change(event.kind));
            let changed: Vec<_> = changed.collect();
            if !changed.is_empty() {
                let _ = told.send(Told::Happened(changed));
            }
        };
        // Without the ids of all files, which the default reads on a Mac and on Windows
        // to follow one that is renamed. Nothing here asks where it went.
        let debouncer: Debouncer<RecommendedWatcher, NoCache> =
            new_debouncer_opt(DEBOUNCE, None, told, NoCache::new(), Config::default())
                .map_err(|e| GitError::gix("starting the filesystem watcher", e))?;

        let mut watching = Self {
            debouncer,
            folders: folders.clone(),
            files: (BY_FOLDER && with_files).then(Watched::default),
            is_short: false,
        };
        if watching.files.is_some() {
            watching.add(&folders.workdir)?;
            for file in &folders.rules {
                if let Some(folder) = file.parent().filter(|folder| folder.is_dir()) {
                    watching.watch(folder, RecursiveMode::NonRecursive)?;
                }
            }
        }
        watching.watch_what_git_keeps(with_files && !BY_FOLDER)?;
        Ok(watching)
    }

    fn watch(&mut self, folder: &Path, mode: RecursiveMode) -> Result<(), GitError> {
        let watched = self.debouncer.watch(folder, mode);
        watched.map_err(|e| GitError::gix("watching the working tree", e))
    }

    fn watch_what_git_keeps(&mut self, with_files: bool) -> Result<(), GitError> {
        let all = self.folders.watched(with_files);
        let mut all = all.into_iter();
        all.try_for_each(|(folder, mode)| self.watch(&folder, mode))
    }

    /// Watches what is in `folder` and is not watched yet, as far as Git looks at it.
    fn add(&mut self, folder: &Path) -> Result<(), GitError> {
        let Some(files) = &mut self.files else {
            return Ok(());
        };
        let debouncer = &mut self.debouncer;
        let mut watch = |folder: &Path| {
            let watched = debouncer.watch(folder, RecursiveMode::NonRecursive);
            // One can be gone by now, or not be ours to read. That is no reason to go
            // without all others.
            watched.or_else(|error| match error.kind {
                ErrorKind::MaxFilesWatch => Err(GitError::gix("watching the working tree", error)),
                _ => Ok(()),
            })
        };
        files.add(&self.folders.workdir, folder, &mut watch)
    }

    /// What is to be read again after `events`. New folders are watched by then, so that
    /// nothing gets lost between the two.
    fn after(&mut self, events: &[Event]) -> Option<Change> {
        let is_lost = events.iter().any(Event::need_rescan);
        let followed = self.follow(events, is_lost);
        let paths = events.iter().flat_map(|event| event.paths.iter());
        // There were more than the system keeps, so it can have been anything.
        let lost = is_lost.then_some(Change::Repository);
        self.folders.strongest(paths).max(followed).max(lost)
    }

    /// Watches the folders that are looked at since `events`. Says what else changed by them:
    /// other files are ignored, or what Git keeps is another folder.
    fn follow(&mut self, events: &[Event], is_lost: bool) -> Option<Change> {
        let files = self.files.as_mut()?;
        let workdir = self.folders.workdir.clone();
        let mut begin = Vec::new();
        let named = |kind| {
            use notify::event::ModifyKind::Name;
            matches!(
                kind,
                EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(Name(_))
            )
        };
        let named = events.iter().filter(|event| named(event.kind));
        let named: Vec<_> = named.flat_map(|event| event.paths.iter()).collect();
        if is_lost {
            files.forget_all();
            begin.push(workdir.clone());
        }
        for gone in files.forget(named.iter().map(|path| path.to_path_buf()).collect()) {
            // Most often the system did that by itself.
            let _ = self.debouncer.unwatch(&gone);
        }

        let mut paths = events.iter().flat_map(|event| event.paths.iter());
        let are_rules_new = paths.clone().any(|path| self.folders.has_rules(path));
        let index = self.folders.git_dir.join("index");
        if are_rules_new
            || (paths.any(|path| *path == index) && !files.have_what_was_added(&workdir))
        {
            begin.push(workdir.clone());
        }
        for path in &named {
            let is_folder = || path.symlink_metadata().is_ok_and(|about| about.is_dir());
            let Some(folder) = self.folders.looked_into(path) else {
                continue;
            };
            if folder.parent().is_some_and(|above| files.has(above)) && is_folder() {
                begin.push(folder.to_path_buf());
            }
        }
        // All that is in one is gone through with it.
        begin.sort();
        begin.dedup_by(|one, before| one.starts_with(before));

        let kept = self.folders.watched(false);
        let is_kept = |path: &&PathBuf| kept.iter().any(|(folder, _)| folder.starts_with(path));
        let is_git_new = is_lost || named.iter().any(is_kept);
        for folder in begin {
            if let Err(error) = self.add(&folder)
                && !std::mem::replace(&mut self.is_short, true)
            {
                tracing::warn!(?folder, %error, "not watching all files of this repository");
            }
        }
        if is_git_new && let Err(error) = self.watch_what_git_keeps(false) {
            tracing::debug!(%error, "what Git keeps is not there");
        }
        match is_git_new {
            true => Some(Change::Repository),
            // The file that says so can be ignored itself.
            false => are_rules_new.then_some(Change::Worktree),
        }
    }
}

/// Where the files of a repository are, as the system names them in what it tells.
#[derive(Debug, Clone)]
struct Folders {
    workdir: PathBuf,
    git_dir: PathBuf,
    /// The one with the branches. It is another one for a linked worktree.
    common: PathBuf,
    /// The files outside of the working tree that say what is ignored in it.
    rules: Vec<PathBuf>,
}

impl Folders {
    fn of(workdir: &Path, git_dir: &Path) -> Self {
        let git_dir = full(git_dir);
        // Git keeps the way there in a file of this name.
        let said = std::fs::read_to_string(git_dir.join("commondir"));
        let common = said.map_or_else(
            |_| git_dir.clone(),
            |said| full(&git_dir.join(said.trim_end())),
        );
        let mut rules = vec![common.join("info/exclude")];
        rules.extend(gix_read::ignored_everywhere(workdir).map(|file| full(&file)));
        Self {
            workdir: full(workdir),
            git_dir,
            common,
            rules,
        }
    }

    /// Whether `path` is a file that says what is ignored.
    fn has_rules(&self, path: &Path) -> bool {
        let is_one = path.starts_with(&self.workdir) && path.ends_with(".gitignore");
        is_one || self.rules.iter().any(|file| file == path)
    }

    /// The folder to go through when there is something new at `path`. What is in the one
    /// that Git keeps is no part of the working tree.
    fn looked_into<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let inside = path.strip_prefix(&self.workdir).ok()?;
        match inside.iter().position(|name| name == ".git") {
            None => Some(path).filter(|path| **path != self.workdir),
            // The folder around it is a repository now.
            Some(at) if at + 1 == inside.iter().count() => path.parent(),
            Some(_) => None,
        }
    }

    fn watched(&self, with_files: bool) -> Vec<(PathBuf, RecursiveMode)> {
        let mut watched = Vec::new();
        if with_files {
            watched.push((self.workdir.clone(), RecursiveMode::Recursive));
        }
        let mut kept = vec![&self.git_dir, &self.common];
        kept.dedup();
        for folder in kept {
            if with_files && folder.starts_with(&self.workdir) {
                continue;
            }
            // Not the objects, which are hundreds of folders and say nothing.
            watched.push((folder.clone(), RecursiveMode::NonRecursive));
            let references = folder.join("refs");
            if references.is_dir() {
                watched.push((references, RecursiveMode::Recursive));
            }
        }
        watched
    }

    /// The strongest change in a burst, because one that touched a ref *and* a file is a
    /// repository change however many files came with it.
    fn strongest<'a>(&self, paths: impl Iterator<Item = &'a PathBuf>) -> Option<Change> {
        let mut strongest = None;
        let mut files = Vec::new();
        for path in paths {
            if self.rules.contains(path) {
                strongest = strongest.max(Some(Change::Worktree));
            } else if path.starts_with(&self.git_dir) {
                strongest = strongest.max(classify(path, &self.git_dir));
            } else if path.starts_with(&self.common) {
                // The index there is the one of another worktree.
                let change = classify(path, &self.common);
                strongest = strongest.max(change.filter(|change| *change == Change::Repository));
            } else if !BY_FOLDER || path.starts_with(&self.workdir) {
                files.push(path.as_path());
            }
        }
        // Not asked when it makes no difference.
        if strongest.is_none() && any_is_looked_at(&self.workdir, &files) {
            strongest = Some(Change::Worktree);
        }
        strongest
    }
}

/// `path` from the root on, or as it is if there is nothing at it. On Windows without
/// following links, because Git does not take the form that the system has for that.
pub fn full(path: &Path) -> PathBuf {
    let whole = match cfg!(windows) {
        true => std::path::absolute(path),
        false => path.canonicalize(),
    };
    whole.unwrap_or_else(|_| path.to_path_buf())
}

/// Whether Git looks at any of `files`. A build writes hundreds a second into a folder that
/// is ignored, and reading the status again for that kept a core busy.
fn any_is_looked_at(workdir: &Path, files: &[&Path]) -> bool {
    if files.is_empty() {
        return false;
    }
    // When it cannot be told, it is read again.
    all_are_ignored(workdir, files).map_or(true, |all| !all)
}

fn all_are_ignored(workdir: &Path, files: &[&Path]) -> Result<bool, GitError> {
    let opened = Opened::at(workdir)?;
    let mut rules = opened.rules()?;
    let mut folders = HashMap::new();
    for file in files {
        let Ok(path) = file.strip_prefix(workdir) else {
            return Ok(false);
        };
        let folder = path.parent().unwrap_or(Path::new(""));
        let is_folder_ignored = match folders.get(folder) {
            Some(known) => *known,
            None => {
                // A repository in it has rules of its own, but may be ignored as a whole.
                let mut above: Vec<_> = folder.ancestors().collect();
                above.pop();
                let inner = above
                    .iter()
                    .rfind(|at| workdir.join(at).join(".git").exists());
                let is_ignored = match (inner, above.first()) {
                    (Some(at), _) | (None, Some(at)) => rules.ignore(at, true)?,
                    (None, None) => false,
                };
                if inner.is_some() && !is_ignored {
                    return Ok(false);
                }
                folders.insert(folder, is_ignored);
                is_ignored
            }
        };
        if !is_folder_ignored && !rules.ignore(path, file.is_dir())? {
            return Ok(false);
        }
        // What was added all the same is looked at.
        let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path));
        if opened.index.entry_by_path(name.as_ref()).is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A repository, opened to ask what is ignored in it.
struct Opened {
    repo: gix::Repository,
    index: gix::worktree::IndexPersistedOrInMemory,
}

impl Opened {
    fn at(workdir: &Path) -> Result<Self, GitError> {
        let repo = gix_read::open(workdir)?.to_thread_local();
        let index = gix_read::index_of(&repo)?;
        Ok(Self { repo, index })
    }

    fn rules(&self) -> Result<Rules<'_>, GitError> {
        let ignored = self.repo.excludes(&self.index, None, Default::default());
        Ok(Rules {
            ignored: ignored.map_err(|e| GitError::gix("reading what is ignored", e))?,
            index: &self.index,
        })
    }
}

struct Rules<'repo> {
    ignored: gix::AttributeStack<'repo>,
    index: &'repo gix::index::State,
}

impl Rules<'_> {
    /// Whether what is at `path`, from the root of the repository on, is ignored, or a folder
    /// that it is in.
    fn ignore(&mut self, path: &Path, is_folder: bool) -> Result<bool, GitError> {
        use gix::index::entry::Mode;
        let mode = match is_folder {
            true => Mode::DIR,
            false => Mode::FILE,
        };
        Ok(self.ignored.at_path(path, Some(mode))?.is_excluded())
    }

    /// Whether Git looks at nothing in this folder. What was added all the same is looked at.
    fn leave_out_all_of(&mut self, folder: &Path) -> Result<bool, GitError> {
        if !self.ignore(folder, true)? {
            return Ok(false);
        }
        let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(folder));
        let mut name = name.into_owned();
        name.push(b'/');
        let added = self.index.prefixed_entries(name.as_ref());
        Ok(added.is_none_or(<[_]>::is_empty))
    }
}

/// Whether anything is other than it was. On Linux a file that is only opened to be
/// read is told as well, and every refresh does that.
fn is_a_change(kind: EventKind) -> bool {
    match kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Access(_) => false,
        _ => true,
    }
}

/// What kind of refresh this path is worth, if any.
fn classify(path: &Path, git_dir: &Path) -> Option<Change> {
    let Ok(inside) = path.strip_prefix(git_dir) else {
        // Everything in the working tree is interesting: it is what `status`
        // reports on. It cannot move a ref, so history stays valid.
        return Some(Change::Worktree);
    };

    // A lock file is the *start* of a write, not the end of one. Refreshing on
    // it reads a repository mid-change and gets the answer wrong.
    if path.extension().is_some_and(|e| e == "lock") {
        return None;
    }

    let mut components = inside.components();
    let first = components.next()?;
    let name = first.as_os_str();

    // Staging writes it, and moves no ref. What does writes one too.
    if name == "index" {
        return Some(Change::Worktree);
    }

    // `refs/` and `packed-refs` change when a branch moves; the named state
    // files change when an operation starts or finishes.
    let interesting =
        name == "refs" || name == "packed-refs" || INTERESTING.iter().any(|known| name == *known);

    interesting.then_some(Change::Repository)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn git_dir() -> PathBuf {
        PathBuf::from("/repo/.git")
    }

    #[test]
    fn a_file_in_the_working_tree_is_a_worktree_change() {
        // The distinction that matters: editing a file cannot move a ref, so
        // the memoised history walk behind it is still correct.
        assert_eq!(
            classify(Path::new("/repo/src/main.rs"), &git_dir()),
            Some(Change::Worktree)
        );
    }

    #[test]
    fn the_index_matters_but_the_objects_it_points_at_do_not() {
        assert_eq!(
            classify(Path::new("/repo/.git/index"), &git_dir()),
            Some(Change::Worktree)
        );
        assert_eq!(
            classify(Path::new("/repo/.git/objects/ab/cdef1234"), &git_dir()),
            None
        );
        assert_eq!(
            classify(Path::new("/repo/.git/logs/HEAD"), &git_dir()),
            None
        );
    }

    #[test]
    fn a_lock_file_is_the_start_of_a_write_rather_than_the_end() {
        // Refreshing here reads the repository mid-change and gets the answer
        // wrong; the unlocked file that follows is the real signal.
        assert_eq!(
            classify(Path::new("/repo/.git/index.lock"), &git_dir()),
            None
        );
        assert_eq!(
            classify(Path::new("/repo/.git/refs/heads/main.lock"), &git_dir()),
            None
        );
    }

    #[test]
    fn the_files_that_say_what_is_in_progress_matter() {
        for name in ["MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD", "HEAD"] {
            assert_eq!(
                classify(&git_dir().join(name), &git_dir()),
                Some(Change::Repository),
                "{name} decides whether the UI offers to commit"
            );
        }
    }

    #[test]
    fn a_branch_moving_matters() {
        assert_eq!(
            classify(Path::new("/repo/.git/refs/heads/feature"), &git_dir()),
            Some(Change::Repository)
        );
        assert_eq!(
            classify(Path::new("/repo/.git/packed-refs"), &git_dir()),
            Some(Change::Repository)
        );
    }

    /// On Linux the watcher also hears of a file that was opened. Every refresh reads
    /// the repository, so one was followed by the next without end.
    #[test]
    fn reading_is_not_a_change_and_writing_is() {
        let dir = tempfile::tempdir().unwrap();
        // As the watcher names it, which is not with the links of a Mac's `/var`.
        let dir = dir.path().canonicalize().unwrap();
        let git_dir = dir.join(".git");
        std::fs::create_dir(&git_dir).unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref").unwrap();
        std::fs::write(dir.join("file"), "a").unwrap();
        let watch = Watch::start(&dir, &git_dir).unwrap();
        // On a Mac what was done just before is told too.
        std::thread::sleep(DEBOUNCE * 4);
        watch.drain();

        for _ in 0..3 {
            std::fs::read(git_dir.join("HEAD")).unwrap();
            std::fs::read(dir.join("file")).unwrap();
        }
        std::thread::sleep(DEBOUNCE * 4);
        assert_eq!(watch.drain(), None);

        std::fs::write(git_dir.join("HEAD"), "other").unwrap();
        std::thread::sleep(DEBOUNCE * 4);
        assert_eq!(watch.drain(), Some(Change::Repository));
    }

    fn sh(dir: &Path, script: &str) {
        let mut shell = std::process::Command::new("sh");
        shell.args(["-ec", script]).current_dir(dir);
        for name in ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM"] {
            shell.env(name, "/dev/null");
        }
        for who in ["AUTHOR", "COMMITTER"] {
            shell.env(format!("GIT_{who}_NAME"), "T");
            shell.env(format!("GIT_{who}_EMAIL"), "t@example.invalid");
        }
        let out = shell.output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}\n{said}");
    }

    fn after(watch: &Watch, dir: &Path, script: &str) -> Option<Change> {
        std::thread::sleep(DEBOUNCE * 4);
        watch.drain();
        sh(dir, script);
        std::thread::sleep(DEBOUNCE * 4);
        watch.drain()
    }

    /// The branches of a linked worktree are in the folder of the first one, and nobody
    /// looked there.
    #[test]
    fn a_commit_in_a_linked_worktree_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        sh(
            dir.path(),
            "git init -q first && cd first && git commit -q --allow-empty -m one
             git worktree add -q ../second",
        );
        let second = dir.path().join("second");
        let watch = Watch::start(&second, &dir.path().join("first/.git/worktrees/second")).unwrap();
        let commit = "git commit -q --allow-empty -m two";
        assert_eq!(after(&watch, &second, commit), Some(Change::Repository));
        assert_eq!(
            after(&watch, &second, "echo a > a && git add a"),
            Some(Change::Worktree)
        );
        // What is staged in the other one says nothing of this one.
        let first = dir.path().join("first");
        assert_eq!(after(&watch, &first, "echo a > a && git add a"), None);
        // A branch is for both.
        let other = "git branch other";
        assert_eq!(after(&watch, &first, other), Some(Change::Repository));
    }

    /// Without the files, for want of folders that may be watched.
    #[test]
    fn what_git_keeps_is_watched_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        sh(
            dir.path(),
            "git init -q . && git commit -q --allow-empty -m one",
        );
        let folders = Folders::of(dir.path(), &dir.path().join(".git"));
        let watch = Watch::over(&folders, false).unwrap();
        assert_eq!(after(&watch, dir.path(), "echo a > a"), None);
        let commit = "git add a && git commit -q -m two";
        assert_eq!(after(&watch, dir.path(), commit), Some(Change::Repository));
        let branch = "git branch deep/er";
        assert_eq!(after(&watch, dir.path(), branch), Some(Change::Repository));
    }

    /// What `script` leads to. One that begins with `:` is to lead to nothing.
    #[cfg(target_os = "linux")]
    fn soon(watch: &Watch, dir: &Path, script: &str) -> Option<Change> {
        let most = match script.starts_with(':') {
            true => DEBOUNCE * 4,
            false => Duration::from_secs(20),
        };
        // What came before is over.
        while watch.changes.recv_timeout(DEBOUNCE * 2).is_ok() {}
        sh(dir, script);
        let first = watch.changes.recv_timeout(most).ok();
        std::thread::sleep(DEBOUNCE * 2);
        first.max(watch.drain())
    }

    #[cfg(target_os = "linux")]
    fn watched(dir: &Path) -> Vec<String> {
        let folders = Folders::of(dir, &dir.join(".git"));
        let watching = Watching::over(&folders, true, channel().0).unwrap();
        let files = watching.files.as_ref().unwrap().folders.iter();
        let mut files: Vec<_> = files
            .map(|folder| folder.strip_prefix(&folders.workdir).unwrap())
            .map(|folder| folder.display().to_string())
            .collect();
        files.sort();
        files
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_is_watched_if_git_looks_into_it() {
        let dir = tempfile::tempdir().unwrap();
        sh(
            dir.path(),
            "git init -q . && mkdir -p src/deep/er target/deep/er target/kept/here
             touch target/kept/here/a target/deep/a
             printf 'target/\\n' > .gitignore
             git add --all && git add -f target/kept
             for at in inner target/other; do
                 git init -q $at && mkdir -p $at/build $at/src && echo build > $at/.gitignore
             done
             mkdir ../beside-$$ && ln -s ../beside-$$ link && rmdir ../beside-$$",
        );
        assert_eq!(
            watched(dir.path()),
            [
                "",
                ".git",
                "inner",
                "inner/.git",
                "inner/src",
                "src",
                "src/deep",
                "src/deep/er",
                "target",
                "target/kept",
                "target/kept/here",
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn folders_that_come_and_go_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        sh(
            dir,
            "git init -q . && mkdir -p src target/deep && touch src/a
             echo target > .gitignore && git add --all && git commit -q -m one",
        );
        let watch = Watch::start(dir, &dir.join(".git")).unwrap();
        let files = Some(Change::Worktree);
        let sees = |script| soon(&watch, dir, script);
        assert_eq!(
            sees(": && echo a > target/deep/a && mkdir target/more"),
            None
        );

        // One in the other, and what is in them is made before anybody looks.
        assert_eq!(
            sees("mkdir -p new/deep/er && echo a > new/deep/er/a"),
            files
        );
        assert_eq!(sees("echo b > new/deep/er/a"), files);
        assert_eq!(sees("mv new old"), files);
        assert_eq!(sees("echo c > old/deep/er/a"), files);
        // Another one of the same name.
        assert_eq!(
            sees("rm -r old && mkdir -p old/deep && echo a > old/a"),
            files
        );
        assert_eq!(sees("echo b > old/deep/a"), files);
        assert_eq!(
            sees("mv old/deep ../deep-$PPID && mv ../deep-$PPID old/deep"),
            files
        );
        assert_eq!(sees("echo c > old/deep/a"), files);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_is_followed_once_it_is_not_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        sh(
            dir,
            "git init -q . && mkdir -p target/deep && echo target > .gitignore",
        );
        let watch = Watch::start(dir, &dir.join(".git")).unwrap();
        let files = Some(Change::Worktree);
        let sees = |script| soon(&watch, dir, script);
        assert_eq!(sees("echo other > .gitignore"), files);
        assert_eq!(sees("echo b > target/deep/a"), files);
        assert_eq!(sees("echo target > .gitignore"), files);
        assert_eq!(sees(": && echo c > target/deep/a"), None);
        assert_eq!(
            sees("rm .gitignore && echo target > .git/info/exclude"),
            files
        );
        assert_eq!(sees(": && mkdir -p target/late"), None);
        assert_eq!(sees("echo > .git/info/exclude"), files);
        assert_eq!(sees("echo a > target/late/a"), files);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_ignored_folder_is_followed_once_git_has_a_file_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        sh(
            dir,
            "git init -q . && mkdir -p target/deep src && touch target/deep/a
             echo target > .gitignore",
        );
        let watch = Watch::start(dir, &dir.join(".git")).unwrap();
        let sees = |script| soon(&watch, dir, script);
        assert_eq!(sees(": && echo b > target/deep/a"), None);
        assert_eq!(sees("git add -f target/deep/a"), Some(Change::Worktree));
        assert_eq!(sees("echo c > target/deep/a"), Some(Change::Worktree));

        // A repository in this one, made while it is open.
        let commit = "git init -q src/in && cd src/in && git commit -q --allow-empty -m one";
        assert_eq!(sees(commit), Some(Change::Worktree));
        let again = "cd src/in && git commit -q --allow-empty -m two";
        assert_eq!(sees(again), Some(Change::Worktree));
        // What Git keeps of this one is another folder now.
        let again = "rm -r .git && git init -q . && git add src && git commit -q -m one";
        assert!(sees(again).is_some());
        assert_eq!(sees("git branch other"), Some(Change::Repository));
    }

    #[test]
    fn what_is_ignored_is_not_a_change_unless_git_has_it_all_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let dir = full(dir.path());
        sh(
            &dir,
            "git init -q . && mkdir -p target/deep src && touch target/deep/a target/kept src/a a.log
             printf 'target/\\n*.log\\n' > .gitignore
             git add --all && git add -f target/kept && git commit -q -m one
             for at in inner target/other; do
                 git init -q $at && mkdir $at/target && touch $at/target/a $at/a
             done",
        );
        let folders = Folders::of(&dir, &dir.join(".git"));
        let change = |paths: &[&str]| {
            let paths: Vec<_> = paths.iter().map(|path| dir.join(path)).collect();
            folders.strongest(paths.iter())
        };
        let ignored = ["target/deep/a", "target/deep", "target", "a.log"];
        assert_eq!(change(&ignored), None);
        assert_eq!(change(&["target/deep/gone"]), None);
        for looked_at in ["src/a", "src/gone", "target/kept", ".gitignore", "new"] {
            let both = change(&["target/deep/a", looked_at]);
            assert_eq!(both, Some(Change::Worktree), "{looked_at}");
        }
        // A repository in it has rules of its own.
        assert_eq!(change(&["inner/target/a"]), Some(Change::Worktree));
        let ignored = ["target/other/target/a", "target/other/a"];
        assert_eq!(change(&ignored), None, "but not when it is ignored itself");
        let both = change(&["target/deep/a", "src/a", ".git/HEAD"]);
        assert_eq!(both, Some(Change::Repository));
    }

    #[test]
    fn a_repository_change_outranks_the_worktree_changes_it_arrives_with() {
        // A `git commit` from a terminal writes the index and moves a ref while
        // the editor that triggered it is still writing files. Reporting that
        // burst as a worktree change would leave the graph showing the commit
        // before it.
        assert!(Change::Repository > Change::Worktree);
        assert_eq!(
            [Change::Worktree, Change::Repository, Change::Worktree]
                .into_iter()
                .max(),
            Some(Change::Repository)
        );
    }
}
