//! Cloning a repository that is not open yet.
//!
//! Deliberately not a [`crate::GitBackend`] method: there is no repository for it
//! to be a method *on*. Keeping it out preserves what the trait means — the
//! things you can ask of an *open* repository — and keeps `open` the only way to
//! get a backend.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::error::{GitError, classify_remote_failure};
use crate::ops::{CancelToken, ProgressSink};
use crate::process::GitCommand;
use crate::redact::without_passwords;

/// Clones `url` into `into`, reporting progress and honouring cancellation.
///
/// Returns the path the working tree ended up at, which is what the caller opens.
///
/// `into` must not already exist. Checked here rather than left to `git`, because
/// "destination path already exists and is not an empty directory" is a message
/// about a path the user chose in a picker, and the answer is to pick another one.
pub fn clone_repository(
    url: &str,
    into: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<PathBuf, GitError> {
    let from = From {
        url,
        branch: None,
        is_typed: true,
    };
    clone_into(&from, into, progress, cancel)
}

/// Where a clone comes from.
pub(crate) struct From<'a> {
    pub(crate) url: &'a str,
    /// To check out instead of the one that the remote names.
    pub(crate) branch: Option<&'a str>,
    /// Whether a person typed or picked it. Git takes fewer kinds of addresses from
    /// anybody else.
    pub(crate) is_typed: bool,
}

/// The same, from more than an address.
pub(crate) fn clone_into(
    from: &From<'_>,
    into: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<PathBuf, GitError> {
    if into.exists() {
        return Err(GitError::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} already exists", into.display()),
        )));
    }

    // The parent has to exist for `git` to write into it; the picker gives a
    // directory the user chose, so this only creates the repository's own folder.
    if let Some(parent) = into.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    // A URL and a destination are both operands, and a URL beginning with `-` is
    // exactly the kind of thing `--` exists to stop being read as a flag. No
    // `cwd` is set: both paths are absolute and the process should not inherit a
    // working directory that happens to be inside another repository.
    let mut command = GitCommand::new("clone").arg("--progress");
    if !from.is_typed {
        command = command.env("GIT_PROTOCOL_FROM_USER", "0");
    }
    if let Some(branch) = from.branch {
        command = command.arg(format!("--branch={branch}"));
    }
    let command = command.operands([OsStr::new(from.url), into.as_os_str()]);

    command.run_streaming(progress, cancel).map_err(|error| {
        // Git takes this away itself when it is asked to stop, but not when it had
        // to be killed. It was not there before, so nothing in it is anybody's.
        if matches!(error, GitError::Cancelled { .. }) && into.exists() {
            let _ = std::fs::remove_dir_all(into);
        }
        classify_remote_failure(&without_passwords(from.url), error)
    })?;

    Ok(into.to_path_buf())
}

#[cfg(all(test, feature = "fixture"))]
mod tests {
    use super::*;
    use crate::ops::NoProgress;

    #[test]
    fn an_address_that_nobody_typed_is_no_path_of_this_machine() {
        let parent = tempfile::tempdir().unwrap();
        let from = crate::fixture::fixture().commit("a").build();
        let url = format!("file://{}", from.path().display());
        for (is_typed, name) in [(false, "one"), (true, "two")] {
            let from = From {
                url: &url,
                branch: None,
                is_typed,
            };
            let into = parent.path().join(name);
            let cloned = clone_into(&from, &into, &NoProgress, &CancelToken::new());
            assert_eq!((cloned.is_ok(), into.exists()), (is_typed, is_typed));
        }
    }

    #[test]
    fn a_destination_that_exists_is_refused_before_git_is_spawned() {
        let occupied = tempfile::tempdir().expect("a temporary directory");

        let error = clone_repository(
            "https://example.invalid/repo.git",
            occupied.path(),
            &NoProgress,
            &CancelToken::new(),
        )
        .expect_err("an existing destination must be refused");

        match error {
            GitError::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists),
            other => panic!("expected AlreadyExists, got {other:?}"),
        }
    }

    #[test]
    fn a_clone_cancelled_before_it_starts_never_touches_the_network() {
        let parent = tempfile::tempdir().expect("a temporary directory");
        let into = parent.path().join("repo");

        let cancel = CancelToken::new();
        cancel.cancel();

        // The URL is unreachable on purpose: if this returned anything other than
        // `Cancelled`, the pre-spawn check is not happening.
        let error = clone_repository(
            "https://example.invalid/repo.git",
            &into,
            &NoProgress,
            &cancel,
        )
        .expect_err("a cancelled clone must not run");

        assert!(matches!(error, GitError::Cancelled { .. }), "got {error:?}");
        assert!(!into.exists(), "nothing was created");
    }

    #[test]
    fn a_local_repository_clones_and_carries_its_history() {
        let source = crate::fixture::fixture().commit("A").commit("B").build();

        let parent = tempfile::tempdir().expect("a temporary directory");
        let into = parent.path().join("cloned");

        let cloned = clone_repository(
            &source.path().display().to_string(),
            &into,
            &NoProgress,
            &CancelToken::new(),
        )
        .expect("a local clone needs no credentials");

        assert_eq!(cloned, into);
        assert!(
            into.join(".git").is_dir(),
            "a working clone, not a bare one"
        );
        assert!(into.join("B.txt").is_file(), "the checkout happened");
    }
}
