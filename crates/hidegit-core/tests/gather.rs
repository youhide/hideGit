//! Making a workspace, and what must not happen while it is made.

use std::fs;
use std::path::Path;

use hidegit_core::fixture::{Fixture, Repo, fixture};
use hidegit_core::gather::{
    Place, Unmovable, clone_member, ignore, look, make_workspace, move_member,
};
use hidegit_core::ops::{CancelToken, NoProgress};
use hidegit_core::{GitError, members};

fn place(said: &str) -> Place {
    Place::new(said).unwrap()
}

fn read(root: &Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}

/// Clones `from` to `at`, and says what came of it.
fn clone(root: &Path, at: &str, from: &Repo) -> Result<(), GitError> {
    let url = from.path().to_str().unwrap();
    let stop = CancelToken::new();
    clone_member(root, &place(at), url, &NoProgress, &stop)
}

#[test]
fn a_place_is_in_the_workspace_and_nowhere_else() {
    for good in ["api", "site/docs", ".github", "with space", "ação", "a.b"] {
        assert_eq!(place(good).as_str(), good);
    }
    let bad = [
        "",
        "/",
        "/api",
        "api/",
        "a//b",
        ".",
        "..",
        "../api",
        "api/..",
        "a/../b",
        "a/b/c",
        ".git",
        ".GIT",
        "api/.git",
        "git~1",
        ".g\u{200c}it",
        "node_modules",
        "target/x",
        "\u{202e}gpj.exe",
        "a\\b",
        "C:",
        "C:api",
        "con",
        "nul.txt",
        "api.",
        "api ",
        "a*b",
        "a\nb",
        "a\0b",
        "-x:y",
    ];
    for bad in bad {
        let refused = Place::new(bad);
        assert!(matches!(refused, Err(GitError::BadPlace(_))), "{bad:?}");
    }
}

#[test]
fn a_workspace_is_made_with_its_members_ignored_and_nothing_committed() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("new/product");
    let from = fixture().commit("a").build();
    make_workspace(&root, &[place("api"), place("site/docs")], "# product\n").unwrap();
    assert_eq!(read(&root, ".gitignore"), "/api/\n/site/docs/\n");
    assert_eq!(read(&root, "README.md"), "# product\n");

    clone(&root, "api", &from).unwrap();
    clone(&root, "site/docs", &from).unwrap();
    assert_eq!(members(&root).unwrap().len(), 2);
    let status = Repo::git_in(&root, ["status", "--porcelain"]);
    assert_eq!(status, "?? .gitignore\n?? README.md");
    assert_eq!(
        read(&root, ".gitignore"),
        "/api/\n/site/docs/\n",
        "once each"
    );
}

#[test]
fn a_folder_with_something_in_it_is_not_made_one() {
    let parent = tempfile::tempdir().unwrap();
    fs::write(parent.path().join("mine.txt"), "mine\n").unwrap();
    let refused = make_workspace(parent.path(), &[], "");
    assert!(matches!(refused, Err(GitError::InTheWay(_))));
    assert!(!parent.path().join(".git").exists());

    let file = parent.path().join("mine.txt");
    assert!(matches!(
        make_workspace(&file, &[], ""),
        Err(GitError::InTheWay(_))
    ));
}

#[test]
fn a_line_is_added_at_the_end_and_only_where_one_is_missing() {
    let ignoring = |rules: &str| fixture().edit(".gitignore", rules, "Ignore").build();
    for (rules, after) in [
        ("*.log", "*.log\n/api/\n"),
        ("# ours\n\n*.log\n", "# ours\n\n*.log\n/api/\n"),
        ("a\r\nb\r\n", "a\r\nb\r\n/api/\r\n"),
        ("/api/\n!/api/\n", "/api/\n!/api/\n/api/\n"),
    ] {
        let repo = ignoring(rules);
        assert!(ignore(repo.path(), &place("api")).unwrap());
        assert_eq!(read(repo.path(), ".gitignore"), after);
    }
    for covered in ["/api/\n", "api\n", "/*\n!/.gitignore\n", "a*\n"] {
        let repo = ignoring(covered);
        assert!(!ignore(repo.path(), &place("api")).unwrap(), "{covered}");
        assert_eq!(read(repo.path(), ".gitignore"), covered);
    }
    // A name that would be a pattern is taken for what it is.
    let repo = fixture().commit("a").build();
    ignore(repo.path(), &place("a[b]")).unwrap();
    for (name, is_ignored) in [("a[b]", true), ("ab", false)] {
        fs::create_dir(repo.path().join(name)).unwrap();
        fs::write(repo.path().join(name).join("x"), "").unwrap();
        let status = repo.git(["status", "--porcelain", "--ignored", "--", "."]);
        let shown = format!("!! {name}/");
        assert_eq!(status.contains(&shown), is_ignored, "{status}");
    }
}

