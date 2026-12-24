//! Which repositories are being opened, in a file, for the start after a crash.
//!
//! hideGit opens the repository it was left in. One that ends hideGit, or that has to
//! be killed because it never answers, would do it again at every start. So what is
//! being opened is written down until it has been on screen for a moment, and what is
//! still there at the next start is not opened by itself.
//!
//! The file is locked while it says something, and the system lets go of it however a
//! program ends. That tells a hideGit that is open from one that is no more.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};

/// The file, and what this hideGit has in it.
#[derive(Debug, Default)]
pub struct Mark {
    path: PathBuf,
    file: Option<File>,
    /// `None` until something was said.
    says: Option<Vec<PathBuf>>,
}

/// Between two paths. It is the one thing that none can have in it.
const END: u8 = 0;

#[cfg(unix)]
fn path_of(said: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    std::ffi::OsStr::from_bytes(said).into()
}

#[cfg(not(unix))]
fn path_of(said: &[u8]) -> PathBuf {
    String::from_utf8_lossy(said).into_owned().into()
}

impl Mark {
    /// In `folder`, where the state is.
    pub fn in_folder(folder: &Path) -> Self {
        Self {
            path: folder.join("being-opened.txt"),
            ..Self::default()
        }
    }

    /// What a hideGit that is no more was opening. It is there until this one says
    /// something: without a GPU hideGit may start itself again before it does.
    pub fn left(&self) -> Vec<PathBuf> {
        let mut said = Vec::new();
        let read = File::open(&self.path).and_then(|mut file| {
            file.try_lock()?;
            file.read_to_end(&mut said)
        });
        if read.is_err() {
            return Vec::new();
        }
        // A hideGit before this one wrote lines.
        let end = if said.contains(&END) { END } else { b'\n' };
        let all = said.split(|byte| *byte == end);
        all.filter(|one| !one.is_empty()).map(path_of).collect()
    }

    /// `opening` is what is being opened now. Never fatal: it is a precaution.
    pub fn say(&mut self, opening: &[PathBuf]) {
        if self.says.as_deref() == Some(opening) {
            return;
        }
        let is_first = self.says.replace(opening.to_vec()).is_none();
        if opening.is_empty() {
            // Gone before the lock is, or another hideGit would believe it.
            if self.file.is_some() || (is_first && !self.left().is_empty()) {
                let _ = fs::remove_file(&self.path);
            }
            self.file = None;
        } else if let Err(error) = self.write(opening) {
            tracing::warn!(%error, "what is being opened could not be written down");
        }
    }

    fn write(&mut self, opening: &[PathBuf]) -> io::Result<()> {
        if self.file.is_none() {
            fs::create_dir_all(self.path.parent().unwrap_or(Path::new("")))?;
            let mut options = OpenOptions::new();
            let options = options.read(true).write(true).create(true).truncate(false);
            let file = options.open(&self.path)?;
            // Another hideGit has it, and there is one file for all of them.
            file.try_lock()?;
            self.file = Some(file);
        }
        if let Some(file) = &mut self.file {
            file.set_len(0)?;
            file.rewind()?;
            for path in opening {
                file.write_all(path.as_os_str().as_encoded_bytes())?;
                file.write_all(&[END])?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_hidegit_that_is_no_more_was_opening_is_left() {
        let folder = tempfile::tempdir().unwrap();
        let of = || Mark::in_folder(folder.path());
        let paths = ["/one", "/a folder/two"].map(PathBuf::from);
        assert!(of().left().is_empty());

        let mut open = of();
        open.say(&paths);
        assert!(of().left().is_empty(), "it is open");
        // As the system does when a program ends.
        drop(open);
        assert_eq!(of().left(), paths);
        assert_eq!(of().left(), paths, "it may start itself again");
        of().say(&[]);
        assert!(of().left().is_empty(), "once");

        let mut open = of();
        open.say(&paths);
        open.say(&paths[1..]);
        drop(open);
        assert_eq!(of().left(), paths[1..]);

        let mut open = of();
        open.say(&paths);
        open.say(&[]);
        drop(open);
        assert!(of().left().is_empty(), "they opened");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_of_any_name_is_known_again() {
        use std::os::unix::ffi::OsStrExt as _;
        let folder = tempfile::tempdir().unwrap();
        let of = || Mark::in_folder(folder.path());
        let paths = [&b"/two\nlines"[..], b"/not \xff text"];
        let paths = paths.map(|path| PathBuf::from(std::ffi::OsStr::from_bytes(path)));
        let mut open = of();
        open.say(&paths);
        drop(open);
        assert_eq!(of().left(), paths);

        fs::write(folder.path().join("being-opened.txt"), "/one\n/two\n").unwrap();
        assert_eq!(of().left(), ["/one", "/two"].map(PathBuf::from));
    }

    #[test]
    fn a_second_hidegit_leaves_the_file_to_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let of = || Mark::in_folder(folder.path());
        let (mut first, mut second) = (of(), of());
        first.say(&["/one".into()]);
        second.say(&["/two".into()]);
        second.say(&[]);
        drop(first);
        assert_eq!(of().left(), [PathBuf::from("/one")]);
    }
}
