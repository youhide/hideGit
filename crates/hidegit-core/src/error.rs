//! The error taxonomy for repository access.
//!
//! Libraries return typed errors, never stringly-typed ones, because the UI
//! needs to distinguish "this is recoverable and here is the button that fixes
//! it" from "report this". See `docs/ARCHITECTURE.md#error-taxonomy`.

use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

use crate::model::{Conflict, ObjectId, RepoState};

/// Anything that can go wrong reading or writing a repository.
#[derive(Debug, Error)]
pub enum GitError {
    #[error("{} is not a Git repository", .0.display())]
    NotARepository(PathBuf),

    /// Git refuses it too, unless `safe.directory` has it.
    #[error("{} belongs to another user", .0.display())]
    NotOwned(PathBuf),

    /// `core.worktree` says so.
    #[error("the files of {} are in another folder", .0.display())]
    FilesElsewhere(PathBuf),

    /// No `git` on `PATH`. Checked once at startup so it surfaces as an
    /// actionable message rather than a mystery failure on the first push.
    #[error("no `git` binary was found on PATH")]
    GitNotFound,

    #[error("git {found} is too old; hideGit needs {required} or newer")]
    GitTooOld { found: Version, required: Version },

    #[error("reference not found: {0}")]
    RefNotFound(String),

    /// An expected outcome of merge and rebase, not a failure. It routes to
    /// the conflict resolution UI rather than to an error dialog.
    #[error("{} path(s) conflict", .0.len())]
    Conflict(Vec<Conflict>),

    /// Another Git process holds the index, or a killed one left the lock
    /// behind. Reported rather than silently deleted — removing a lock that a
    /// live process owns corrupts the index.
    #[error("the index is locked by {}", .0.display())]
    IndexLocked(PathBuf),

    /// Continue, abort or skip was asked for with nothing to continue.
    ///
    /// Reachable without a bug: the repository is shared with a terminal, so an
    /// operation the UI still shows as running can have been finished elsewhere
    /// between the panel rendering and the button being pressed.
    #[error("there is no operation in progress to continue or abort")]
    NothingInProgress(RepoState),

    /// Skip was asked for during a merge, which has a single step.
    ///
    /// Git's own refusal talks about `git merge` rather than about what the
    /// user clicked, so this says the useful thing instead.
    #[error("a merge has a single step, so there is nothing to skip; continue or abort it")]
    NotSkippable,

