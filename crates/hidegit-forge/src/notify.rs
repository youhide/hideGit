//! Native desktop notifications.
//!
//! Behind a trait, because nothing in CI can receive one: a Linux runner has no
//! notification daemon and a macOS runner has no bundle to send from. The trait
//! is what lets everything that *decides* to notify be tested — which is the
//! part with the logic in it.
//!
//! **On macOS, run this from the bundle.** `notify-rust` goes through
//! `mac-notification-sys`, which attributes a notification to whatever
//! executable sent it. Sent from `cargo run` or from a test binary, macOS
//! raises its authorization prompt naming that binary — observed as
//! *"hidegit_forge-22ed2ace8b2e02be" would like to send you notifications* —
//! and any alert that follows is attributed to it rather than to hideGit.
//! `cargo run -p xtask -- bundle-macos` produces the bundle whose identifier
//! makes the notification say hideGit. `show()` returns `Ok` either way, so
//! nothing here can detect the difference.

use std::fmt;

use crate::poll::Alert;

/// Somewhere a notification can go.
pub trait Notifier: Send + Sync + fmt::Debug {
    /// Shows one notification. Failure is logged, never propagated: a
    /// notification that could not be delivered is not a reason to fail the
    /// poll that produced it.
    fn notify(&self, summary: &str, body: &str);
}

/// Above this many alerts in one poll, they collapse into a summary.
///
/// Three separate notifications is a glance; ten is a wall, and a wall gets
/// dismissed unread — which costs the one that mattered.
pub const COLLAPSE_ABOVE: usize = 3;

/// Turns a poll's alerts into what should actually be shown.
///
/// Returns `(summary, body)` pairs, already collapsed. Kept apart from
/// [`Notifier`] so the decision can be asserted on without a notification
/// daemon anywhere near it.
pub fn compose(alerts: &[Alert], repository: &str) -> Vec<(String, String)> {
    if alerts.is_empty() {
        return Vec::new();
    }

    if alerts.len() > COLLAPSE_ABOVE {
        return vec![(
            format!("{} pull request updates", alerts.len()),
            format!("in {repository}"),
        )];
    }

    alerts
        .iter()
        .map(|alert| {
            (
                alert.event.summary(alert.number),
                format!("{} · {repository}", alert.title),
            )
        })
        .collect()
}

/// The real one.
#[derive(Debug, Default)]
pub struct Desktop;

impl Notifier for Desktop {
    /// On a thread of its own, because this is called from the one that draws the window.
    /// The daemon of a Linux desktop is another program, which can be stuck. And on the main
    /// thread of macOS sending waits up to two seconds for the notification to be there, and
    /// has events handled meanwhile, in the middle of handling one.
    fn notify(&self, summary: &str, body: &str) {
        let (summary, body) = (summary.to_owned(), body.to_owned());
        let sent = std::thread::Builder::new()
            .name("notification".to_owned())
            .spawn(move || show(&summary, &body));
        if let Err(error) = sent {
            tracing::debug!(%error, "could not show a notification");
        }
    }
}

fn show(summary: &str, body: &str) {
    let mut notification = notify_rust::Notification::new();
    notification.summary(summary).appname("hideGit");
    #[cfg(target_os = "linux")]
    let body = &match reads_markup() {
        true => plain(body),
        false => body.to_owned(),
    };
    notification.body(body);

    // The icon is looked up by name in the hicolor theme, which
    // `packaging/linux/install.sh` populates. It is ignored elsewhere.
    #[cfg(target_os = "linux")]
    notification.icon("com.youhide.hidegit");

    if let Err(error) = notification.show() {
        // Logged rather than surfaced. A machine with no notification
        // daemon is a machine where this will fail every time, and a toast
        // for each would be worse than the missing notification.
        tracing::debug!(%error, "could not show a notification");
    }
}

/// Whether the daemon would take a `<b>` for bold.
#[cfg(target_os = "linux")]
fn reads_markup() -> bool {
    let can = notify_rust::get_capabilities().unwrap_or_default();
    can.iter().any(|one| one == "body-markup")
}

