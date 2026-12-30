//! The application without a window, over real repositories: a message goes in as
//! a click would send it, and Git says what came of it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use hidegit_app::changes::{ChangedFile, Commit, Staged};
use hidegit_app::state::{DetailPane, OpenRepo, Selection};
use hidegit_app::task::Item;
use hidegit_app::{Hidegit, Message, RepoMessage, Task};
use hidegit_core::model::{FileDiffContent, Head, ObjectId, RepoState};
use hidegit_core::ops::{CheckoutTarget, ForceMode, ResetMode, StartPoint, StashOp};
use hidegit_core::watch::Change;

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    /// A repository with one commit, of what `script` leaves behind.
    fn holding(script: &str) -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        repo.sh("git init -q -b main . && git config core.autocrlf false");
        repo.sh("git config user.name T && git config user.email t@example.invalid");
        repo.sh(script);
        repo.sh("git add --all && git commit -q --allow-empty -m first");
        repo
    }

    fn sh(&self, script: &str) -> String {
        let out = Command::new("sh")
            .args(["-ec", script])
            .current_dir(self.dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}\n{said}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
    }

    /// Whether the configuration of this machine, which hideGit reads too, sets `key`.
    fn machine_says(&self, key: &str) -> bool {
        let mut git = Command::new("git");
        git.args(["config", "--get", key])
            .current_dir(self.dir.path());
        git.output().unwrap().status.success()
    }

    /// Opened, with the working directory on screen.
    fn opened(&self) -> Driver {
        // Not `Hidegit::new`, which also reads the keychain, and that can ask.
        let (sent, arrived) = channel();
        let mut driver = Driver {
            app: Hidegit::default(),
            runtime: tokio::runtime::Runtime::new().unwrap(),
            sent,
            arrived,
        };
        let open = Message::OpenRepository(self.dir.path().to_path_buf());
        let task = driver.app.update(open);
        driver.run(task);
        driver.until("it opens", |app| !app.app.repos.is_empty());
        driver.send(RepoMessage::Selected(Selection::WorkingDirectory));
        driver.until("the working directory is read", |app| {
            matches!(app.app.repos[0].detail, DetailPane::WorkingDirectory { .. })
        });
        driver
    }
}

/// What a window does with the tasks `update` hands back.
struct Driver {
    app: Hidegit,
    runtime: tokio::runtime::Runtime,
    sent: Sender<Message>,
    arrived: Receiver<Message>,
}

impl Driver {
    /// Pushes without a question.
    fn push(&mut self) {
        let target = self.app.app.repos[0]
            .push_target()
            .expect("somewhere to go");
        assert!(!target.is_doubtful, "{target:?}");
        self.send(RepoMessage::PushConfirmed {
            force: ForceMode::None,
            target,
        });
    }

    fn run(&self, task: Task<Message>) {
        let Some(mut stream) = task.into_stream() else {
            return;
        };
        let sent = self.sent.clone();
        self.runtime.spawn(async move {
            while let Some(item) = stream.next().await {
                // Nothing here is a question for a window.
                if let Item::Message(message) = item {
                    let _ = sent.send(message);
                }
            }
        });
    }

    fn send(&mut self, message: RepoMessage) {
        let task = self.app.update(Message::Repo(0, message));
        self.run(task);
    }

    /// Goes on until `done`, which has to come.
    fn until(&mut self, what: &str, done: impl Fn(&Hidegit) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(&self.app) {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(message) = self.arrived.recv_timeout(left) else {
                let toasts: Vec<_> = self.app.app.toasts.iter().collect();
                panic!("never: {what}\n{toasts:?}");
            };
            let task = self.app.update(message);
            self.run(task);
        }
    }

    fn repo(&self) -> &OpenRepo {
        &self.app.app.repos[0]
    }

    /// Presses the checkbox of a file.
    fn toggle(&mut self, path: &str) {
        let files = self.repo().changed_files();
        let file = files.iter().find(|file| file.path == Path::new(path));
        let message = file.and_then(ChangedFile::toggled);
        self.send(message.unwrap_or_else(|| panic!("no checkbox for {path}")));
    }

    /// Answers the question on screen with its button.
    fn confirm(&mut self) {
        let asked = self.app.app.confirming.take().expect("a question");
        let task = self.app.update(*asked.action);
        self.run(task);
    }

    fn write(&mut self, subject: &str) {
        self.send(RepoMessage::SubjectChanged(subject.to_owned()));
    }
}

