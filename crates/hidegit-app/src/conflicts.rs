//! Reading a file in conflict, and writing back what was decided about it.
//!
//! Both are blocking.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hidegit_core::GitBackend;
use hidegit_core::conflict::{self, ConflictFile, ConflictParseError};
use hidegit_core::error::GitError;
use hidegit_core::model::{ConflictKind, ObjectId, Stage, StageKind};
use hidegit_core::ops::Take;

use crate::preview::is_picture;

/// A file in conflict, as it can be settled.
#[derive(Debug)]
pub enum Opened {
    /// By choosing between lines.
    Parts(ConflictFile),
    /// By taking one side of it, or none.
    Whole(Whole),
}

/// A path in conflict that is settled as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Whole {
    pub path: PathBuf,
    pub kind: ConflictKind,
    /// What each side has there. Nothing where it has no such file.
    pub ours: Option<Version>,
    pub theirs: Option<Version>,
    pub disk: OnDisk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    File {
        bytes: u64,
        /// The content, when it is a picture that can be shown.
        picture: Option<Arc<Vec<u8>>>,
    },
    /// Git already merged this content into it, conflict markers and all, as it
    /// does with a file both sides renamed. It is no side to take.
    Marked,
    /// A link, and where it leads.
    Link(String),
    Submodule(ObjectId),
}

/// What the working directory has at the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnDisk {
    Nothing,
    /// Conflict markers to choose between.
    Parts,
    /// Conflict markers that do not add up, and why.
    Broken(String),
    /// Conflict markers in text that is not UTF-8. A choice between lines would
    /// write other bytes back.
    Encoded,
    /// Something with no markers in it, which can be staged as it is.
    Ready,
}

impl Whole {
    pub fn can_take(&self, take: Take) -> bool {
        let clean = |side: &Option<Version>| !matches!(side, None | Some(Version::Marked));
        match take {
            Take::Ours => clean(&self.ours),
            Take::Theirs => clean(&self.theirs),
            // With the file on both sides, nobody deleted it.
            Take::Neither => self.ours.is_none() || self.theirs.is_none(),
        }
    }
}

/// Reads the path in conflict, as parts when it has any and `whole` was not asked
/// for.
pub fn open(
    backend: &dyn GitBackend,
    workdir: &Path,
    path: &Path,
    kind: ConflictKind,
    whole: bool,
) -> Result<Opened, GitError> {
    let disk = match look(&workdir.join(path))? {
        Look::Text(Ok(file)) if file.conflict_count() == 0 => OnDisk::Ready,
        Look::Text(Ok(file)) if !whole => return Ok(Opened::Parts(file)),
        Look::Text(Ok(_)) => OnDisk::Parts,
        Look::Text(Err(why)) => OnDisk::Broken(why.to_string()),
        Look::Encoded => OnDisk::Encoded,
        Look::Other => OnDisk::Ready,
        Look::Nothing => OnDisk::Nothing,
    };
    let stages = backend.conflict_stages(path)?;
    let version = |stage: Option<Stage>| stage.map(|s| version(backend, path, s)).transpose();
    Ok(Opened::Whole(Whole {
        path: path.to_owned(),
        kind,
        ours: version(stages.ours)?,
        theirs: version(stages.theirs)?,
        disk,
    }))
}

/// Past this a file is not read to be looked at.
const MAX_READ: u64 = 20 * 1024 * 1024;

fn version(backend: &dyn GitBackend, path: &Path, stage: Stage) -> Result<Version, GitError> {
    let plain = Version::File {
        bytes: stage.bytes,
        picture: None,
    };
    let content = || Ok::<_, GitError>(backend.read_blob(stage.id)?.bytes);
    Ok(match stage.kind() {
        StageKind::Submodule => Version::Submodule(stage.id),
        StageKind::Link => Version::Link(String::from_utf8_lossy(&content()?).into_owned()),
        StageKind::File if stage.bytes > MAX_READ => plain,
        StageKind::File => {
            let content = content()?;
            if is_picture(path) {
                Version::File {
                    bytes: stage.bytes,
                    picture: Some(Arc::new(content)),
                }
            } else if marked(&content) {
                Version::Marked
            } else {
                plain
            }
        }
    })
}

