//! What real repositories hold and tidy fixtures do not, written to with hideGit
//! and read back with Git itself.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::error::GitError;
use hidegit_core::fixture::fixture;
use hidegit_core::model::{DiffTarget, FileDiff, FileDiffContent, ObjectId, RepoState};
use hidegit_core::ops::{
    CancelToken, MergeOpts, MergeOutcome, NoProgress, Patch, PullOpts, PullOutcome, RebaseAction,
    RebasePlan, RebaseStep, Remarks, SequenceControl, SequenceOutcome, StartPoint, StashOp,
    StashOutcome, TagSpec,
};
use hidegit_core::patch::{self, Selection};

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    /// A repository with one commit, of what `script` leaves behind.
    fn holding(script: &str) -> Self {
        let repo = Self::empty();
        repo.sh(script);
        repo.sh("git add --all && git commit -q --allow-empty -m first");
        repo
    }

    fn empty() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(repo.path()).unwrap();
        repo.sh("git init -q -b main . && git config core.autocrlf false");
        repo.sh("git config user.name T && git config user.email t@example.invalid");
        repo
    }

    /// Inside the temporary folder, so that a script has room beside it.
    fn path(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn backend(&self) -> HybridBackend {
        HybridBackend::open(&self.path()).unwrap()
    }

    /// Runs a script there and gives what it printed.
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
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}\n{said}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }
}

fn file(backend: &HybridBackend, target: &DiffTarget, path: &str) -> FileDiff {
    let diff = backend.diff(target).expect("the diff can be read");
    let found = diff.files.into_iter().find(|f| f.path == Path::new(path));
    found.unwrap_or_else(|| panic!("{path} is not in the diff"))
}

/// A commit of the submodule is not in the repository around it, and looking for
/// it there lost every other file in the working directory.
#[test]
fn a_submodule_that_moved_leaves_the_other_files_readable() {
    let repo = Repo::holding(
        "git init -q -b main ../lib && cd ../lib && echo 1 > f && git add f && git commit -qm one \
         && cd ../repo && git -c protocol.file.allow=always submodule --quiet add ../lib lib \
         && echo 1 > a",
    );
    repo.sh("cd lib && echo 2 > f && git commit -qam two && cd .. && echo 2 > a");

    let backend = repo.backend();
    let submodule = file(&backend, &DiffTarget::Unstaged, "lib");
    assert_eq!(submodule.content, FileDiffContent::Binary);
    let text = file(&backend, &DiffTarget::Unstaged, "a");
    assert!(matches!(text.content, FileDiffContent::Text { .. }));

    backend.stage(&[Path::new("lib")]).unwrap();
    file(&backend, &DiffTarget::Staged, "lib");
    let id = backend.create_commit("bump", Default::default()).unwrap();
    file(&backend, &DiffTarget::Commit(id), "lib");
    assert_eq!(backend.commit_with_diff(id).unwrap().0.changes.len(), 1);
}

/// Each of these made the whole working directory unreadable, or showed what a
/// link leads to as if it were the link.
#[cfg(unix)]
#[test]
fn a_folder_or_a_link_where_there_was_a_file_is_read_as_what_it_is() {
    let repo = Repo::holding(
        "echo 1 > file; echo 1 > gone; mkdir one two dir; echo 1 > one/x; echo 1 > two/x; \
         echo 1 > dir/x; ln -s one link; echo 1 > other",
    );
    repo.sh(
        "rm file && mkdir file && echo in > file/in; ln -sfn two link; \
         rm -r dir && echo now a file > dir; echo 2 > other",
    );
    let backend = repo.backend();
    let lines = |path| {
        let FileDiffContent::Text { hunks } = file(&backend, &DiffTarget::Unstaged, path).content
        else {
            panic!("{path} has no text");
        };
        let lines = hunks.into_iter().flat_map(|hunk| hunk.lines);
        lines.map(|line| line.text).collect::<Vec<_>>()
    };
    assert_eq!(lines("file"), ["1"], "gone, whatever is there instead");
    assert_eq!(lines("dir/x"), ["1"]);
    assert_eq!(
        lines("link"),
        ["one", "two"],
        "where it leads, as Git has it"
    );
    assert_eq!(lines("other"), ["1", "2"]);
}

/// The part of a file the staging view would pick: a whole hunk.
fn part(file: &FileDiff, hunk: usize, reverse: bool) -> Patch {
    let selection = Selection::hunk(hunk);
    let text = if reverse {
        patch::serialize_reverse(file, &selection)
    } else {
        patch::serialize(file, &selection)
    };
    Patch {
        file: file.path.clone(),
        text: text.unwrap().expect("a patch"),
        reverse,
    }
}

/// It went through a `String`, which has no room for these bytes: staging was
/// refused, and discarding wrote three others in place of each.
#[test]
fn a_file_that_is_not_utf_8_keeps_its_bytes() {
    let repo = Repo::holding(r"printf 'caf\351\none\n' > latin");
    let backend = repo.backend();

    // Staged.
    let changed = b"th\xe9\none\ntwo \xff\n";
    std::fs::write(repo.path().join("latin"), changed).unwrap();
    let diff = file(&backend, &DiffTarget::Unstaged, "latin");
    backend.stage_patch(&part(&diff, 0, false)).unwrap();
    assert_eq!(repo.sh("git status --porcelain"), "M  latin");

    // And taken back out, and thrown away.
    let diff = file(&backend, &DiffTarget::Staged, "latin");
    backend.stage_patch(&part(&diff, 0, true)).unwrap();
    assert_eq!(repo.sh("git status --porcelain"), " M latin");
    let diff = file(&backend, &DiffTarget::Unstaged, "latin");
    backend.discard_patch(&part(&diff, 0, true)).unwrap();
    let now = std::fs::read(repo.path().join("latin")).unwrap();
    assert_eq!(now, b"caf\xe9\none\n");
}