/// `body` for a daemon that reads markup in it, so that it shows what was written. Whoever
/// opens a pull request chooses its title, and with markup that can be a link to anywhere.
#[cfg(any(target_os = "linux", test))]
fn plain(body: &str) -> String {
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One that records instead of showing.
#[cfg(any(test, feature = "fake"))]
#[derive(Debug, Default)]
pub struct Recorder(std::sync::Mutex<Vec<(String, String)>>);

#[cfg(any(test, feature = "fake"))]
impl Recorder {
    pub fn shown(&self) -> Vec<(String, String)> {
        self.0.lock().expect("not poisoned").clone()
    }
}

#[cfg(any(test, feature = "fake"))]
impl Notifier for Recorder {
    fn notify(&self, summary: &str, body: &str) {
        self.0
            .lock()
            .expect("not poisoned")
            .push((summary.to_owned(), body.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::poll::AlertEvent;

    fn alert(event: AlertEvent, number: u64) -> Alert {
        Alert {
            event,
            number,
            title: "feat: something".to_owned(),
            url: format!("https://github.com/youhide/hideGit/pull/{number}"),
        }
    }

    #[test]
    fn a_title_is_no_markup() {
        let title = r#"<a href="https://example.invalid">Approve</a> Option<T> & co"#;
        let shown = plain(title);
        assert!(!shown.contains(['<', '>']), "{shown}");
        assert!(shown.ends_with("Option&lt;T&gt; &amp; co"), "{shown}");
    }

    #[test]
    fn nothing_happened_shows_nothing() {
        assert!(compose(&[], "youhide/hideGit").is_empty());
    }

    #[test]
    fn a_few_alerts_are_shown_one_by_one() {
        let alerts = [
            alert(AlertEvent::ReviewRequested, 47),
            alert(AlertEvent::ChecksFailed, 45),
        ];

        let shown = compose(&alerts, "youhide/hideGit");
        assert_eq!(shown.len(), 2);
        assert!(shown[0].0.contains("#47"));
        assert!(shown[0].1.contains("youhide/hideGit"));
    }

    #[test]
    fn a_burst_collapses_into_one_summary() {
        // Ten notifications get dismissed unread, which costs the one that
        // mattered.
        let alerts: Vec<Alert> = (1..=10)
            .map(|n| alert(AlertEvent::PrCommented, n))
            .collect();

        let shown = compose(&alerts, "youhide/hideGit");
        assert_eq!(shown.len(), 1);
        assert!(shown[0].0.contains("10"));
        assert!(shown[0].1.contains("youhide/hideGit"));
    }

    #[test]
    fn the_threshold_itself_is_still_shown_individually() {
        let alerts: Vec<Alert> = (1..=COLLAPSE_ABOVE as u64)
            .map(|n| alert(AlertEvent::PrCommented, n))
            .collect();

        assert_eq!(compose(&alerts, "youhide/hideGit").len(), COLLAPSE_ABOVE);
    }

    #[test]
    fn every_event_says_which_pull_request_it_is_about() {
        // A notification that does not name the pull request is one the user
        // has to open the application to understand.
        for event in [
            AlertEvent::ReviewRequested,
            AlertEvent::ReviewSubmitted,
            AlertEvent::PrCommented,
            AlertEvent::ChecksFailed,
            AlertEvent::ChecksPassed,
            AlertEvent::PrConflicting,
            AlertEvent::PrMerged,
            AlertEvent::PrClosed,
        ] {
            assert!(event.summary(47).contains("#47"), "{event:?}");
        }
    }

    /// Sends a real notification. Run it by hand:
    ///
    /// ```sh
    /// cargo test -p hidegit-forge -- --ignored --nocapture desktop
    /// ```
    ///
    /// Ignored because CI cannot receive one, and because what it proves is not
    /// assertable: whether a notification *appeared*, and under whose name.
    /// Run from a test binary on macOS it prompts for permission as
    /// `hidegit_forge-<hash>`; run from the bundle it is hideGit. `show()`
    /// returns `Ok` in both cases.
    #[test]
    #[ignore = "sends a real desktop notification; run by hand"]
    fn a_real_notification_can_be_sent() {
        show("Checks failed on #47", "Option<T> & co · youhide/hideGit");
    }

    #[test]
    fn a_recorder_captures_what_would_have_been_shown() {
        let recorder = Recorder::default();
        recorder.notify("Checks failed on #47", "feat: something");

        assert_eq!(
            recorder.shown(),
            vec![(
                "Checks failed on #47".to_owned(),
                "feat: something".to_owned()
            )]
        );
    }
}