/// A renamed file is one row, and only the new name went to Git: the old one
/// stayed in the index, and a commit had the file twice.
#[test]
fn a_renamed_file_is_staged_unstaged_and_discarded_as_the_one_file_it_is() {
    let repo = Repo::holding("seq 9 > old && echo 1 > other");
    repo.sh("mv old new && echo 10 >> new");
    let mut app = repo.opened();
    let status = || repo.sh("git status --porcelain");
    assert_eq!(app.repo().status.unstaged.len(), 1);

    // In the index, as a tick puts it there once anything else is.
    app.send(RepoMessage::StageRequested(vec![PathBuf::from("new")]));
    app.until("it is staged", |app| {
        !app.app.repos[0].status.staged.is_empty()
    });
    assert_eq!(status(), "R  old -> new");
    app.toggle("new");
    app.until("it is not", |app| app.app.repos[0].status.staged.is_empty());
    assert_eq!(status(), " D old\n?? new");

    app.send(RepoMessage::DiscardRequested(vec![PathBuf::from("new")]));
    let asked = app.app.app.confirming.as_ref().expect("a question");
    assert!(
        asked.body.starts_with("new will be old again"),
        "{}",
        asked.body
    );
    app.confirm();
    app.until("it is as it was", |app| app.app.repos[0].status.is_clean());
    assert_eq!(repo.sh("git status --porcelain; ls"), "old\nother");
}

/// What the question says and what is done come from the same place, for every way
/// a file can be new.
#[test]
fn a_discard_deletes_the_files_that_its_question_says_it_deletes() {
    let repo = Repo::holding("echo 1 > changed && echo 1 > let-go && echo '*.log' > .gitignore");
    repo.sh("echo 2 > changed && echo 1 > new && echo 1 > named && git add --intent-to-add named");
    repo.sh("git rm -q --cached let-go");
    repo.sh("mkdir -p folder/deep && echo 1 > folder/deep/x && echo 1 > folder/kept.log");
    // New and staged: Git has the first version of it.
    repo.sh("echo 1 > staged && git add staged && echo 2 > staged");
    let there = |path: &str| repo.dir.path().join(path).exists();
    let mut app = repo.opened();

    for (path, file, deletes) in [
        ("new", "new", true),
        ("named", "named", true),
        ("let-go", "let-go", true),
        ("folder/", "folder/deep/x", true),
        ("staged", "staged", false),
        ("changed", "changed", false),
    ] {
        let row = app.repo().status.clone();
        let rows = ChangedFile::all(&row);
        assert!(rows.iter().any(|row| row.path == Path::new(path)), "{path}");
        assert!(there(file), "{path}");
        app.send(RepoMessage::DiscardRequested(vec![PathBuf::from(path)]));
        let asked = app.app.app.confirming.as_ref().expect("a question");
        let button = if deletes { "Delete" } else { "Discard" };
        assert_eq!(asked.confirm_label, button, "{path}");
        assert_eq!(asked.body.contains("will be deleted"), deletes, "{path}");
        app.confirm();
        app.until(path, |app| *app.app.repos[0].status != *row);
        assert_eq!(there(file), !deletes, "{path}");
    }
    assert!(there("folder/kept.log"), "Git ignores it");
    assert_eq!(repo.sh("cat staged changed"), "1\n1");
}

#[test]
fn commit_all_records_a_rename_and_not_a_second_copy() {
    let repo = Repo::holding("seq 9 > old");
    repo.sh("mv old new");
    let mut app = repo.opened();
    app.write("rename it");
    app.send(RepoMessage::CommitAllRequested);
    app.until("it is committed", |app| {
        app.app.repos[0].last_commit.is_some()
    });
    assert_eq!(repo.sh("git ls-tree --name-only HEAD"), "new");
    assert_eq!(repo.sh("git status --porcelain"), "");
}

/// The newest commit in the graph is not always the one checked out. Amending
/// began from the message of whichever branch was committed to last.
#[test]
fn amending_starts_from_the_message_of_the_commit_it_replaces() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git commit -q --amend -m 'mine' -m 'and why'");
    repo.sh(
        "git switch -q -c other && git commit -q --allow-empty --date=2099-01-01T00:00:00 -m theirs",
    );
    repo.sh("GIT_COMMITTER_DATE=2099-01-01T00:00:00 git commit -q --amend --no-edit --allow-empty");
    repo.sh("git switch -q main");
    let mut app = repo.opened();
    app.send(RepoMessage::AmendToggled(true));
    app.until("there is a message", |app| {
        !app.app.repos[0].draft.subject.is_empty()
    });
    let draft = &app.repo().draft;
    assert_eq!((&*draft.subject, &*draft.body), ("mine", "and why"));
}

/// A hook that refuses a merge commit leaves the merge begun and everything in
/// it staged. All there was on screen was the error.
#[test]
fn a_write_that_fails_half_way_shows_where_it_got_to() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git switch -q -c side && echo 1 > theirs && git add . && git commit -qm side");
    repo.sh("git switch -q main && echo 1 > ours && git add . && git commit -qm main");
    repo.sh("printf '#!/bin/sh\\necho no >&2; exit 1\\n' > .git/hooks/pre-merge-commit");
    repo.sh("chmod +x .git/hooks/pre-merge-commit");
    let mut app = repo.opened();
    app.send(RepoMessage::MergeRequested("side".to_owned()));
    app.until("the merge is on screen", |app| {
        let repo = &app.app.repos[0];
        repo.state == RepoState::Merging && repo.status.staged.len() == 1
    });
    assert_eq!(app.app.app.toasts.len(), 1);

    // Nothing was staged before, and a commit that is refused does not change that.
    repo.sh("git merge --abort && echo 2 > f && echo new > new");
    repo.sh("mv .git/hooks/pre-merge-commit .git/hooks/pre-commit");
    let before = repo.sh("git status --porcelain");
    let mut app = repo.opened();
    app.write("all of it");
    app.send(RepoMessage::CommitAllRequested);
    app.until("it is refused", |app| !app.app.toasts.is_empty());
    assert_eq!(repo.sh("git status --porcelain"), before);
    assert_eq!(app.repo().draft.subject, "all of it");
}