/// Names Git allows and a patch header has to be careful with. The last is not
/// UTF-8, and no such file could be staged at all.
#[cfg(unix)]
#[test]
fn a_file_of_any_name_is_staged_whole_and_in_part() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let names: [&[u8]; 11] = [
        b"with space",
        b" around ",
        b"-dash",
        b"star*",
        b"[ab]",
        b"quo\"te",
        b"back\\slash",
        b"tab\there",
        b"new\nline",
        "ação/x b/y".as_bytes(),
        b"latin\xe9",
    ];
    let repo = Repo::holding("echo x > other");
    let backend = repo.backend();
    for name in names {
        // macOS takes no name for a file that is not UTF-8.
        if cfg!(target_os = "macos") && str::from_utf8(name).is_err() {
            continue;
        }
        let name = Path::new(OsStr::from_bytes(name));
        let full = repo.path().join(name);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, "one\n").unwrap();
        // A folder that is new as a whole is one entry.
        let found = backend.status().unwrap().untracked;
        assert!(
            name.starts_with(&found[0]),
            "{name:?} came out as {found:?}"
        );
        backend.stage(&[&found[0]]).unwrap();
        backend.create_commit("add", Default::default()).unwrap();

        std::fs::write(&full, "one\ntwo\n").unwrap();
        let find = |target| {
            let files = backend.diff(target).unwrap().files;
            files.into_iter().find(|file| file.path == name)
        };
        let diff = find(&DiffTarget::Unstaged).unwrap();
        backend.stage_patch(&part(&diff, 0, false)).unwrap();
        assert!(find(&DiffTarget::Unstaged).is_none(), "{name:?} is staged");
        let diff = find(&DiffTarget::Staged).unwrap();
        backend.stage_patch(&part(&diff, 0, true)).unwrap();
        let diff = find(&DiffTarget::Unstaged).unwrap();
        backend.discard_patch(&part(&diff, 0, true)).unwrap();
        assert_eq!(repo.sh("git status --porcelain"), "", "{name:?}");
        assert_eq!(std::fs::read(&full).unwrap(), b"one\n");
    }
}

/// macOS finds a file by its name with the accents apart from their letters or
/// joined to them, and Git keeps them joined. Both have to be the one file.
#[cfg(target_os = "macos")]
#[test]
fn an_accent_apart_from_its_letter_is_the_same_name() {
    let (apart, joined) = ("ac\u{327}a\u{303}o", "a\u{e7}\u{e3}o");
    let repo = Repo::holding("echo x > other");
    let full = repo.path().join(apart);
    let name = Path::new(joined);
    let backend = repo.backend();

    std::fs::write(&full, "one\n").unwrap();
    assert_eq!(backend.status().unwrap().untracked, [name]);
    backend.stage(&[name]).unwrap();
    backend.create_commit("add", Default::default()).unwrap();
    assert_eq!(repo.sh("git status --porcelain"), "");

    std::fs::write(&full, "two\n").unwrap();
    assert_eq!(backend.status().unwrap().unstaged[0].path, name);
    backend.discard(&[name]).unwrap();
    assert_eq!(std::fs::read(&full).unwrap(), b"one\n");
    assert_eq!(repo.sh("git status --porcelain"), "");
}

/// Git for Windows turns this on. Every line of the file read as changed, and
/// staging one hunk stored the line endings of the disk.
#[test]
fn line_endings_git_converts_are_no_change_and_never_reach_the_index() {
    let long: String = (1..=30).map(|n| format!("line {n}\\n")).collect();
    let repo = Repo::holding(&format!("printf '{long}' > f"));
    repo.sh("git config core.autocrlf true && rm f && git checkout -q f");
    let disk = || std::fs::read_to_string(repo.path().join("f")).unwrap();
    assert!(disk().contains("line 1\r\n"), "Git wrote it so");
    let edited = disk()
        .replace("line 2\r", "line two\r")
        .replace("line 28\r", "line twenty-eight\r");
    std::fs::write(repo.path().join("f"), &edited).unwrap();

    let backend = repo.backend();
    let diff = file(&backend, &DiffTarget::Unstaged, "f");
    let FileDiffContent::Text { hunks } = &diff.content else {
        panic!("no text");
    };
    assert_eq!(hunks.len(), 2, "one for each edit");

    backend.stage_patch(&part(&diff, 0, false)).unwrap();
    let stored = repo.sh("git show :f");
    assert!(stored.contains("line two\n") && !stored.contains('\r'));
    assert_eq!(disk(), edited, "the disk is left alone");

    let diff = file(&backend, &DiffTarget::Unstaged, "f");
    backend.discard_patch(&part(&diff, 0, true)).unwrap();
    assert_eq!(disk(), edited.replace("twenty-eight", "28"));
    assert_eq!(repo.sh("git status --porcelain"), "M  f");
}

/// What a `clean` command makes of a file is what is compared, and one that is
/// missing does not hide the change.
#[test]
fn a_file_with_a_filter_is_compared_as_the_filter_leaves_it() {
    let repo = Repo::holding(
        "echo 'f filter=up' > .gitattributes; git config filter.up.clean 'tr a-z A-Z'; echo one > f",
    );
    repo.sh("echo two >> f");
    let backend = repo.backend();
    let lines = || {
        let FileDiffContent::Text { hunks } = file(&backend, &DiffTarget::Unstaged, "f").content
        else {
            panic!("no text");
        };
        let lines = hunks.into_iter().flat_map(|hunk| hunk.lines);
        lines.map(|line| line.text).collect::<Vec<_>>()
    };
    assert_eq!(lines(), ["ONE", "TWO"]);
    repo.sh("git config filter.up.clean no-such-command; git config filter.up.required true");
    backend.invalidate();
    assert_eq!(lines(), ["ONE", "one", "two"]);
}

