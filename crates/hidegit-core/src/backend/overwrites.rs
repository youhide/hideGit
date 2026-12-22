//! What Git would write over in the working directory without a word.
//!
//! It refuses to touch a file it does not know, and says so, with two exceptions.
//! `git reset --hard` takes away whatever stands where a file goes. And every
//! command takes an *ignored* file for one that can be made again, so one that is
//! tracked on another branch is replaced by a switch, a merge, a rebase or a
//! pull. Neither is in any commit, and nothing brings it back.
//!
//! Only `git switch` and a fast-forward can be told not to. So the question has to
//! be answered before: what does the operation bring, and what is there now?

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gix::bstr::BString;
use gix::index::entry::Mode;

use super::gix_read::{self, Filters, OnDisk};
use crate::error::GitError;
use crate::model::ObjectId;
use crate::ops::{Reconcile, SequenceControl};

/// What is written, before it is looked up in the working directory.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// Commits that are checked out whole.
    pub checkouts: Vec<ObjectId>,
    /// Changes that are applied, each from one commit to another. From nothing,
    /// for a commit with no parent.
    pub changes: Vec<(Option<ObjectId>, ObjectId)>,
    /// Whether files that are not ignored go too.
    pub hard: bool,
}

impl Plan {
    /// The changes of one commit, against its first parent. Or taken back.
    pub fn replay(
        &mut self,
        repo: &gix::Repository,
        id: ObjectId,
        back: bool,
    ) -> Result<(), GitError> {
        let commit = repo
            .find_commit(gix_read::to_gix_id(id))
            .map_err(|e| GitError::gix("reading a commit", e))?;
        let parent = commit
            .parent_ids()
            .next()
            .map(|parent| gix_read::to_id(&parent));
        match (back, parent) {
            (false, parent) => self.changes.push((parent, id)),
            (true, Some(parent)) => self.changes.push((Some(id), parent)),
            // Taking back the first commit only deletes.
            (true, None) => {}
        }
        Ok(())
    }

    /// What `theirs` changed since it and `head` were one.
    pub fn merge(&mut self, repo: &gix::Repository, head: Option<ObjectId>, theirs: ObjectId) {
        let base = head.and_then(|head| {
            let (head, theirs) = (gix_read::to_gix_id(head), gix_read::to_gix_id(theirs));
            let base = repo.merge_base(head, theirs).ok()?;
            Some(gix_read::to_id(&base))
        });
        self.changes.push((base, theirs));
    }

    /// What `git pull` does with `theirs`, which it has fetched: a merge, or a
    /// rebase if the user set it up so.
    pub fn pull(
        repo: &gix::Repository,
        head: Option<ObjectId>,
        theirs: ObjectId,
        reconcile: Option<Reconcile>,
    ) -> Result<Self, GitError> {
        let mut plan = Self::default();
        plan.merge(repo, head, theirs);
        let rebases = reconcile.map_or_else(|| rebases(repo), |how| how == Reconcile::Rebase);
        if let Some(head) = head
            && rebases
            && !gix_read::is_ancestor(repo, theirs, head)?
        {
            plan.checkouts.push(theirs);
            for id in gix_read::only_in(repo, head, theirs)? {
                plan.replay(repo, id, false)?;
            }
        }
        Ok(plan)
    }

    /// The commits that Git still has to replay in what is in progress.
    pub fn rest(
        &mut self,
        repo: &gix::Repository,
        control: SequenceControl,
    ) -> Result<(), GitError> {
        let read = |name: &str| std::fs::read_to_string(repo.git_dir().join(name));
        let id = |text: &str| {
            let found = repo.rev_parse_single(text.trim()).ok()?;
            Some(gix_read::to_id(&found))
        };
        if control == SequenceControl::Abort {
            // A rebase goes back with a hard reset. The others look first.
            let before = read("rebase-merge/orig-head").or_else(|_| read("rebase-apply/orig-head"));
            self.checkouts
                .extend(before.ok().and_then(|before| id(&before)));
            return Ok(());
        }
        let todo = read("rebase-merge/git-rebase-todo").or_else(|_| read("sequencer/todo"));
        for line in todo.unwrap_or_default().lines() {
            let mut words = line.split_whitespace();
            let verb = words.next().unwrap_or_default();
            // `fixup -C <commit>` has its option in between.
            let commit = words.find(|word| !word.starts_with('-')).and_then(id);
            if let Some(commit) = commit
                && !matches!(verb, "drop" | "d" | "label" | "reset" | "exec" | "x")
            {
                self.replay(repo, commit, verb == "revert")?;
            }
        }
        Ok(())
    }

