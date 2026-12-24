//! Git and `ssh` start hideGit to ask, the way they do on every system, without a server.
//!
//! What a server is needed for is in `asking.rs`, which does not run on Windows. Everything
//! here goes through Git's own shell and programs, so there it goes the way of Git for
//! Windows. See ADR-0013 and ADR-0019.

mod somebody;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use hidegit_core::ask::{self, Answer, Wanted};
use hidegit_core::error::GitError;
use hidegit_core::ops::{CancelToken, CommitOpts, FetchOpts};
use hidegit_core::{GitBackend as _, HybridBackend};
use somebody::{Started, given, ran_without_own};

const PASSPHRASE: &str = "a locked pass";

/// A repository with nothing in it but what a commit needs.
struct Here(tempfile::TempDir);

impl Here {
    fn new() -> Self {
        let here = Self(tempfile::tempdir().unwrap());
        here.git(&["init", "-q", "-b", "main", "."]);
        for (name, value) in [
            ("user.name", "T"),
            ("user.email", "t@example.invalid"),
            // Not the one of this machine, which can have a window of its own.
            ("credential.helper", ""),
            ("commit.gpgSign", "false"),
        ] {
            here.git(&["config", "--add", name, value]);
        }
        here
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// As Git writes it on every system.
    fn slashed(path: PathBuf) -> String {
        path.to_str().unwrap().replace('\\', "/")
    }

    fn git(&self, arguments: &[&str]) -> String {
        let out = Command::new("git")
            .args(arguments)
            .current_dir(self.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{arguments:?}\n{said}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }

    /// Fetches with `script` in the place of `ssh`, which reaches nobody. What it says is
    /// what comes back.
    fn fetch(&self, script: &str, started: &Started) -> String {
        // In a folder with a space, like the one hideGit is installed in.
        let folder = self.path().join(".git/not ssh");
        std::fs::create_dir_all(&folder).unwrap();
        let ssh = folder.join("ssh.sh");
        std::fs::write(&ssh, script).unwrap();
        let command = format!("sh '{}'", Self::slashed(ssh));
        self.git(&["config", "core.sshCommand", &command]);
        self.git(&["config", "ssh.variant", "simple"]);
        self.git(&["config", "remote.origin.url", "ssh://far.invalid/r"]);
        self.git(&["config", "remote.origin.fetch", "+refs/heads/*:refs/x/*"]);
        let backend = HybridBackend::open(self.path()).unwrap();
        match backend.fetch(
            "origin",
            &FetchOpts::default(),
            started,
            &CancelToken::new(),
        ) {
            Err(GitError::Command { stderr, .. }) => stderr,
            Err(GitError::Auth(error)) => error.said,
            other => panic!("{other:?}"),
        }
    }
}

/// `ssh` asks up to three times for the passphrase of a key. That it is the same one asking
/// has to be seen, or it gets the wrong answer three times.
#[test]
fn an_ssh_that_asks_again_is_answered_again() {
    if ran_without_own() {
        return;
    }
    let here = Here::new();
    let answers = Mutex::new(vec!["right \u{e4}", "wrong"]);
    let started = Started::by(move |_, _| given(answers.lock().unwrap().pop().unwrap()));
    let said = here.fetch(
        "q=\"Enter passphrase for key '/c/Users/ana/my key': \"
         { \"$SSH_ASKPASS\" \"$q\"; \"$SSH_ASKPASS\" \"$q\"; :; } | sed 's/$/]/; s/^/got [/' >&2
         exit 1",
        &started,
    );
    assert!(said.contains("got [wrong]\n"), "{said}");
    assert!(said.contains("got [right \u{e4}]\n"), "{said}");
    let asked = started.asked();
    let again: Vec<_> = asked.iter().map(|question| question.again).collect();
    assert_eq!(again, [false, true], "{asked:?}");
    for question in asked {
        assert_eq!(question.wanted, Wanted::Passphrase);
        assert!(question.said.contains("/ana/my key"), "{question:?}");
    }
}

#[test]
fn git_asks_only_what_no_helper_knows() {
    if ran_without_own() {
        return;
    }
    let here = Here::new();
    let script = "printf 'protocol=https\\nhost=far.invalid\\n\\n' | git credential fill >&2
         exit 1";
    let answers = || {
        Started::by(|question, _| match question.wanted {
            Wanted::UserName => given("ana"),
            Wanted::Password => given("typed"),
            _ => Answer::Cancelled,
        })
    };
    let started = answers();
    let said = here.fetch(script, &started);
    assert!(said.contains("username=ana\npassword=typed\n"), "{said}");
    assert_eq!(started.asked().len(), 2);

    let helper = "!f() { echo username=ana; echo password=known; }; f";
    here.git(&["config", "--add", "credential.helper", helper]);
    let started = answers();
    let said = here.fetch(script, &started);
    assert!(said.contains("password=known"), "{said}");
    assert_eq!(started.asked(), []);
}

/// In the environment, as Git Bash and some editors have one.
#[test]
fn an_askpass_of_ones_own_stays() {
    const OWN: &str = "an-askpass-of-ones-own";
    if std::env::var_os("SSH_ASKPASS").is_none_or(|own| own != OWN) {
        let this = std::thread::current();
        let again = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", this.name().unwrap(), "--nocapture"])
            .env("SSH_ASKPASS", OWN)
            .env_remove("GIT_ASKPASS")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&again.stdout);
        assert!(again.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        return;
    }
    let here = Here::new();
    let started = Started::by(|_, _| Answer::Cancelled);
    let said = here.fetch(
        "echo \"asks [$SSH_ASKPASS] [$HIDEGIT_ASK_AT]\" >&2; exit 1",
        &started,
    );
    assert!(said.contains(&format!("asks [{OWN}] []")), "{said}");
    assert_eq!(started.asked(), []);
}

/// Nothing that only looks like it: the `ssh-keygen` that Git has, and a key that is locked.
#[test]
fn the_real_ssh_keygen_gets_the_passphrase_of_a_locked_key() {
    if ran_without_own() {
        return;
    }
    let here = Here::new();
    let key = Here::slashed(here.path().join(".git/a key"));
    // Through Git, whose shell finds the one that comes with it.
    let makes = format!("alias.makes=!ssh-keygen -q -t ed25519 -N '{PASSPHRASE}' -f '{key}'");
    here.git(&["-c", &makes, "makes"]);
    for (name, value) in [
        ("gpg.format", "ssh"),
        ("gpg.ssh.program", "ssh-keygen"),
        ("user.signingKey", &key),
        ("commit.gpgSign", "true"),
    ] {
        here.git(&["config", name, value]);
    }
    let Started(conversation, asked) =
        Started::by(|question, _| given(if question.again { PASSPHRASE } else { "not it" }));
    let backend = HybridBackend::open(here.path()).unwrap();
    let opts = CommitOpts {
        allow_empty: true,
        ..CommitOpts::default()
    };
    let made = ask::during(conversation, || backend.create_commit("signed", opts));
    let asked = asked.lock().unwrap();
    assert!(made.is_ok(), "{made:?}, {asked:?}");
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked
            .iter()
            .all(|question| question.wanted == Wanted::Passphrase)
    );
    let commit = here.git(&["cat-file", "commit", "HEAD"]);
    assert!(commit.contains("BEGIN SSH SIGNATURE"), "{commit}");
}