/// Whether it has markers of a conflict, or something too close to them. They are
/// the same in any encoding that Git takes for text.
fn marked(content: &[u8]) -> bool {
    let text = String::from_utf8_lossy(content);
    !text.contains('\0') && conflict::parse(&text).map_or(true, |file| file.conflict_count() > 0)
}

enum Look {
    Nothing,
    Text(Result<ConflictFile, ConflictParseError>),
    /// Markers in text of another encoding.
    Encoded,
    /// Not text, or not even a file.
    Other,
}

/// What is at `full`. A link is not followed: what it leads to is another file,
/// and not in conflict.
fn look(full: &Path) -> Result<Look, GitError> {
    let found = match full.symlink_metadata() {
        Ok(found) => found,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Look::Nothing),
        Err(error) => return Err(error.into()),
    };
    if !found.is_file() {
        return Ok(Look::Other);
    }
    let content = std::fs::read(full)?;
    Ok(match str::from_utf8(&content) {
        // A zero byte is what Git tells the others by.
        Ok(text) if !text.contains('\0') => Look::Text(conflict::parse(text)),
        Err(_) if marked(&content) => Look::Encoded,
        _ => Look::Other,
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
    if !matches!(look(&full)?, Look::Text(Ok(now)) if now == *read) {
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

    fn opened(backend: &dyn GitBackend, workdir: &Path, path: &Path) -> Opened {
        let status = backend.status().unwrap();
        let kind = status.conflicted.iter().find(|c| c.path == path).unwrap();
        open(backend, workdir, path, kind.kind, false).unwrap()
    }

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
        let Opened::Parts(file) = opened(&backend, repo.path(), path) else {
            panic!("it has markers");
        };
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

    /// `f` as each of the two sides left it, and the merge stopped by it.
    fn merging(name: &str, theirs: &[u8], ours: &[u8]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
                .args(args)
                .current_dir(dir.path())
                .env("GIT_CONFIG_GLOBAL", "")
                .output();
            done.expect("git runs")
        };
        let commit = |content: &[u8]| {
            std::fs::write(dir.path().join(name), content).unwrap();
            git(&["add", "--all"]);
            git(&["commit", "-qm", "change"]);
        };
        git(&["init", "-qb", "main", "."]);
        commit(b"base\n");
        git(&["switch", "-qc", "side"]);
        commit(theirs);
        git(&["switch", "-q", "main"]);
        commit(ours);
        git(&["merge", "side"]);
        dir
    }

    fn whole(dir: &Path, name: &str) -> Whole {
        let backend = hidegit_core::HybridBackend::open(dir).unwrap();
        match opened(&backend, dir, Path::new(name)) {
            Opened::Whole(whole) => whole,
            Opened::Parts(file) => panic!("{file:?}"),
        }
    }

    #[test]
    fn what_has_no_lines_is_settled_whole() {
        let dir = merging("f.png", b"\x89PNG\0theirs", b"\x89PNG\0ours");
        let picture = whole(dir.path(), "f.png");
        assert_eq!(picture.disk, OnDisk::Ready);
        assert!(
            matches!(&picture.theirs, Some(Version::File { picture: Some(bytes), .. }) if bytes.ends_with(b"theirs"))
        );
        assert!(picture.can_take(Take::Ours) && picture.can_take(Take::Theirs));
        assert!(!picture.can_take(Take::Neither), "nobody deleted it");
    }

    #[test]
    fn a_text_file_can_be_settled_whole_when_asked() {
        let dir = merging("f.lock", b"theirs\n", b"ours\n");
        let backend = hidegit_core::HybridBackend::open(dir.path()).unwrap();
        let path = Path::new("f.lock");
        assert!(matches!(
            opened(&backend, dir.path(), path),
            Opened::Parts(_)
        ));
        let kind = ConflictKind::BothModified;
        let Ok(Opened::Whole(whole)) = open(&backend, dir.path(), path, kind, true) else {
            panic!("it was asked for whole");
        };
        // Staging it with its markers is not an offer.
        assert_eq!(whole.disk, OnDisk::Parts);
        assert_eq!(
            whole.theirs,
            Some(Version::File {
                bytes: 7,
                picture: None
            })
        );
    }

    #[test]
    fn markers_that_do_not_add_up_are_said_and_not_staged() {
        let dir = merging("f.txt", b"theirs\n", b"ours\n");
        std::fs::write(dir.path().join("f.txt"), "<<<<<<< HEAD\nours\n").unwrap();
        let broken = whole(dir.path(), "f.txt");
        assert!(matches!(&broken.disk, OnDisk::Broken(why) if why.contains("line 1")));

        // Settled by hand, it can be taken as it is.
        std::fs::write(dir.path().join("f.txt"), "by hand\n").unwrap();
        assert_eq!(whole(dir.path(), "f.txt").disk, OnDisk::Ready);
        std::fs::remove_file(dir.path().join("f.txt")).unwrap();
        assert_eq!(whole(dir.path(), "f.txt").disk, OnDisk::Nothing);
    }

    /// It cannot be shown line by line, and "use the file as it is" was offered:
    /// that would have committed the markers.
    #[test]
    fn markers_in_a_file_that_is_not_utf_8_are_still_markers() {
        let dir = merging("f.txt", b"caf\xe9 theirs\n", b"caf\xe9 ours\n");
        let latin = whole(dir.path(), "f.txt");
        assert_eq!(latin.disk, OnDisk::Encoded);
        assert!(latin.can_take(Take::Ours) && latin.can_take(Take::Theirs));

        std::fs::write(dir.path().join("f.txt"), b"caf\xe9 of both\n").unwrap();
        assert_eq!(whole(dir.path(), "f.txt").disk, OnDisk::Ready);
    }

    #[test]
    fn a_side_that_git_filled_with_markers_cannot_be_taken() {
        let dir = tempfile::tempdir().unwrap();
        let script = "git init -qb main . && git config user.name T && \
            git config user.email t@example.invalid && seq 20 > a && git add a && \
            git commit -qm b && git switch -qc side && git mv a c && \
            sed 's/^5$/five/' c > t && mv t c && git commit -qam c && \
            git switch -q main && git mv a b && sed 's/^5$/FIVE/' b > t && mv t b && \
            git commit -qam b; git merge side; true";
        let done = std::process::Command::new("sh")
            .args(["-c", script])
            .current_dir(dir.path())
            .output();
        assert!(done.expect("sh runs").status.success());
        let backend = hidegit_core::HybridBackend::open(dir.path()).unwrap();
        let path = Path::new("b");
        assert!(matches!(
            opened(&backend, dir.path(), path),
            Opened::Parts(_)
        ));
        let kind = ConflictKind::AddedByUs;
        let Ok(Opened::Whole(b)) = open(&backend, dir.path(), path, kind, true) else {
            panic!("it was asked for whole");
        };
        // Only on disk before Git 2.34, and then the side is as it was.
        let marked = b.ours == Some(Version::Marked);
        let stage = std::process::Command::new("git")
            .args(["show", ":2:b"])
            .current_dir(dir.path())
            .output();
        let stage = String::from_utf8(stage.expect("git runs").stdout).unwrap();
        assert!(stage.starts_with("1\n"));
        assert_eq!(marked, stage.contains("<<<<<<<"));
        assert_eq!(b.can_take(Take::Ours), !marked);
        assert!(b.theirs.is_none() && b.can_take(Take::Neither));

        let gone = whole(dir.path(), "a");
        assert_eq!(gone.disk, OnDisk::Nothing);
        assert!(gone.can_take(Take::Neither) && !gone.can_take(Take::Theirs));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        let dir = merging("target", b"base\n", b"base\n");
        std::os::unix::fs::symlink("target", dir.path().join("l")).unwrap();
        assert!(matches!(look(&dir.path().join("l")), Ok(Look::Other)));
    }
}
