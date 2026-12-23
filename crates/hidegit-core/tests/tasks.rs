//! A branch, commits and pushes in one of the repositories of a task, with real Git.

use std::fs;
use std::path::PathBuf;

use hidegit_core::backend::{Bases, Published, bases, begin_one, commit_one, published, push_one};
use hidegit_core::fixture::Repo;
use hidegit_core::ops::{CancelToken, CommitOpts, Done, LeftAlone, NoProgress, Patch, ToCommit};
use hidegit_core::{GitError, look_over, summary};

/// A clone of `far.git`, whose default branch is `trunk`, both in one folder.
struct Place {
    folder: tempfile::TempDir,
}

impl Place {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let place = Self { folder };
        let at = place.folder.path();
        Repo::git_in(at, ["init", "-q", "--bare", "-b", "next", "far.git"]);
        Repo::git_in(at, ["init", "-q", "-b", "next", "first"]);
        let first = at.join("first");
        fs::write(first.join("a.txt"), "one\n").unwrap();
        place.git("first", &["add", "."]);
        place.git("first", &["commit", "-qm", "First"]);
        place.git("first", &["push", "-q", "../far.git", "next"]);
        Repo::git_in(at, ["clone", "-q", "far.git", "here"]);
        place
    }

    fn here(&self) -> PathBuf {
        self.folder.path().join("here")
    }

    fn git(&self, repo: &str, args: &[&str]) -> String {
        let named = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
        let at = self.folder.path().join(repo);
        let ran = std::process::Command::new("git")
            .args(named)
            .args(args)
            .current_dir(at)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, file: &str, what: &str) {
        fs::write(self.here().join(file), what).unwrap();
    }

    fn begin(&self, branch: &str) -> Result<Done, GitError> {
        let base = bases(&self.here()).unwrap().usual;
        begin_one(&self.here(), branch, base.as_deref(), &CancelToken::new())
    }

    fn what(&self) -> ToCommit {
        ToCommit::of(&look_over(&self.here()).unwrap().1).unwrap()
    }

    fn commit(&self, what: &ToCommit) -> Result<Done, GitError> {
        self.git("here", &["config", "user.name", "T"]);
        self.git("here", &["config", "user.email", "t@example.invalid"]);
        let (opts, stop) = (CommitOpts::default(), CancelToken::new());
        commit_one(&self.here(), "task", what, "Both\n\nWhy", opts, &stop)
    }

    fn push(&self) -> Result<Done, GitError> {
        push_one(&self.here(), "task", &NoProgress, &CancelToken::new())
    }
}

