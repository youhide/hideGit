//! Remotes that are somewhere: behind HTTP and SSH, with something to prove, and
//! with connections that go wrong.

#![cfg(unix)]

mod servers;

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use hidegit_core::backend::{GitBackend, HybridBackend};
use hidegit_core::clone_repository;
use hidegit_core::error::GitError;
use hidegit_core::ops::{CancelToken, FetchOpts, FetchOutcome, NoProgress};
use servers::{Http, Place};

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
    within(20, move || {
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
        within(20, move || {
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
