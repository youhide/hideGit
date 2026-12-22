//! The list of the repositories of a workspace, and what must not come of one that a
//! stranger wrote.

use std::fs;
use std::path::Path;

use hidegit_core::fixture::{Repo, fixture};
use hidegit_core::listed::{List, NAME, Why, read, save};
use hidegit_core::{GitError, members, workspace_of};

/// A workspace with a list that says `said`.
fn listing(said: &str) -> Repo {
    fixture().commit("a").write(NAME, said).build()
}

fn missing(list: &List) -> Vec<(&str, &str, Option<&str>)> {
    let all = list.missing.iter();
    all.map(|one| (one.place().as_str(), one.url(), one.branch()))
        .collect()
}

fn entry(path: &str, url: &str) -> String {
    format!("[[repository]]\npath = '{path}'\nurl = '{url}'\n")
}

/// The members `api`, `app` and `site/docs`, each with where it comes from.
fn product(rules: &str, urls: [Option<&str>; 3]) -> Repo {
    let repo = fixture()
        .edit(".gitignore", rules, "Ignore")
        .with_member("api")
        .with_member("app")
        .with_member("site/docs")
        .build();
    for (name, url) in ["api", "app", "site/docs"].into_iter().zip(urls) {
        let at = repo.path().join(name);
        if let Some(url) = url {
            Repo::git_in(&at, ["config", "remote.origin.url", url]);
        }
    }
    repo
}

fn save_all(root: &Path) -> Result<hidegit_core::listed::Saved, GitError> {
    save(root, &members(root).unwrap())
}

#[test]
fn a_fresh_clone_of_a_list_is_a_workspace_with_all_of_it_missing() {
    let repo = listing(
        "# ours\n[[repository]]\npath = \"api\"\nurl = \"https://git.example/api.git\"\n\
         later = true\n[[repository]]\npath = \"site/docs\"\nurl = \"git@git.example:docs\"\n\
         branch = \"next\"\n",
    );
    let found = workspace_of(repo.path(), &[]).unwrap().unwrap();
    assert!(found.members.is_empty());
    let docs = ("site/docs", "git@git.example:docs", Some("next"));
    let api = ("api", "https://git.example/api.git", None);
    assert_eq!(missing(&found.list), [api, docs]);

    // One that is there is a member, or was put there by somebody.
    fs::create_dir_all(repo.path().join("site/docs")).unwrap();
    fs::write(repo.path().join("site/docs/.git"), "gitdir: x\n").unwrap();
    assert_eq!(missing(&read(repo.path())), [api]);
}

#[test]
fn an_entry_that_leads_elsewhere_is_said_and_not_offered() {
    let good = "https://git.example/r";
    let entries = [
        ("../up", good, Why::Path),
        ("/etc/x", good, Why::Path),
        (".git/hooks", good, Why::Path),
        ("api/.GIT", good, Why::Path),
        ("a/b/c", good, Why::Path),
        ("", good, Why::Path),
        ("one", "ext::sh -c id", Why::Address),
        ("two", "/work/r", Why::Address),
        ("three", "file:///work/r", Why::Address),
        ("four", "", Why::Address),
        ("five", "https://me:pw@git.example/r", Why::Secret),
    ];
    let said: String = entries.iter().map(|one| entry(one.0, one.1)).collect();
    let repo = listing(&said);
    let list = workspace_of(repo.path(), &[]).unwrap().unwrap().list;
    assert_eq!(missing(&list), []);
    let refused = list.refused.iter().map(|one| (&*one.path, one.why));
    let wrong = entries.iter().map(|one| (one.0, one.2));
    assert!(refused.eq(wrong), "{:?}", list.refused);
}

#[test]
fn a_file_that_is_no_list_changes_nothing() {
    for other in [
        "",
        "[package]\nname = 'x'\n",
        "not toml",
        "repository = 3\n",
    ] {
        let repo = listing(other);
        assert_eq!(workspace_of(repo.path(), &[]).unwrap(), None, "{other}");
    }
    // Beside members it is worth a word.
    let repo = product("/api/\n/app/\n/site/\n", [None; 3]);
    fs::write(repo.path().join(NAME), "not toml").unwrap();
    let found = workspace_of(repo.path(), &[]).unwrap().unwrap();
    assert_eq!(found.members.len(), 3);
    assert!(found.list.broken.is_some());
    assert!(matches!(
        save_all(repo.path()),
        Err(GitError::BrokenList(_))
    ));
    assert_eq!(
        fs::read_to_string(repo.path().join(NAME)).unwrap(),
        "not toml"
    );
}

#[test]
fn a_list_too_large_to_be_one_is_not_read() {
    let repo = listing(&"# x\n".repeat(100_000));
    assert!(read(repo.path()).broken.is_some());
}