/// `i.log` is ignored here and tracked on `side`, and `u` is tracked on `side`.
/// Every way to bring them asks first, and a no leaves them as they are.
#[test]
fn nothing_in_no_commit_is_replaced_without_a_question() {
    let repo = Repo::holding("echo '*.log' > .gitignore");
    repo.sh(
        "git switch -q -c side && echo 1 > i.log && echo 1 > u && git add -f . && git commit -qm side
         git switch -q main && echo mine > i.log",
    );
    let side = repo.sh("git rev-parse side");
    let id = ObjectId::from_hex(&side).unwrap();
    let branch = || CheckoutTarget::Branch("side".to_owned());
    let ways: [fn(ObjectId, CheckoutTarget) -> RepoMessage; 5] = [
        |_, to| RepoMessage::CheckoutRequested(to),
        |_, _| RepoMessage::MergeRequested("side".to_owned()),
        |id, _| RepoMessage::CherryPickRequested(id),
        |to, _| RepoMessage::ResetRequested {
            to,
            mode: ResetMode::Hard,
        },
        |_, _| RepoMessage::RebaseRequested {
            onto: "side".to_owned(),
            autosquash: false,
        },
    ];
    for way in ways {
        let mut app = repo.opened();
        app.send(way(id, branch()));
        app.until("it asks", |app| app.app.confirming.is_some());
        let asked = app.app.app.confirming.as_ref().unwrap();
        assert!(asked.body.contains("i.log"), "{}", asked.body);
        assert!(!asked.body.contains("\nu\n"), "{}", asked.body);
        assert_eq!(
            repo.sh("cat i.log; git branch --show-current"),
            "mine\nmain"
        );
    }

    // A hard reset names the others too, which only it replaces.
    repo.sh("echo mine > u");
    let mut app = repo.opened();
    app.send(ways[3](id, branch()));
    app.until("it asks", |app| app.app.confirming.is_some());
    let asked = app.app.app.confirming.as_ref().unwrap();
    assert!(asked.body.ends_with("\n\ni.log\nu"), "{}", asked.body);
    repo.sh("rm u");

    // And a yes goes ahead.
    let mut app = repo.opened();
    app.send(ways[0](id, branch()));
    app.until("it asks", |app| app.app.confirming.is_some());
    app.confirm();
    app.until(
        "it switched",
        |app| matches!(&app.app.repos[0].head, Head::Branch { name, .. } if name.short == "side"),
    );
    assert_eq!(repo.sh("cat i.log"), "1");
}

#[test]
fn a_pull_asks_before_it_replaces_an_ignored_file() {
    let repo = Repo::holding("echo '*.log' > .gitignore");
    repo.sh(
        "git init -q --bare .git/far.git && git remote add origin .git/far.git
         git push -q -u origin main && echo 1 > i.log && git add -f . && git commit -qm log
         git push -q && git reset -q --hard HEAD~1 && git update-ref refs/remotes/origin/main HEAD
         echo mine > i.log",
    );
    let mut app = repo.opened();
    app.send(RepoMessage::PullRequested);
    app.until("it asks", |app| app.app.confirming.is_some());
    assert_eq!(repo.sh("cat i.log; git log --format=%s"), "mine\nfirst");
    app.confirm();
    app.until("it pulled", |app| app.app.repos[0].pending.is_none());
    assert_eq!(repo.sh("cat i.log; git log --format=%s -1"), "1\nlog");
}

#[test]
fn reverting_a_merge_says_what_that_takes_back_and_from_where() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh(
        "git switch -q -c side && echo 1 > theirs && git add . && git commit -qm theirs
         git switch -q main && echo 1 > ours && git add . && git commit -qm 'my own'
         git merge -q --no-ff -m joined side",
    );
    let merge = ObjectId::from_hex(&repo.sh("git rev-parse HEAD")).unwrap();
    let mut app = repo.opened();
    app.until("the history is there", |app| {
        !app.app.repos[0].graph.commits.is_empty()
    });
    app.send(RepoMessage::RevertRequested(merge));
    app.until("it asks", |app| app.app.confirming.is_some());
    let asked = app.app.app.confirming.as_ref().unwrap();
    let parent = repo.sh("git rev-parse --short=7 HEAD^1");
    let named = format!("{parent} “my own”");
    assert!(asked.body.contains(&named), "{}", asked.body);
    app.confirm();
    app.until("it is reverted", |_| repo.sh("git ls-files") == "f\nours");
}

