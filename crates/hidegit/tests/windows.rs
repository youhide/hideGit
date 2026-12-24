//! The buttons of the windows on Windows, pressed with the pointer. Windows acts on them
//! itself, so nothing short of a real window tells whether they work.

#![cfg(target_os = "windows")]

use std::process::Command;

/// It takes the pointer and the keyboard, and writes to hideGit's settings, so it is for a
/// machine nobody is working at.
#[test]
fn the_buttons_of_a_window_minimize_maximize_and_close_it() {
    if std::env::var_os("CI").is_none() {
        eprintln!("not run: it needs a machine of its own, and CI set");
        return;
    }
    let mut hidegit = Command::new(env!("CARGO_BIN_EXE_hidegit"))
        .env("HIDEGIT_NO_KEYCHAIN", "1")
        .spawn()
        .unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/press-captions.ps1");
    let pressed = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy"])
        .args(["Bypass", "-File", script, "-Id", &hidegit.id().to_string()])
        .output()
        .unwrap();
    // It has closed by now if all is well.
    let _ = hidegit.kill();
    let _ = hidegit.wait();
    let said = String::from_utf8_lossy(&pressed.stdout);
    let wrong = String::from_utf8_lossy(&pressed.stderr);
    assert!(pressed.status.success(), "{said}\n{wrong}");
}