#[cfg(unix)]
fn hook(repo: &std::path::Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt as _;

    let path = repo.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_branch_others_are_merged_into_is_what_the_remote_says() {
    let place = Place::new();
    let trunk = || summary(&place.here()).unwrap().trunk;
    assert_eq!(trunk().as_deref(), Some("next"));
    let known = bases(&place.here()).unwrap();
    assert_eq!(known.usual.as_deref(), Some("origin/next"));

    // Without that, one that goes by the usual name.
    place.git("here", &["remote", "set-head", "origin", "--delete"]);
    assert_eq!(trunk(), None);
    place.git("here", &["branch", "master"]);
    assert_eq!(trunk().as_deref(), Some("master"));
    place.git("here", &["push", "-q", "origin", "master:main"]);
    assert_eq!(trunk().as_deref(), Some("main"));
}

#[test]
fn a_branch_is_known_by_its_whole_name() {
    let known = Bases {
        locals: vec!["fix/login".to_owned()],
        remotes: vec!["origin/feat/login".to_owned()],
        ..Bases::default()
    };
    for (name, is_known) in [
        ("fix/login", true),
        ("feat/login", true),
        ("login", false),
        ("origin/feat/login", false),
    ] {
        assert_eq!(known.has(name), is_known, "{name}");
    }
}

#[test]
fn a_task_begins_from_what_was_fetched_and_takes_along_what_is_not_committed() {
    let place = Place::new();
    // Here the branch is behind.
    place.git("first", &["commit", "-qm", "More", "--allow-empty"]);
    place.git("first", &["push", "-q", "../far.git", "next"]);
    place.git("here", &["fetch", "-q"]);
    place.write("new.txt", "new\n");

    assert_eq!(
        place.begin("task").unwrap(),
        Done::Branched { is_new: true }
    );
    let now = summary(&place.here()).unwrap();
    assert_eq!((now.changes, now.upstream), (1, None), "it follows nothing");
    let subject = place.git("here", &["log", "-1", "--format=%s"]);
    assert_eq!(subject, "More");
    assert_eq!(
        place.begin("task").unwrap(),
        Done::Branched { is_new: false }
    );
}

#[test]
fn a_branch_that_is_there_is_gone_to_wherever_it_is() {
    let place = Place::new();
    place.git("here", &["branch", "task"]);
    assert_eq!(
        place.begin("task").unwrap(),
        Done::Branched { is_new: false }
    );
    assert_eq!(place.git("here", &["branch", "--show-current"]), "task");

    // Somebody else began it.
    place.git("first", &["push", "-q", "../far.git", "next:theirs"]);
    place.git("here", &["fetch", "-q"]);
    assert_eq!(
        place.begin("theirs").unwrap(),
        Done::Branched { is_new: false }
    );
    let now = summary(&place.here()).unwrap();
    assert_eq!(now.upstream.as_deref(), Some("origin/theirs"));
}

#[test]
fn what_would_be_lost_keeps_a_repository_where_it_is() {
    let place = Place::new();
    place.git("here", &["switch", "-qc", "task"]);
    place.write("a.txt", "theirs\n");
    place.git("here", &["commit", "-qam", "Theirs"]);
    place.git("here", &["switch", "-q", "next"]);
    place.write("a.txt", "mine\n");
    assert!(matches!(place.begin("task"), Err(GitError::Command { .. })));
    let mine = fs::read_to_string(place.here().join("a.txt")).unwrap();
    assert_eq!(mine, "mine\n");

    fs::write(place.here().join(".git/MERGE_HEAD"), "0\n").unwrap();
    let left = place.begin("task").unwrap();
    assert!(matches!(left, Done::Left(LeftAlone::InProgress(_))));
}

#[test]
fn a_commit_takes_what_is_staged_or_else_everything() {
    let place = Place::new();
    place.begin("task").unwrap();
    place.write("a.txt", "two\n");
    place.write("b.txt", "b\n");
    fs::remove_file(place.here().join("a.txt")).unwrap();
    let what = place.what();
    assert!(!what.is_staged);
    assert!(matches!(place.commit(&what), Ok(Done::Committed(_))));
    let files = |at: &str| place.git("here", &["show", "--name-status", "--format=%B", at]);
    assert_eq!(files("HEAD"), "Both\n\nWhy\n\n\nD\ta.txt\nA\tb.txt");

    place.write("b.txt", "bb\n");
    place.write("c.txt", "c\n");
    place.git("here", &["add", "c.txt"]);
    let what = place.what();
    assert_eq!(what.paths, [PathBuf::from("c.txt")]);
    place.commit(&what).unwrap();
    assert!(files("HEAD").ends_with("A\tc.txt"));
    assert_eq!(summary(&place.here()).unwrap().changes, 1);
}

#[test]
fn a_commit_leaves_out_files_and_lines_and_still_notices_a_new_file() {
    let place = Place::new();
    place.begin("task").unwrap();
    place.write("a.txt", "two\nthree\n");
    place.write("b.txt", "b\n");
    place.write("c.txt", "c\n");
    // Without the line that says "three".
    let text = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+two\n";
    let part = Patch {
        file: "a.txt".into(),
        text: text.as_bytes().to_vec(),
        reverse: false,
    };
    let takes = |path: &std::path::Path| path != std::path::Path::new("b.txt");
    let what = place.what().only(takes, vec![part]).unwrap();
    assert_eq!(what.left_out, [PathBuf::from("b.txt")]);

    place.write("secret.txt", "s\n");
    assert_eq!(
        place.commit(&what).unwrap(),
        Done::Left(LeftAlone::NotAsShown)
    );
    fs::remove_file(place.here().join("secret.txt")).unwrap();
    assert!(matches!(place.commit(&what), Ok(Done::Committed(_))));
    assert_eq!(place.git("here", &["show", "HEAD:a.txt"]), "two");
    let left = place.git("here", &["status", "--porcelain"]);
    assert_eq!(left, "M a.txt\n?? b.txt");
    assert!(place.what().only(|_| false, Vec::new()).is_none());
}

#[test]
fn what_is_not_as_it_was_shown_is_not_committed() {
    let place = Place::new();
    place.begin("task").unwrap();
    place.write("a.txt", "two\n");
    let what = place.what();
    place.write("secret.txt", "s\n");
    let left = |why| Done::Left(why);
    assert_eq!(place.commit(&what).unwrap(), left(LeftAlone::NotAsShown));
    fs::remove_file(place.here().join("secret.txt")).unwrap();
    place.git("here", &["checkout", "-q", "a.txt"]);
    assert_eq!(
        place.commit(&what).unwrap(),
        left(LeftAlone::NothingToCommit)
    );
    place.git("here", &["switch", "-q", "next"]);
    assert_eq!(place.commit(&what).unwrap(), left(LeftAlone::OtherBranch));
}

#[cfg(unix)]
#[test]
fn a_hook_that_refuses_leaves_nothing_staged() {
    let place = Place::new();
    place.begin("task").unwrap();
    place.write("a.txt", "two\n");
    hook(&place.here(), "pre-commit", "echo not today >&2; exit 1");
    let Err(GitError::Command { stderr, .. }) = place.commit(&place.what()) else {
        panic!("the hook runs");
    };
    assert!(stderr.contains("not today"));
    assert!(!place.what().is_staged && place.what().paths.len() == 1);
}

#[test]
fn a_task_goes_out_under_its_own_name() {
    let place = Place::new();
    // As one that was made by hand from the branch of the remote.
    place.git("here", &["switch", "-qc", "task", "--track", "origin/next"]);
    place.write("a.txt", "two\n");
    place.commit(&place.what()).unwrap();
    assert!(!published(&place.here(), "task").unwrap().is_there);
    assert_eq!(place.push().unwrap(), Done::Pushed);
    let now = summary(&place.here()).unwrap();
    assert_eq!(now.upstream.as_deref(), Some("origin/task"));
    let known = published(&place.here(), "task").unwrap();
    assert_eq!((known.is_there, known.ahead), (true, 0));
    assert_eq!(known.into.as_deref(), Some("next"));
    let next = place.git("far.git", &["log", "-1", "--format=%s", "next"]);
    assert_eq!(next, "First", "the branch of everybody stays");
    assert_eq!(place.push().unwrap(), Done::UpToDate);

    // Somebody else pushed to it: that is not to be forced, and not to be merged here.
    place.git("first", &["fetch", "-q", "../far.git", "task"]);
    place.git("first", &["switch", "-qC", "task", "FETCH_HEAD"]);
    place.git("first", &["commit", "-qm", "Theirs", "--allow-empty"]);
    place.git("first", &["push", "-q", "../far.git", "task"]);
    place.write("a.txt", "three\n");
    place.commit(&place.what()).unwrap();
    assert!(matches!(place.push(), Err(GitError::Command { .. })));
    place.git("here", &["fetch", "-q"]);
    let left = place.push().unwrap();
    assert!(matches!(left, Done::Left(LeftAlone::Diverged(_))));
}

/// What is on another remote under the same name can be anybody's.
#[test]
fn a_branch_is_pushed_when_the_remote_it_goes_to_has_it() {
    let place = Place::new();
    place.begin("task").unwrap();
    place.write("a.txt", "two\n");
    place.commit(&place.what()).unwrap();
    place.git("here", &["init", "-q", "--bare", "../fork.git"]);
    place.git("here", &["remote", "add", "me/fork", "../fork.git"]);
    place.git("here", &["push", "-q", "me/fork", "task"]);
    let known = || published(&place.here(), "task").unwrap();
    let to = |known: &Published| known.to.as_ref().unwrap().name.clone();
    let now = known();
    assert_eq!((to(&now).as_str(), now.is_there), ("origin", false));

    // It goes there from now on, and so does the next push.
    place.git("here", &["branch", "-q", "-u", "me/fork/task"]);
    let now = known();
    assert_eq!((to(&now).as_str(), now.is_there), ("me/fork", true));
    place.write("a.txt", "three\n");
    place.commit(&place.what()).unwrap();
    assert_eq!((known().is_there, known().ahead), (true, 1));
    assert_eq!(place.push().unwrap(), Done::Pushed);
    assert_eq!(known().ahead, 0);
    let refs = place.git("far.git", &["branch", "--list", "task"]);
    assert_eq!(refs, "", "nothing went to the other");

    // What is set for pushing comes before what it follows.
    place.git("here", &["config", "remote.pushDefault", "origin"]);
    let now = known();
    assert_eq!((to(&now).as_str(), now.is_there), ("origin", false));
}

#[test]
fn a_repository_without_a_remote_pushes_nothing() {
    let place = Place::new();
    place.begin("task").unwrap();
    place.git("here", &["remote", "remove", "origin"]);
    assert_eq!(place.push().unwrap(), Done::Left(LeftAlone::NoRemote));
}