/// The whole of a deletion is one hunk, and it could be neither unstaged nor
/// discarded: Git was not told that the patch deletes a file.
#[cfg(unix)]
#[test]
fn a_deletion_is_taken_back_by_the_hunk_and_the_file_can_still_be_run() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = Repo::holding(r"printf '1\n2\n' > run && chmod +x run && printf '1\n2' > plain");
    let backend = repo.backend();
    for (name, mode) in [("run", 0o755), ("plain", 0o644)] {
        let before = std::fs::read(repo.path().join(name)).unwrap();
        std::fs::remove_file(repo.path().join(name)).unwrap();
        let diff = file(&backend, &DiffTarget::Unstaged, name);
        backend.stage_patch(&part(&diff, 0, false)).unwrap();
        let diff = file(&backend, &DiffTarget::Staged, name);
        backend.stage_patch(&part(&diff, 0, true)).unwrap();
        assert_eq!(repo.sh("git status --porcelain"), format!(" D {name}"));
        let diff = file(&backend, &DiffTarget::Unstaged, name);
        backend.discard_patch(&part(&diff, 0, true)).unwrap();
        assert_eq!(repo.sh("git status --porcelain"), "");
        let now = std::fs::metadata(repo.path().join(name)).unwrap();
        assert_eq!(now.permissions().mode() & 0o777, mode, "{name}");
        assert_eq!(std::fs::read(repo.path().join(name)).unwrap(), before);
    }
}

#[cfg(unix)]
#[test]
fn a_link_is_put_back_by_the_hunk() {
    let repo = Repo::holding("echo a > a && echo b > b && ln -s a link");
    repo.sh("ln -sfn b link");
    let backend = repo.backend();
    let diff = file(&backend, &DiffTarget::Unstaged, "link");
    backend.discard_patch(&part(&diff, 0, true)).unwrap();
    assert_eq!(repo.sh("readlink link && git status --porcelain"), "a");
}

/// Staging the one hunk there was put a regular file in the index that held the
/// path the link leads to.
#[cfg(unix)]
#[test]
fn a_file_that_became_a_link_is_staged_whole_or_not_at_all() {
    let repo = Repo::holding("echo a > a && echo b > b");
    repo.sh("ln -sf b a");
    let backend = repo.backend();
    let diff = file(&backend, &DiffTarget::Unstaged, "a");
    assert!(!diff.is_divisible());
    assert!(
        patch::serialize(&diff, &Selection::hunk(0))
            .unwrap()
            .is_none()
    );
    backend.stage(&[Path::new("a")]).unwrap();
    assert!(repo.sh("git ls-files -s a").starts_with("120000"));
}

/// `git restore` deletes whatever stands where the file goes. What was asked is
/// to throw away the change to one file, and these are others, in no commit.
#[test]
fn discarding_never_deletes_what_took_the_place_of_the_file() {
    let repo = Repo::holding("echo 1 > file; mkdir folder; echo 1 > folder/x");
    repo.sh("rm file && mkdir file && echo precious > file/new");
    repo.sh("rm -r folder && echo precious > folder");
    let backend = repo.backend();
    for (path, there) in [("file", "file"), ("folder/x", "folder")] {
        let refused = backend.discard(&[Path::new(path)]);
        let Err(GitError::InTheWay(what)) = refused else {
            panic!("{path}: {refused:?}");
        };
        assert_eq!(what, Path::new(there));
    }
    assert_eq!(repo.sh("cat file/new folder"), "precious\nprecious");

    // Asked for as well, it goes, and the file can come back.
    let both = [Path::new("folder/x"), Path::new("folder")];
    backend.discard(&both).unwrap();
    assert_eq!(repo.sh("cat folder/x"), "1");
}

/// `git status` lists it and hideGit did not, so it could be neither staged nor
/// seen; and discarding it emptied the file and left it there.
#[test]
fn a_file_added_by_name_only_is_a_new_file() {
    let repo = Repo::holding("echo 1 > other");
    repo.sh("echo one > new && echo two > gone && git add --intent-to-add new gone");
    let backend = repo.backend();
    let status = backend.status().unwrap();
    assert_eq!(status.untracked, [Path::new("gone"), Path::new("new")]);
    assert!(status.unstaged.is_empty() && status.staged.is_empty());

    backend.discard(&[Path::new("gone")]).unwrap();
    assert!(!repo.path().join("gone").exists());
    backend.stage(&[Path::new("new")]).unwrap();
    assert_eq!(
        repo.sh("git status --porcelain; git show :new"),
        "A  new\none"
    );
}

/// It was listed twice: as the conflict, and as a new file with a button that
/// deletes it.
#[test]
fn a_file_in_conflict_is_not_a_new_file_as_well() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git switch -q -c side && echo theirs > f && git commit -qam theirs");
    repo.sh("git switch -q main && git rm -q f && git commit -qm ours");
    let backend = repo.backend();
    backend.merge("side", &MergeOpts::default()).unwrap();
    let status = backend.status().unwrap();
    assert_eq!(status.conflicted.len(), 1);
    assert_eq!(status.untracked, Vec::<PathBuf>::new());
}

/// `git rm --cached` refuses a file whose index entry matches neither the disk
/// nor a commit, and there is no commit yet.
#[test]
fn a_file_edited_after_it_was_staged_leaves_a_first_commit() {
    let repo = Repo::empty();
    repo.sh("echo 1 > f && git add f && echo 2 > f");
    let backend = repo.backend();
    backend.unstage(&[Path::new("f")]).unwrap();
    assert_eq!(repo.sh("git status --porcelain && cat f"), "?? f\n2");
}

