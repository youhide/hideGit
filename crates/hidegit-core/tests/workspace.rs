//! Repositories in the folders of another one, and what is said of each.

use std::fs;
use std::path::PathBuf;

use hidegit_core::fixture::{Fixture, Repo, fixture};
use hidegit_core::model::{Divergence, Head, RepoState, Workspace};
use hidegit_core::ops::{CancelToken, Done, LeftAlone, ProgressSink, ProgressUpdate};
use hidegit_core::{
    GitBackend as _, GitError, fetch_one, members, pull_one, summary, workspace_of,
};

/// Around `api`, `app` and one that is a level deeper.
fn product(ignores: &str) -> Repo {
    let around = fixture().edit(".gitignore", ignores, "Ignore them");
    let around = around.edit("README.md", "What they share\n", "Read me");
    let all = ["api", "app", "site/docs"].into_iter();
    all.fold(around, Fixture::with_member).build()
}

fn names(repo: &Repo) -> Vec<String> {
    let found = members(repo.path()).unwrap();
    let found = found.iter().map(|path| path.strip_prefix(repo.path()));
    found
        .map(|path| path.unwrap().to_string_lossy().replace('\\', "/"))
        .collect()
}

#[test]
fn members_are_found_however_they_are_ignored() {
    for ignores in [
        "/api/\n/app/\n/site/\n",
        "/*\n!/README.md\n!/.gitignore\n",
        "",
    ] {
        let repo = product(ignores);
        assert_eq!(names(&repo), ["api", "app", "site/docs"], "{ignores:?}");
        let is_quiet = repo.backend().status().unwrap().is_clean();
        assert_eq!(is_quiet, !ignores.is_empty(), "what Git makes of them");
    }
    let alone = fixture().commit("a").build();
    assert_eq!(names(&alone), [""; 0]);
}

#[test]
fn some_folders_are_not_looked_into() {
    let repo = fixture()
        .commit("a")
        .with_member("api")
        .with_member("api/vendor")
        .with_member("node_modules/thing")
        .with_member("target/thing")
        .with_member("one/two/deep")
        .build();
    assert_eq!(names(&repo), ["api"]);

    #[cfg(unix)]
    {
        let elsewhere = fixture().commit("b").build();
        let link = repo.path().join("link");
        std::os::unix::fs::symlink(elsewhere.path(), link).unwrap();
        assert_eq!(names(&repo), ["api"]);
    }
}

#[test]
fn a_worktree_and_a_submodule_are_no_members() {
    let repo = fixture().commit("a").with_submodule("sub").build();
    repo.git(["worktree", "add", "beside"]);
    assert_eq!(names(&repo), [""; 0]);

    // As it is when a repository was cloned there first, and then recorded.
    let repo = fixture().commit("a").with_member("sub").build();
    assert_eq!(names(&repo), ["sub"]);
    repo.git(["add", "sub"]);
    assert_eq!(names(&repo), [""; 0]);
}

#[test]
fn from_a_member_the_way_up_is_only_to_what_is_known() {
    let repo = product("/api/\n/app/\n/site/\n");
    let root = repo.path().to_path_buf();
    let whole = Workspace {
        root: root.clone(),
        members: members(&root).unwrap(),
        list: Default::default(),
    };
    let known = std::slice::from_ref(&root);
    assert_eq!(workspace_of(&root, &[]).unwrap(), Some(whole.clone()));
    for member in &whole.members {
        assert_eq!(workspace_of(member, &[]).unwrap(), None);
        assert_eq!(workspace_of(member, known).unwrap(), Some(whole.clone()));
        // It is the folder hideGit calls it by, once it is open.
        let opened = hidegit_core::HybridBackend::open(member).unwrap();
        assert_eq!(opened.workdir(), member);
    }
    let alone = fixture().commit("a").build();
    assert_eq!(workspace_of(alone.path(), known).unwrap(), None);
}

#[test]
fn a_summary_says_what_is_uncommitted_and_unpushed() {
    let repo = fixture()
        .commit("a")
        .with_remote("origin")
        .commit("b")
        .build();
    repo.git(["branch", "--unset-upstream"]);
    let _ = fs::remove_file(repo.path().join(".git/FETCH_HEAD"));
    let before = summary(repo.path()).unwrap();
    assert!(matches!(&before.head, Head::Branch { name, .. } if name.short == "main"));
    assert_eq!((before.changes, before.state), (0, RepoState::Clean));
    assert_eq!((before.upstream, before.divergence), (None, None));
    assert!(before.has_remote);
    assert_eq!(before.fetched, None);

    repo.git(["fetch", "origin"]);
    repo.git(["branch", "--set-upstream-to", "origin/main"]);
    fs::write(repo.path().join("new.txt"), "new\n").unwrap();
    let after = summary(repo.path()).unwrap();
    assert_eq!(after.changes, 1);
    assert_eq!(after.upstream.as_deref(), Some("origin/main"));
    let ahead = Divergence {
        ahead: 1,
        behind: 0,
    };
    assert_eq!(after.divergence, Some(ahead));
    assert!(after.fetched.is_some());

    // The branch of the remote is gone.
    repo.git(["update-ref", "-d", "refs/remotes/origin/main"]);
    let gone = summary(repo.path()).unwrap();
    assert_eq!((gone.upstream.is_some(), gone.divergence), (true, None));
    // What a fetch that failed leaves.
    fs::write(repo.path().join(".git/FETCH_HEAD"), "").unwrap();
    assert_eq!(summary(repo.path()).unwrap().fetched, None);

    let empty = fixture().build();
    let empty = summary(empty.path()).unwrap();
    assert!(matches!(empty.head, Head::Unborn { .. }) && !empty.has_remote);
}

