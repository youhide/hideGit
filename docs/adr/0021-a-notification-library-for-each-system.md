# 0021 — A notification library for each system

- **Status:** Accepted
- **Date:** 2026-12-25

## Context

A notification has to say that it is hideGit's, make a sound if that is wanted, and show its pull request when it is
clicked. `notify-rust` sent them on all three systems, and up to 0.3.0:

- Windows showed them as PowerShell's, and macOS as the Finder's. Neither was told who sends them.
- A click was not heard, and there was no sound.

`unsafe_code` is forbidden in the workspace, and stays so. On macOS a click arrives at a delegate, an Objective-C object,
which cannot be written without it.

## Decision

**Each system has a library of its own, behind `Notifier`**, in `hidegit-forge/src/notify/desktop.rs`.

| System | Library | Who sends | A click |
|---|---|---|---|
| macOS | `mac-usernotifications` | the bundle | its delegate, by an identifier that is random for each notification |
| Windows | `tauri-winrt-notification` | `com.youhide.hidegit` in the registry, with name and picture | `on_activated` |
| Linux | `notify-rust` | `desktop-entry` and the name of the icon | the action `default` |

- **One thread sends**, started for the first notification. A daemon that hangs, or the question whether hideGit may, does
  not stop the window.
- **Nothing asks again and again.** On macOS `mac-usernotifications` asks twice a second whether a notification is still
  there, unless it has a time limit. Each has one, of seven days, and the notification is taken away then. On Linux 40
  notifications that wait add no thread and no connection, and no processor time that can be told from none.
- **At most 32 clicks are waited for.** After that the oldest is given up on.
- **What was clicked is kept in memory only.** A click on a notification of an earlier run finds nothing, so it can open
  nothing wrong.
- hideGit writes `HKCU\Software\Classes\AppUserModelId\com.youhide.hidegit` itself, before the first notification, so
  that it is there without the installer too. The uninstaller removes it.

## Alternatives considered

**GPUI's own notifications** know who sends and hear a click on all three. They cannot make a sound: macOS is asked for
none, and Windows is told to be silent.

**`notify-rust` for all three.** On macOS its newer backend blocks a thread for each notification that waits, and gives
up on the click if the window is busy at that moment. On Windows it cannot say what was clicked.

**A crate of our own for macOS**, with `unsafe` allowed in it. It would be about what `mac-usernotifications` is, and ours
to keep right. It is the way out if that library is given up.

## Consequences

- Three libraries to follow. All but `mac-usernotifications` were in the lockfile already.
- **macOS sends nothing without a bundle**, so `cargo run` shows none. While hideGit is in front, macOS shows a banner
  and does not keep it in Notification Center: the library asks for the one and not the other, and has no setting for it.
- **On Windows a click on a notification of an earlier run does nothing**, also while hideGit is open. Hearing of it takes
  a COM server.
- On macOS such a click is not told to hideGit either, but the system itself opens an application for a click. On Linux
  there is mostly nothing to click: GNOME takes them away when hideGit ends, and KDE Plasma takes the action off them.
- **On Wayland the desktop decides whether the window comes to the front**, and may only mark it as asking for attention.
  The right place is shown in it all the same. The desktop gives a token for this with the click, and GPUI 0.3 cannot pass
  it on.
- On Linux the sound is the daemon's to play, and many do not.
