//! `git` and `ssh` ask, through the program that hideGit is, and somebody answers.
//!
//! See ADR-0013. The servers are those of `hidegit-core`'s own tests.
#![cfg(unix)]

#[path = "../../hidegit-core/tests/servers/mod.rs"]
mod servers;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hidegit_core::ask::{self, Answer, Conversation, Person, Question, Secret, Wanted};
use hidegit_core::error::{AuthProblem, GitError};
use hidegit_core::ops::{
    CancelToken, CheckoutTarget, FetchOpts, ProgressSink, ProgressUpdate, PullOpts,
};
use hidegit_core::{GitBackend as _, HybridBackend, clone_repository};
use servers::{Http, PASSPHRASE, PASSWORD, Place, Sshd, USER};

type Asked = Arc<Mutex<Vec<Question>>>;

/// Somebody with one answer to everything of a kind, and the operation they started.
struct Started(Conversation, Asked);

struct Somebody<F>(F, Asked);

impl<F: Fn(&Question, &dyn Fn() -> bool) -> Answer + Send + Sync> Person for Somebody<F> {
    fn ask(&self, question: &Question, waited_for: &dyn Fn() -> bool) -> Answer {
        self.1.lock().unwrap().push(question.clone());
        (self.0)(question, waited_for)
    }
}

impl Started {
    fn by(
        answers: impl Fn(&Question, &dyn Fn() -> bool) -> Answer + Send + Sync + 'static,
    ) -> Self {
        ask::through(env!("CARGO_BIN_EXE_hidegit").into());
        let asked = Asked::default();
        let somebody = Somebody(answers, Arc::clone(&asked));
        Self(Conversation::with(somebody), asked)
    }

    fn asked(&self) -> Vec<Question> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
}

impl ProgressSink for Started {
    fn report(&self, _: ProgressUpdate) {}

    fn conversation(&self) -> Option<&Conversation> {
        Some(&self.0)
    }
}

fn given(text: &str) -> Answer {
    Answer::Given(Secret::new(text))
}

/// Whether this has been run already, without the askpass that whoever runs it has set.
/// Some editors set one in their terminal, and it would be the one that asks.
fn ran_without_own() -> bool {
    let names = ["SSH_ASKPASS", "GIT_ASKPASS"];
    if names.iter().all(|name| std::env::var_os(name).is_none()) {
        return false;
    }
    let this = std::thread::current();
    let mut again = Command::new(std::env::current_exe().unwrap());
    again.args(["--exact", this.name().unwrap(), "--nocapture"]);
    for name in names {
        again.env_remove(name);
    }
    let out = again.output().unwrap();
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
    true
}

fn fetch(here: &Path, started: &Started) -> Result<(), GitError> {
    let backend = HybridBackend::open(here).unwrap();
    let opts = FetchOpts::default();
    let outcome = backend.fetch("origin", &opts, started, &CancelToken::new());
    outcome.map(drop)
}

fn over_ssh(place: &Place, sshd: &Sshd, key: &str) {
    let (url, client) = (sshd.url(place), sshd.client(key));
    place.sh(&format!(
        "cd here && git remote add origin {url} && git config core.sshCommand '{client}'"
    ));
}