/// Both leave conflicts and a stash, and the list of stashes is not where anybody
/// looks after a rebase.
#[test]
fn a_stash_that_was_kept_is_said() {
    let repo = Repo::holding("echo 0 > f");
    repo.sh("echo stashed > f && git stash push -q && echo 1 > f && git commit -qam 1");
    let said = |app: &Driver| {
        let toasts = app.app.app.toasts.iter();
        toasts
            .map(|toast| toast.summary.clone())
            .collect::<Vec<_>>()
    };
    let stash = ObjectId::from_hex(&repo.sh("git rev-parse stash")).unwrap();
    let mut app = repo.opened();
    app.send(RepoMessage::StashRequested(StashOp::Pop(stash)));
    app.until("the conflict is there", |app| {
        !app.app.repos[0].status.conflicted.is_empty()
    });
    assert_eq!(said(&app), ["The stash was kept"]);

    repo.sh("git reset -q --hard && git stash drop -q && git config rebase.autoStash true");
    repo.sh("git switch -q -c side HEAD~1 && echo n > n && git add n && git commit -qm n");
    repo.sh("echo mine > f");
    let mut app = repo.opened();
    app.send(RepoMessage::RebaseConfirmed {
        onto: "main".to_owned(),
        autosquash: false,
    });
    app.until("the conflict is there", |app| {
        !app.app.repos[0].status.conflicted.is_empty()
    });
    assert_eq!(said(&app).len(), 1);
    assert!(said(&app)[0].contains("left conflicts"), "{:?}", said(&app));
}

/// The plan of an interactive rebase says it, and this question did not.
#[test]
fn a_rebase_that_flattens_merges_says_how_many() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh(
        "git switch -q -c other && echo 1 > a && git add a && git commit -qm a
         git switch -q -c side main && echo 1 > b && git add b && git commit -qm b
         git merge -q --no-ff -m joined other && git switch -q main
         echo 2 > f && git commit -qam f",
    );
    let asked = |onto: &str| {
        let mut app = repo.opened();
        app.send(RepoMessage::RebaseRequested {
            onto: onto.to_owned(),
            autosquash: false,
        });
        app.until("it asks", |app| app.app.confirming.is_some());
        app.app.app.confirming.unwrap().body
    };
    assert!(!asked("other").contains("left out"), "there are none");
    repo.sh("git switch -q side");
    assert!(
        asked("main").contains("1 merge is left out"),
        "{}",
        asked("main")
    );
    // With this set, Git makes them again.
    repo.sh("git config rebase.rebaseMerges true");
    assert!(!asked("main").contains("left out"), "{}", asked("main"));
}

/// Git takes a repository inside this one for a commit and not for files. It was
/// staged like any folder, and a discard of it did nothing and said it went well.
#[test]
fn a_repository_inside_is_not_staged_or_discarded_without_a_word() {
    let repo = Repo::holding("echo 1 > f && mkdir lib && cp f lib");
    let inner = "git init -q . && echo 1 > x && git add . && \
                 git -c user.name=T -c user.email=t@example.invalid commit -qm x";
    repo.sh(&format!(
        "mkdir -p folder/inner && cd folder/inner && {inner}"
    ));
    repo.sh("echo 2 > f && echo 1 > folder/note");
    let mut app = repo.opened();
    let inner = PathBuf::from("folder/inner");
    assert_eq!(app.repo().status.nested, std::slice::from_ref(&inner));

    app.send(RepoMessage::StageRequested(vec![inner.clone()]));
    let asked = app.app.app.confirming.take().expect("it asks");
    assert!(asked.body.contains("folder/inner"), "{}", asked.body);
    app.write("all of it");
    app.send(RepoMessage::CommitAllRequested);
    assert!(app.app.app.confirming.is_some(), "and here too");
    app.confirm();
    app.until("it is committed", |app| {
        app.app.repos[0].last_commit.is_some()
    });
    assert!(
        repo.sh("git ls-tree HEAD folder/inner")
            .starts_with("160000")
    );

    // Moved on, it is like a submodule.
    repo.sh("cd folder/inner && git -c user.name=T -c user.email=t@example.invalid commit -q --allow-empty -m y");
    repo.sh("echo 3 > f");
    let mut app = repo.opened();
    app.send(RepoMessage::DiscardRequested(vec![inner.clone()]));
    assert!(app.app.app.confirming.is_none(), "{:?}", app.repo().status);
    assert_eq!(app.app.app.toasts.len(), 1, "it says why");
    app.send(RepoMessage::DiscardRequested(vec![
        inner,
        PathBuf::from("f"),
    ]));
    let asked = app.app.app.confirming.as_ref().expect("for the file");
    assert!(
        asked.body.contains("Changes to f will be lost"),
        "{}",
        asked.body
    );
    assert!(asked.body.contains("Left alone"), "{}", asked.body);
}

