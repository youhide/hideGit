//! A file that was touched and did not change is read once, and not at every status.

use std::fs;
use std::time::{Duration, SystemTime};

use hidegit_core::backend::GitBackend;
use hidegit_core::fixture::{Repo, fixture};

fn repo() -> Repo {
    let repo = fixture()
        .edit("a.txt", "a\n", "one")
        .edit("b.txt", "b\n", "two")
        // What this machine says is not part of it.
        .config("core.fsmonitor", "false")
        .build();
    touch(&repo, 1);
    repo
}

/// Another time for all files, which is long ago, so that no index is as old.
fn touch(repo: &Repo, day: u64) {
    for name in ["a.txt", "b.txt"] {
        let file = fs::File::options()
            .write(true)
            .open(repo.path().join(name))
            .unwrap();
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(day * 86_400);
        file.set_modified(then).unwrap();
    }
}

/// Which files the index has another time for.
fn touched(repo: &Repo) -> String {
    repo.git(["diff-files", "--name-only"])
}

#[test]
fn it_is_written_once_and_does_not_grow() {
    let repo = repo();
    let backend = repo.backend();
    let index = repo.path().join(".git/index");
    let mut sizes = Vec::new();
    for day in 1..=3 {
        touch(&repo, day);
        assert_eq!(touched(&repo), "a.txt\nb.txt");
        assert_eq!(backend.status().unwrap().unstaged, []);
        assert!(backend.is_index_behind());
        assert!(!backend.is_index_behind(), "it is said once");
        backend.refresh_index().unwrap();
        assert_eq!(touched(&repo), "");
        sizes.push(fs::metadata(&index).unwrap().len());

        let written = fs::metadata(&index).unwrap().modified().unwrap();
        backend.status().unwrap();
        assert!(!backend.is_index_behind(), "or it would never end");
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), written);
    }
    assert!(sizes.iter().all(|size| *size == sizes[0]), "{sizes:?}");
}

#[test]
fn what_changed_is_still_said_to_have() {
    let repo = repo();
    let backend = repo.backend();
    fs::write(repo.path().join("a.txt"), "other\n").unwrap();
    fs::write(repo.path().join("new.txt"), "new\n").unwrap();
    let before = backend.status().unwrap();
    assert!(backend.is_index_behind(), "because of the other one");
    backend.refresh_index().unwrap();
    assert_eq!(touched(&repo), "a.txt");
    let after = backend.status().unwrap();
    assert_eq!(after, before);
    assert_eq!((after.unstaged.len(), after.untracked.len()), (1, 1));
}

#[test]
fn it_leaves_an_index_alone_that_somebody_else_has() {
    let repo = repo();
    let backend = repo.backend();
    let lock = repo.path().join(".git/index.lock");
    fs::write(&lock, "theirs").unwrap();
    backend.status().unwrap();
    assert!(backend.is_index_behind());
    backend.refresh_index().unwrap();
    assert_eq!(touched(&repo), "a.txt\nb.txt");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "theirs");

    fs::remove_file(&lock).unwrap();
    assert!(backend.is_index_behind(), "it is still to be done");
    backend.refresh_index().unwrap();
    assert_eq!(touched(&repo), "");
}

/// A repository can name programs that Git runs for a status. Nobody asked for this one.
#[cfg(unix)]
#[test]
fn nothing_of_the_repository_is_started_for_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let repo = repo();
    let tools = tempfile::tempdir().unwrap();
    let ran = tools.path().join("ran");
    let program = tools.path().join("program");
    let script = format!("#!/bin/sh\necho ran >> '{}'\n", ran.display());
    fs::write(&program, &script).unwrap();
    let hooks = repo.path().join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-index-change");
    fs::write(&hook, &script).unwrap();
    for file in [&program, &hook] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let refreshed = || {
        let backend = repo.backend();
        backend.status().unwrap();
        assert!(backend.is_index_behind());
        backend.refresh_index().unwrap();
        touched(&repo).is_empty()
    };
    assert!(refreshed());
    assert!(!ran.exists(), "a hook was run");
    // Git keeps what such a program said in the index, and it would be lost.
    touch(&repo, 2);
    repo.git(["config", "core.fsmonitor", program.to_str().unwrap()]);
    assert!(!ran.exists());
    let backend = repo.backend();
    backend.status().unwrap();
    backend.refresh_index().unwrap();
    assert!(!ran.exists(), "a monitor was run");
}
