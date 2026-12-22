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
    /// Report where the pointer is, and when it is let go, for the divider being
    /// dragged.
    ///
    /// Only while one is. A message for every pointer movement of the whole
    /// session, to serve a drag nobody is doing, would be the most expensive
    /// thing on this list and is the easiest to avoid.
    Pointer,
}