/// Alone in a folder that is new as well, Git lists the folder.
#[test]
fn a_repository_is_found_inside_a_folder_that_is_new() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("mkdir -p new/deep/inner && cd new/deep/inner && git init -q .");
    let app = repo.opened();
    let status = &app.repo().status;
    assert!(!status.nested.is_empty(), "{status:?}");
    assert_eq!(status.new_repositories(&status.untracked), status.nested);
}

/// `git` leaves the new branch following the one it was started from, and refuses
/// to push it there. Here the push went to `main` of everybody.
#[test]
fn a_branch_started_from_one_of_a_remote_is_published_under_its_own_name() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git init -q --bare .git/up && git remote add origin .git/up
             git push -q origin main && git fetch -q origin");
    let before = repo.sh("git -C .git/up rev-parse main");
    let mut app = repo.opened();
    app.send(RepoMessage::CheckoutRequested(CheckoutTarget::NewBranch {
        name: "topic".to_owned(),
        from: StartPoint::Ref("refs/remotes/origin/main".to_owned()),
    }));
    app.until("it is checked out", |app| on(app, "topic"));
    repo.sh("echo 2 > f && git commit -qam second");
    app.push();
    app.until("it is pushed", |app| {
        let repo = &app.app.repos[0];
        repo.pending.is_none() && repo.refs.locals.iter().any(|b| b.upstream.is_some())
    });
    assert_eq!(repo.sh("git -C .git/up rev-parse main"), before);
    assert_eq!(
        repo.sh("git -C .git/up rev-parse topic"),
        repo.sh("git rev-parse HEAD")
    );
}

/// The way of working with a fork: fetched from one, pushed to the other.
#[test]
fn a_push_goes_to_the_remote_that_is_set_for_pushing() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh("git init -q --bare .git/up && git init -q --bare .git/fork
             git remote add origin .git/up && git remote add me/fork .git/fork
             git push -q -u origin main && git config remote.pushDefault me/fork
             echo 2 > f && git commit -qam second");
    let before = repo.sh("git -C .git/up rev-parse main");
    let mut app = repo.opened();
    app.push();
    app.until("it is pushed", |app| app.app.repos[0].pending.is_none());
    assert_eq!(repo.sh("git -C .git/up rev-parse main"), before);
    assert_eq!(
        repo.sh("git -C .git/fork rev-parse main"),
        repo.sh("git rev-parse HEAD")
    );
    assert_eq!(repo.sh("git config branch.main.remote"), "origin");
}

fn on(app: &Hidegit, branch: &str) -> bool {
    matches!(&app.app.repos[0].head, Head::Branch { name, .. } if name.short == branch)
}

#[test]
fn a_remote_with_a_slash_in_its_name_is_pushed_to() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh(
        "git init -q --bare .git/fork && git remote add me/fork .git/fork
             git push -q -u me/fork main && echo 2 > f && git commit -qam second",
    );
    let mut app = repo.opened();
    app.push();
    app.until("it is pushed", |app| app.app.repos[0].pending.is_none());
    assert_eq!(
        repo.sh("git -C .git/fork rev-parse main"),
        repo.sh("git rev-parse HEAD")
    );
}

#[test]
fn a_commit_that_cannot_be_signed_keeps_its_message_and_says_what_is_wrong() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh(
        "git config gpg.format ssh && git config gpg.ssh.program ssh-keygen
             git config user.signingKey /nowhere/key && git config commit.gpgSign true
             echo 2 > f && git add f",
    );
    let before = repo.sh("git status --porcelain");
    let mut app = repo.opened();
    app.write("mine");
    app.send(RepoMessage::CommitRequested);
    app.until("it is said", |app| !app.app.toasts.is_empty());
    let toast = &app.app.app.toasts[0];
    assert_eq!(toast.summary, "It could not be signed");
    assert!(toast.details.contains("/nowhere/key"), "{}", toast.details);
    assert_eq!(app.repo().draft.subject, "mine");
    assert_eq!(repo.sh("git status --porcelain"), before);
}

/// The ordinary day: a commit here, and one of somebody else there. Git refuses to pull
/// until it has been told once what to do with that.
#[test]
fn a_pull_with_commits_on_both_sides_asks_which_way() {
    for (choice, parents) in [(0, 2), (1, 1)] {
        let repo = Repo::holding("echo 1 > f");
        // Git for Windows is installed with an answer, and then there is no question.
        if repo.machine_says("pull.rebase") || repo.machine_says("pull.ff") {
            eprintln!("skipped: this machine's Git configuration says how to pull");
            return;
        }
        repo.sh(
            "git init -q --bare -b main .git/up && git remote add origin .git/up
                 git push -q -u origin main && git clone -q .git/up .git/other
                 cd .git/other && echo 2 > theirs && git add . && git config user.name O
                 git config user.email o@example.invalid && git commit -qm theirs
                 git push -q && cd ../.. && echo 3 > mine && git add . && git commit -qm mine",
        );
        let mut app = repo.opened();
        app.send(RepoMessage::PullRequested);
        app.until("it asks", |app| app.app.sheet.is_some());
        let sheet = app.app.app.sheet.take().unwrap();
        assert!(sheet.title.contains("origin/main"), "{}", sheet.title);
        let Message::Repo(0, go) = sheet.items[choice].message.clone() else {
            panic!("{:?}", sheet.items);
        };
        app.send(go);
        app.until("it is there", |app| app.app.repos[0].pending.is_none());
        assert!(app.app.app.toasts.is_empty(), "{:?}", app.app.app.toasts);
        assert_eq!(repo.sh("ls"), "f\nmine\ntheirs");
        let line = repo.sh("git rev-list --parents -1 HEAD");
        assert_eq!(line.split(' ').count() - 1, parents);
    }
}