/// Git says some things on stdout and leaves stderr empty. The error had no
/// reason in it.
#[test]
fn a_refusal_git_prints_on_stdout_is_shown() {
    let repo = Repo::holding("echo 1 > f");
    let backend = repo.backend();
    let Err(GitError::Command { stderr, .. }) = backend.create_commit("x", Default::default())
    else {
        panic!("there was nothing to commit");
    };
    assert!(stderr.contains("nothing to commit"), "{stderr:?}");
}

/// With `tag.gpgSign`, Git takes every tag for one with a message, and asks for
/// it in an editor that is not there.
#[test]
fn a_lightweight_tag_stays_one_where_tags_are_signed() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git config tag.gpgSign true");
    let backend = repo.backend();
    let spec = TagSpec {
        name: "v1".to_owned(),
        at: StartPoint::Head,
        message: None,
    };
    backend.create_tag(&spec).unwrap();
    assert_eq!(repo.sh("git cat-file -t v1"), "commit");
}

/// Git goes away without reading a long message when it refuses at once, and
/// "broken pipe" took the place of its reason.
#[test]
fn a_command_that_does_not_read_its_input_still_gives_its_reason() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git switch -q -c side && echo 2 > f && git commit -qam side");
    repo.sh("git switch -q main && echo 3 > f && git commit -qam main");
    repo.sh("git merge side || true");
    let long = "long\n".repeat(400_000);
    let refused = repo.backend().create_commit(&long, Default::default());
    let Err(GitError::Command { stderr, .. }) = &refused else {
        panic!("{refused:?}");
    };
    assert!(stderr.contains("unmerged files"), "{stderr}");
}

#[test]
fn merging_into_a_branch_with_no_commit_takes_the_other_one() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git switch -q --orphan new");
    let backend = repo.backend();
    let outcome = backend.merge("main", &MergeOpts::default()).unwrap();
    assert!(
        matches!(outcome, MergeOutcome::FastForwarded(_)),
        "{outcome:?}"
    );
    assert_eq!(repo.sh("git rev-parse new"), repo.sh("git rev-parse main"));
}

/// It answered with the entry that was there before, as if it had just made it.
#[test]
fn stashing_nothing_does_not_claim_an_older_stash() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("echo 2 > f && git stash push -q");
    let backend = repo.backend();
    let push = StashOp::Push {
        message: None,
        include_untracked: true,
    };
    assert_eq!(backend.stash(&push).unwrap(), StashOutcome::Nothing);
    repo.sh("echo 3 > f");
    let StashOutcome::Created(id) = backend.stash(&push).unwrap() else {
        panic!("there was a change");
    };
    assert_eq!(repo.sh("git rev-parse refs/stash"), id.to_hex());
}

/// The question names a stash, and a `git stash` in a terminal can move another
/// into its place before it is answered.
#[test]
fn the_stash_that_is_dropped_is_the_one_that_was_asked_about() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("echo old > f && git stash push -q -m old");
    let backend = repo.backend();
    let old = backend.stashes().unwrap()[0].id;
    repo.sh("echo new > f && git stash push -q -m new");
    backend.stash(&StashOp::Drop(old)).unwrap();
    assert_eq!(repo.sh("git stash list --format=%s"), "On main: new");
    let gone = backend.stash(&StashOp::Drop(old));
    assert!(matches!(gone, Err(GitError::NoSuchStash)), "{gone:?}");
}

/// A side branch whose first commit conflicts with `main` over `f`, and has a
/// message that Git would take for comments.
fn with_a_message_like_comments() -> Repo {
    let repo = Repo::holding("echo 0 > f");
    repo.sh(
        "git switch -q -c side && echo side > f
         printf '#42 fix\n\n# Why\nbecause\n' | git commit -qa -F - --cleanup=whitespace --author 'A <a@example.invalid>'
         echo a > a && git add a && git commit -qm A
         echo b > b && git add b && git commit -qm B
         git switch -q main && echo main > f && git commit -qam main",
    );
    repo
}

const LIKE_COMMENTS: &str = "#42 fix\n\n# Why\nbecause";

fn commits(repo: &Repo, revisions: &str) -> Vec<ObjectId> {
    let ids = repo.sh(&format!("git rev-list --reverse {revisions}"));
    ids.lines()
        .map(|id| ObjectId::from_hex(id).unwrap())
        .collect()
}

/// Git strips such lines on `--continue`, and gives up when none are left.
#[test]
fn continuing_keeps_the_lines_of_a_message_that_begin_with_a_hash() {
    let pick = |repo: &Repo| {
        let ids = commits(repo, "main..side");
        repo.backend().cherry_pick(&ids).unwrap()
    };
    let rebase = |repo: &Repo| {
        repo.sh("git switch -q side");
        let plan = RebasePlan::Ordinary;
        repo.backend().rebase("main", &plan).unwrap()
    };
    let ways: [&dyn Fn(&Repo) -> SequenceOutcome; 2] = [&pick, &rebase];
    for way in ways {
        let repo = with_a_message_like_comments();
        let stopped = way(&repo);
        assert!(
            matches!(stopped, SequenceOutcome::Stopped { .. }),
            "{stopped:?}"
        );
        repo.sh("echo both > f && git add f");
        let done = repo.backend().control_sequence(SequenceControl::Continue);
        assert_eq!(done.unwrap(), SequenceOutcome::DONE);
        assert_eq!(repo.sh("git log -1 --format=%B HEAD~2"), LIKE_COMMENTS);
        assert_eq!(repo.sh("git log --format=%s -2"), "B\nA");
        assert_eq!(repo.sh("git log -1 --format=%an HEAD~2"), "A");
        assert_eq!(repo.sh("git status --porcelain"), "");
    }
}

