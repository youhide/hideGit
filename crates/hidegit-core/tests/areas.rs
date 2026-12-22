//! The packages of a repository, and the history of one of them.

use std::path::{Path, PathBuf};

use hidegit_core::GitBackend as _;
use hidegit_core::fixture::{Fixture, Repo, fixture};
use hidegit_core::model::RevSpec;

fn areas(repo: &Repo) -> Vec<String> {
    let areas = repo.backend().areas().unwrap();
    let shown = areas.iter().map(|area| area.to_string_lossy().into_owned());
    shown.map(|area| area.replace('\\', "/")).collect()
}

fn summaries(repo: &Repo, folder: &str) -> Vec<String> {
    let found = repo.backend();
    let found = found
        .log_below(&RevSpec::All, Path::new(folder), 0)
        .unwrap();
    assert_eq!(found.read, found.total);
    found.commits.into_iter().map(|one| one.summary).collect()
}

/// With `api`, `app` and a tool, as Cargo has them.
fn crates() -> Fixture {
    let members = "[workspace]\nmembers = [\"crates/*\"]\n";
    fixture()
        .edit("Cargo.toml", members, "Begin")
        .edit("crates/api/Cargo.toml", "[package]\n", "Add api")
        .edit("crates/app/Cargo.toml", "[package]\n", "Add app")
        .edit("tool/Cargo.toml", "[package]\n", "Add a tool")
        .edit("crates/notes.md", "None of them\n", "Add notes")
}

#[test]
fn the_manifest_at_the_root_says_which_they_are() {
    let repo = crates().build();
    assert_eq!(areas(&repo), ["crates/api", "crates/app"]);

    // What is not tracked is not one, and what is staged is.
    let new = repo.path().join("crates/web");
    std::fs::create_dir_all(&new).unwrap();
    std::fs::write(new.join("Cargo.toml"), "[package]\n").unwrap();
    assert_eq!(areas(&repo).len(), 2);
    repo.git(["add", "--all"]);
    assert_eq!(areas(&repo), ["crates/api", "crates/app", "crates/web"]);
}

#[test]
fn without_one_they_are_the_folders_with_a_manifest() {
    let repo = fixture()
        .edit("server/go.mod", "module server\n", "Add the server")
        .edit("web/package.json", "{}\n", "Add the page")
        .edit("web/lib/package.json", "{}\n", "Not at the top")
        .edit("docs/index.md", "No manifest\n", "Document");
    assert_eq!(areas(&repo.build()), ["server", "web"]);

    let one = fixture().edit("web/package.json", "{}\n", "Add the page");
    assert!(areas(&one.build()).is_empty(), "one is not several");
    assert!(areas(&fixture().build()).is_empty(), "nor is none");
}

#[test]
fn the_history_of_one_is_what_changed_something_in_it() {
    let repo = crates()
        .branch("other")
        .edit("crates/app/main.rs", "1\n", "Change app")
        .checkout("other")
        .edit("crates/api/lib.rs", "1\n", "Change api")
        .checkout("main")
        .merge("other")
        .edit("crates/api/lib.rs", "2\n", "Change api again")
        .delete("crates/app/main.rs")
        .build();
    let api = ["Change api again", "Change api", "Add api"];
    assert_eq!(summaries(&repo, "crates/api"), api, "and not the merge");
    assert_eq!(summaries(&repo, "crates/app"), ["Change app", "Add app"]);
    assert_eq!(summaries(&repo, "tool"), ["Add a tool"]);
    assert!(summaries(&repo, "gone").is_empty());
    // A file is no folder, and a name that only begins like one is another.
    assert!(summaries(&repo, "Cargo.toml").is_empty());
    assert!(summaries(&repo, "crates/ap").is_empty());
}

#[test]
fn it_is_what_git_finds_whatever_the_stretches() {
    let repo = fixture().generate(300, 7).build();
    let folder = repo.path().join("sub");
    std::fs::create_dir(&folder).unwrap();
    for at in 0..40 {
        let file = if at % 3 == 0 { "sub/in.txt" } else { "out.txt" };
        std::fs::write(repo.path().join(file), at.to_string()).unwrap();
        repo.git(["add", "--all"]);
        repo.git(["commit", "--quiet", "--message", "One more"]);
    }
    let wanted = repo.git(["log", "--format=%H", "--full-history", "--", "sub"]);
    let backend = repo.backend();
    let (mut found, mut from) = (Vec::new(), 0);
    loop {
        let one = backend.log_below(&RevSpec::All, &PathBuf::from("sub"), from);
        let one = one.unwrap();
        found.extend(one.commits.iter().map(|commit| commit.id.to_hex()));
        assert!(one.read > from);
        from = one.read;
        if one.read == one.total {
            break;
        }
    }
    assert_eq!(found.join("\n"), wanted);
}

/// A shallow clone does not have what its oldest commit is compared with.
#[test]
fn a_shallow_clone_has_a_beginning() {
    let repo = crates()
        .edit("crates/api/lib.rs", "1\n", "Change api")
        .build();
    let clone = tempfile::tempdir().unwrap();
    let from = format!("file://{}", repo.path().display());
    let to = clone.path().to_str().unwrap();
    repo.git(["clone", "--quiet", "--depth=1", &from, to]);
    let backend = hidegit_core::HybridBackend::open(clone.path()).unwrap();
    let api = backend.log_below(&RevSpec::All, Path::new("crates/api"), 0);
    let api: Vec<_> = api
        .unwrap()
        .commits
        .into_iter()
        .map(|one| one.summary)
        .collect();
    assert_eq!(api, ["Change api"]);
}
