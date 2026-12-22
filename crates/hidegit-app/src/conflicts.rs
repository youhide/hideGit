//! Reading a file in conflict, and writing back what was decided about it.
//!
//! Both are blocking.

use std::io::{Error, ErrorKind};
use std::path::Path;

use hidegit_core::GitBackend;
use hidegit_core::conflict::{self, ConflictFile};
use hidegit_core::error::GitError;

/// The file at `full`, taken apart by its markers.
pub fn read(full: &Path) -> Result<ConflictFile, GitError> {
    let content = std::fs::read_to_string(full)?;
    // It names the line, which is worth more to somebody looking at the file
    // than "could not read it".
    conflict::parse(&content).map_err(|error| {
        let error = format!("{}: {error}", full.display());
        GitError::Io(Error::new(ErrorKind::InvalidData, error))
    })
}

/// Writes `contents` over the file `read` was read from, and stages it, which is
/// what ends the conflict. A file that is not what it was then is left alone:
/// somebody else wrote it, and this knows nothing of what they wrote.
pub fn save(
    backend: &dyn GitBackend,
    workdir: &Path,
    path: &Path,
    read: &ConflictFile,
    contents: &str,
) -> Result<(), GitError> {
    let full = workdir.join(path);
    let same = match std::fs::read_to_string(&full) {
        Ok(now) => conflict::parse(&now).is_ok_and(|now| now == *read),
        // Deleted, or no longer text.
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => false,
        Err(error) => return Err(error.into()),
    };
    if !same {
        return Err(GitError::FileChanged(path.to_owned()));
    }
    std::fs::write(&full, contents)?;
    backend.stage(&[path])
}

#[cfg(test)]
mod tests {
    use hidegit_core::conflict::Resolution;
    use hidegit_core::fixture::fixture;
    use hidegit_core::ops::MergeOpts;

    use super::*;

    #[test]
    fn a_file_edited_elsewhere_is_not_written_over() {
        let repo = fixture()
            .edit("f.txt", "base\n", "base")
            .branch("side")
            .checkout("side")
            .edit("f.txt", "theirs\n", "theirs")
            .checkout("main")
            .edit("f.txt", "ours\n", "ours")
            .build();
        let backend = repo.backend();
        backend.merge("side", &MergeOpts::default()).unwrap();
        let (path, full) = (Path::new("f.txt"), repo.path().join("f.txt"));
        let file = read(&full).unwrap();
        let resolved = file.render(&[Resolution::Theirs]);
        let save = || save(&backend, repo.path(), path, &file, &resolved);
        let conflicts = || backend.status().unwrap().conflicted.len();
        let marked = std::fs::read(&full).unwrap();

        let more = [b"a line from an editor\n".as_slice(), &marked].concat();
        for edited in [more.as_slice(), b"settled there\n", b"\xff\xfe not text"] {
            std::fs::write(&full, edited).unwrap();
            assert!(matches!(save(), Err(GitError::FileChanged(at)) if at == path));
            assert_eq!(std::fs::read(&full).unwrap(), edited, "left as it was");
            assert_eq!(conflicts(), 1, "and not staged");
        }
        std::fs::remove_file(&full).unwrap();
        assert!(matches!(save(), Err(GitError::FileChanged(_))));
        assert!(!full.exists());

        // Saved again without a change, it is the file that was read.
        std::fs::write(&full, &marked).unwrap();
        save().unwrap();
        assert_eq!(std::fs::read(&full).unwrap(), b"theirs\n");
        assert_eq!(conflicts(), 0);
    }
}