/// `git commit` in a terminal settles the one that stopped, and the rest are
/// still to come. It read as finished, and they were never picked.
#[test]
fn the_rest_of_a_cherry_pick_waits_after_a_commit_in_a_terminal() {
    for state in [RepoState::CherryPicking, RepoState::Reverting] {
        let repo = with_a_message_like_comments();
        let ids = commits(&repo, "main..side");
        let backend = repo.backend();
        let stopped = match state {
            RepoState::Reverting => backend.revert(&ids).unwrap(),
            _ => backend.cherry_pick(&ids).unwrap(),
        };
        assert!(
            matches!(stopped, SequenceOutcome::Stopped { .. }),
            "{stopped:?}"
        );
        repo.sh("echo settled > f && git add f && git commit -q -m settled");
        backend.invalidate();
        assert_eq!(backend.repo_state().unwrap(), state);
        if state == RepoState::CherryPicking {
            let done = backend.control_sequence(SequenceControl::Continue);
            assert_eq!(done.unwrap(), SequenceOutcome::DONE);
            assert_eq!(repo.sh("git log --format=%s -3"), "B\nA\nsettled");
        }
    }
}

/// The same where a rebase stops for the commit to be changed.
#[test]
fn changing_a_commit_in_a_rebase_keeps_its_message() {
    let repo = with_a_message_like_comments();
    repo.sh("git switch -q side");
    let backend = repo.backend();
    let mut steps: Vec<_> = commits(&repo, "main..side")
        .into_iter()
        .map(|commit| RebaseStep {
            action: RebaseAction::Pick,
            commit,
        })
        .collect();
    steps[0].action = RebaseAction::Edit;
    let stopped = backend.rebase("main~1", &RebasePlan::Steps(steps)).unwrap();
    assert!(
        matches!(stopped, SequenceOutcome::Stopped { .. }),
        "{stopped:?}"
    );
    repo.sh("echo more > more && git add more");
    let done = backend.control_sequence(SequenceControl::Continue);
    assert_eq!(done.unwrap(), SequenceOutcome::DONE);
    assert_eq!(repo.sh("git log -1 --format=%B HEAD~2"), LIKE_COMMENTS);
    assert_eq!(repo.sh("git show --format= --name-only HEAD~2"), "f\nmore");
}

/// The oldest commit of a shallow clone names a parent that was not fetched, and
/// could not be opened. Git shows it as a first commit.
#[test]
fn the_last_commit_of_a_shallow_clone_opens_as_the_first_there_is() {
    let origin = Repo::holding("echo 1 > a");
    origin.sh("echo 1 > b && git add b && git commit -qm second");
    origin.sh("git clone -q --depth 1 \"file://$PWD\" ../shallow");
    let shallow = HybridBackend::open(&origin.dir.path().join("shallow")).unwrap();
    let head = shallow.head().unwrap().target().unwrap();
    let mut files: Vec<_> = shallow.commit_with_diff(head).unwrap().0.changes;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let names: Vec<_> = files.iter().map(|file| &*file.path).collect();
    assert_eq!(names, [Path::new("a"), Path::new("b")]);
}

/// The new name alone was deleted, and the file was gone under both.
#[test]
fn discarding_a_renamed_file_brings_the_old_name_back() {
    let repo = Repo::holding("seq 9 > old");
    repo.sh("mv old new");
    repo.backend().discard(&[Path::new("new")]).unwrap();
    assert_eq!(repo.sh("git status --porcelain; ls"), "old");
}

/// Each way a file can be staged, and none of it is left.
#[test]
fn discarding_everything_goes_back_to_the_last_commit() {
    let repo =
        Repo::holding("seq 9 > old; for f in staged both edited gone back; do echo 1 > $f; done");
    let before = repo.sh("git ls-files -s; cat staged both edited gone back");
    repo.sh(
        "git mv old new && echo 2 > staged && echo 2 > both && git rm -q gone back && echo 1 > added
         echo 1 > nowhere && git add . && rm nowhere && echo 3 > both && echo 2 > edited
         echo 1 > back && mkdir folder && echo 1 > folder/x && git add folder && echo 1 > folder/y
         echo 1 > untracked && echo 1 > '[u]'",
    );
    let backend = repo.backend();
    let status = backend.status().unwrap();
    let all: Vec<_> = (status.staged.iter().chain(&status.unstaged))
        .map(|change| change.path.clone())
        .chain(status.untracked.iter().cloned())
        .collect();
    let all: Vec<_> = all.iter().map(PathBuf::as_path).collect();
    backend.discard_all(&all).unwrap();
    assert_eq!(repo.sh("git status --porcelain --ignored"), "");
    let after = repo.sh("git ls-files -s; cat staged both edited gone back");
    assert_eq!(after, before);
    assert!(backend.status().unwrap().is_clean());
}

/// The filter hides files, and what it hides is not thrown away.
#[test]
fn discarding_everything_takes_only_what_it_is_given() {
    let repo = Repo::holding("echo 1 > a && echo 1 > b");
    repo.sh("echo 2 > a && echo 2 > b && git add . && echo 1 > c && echo 1 > d");
    let backend = repo.backend();
    backend
        .discard_all(&[Path::new("a"), Path::new("c")])
        .unwrap();
    assert_eq!(repo.sh("git status --porcelain"), "M  b\n?? d");
}

#[test]
fn everything_before_the_first_commit_can_be_discarded() {
    let repo = Repo::empty();
    repo.sh("echo 1 > a && git add a && echo 2 > a && echo 1 > b");
    let backend = repo.backend();
    backend
        .discard_all(&[Path::new("a"), Path::new("b")])
        .unwrap();
    assert_eq!(repo.sh("ls; git status --porcelain"), "");
}

