//! Native desktop notifications.
//!
//! Behind a trait, because nothing in CI can receive one: a Linux runner has no
//! notification daemon and a macOS runner has no bundle to send from. The trait
//! is what lets everything that *decides* to notify be tested — which is the
//! part with the logic in it. What sends is in [`desktop`], and why each system has a
//! library of its own is in `docs/adr/0021-a-notification-library-for-each-system.md`.

use std::fmt;
use std::time::{Duration, Instant};

use crate::model::RepoRef;
use crate::poll::Alert;

mod desktop;

pub use desktop::{Clicks, Desktop, last_words};

/// What a notification is about, which is what a click on it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    PullRequest {
        repository: RepoRef,
        number: u64,
        /// Its page, for when it is not in the list any more.
        url: String,
    },
    /// Several of one repository.
    PullRequests(RepoRef),
    /// Nothing but hideGit.
    Nothing,
}

/// One notification, as it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub subject: Subject,
    pub sound: bool,
}

/// Somewhere a notification can go.
pub trait Notifier: Send + Sync + fmt::Debug {
    /// Shows one notification, and does not wait for it. Failure is logged, never
    /// propagated: a notification that could not be delivered is not a reason to fail the
    /// poll that produced it.
    fn notify(&self, notification: Notification);
}

/// Nowhere, until hideGit starts for somebody.
#[derive(Debug, Default)]
pub struct Silent;

impl Notifier for Silent {
    fn notify(&self, _notification: Notification) {}
}

/// Above this many alerts at once, they collapse into a summary.
///
/// Three separate notifications is a glance; ten is a wall, and a wall gets
/// dismissed unread — which costs the one that mattered.
pub const COLLAPSE_ABOVE: usize = 3;

/// How long "at once" is. Each open repository is polled by itself, and all of them at the start.
pub const AT_ONCE: Duration = Duration::from_secs(10);

/// How many letters of a title or a name there is room for.
const LETTERS: usize = 120;
/// How many letters of a list of names there is room for.
const LETTERS_OF_A_LIST: usize = 500;

/// Turns a poll's alerts into what should actually be shown, already collapsed.
///
/// Kept apart from [`Notifier`] so the decision can be asserted on without a notification
/// daemon anywhere near it.
pub fn compose(alerts: &[Alert], repository: &RepoRef, sound: bool) -> Vec<Notification> {
    let name = clean(&repository.to_string(), LETTERS);
    if alerts.len() > COLLAPSE_ABOVE {
        return vec![Notification {
            title: format!("{} pull request updates", alerts.len()),
            body: format!("in {name}"),
            subject: Subject::PullRequests(repository.clone()),
            sound,
        }];
    }

    alerts
        .iter()
        .map(|alert| Notification {
            title: alert.event.summary(alert.number),
            body: format!("{} · {name}", clean(&alert.title, LETTERS)),
            subject: Subject::PullRequest {
                repository: repository.clone(),
                number: alert.number,
                url: alert.url.clone(),
            },
            sound,
        })
        .collect()
}

/// What has been shown lately, over all repositories, and what waits because of it.
#[derive(Debug, Default)]
pub struct Burst {
    shown: Vec<Instant>,
    held: Vec<(RepoRef, Alert)>,
}

impl Burst {
    /// What to show now of `alerts`, which is nothing if that made too many at once. Then
    /// [`release`](Self::release) has to be asked after [`AT_ONCE`], if the second one is true.
    pub fn take(
        &mut self,
        alerts: &[Alert],
        repository: &RepoRef,
        sound: bool,
        now: Instant,
    ) -> (Vec<Notification>, bool) {
        self.shown.retain(|at| now.duration_since(*at) < AT_ONCE);
        let is_waiting = !self.held.is_empty();
        let all = compose(alerts, repository, sound);
        if all.is_empty() || !is_waiting && self.shown.len() + all.len() <= COLLAPSE_ABOVE {
            self.shown.extend(all.iter().map(|_| now));
            return (all, false);
        }
        let held = alerts.iter().cloned();
        self.held.extend(held.map(|one| (repository.clone(), one)));
        (Vec::new(), !is_waiting)
    }

    /// What was held, as far as it is `still` to be told: one summary, or each if it is few.
    pub fn release(
        &mut self,
        still: impl Fn(&RepoRef, &Alert) -> bool,
        sound: bool,
        now: Instant,
    ) -> Vec<Notification> {
        let mut held = std::mem::take(&mut self.held);
        held.retain(|(repository, alert)| still(repository, alert));
        let mut about: Vec<&RepoRef> = Vec::new();
        for (repository, _) in &held {
            if !about.iter().any(|one| one.is(repository)) {
                about.push(repository);
            }
        }
        let all = match about[..] {
            [repository] => {
                let alerts: Vec<_> = held.iter().map(|(_, alert)| alert.clone()).collect();
                compose(&alerts, repository, sound)
            }
            _ if held.len() <= COLLAPSE_ABOVE => {
                let each = held.iter();
                each.flat_map(|(repository, alert)| {
                    compose(std::slice::from_ref(alert), repository, sound)
                })
                .collect()
            }
            _ => {
                let names: Vec<_> = about.iter().map(|one| one.to_string()).collect();
                vec![Notification {
                    title: format!("{} pull request updates", held.len()),
                    body: clean(&format!("in {}", names.join(", ")), LETTERS_OF_A_LIST),
                    // Of several lists none is the one.
                    subject: Subject::Nothing,
                    sound,
                }]
            }
        };
        self.shown = all.iter().map(|_| now).collect();
        all
    }
}

