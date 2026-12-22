//! Commits and tags that have to be signed, and what is left when they cannot be.
//!
//! With `commit.gpgsign` set, Git signs whatever makes a commit, and stops in the
//! middle of it when that fails.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::error::{GitError, SigningProblem};
use hidegit_core::model::{ObjectId, RepoState};
use hidegit_core::ops::{
    CommitOpts, MergeOpts, MergeOutcome, RebaseAction, RebasePlan, RebaseStep, SequenceControl,
    SequenceOutcome, StartPoint, TagSpec,
};
use hidegit_core::reword::{self, Messages};

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    /// `main` with two commits, and `side` with two more from the first. Everything
    /// from here on has to be signed, with a key that works.
    fn signing() -> Option<Self> {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(repo.path()).unwrap();
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(repo.dir.path().join("key"))
            .status();
        if !made.is_ok_and(|made| made.success()) {
            eprintln!("skipped: ssh-keygen makes no keys here");
            return None;
        }
        // Signs as the real one does, until `fails` names the time that it does not.
        let program = repo.dir.path().join("signer");
        let script = "#!/bin/sh\n\
             cd \"$(dirname \"$0\")\" || exit 1\n\
             at=$(($(cat count) + 1)); echo $at > count\n\
             if [ \"$at\" -ge \"$(cat fails)\" ]; then echo 'the card is not there' >&2; exit 1; fi\n\
             exec ssh-keygen \"$@\"\n";
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        repo.fails_at(1_000);
        repo.sh("git init -q -b main . && git config user.name T
             git config user.email t@example.invalid
             echo 1 > a && git add . && git commit -qm one && git switch -qc side
             echo 2 > b && git add . && git commit -qm side1
             echo 3 > c && git add . && git commit -qm side2
             git switch -q main && echo 4 > d && git add . && git commit -qm main2
             git config gpg.format ssh && git config user.signingKey \"$PWD/../key\"
             git config gpg.ssh.program \"$PWD/../signer\"
             git config commit.gpgSign true && git config tag.gpgSign true");
        Some(repo)
    }

    /// Inside the temporary folder, so that a script has room beside it.
    fn path(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    /// From the `time`th signature on, there is none.
    fn fails_at(&self, time: u32) {
        std::fs::write(self.dir.path().join("fails"), time.to_string()).unwrap();
        std::fs::write(self.dir.path().join("count"), "0").unwrap();
    }

    fn sh(&self, script: &str) -> String {
        let out = Command::new("sh")
            .args(["-ec", script])
            .current_dir(self.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}\n{said}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }

    fn backend(&self) -> HybridBackend {
        HybridBackend::open(&self.path()).unwrap()
    }

    fn id(&self, name: &str) -> ObjectId {
        ObjectId::from_hex(&self.sh(&format!("git rev-parse '{name}^{{commit}}'"))).unwrap()
    }

    fn status(&self) -> String {
        self.sh("git status --porcelain")
    }

    /// The subjects from `HEAD` on, and that each of the first `new` is signed.
    fn signed(&self, new: usize) -> Vec<String> {
        for at in 0..new {
            let commit = self.sh(&format!("git cat-file commit HEAD~{at}"));
            assert!(commit.contains("gpgsig "), "HEAD~{at} is not: {commit}");
        }
        let log = self.sh("git log --first-parent --format=%s");
        log.lines().map(str::to_owned).collect()
    }

    /// Goes on as somebody does who has found the key.
    fn goes_on(&self) {
        self.fails_at(1_000);
        let went = self.backend().control_sequence(SequenceControl::Continue);
        assert_eq!(went.unwrap(), SequenceOutcome::DONE);
        assert_eq!(self.status(), "");
    }
}

#[track_caller]
fn unsigned<T: std::fmt::Debug>(outcome: Result<T, GitError>) {
    match outcome {
        Err(GitError::Signing(error)) => {
            assert_eq!(error.problem, SigningProblem::Other);
            assert!(error.said.contains("the card is not there"), "{error:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// Git before 2.50 or so makes the tag all the same, without the signature, and says
/// that it went well.
#[test]
fn a_tag_that_could_not_be_signed_is_not_made() {
    let Some(repo) = Repo::signing() else { return };
    let tag = TagSpec {
        name: "v1".to_owned(),
        at: StartPoint::Head,
        message: Some("the first".to_owned()),
    };
    repo.fails_at(1);
    unsigned(repo.backend().create_tag(&tag));
    assert_eq!(repo.sh("git tag --list"), "");
    repo.fails_at(1_000);
    repo.backend().create_tag(&tag).unwrap();
    assert!(
        repo.sh("git cat-file tag v1")
            .contains("BEGIN SSH SIGNATURE")
    );
}

/// A certificate or a whole signature in the message made it pass for a signed one.
#[test]
fn a_signature_in_the_message_of_a_tag_is_not_that_of_the_tag() {
    let Some(repo) = Repo::signing() else { return };
    for pasted in [
        "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----",
        "-----BEGIN SSH SIGNATURE-----\nU1NI\n-----END SSH SIGNATURE-----",
    ] {
        let tag = TagSpec {
            name: "v1".to_owned(),
            at: StartPoint::Head,
            message: Some(format!("the first\n\n{pasted}\n\nas agreed")),
        };
        repo.fails_at(1);
        unsigned(repo.backend().create_tag(&tag));
        assert_eq!(repo.sh("git tag --list"), "");
        repo.fails_at(1_000);
        repo.backend().create_tag(&tag).unwrap();
        repo.sh("git tag -d v1");
    }
}

#[test]
fn a_commit_that_could_not_be_signed_leaves_everything_as_it_was() {
    let Some(repo) = Repo::signing() else { return };
    repo.sh("echo x > a && git add a && echo y > a && echo z > new");
    let before = (repo.status(), repo.id("HEAD"));
    repo.fails_at(1);
    for amend in [false, true] {
        let opts = CommitOpts {
            amend,
            ..CommitOpts::default()
        };
        unsigned(repo.backend().create_commit("mine", opts));
        assert_eq!((repo.status(), repo.id("HEAD")), before);
    }
    repo.fails_at(1_000);
    let made = repo.backend().create_commit("mine", CommitOpts::default());
    made.unwrap();
    assert_eq!(repo.signed(1), ["mine", "main2", "one"]);
}

#[test]
fn a_merge_that_could_not_be_signed_goes_on() {
    let Some(repo) = Repo::signing() else { return };
    repo.fails_at(1);
    unsigned(repo.backend().merge("side", &MergeOpts::default()));
    assert_eq!(repo.backend().repo_state().unwrap(), RepoState::Merging);
    unsigned(repo.backend().control_sequence(SequenceControl::Continue));
    repo.goes_on();
    assert_eq!(repo.signed(1), ["Merge branch 'side'", "main2", "one"]);

    repo.sh("git reset -q --hard HEAD~1");
    let merged = repo.backend().merge("side", &MergeOpts::default());
    assert!(matches!(merged, Ok(MergeOutcome::Merged(_))));
    repo.signed(1);
}

#[test]
fn a_cherry_pick_that_could_not_be_signed_goes_on() {
    for time in [1, 2] {
        let Some(repo) = Repo::signing() else { return };
        repo.fails_at(time);
        let picks = [repo.id("side~1"), repo.id("side")];
        unsigned(repo.backend().cherry_pick(&picks));
        let state = repo.backend().repo_state().unwrap();
        assert_eq!(state, RepoState::CherryPicking);
        repo.goes_on();
        assert_eq!(repo.signed(2), ["side2", "side1", "main2", "one"]);
    }
}

/// Git remembers a revert of one commit only when it stops for a conflict. Of this one
/// there would be nothing but changes in the index that nobody made.
#[test]
fn a_revert_that_could_not_be_signed_leaves_nothing_or_goes_on() {
    let Some(repo) = Repo::signing() else { return };
    repo.sh("echo mine >> a");
    let before = repo.status();
    repo.fails_at(1);
    unsigned(repo.backend().revert(&[repo.id("HEAD")]));
    assert_eq!(repo.backend().repo_state().unwrap(), RepoState::Clean);
    assert_eq!(repo.status(), before);
    assert_eq!(repo.sh("cat a d"), "1\nmine\n4");

    for time in [1, 2] {
        let Some(repo) = Repo::signing() else { return };
        repo.sh("git switch -q side");
        repo.fails_at(time);
        unsigned(repo.backend().revert(&[repo.id("side"), repo.id("side~1")]));
        assert_eq!(repo.backend().repo_state().unwrap(), RepoState::Reverting);
        repo.goes_on();
        assert_eq!(repo.signed(2)[0], "Revert \"side1\"");
        assert_eq!(repo.sh("ls"), "a");
    }
}

#[test]
fn a_rebase_that_could_not_be_signed_goes_on() {
    for time in [1, 2] {
        let Some(repo) = Repo::signing() else { return };
        repo.sh("git switch -q side");
        repo.fails_at(time);
        unsigned(repo.backend().rebase("main", &RebasePlan::Ordinary));
        assert_eq!(repo.backend().repo_state().unwrap(), RepoState::Rebasing);
        repo.goes_on();
        assert_eq!(repo.signed(2), ["side2", "side1", "main2", "one"]);
    }
}

#[test]
fn a_rebase_with_a_plan_goes_on_from_each_of_its_steps() {
    use RebaseAction as A;

    for (second, message) in [
        (A::Fixup, "side1"),
        (A::Squash, "side1\n\nside2"),
        (A::Pick, "side2"),
    ] {
        for time in 1..=3 {
            let Some(repo) = Repo::signing() else { return };
            repo.sh("git switch -q side");
            let step = |action, name| RebaseStep {
                action,
                commit: repo.id(name),
            };
            let plan = RebasePlan::Steps(vec![step(A::Pick, "side~1"), step(second, "side")]);
            repo.fails_at(time);
            match repo.backend().rebase("main", &plan) {
                // It takes two signatures, or a third for the message of a squash.
                Ok(SequenceOutcome::Completed(_)) => assert_eq!(time, 3),
                outcome => {
                    unsigned(outcome);
                    repo.goes_on();
                }
            }
            let what = format!("{second:?}, the {time}. signature");
            assert_eq!(repo.sh("git log -1 --format=%B"), message, "{what}");
            assert_eq!(repo.sh("ls"), "a\nb\nc\nd", "{what}");
            repo.signed(1);
        }
    }
}

/// What somebody has settled is in the index, and must not go with what Git put there.
#[test]
fn a_conflict_that_was_settled_stays_settled() {
    let Some(repo) = Repo::signing() else { return };
    repo.sh("git config commit.gpgSign false
             echo ours > a && git commit -qam ours && git switch -q side
             echo theirs > a && git commit -qam theirs && git config commit.gpgSign true");
    let outcome = repo.backend().rebase("main", &RebasePlan::Ordinary);
    assert!(matches!(outcome, Ok(SequenceOutcome::Stopped { .. })));
    repo.sh("echo both > a && git add a");
    repo.fails_at(1);
    unsigned(repo.backend().control_sequence(SequenceControl::Continue));
    assert_eq!(repo.sh("cat a"), "both");
    repo.goes_on();
    assert_eq!(repo.sh("cat a"), "both");
    assert_eq!(repo.signed(1)[0], "theirs");
}

#[test]
fn a_key_that_is_not_there_is_named() {
    let Some(repo) = Repo::signing() else { return };
    // Set here too, because whoever runs this can have others for all repositories.
    repo.sh("git config gpg.ssh.program ssh-keygen
             git config user.signingKey /nowhere/key && echo x > a && git add a");
    let commit = || repo.backend().create_commit("mine", CommitOpts::default());
    let problem = || match commit() {
        Err(GitError::Signing(error)) => error.problem,
        other => panic!("{other:?}"),
    };
    assert_eq!(problem(), SigningProblem::NoKey);
    repo.sh("git config user.signingKey ''");
    assert_eq!(problem(), SigningProblem::NoKey);
    repo.sh("git config gpg.ssh.program /nowhere/ssh-keygen
             git config user.signingKey \"$PWD/../key\"");
    assert_eq!(problem(), SigningProblem::NoProgram);
}

/// Nobody is there to type the passphrase, and it says so instead of waiting.
#[test]
fn gpg_that_cannot_ask_fails_soon() {
    let Some(repo) = Repo::signing() else { return };
    // The socket of its agent has to fit in a hundred characters.
    let home = tempfile::Builder::new().prefix("gpg").tempdir().unwrap();
    std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let agent = "pinentry-program /nowhere/pinentry\n";
    std::fs::write(home.path().join("gpg-agent.conf"), agent).unwrap();
    let gpg = |arguments: &[&str]| {
        let mut gpg = Command::new("gpg");
        gpg.arg("--homedir")
            .arg(home.path())
            .args(["--batch", "--quiet"]);
        gpg.args(arguments).output()
    };
    let made = gpg(&[
        "--pinentry-mode=loopback",
        "--passphrase=open sesame",
        "--quick-generate-key",
        "T <t@example.invalid>",
        "ed25519",
        "sign",
    ]);
    if !made.is_ok_and(|made| made.status.success()) {
        eprintln!("skipped: there is no gpg that makes a key here");
        return;
    }
    // What was typed for the key is not remembered.
    let forget = || {
        let mut kill = Command::new("gpgconf");
        kill.arg("--homedir")
            .arg(home.path())
            .args(["--kill", "all"]);
        kill.status().unwrap();
    };
    forget();
    let program = repo.dir.path().join("gpg");
    let script = format!(
        "#!/bin/sh\nexec gpg --homedir '{}' \"$@\"\n",
        home.path().display()
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    repo.sh(
        "git config gpg.format openpgp && git config gpg.program \"$PWD/../gpg\"
             git config user.signingKey t@example.invalid && echo x > a && git add a",
    );
    let since = Instant::now();
    let commit = repo.backend().create_commit("mine", CommitOpts::default());
    forget();
    match commit {
        Err(GitError::Signing(error)) => assert_eq!(error.problem, SigningProblem::Locked),
        other => panic!("{other:?}"),
    }
    // Generous: a computer with other work takes long to start each of them.
    assert!(since.elapsed() < Duration::from_secs(90));
}

/// Rewording takes a commit more: Git's, and then the one with the new message.
#[test]
fn a_new_message_is_not_lost_with_the_signature() {
    for time in 1..=3 {
        let Some(repo) = Repo::signing() else { return };
        repo.sh("git switch -q side");
        let (first, second) = (repo.id("side~1"), repo.id("side"));
        let step = |action, commit| RebaseStep { action, commit };
        let plan = RebasePlan::Steps(vec![
            step(RebaseAction::Reword, first),
            step(RebaseAction::Pick, second),
        ]);
        let messages = Messages::from([(first, "#1 renamed".to_owned())]);
        repo.fails_at(time);
        unsigned(reword::rebase(&repo.backend(), "main", &plan, &messages));
        repo.fails_at(1_000);
        let went = reword::control(&repo.backend(), SequenceControl::Continue, &messages);
        assert_eq!(went.unwrap(), SequenceOutcome::DONE, "{time}");
        assert_eq!(
            repo.signed(2),
            ["side2", "#1 renamed", "main2", "one"],
            "{time}"
        );
    }
}
