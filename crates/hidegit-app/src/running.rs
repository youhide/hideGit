//! What should be running while the application looks the way it does.
//!
//! A list, computed from the state and compared with the last one: whatever
//! appears in it is started, whatever leaves it is stopped, and whatever stays
//! is left alone. Everything an entry needs is in the entry, so a repository
//! that closed, or a poll whose interval changed, is simply a different list.
//!
//! The keyboard and whether the window has focus are not here. Those are wanted
//! for as long as there is a window, so there is nothing to decide.

use std::time::Duration;

use crate::watcher::Target;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Running {
    /// Watch a repository's files. Its messages come from
    /// [`watcher::changes`](crate::watcher::changes).
    Watch(Target),
    /// Ask the forge about this repository every so often, with
    /// [`RepoMessage::PrsRefreshRequested`](crate::RepoMessage::PrsRefreshRequested).
    ///
    /// The interval is part of what makes it *this* timer, so a failure or a
    /// thin budget replaces the timer rather than waiting for its next tick.
    Poll { index: usize, every: Duration },
    /// Look for a newer hideGit now, and again every
    /// [`INTERVAL`](hidegit_forge::update::INTERVAL).
    Updates,
    /// Hear of the notifications that are clicked, with
    /// [`Message::NotificationClicked`](crate::Message::NotificationClicked).
    Clicks(hidegit_forge::Clicks),
}