/// What is in it is not in this one's Git, so nothing could bring it back.
#[test]
fn discarding_everything_leaves_a_repository_in_this_one_alone() {
    let repo = Repo::holding("echo 1 > a");
    repo.sh("git init -q inner && echo 1 > inner/f && echo 2 > a");
    let backend = repo.backend();
    backend
        .discard_all(&[Path::new("a"), Path::new("inner/")])
        .unwrap();
    assert_eq!(repo.sh("cat a inner/f"), "1\n1");
}

/// Windows takes 32,767 characters of arguments, and macOS a million.
#[test]
fn thousands_of_files_go_at_once() {
    let repo = Repo::holding(
        "mkdir -p f && seq 3000 | sed 's|^|f/a-name-that-is-rather-long-|' | xargs touch",
    );
    repo.sh("for f in f/*; do echo 1 > $f; done; mkdir n && git ls-files f | sed 's|^f|n|' | xargs touch && touch n/.gitkeep && git add n/.gitkeep");
    let backend = repo.backend();
    let status = backend.status().unwrap();
    assert_eq!(
        (status.unstaged.len(), status.untracked.len()),
        (3000, 3000)
    );
    let edited = status.unstaged.iter().map(|change| &*change.path);
    let new = status.untracked.iter().map(PathBuf::as_path);
    let all: Vec<_> = edited.chain(new).chain([Path::new("n/.gitkeep")]).collect();
    backend.stage(&all).unwrap();
    backend.unstage(&all).unwrap();
    backend.discard_all(&all).unwrap();
    assert_eq!(repo.sh("git status --porcelain"), "");
}

#[test]
fn a_part_of_a_new_folder_can_be_discarded() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("mkdir -p new/part && echo 1 > new/part/x && echo 1 > new/y");
    let backend = repo.backend();
    backend.discard(&[Path::new("new/part")]).unwrap();
    assert_eq!(repo.sh("find new -type f"), "new/y");
}

/// A sparse index has a whole folder as one entry, and no status could be read.
#[test]
fn a_sparse_index_is_read_like_any_other() {
    let repo = Repo::holding(
        "mkdir -p in out/deep && echo 1 > in/f && echo 1 > out/f && echo 1 > out/deep/f && echo 1 > top",
    );
    repo.sh(
        "git sparse-checkout set --sparse-index in && git ls-files --sparse | grep -q '^out/$'",
    );
    repo.sh("echo 2 > in/f && echo new > in/new");
    let backend = repo.backend();
    let status = backend.status().unwrap();
    assert_eq!(status.unstaged.len(), 1, "{status:?}");
    assert_eq!(status.untracked, [Path::new("in/new")]);
    assert!(status.staged.is_empty());

    backend.stage(&[Path::new("in/f")]).unwrap();
    let diff = file(&backend, &DiffTarget::Staged, "in/f");
    backend.stage_patch(&part(&diff, 0, true)).unwrap();
    assert_eq!(repo.sh("git status --porcelain"), " M in/f\n?? in/new");
    // It is still one, for Git to be fast with.
    repo.sh("git ls-files --sparse | grep -q '^out/$'");

    // Changed in the part that is not checked out.
    repo.sh("git update-index --add --cacheinfo 100644,$(git rev-parse :top),out/more");
    backend.invalidate();
    let staged = backend.status().unwrap().staged;
    let paths: Vec<_> = staged.iter().map(|change| &*change.path).collect();
    assert_eq!(paths, [Path::new("out/more")], "{staged:?}");
}

/// A merge brought `theirs` into `main`, and `other` has neither.
fn with_a_merge() -> Repo {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git branch other
         git switch -q -c side && echo 1 > theirs && git add . && git commit -qm theirs
         git switch -q main && echo 1 > ours && git add . && git commit -qm ours
         git merge -q --no-ff -m joined side");
    repo
}

/// Git wants to be told which parent the change is against, and refused.
#[test]
fn a_merge_is_reverted_and_picked_against_its_first_parent() {
    let repo = with_a_merge();
    let merge = ObjectId::from_hex(&repo.sh("git rev-parse HEAD")).unwrap();
    let backend = repo.backend();
    assert_eq!(backend.revert(&[merge]).unwrap(), SequenceOutcome::DONE);
    assert_eq!(repo.sh("git ls-files"), "f\nours");
    repo.sh("git switch -q other");
    let picked = backend.cherry_pick(&[merge]).unwrap();
    assert_eq!(picked, SequenceOutcome::DONE);
    assert_eq!(repo.sh("git ls-files"), "f\ntheirs");
}

/// It was refused only when Git came to it, with the ones before it applied.
#[test]
fn several_commits_with_a_merge_among_them_are_refused_before_the_first() {
    let repo = with_a_merge();
    let id = |name: &str| ObjectId::from_hex(&repo.sh(&format!("git rev-parse {name}"))).unwrap();
    let (theirs, merge) = (id("side"), id("main"));
    repo.sh("git switch -q other");
    let (backend, before) = (repo.backend(), id("HEAD"));
    let ids = [theirs, merge];
    for refused in [backend.cherry_pick(&ids), backend.revert(&ids)] {
        assert!(
            matches!(refused, Err(GitError::MergeAmongSeveral(which)) if which == merge),
            "{refused:?}"
        );
    }
    assert_eq!(id("HEAD"), before);
    assert_eq!(
        repo.sh("git status --porcelain; ls .git | grep sequencer || true"),
        ""
    );
}

