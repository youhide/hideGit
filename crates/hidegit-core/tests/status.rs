//! What is new in the working directory, held against what Git says of it.

use std::fs;
use std::path::{Path, PathBuf};

use hidegit_core::fixture::{Repo, fixture};
use hidegit_core::{GitBackend as _, HybridBackend};

/// What `git status` lists as new, as it writes it.
fn new_for_git(repo: &Repo) -> Vec<PathBuf> {
    let said = repo.git(["status", "--porcelain", "-z"]);
    let new = said.split('\0').filter_map(|line| line.strip_prefix("?? "));
    new.map(PathBuf::from).collect()
}

#[test]
fn a_new_folder_is_one_row_whatever_in_it_is_ignored() {
    let shapes: [&[&str]; 13] = [
        &["new/a.txt", "new/b.txt", "new/deep/c.txt", "new/deep/x.db"],
        &["new/a.txt", "new/x.db"],
        // All that is in one of the folders is ignored.
        &["new/a.txt", "new/b.txt", "new/deep/x.db"],
        &["new/a.txt", "new/one/two/three/x.db", "new/four/x.db"],
        &["new/a.txt", "new/logs/today.txt"],
        &["new/x.db", "new/deep/y.db"],
        &["logs/today.txt"],
        &["old/new/a.txt", "old/new/x.db", "old/new/deep/x.db"],
        &["old/x.db", "old/a.txt"],
        // Nothing for Git in it, though there is an empty folder beside what is ignored.
        &["old/new/x.db", "old/new/empty/"],
        &["old/new/logs/today.txt", "old/new/empty/deep/"],
        &["old/new/deep/x.db", "old/new/empty/"],
        &["old/new/x.db", "old/new/empty/", "old/new/a.txt"],
    ];
    for files in shapes {
        let repo = fixture()
            .edit(".gitignore", "*.db\nlogs/\n", "Ignore")
            .edit("old/kept.txt", "kept\n", "Keep")
            .build();
        for file in files {
            let path = repo.path().join(file);
            if file.ends_with('/') {
                fs::create_dir_all(path).unwrap();
                continue;
            }
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "new\n").unwrap();
        }
        let status = HybridBackend::open(repo.path()).unwrap().status().unwrap();
        assert_eq!(status.untracked, new_for_git(&repo), "{files:?}");
        assert_eq!(status.change_count(), new_for_git(&repo).len());
    }
}

#[test]
fn what_is_ignored_in_a_new_folder_is_neither_staged_nor_discarded() {
    let new = |file: &str| -> Repo {
        let repo = fixture().edit(".gitignore", "*.db\n", "Ignore").build();
        for file in ["new/a.txt", "new/deep/x.db", file] {
            let path = repo.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "new\n").unwrap();
        }
        repo
    };
    let row = Path::new("new/");
    let repo = new("new/deep/c.txt");
    let backend = HybridBackend::open(repo.path()).unwrap();
    assert_eq!(backend.status().unwrap().untracked, [row]);
    backend.stage(&[row]).unwrap();
    let staged = repo.git(["diff", "--cached", "--name-only"]);
    assert_eq!(staged, "new/a.txt\nnew/deep/c.txt");
    assert!(backend.status().unwrap().untracked.is_empty());

    let repo = new("new/b.txt");
    let backend = HybridBackend::open(repo.path()).unwrap();
    backend.discard(&[row]).unwrap();
    assert!(repo.path().join("new/deep/x.db").exists());
    assert!(!repo.path().join("new/a.txt").exists());
    assert!(backend.status().unwrap().is_clean());
}
