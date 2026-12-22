//! Remotes that are somewhere: behind HTTP and SSH, with something to prove, and
//! with connections that go wrong.

#![cfg(unix)]

mod servers;

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::clone_repository;
use hidegit_core::error::{AuthProblem, GitError};
use hidegit_core::model::RevSpec;
use hidegit_core::ops::{
    CancelToken, FetchOpts, FetchOutcome, ForceMode, NoProgress, PushSpec, SubmoduleUpdate,
};
use hidegit_core::process::GitCommand;
use servers::{Http, PASSPHRASE, PASSWORD, Place, Sshd, USER};

/// In seconds. Much longer than any of it takes, for a machine with other work.
const PATIENCE: u64 = 90;

/// Runs what may never come back, and gives up on it after a while.
fn within<T: Send + 'static>(seconds: u64, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, waiting) = channel();
    std::thread::spawn(move || done.send(work()));
    match waiting.recv_timeout(Duration::from_secs(seconds)) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => panic!("it is still waiting after {seconds} s"),
        Err(RecvTimeoutError::Disconnected) => panic!("it panicked"),
    }
}

/// A token that is cancelled in a moment.
fn cancelled_soon(after: Duration) -> CancelToken {
    let cancel = CancelToken::new();
    let later = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        later.cancel();
    });
    cancel
}

fn fetch(here: &Path, cancel: CancelToken) -> Result<FetchOutcome, GitError> {
    let backend = HybridBackend::open(here).unwrap();
    within(PATIENCE, move || {
        backend.fetch("origin", &FetchOpts::default(), &NoProgress, &cancel)
    })
}

/// How many processes have `text` in their command.
fn running(text: &str) -> usize {
    let list = Command::new("ps").args(["-A", "-o", "args"]).output();
    let list = String::from_utf8_lossy(&list.unwrap().stdout).into_owned();
    list.lines().filter(|line| line.contains(text)).count()
}

/// Only `git` was stopped, and the program it had started for the connection kept
/// the pipe that was read to its end: the banner stayed for as long as the server
/// said nothing.
#[test]
fn cancelling_does_not_wait_for_a_server_that_says_nothing() {
    let place = Place::new();
    let http = Http::serving(place.path());
    let url = http.url("hangs");
    place.sh(&format!("git -C here remote add origin {url}"));
    let stopped = fetch(&place.here(), cancelled_soon(Duration::from_millis(500)));
    assert!(
        matches!(stopped, Err(GitError::Cancelled { stale_lock: None })),
        "{stopped:?}"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(running(&url), 0, "nothing is left of it");
}

/// The half of it stayed, and cloning again was refused because it was there.
#[test]
fn a_clone_that_is_cancelled_leaves_nothing_and_can_be_done_again() {
    let place = Place::new();
    place.sh("cd here && head -c 3000000 /dev/urandom > big && git add . && git commit -qm big");
    place.sh("git -C here push -q ../far.git main");
    let http = Http::serving(place.path());
    let into = place.path().join("cloned");
    let clone = |url: String, cancel: CancelToken| {
        let into = into.clone();
        within(PATIENCE, move || {
            clone_repository(&url, &into, &NoProgress, &cancel)
        })
    };
    let stopped = clone(
        http.url("slow"),
        cancelled_soon(Duration::from_millis(1500)),
    );
    assert!(
        matches!(stopped, Err(GitError::Cancelled { .. })),
        "{stopped:?}"
    );
    assert!(!into.exists());
    clone(http.url("open"), CancelToken::new()).unwrap();
    assert!(into.join("big").is_file());
}

/// Not a test of its own: `elsewhere` starts it as a program, with an environment
/// that is not that of the others.
#[test]
#[ignore = "run by the other tests"]
fn fetches_for_the_others() {
    let here = std::env::var_os("HIDEGIT_TEST_HERE").expect("where to fetch");
    let backend = HybridBackend::open(Path::new(&here)).unwrap();
    let opts = FetchOpts::default();
    match backend.fetch("origin", &opts, &NoProgress, &CancelToken::new()) {
        Ok(_) => println!("RESULT: it worked"),
        Err(error) => println!("RESULT: {error}\n{error:?}"),
    }
}

/// What a fetch says in a process with `env`, and in a terminal of its own or in
/// none. `None` when no terminal can be made here.
fn elsewhere(here: &Path, env: &[(&str, &str)], in_a_terminal: bool) -> Option<String> {
    let program = std::env::current_exe().unwrap();
    let arguments = [
        "--exact",
        "fetches_for_the_others",
        "--ignored",
        "--nocapture",
    ];
    let mut command = if in_a_terminal {
        let line = format!("'{}' {}", program.display(), arguments.join(" "));
        let mut script = Command::new("script");
        if cfg!(target_os = "linux") {
            script.args(["-qec", &line, "/dev/null"]);
        } else {
            script.args(["-q", "/dev/null", "sh", "-c", &line]);
        }
        script
    } else {
        let mut plain = Command::new(program);
        plain.args(arguments);
        plain
    };
    // What the machine this runs on has set is not what is tested.
    for name in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "SSH_ASKPASS",
        "GIT_ASKPASS",
        "SSH_AUTH_SOCK",
        "http_proxy",
        "HTTP_PROXY",
        "all_proxy",
        "ALL_PROXY",
        "no_proxy",
        "NO_PROXY",
    ] {
        command.env_remove(name);
    }
    command
        .envs(env.iter().copied())
        .env("HIDEGIT_TEST_HERE", here)
        .stdin(Stdio::null());
    let out = match within(PATIENCE, move || command.output()) {
        Ok(out) => out,
        Err(error) => {
            eprintln!("skipped: no `script` to make a terminal with: {error}");
            return None;
        }
    };
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(said.contains("RESULT: "), "{said}");
    Some(said)
}

