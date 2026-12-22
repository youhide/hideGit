//! Asking once a day whether there is a newer hideGit.

use hidegit_forge::update;

use crate::message::Message;
use crate::task::Task;

/// Asks, unless it is turned off or `last` was less than a day before `now`,
/// both in seconds.
///
/// Whatever comes back is [`Message::UpdateChecked`], so that a check which found
/// nothing still counts as having asked today.
pub fn check(enabled: bool, last: Option<i64>, now: i64) -> Task<Message> {
    if !update::due(enabled, last, now) {
        return Task::none();
    }
    let current = env!("CARGO_PKG_VERSION");
    Task::perform(
        update::check("https://api.github.com", update::REPOSITORY, current),
        |outcome| {
            // Logged and forgotten: nothing is wrong, and there is nothing
            // anybody can do.
            let found = outcome.unwrap_or_else(|error| {
                tracing::debug!(%error, "the update check found nothing out");
                None
            });
            Message::UpdateChecked(found.map(Box::new))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn github_is_asked_once_a_day_and_never_when_that_is_off() {
        let asks = |enabled, last| check(enabled, last, NOW).into_stream().is_some();
        assert!(asks(true, None));
        assert!(asks(true, Some(NOW - update::INTERVAL)));
        assert!(!asks(true, Some(NOW - 60)));
        assert!(!asks(false, None));
    }
}