#[test]
fn a_name_and_a_password_are_asked_for_once_and_a_wrong_one_again() {
    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {} && git -C here fetch -q ../far.git
         git -C here config branch.main.remote origin
         git -C here config branch.main.merge refs/heads/main",
        http.url("auth")
    ));

    // A pull is two trips to the server.
    let started = Started::by(|question, _| match question.wanted {
        Wanted::UserName => given(USER),
        Wanted::Password => given(PASSWORD),
        _ => Answer::Cancelled,
    });
    let backend = HybridBackend::open(&place.here()).unwrap();
    let opts = PullOpts::default();
    backend.pull(&opts, &started, &CancelToken::new()).unwrap();
    let asked = started.asked();
    let wanted: Vec<_> = asked.iter().map(|question| &question.wanted).collect();
    assert_eq!(wanted, [&Wanted::UserName, &Wanted::Password]);
    let port = http.port;
    let said = format!("Password for 'http://***@127.0.0.1:{port}':");
    assert_eq!(asked[1].said, said);

    let started = Started::by(|question, _| match (&question.wanted, question.again) {
        (Wanted::UserName, _) => given(USER),
        (Wanted::Password, true) => given(PASSWORD),
        (Wanted::Password, false) => given("not it"),
        _ => Answer::Cancelled,
    });
    fetch(&place.here(), &started).unwrap();
    assert_eq!(started.asked().len(), 4);

    // Three times, and then it is said.
    let started = Started::by(|_, _| given("never"));
    match fetch(&place.here(), &started) {
        Err(GitError::Auth(error)) => {
            assert_eq!(error.problem, AuthProblem::Rejected);
            assert!(!format!("{error:?}").contains("never"));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(started.asked().len(), 6);
}

#[test]
fn what_was_right_goes_to_the_helper_and_the_helper_comes_first() {
    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let http = Http::serving(place.path());
    let store = place.path().join("store");
    place.sh(&format!(
        "git -C here remote add origin {}
         git -C here config credential.helper 'store --file {}'",
        http.url("auth"),
        store.display()
    ));
    let started = Started::by(|question, _| match question.wanted {
        Wanted::UserName => given(USER),
        _ => given(PASSWORD),
    });
    fetch(&place.here(), &started).unwrap();
    assert_eq!(started.asked().len(), 2);
    assert!(std::fs::read_to_string(&store).unwrap().contains(PASSWORD));
    fetch(&place.here(), &started).unwrap();
    assert_eq!(started.asked(), []);
}

#[test]
fn a_passphrase_and_a_server_nobody_knows_are_asked_about() {
    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let Some(sshd) = Sshd::serving(&place) else {
        return;
    };
    over_ssh(&place, &sshd, "locked");
    sshd.knows("");
    let print = place.sh("ssh-keygen -l -f ssh/host.pub");
    let print = print.split(' ').nth(1).unwrap().to_owned();
    let started = Started::by(|question, _| match (&question.wanted, question.again) {
        (Wanted::Trust { .. }, _) => given("yes"),
        (Wanted::Passphrase, true) => given(PASSPHRASE),
        (Wanted::Passphrase, false) => given("not it"),
        _ => Answer::Cancelled,
    });
    fetch(&place.here(), &started).unwrap();
    let asked = started.asked();
    assert_eq!(asked[0].wanted, Wanted::Trust { fingerprint: print });
    assert_eq!(asked.len(), 3);

    // It has another key now, and nobody is asked whether that is fine.
    sshd.knows("other-host");
    match fetch(&place.here(), &started) {
        Err(GitError::Auth(error)) => assert_eq!(error.problem, AuthProblem::ChangedHost),
        other => panic!("{other:?}"),
    }
    assert_eq!(started.asked(), []);
}

#[test]
fn no_answer_cancels_the_operation_and_leaves_nothing() {
    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let http = Http::serving(place.path());
    let started = Started::by(|_, _| Answer::Cancelled);
    let into = place.path().join("cloned");
    let cloned = clone_repository(&http.url("auth"), &into, &started, &CancelToken::new());
    assert!(
        matches!(cloned, Err(GitError::Cancelled { .. })),
        "{cloned:?}"
    );
    assert!(!into.exists());
    assert_eq!(started.asked().len(), 1);
}

/// Cancel in the window, while the question is there.
#[test]
fn an_operation_that_is_cancelled_takes_its_question_with_it() {
    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));
    let cancel = CancelToken::new();
    let stops = cancel.clone();
    let started = Started::by(move |_, waited_for| {
        stops.cancel();
        while waited_for() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Answer::TooLate
    });
    let backend = HybridBackend::open(&place.here()).unwrap();
    let outcome = backend.fetch("origin", &FetchOpts::default(), &started, &cancel);
    assert!(matches!(outcome, Err(GitError::Cancelled { .. })));
}