/// A program that answers every question with `answer`.
fn asker(place: &Place, answer: &str) -> String {
    let path = place.path().join(format!("ask-{}", answer.len()));
    std::fs::write(&path, format!("#!/bin/sh\necho '{answer}'\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

fn over_ssh(place: &Place, sshd: &Sshd, key: &str) {
    let url = sshd.url(place);
    let client = sshd.client(key);
    place.sh(&format!(
        "cd here && git remote remove origin 2> /dev/null || true
         git remote add origin {url} && git config core.sshCommand '{client}'"
    ));
}

/// Started from a terminal, `ssh` asked there for the passphrase or about the
/// server, where nobody looks, and the fetch waited for an answer.
#[test]
fn ssh_never_asks_in_the_terminal_hidegit_was_started_from() {
    let place = Place::new();
    let Some(sshd) = Sshd::serving(&place) else {
        return;
    };
    over_ssh(&place, &sshd, "locked");
    let Some(said) = elsewhere(&place.here(), &[], true) else {
        return;
    };
    assert!(!said.contains("it worked"), "{said}");
    over_ssh(&place, &sshd, "plain");
    sshd.knows("");
    let said = elsewhere(&place.here(), &[], true).unwrap();
    assert!(!said.contains("it worked"), "{said}");
}

#[test]
fn an_ssh_key_with_a_passphrase_comes_from_the_agent_or_from_whoever_is_set_to_ask() {
    let place = Place::new();
    let Some(sshd) = Sshd::serving(&place) else {
        return;
    };
    over_ssh(&place, &sshd, "locked");
    let ask = asker(&place, PASSPHRASE);
    let said = elsewhere(&place.here(), &[("SSH_ASKPASS", &ask)], false).unwrap();
    assert!(said.contains("it worked"), "{said}");

    let socket = place.path().join("agent");
    let mut agent = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&socket)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let added = Command::new("ssh-add")
        .arg(sshd.key("locked"))
        .env("SSH_AUTH_SOCK", &socket)
        .env("SSH_ASKPASS", &ask)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let socket = socket.display().to_string();
    let said = elsewhere(&place.here(), &[("SSH_AUTH_SOCK", &socket)], false);
    agent.kill().unwrap();
    agent.wait().unwrap();
    assert!(added.unwrap().success());
    assert!(said.as_ref().unwrap().contains("it worked"), "{said:?}");
}

/// Set for the whole session, they are how the network is reached. Git in a
/// terminal goes by them.
#[test]
fn what_the_environment_says_about_the_network_reaches_git() {
    let place = Place::new();
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));
    let ask = place.path().join("ask");
    let script = format!("#!/bin/sh\ncase $1 in User*) echo {USER};; *) echo {PASSWORD};; esac\n");
    std::fs::write(&ask, script).unwrap();
    std::fs::set_permissions(&ask, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ask = ask.display().to_string();
    for name in ["GIT_ASKPASS", "SSH_ASKPASS"] {
        let said = elsewhere(&place.here(), &[(name, &ask)], false).unwrap();
        assert!(said.contains("it worked"), "{name}: {said}");
    }

    // Nobody listens there, so it only fails when it is gone by.
    let nobody = "http://127.0.0.1:9";
    place.sh(&format!(
        "git -C here remote set-url origin {}",
        http.url("open")
    ));
    let said = elsewhere(&place.here(), &[("http_proxy", nobody)], false).unwrap();
    assert!(!said.contains("it worked"), "{said}");
    let around = [("http_proxy", nobody), ("no_proxy", "127.0.0.1")];
    let said = elsewhere(&place.here(), &around, false).unwrap();
    assert!(said.contains("it worked"), "{said}");

    let Some(sshd) = Sshd::serving(&place) else {
        return;
    };
    over_ssh(&place, &sshd, "plain");
    place.sh("git -C here config --unset core.sshCommand");
    let client = sshd.client("plain");
    let said = elsewhere(&place.here(), &[("GIT_SSH_COMMAND", &client)], false).unwrap();
    assert!(said.contains("it worked"), "{said}");
}

/// It was in the message on screen, in what "Copy details" copies, and in the log.
#[test]
fn a_password_in_a_url_is_in_no_message() {
    let place = Place::new();
    let http = Http::serving(place.path());
    let at = format!("http://{USER}:not-it-9@127.0.0.1:{}", http.port);
    let gone = format!("{at}/open/none.git");
    let refused = format!("{at}/auth/far.git");
    for url in [gone, refused] {
        let into = place.path().join("cloned");
        let error = clone_repository(&url, &into, &NoProgress, &CancelToken::new());
        let error = error.unwrap_err();
        let said = format!("{error}\n{error:?}");
        assert!(!said.contains("not-it-9"), "{said}");
        assert!(said.contains("127.0.0.1"), "{said}");
    }
    let logged = GitCommand::new("clone").operands([format!("{at}/far.git")]);
    assert!(!format!("{:?}", logged.argv()).contains("not-it-9"));
}

fn problem(outcome: Result<FetchOutcome, GitError>) -> AuthProblem {
    match outcome {
        Err(GitError::Auth(error)) => {
            assert_eq!(error.remote, "origin");
            error.problem
        }
        other => panic!("{other:?}"),
    }
}

/// The words are those of the `ssh` that is here, and not what a test made up.
#[test]
fn each_way_ssh_refuses_is_recognised() {
    let place = Place::new();
    let Some(sshd) = Sshd::serving(&place) else {
        return;
    };
    let from_here = || fetch(&place.here(), CancelToken::new());
    over_ssh(&place, &sshd, "plain");
    from_here().unwrap();
    over_ssh(&place, &sshd, "stranger");
    assert_eq!(problem(from_here()), AuthProblem::KeyRefused);

    // Only without the program that OpenSSH looks for when none is set.
    if !Path::new("/usr/bin/ssh-askpass").exists() && cfg!(target_os = "linux") {
        over_ssh(&place, &sshd, "locked");
        let said = elsewhere(&place.here(), &[], false).unwrap();
        assert!(said.contains("needs its passphrase"), "{said}");
        over_ssh(&place, &sshd, "plain");
        sshd.knows("");
        let said = elsewhere(&place.here(), &[], false).unwrap();
        assert!(said.contains("ssh does not know the server"), "{said}");
    }
    over_ssh(&place, &sshd, "plain");
    sshd.knows("other-host");
    assert_eq!(problem(from_here()), AuthProblem::ChangedHost);
}

#[test]
fn a_password_comes_from_the_helper_and_is_forgotten_when_it_is_wrong() {
    let place = Place::new();
    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));
    let from_here = || fetch(&place.here(), CancelToken::new());
    assert_eq!(problem(from_here()), AuthProblem::NoCredentials);

    let store = place.path().join("store");
    place.sh(&format!(
        "git -C here config --add credential.helper 'store --file {}'",
        store.display()
    ));
    assert_eq!(problem(from_here()), AuthProblem::NoCredentials);
    let write = |password: &str| {
        let line = format!("http://{USER}:{password}@127.0.0.1%3a{}\n", http.port);
        std::fs::write(&store, line).unwrap();
    };
    write("not-it");
    assert_eq!(problem(from_here()), AuthProblem::Rejected);
    assert_eq!(std::fs::read_to_string(&store).unwrap(), "");
    write(PASSWORD);
    from_here().unwrap();
    assert!(std::fs::read_to_string(&store).unwrap().contains(PASSWORD));
    assert!(
        http.seen
            .lock()
            .unwrap()
            .iter()
            .any(|request| request.signed)
    );

    // Fetching them all, and told from the one that works.
    place.sh(&format!(
        "cd here && git config --unset-all credential.helper && git config credential.helper ''
         git remote rename origin work && git remote add free {}",
        http.url("open")
    ));
    let backend = HybridBackend::open(&place.here()).unwrap();
    let all = FetchOpts {
        all_remotes: true,
        ..FetchOpts::default()
    };
    match backend.fetch("", &all, &NoProgress, &CancelToken::new()) {
        Err(GitError::Auth(error)) => assert_eq!(error.remote, "work"),
        other => panic!("{other:?}"),
    }
    assert!(!place.sh("git -C here branch -r --list 'free/*'").is_empty());
}