/// Squashing opens an editor, and what comes out of one has its comments taken
/// away. "#42 fix" went with them.
#[test]
fn squashing_keeps_the_lines_of_the_messages_that_begin_with_a_hash() {
    let messages = "#1 one\n\n# Why\nit\n\n#2 two\n\n# How\nso";
    let side = |conflict: bool| {
        let repo = Repo::holding("echo 0 > f && echo 0 > g");
        repo.sh(
            "git switch -q -c side
             echo 1 > a && git add a && printf '#1 one\n\n# Why\nit\n' | git commit -q -F - --cleanup=whitespace
             echo 2 > f && git add f && printf '#2 two\n\n# How\nso\n' | git commit -q -F - --cleanup=whitespace
             echo 3 > c && git add c && git commit -qm three && git switch -q main",
        );
        let other = if conflict { "f" } else { "g" };
        repo.sh(&format!(
            "echo main > {other} && git commit -qam main && git switch -q side"
        ));
        repo
    };
    let plan = |repo: &Repo| {
        let ids = commits(repo, "main..side");
        let actions = [RebaseAction::Pick, RebaseAction::Squash, RebaseAction::Pick];
        let steps = ids.into_iter().zip(actions);
        let steps = steps.map(|(commit, action)| RebaseStep { action, commit });
        RebasePlan::Steps(steps.collect())
    };

    let repo = side(false);
    let done = repo.backend().rebase("main", &plan(&repo)).unwrap();
    assert_eq!(done, SequenceOutcome::DONE);
    assert_eq!(repo.sh("git log -1 --format=%B HEAD~1"), messages);

    // And where the second one stops on a conflict.
    let repo = side(true);
    let stopped = repo.backend().rebase("main", &plan(&repo)).unwrap();
    assert!(
        matches!(stopped, SequenceOutcome::Stopped { .. }),
        "{stopped:?}"
    );
    repo.sh("echo both > f && git add f");
    let done = repo.backend().control_sequence(SequenceControl::Continue);
    assert_eq!(done.unwrap(), SequenceOutcome::DONE);
    assert_eq!(repo.sh("git log -1 --format=%B HEAD~1"), messages);
    assert_eq!(repo.sh("git log --format=%s -1"), "three");

    // The same of a commit that names the one it goes into.
    let repo = side(false);
    repo.sh("echo 9 > a && git commit -qa --squash :/three -m '# more'");
    let done = repo
        .backend()
        .rebase("main", &RebasePlan::Autosquash)
        .unwrap();
    assert_eq!(done, SequenceOutcome::DONE);
    let message = repo.sh("git log -1 --format=%B");
    assert!(
        message.starts_with("three") && message.contains("# more"),
        "{message}"
    );
    assert!(!message.contains("combination"), "{message}");
    assert_eq!(
        repo.sh("git log -1 --format=%B HEAD~2"),
        "#1 one\n\n# Why\nit"
    );
}

