//! What holds whatever is in a repository.

use std::path::Path;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::error::GitError;
use hidegit_core::fixture::{Repo, fixture};
use hidegit_core::model::{DiffTarget, FileDiffContent, LogPage, ObjectId, RevSpec};
use hidegit_core::ops::{CheckoutTarget, MergeOpts, RebasePlan, SequenceControl, SequenceOutcome};

fn id(repo: &Repo, revision: &str) -> ObjectId {
    ObjectId::from_hex(repo.git(["rev-parse", revision]).trim()).unwrap()
}

fn messages(repo: &Repo) -> Vec<String> {
    let log = repo.git(["log", "--format=%s"]);
    log.lines().map(str::to_owned).collect()
}

/// `side` and `origin/side`, each with a tag of its name on a commit called `other`.
fn with_a_tag_like_a_branch() -> Repo {
    let repo = fixture()
        .commit("base")
        .branch("side")
        .checkout("side")
        .commit("good")
        .checkout("main")
        .commit("ours")
        .branch("elsewhere")
        .checkout("elsewhere")
        .commit("other")
        .checkout("main")
        .build();
    repo.git(["update-ref", "refs/remotes/origin/side", "refs/heads/side"]);
    for tag in ["side", "origin/side"] {
        repo.git(["tag", tag, "elsewhere"]);
    }
    repo
}

#[test]
fn a_branch_is_merged_by_its_full_name() {
    for (name, kind, into) in [
        ("side", "branch", "main"),
        ("side", "branch", "topic"),
        ("origin/side", "remote-tracking branch", "topic"),
    ] {
        let repo = with_a_tag_like_a_branch();
        repo.git(["checkout", "--quiet", "-B", into]);
        repo.backend().merge(name, &MergeOpts::default()).unwrap();
        let log = messages(&repo);
        assert!(log.contains(&"good".to_owned()), "{log:?}");
        assert!(!log.contains(&"other".to_owned()), "{log:?}");
        // What Git writes when there is no such tag.
        repo.git(["reset", "--quiet", "--hard", "HEAD^1"]);
        repo.git(["tag", "--delete", name]);
        repo.git(["merge", "--quiet", "--no-edit", name]);
        assert_eq!(log[0], messages(&repo)[0]);
        assert!(log[0].starts_with(&format!("Merge {kind} '{name}'")));
    }
}

#[test]
fn a_branch_is_rebased_onto_by_its_full_name() {
    for name in ["side", "origin/side"] {
        let repo = with_a_tag_like_a_branch();
        let backend = repo.backend();
        let preview = backend.rebase_preview(name).unwrap();
        let replayed: Vec<_> = preview
            .commits
            .iter()
            .map(|one| one.summary.clone())
            .collect();
        assert_eq!(replayed, ["ours"]);
        backend.rebase(name, &RebasePlan::Ordinary).unwrap();
        assert_eq!(messages(&repo), ["ours", "good", "base"]);
    }
}

#[test]
fn a_branch_of_a_remote_is_checked_out_by_its_full_name() {
    let repo = with_a_tag_like_a_branch();
    let target = CheckoutTarget::TrackRemote {
        remote_ref: "origin/side".to_owned(),
        local: "mine".to_owned(),
    };
    repo.git(["config", "remote.origin.url", "https://example.invalid/r"]);
    let refspec = "+refs/heads/*:refs/remotes/origin/*";
    repo.git(["config", "remote.origin.fetch", refspec]);
    repo.backend().checkout(&target).unwrap();
    assert_eq!(messages(&repo), ["good", "base"]);
    let follows = repo.git(["rev-parse", "--symbolic-full-name", "mine@{upstream}"]);
    assert_eq!(follows.trim(), "refs/remotes/origin/side");
}

#[test]
fn a_rebase_stops_at_the_commit_that_it_was_replaying() {
    let repo = fixture()
        .edit("f", "one\n", "base")
        .branch("side")
        .checkout("side")
        .edit("f", "theirs\n", "theirs")
        .checkout("main")
        .edit("f", "ours\n", "ours")
        .build();
    repo.git(["tag", "CHERRY_PICK_HEAD", "side~1"]);
    let picked = id(&repo, "HEAD");
    let backend = repo.backend();
    let stopped = backend.rebase("side", &RebasePlan::Ordinary).unwrap();
    assert!(matches!(stopped, SequenceOutcome::Stopped { at, .. } if at == picked));
    backend.control_sequence(SequenceControl::Abort).unwrap();
    assert_eq!(id(&repo, "HEAD"), picked);
}