/// The reason stood behind every step of every percentage.
#[test]
fn a_push_that_a_hook_refuses_says_why_and_not_how_far_it_got() {
    let place = Place::new();
    let http = Http::serving(place.path());
    place.hook(
        "pre-receive",
        "echo 'main is protected: open a pull request' >&2; exit 1",
    );
    place.sh(&format!(
        "cd here && git remote add origin {} && echo 2 > f && git commit -qam second",
        http.url("open")
    ));
    let backend = HybridBackend::open(&place.here()).unwrap();
    let spec = PushSpec {
        refspec: "main".to_owned(),
        force: ForceMode::None,
        set_upstream: false,
    };
    let refused = backend.push("origin", &spec, &NoProgress, &CancelToken::new());
    let Err(GitError::Command { stderr, .. }) = &refused else {
        panic!("{refused:?}");
    };
    let first = stderr.lines().next().unwrap();
    assert_eq!(first, "remote: main is protected: open a pull request");
    assert!(stderr.contains("(pre-receive hook declined)"), "{stderr}");
    assert!(!stderr.contains("objects"), "{stderr}");
}

/// It has a server of its own, and that one can want a password too.
#[test]
fn a_submodule_that_cannot_be_reached_is_told_like_any_remote() {
    let place = Place::new();
    let http = Http::serving(place.path());
    place.sh(&format!(
        "cd here && git -c protocol.file.allow=always submodule --quiet add ../far.git lib 2> /dev/null
         git config -f .gitmodules submodule.lib.url {} && git commit -qam lib
         git submodule --quiet deinit -f lib && rm -rf .git/modules",
        http.url("auth")
    ));
    let backend = HybridBackend::open(&place.here()).unwrap();
    let all = SubmoduleUpdate {
        init: true,
        recursive: true,
    };
    match backend.update_submodules(&[], all, &NoProgress, &CancelToken::new()) {
        Err(GitError::Auth(error)) => {
            assert_eq!(error.problem, AuthProblem::NoCredentials);
            assert_eq!(error.remote, http.url("auth"));
        }
        other => panic!("{other:?}"),
    }
}