#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_list_is_not_followed() {
    let elsewhere = tempfile::tempdir().unwrap();
    let secret = elsewhere.path().join("secret");
    fs::write(&secret, entry("api", "https://git.example/r")).unwrap();
    let repo = product("/api/\n/app/\n/site/\n", [None; 3]);
    std::os::unix::fs::symlink(&secret, repo.path().join(NAME)).unwrap();
    let list = read(repo.path());
    assert!(list.broken.is_some() && list.missing.is_empty());
    assert!(save_all(repo.path()).is_err());
    let after = fs::read_to_string(&secret).unwrap();
    assert_eq!(after, entry("api", "https://git.example/r"));
}

#[test]
fn saving_writes_every_address_without_what_is_secret_in_it() {
    let urls = [
        Some("https://ana:ghp_token@git.example/api.git"),
        Some("/work/app"),
        Some("git@git.example:docs.git"),
    ];
    let repo = product("/api/\n/app/\n/site/\n", urls);
    let saved = save_all(repo.path()).unwrap();
    assert_eq!((saved.added, saved.left_out), (2, vec!["app".to_owned()]));
    let said = fs::read_to_string(repo.path().join(NAME)).unwrap();
    assert_eq!(
        said,
        "# The repositories of this workspace, for whoever clones it.\n\n\
         [[repository]]\npath = \"api\"\nurl = \"https://git.example/api.git\"\n\n\
         [[repository]]\npath = \"site/docs\"\nurl = \"git@git.example:docs.git\"\n"
    );
    assert_eq!(missing(&read(repo.path())), [], "they are there");
    fs::remove_dir_all(repo.path().join("api")).unwrap();
    let api = ("api", "https://git.example/api.git", None);
    assert_eq!(missing(&read(repo.path())), [api]);

    assert_eq!(save_all(repo.path()).unwrap().added, 0);
    let again = fs::read_to_string(repo.path().join(NAME)).unwrap();
    assert_eq!(again, said, "nothing new, nothing written");
}

#[test]
fn saving_adds_at_the_end_and_touches_nothing_else() {
    let https = Some("https://git.example/r");
    for (before, start) in [
        ("# ours\n[[repository]]\npath = 'app'\nurl = 'mine'", "\n"),
        ("# ours\r\n\r\n[[repository]]\r\npath = 'app'\r\n", ""),
    ] {
        let repo = product("/api/\n/app/\n/site/\n", [https; 3]);
        fs::write(repo.path().join(NAME), before).unwrap();
        assert_eq!(save_all(repo.path()).unwrap().added, 2);
        let said = fs::read_to_string(repo.path().join(NAME)).unwrap();
        let more = said.strip_prefix(before).expect("what was there stays");
        assert!(more.starts_with(start) && more.contains("site/docs"));
        let lone = more.replace("\r\n", "").contains('\n');
        assert_ne!(lone, before.contains("\r\n"), "{said:?}");
    }
    // One that cannot be added to is left as it is.
    let repo = product("/api/\n/app/\n/site/\n", [https; 3]);
    let inline = "repository = [{ path = 'app', url = 'x' }]\n";
    fs::write(repo.path().join(NAME), inline).unwrap();
    assert!(matches!(
        save_all(repo.path()),
        Err(GitError::BrokenList(_))
    ));
    assert_eq!(fs::read_to_string(repo.path().join(NAME)).unwrap(), inline);
}

#[test]
fn a_list_that_was_ignored_can_be_committed() {
    let https = Some("https://git.example/r");
    let repo = product("/*\n!/.gitignore\n", [https; 3]);
    save_all(repo.path()).unwrap();
    let status = repo.git(["status", "--porcelain"]);
    assert!(status.contains("?? workspace.toml"), "{status}");
    let rules = fs::read_to_string(repo.path().join(".gitignore")).unwrap();
    assert_eq!(rules, "/*\n!/.gitignore\n!/workspace.toml\n");
}

#[cfg(unix)]
mod servers;

#[cfg(unix)]
#[test]
fn one_that_is_missing_is_cloned_to_its_place_with_its_branch() {
    use hidegit_core::listed::clone_listed;
    use hidegit_core::ops::{CancelToken, NoProgress};

    let far = servers::Place::new();
    far.sh("git -C far.git branch next main");
    let http = servers::Http::serving(far.path());
    let said = entry("site/api", &http.url("open")) + "branch = 'next'\n";
    let repo = listing(&said);
    let list = read(repo.path());
    let stop = CancelToken::new();
    clone_listed(repo.path(), &list.missing[0], &NoProgress, &stop).unwrap();
    let at = repo.path().join("site/api");
    assert_eq!(Repo::git_in(&at, ["branch", "--show-current"]), "next");
    assert_eq!(members(repo.path()).unwrap(), [at]);
    assert_eq!(missing(&read(repo.path())), []);
    let status = repo.git(["status", "--porcelain"]);
    assert_eq!(status, "?? .gitignore\n?? workspace.toml");
}
