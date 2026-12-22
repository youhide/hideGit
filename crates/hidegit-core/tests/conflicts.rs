//! Every kind of conflict Git reports, made by Git, and ended with one side of
//! it whole.

use std::path::Path;
use std::process::Command;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::conflict;
use hidegit_core::error::GitError;
use hidegit_core::model::{ConflictKind, StageKind};
use hidegit_core::ops::{MergeOpts, MergeOutcome, SequenceControl, Take};

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    /// A repository where each side did its own thing to what `base` left, and
    /// the merge of the two has stopped.
    fn merged(base: &str, theirs: &str, ours: &str) -> (Self, HybridBackend) {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        // A Windows machine turns line endings into its own, and `sh` below does not
        // read the configuration that says so.
        repo.sh("git init -q -b main . && git config core.autocrlf false && echo x > other");
        for (branch, script) in [("main", base), ("side", theirs), ("main", ours)] {
            repo.sh(&format!(
                "git switch -q {branch} 2>/dev/null || git switch -q -c {branch}"
            ));
            repo.sh(script);
            repo.sh("git add --all && git commit -q --allow-empty -m change");
        }
        let backend = HybridBackend::open(repo.path()).unwrap();
        let outcome = backend.merge("side", &MergeOpts::default()).unwrap();
        assert!(
            matches!(outcome, MergeOutcome::Conflicted(_)),
            "{outcome:?}"
        );
        (repo, backend)
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn sh(&self, script: &str) -> String {
        let out = Command::new("sh")
            .args(["-ec", script])
            .current_dir(self.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs([
                ("GIT_AUTHOR_NAME", "T"),
                ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
                ("GIT_COMMITTER_NAME", "T"),
                ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{script}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Whether the path exists, a link that leads nowhere included.
    fn has(&self, file: &str) -> bool {
        self.path().join(file).symlink_metadata().is_ok()
    }

    fn read(&self, file: &str) -> Vec<u8> {
        std::fs::read(self.path().join(file)).unwrap()
    }
}

fn kinds(backend: &HybridBackend) -> Vec<(String, ConflictKind)> {
    let mut found: Vec<_> = backend.status().unwrap().conflicted;
    found.sort_by(|a, b| a.path.cmp(&b.path));
    let named = found.into_iter();
    named
        .map(|c| (c.path.to_string_lossy().into_owned(), c.kind))
        .collect()
}

fn take(backend: &HybridBackend, path: &str, side: Take) {
    backend.take(Path::new(path), side).unwrap();
}

/// Nothing is in conflict, nothing is left over beside the index, and Git agrees
/// that the merge can be finished.
fn finishes(repo: &Repo, backend: &HybridBackend) {
    let status = backend.status().unwrap();
    assert!(status.conflicted.is_empty(), "{:?}", status.conflicted);
    assert!(status.unstaged.is_empty(), "{:?}", status.unstaged);
    backend
        .control_sequence(SequenceControl::Continue)
        .expect("the merge is finished");
    assert_eq!(repo.sh("git status --porcelain"), "");
    assert_eq!(repo.sh("git log -1 --format=%P").split(' ').count(), 2);
}

#[test]
fn either_side_of_a_binary_file_is_taken_whole() {
    let write = |what| format!("printf '{what}\\0{what}' > f");
    for (side, expected) in [(Take::Ours, b"o\0o"), (Take::Theirs, b"t\0t")] {
        for base in [write("b"), String::new()] {
            let (repo, backend) = Repo::merged(&base, &write("t"), &write("o"));
            let kind = if base.is_empty() {
                ConflictKind::BothAdded
            } else {
                ConflictKind::BothModified
            };
            assert_eq!(kinds(&backend), [("f".to_owned(), kind)]);
            take(&backend, "f", side);
            assert_eq!(repo.read("f"), expected);
            finishes(&repo, &backend);
        }
    }
}

#[test]
fn a_file_one_side_deleted_is_kept_or_goes() {
    let (deletes, edits) = ("rm f", "echo edited > f");
    for (theirs, ours, kind, kept) in [
        (deletes, edits, ConflictKind::DeletedByThem, Take::Ours),
        (edits, deletes, ConflictKind::DeletedByUs, Take::Theirs),
    ] {
        let made = || Repo::merged("echo base > f", theirs, ours);

        let (repo, backend) = made();
        assert_eq!(kinds(&backend), [("f".to_owned(), kind)]);
        // The side that deleted it has nothing to take.
        let missing = if kept == Take::Ours {
            Take::Theirs
        } else {
            Take::Ours
        };
        let refused = backend.take(Path::new("f"), missing);
        assert!(matches!(refused, Err(GitError::NoSuchSide(_))));
        assert_eq!(kinds(&backend).len(), 1, "and nothing was changed");
        take(&backend, "f", kept);
        assert_eq!(repo.read("f"), b"edited\n");
        finishes(&repo, &backend);

        let (repo, backend) = made();
        take(&backend, "f", Take::Neither);
        assert!(!repo.has("f"));
        assert!(repo.has("other"));
        finishes(&repo, &backend);
    }
}

#[test]
fn a_file_renamed_twice_is_three_conflicts_and_each_is_settled() {
    let numbers = "seq 20 > a";
    let to = |name: &str, five: &str| {
        format!("git mv a {name} && sed 's/^5$/{five}/' {name} > tmp && mv tmp {name}")
    };
    let (repo, backend) = Repo::merged(numbers, &to("c", "theirs"), &to("b", "ours"));
    assert_eq!(
        kinds(&backend),
        [
            ("a".to_owned(), ConflictKind::BothDeleted),
            ("b".to_owned(), ConflictKind::AddedByUs),
            ("c".to_owned(), ConflictKind::AddedByThem),
        ]
    );
    // Git merged the content into both names. Since 2.34 the markers are longer
    // than usual, and are in the index as well.
    let content = String::from_utf8(repo.read("b")).unwrap();
    let file = conflict::parse(&content).unwrap();
    assert_eq!(file.conflict_count(), 1);

    take(&backend, "a", Take::Neither);
    take(&backend, "c", Take::Neither);
    let resolved = file.render(&[conflict::Resolution::Ours]);
    std::fs::write(repo.path().join("b"), &resolved).unwrap();
    backend.stage(&[Path::new("b")]).unwrap();
    assert!(!repo.has("a") && !repo.has("c") && repo.has("b"));
    finishes(&repo, &backend);
    assert!(repo.sh("cat b").contains("\nours\n"));
}

#[test]
fn a_file_renamed_here_and_deleted_there_is_kept_or_goes() {
    let made = || Repo::merged("seq 20 > a", "git rm -q a", "git mv a b");
    for (side, stays) in [(Take::Ours, true), (Take::Neither, false)] {
        let (repo, backend) = made();
        // Before 2.34 Git only says that we added it.
        let [(path, ConflictKind::DeletedByThem | ConflictKind::AddedByUs)] = &kinds(&backend)[..]
        else {
            panic!("{:?}", kinds(&backend));
        };
        assert_eq!(path, "b");
        take(&backend, "b", side);
        assert_eq!(repo.has("b"), stays);
        finishes(&repo, &backend);
    }
}

/// Git moves the file out of the way of the directory, under another name.
#[test]
fn a_file_where_the_other_side_has_a_directory() {
    let (repo, backend) = Repo::merged(
        "echo b > d",
        "git rm -q d && mkdir d && echo in > d/in",
        "echo mine > d",
    );
    if kinds(&backend)[0].0 == "d" {
        // Before 2.34 the conflict keeps the name the directory has taken. Git
        // would delete the directory for the file, and will not delete the file
        // for the directory.
        for side in [Take::Ours, Take::Neither] {
            assert!(backend.take(Path::new("d"), side).is_err());
        }
        assert_eq!(repo.read("d/in"), b"in\n");
        assert_eq!(repo.read("d~HEAD"), b"mine\n");
        assert_eq!(kinds(&backend).len(), 1);
        return;
    }
    take(&backend, "d~HEAD", Take::Ours);
    assert_eq!(repo.read("d~HEAD"), b"mine\n");
    assert_eq!(repo.read("d/in"), b"in\n");
    finishes(&repo, &backend);
}

/// `checkout-index --force` deletes it, and what is in it may be nowhere else.
#[test]
fn a_folder_somebody_put_there_is_not_deleted_for_a_side() {
    let (repo, backend) = Repo::merged("echo base > f", "echo theirs > f", "echo ours > f");
    repo.sh("rm f && mkdir f && echo mine > f/notes");
    for side in [Take::Ours, Take::Theirs] {
        let refused = backend.take(Path::new("f"), side);
        assert!(matches!(refused, Err(GitError::FolderInTheWay(_))));
    }
    assert_eq!(repo.read("f/notes"), b"mine\n");
    assert_eq!(kinds(&backend).len(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_is_taken_as_a_link() {
    let link = |to: &str| format!("ln -sfn {to} l");
    let (repo, backend) = Repo::merged(&link("one"), &link("two"), &link("other"));
    assert_eq!(
        kinds(&backend),
        [("l".to_owned(), ConflictKind::BothModified)]
    );
    let stages = backend.conflict_stages(Path::new("l")).unwrap();
    assert_eq!(stages.theirs.unwrap().kind(), StageKind::Link);
    take(&backend, "l", Take::Theirs);
    let to = std::fs::read_link(repo.path().join("l")).unwrap();
    assert_eq!(to, Path::new("two"));
    assert_eq!(
        repo.read("other"),
        b"x\n",
        "what ours leads to is untouched"
    );
    finishes(&repo, &backend);
}

#[cfg(unix)]
#[test]
fn an_executable_file_stays_one() {
    let write = |what: &str| format!("printf '{what}\\0' > run && chmod +x run");
    let (repo, backend) = Repo::merged(&write("b"), &write("t"), &write("o"));
    take(&backend, "run", Take::Theirs);
    assert!(repo.sh("git ls-files -s run").starts_with("100755 "));
    assert_eq!(repo.sh("test -x run && echo yes"), "yes\n");
    finishes(&repo, &backend);
}

/// Adding the path would record what is checked out in it, which is ours,
/// whichever side was asked for.
#[test]
fn a_submodule_gets_the_commit_that_was_chosen() {
    let source = tempfile::tempdir().unwrap();
    let library = Repo { dir: source };
    library.sh("git init -q -b main . && git commit -q --allow-empty -m one");
    for branch in ["two", "three"] {
        library.sh(&format!(
            "git switch -q -c {branch} main && git commit -q --allow-empty -m {branch}"
        ));
    }
    let url = library.path().display();
    let base = format!(
        "git -c protocol.file.allow=always clone -q '{url}' sm 2>/dev/null; git -C sm checkout -q origin/main; git add sm 2>/dev/null"
    );
    let at = |branch: &str| format!("git -C sm checkout -q origin/{branch}");
    let (repo, backend) = Repo::merged(&base, &at("two"), &at("three"));
    assert_eq!(
        kinds(&backend),
        [("sm".to_owned(), ConflictKind::BothModified)]
    );
    let stages = backend.conflict_stages(Path::new("sm")).unwrap();
    assert_eq!(stages.ours.unwrap().kind(), StageKind::Submodule);

    take(&backend, "sm", Take::Theirs);
    let two = library.sh("git rev-parse two");
    let staged = repo.sh("git ls-files -s sm");
    assert!(staged.contains(two.trim()), "{staged}");
    assert!(backend.status().unwrap().conflicted.is_empty());
}

#[cfg(unix)]
#[test]
fn a_name_is_not_a_pattern_here_either() {
    let write = |what: &str| format!("printf '{what}\\0' > '*' && printf '{what}\\0' > '-f'");
    let (repo, backend) = Repo::merged(&write("b"), &write("t"), &write("o"));
    assert_eq!(kinds(&backend).len(), 2);
    take(&backend, "*", Take::Theirs);
    assert_eq!(
        kinds(&backend),
        [("-f".to_owned(), ConflictKind::BothModified)]
    );
    assert_eq!(
        (repo.read("*"), repo.read("-f")),
        (b"t\0".into(), b"o\0".into())
    );
    take(&backend, "-f", Take::Neither);
    assert!(repo.has("*") && repo.has("other") && !repo.has("-f"));
    finishes(&repo, &backend);
}