/// Checking out or merging in a big repository takes a while, and nothing on screen
/// said that anything was going on.
#[test]
fn what_takes_a_while_on_this_machine_says_so() {
    let repo = Repo::holding("echo 1 > f");
    repo.sh(
        "git branch other; printf '#!/bin/sh\nsleep 1\n' > .git/hooks/post-checkout
             chmod +x .git/hooks/post-checkout",
    );
    let mut app = repo.opened();
    let other = CheckoutTarget::Branch("other".to_owned());
    app.send(RepoMessage::CheckoutRequested(other));
    app.until("it says so", |app| app.app.repos[0].working().is_some());
    app.until("it is over", |app| app.app.repos[0].working().is_none());
    app.until("it is there", |app| {
        app.app.repos[0].head_label(&app.app.text) == "other"
    });
}

impl Driver {
    /// The files of the next commit, with those that are only partly in it.
    fn ticked(&self) -> (Vec<String>, Vec<String>) {
        let files = self.repo().changed_files();
        let with = |how| {
            let files = files.iter().filter(move |file| file.staged == how);
            files.map(|file| file.path.display().to_string()).collect()
        };
        (with(Staged::Everything), with(Staged::Partly))
    }

    /// The box above all of them.
    fn tick_all(&mut self, on: bool) {
        let files = self.repo().changed_files();
        let paths = files.iter().map(|file| file.path.clone()).collect();
        self.send(RepoMessage::Ticked(paths, on));
    }

    fn commits(&mut self, subject: &str) {
        self.write(subject);
        let repo = self.repo();
        let message = Commit::of(repo).message(&repo.draft);
        self.send(message.expect("there is something to commit"));
        self.until("it is committed and read", |app| {
            let repo = &app.app.repos[0];
            repo.last_commit.is_some() && !repo.ticks.is_committing()
        });
    }

    fn open(&mut self, path: &str) {
        let files = self.repo().changed_files();
        let file = files.iter().find(|file| file.path == Path::new(path));
        self.send(RepoMessage::StagingRowSelected(file.unwrap().row));
    }
}

/// The box above the files stayed half ticked over a folder with nothing in it for Git, and
/// pressing it again staged everything once more.
#[test]
fn all_files_are_ticked_and_one_press_takes_them_all_out() {
    let repo = Repo::holding("echo 1 > a && echo 1 > b && echo '*.log' > .gitignore");
    repo.sh("echo 2 > a && echo 2 > b && echo 1 > c");
    repo.sh("mkdir -p reports/empty && echo 1 > reports/x.log");
    let mut app = repo.opened();
    let status = repo.sh("git status --porcelain");
    assert_eq!(app.ticked().0, ["a", "b", "c"]);
    assert_eq!(Commit::of(app.repo()), Commit::Ticked(3));

    // All of it at once, with nothing to wait for and nothing written.
    app.tick_all(false);
    assert!(app.ticked().0.is_empty());
    assert_eq!(Commit::of(app.repo()), Commit::Nothing);
    app.tick_all(true);
    app.toggle("b");
    assert_eq!(app.ticked().0, ["a", "c"]);
    assert_eq!(repo.sh("git status --porcelain"), status);

    app.commits("without b");
    assert_eq!(repo.sh("git show --format= --name-only HEAD"), "a\nc");
    // It was left out, and still is.
    assert_eq!(app.ticked(), (vec![], vec![]), "{:?}", app.repo().status);
    app.toggle("b");
    app.commits("b");
    assert_eq!(repo.sh("git status --porcelain"), "");
}