#[test]
fn what_is_there_already_is_left_as_it_is() {
    let repo = fixture().commit("a").build();
    let from = fixture().commit("a").build();
    fs::create_dir(repo.path().join("api")).unwrap();
    fs::write(repo.path().join("api/mine.txt"), "mine\n").unwrap();
    assert!(matches!(
        clone(repo.path(), "api", &from),
        Err(GitError::InTheWay(_))
    ));
    assert_eq!(read(repo.path(), "api/mine.txt"), "mine\n");
    assert!(
        !repo.path().join(".gitignore").exists(),
        "nor is a line written"
    );

    fs::create_dir(repo.path().join("empty")).unwrap();
    clone(repo.path(), "empty", &from).unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_on_the_way_is_not_followed() {
    use std::os::unix::fs::symlink;

    let repo = fixture().commit("a").build();
    let from = fixture().commit("a").build();
    let elsewhere = tempfile::tempdir().unwrap();
    symlink(elsewhere.path(), repo.path().join("site")).unwrap();
    symlink(elsewhere.path().join("gone"), repo.path().join("api")).unwrap();
    for at in ["site/docs", "site", "api"] {
        let refused = clone(repo.path(), at, &from);
        assert!(matches!(refused, Err(GitError::InTheWay(_))), "{at}");
    }
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);

    let rules = elsewhere.path().join("rules");
    fs::write(&rules, "theirs\n").unwrap();
    symlink(&rules, repo.path().join(".gitignore")).unwrap();
    assert!(ignore(repo.path(), &place("web")).is_err());
    assert_eq!(fs::read_to_string(&rules).unwrap(), "theirs\n");
}

/// With something of everything that a clone would leave behind.
fn worked_on() -> Repo {
    let repo = fixture().commit("a").with_remote("origin").commit("b");
    repo.stash("a.txt", "put away\n")
        .write("new.txt", "new\n")
        .build()
}

#[test]
fn a_repository_that_is_moved_takes_everything_along() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("product");
    make_workspace(&root, &[], "").unwrap();
    // Beside it, because a move is not a copy to another disk.
    let old = parent.path().join("old-api");
    let from = worked_on();
    let clone = ["clone", "--quiet", from.path().to_str().unwrap(), "old-api"];
    Repo::git_in(parent.path(), clone);
    fs::write(old.join("new.txt"), "new\n").unwrap();

    let about = look(&old).unwrap();
    assert_eq!((about.summary.changes, about.unmovable), (1, None));
    move_member(&root, &place("site/api"), &old).unwrap();
    assert!(!old.exists());
    assert_eq!(read(&root, "site/api/new.txt"), "new\n");
    assert_eq!(read(&root, ".gitignore"), "/site/api/\n");
    assert_eq!(members(&root).unwrap().len(), 1);
}

#[test]
fn one_that_others_know_by_its_path_stays() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("product");
    make_workspace(&root, &[], "").unwrap();
    let stays = |from: &Path, why: Unmovable| {
        let refused = move_member(&root, &place("api"), from);
        let Err(GitError::Unmovable(_, said)) = refused else {
            panic!("{refused:?}");
        };
        assert_eq!(said, why);
        assert!(from.join(".git").exists() && !root.join("api").exists());
    };
    let repo = fixture().commit("a").with_worktree("other").build();
    stays(repo.path(), Unmovable::HasWorktrees);
    stays(repo.worktree_path("other"), Unmovable::IsPartOfAnother);

    let from = fixture().commit("a").build();
    clone(&root, "web", &from).unwrap();
    stays(&root.join("web"), Unmovable::Around);
}

#[test]
fn it_is_cloned_from_where_it_comes_from() {
    let url = |repo: Fixture| look(repo.build().path()).unwrap().url;
    assert_eq!(url(fixture().commit("a")), None);
    let https = "https://h.example/a.git";
    let origin = fixture().commit("a").config("remote.origin.url", https);
    // The setting of a machine is not where it comes from.
    let key = "url.https://token@h.example/.insteadOf";
    let origin = origin.config(key, "https://h.example/");
    assert_eq!(url(origin).as_deref(), Some(https));
    let relative = fixture()
        .commit("a")
        .config("remote.origin.url", "../a.git");
    assert_eq!(url(relative), None, "that is another folder from here");
}
