//! When the index is told what a status found out.
//!
//! The index has the time and the size of every file. While both are those on disk, the file
//! is the one that was added, and nobody has to read it. A file that was written again with
//! the same content has another time, and is read at every status until the index knows it.

use std::time::{Duration, Instant};

/// How long to leave it after it was done, if files are still found. It is longer every
/// time: gitoxide and Git can differ in what they take for the same file, and one with a
/// time in the future is read by both, whatever the index says.
const PAUSES: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(60)];

#[derive(Debug, Default)]
pub(super) struct Refresh {
    /// How many files the last status read for nothing.
    found: usize,
    /// Somebody was told that it is due, and did not come yet.
    is_planned: bool,
    /// When it was done last, and how long to leave it. Until a status finds no such file.
    last: Option<(Instant, Duration)>,
}

impl Refresh {
    pub fn found(&mut self, files: usize) {
        self.found = files;
        if files == 0 {
            self.last = None;
        }
    }

    /// Whether to do it. Says so once, until it is over.
    pub fn is_due(&mut self, now: Instant) -> bool {
        let rests = self
            .last
            .is_some_and(|(at, pause)| now.duration_since(at) < pause);
        let is_due = !self.is_planned && self.found > 0 && !rests;
        self.is_planned |= is_due;
        is_due
    }

    pub fn is_over(&mut self, now: Instant, was_done: bool) {
        self.is_planned = false;
        if was_done {
            let [first, longest] = PAUSES;
            let pause = self.last.map_or(first, |(_, pause)| longest.min(pause * 2));
            self.last = Some((now, pause));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_due_once_and_less_often_while_it_is_no_use() {
        let mut now = Instant::now();
        let mut refresh = Refresh::default();
        assert!(!refresh.is_due(now));
        refresh.found(3);
        assert!(refresh.is_due(now));
        assert!(!refresh.is_due(now), "somebody was told");

        // It was locked, so nothing was done.
        refresh.is_over(now, false);

        for pause in [5, 10, 20, 40, 60, 60] {
            assert!(refresh.is_due(now));
            refresh.is_over(now, true);
            // What was written makes for another status, and that must not go on for ever.
            refresh.found(3);
            now += Duration::from_secs(pause - 1);
            assert!(!refresh.is_due(now));
            now += Duration::from_secs(1);
        }

        assert!(refresh.is_due(now));
        refresh.is_over(now, true);
        refresh.found(0);
        refresh.found(3);
        assert!(refresh.is_due(now), "these are others");
    }
}