    /// The files and folders that would be gone, in order of their names.
    pub fn losses(&self, repo: &gix::Repository) -> Result<Vec<PathBuf>, GitError> {
        let mut look = Look::new(repo, self.hard)?;
        let mut lost = BTreeSet::new();
        for commit in &self.checkouts {
            let tree = tree_of(repo, *commit)?;
            let files = repo
                .index_from_tree(&tree.id)
                .map_err(|e| GitError::gix("reading a tree", e))?;
            for entry in files.entries() {
                lost.extend(look.at(&entry.path(&files).to_owned(), entry.mode, entry.id)?);
            }
        }
        for (from, to) in &self.changes {
            let old = from.map(|from| tree_of(repo, from)).transpose()?;
            let new = tree_of(repo, *to)?;
            // Without looking for renames: the new name is what counts.
            let options = gix::diff::Options::default();
            let changes = repo
                .diff_tree_to_tree(old.as_ref(), Some(&new), options)
                .map_err(|e| GitError::gix("diffing two trees", e))?;
            for change in changes {
                use gix::object::tree::diff::ChangeDetached as C;

                let (path, mode, id) = match change {
                    C::Addition {
                        location,
                        entry_mode,
                        id,
                        ..
                    }
                    | C::Modification {
                        location,
                        entry_mode,
                        id,
                        ..
                    }
                    | C::Rewrite {
                        location,
                        entry_mode,
                        id,
                        ..
                    } => (location, entry_mode, id),
                    C::Deletion { .. } => continue,
                };
                if !mode.is_tree() {
                    let mode = Mode::from_bits_truncate(mode.value().into());
                    lost.extend(look.at(&path, mode, id)?);
                }
            }
        }
        Ok(lost.into_iter().collect())
    }
}

/// Whether a pull into the branch checked out is a rebase.
fn rebases(repo: &gix::Repository) -> bool {
    set_to_rebase(repo)
        .is_some_and(|how| !matches!(&*how.to_ascii_lowercase(), b"false" | b"no" | b"off" | b"0"))
}

/// What `branch.<name>.rebase` or `pull.rebase` say, if either is there.
fn set_to_rebase(repo: &gix::Repository) -> Option<Vec<u8>> {
    let config = repo.config_snapshot();
    let branch = repo.head_name().ok().flatten();
    let own = branch.and_then(|branch| {
        let key = format!("branch.{}.rebase", branch.shorten());
        config.string(key.as_str())
    });
    let set = own.or_else(|| config.string("pull.rebase"))?;
    Some(set.to_vec())
}

/// Whether the configuration says what a pull does with two sides, to refuse included.
pub(crate) fn says_how_to_pull(repo: &gix::Repository) -> bool {
    set_to_rebase(repo).is_some() || repo.config_snapshot().string("pull.ff").is_some()
}

fn tree_of(repo: &gix::Repository, commit: ObjectId) -> Result<gix::Tree<'_>, GitError> {
    repo.find_commit(gix_read::to_gix_id(commit))
        .map_err(|e| GitError::gix("reading a commit", e))?
        .tree()
        .map_err(|e| GitError::gix("reading a tree", e))
}

/// Looks up in the working directory where a file is about to be written.
struct Look<'repo> {
    repo: &'repo gix::Repository,
    workdir: PathBuf,
    index: gix::worktree::IndexPersistedOrInMemory,
    /// Every tracked name in lower case, where the file system takes `Readme` and
    /// `README` for one file.
    folded: Option<BTreeSet<Vec<u8>>>,
    ignored: gix::AttributeStack<'repo>,
    filters: Filters<'repo>,
    hard: bool,
}