/// A question comes only from the command that was given the way to ask, and nothing of
/// the answer is where another could read it.
#[test]
fn whoever_does_not_have_the_secret_is_told_nothing() {
    use std::os::unix::fs::PermissionsExt as _;

    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));
    // A helper is started with what the askpass is started with.
    place.sh("git -C here config credential.helper '!f() { env > ../env; }; f'");
    let there = place.path().to_owned();
    let guessing = Mutex::new(None);
    let started = Started::by(move |question, _| {
        let mut guessing = guessing.lock().unwrap();
        if let Some(guess) = guessing.take() {
            // It came in after the first question, and before this one.
            let guess: std::process::Output = Child::wait_with_output(guess).unwrap();
            assert!(!guess.status.success());
            assert_eq!(String::from_utf8_lossy(&guess.stdout), "");
            return given(PASSWORD);
        }
        assert_eq!(question.wanted, Wanted::UserName);
        let env = std::fs::read_to_string(there.join("env")).unwrap();
        let at = env
            .lines()
            .find_map(|line| line.strip_prefix("HIDEGIT_ASK_AT="));
        let at = at.expect("the way to ask");
        let folder = Path::new(at).parent().unwrap();
        let mode = std::fs::metadata(folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::write(there.join("at"), folder.display().to_string()).unwrap();
        let guess = Command::new(env!("CARGO_BIN_EXE_hidegit"))
            .arg(&question.said)
            .env("HIDEGIT_ASK_AT", at)
            .env("HIDEGIT_ASK_WITH", "0".repeat(64))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn();
        *guessing = Some(guess.unwrap());
        // Until it has knocked.
        std::thread::sleep(Duration::from_millis(300));
        given(USER)
    });
    fetch(&place.here(), &started).unwrap();
    assert_eq!(started.asked().len(), 2);
    assert!(!place.sh("cat env").contains(PASSWORD));
    // Nothing is left of the way in.
    assert!(!Path::new(&place.sh("cat at")).exists());
}

/// Without a person nothing is offered to `git`, and it fails as it did.
#[test]
fn nobody_is_asked_for_what_nobody_started() {
    let place = Place::new();
    if ran_without_own() {
        return;
    }
    ask::through(env!("CARGO_BIN_EXE_hidegit").into());
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));
    let backend = HybridBackend::open(&place.here()).unwrap();
    let nobody = hidegit_core::ops::NoProgress;
    match backend.fetch(
        "origin",
        &FetchOpts::default(),
        &nobody,
        &CancelToken::new(),
    ) {
        Err(GitError::Auth(error)) => assert_eq!(error.problem, AuthProblem::NoCredentials),
        other => panic!("{other:?}"),
    }
}

/// Git looks there before it comes to hideGit.
#[test]
fn the_askpass_that_somebody_has_chosen_is_the_one_that_asks() {
    use std::os::unix::fs::PermissionsExt as _;

    let place = Place::new();
    if ran_without_own() {
        return;
    }
    let http = Http::serving(place.path());
    let own = place.path().join("own");
    let script = format!("#!/bin/sh\ncase $1 in User*) echo {USER};; *) echo {PASSWORD};; esac\n");
    std::fs::write(&own, script).unwrap();
    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();
    place.sh(&format!(
        "git -C here remote add origin {} && git -C here config core.askPass {}",
        http.url("auth"),
        own.display()
    ));
    let started = Started::by(|_, _| Answer::Cancelled);
    fetch(&place.here(), &started).unwrap();
    assert_eq!(started.asked(), []);
}

/// From the button to the server and back, without the window itself.
#[test]
fn a_fetch_in_the_application_asks_and_goes_on() {
    use futures::StreamExt as _;
    use hidegit_app::task::Item;
    use hidegit_app::{Hidegit, Message, RepoMessage, Task};

    let place = Place::new();
    if ran_without_own() {
        return;
    }
    ask::through(env!("CARGO_BIN_EXE_hidegit").into());
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (sent, arrived) = std::sync::mpsc::channel();
    let run = |task: Task<Message>| {
        let Some(mut stream) = task.into_stream() else {
            return;
        };
        let sent = sent.clone();
        runtime.spawn(async move {
            while let Some(item) = stream.next().await {
                if let Item::Message(message) = item {
                    let _ = sent.send(message);
                }
            }
        });
    };
    let mut app = Hidegit::default();
    run(app.update(Message::OpenRepository(place.here())));
    let mut log = String::new();
    let mut titles = Vec::new();
    loop {
        let message = arrived.recv_timeout(Duration::from_secs(20)).unwrap();
        log += &format!("{message:?}\n");
        let was_open = !app.app.repos.is_empty();
        let is_over = matches!(
            &message,
            Message::Begun(_, message)
                if matches!(**message, Message::Repo(_, RepoMessage::OperationFinished(..)))
        );
        run(app.update(message));
        if !was_open && !app.app.repos.is_empty() {
            run(app.update(Message::Repo(0, RepoMessage::FetchRequested)));
        }
        if let Some(asking) = app.app.asking.front() {
            titles.push(asking.operation.clone());
            let answer = match asking.question.wanted {
                Wanted::UserName => USER,
                _ => PASSWORD,
            };
            let answer = Message::Answered(asking.id, Secret::new(answer));
            log += &format!("{answer:?}\n");
            run(app.update(answer));
        }
        if is_over {
            break;
        }
    }
    assert!(app.app.toasts.is_empty(), "{:?}", app.app.toasts);
    assert_eq!(titles.len(), 2);
    assert_eq!(titles[0], "Fetching from origin");
    assert!(!log.contains(PASSWORD), "{log}");
    assert!(!place.sh("git -C here branch -r").is_empty());
}

