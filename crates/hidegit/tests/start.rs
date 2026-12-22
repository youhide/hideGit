//! What the program says when it cannot start, and what it exits with.

#![cfg(target_os = "linux")]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The exit code of hideGit and what it printed on stderr. With an environment of
/// its own, so with no display, no session bus and no settings of anybody's.
fn started(language: &str, path: &str) -> (Option<i32>, String) {
    let home = tempfile::tempdir().unwrap();
    let mut hidegit = Command::new(env!("CARGO_BIN_EXE_hidegit"))
        .env_clear()
        .envs([("PATH", path), ("LANG", language)])
        .env("HIDEGIT_NO_KEYCHAIN", "1")
        .env("HOME", home.path())
        .current_dir(home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while hidegit.try_wait().unwrap().is_none() {
        if Instant::now() > end {
            hidegit.kill().unwrap();
            panic!("it is still running, with nowhere to show a window");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = hidegit.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code(), said)
}

#[test]
fn with_no_display_it_says_so_and_fails() {
    let path = std::env::var("PATH").unwrap();
    let (code, said) = started("en_US.UTF-8", &path);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("found no display"), "{said}");

    let (code, said) = started("pt_BR.UTF-8", &path);
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("não encontrou uma tela"), "{said}");
}

#[test]
fn with_no_git_it_says_so_and_fails() {
    for (language, words) in [
        ("en_US.UTF-8", "hideGit needs git"),
        ("pt_BR.UTF-8", "O hideGit precisa do git"),
    ] {
        let (code, said) = started(language, "/nonexistent");
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains(words), "{said}");
        assert!(said.contains("2.30"), "{said}");
    }
}

#[test]
fn with_an_old_git_it_says_which_and_fails() {
    use std::os::unix::fs::PermissionsExt as _;

    let old = tempfile::tempdir().unwrap();
    let git = old.path().join("git");
    std::fs::write(&git, "#!/bin/sh\necho git version 2.11.0\n").unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, said) = started("pt_BR.UTF-8", old.path().to_str().unwrap());
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("Foi encontrado o git 2.11.0"), "{said}");
}