#[test]
fn every_date_that_git_takes_is_shown() {
    let repo = fixture().commit("one").build();
    let tree = repo.git(["rev-parse", "HEAD^{tree}"]);
    let parent = repo.git(["rev-parse", "HEAD"]);
    for (name, when) in [
        ("late", "253402300799 +0100"),
        ("early", "-377705116800 -0100"),
    ] {
        let who = format!("A <a@example.invalid> {when}");
        let text = format!(
            "tree {}\nparent {}\nauthor {who}\ncommitter {who}\n\n{name}\n",
            tree.trim(),
            parent.trim()
        );
        std::fs::write(repo.path().join("commit.txt"), text).unwrap();
        let made = repo.git([
            "hash-object",
            "-t",
            "commit",
            "--literally",
            "-w",
            "commit.txt",
        ]);
        repo.git(["update-ref", &format!("refs/heads/{name}"), made.trim()]);
    }
    let all = repo
        .backend()
        .log(&RevSpec::All, LogPage::first(10))
        .unwrap();
    assert_eq!(all.len(), 3);
}

#[test]
fn a_tag_can_be_of_anything() {
    let repo = fixture().edit("key.txt", "a key\n", "one").build();
    repo.git(["tag", "a-file", "HEAD:key.txt"]);
    repo.git(["tag", "a-folder", "HEAD^{tree}"]);
    repo.git([
        "tag",
        "-a",
        "-m",
        "the key",
        "a-file-with-a-note",
        "HEAD:key.txt",
    ]);
    let backend = repo.backend();
    assert_eq!(backend.commit_count(&RevSpec::All).unwrap(), 1);
    assert_eq!(
        backend
            .log(&RevSpec::All, LogPage::first(10))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(backend.refs().unwrap().tags.len(), 3);
}

#[cfg(unix)]
#[test]
fn attributes_are_read_from_a_file_and_not_through_a_link() {
    let repo = fixture().commit("one").build();
    let outside = tempfile::tempdir().unwrap();
    let rules = outside.path().join("rules");
    std::fs::write(&rules, "*.bin filter=lfs\n").unwrap();
    let here = repo.path().join(".gitattributes");
    std::fs::copy(&rules, &here).unwrap();
    assert!(repo.backend().uses_lfs().unwrap());
    std::fs::remove_file(&here).unwrap();
    std::os::unix::fs::symlink(&rules, &here).unwrap();
    assert!(!repo.backend().uses_lfs().unwrap());
}

#[test]
fn a_repository_is_opened_where_its_files_are() {
    let mine = fixture().commit("one").build();
    let theirs = fixture().commit("one").build();
    let there = mine.path().to_str().unwrap();
    theirs.git(["config", "core.worktree", there]);
    let refused = HybridBackend::open(theirs.path());
    assert!(
        matches!(refused, Err(GitError::FilesElsewhere(_))),
        "{refused:?}"
    );
    assert!(HybridBackend::open(mine.path()).is_ok());
}

#[test]
fn a_command_is_for_the_repository_in_its_folder() {
    let around = fixture().commit("one").build();
    let inner = around.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    let found = |at: &Path| {
        let command = hidegit_core::process::GitCommand::new("rev-parse");
        command.arg("--git-dir").cwd(at).run()
    };
    assert!(found(around.path()).is_ok());
    assert!(found(&inner).is_err());

    // The folder has another name for Git than for whoever came through a link.
    #[cfg(unix)]
    {
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("link");
        std::os::unix::fs::symlink(&inner, &link).unwrap();
        assert!(found(&link).is_err());
    }
}

#[test]
fn only_what_is_shown_is_read() {
    let repo = fixture().commit("one").build();
    let large = vec![b'a'; 64 * 1024 * 1024];
    std::fs::write(repo.path().join("large.txt"), large).unwrap();
    repo.git(["add", "large.txt"]);
    repo.git(["commit", "--quiet", "-m", "large"]);
    // Whoever reads it fails, and whoever only asks how large it is does not.
    let blob = repo.git(["rev-parse", "HEAD:large.txt"]);
    let (folder, name) = blob.trim().split_at(2);
    let at = repo.path().join(".git/objects").join(folder).join(name);
    let mut broken = std::fs::read(&at).unwrap();
    broken.truncate(broken.len() / 2);
    std::fs::remove_file(&at).unwrap();
    std::fs::write(&at, broken).unwrap();
    let (backend, head) = (repo.backend(), id(&repo, "HEAD"));
    assert_eq!(backend.commit_with_diff(head).unwrap().1.files.len(), 1);
    let shown = backend.diff(&DiffTarget::Commit(head)).unwrap();
    let content = &shown.files[0].content;
    assert!(
        matches!(content, FileDiffContent::TooLarge { .. }),
        "{content:?}"
    );
}
