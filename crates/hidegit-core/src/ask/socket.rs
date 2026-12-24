//! A Unix socket, in a folder that only this user gets into.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use super::{SOON, random};

const PREFIX: &str = "hidegit-";

/// Where the folders for questions are made.
fn parent() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    runtime
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

pub(super) fn sweep() {
    // Not waited for: a folder for temporary files can have a great many.
    std::thread::spawn(|| sweep_in(&parent()));
}

/// Takes away the folders in `parent` that nobody answers in any more.
///
/// They are this user's, because nobody else gets into them. One without a socket
/// is left: another hideGit may be about to put it there.
fn sweep_in(parent: &Path) {
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let digits = name.to_str().and_then(|name| name.strip_prefix(PREFIX));
        let is_ours = digits.is_some_and(|digits| {
            digits.len() == 16 && digits.bytes().all(|b| b.is_ascii_hexdigit())
        });
        if !is_ours || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let socket = entry.path().join("ask");
        let gone = UnixStream::connect(&socket)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused);
        if gone {
            // Nothing else is ever in it, and if something is, it stays.
            let _ = std::fs::remove_file(&socket);
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

/// The folder goes with it.
pub(super) struct Listener {
    folder: PathBuf,
    listener: UnixListener,
}

impl Listener {
    pub(super) fn open() -> std::io::Result<Self> {
        let folder = parent().join(format!("{PREFIX}{}", random(8)?.as_str()));
        // Fails if anything is there, so it is this user's and nobody else's.
        std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
        let made = UnixListener::bind(folder.join("ask"))
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener));
        match made {
            Ok(listener) => Ok(Self { folder, listener }),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&folder);
                Err(error)
            }
        }
    }

    /// What [`connect`] needs to find it.
    pub(super) fn at(&self) -> OsString {
        self.folder.join("ask").into()
    }

    /// Whoever is there, and an error if nobody is.
    pub(super) fn accept(&self) -> std::io::Result<Caller> {
        let (stream, _) = self.listener.accept()?;
        // On a Mac it is as the listener was.
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(SOON))?;
        stream.set_write_timeout(Some(SOON))?;
        Ok(Caller(stream))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            tracing::warn!(%error, "a folder for questions is left behind");
        }
    }
}

/// An askpass, seen from hideGit.
pub(super) struct Caller(UnixStream);

impl Caller {
    /// Whether it still waits. It has nothing more to say, so there is only the end to
    /// be read.
    pub(super) fn is_there(&self) -> bool {
        let looked = self.0.set_nonblocking(true);
        let there = !matches!((&self.0).read(&mut [0]), Ok(0));
        looked.and_then(|()| self.0.set_nonblocking(false)).is_ok() && there
    }
}

impl Read for Caller {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(into)
    }
}

impl Write for Caller {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

pub(super) fn connect(at: &OsStr) -> std::io::Result<UnixStream> {
    UnixStream::connect(Path::new(at))
}

/// The process that wants to know.
pub(super) fn asker() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_killed_hidegit_left_is_taken_away_and_nothing_else() {
        let parent = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let folder = parent.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            folder
        };
        let killed = folder("hidegit-0123456789abcdef");
        drop(UnixListener::bind(killed.join("ask")).unwrap());
        let alive = folder("hidegit-0123456789abcde0");
        let _answers = UnixListener::bind(alive.join("ask")).unwrap();
        let begun = folder("hidegit-0123456789abcde1");
        let theirs = folder("hidegit-notes");
        drop(UnixListener::bind(theirs.join("ask")).unwrap());

        sweep_in(parent.path());
        assert!(!killed.exists());
        assert!(alive.join("ask").exists() && begun.exists() && theirs.join("ask").exists());
    }

    #[test]
    fn only_this_user_gets_into_the_folder() {
        use std::os::unix::fs::PermissionsExt as _;

        let listener = Listener::open().unwrap();
        let mode = std::fs::metadata(&listener.folder).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o700);
        let folder = listener.folder.clone();
        drop(listener);
        assert!(!folder.exists());
    }
}