#[test]
fn one_that_cannot_be_read_does_not_take_the_rest_with_it() {
    let repo = product("/api/\n/app/\n/site/\n");
    fs::write(repo.path().join("api/.git/HEAD"), "nonsense").unwrap();
    fs::remove_dir_all(repo.path().join("app/.git")).unwrap();
    fs::create_dir(repo.path().join("app/.git")).unwrap();
    assert_eq!(names(&repo), ["api", "app", "site/docs"]);
    let found = members(repo.path()).unwrap();
    let read: Vec<_> = found.iter().map(|path| summary(path)).collect();
    let [api, app, docs] = &read[..] else {
        panic!("three of them");
    };
    assert!(api.is_err() && docs.is_ok());
    assert!(matches!(app, Err(GitError::NotARepository(_))), "{app:?}");

    // Its files are said to be in another folder, and are left alone.
    let member = repo.path().join("site/docs");
    let elsewhere = tempfile::tempdir().unwrap();
    let elsewhere = elsewhere.path().display().to_string();
    Repo::git_in(&member, ["config", "core.worktree", &elsewhere]);
    let read = summary(&member);
    assert!(matches!(read, Err(GitError::FilesElsewhere(_))), "{read:?}");
}

/// `git status` would run them, and so does gitoxide for a repository somebody opened.
#[cfg(unix)]
#[test]
fn a_summary_runs_nothing_that_the_repository_names() {
    use std::os::unix::fs::PermissionsExt as _;

    let tools = tempfile::tempdir().unwrap();
    let ran = tools.path().join("ran");
    let program = tools.path().join("program.sh");
    let script = format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display());
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let program = program.display().to_string();
    let include = tools.path().join("include");
    fs::write(&include, format!("[filter \"own\"]\nclean = {program}\n")).unwrap();
    let include = include.display().to_string();

    let set = |at: &std::path::Path, key: &str, value: &str| {
        Repo::git_in(at, ["config", key, value]);
    };
    // Its time changes, and what is in it does not.
    let touch = |file: PathBuf| {
        let file = fs::File::options().write(true).open(file).unwrap();
        let long_ago = std::time::SystemTime::UNIX_EPOCH;
        file.set_modified(long_ago).unwrap();
    };
    for key in ["filter.own.clean", "filter.own.process", "include.path"] {
        let repo = fixture()
            .edit("a.txt", "a\n", "a")
            .edit(".gitattributes", "*.txt filter=own\n", "Attributes")
            .with_submodule("sub")
            .build();
        let value = if key == "include.path" {
            &include
        } else {
            &program
        };
        let sub = repo.path().join("sub");
        fs::write(sub.join(".gitattributes"), "*.txt filter=own\n").unwrap();
        for at in [repo.path(), &sub] {
            set(at, key, value);
            set(at, "core.fsmonitor", &program);
        }
        touch(repo.path().join("a.txt"));
        touch(sub.join("nested.txt"));
        // Setting it up ran `git`, which may.
        let _ = fs::remove_file(&ran);

        summary(repo.path()).unwrap();
        assert!(!ran.exists(), "{key} was run");
        // Or this would say nothing.
        let _ = repo.backend().status();
        assert!(ran.exists(), "{key} is run for one that is open");
    }
}

#[cfg(unix)]
#[test]
#[ignore = "only root can give a folder away"]
fn one_of_another_user_is_not_read() {
    let repo = product("/api/\n/app/\n/site/\n");
    let api = repo.path().join("api");
    let given = std::process::Command::new("chown")
        .args(["-R", "12345"])
        .arg(&api)
        .status();
    assert!(given.unwrap().success());
    let read = summary(&api);
    assert!(matches!(read, Err(GitError::NotOwned(_))), "{read:?}");
    assert!(summary(&repo.path().join("app")).is_ok());
}

struct Unheard;

impl ProgressSink for Unheard {
    fn report(&self, _: ProgressUpdate) {}
}

fn pull(repo: &Repo) -> Done {
    pull_one(repo.path(), &Unheard, &CancelToken::new()).unwrap()
}

fn head(repo: &Repo) -> String {
    repo.git(["rev-parse", "HEAD"])
}