    /// Undoing was asked for on a commit it would not be harmless on.
    ///
    /// Reachable without a bug, because a terminal can commit or push between
    /// the button being drawn and being pressed.
    #[error(
        "only the last commit can be undone, while it has one parent and has not been pushed; \
         nothing was changed"
    )]
    NotUndoable,

    /// A file was about to be written over, and is not what was read before.
    #[error("{} has changed on disk since it was read; nothing was written", .0.display())]
    FileChanged(PathBuf),

    /// A side of a conflict was asked for that is not there, because a terminal
    /// settled it in the meantime.
    #[error("{} is no longer in conflict that way; nothing was changed", .0.display())]
    NoSuchSide(PathBuf),

    /// A file was to be put back where this is instead: a folder of its name, or a
    /// file where its folder was. Git would delete what is there without a word.
    #[error("{} is in the way, and would be deleted; nothing was changed", .0.display())]
    InTheWay(PathBuf),

    /// The list of a workspace cannot be read, so nothing is added to it.
    #[error("workspace.toml cannot be read")]
    BrokenList(String),

    /// Not a folder inside a workspace, or one that nobody would look into.
    #[error("{0} is not a place for a repository of a workspace")]
    BadPlace(String),

    /// A repository that cannot be moved into a workspace.
    #[error("{} cannot be moved; nothing was changed", .0.display())]
    Unmovable(PathBuf, crate::gather::Unmovable),

    /// Several commits to pick or revert, and one is a merge. Which side of it is
    /// meant is a question for that one alone.
    #[error("{} is a merge, and has to be picked or reverted on its own; nothing was changed", .0.short(7))]
    MergeAmongSeveral(ObjectId),

    /// A stash that a terminal dropped or popped in the meantime.
    #[error("that stash is no longer there; nothing was changed")]
    NoSuchStash,

    /// Lines were picked in a diff that leaves out changes of whitespace. A patch made of
    /// it would not apply, or would put lines in the wrong place.
    #[error(
        "the diff of {} leaves out changes of whitespace, so no part of it can be taken; \
         nothing was changed", .0.display()
    )]
    AbridgedDiff(PathBuf),

    /// A file that would be shown whole, and is too big for that.
    #[error("the file is too large to show: {bytes} bytes")]
    TooLarge { bytes: u64 },

    #[error(transparent)]
    Auth(#[from] AuthError),

    /// A long operation the user stopped.
    ///
    /// Not a failure — it is what was asked for — so the UI reports it silently
    /// unless `stale_lock` is set. Killing `git` mid-write can leave `index.lock`
    /// behind, and hideGit names it rather than deleting it: the lock may equally
    /// belong to a process that is still running.
    #[error("the operation was cancelled")]
    Cancelled { stale_lock: Option<PathBuf> },

    /// A push that replaces what is there was refused, because that has commits this
    /// branch never had. `said` is what Git said.
    #[error("the remote has commits that this push would throw away")]
    LeaseRefused { said: String },

    /// A commit or a tag has to be signed, and was not. There is none then.
    #[error(transparent)]
    Signing(#[from] SigningError),

    /// A `git` invocation exited non-zero. Carries the argument vector and
    /// Git's own stderr, so a bug report contains what is needed to reproduce
    /// it and the UI can show Git's message verbatim instead of paraphrasing.
    #[error("git {} failed: {stderr}", argv.join(" "))]
    Command {
        argv: Vec<String>,
        /// `None` when the process was killed by a signal.
        status: Option<i32>,
        stderr: String,
    },

    /// A failure from gitoxide.
    ///
    /// `gix` has no single crate-wide error type — each operation has its own —
    /// so the source is boxed and `context` names the operation that failed.
    #[error("{context}")]
    Gix {
        context: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error(transparent)]
    Io(#[from] std::io::Error),

    /// A `GitBackend` method whose milestone has not landed.
    ///
    /// The trait carries its full signature from the start so the read/write
    /// split stays auditable in one file; the write half fills in from M2.
    #[error("{operation} is not implemented yet; it lands in {milestone}")]
    NotImplementedYet {
        operation: &'static str,
        milestone: &'static str,
    },
}

impl GitError {
    /// Wraps a gitoxide error, naming the operation that produced it.
    pub(crate) fn gix<E>(context: &'static str, source: E) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        GitError::Gix {
            context,
            source: Box::new(source),
        }
    }
}

/// Recognises, in a network command's stderr, a failure to prove who one is, or to
/// believe who the server is.
///
/// The point is to let the UI say what to do about it, which Git and `ssh` leave
/// out: they would have asked, in a terminal, and here there is none.
///
/// **Matching on Git's wording is a real maintenance cost.** Its messages are
/// good but they are not an interface, and they change. That is mitigated by
/// returning the original [`GitError::Command`] untouched whenever nothing
/// matches: a phrase hideGit stops recognising degrades to "here is exactly what
/// git said", which is never wrong, rather than to a confident wrong diagnosis.
///
/// `remote` may be empty, for `git fetch --all` and submodules. Which one it was is
/// then in what Git said.
pub(crate) fn classify_remote_failure(remote: &str, error: GitError) -> GitError {
    let GitError::Command { stderr, .. } = &error else {
        return error;
    };

    let Some(problem) = recognise(stderr) else {
        return error;
    };
    let failed = stderr.lines().find_map(|line| {
        let of_a_submodule = line
            .strip_prefix("fatal: clone of '")
            .and_then(|rest| Some(rest.split_once("' into submodule path")?.0));
        of_a_submodule
            .or_else(|| line.strip_prefix("error: could not fetch "))
            .or_else(|| line.strip_prefix("error: Could not fetch "))
    });
    let remote = if remote.is_empty() {
        failed.unwrap_or_default().trim()
    } else {
        remote
    };
    AuthError {
        problem,
        remote: remote.to_owned(),
        said: stderr.clone(),
    }
    .into()
}

/// Why something could not be signed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{problem}")]
pub struct SigningError {
    pub problem: SigningProblem,
    /// Everything Git and the program that signs said.
    pub said: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SigningProblem {
    /// The key has a passphrase, and nobody could be asked for it.
    #[error("the signing key needs its passphrase, and nothing could ask for it")]
    Locked,
    #[error("that is not the passphrase of the signing key")]
    WrongPassphrase,
    /// None is set, or the one that is set is not there or not in the agent.
    #[error("there is no key to sign with")]
    NoKey,
    /// `gpg`, or whatever is set in its place.
    #[error("the program that signs could not be started")]
    NoProgram,
    #[error("it could not be signed")]
    Other,
}

/// Recognises that something was not signed. `signs` says whether it had to be: Git's
/// own words for that are also those for a full disk.
///
/// Like [`classify_remote_failure`] this goes by words, and what it does not know stays
/// as it is.
pub(crate) fn classify_signing_failure(signs: bool, error: GitError) -> GitError {
    use SigningProblem as P;

    let GitError::Command { stderr, .. } = &error else {
        return error;
    };
    let says = |words: &str| stderr.contains(words);
    let by_gpg = says("gpg failed to sign the data");
    let is_disk = says("unable to write") || says("No space left") || says("unable to create");
    let not_written = says("failed to write commit object") || says("unable to sign the tag");
    if !by_gpg && !(signs && not_written && !is_disk) && !says("defaultKeyCommand needs to be") {
        return error;
    }
    // In the window of `gpg`, which is as good as in one of hideGit's.
    if says("Operation cancelled") {
        return GitError::Cancelled { stale_lock: None };
    }
    let problem = if says("cannot exec ") || says("cannot run ") {
        P::NoProgram
    } else if says("ssh_askpass: exec")
        || says("No pinentry")
        || says("Inappropriate ioctl for device")
    {
        P::Locked
    } else if says("incorrect passphrase supplied") || says("Bad passphrase") {
        P::WrongPassphrase
    } else if says("No secret key")
        || says("Couldn't load public key")
        || says("No private key found")
        || says("Couldn't get agent socket")
        || says("Couldn't find key in agent")
        || says("defaultKeyCommand needs to be")
        || says("signingKey needs to be set")
    {
        P::NoKey
    } else {
        P::Other
    };
    SigningError {
        problem,
        said: stderr.clone(),
    }
    .into()
}

fn recognise(stderr: &str) -> Option<AuthProblem> {
    use AuthProblem as P;

    // The first that is there counts: a changed host key is also one that could not
    // be verified, and a locked key also one that was refused.
    const WORDS: &[(&str, P)] = &[
        ("REMOTE HOST IDENTIFICATION HAS CHANGED", P::ChangedHost),
        ("Host key verification failed", P::UnknownHost),
        // It looked for somebody to ask, and there is nobody.
        ("ssh_askpass: exec", P::KeyLocked),
        ("Permission denied (", P::KeyRefused),
        // `GIT_TERMINAL_PROMPT=0` is set on every invocation precisely so a missing
        // credential fails fast instead of hanging on a prompt nobody can see. These
        // are the shapes that failure takes.
        ("terminal prompts disabled", P::NoCredentials),
        ("could not read Username", P::NoCredentials),
        ("could not read Password", P::NoCredentials),
        ("no askpass", P::NoCredentials),
        ("Authentication failed", P::Rejected),
        ("Invalid username or token", P::Rejected),
        ("access denied or repository not exported", P::Rejected),
        // Of the libraries Git is built with: OpenSSL and the system's, GnuTLS.
        ("SSL certificate problem", P::Certificate),
        ("server certificate verification failed", P::Certificate),
        ("SSL certificate verification failed", P::Certificate),
    ];
    let known = WORDS.iter().find(|(words, _)| stderr.contains(words));
    known.map(|(_, problem)| *problem)
}

/// Whether a command failed because a user name or a password was wrong.
pub(crate) fn is_wrong_password(error: &GitError) -> bool {
    let GitError::Command { stderr, .. } = error else {
        return false;
    };
    matches!(recognise(stderr), Some(AuthProblem::Rejected))
}

/// Why a remote could not be reached with what there is to prove.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{}", problem.about(remote))]
pub struct AuthError {
    pub problem: AuthProblem,
    /// Its name, or its URL while it is cloned. Empty when Git does not say.
    pub remote: String,
    /// Everything Git and `ssh` said.
    pub said: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthProblem {
    /// `git` wanted to ask for a name and a password, and there was no helper that
    /// knew them.
    NoCredentials,
    /// The name or the password was wrong.
    Rejected,
    /// The server takes none of the SSH keys it was offered. A key whose passphrase
    /// was asked for and not given is among those too.
    KeyRefused,
    /// The key has a passphrase, and there is no program to ask for it.
    KeyLocked,
    /// `ssh` has not seen the server before, and would have asked.
    UnknownHost,
    /// The server has another key than the one on record.
    ChangedHost,
    /// Nobody Git trusts vouches for the certificate of the server.
    Certificate,
}

impl AuthProblem {
    fn about(self, remote: &str) -> String {
        let remote = if remote.is_empty() {
            "the remote"
        } else {
            remote
        };
        match self {
            Self::NoCredentials => {
                format!("{remote} asks for a password, and no credential helper has one")
            }
            Self::Rejected => format!("{remote} did not accept the user name or the password"),
            Self::KeyRefused => format!("{remote} accepted none of your SSH keys"),
            Self::KeyLocked => format!("the SSH key for {remote} needs its passphrase"),
            Self::UnknownHost => format!("ssh does not know the server of {remote} yet"),
            Self::ChangedHost => {
                format!("the server of {remote} has another key than the one ssh knows")
            }
            Self::Certificate => format!("the certificate of {remote} cannot be verified"),
        }
    }
}

/// A three-component version number, as reported by `git --version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(stderr: &str) -> GitError {
        GitError::Command {
            argv: vec!["push".to_owned(), "origin".to_owned()],
            status: Some(128),
            stderr: stderr.to_owned(),
        }
    }

    fn problem(remote: &str, stderr: &str) -> (AuthProblem, String) {
        match classify_remote_failure(remote, failure(stderr)) {
            GitError::Auth(error) => {
                assert_eq!(error.said, stderr, "Git's words are kept");
                (error.problem, error.remote)
            }
            other => panic!("not recognised: {other:?}"),
        }
    }

    #[test]
    fn each_failure_to_get_in_is_told_from_the_others() {
        let denied = "git@example.invalid: Permission denied (publickey).\r\n\
                      fatal: Could not read from remote repository.\n";
        let nobody = "ssh_askpass: exec(/usr/bin/ssh-askpass): No such file or directory\r\n";
        for (stderr, expected) in [
            (
                "fatal: could not read Username for 'https://example.invalid': \
                 terminal prompts disabled\n",
                AuthProblem::NoCredentials,
            ),
            (
                "remote: Invalid username or token.\n\
                 fatal: Authentication failed for 'https://example.invalid'\n",
                AuthProblem::Rejected,
            ),
            (denied, AuthProblem::KeyRefused),
            (&format!("{nobody}{denied}"), AuthProblem::KeyLocked),
            (
                "Host key verification failed.\r\n",
                AuthProblem::UnknownHost,
            ),
            (
                "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\r\n\
                 Host key verification failed.\r\n",
                AuthProblem::ChangedHost,
            ),
            (
                "fatal: unable to access 'https://example.invalid/': \
                 SSL certificate problem: self-signed certificate\n",
                AuthProblem::Certificate,
            ),
        ] {
            assert_eq!(problem("origin", stderr), (expected, "origin".to_owned()));
        }
    }

    #[test]
    fn fetching_every_remote_names_the_one_that_failed() {
        let stderr = "fatal: could not read Username for 'https://example.invalid': \
                      terminal prompts disabled\nerror: could not fetch work\n";
        assert_eq!(problem("", stderr).1, "work");
    }

    #[test]
    fn an_unrecognised_failure_keeps_gits_own_words_rather_than_guessing() {
        // The load-bearing case: Git's wording is not an interface, so a phrase
        // hideGit does not know must degrade to the verbatim message instead of
        // being forced into an auth diagnosis it cannot support.
        let stderr = "error: failed to push some refs to 'https://example.invalid'\n\
                      hint: Updates were rejected because the tip of your current branch is behind\n";

        match classify_remote_failure("origin", failure(stderr)) {
            GitError::Command {
                argv,
                status,
                stderr: kept,
            } => {
                assert_eq!(argv, vec!["push", "origin"]);
                assert_eq!(status, Some(128));
                assert_eq!(kept, stderr, "stderr must survive verbatim");
            }
            other => panic!("expected the original Command error, got {other:?}"),
        }
    }

    #[test]
    fn only_a_command_failure_is_classified() {
        // A cancellation or an IO error is not a credential problem, and must
        // pass through untouched.
        let cancelled = classify_remote_failure(
            "origin",
            GitError::Cancelled {
                stale_lock: Some(PathBuf::from("/repo/.git/index.lock")),
            },
        );
        assert!(matches!(
            cancelled,
            GitError::Cancelled {
                stale_lock: Some(_)
            }
        ));
    }
}