impl<'repo> Look<'repo> {
    fn new(repo: &'repo gix::Repository, hard: bool) -> Result<Self, GitError> {
        let index = gix_read::index_of(repo)?;
        let workdir = repo
            .workdir()
            .ok_or_else(|| GitError::NotARepository(repo.git_dir().to_path_buf()))?
            .to_path_buf();
        let folds = repo.config_snapshot().boolean("core.ignoreCase") == Some(true);
        let folded = folds.then(|| {
            let names = index.entries().iter();
            names
                .map(|entry| entry.path(&index).to_ascii_lowercase())
                .collect()
        });
        let ignored = repo
            .excludes(&index, None, Default::default())
            .map_err(|e| GitError::gix("reading what is ignored", e))?;
        Ok(Self {
            repo,
            workdir,
            index,
            folded,
            ignored,
            filters: Filters::new(repo),
            hard,
        })
    }

    fn is_tracked(&self, name: &BString) -> bool {
        self.index.entry_by_path(name.as_ref()).is_some()
            || (self.folded.as_ref()).is_some_and(|all| all.contains(&name.to_ascii_lowercase()))
    }

    /// What goes when `name` is written, if anything does.
    fn at(
        &mut self,
        name: &BString,
        mode: Mode,
        id: gix::ObjectId,
    ) -> Result<Option<PathBuf>, GitError> {
        // A submodule only gets a folder.
        if self.is_tracked(name) || mode.is_submodule() {
            return Ok(None);
        }
        let path = gix_read::path_from(name.as_ref());
        // From the top, because a file up there is all there is.
        let above: Vec<&Path> = path.ancestors().skip(1).collect();
        for folder in above
            .into_iter()
            .rev()
            .filter(|p| !p.as_os_str().is_empty())
        {
            match std::fs::symlink_metadata(self.workdir.join(folder)) {
                Err(_) => return Ok(None),
                Ok(about) if about.is_dir() => {}
                Ok(_) => return Ok(self.goes(folder)?.then(|| folder.to_path_buf())),
            }
        }
        let Ok(about) = std::fs::symlink_metadata(self.workdir.join(&path)) else {
            return Ok(None);
        };
        if about.is_dir() {
            return Ok(self.folder_goes(&path)?.then_some(path));
        }
        Ok((self.goes(&path)? && !self.is_same(&path, mode, id)?).then_some(path))
    }

    /// Whether Git takes an untracked file away and says nothing.
    fn goes(&mut self, path: &Path) -> Result<bool, GitError> {
        let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path));
        if self.is_tracked(&name.into_owned()) {
            return Ok(false);
        }
        if self.hard {
            return Ok(true);
        }
        Ok(self.ignored.at_path(path, Some(Mode::FILE))?.is_excluded())
    }

    /// The same of a folder that a file takes the place of. With one file in it
    /// that is not ignored, Git refuses.
    fn folder_goes(&mut self, folder: &Path) -> Result<bool, GitError> {
        let mut found = false;
        let mut waiting = vec![folder.to_path_buf()];
        while let Some(folder) = waiting.pop() {
            for entry in std::fs::read_dir(self.workdir.join(&folder))? {
                let entry = entry?;
                let path = folder.join(entry.file_name());
                if entry.file_type()?.is_dir() {
                    waiting.push(path);
                    continue;
                }
                let name = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(&*path));
                if self.is_tracked(&name.into_owned()) {
                    continue;
                }
                if !self.goes(&path)? {
                    return Ok(false);
                }
                found = true;
                if self.hard {
                    return Ok(true);
                }
            }
        }
        Ok(found)
    }

    /// Whether the file is what would be written, and nothing is lost.
    fn is_same(&mut self, path: &Path, mode: Mode, id: gix::ObjectId) -> Result<bool, GitError> {
        let data = match gix_read::on_disk(self.repo, path, gix_read::MAX_WHOLE_BYTES) {
            Ok(Some(OnDisk::Link(to))) if mode == Mode::SYMLINK => to,
            Ok(Some(OnDisk::File(data))) if mode != Mode::SYMLINK => {
                self.filters.stored(path, data)
            }
            Ok(_) | Err(GitError::TooLarge { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        let kind = gix::objs::Kind::Blob;
        let hash = gix::objs::compute_hash(self.repo.object_hash(), kind, &data);
        Ok(hash.is_ok_and(|hash| hash == id))
    }
}