/// The count of a rebase that was given up came out with whatever ended next.
#[test]
fn what_an_aborted_rebase_left_out_is_not_said_of_a_cherry_pick() {
    let repo = Repo::holding("echo 0 > f && echo 0 > g");
    repo.sh("git switch -q -c side && echo 1 > f && git commit -qam same
         echo side > g && git commit -qam g && echo 1 > n && git add n && git commit -qm n
         git switch -q main && echo 1 > f && echo main > g && git commit -qam both
         git switch -q side");
    let backend = repo.backend();
    let stopped = backend.rebase("main", &RebasePlan::Ordinary).unwrap();
    assert!(matches!(stopped, SequenceOutcome::Stopped { .. }));
    backend.control_sequence(SequenceControl::Abort).unwrap();

    let pick = commits(&repo, "main..side").pop().unwrap();
    repo.sh("git switch -q main");
    let backend_says = backend.cherry_pick(&[pick]).unwrap();
    assert_eq!(backend_says, SequenceOutcome::DONE);
}

/// An interactive rebase stopped at it with an error, and an ordinary one left it
/// out and said nothing.
#[test]
fn a_commit_that_comes_to_nothing_is_left_out_of_a_rebase_and_counted() {
    for (ordinary, conflict) in [(true, false), (false, false), (false, true)] {
        let repo = Repo::holding("echo 0 > f && echo 0 > g");
        repo.sh(
            "git switch -q -c side && echo 1 > f && git commit -qam same
             echo side > g && git commit -qam g && echo 1 > n && git add n && git commit -qm n
             git switch -q main && echo 1 > f && echo 1 > more && git add . && git commit -qm more",
        );
        if conflict {
            repo.sh("echo main > g && git commit -qam 'g too'");
        }
        repo.sh("git switch -q side");
        let steps = commits(&repo, "main..side").into_iter();
        let action = RebaseAction::Pick;
        let steps = steps.map(|commit| RebaseStep { action, commit });
        let plan = if ordinary {
            RebasePlan::Ordinary
        } else {
            RebasePlan::Steps(steps.collect())
        };
        let backend = repo.backend();
        let mut outcome = backend.rebase("main", &plan).unwrap();
        if conflict {
            repo.sh("echo both > g && git add g");
            outcome = backend.control_sequence(SequenceControl::Continue).unwrap();
        }
        let left_out = SequenceOutcome::Completed(Remarks {
            dropped: 1,
            ..Remarks::default()
        });
        assert_eq!(
            outcome, left_out,
            "ordinary: {ordinary}, conflict: {conflict}"
        );
        assert_eq!(repo.sh("git log --format=%s main..side"), "n\ng");
    }
}

/// With `rebase.autoStash`, a rebase that ends with conflicts in the working
/// directory is done all the same, and Git keeps what it stashed.
#[test]
fn a_rebase_says_when_putting_the_changes_back_left_conflicts() {
    let repo = |edit: &str| {
        let repo = Repo::holding("echo 0 > f && echo 0 > g");
        repo.sh(
            "git config rebase.autoStash true && git config merge.autoStash true
             git switch -q -c side && echo 1 > n && git add n && git commit -qm n
             git switch -q main && echo main > f && git commit -qam f && git switch -q side",
        );
        repo.sh(edit);
        repo
    };
    let conflicting = repo("echo mine > f");
    let backend = conflicting.backend();
    let outcome = backend.rebase("main", &RebasePlan::Ordinary).unwrap();
    let kept = SequenceOutcome::Completed(Remarks {
        stash_kept: true,
        ..Remarks::default()
    });
    assert_eq!(outcome, kept);
    assert_eq!(backend.status().unwrap().conflicted.len(), 1);
    assert_eq!(
        conflicting.sh("git stash list --format=%s"),
        "On side: autostash"
    );

    let clean = repo("echo mine > g");
    let outcome = clean
        .backend()
        .rebase("main", &RebasePlan::Ordinary)
        .unwrap();
    assert_eq!(outcome, SequenceOutcome::DONE);
    assert_eq!(clean.sh("git stash list; cat g"), "mine");

    // The same of a merge, and of a pull that is either.
    let merging = repo("git switch -q main && git switch -q -c other HEAD~1 && echo mine > f");
    let outcome = merging.backend().merge("main", &MergeOpts::default());
    assert!(
        matches!(outcome, Ok(MergeOutcome::StashKept(_))),
        "{outcome:?}"
    );
    for rebase in ["true", "false"] {
        let pulling = repo(&format!(
            "git init -q --bare .git/far.git && git remote add origin .git/far.git
             git push -q origin main && git fetch -q && git branch -q -u origin/main
             git config pull.rebase {rebase} && echo mine > f",
        ));
        let backend = pulling.backend();
        let outcome = backend.pull(&PullOpts::default(), &NoProgress, &CancelToken::new());
        assert!(
            matches!(outcome, Ok(PullOutcome::StashKept(_))),
            "{outcome:?}"
        );
    }
}

/// One that is in the index and not in `.gitmodules`, which `git add` of a folder
/// leaves behind.
#[test]
fn a_repository_nobody_declared_is_listed_when_it_moves() {
    let repo = Repo::holding("echo 1 > f");
    let commit = "git -c user.name=T -c user.email=t@example.invalid commit -q --allow-empty -m x";
    repo.sh(&format!("mkdir in && cd in && git init -q . && {commit}"));
    repo.sh("git add in 2> /dev/null && git commit -qm in");
    let backend = repo.backend();
    assert!(backend.status().unwrap().is_clean());
    repo.sh(&format!("cd in && {commit}"));
    let status = backend.status().unwrap();
    assert_eq!(status.unstaged.len(), 1, "{status:?}");
    assert_eq!(status.unstaged[0].path, Path::new("in"));
    assert!(status.is_nested(Path::new("in")));
    backend.diff(&DiffTarget::Unstaged).unwrap();
    backend.stage(&[Path::new("in")]).unwrap();
    assert_eq!(repo.sh("git status --porcelain"), "M  in");
    assert!(backend.status().unwrap().unstaged.is_empty());
}

/// What is chosen is ignored and nothing beside it, whatever its name would mean in a
/// `.gitignore`.
#[test]
fn a_new_file_is_ignored_by_what_it_is_called() {
    use hidegit_core::IgnoreRule;
    type Make = fn(&Path) -> Option<IgnoreRule>;
    // Names that Windows cannot have.
    #[cfg(windows)]
    let strange: [(&str, Make, &[&str], &[&str]); 0] = [];
    #[cfg(not(windows))]
    let strange: [(&str, Make, &[&str], &[&str]); 3] = [
        ("a*b?.txt", IgnoreRule::only, &["a*b?.txt"], &["axbx.txt"]),
        ("end  ", IgnoreRule::only, &["end  "], &["end", "end "]),
        (
            "back\\slash",
            IgnoreRule::only,
            &["back\\slash"],
            &["backslash"],
        ),
    ];
    let plain: [(&str, Make, &[&str], &[&str]); 7] = [
        ("x.log", IgnoreRule::only, &["x.log"], &["in/x.log"]),
        ("in/x.log", IgnoreRule::only, &["in/x.log"], &["x.log"]),
        ("x[1].log", IgnoreRule::only, &["x[1].log"], &["x1.log"]),
        (
            "x.log",
            IgnoreRule::ending,
            &["x.log", "in/y.log"],
            &["log"],
        ),
        (
            "in/.DS_Store",
            IgnoreRule::named,
            &[".DS_Store", "in/.DS_Store"],
            &["a.DS_Store"],
        ),
        (
            "#notes",
            IgnoreRule::named,
            &["#notes", "in/#notes"],
            &["notes"],
        ),
        (
            "new/",
            IgnoreRule::only,
            &["new/a", "new/b/c"],
            &["in/new/a"],
        ),
    ];
    for (name, make, ignored, not) in plain.into_iter().chain(strange) {
        let repo = fixture().commit("one").build();
        let backend = HybridBackend::open(repo.path()).unwrap();
        for file in ignored.iter().chain(not) {
            let file = repo.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "x\n").unwrap();
        }
        let rule = make(Path::new(name)).expect("it can be written");
        backend.ignore(&rule).unwrap();
        let listed = repo.git(["ls-files", "--others", "--exclude-standard", "-z"]);
        let listed: Vec<&str> = listed.trim_end_matches('\0').split('\0').collect();
        for file in ignored {
            assert!(!listed.contains(file), "{file} by {}", rule.line());
        }
        for file in not {
            assert!(listed.contains(file), "{file} by {}", rule.line());
        }
        // Again there is nothing to add.
        backend.ignore(&rule).unwrap();
        let written = fs::read_to_string(repo.path().join(".gitignore")).unwrap();
        assert_eq!(written, format!("{}\n", rule.line()));
    }
    assert_eq!(IgnoreRule::only(Path::new("two\nlines")), None);
    assert_eq!(IgnoreRule::ending(Path::new(".DS_Store")), None);
}
