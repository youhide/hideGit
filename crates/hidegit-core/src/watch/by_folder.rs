//! Which folders of a working tree are watched where each takes a watch of its own.
//!
//! Linux gives a user only so many, and has none for a folder with all that is in it. What a
//! build writes is ignored, and can be more folders than all the others together.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;

use super::Opened;
use crate::error::GitError;

/// The folders that are watched already.
#[derive(Debug, Default)]
pub(super) struct Watched {
    pub folders: HashSet<PathBuf>,
}

impl Watched {
    /// Forgets those of `gone` and all that was in them. Gives back the ones that nothing
    /// else in the answer has in it.
    ///
    /// The system watches a folder and not its name: another one of the same name is not
    /// watched, and one that has another name now is told by the old one.
    pub fn forget(&mut self, mut gone: Vec<PathBuf>) -> Vec<PathBuf> {
        gone.sort();
        gone.retain(|folder| {
            let was_there = self.folders.contains(folder);
            if was_there {
                self.folders.retain(|one| !one.starts_with(folder));
            }
            was_there
        });
        gone
    }

    pub fn forget_all(&mut self) {
        self.folders.clear();
    }

    /// Whether what is in `folder` is told. If nobody looks at it, that is no loss.
    pub fn has(&self, folder: &Path) -> bool {
        self.folders.contains(folder)
    }

    /// Whether all folders are watched that hold a file Git was told to add. One that is
    /// ignored can have such a file since.
    pub fn have_what_was_added(&self, root: &Path) -> bool {
        let Ok(opened) = Opened::at(root) else {
            return true;
        };
        let mut before = None;
        opened.index.entries().iter().all(|entry| {
            let path = entry.path(&opened.index);
            let folder = &path[..path.rfind_byte(b'/').unwrap_or(0)];
            if before.replace(folder) == Some(folder) {
                return true;
            }
            let folder = root.join(gix::path::from_bstr(folder.as_bstr()));
            self.folders.contains(&folder) || !folder.is_dir()
        })
    }

    /// Goes through `folder`, which is in the working tree of the repository at `root`, and
    /// gives those that Git looks into and that are not watched yet to `watch`.
    ///
    /// Each is watched before it is read, so that what is made in it meanwhile is found by
    /// one or the other.
    pub fn add(
        &mut self,
        root: &Path,
        folder: &Path,
        watch: &mut dyn FnMut(&Path) -> Result<(), GitError>,
    ) -> Result<(), GitError> {
        // Where the rules are that say whether it is ignored.
        let above = folder.ancestors().skip(usize::from(folder != root));
        let mut within = above.take_while(|at| at.starts_with(root));
        let repo = within.find(|at| at.join(".git").exists());
        let mut repos = vec![(repo.unwrap_or(root).to_path_buf(), folder.to_path_buf())];
        while let Some((root, folder)) = repos.pop() {
            let opened = Opened::at(&root)
                .inspect_err(|error| tracing::debug!(?root, %error, "not telling what is ignored"));
            self.add_in(&root, folder, opened.ok().as_ref(), &mut repos, watch)?;
        }
        Ok(())
    }

    fn add_in(
        &mut self,
        root: &Path,
        folder: PathBuf,
        opened: Option<&Opened>,
        repos: &mut Vec<(PathBuf, PathBuf)>,
        watch: &mut dyn FnMut(&Path) -> Result<(), GitError>,
    ) -> Result<(), GitError> {
        let mut rules = opened.map(Opened::rules).transpose()?;
        let mut to_do = vec![folder];
        while let Some(folder) = to_do.pop() {
            if folder != root {
                let is_left_out = match (&mut rules, folder.strip_prefix(root)) {
                    (Some(rules), Ok(path)) => rules.leave_out_all_of(path)?,
                    _ => false,
                };
                if is_left_out {
                    continue;
                }
                // It has rules of its own.
                if folder.join(".git").exists() {
                    repos.push((folder.clone(), folder));
                    continue;
                }
            }
            if !self.folders.contains(&folder) {
                watch(&folder)?;
                self.folders.insert(folder.clone());
            }
            // It may be gone by now, or not be ours to read.
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                // Git does not follow links either.
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                let path = entry.path();
                if entry.file_name() != ".git" {
                    to_do.push(path);
                } else if self.folders.insert(path.clone()) {
                    // Of a repository in this one a commit is told by what is in there.
                    // Its own is watched already.
                    watch(&path)?;
                }
            }
        }
        Ok(())
    }
}