/// `text` on one line, as far as there is room for it. Whoever opens a pull request chooses its
/// title: without what breaks a line, and what turns the direction of the text after it.
fn clean(text: &str, most: usize) -> String {
    let turns = |letter| matches!(letter, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let breaks = |letter: char| letter.is_control() || matches!(letter, '\u{2028}' | '\u{2029}');
    let text = text.replace(turns, "").replace(breaks, " ");
    let mut letters = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = letters.char_indices().nth(most) {
        letters.truncate(end);
        letters.push('…');
    }
    letters
}

/// One that records instead of showing.
#[cfg(any(test, feature = "fake"))]
#[derive(Debug, Default)]
pub struct Recorder(std::sync::Mutex<Vec<Notification>>);

#[cfg(any(test, feature = "fake"))]
impl Recorder {
    pub fn sent(&self) -> Vec<Notification> {
        self.0.lock().expect("not poisoned").clone()
    }

    /// The titles and the texts of them.
    pub fn shown(&self) -> Vec<(String, String)> {
        let sent = self.sent().into_iter();
        sent.map(|one| (one.title, one.body)).collect()
    }
}

#[cfg(any(test, feature = "fake"))]
impl Notifier for Recorder {
    fn notify(&self, notification: Notification) {
        self.0.lock().expect("not poisoned").push(notification);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::poll::AlertEvent;

    fn repository() -> RepoRef {
        RepoRef {
            host: "github.com".to_owned(),
            owner: "youhide".to_owned(),
            name: "hideGit".to_owned(),
        }
    }

    fn alert(event: AlertEvent, number: u64) -> Alert {
        Alert {
            event,
            number,
            title: "feat: something".to_owned(),
            url: format!("https://github.com/youhide/hideGit/pull/{number}"),
        }
    }

    fn alerts(count: u64) -> Vec<Alert> {
        let all = (1..=count).map(|number| alert(AlertEvent::PrCommented, number));
        all.collect()
    }

    #[test]
    fn nothing_happened_shows_nothing() {
        assert!(compose(&[], &repository(), true).is_empty());
    }

    #[test]
    fn a_few_alerts_are_shown_one_by_one() {
        let alerts = [
            alert(AlertEvent::ReviewRequested, 47),
            alert(AlertEvent::ChecksFailed, 45),
        ];

        let shown = compose(&alerts, &repository(), true);
        assert_eq!(shown.len(), 2);
        assert!(shown[0].title.contains("#47"));
        assert_eq!(shown[0].body, "feat: something · youhide/hideGit");
        let about = Subject::PullRequest {
            repository: repository(),
            number: 45,
            url: alerts[1].url.clone(),
        };
        assert_eq!(shown[1].subject, about);
        assert!(shown[0].sound && !compose(&alerts, &repository(), false)[0].sound);
    }

    #[test]
    fn a_burst_collapses_into_one_summary() {
        // Ten notifications get dismissed unread, which costs the one that
        // mattered.
        let shown = compose(&alerts(10), &repository(), true);
        assert_eq!(shown.len(), 1);
        assert!(shown[0].title.contains("10"));
        assert!(shown[0].body.contains("youhide/hideGit"));
        assert_eq!(shown[0].subject, Subject::PullRequests(repository()));
    }

    #[test]
    fn the_threshold_itself_is_still_shown_individually() {
        let alerts = alerts(COLLAPSE_ABOVE as u64);
        assert_eq!(compose(&alerts, &repository(), true).len(), COLLAPSE_ABOVE);
    }

    /// Five repositories that are open, each with three things to tell.
    #[test]
    fn several_repositories_are_no_wall_either() {
        let of = |name: &str| RepoRef {
            name: name.to_owned(),
            ..repository()
        };
        let (mut burst, start) = (Burst::default(), Instant::now());
        let (first, waits) = burst.take(&alerts(3), &of("api"), true, start);
        assert_eq!((first.len(), waits), (3, false));
        let mut waits = Vec::new();
        for name in ["app", "docs", "site", "tools"] {
            let (more, wait) = burst.take(&alerts(3), &of(name), true, start);
            assert!(more.is_empty());
            waits.push(wait);
        }
        assert_eq!(waits, [true, false, false, false], "it is asked for once");

        let later = burst.release(|_, _| true, true, start + AT_ONCE);
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].title, "12 pull request updates");
        let names = "in youhide/app, youhide/docs, youhide/site, youhide/tools";
        assert_eq!(later[0].body, names);
        assert_eq!(later[0].subject, Subject::Nothing);
    }

    #[test]
    fn few_that_were_held_are_shown_one_by_one_and_what_was_seen_is_not() {
        let (mut burst, start) = (Burst::default(), Instant::now());
        let _ = burst.take(&alerts(2), &repository(), true, start);
        assert!(burst.take(&alerts(3), &repository(), true, start).1);
        let still = |_: &RepoRef, alert: &Alert| alert.number != 1;
        let shown = burst.release(still, true, start + AT_ONCE);
        assert_eq!(shown.len(), 2);
        assert!(shown[0].title.contains("#2"));
    }

    #[test]
    fn after_a_while_they_are_shown_at_once_again() {
        let (mut burst, start) = (Burst::default(), Instant::now());
        for poll in 0..4 {
            let now = start + AT_ONCE * poll;
            assert_eq!(burst.take(&alerts(3), &repository(), true, now).0.len(), 3);
        }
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

    #[test]
    fn a_title_is_one_line_with_an_end() {
        let mut long = alert(AlertEvent::PrCommented, 47);
        long.title = format!("a\r\n\u{7}b\u{202E}c \u{2028} {}", "é".repeat(500));
        let shown = &compose(&[long], &repository(), true)[0].body;
        assert!(shown.starts_with("a bc é"), "{shown}");
        assert!(shown.ends_with("é… · youhide/hideGit"), "{shown}");
        assert!(shown.chars().count() < 150, "{shown}");
    }
}