/// Everything here is signed with a key that has a passphrase, and somebody types it.
fn signing(place: &Place) {
    place.sh(&format!(
        "ssh-keygen -q -t ed25519 -N '{PASSPHRASE}' -f signs
         cd here && git switch -qc side
         for at in 1 2 3; do echo $at > $at && git add . && git commit -qm side$at; done
         git switch -q main && echo m > m && git add . && git commit -qm mine
         git config gpg.format ssh && git config user.signingKey \"$PWD/../signs\"
         git config gpg.ssh.program ssh-keygen
         git config commit.gpgSign true && git config tag.gpgSign true"
    ));
}

/// Answers `wrong` times with something else, and then with the passphrase.
fn typing(wrong: usize) -> Started {
    let left = Mutex::new(wrong);
    Started::by(move |question, _| {
        assert_eq!(question.wanted, Wanted::Passphrase);
        let mut left = left.lock().unwrap();
        if *left == 0 {
            return given(PASSPHRASE);
        }
        *left -= 1;
        given("not it")
    })
}

#[test]
fn a_locked_key_signs_everything_that_makes_a_commit() {
    use hidegit_core::ops::{CommitOpts, MergeOpts, RebasePlan, StartPoint, TagSpec};

    if ran_without_own() {
        return;
    }
    type Does = fn(&HybridBackend) -> Result<(), GitError>;
    let does: [(&str, usize, Does); 6] = [
        ("commit", 1, |backend| {
            let opts = CommitOpts {
                allow_empty: true,
                ..CommitOpts::default()
            };
            backend.create_commit("signed", opts).map(drop)
        }),
        ("amend", 1, |backend| {
            let opts = CommitOpts {
                amend: true,
                ..CommitOpts::default()
            };
            backend.create_commit("signed", opts).map(drop)
        }),
        ("merge", 1, |backend| {
            backend.merge("side", &MergeOpts::default()).map(drop)
        }),
        ("rebase", 3, |backend| {
            let side = hidegit_core::ops::CheckoutTarget::Branch("side".to_owned());
            backend.checkout(&side)?;
            backend.rebase("main", &RebasePlan::Ordinary).map(drop)
        }),
        ("cherry-pick", 3, |backend| {
            let side = |back: usize| {
                let log = backend.log(
                    &hidegit_core::model::RevSpec::All,
                    hidegit_core::LogPage::first(20),
                );
                let summary = format!("side{back}");
                let found = log.unwrap().into_iter().find(|c| c.summary == summary);
                found.unwrap().id
            };
            backend.cherry_pick(&[side(1), side(2), side(3)]).map(drop)
        }),
        ("revert", 1, |backend| {
            let head = backend.head()?.target().unwrap();
            backend.revert(&[head]).map(drop)
        }),
    ];
    for (name, commits, does) in does {
        for wrong in [0, 2] {
            let place = Place::new();
            signing(&place);
            let backend = HybridBackend::open(&place.here()).unwrap();
            let Started(conversation, asked) = typing(wrong);
            let done = ask::during(conversation, || does(&backend));
            assert!(done.is_ok(), "{name}, {wrong} wrong: {done:?}");
            let asked = asked.lock().unwrap();
            assert_eq!(asked.len(), wrong + 1, "{name}: {asked:?}");
            assert!(asked.iter().skip(1).all(|question| question.again));
            for at in 0..commits {
                let commit = place.sh(&format!("git -C here cat-file commit HEAD~{at}"));
                assert!(commit.contains("gpgsig "), "{name}: HEAD~{at}");
            }
            assert_eq!(place.sh("git -C here status --porcelain"), "", "{name}");
        }
    }

    let place = Place::new();
    signing(&place);
    let backend = HybridBackend::open(&place.here()).unwrap();
    let tag = TagSpec {
        name: "v1".to_owned(),
        at: StartPoint::Head,
        message: Some("the first".to_owned()),
    };
    let Started(conversation, asked) = typing(1);
    ask::during(conversation, || backend.create_tag(&tag)).unwrap();
    assert_eq!(asked.lock().unwrap().len(), 2);
    assert!(
        place
            .sh("git -C here cat-file tag v1")
            .contains("SIGNATURE")
    );
}