/// One of two could not be reached, and what the other sent was not shown.
#[test]
fn what_a_fetch_that_failed_did_bring_is_read() {
    let place = Place::new();
    place.sh(
        "cp -r far.git other.git && git clone -q other.git second && cd second
         git config user.name T && git config user.email t@example.invalid
         git commit -q --allow-empty -m theirs && git push -q origin HEAD:theirs
         cd ../here && git remote remove origin 2> /dev/null || true
         cd ../here && git remote add free ../other.git && git remote add gone ../gone.git",
    );
    let backend = HybridBackend::open(&place.here()).unwrap();
    let count = || backend.commit_count(&RevSpec::All).unwrap();
    let before = count();
    let all = FetchOpts {
        all_remotes: true,
        ..FetchOpts::default()
    };
    let outcome = backend.fetch("", &all, &NoProgress, &CancelToken::new());
    assert!(outcome.is_err());
    assert_eq!(count(), before + 1);
}

/// A push signs in by another way than a fetch: on HTTP a fetch may need nothing.
#[test]
fn a_push_signs_in_with_a_helper_and_with_a_locked_key() {
    let place = Place::new();
    let push = || {
        place.sh("cd here && git commit -q --allow-empty -m next");
        let spec = PushSpec {
            refspec: "main".to_owned(),
            force: ForceMode::None,
            set_upstream: false,
        };
        let backend = HybridBackend::open(&place.here()).unwrap();
        backend.push("origin", &spec, &NoProgress, &CancelToken::new())
    };
    let arrived = || {
        let theirs = place.sh("git -C far.git rev-parse main");
        assert_eq!(theirs, place.sh("git -C here rev-parse main"));
    };

    let http = Http::serving(place.path());
    place.sh(&format!(
        "git -C here remote add origin {}",
        http.url("auth")
    ));
    match push() {
        Err(GitError::Auth(error)) => assert_eq!(error.problem, AuthProblem::NoCredentials),
        other => panic!("{other:?}"),
    }
    let store = place.path().join("store");
    let line = format!("http://{USER}:{PASSWORD}@127.0.0.1%3a{}\n", http.port);
    std::fs::write(&store, line).unwrap();
    place.sh(&format!(
        "git -C here config credential.helper 'store --file {}'",
        store.display()
    ));
    push().unwrap();
    arrived();

    let Some(sshd) = Sshd::serving(&place) else {
        return;
    };
    let socket = place.path().join("agent");
    let mut agent = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&socket)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while !socket.exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let added = Command::new("ssh-add")
        .arg(sshd.key("locked"))
        .env("SSH_AUTH_SOCK", &socket)
        .env("SSH_ASKPASS", asker(&place, PASSPHRASE))
        .env("SSH_ASKPASS_REQUIRE", "force")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status();
    over_ssh(&place, &sshd, "locked");
    place.sh(&format!(
        "cd here && git config core.sshCommand \"$(git config core.sshCommand) -o IdentityAgent={}\"",
        socket.display()
    ));
    let pushed = push();
    agent.kill().unwrap();
    agent.wait().unwrap();
    assert!(added.unwrap().success());
    pushed.unwrap();
    arrived();
}