/// `main` as it is on `origin`, which then gets another commit.
fn behind() -> Repo {
    let repo = fixture().commit("a").with_remote("origin").build();
    repo.git(["push", "--set-upstream", "origin", "main"]);
    theirs(&repo, "b.txt", "b\n");
    repo
}

/// Commits to `main` on the remote, as somebody else does.
fn theirs(repo: &Repo, file: &str, contents: &str) {
    let elsewhere = tempfile::tempdir().unwrap();
    let remote = repo.remote_path("origin").to_str().unwrap();
    Repo::git_in(elsewhere.path(), ["clone", "--quiet", remote, "."]);
    fs::write(elsewhere.path().join(file), contents).unwrap();
    Repo::git_in(elsewhere.path(), ["add", "--all"]);
    Repo::git_in(
        elsewhere.path(),
        ["commit", "--quiet", "--message", "Theirs"],
    );
    Repo::git_in(elsewhere.path(), ["push", "--quiet", "origin", "HEAD:main"]);
}

#[test]
fn a_pull_of_one_goes_forward_and_says_how_far() {
    let repo = behind();
    assert_eq!(pull(&repo), Done::Pulled(1));
    assert!(repo.path().join("b.txt").is_file());
    assert_eq!(pull(&repo), Done::UpToDate);
    let after = summary(repo.path()).unwrap();
    assert_eq!(after.divergence, Some(Divergence::default()));
    assert!(after.fetched.is_some());

    // A commit of one's own is no reason to do anything.
    repo.git(["commit", "--quiet", "--allow-empty", "--message", "Own"]);
    assert_eq!(pull(&repo), Done::UpToDate);
}

/// It is left with this reason, and is where it was.
fn stays(repo: &Repo, why: LeftAlone) {
    let before = head(repo);
    assert_eq!(pull(repo), Done::Left(why));
    assert_eq!(head(repo), before);
}

#[test]
fn a_pull_of_one_leaves_what_is_not_simple() {
    let repo = behind();
    fs::write(repo.path().join("new.txt"), "new\n").unwrap();
    stays(&repo, LeftAlone::Changed(1));
    let apart = summary(repo.path()).unwrap().divergence.unwrap();
    assert_eq!(apart.behind, 1, "it says what there is to pull");
    // With nothing to pull there is nothing to hold it up.
    repo.git(["reset", "--quiet", "--hard", "origin/main"]);
    assert_eq!(pull(&repo), Done::UpToDate);

    // The configuration would have it rebased.
    let repo = behind();
    repo.git(["commit", "--quiet", "--allow-empty", "--message", "Own"]);
    repo.git(["config", "pull.rebase", "true"]);
    let apart = Divergence {
        ahead: 1,
        behind: 1,
    };
    stays(&repo, LeftAlone::Diverged(apart));

    let repo = behind();
    repo.git(["switch", "--quiet", "--detach"]);
    stays(&repo, LeftAlone::NoBranch);
    repo.git(["switch", "--quiet", "--create", "mine"]);
    stays(&repo, LeftAlone::NoUpstream);

    stays(&fixture().commit("a").build(), LeftAlone::NoRemote);

    let repo = behind();
    fs::write(repo.path().join(".git/MERGE_HEAD"), head(&repo)).unwrap();
    stays(&repo, LeftAlone::InProgress(RepoState::Merging));
}

#[test]
fn a_pull_of_one_says_that_its_upstream_was_deleted() {
    let repo = behind();
    repo.git(["switch", "--quiet", "--create", "gone"]);
    repo.git(["push", "--quiet", "--set-upstream", "origin", "gone"]);
    let remote = repo.remote_path("origin").to_path_buf();
    Repo::git_in(&remote, ["update-ref", "-d", "refs/heads/gone"]);
    stays(&repo, LeftAlone::UpstreamGone);
}

#[test]
fn a_pull_of_one_does_not_write_over_what_is_ignored() {
    let repo = behind();
    theirs(&repo, "local.cfg", "theirs\n");
    fs::write(repo.path().join(".git/info/exclude"), "local.cfg\n").unwrap();
    fs::write(repo.path().join("local.cfg"), "mine\n").unwrap();
    let lost = vec![PathBuf::from("local.cfg")];
    stays(&repo, LeftAlone::WouldOverwrite(lost));
    let kept = fs::read_to_string(repo.path().join("local.cfg")).unwrap();
    assert_eq!(kept, "mine\n");
}

#[test]
fn a_fetch_of_one_moves_nothing_and_does_not_begin_once_cancelled() {
    let repo = behind();
    let before = head(&repo);
    let stop = CancelToken::new();
    stop.cancel();
    let cancelled = fetch_one(repo.path(), &Unheard, &stop);
    assert!(matches!(cancelled, Err(GitError::Cancelled { .. })));
    let apart = || summary(repo.path()).unwrap().divergence.unwrap();
    assert_eq!(apart().behind, 0);

    let fetched = fetch_one(repo.path(), &Unheard, &CancelToken::new());
    assert_eq!(fetched.unwrap(), Done::Fetched);
    assert_eq!((apart().behind, head(&repo)), (1, before));
}
