//! Keeping what a repository holds from closing the window.
//!
//! A diff is coloured and a picture decoded by other people's code, on content
//! that came from anywhere, and a panic there would take the window with it: the
//! window either runs it or waits for it. Git and network work needs none of
//! this, because its panics end with the task they happen in.

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `work`, or gives nothing when it panics.
///
/// The panic hook has run by then, so a report is written as for any other.
/// `work` must own what it changes: whatever it left half done is dropped here.
pub fn contained<T>(what: &str, work: impl FnOnce() -> T) -> Option<T> {
    let done = catch_unwind(AssertUnwindSafe(work));
    if done.is_err() {
        tracing::error!(what, "it panicked, and the window goes on without it");
    }
    done.ok()
}

/// In the content of a file, makes whatever reads it panic, to see that nothing
/// closes. For tests: there is no real file known to do it.
#[cfg(any(test, feature = "fixtures"))]
pub const TRIPWIRE: &str = "panics-on-purpose";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_gives_nothing_and_goes_no_further() {
        assert_eq!(contained("a sum", || 1 + 1), Some(2));
        assert_eq!(
            contained("a panic", || -> u8 { panic!("on purpose") }),
            None
        );
    }
}