#[test]
fn a_line_without_a_tick_stays_out_of_the_commit_wherever_it_moves() {
    let repo = Repo::holding("seq 9 > f && echo 1 > g");
    repo.sh("printf 'top\n1\n2\n3\n4\n5\n6\n7\n8\n9\nmine\n' > f && echo 2 > g");
    let mut app = repo.opened();
    app.open("f");
    let mine = |app: &Driver| {
        let DetailPane::WorkingDirectory { unstaged, .. } = &app.repo().detail else {
            panic!("the working directory is open");
        };
        let FileDiffContent::Text { hunks } = &unstaged.files[0].content else {
            panic!("it is text");
        };
        let lines = hunks.last().unwrap().lines.iter();
        let at = lines.enumerate().find(|(_, line)| line.text == "mine");
        (hunks.len() - 1, at.expect("it is there").0)
    };
    let place = mine(&app);
    assert!(app.repo().is_line_ticked(place));
    app.send(RepoMessage::LinesPicked(vec![place], false));
    assert_eq!(app.ticked(), (vec!["g".to_owned()], vec!["f".to_owned()]));

    // Lines above it are new now.
    repo.sh("printf 'top\n1\n2\n3\n4\n5\n6\n7\n8\nnew\n9\nmine\n' > f");
    app.send(RepoMessage::RepositoryChanged(Change::Worktree));
    app.until("the edit is read", |app| {
        !app.app.repos[0].is_line_ticked(place) || app.app.repos[0].lines_left_out().len() == 1
    });
    app.until("it has moved", |app| {
        let left = app.app.repos[0].lines_left_out();
        left.len() == 1 && !left.contains(&place)
    });
    assert!(!app.repo().is_line_ticked(mine(&app)));

    app.commits("without mine");
    assert_eq!(repo.sh("git show HEAD:f | tail -2"), "new\n9");
    assert_eq!(repo.sh("git show HEAD:g"), "2");
    assert_eq!(repo.sh("git status --porcelain"), " M f");
    app.until("the rest is read", |app| {
        !app.app.repos[0].status.unstaged.is_empty()
    });
    assert_eq!(
        app.ticked(),
        (vec![], vec![]),
        "it is not in the next either"
    );
}

/// Every save read the diffs of everything that had changed.
#[test]
fn of_many_changed_files_those_are_read_that_are_looked_at_or_taken_in_part() {
    let repo = Repo::holding("for f in a b c d e f; do printf '1\\n2\\n' > $f; done");
    repo.sh("for f in a b c d e f; do printf '1\\n2\\nin\\nout\\n' > $f; done; git add f");
    // Whether all of `wanted` are, and none of `others`.
    let read = |app: &Hidegit, wanted: &[&str], others: &[&str]| {
        let DetailPane::WorkingDirectory {
            staged, unstaged, ..
        } = &app.app.repos[0].detail
        else {
            return false;
        };
        let files = || unstaged.files.iter().chain(&staged.files);
        let is_read = |name: &&str| {
            files()
                .any(|file| file.path == Path::new(name) && file.content != FileDiffContent::Unread)
        };
        wanted.iter().all(is_read) && !others.iter().any(is_read)
    };
    let mut app = repo.opened();
    app.until("the next one is read", |app| {
        read(app, &["a", "b"], &["c", "d", "e", "f"])
    });
    app.open("f");
    app.until("what is staged is read", |app| {
        read(app, &["f"], &["c", "d", "e"])
    });
    repo.sh("git restore --staged f");
    app.send(RepoMessage::RepositoryChanged(Change::Worktree));
    app.until("it is not staged", |app| {
        app.app.repos[0].status.staged.is_empty() && read(app, &["e", "f"], &["a", "c", "d"])
    });

    app.open("a");
    app.until("it is read", |app| read(app, &["a", "b"], &["c", "d"]));
    app.send(RepoMessage::LinesPicked(vec![(0, 3)], false));
    assert_eq!(app.ticked().1, ["a"]);
    // It is saved while another one is open, and its line without a tick moves.
    app.open("d");
    repo.sh("printf 'top\n1\n2\nin\nout\n' > a");
    app.send(RepoMessage::RepositoryChanged(Change::Worktree));
    app.until("the save is read", |app| {
        read(app, &["a", "c", "d", "e"], &["b", "f"])
    });
    app.commits("in part");
    assert_eq!(repo.sh("git show HEAD:a"), "top\n1\n2\nin");
    assert_eq!(repo.sh("git show HEAD:d"), "1\n2\nin\nout");
    assert_eq!(repo.sh("git status --porcelain"), " M a");
}

/// A click was a `git` and a whole look at the repository, and a second one before that
/// was over met the lock of the first.
#[test]
fn with_something_staged_quick_clicks_are_shown_at_once_and_all_get_there() {
    let repo = Repo::holding("for f in 1 2 3 4 5 6; do echo 1 > f$f; done");
    repo.sh("for f in 1 2 3 4 5 6; do echo 2 > f$f; done; git add f1");
    let mut app = repo.opened();
    assert_eq!(app.ticked().0, ["f1"], "somebody chose it");
    for file in ["f2", "f3", "f4", "f2", "f5", "f1"] {
        app.toggle(file);
    }
    assert_eq!(app.ticked().0, ["f3", "f4", "f5"], "before any git ran");
    app.write("three");
    app.send(RepoMessage::CommitRequested);
    app.until("it is committed", |app| {
        app.app.repos[0].last_commit.is_some()
    });
    assert_eq!(repo.sh("git show --format= --name-only HEAD"), "f3\nf4\nf5");
    app.until("the rest is read", |app| {
        app.app.repos[0].status.staged.is_empty()
    });
    assert!(app.ticked().0.is_empty(), "what was left out stays out");
}