#[test]
fn no_passphrase_is_no_commit_and_no_tag_and_no_change() {
    use hidegit_core::ops::{CommitOpts, MergeOpts, StartPoint, TagSpec};

    if ran_without_own() {
        return;
    }
    let place = Place::new();
    signing(&place);
    place.sh("cd here && echo x > f && git add f && echo y > f");
    let backend = HybridBackend::open(&place.here()).unwrap();
    let state = || place.sh("cd here && git status --porcelain && git log --all --format=%H");
    let before = state();
    let refuse = |work: &dyn Fn() -> Result<(), GitError>| {
        let Started(conversation, asked) = Started::by(|_, _| Answer::Cancelled);
        let outcome = ask::during(conversation, work);
        assert!(
            matches!(outcome, Err(GitError::Cancelled { .. })),
            "{outcome:?}"
        );
        assert_eq!(asked.lock().unwrap().len(), 1);
    };
    refuse(&|| {
        let commit = backend.create_commit("mine", CommitOpts::default());
        commit.map(drop)
    });
    refuse(&|| {
        backend.create_tag(&TagSpec {
            name: "v1".to_owned(),
            at: StartPoint::Head,
            message: Some("the first".to_owned()),
        })
    });
    assert_eq!(state(), before);
    assert_eq!(place.sh("git -C here tag --list"), "");

    // A merge has stopped, and is still there to go on with.
    place.sh("git -C here reset -q --hard");
    refuse(&|| backend.merge("side", &MergeOpts::default()).map(drop));
    let state = backend.repo_state().unwrap();
    assert_eq!(state, hidegit_core::model::RepoState::Merging);

    // Nobody there: it is said that the key is locked.
    place.sh("cd here && git merge --abort && echo x > f && git add f");
    match backend.create_commit("mine", CommitOpts::default()) {
        Err(GitError::Signing(error)) => {
            assert_eq!(error.problem, hidegit_core::SigningProblem::Locked);
        }
        other => panic!("{other:?}"),
    }
}

/// Git LFS fetches what is checked out, from a server of its own, and that can want a
/// password. The filter here asks the way that Git LFS does.
#[test]
fn a_checkout_asks_what_a_filter_needs() {
    if ran_without_own() {
        return;
    }
    let place = Place::new();
    let work = place.path().join("filtered");
    std::fs::create_dir(&work).unwrap();
    let sh = |script: &str| {
        let out = Command::new("sh")
            .args(["-ec", script])
            .current_dir(&work)
            .output();
        let out = out.unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    sh(
        "git init -q -b main . && git config user.name T && git config user.email t@example.invalid
        git commit -q --allow-empty -m first && git switch -q -c other
        echo '* filter=far' > .gitattributes && echo pointer > f && git add . && git commit -qm f
        git switch -q main && git config credential.helper '' && git config filter.far.required true
        cat > .git/fetch <<'END'
cat > /dev/null
said=$(printf 'protocol=https\nhost=far.invalid\nusername=u\n\n' | git credential fill) || exit 1
echo \"$said\" | sed -n s/^password=//p
END
        git config filter.far.smudge 'sh .git/fetch'",
    );
    let backend = HybridBackend::open(&work).unwrap();
    let other = CheckoutTarget::Branch("other".to_owned());

    let nobody = Started::by(|_, _| Answer::Cancelled);
    let refused = ask::during(nobody.0, || backend.checkout(&other)).unwrap_err();
    assert!(matches!(refused, GitError::Cancelled { .. }), "{refused:?}");
    sh("git reset -q --hard main && git switch -q main");

    let somebody = Started::by(|_, _| given("the content"));
    ask::during(somebody.0, || backend.checkout(&other)).unwrap();
    assert_eq!(
        std::fs::read_to_string(work.join("f")).unwrap(),
        "the content\n"
    );
}
