//! The application without a window, over real repositories: a message goes in as
//! a click would send it, and Git says what came of it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use hidegit_app::changes::ChangedFile;
use hidegit_app::state::{DetailPane, OpenRepo, Selection};
use hidegit_app::task::Item;
use hidegit_app::{Hidegit, Message, RepoMessage, Task};
use hidegit_core::model::RepoState;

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
        let files = ChangedFile::all(&self.repo().status);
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

    app.toggle("new");
    app.until("it is staged", |app| {
        !app.app.repos[0].status.staged.is_empty()
    });
    assert_eq!(status(), "R  old -> new");
    app.toggle("new");
    app.until("it is not", |app| app.app.repos[0].status.staged.is_empty());
    assert_eq!(status(), " D old\n?? new");

    app.send(RepoMessage::DiscardRequested(vec![PathBuf::from("new")]));
    app.confirm();
    app.until("it is as it was", |app| app.app.repos[0].status.is_clean());
    assert_eq!(repo.sh("git status --porcelain; ls"), "old\nother");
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

    // The files are staged first, and stay so when the commit is refused.
    repo.sh("git merge --abort && echo 2 > f");
    repo.sh("mv .git/hooks/pre-merge-commit .git/hooks/pre-commit");
    let mut app = repo.opened();
    app.write("all of it");
    app.send(RepoMessage::CommitAllRequested);
    app.until("it is staged on screen", |app| {
        !app.app.repos[0].status.staged.is_empty()
    });
    assert_eq!(app.repo().draft.subject, "all of it");
}