#[test]
fn a_commit_that_a_hook_refuses_leaves_the_index_and_the_ticks_as_they_were() {
    let repo = Repo::holding("echo 1 > a && echo 1 > b");
    repo.sh("echo 2 > a && echo 2 > b");
    repo.sh("mkdir -p .git/hooks && printf '#!/bin/sh\nexit 1\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
    let mut app = repo.opened();
    let status = repo.sh("git status --porcelain");
    app.toggle("b");
    app.write("no");
    app.send(RepoMessage::CommitAllRequested);
    app.until("it says so", |app| !app.app.toasts.is_empty());
    app.until("it is read again", |app| {
        !app.app.repos[0].ticks.is_committing()
    });
    assert_eq!(repo.sh("git status --porcelain"), status);
    assert_eq!(app.ticked().0, ["a"]);
    assert_eq!(app.repo().draft.subject, "no");
}

/// Only the first page was left of it. Whoever was further down saw nothing, and the wide
/// history took rows that were not there.
#[test]
fn all_of_a_long_history_is_there_after_a_refresh() {
    let repo = Repo::holding("echo a > a");
    // Two pages, and a part of the third.
    let commit = r#"
        for n in $(seq 4500); do
            printf 'commit refs/heads/main\nmark :%d\ncommitter T <t@example.invalid> %d +0000\n' $n $((n + 1700000000))
            printf 'data 1\nc\n%s\n' "$([ $n = 1 ] || echo "from :$((n - 1))")"
        done | git fast-import --quiet --force"#;
    repo.sh(commit);
    repo.sh("git reset -q");
    let mut app = repo.opened();
    let is_whole = |app: &Hidegit| app.app.repos[0].graph.commits.len() == 4500;
    app.until("all of it is read", is_whole);
    app.send(RepoMessage::ViewportChanged(20));
    app.send(RepoMessage::GraphScrolledTo(0.9));
    let at = app.repo().graph.anchor();

    // No commit came or went, so it is the same history with other names.
    let changed = || RepoMessage::RepositoryChanged(Change::Repository);
    let reading = app.repo().graph.reading;
    repo.sh("git branch zero main~2 && git switch -q --detach main~3");
    app.send(changed());
    app.until("it is checked out", |app| {
        matches!(app.app.repos[0].head, Head::Detached { .. })
    });
    let graph = &app.repo().graph;
    let names = |row: usize| {
        graph.commits[row]
            .refs
            .iter()
            .map(|name| name.short.as_str())
    };
    assert!(names(0).eq(["main"]) && names(2).eq(["zero"]) && names(3).count() == 0);
    assert!(graph.reading == reading && graph.fresh.is_none());
    repo.sh("git switch -q main && git branch -q -D zero");
    app.send(changed());
    app.until("it is checked out again", |app| {
        app.app.repos[0].refs.locals.len() == 1
    });
    let graph = &app.repo().graph;
    assert!(graph.commits[2].refs.is_empty() && graph.reading == reading);

    // One reading is under way when the next begins.
    repo.sh("git branch one main~3 && git commit -q --allow-empty -m one");
    app.send(changed());
    app.until("the branch is there", |app| {
        app.app.repos[0].refs.locals.len() == 2
    });
    repo.sh("git branch two main~5 && git commit -q --allow-empty -m new");
    app.send(changed());
    app.until("all of it is read again", |app| {
        let graph = &app.app.repos[0].graph;
        assert!(graph.anchor().is_some(), "there is always something to see");
        graph.commits.len() == 4502 && graph.fresh.is_none()
    });
    let graph = &app.repo().graph;
    assert_eq!((graph.anchor(), graph.known.len()), (at, 4502));

    // The same one is asked for once, however often the scrollbar moves.
    repo.sh("git branch three main~5 && git commit -q --allow-empty -m three");
    app.send(changed());
    app.until("it is read again", |app| {
        app.app.repos[0].refs.locals.len() == 4
    });
    for step in 0..10 {
        app.send(RepoMessage::GraphScrolledTo(0.3 + step as f32 / 100.));
    }
    app.until("that is over", |app| {
        let graph = &app.app.repos[0].graph;
        graph.fresh.is_none() && !graph.loading_more
    });
    assert_eq!(app.repo().graph.commits.len(), 4503);
}

#[test]
fn a_file_that_was_only_touched_is_read_once() {
    let repo = Repo::holding("echo a > a.txt && echo b > b.txt");
    if repo.machine_says("core.fsmonitor") {
        return;
    }
    let mut app = repo.opened();
    // Git's plumbing lists what the index has another time for.
    let touched = || repo.sh("git diff-files --name-only");
    repo.sh("touch -t 200101010000 a.txt b.txt");
    assert_eq!(touched(), "a.txt\nb.txt");
    app.send(RepoMessage::RepositoryChanged(Change::Worktree));
    let end = Instant::now() + Duration::from_secs(30);
    while !touched().is_empty() {
        assert!(Instant::now() < end, "the index is as it was");
        while let Ok(message) = app.arrived.recv_timeout(Duration::from_millis(100)) {
            let task = app.app.update(message);
            app.run(task);
        }
    }
    assert!(app.app.app.toasts.is_empty() && !app.repo().backend.is_index_behind());
}
