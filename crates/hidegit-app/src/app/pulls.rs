//! The pull requests of one repository.

use std::sync::Arc;

use hidegit_forge::{NewPullRequest, Subject, WebTarget};

use super::{Hidegit, unanswered};
use crate::forge;
use crate::message::{ErrorKind, Message, PrsLoad, RepoMessage};
use crate::state::{DetailPane, PrState, Selection};
use crate::task::{Task, UiRequest};

impl Hidegit {
    pub(super) fn pulls(&mut self, index: usize, message: RepoMessage) -> Task<Message> {
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        match message {
            // ---- pull requests ----
            RepoMessage::PrsRefreshRequested => {
                if repo.prs.repo.is_some() {
                    repo.prs.state = PrState::Loading;
                }
                self.poll_task(index)
            }

            RepoMessage::PrsOfForkChosen(shows) => {
                let Some(own) = &repo.prs.origin.own else {
                    return Task::none();
                };
                self.app.forks.choose(own, shows);
                // A fork can be open more than once.
                let login = self.app.forge.login();
                let all = self.app.repos.iter_mut().enumerate();
                let other = all.filter_map(|(at, repo)| {
                    let is_other = repo.prs.settle(&self.app.forks, login);
                    is_other.then_some((at, repo.serial))
                });
                let other: Vec<_> = other.collect();
                let polls = other.into_iter();
                let polls =
                    polls.map(|(at, serial)| Self::begun(Some(serial), self.poll_other(at)));
                Task::batch(polls.collect::<Vec<_>>())
            }

            RepoMessage::PrsLoaded(number, result) => {
                if !repo.prs.takes(number) {
                    return Task::none();
                }
                match *result {
                    Ok(PrsLoad::Lineage(lineage)) => {
                        repo.prs.origin.lineage = lineage;
                        let login = self.app.forge.login();
                        return match repo.prs.settle(&self.app.forks, login) {
                            true => self.poll_other(index),
                            false => self.poll_task(index),
                        };
                    }
                    Ok(PrsLoad::Loaded { items, budget }) => {
                        repo.prs.schedule.succeeded(budget);
                        // hideGit may see it by now, so GitHub can say what it is a fork of.
                        let origin = &mut repo.prs.origin;
                        if origin.lineage == forge::Lineage::Unknown && origin.own == repo.prs.repo
                        {
                            origin.lineage = forge::Lineage::Unasked;
                        }
                        // Compared *before* the list is replaced, because the
                        // comparison is against what was there.
                        let observed = repo.prs.watcher.observe(&items);
                        repo.prs.items = items;
                        repo.prs.state = PrState::Loaded;
                        // The one on screen, or it would say that its checks are
                        // running until it is selected again.
                        if let DetailPane::PullRequest(open) = &mut repo.detail
                            && let Some(now) = repo.prs.find(open.pr.number)
                        {
                            open.pr = now.clone();
                        }

                        let forge_repo = repo.prs.repo.clone();

                        let held = self.tell(&observed.alerts, index);

                        let Some((client, forge_repo)) =
                            self.app.forge.client.clone().zip(forge_repo)
                        else {
                            return held;
                        };
                        // No notification tells of what happened to the one somebody has in
                        // front of them, so that has to be on screen: also who reviewed it.
                        let news = observed.alerts.iter().map(|alert| alert.number);
                        let seen = news.filter(|at| self.app.is_looking_at(&forge_repo, *at));
                        let seen = seen.take(1).map(|number| {
                            forge::detail(Arc::clone(&client), index, forge_repo.clone(), number)
                        });
                        // Each ending costs one more request, and only for pull
                        // requests you wrote.
                        let endings = observed.vanished.into_iter().map(|number| {
                            forge::ending(Arc::clone(&client), index, forge_repo.clone(), number)
                        });
                        return Task::batch(seen.chain(endings).chain([held]).collect::<Vec<_>>());
                    }
                    // Its own state rather than a toast: it is about this
                    // repository, it persists until somebody installs the app,
                    // and its action belongs in the panel where the question
                    // comes up.
                    Ok(PrsLoad::NotInstalled { install_url }) => {
                        repo.prs.items.clear();
                        repo.prs.state = PrState::NotInstalled { install_url };
                    }
                    Ok(PrsLoad::NotPermitted { settings_url, said }) => {
                        repo.prs.items.clear();
                        repo.prs.state = PrState::NotPermitted { settings_url, said };
                    }
                    // A failed poll updates an indicator; it never raises a
                    // dialog and never clears what was last known. `items` is
                    // deliberately left alone so the panel goes stale rather
                    // than empty.
                    Err(error) => {
                        repo.prs.schedule.failed();
                        tracing::debug!(error = %error.summary, "a poll failed");
                        repo.prs.state = PrState::Stale(error.summary);
                        // It stays that way until somebody signs in, and so do the
                        // alerts. Said once: every other repository hears the same.
                        if error.kind == ErrorKind::SignedOut
                            && self.app.forge.identity.take().is_some()
                        {
                            let (title, body) = ("toast.signed-out.title", "toast.signed-out.body");
                            self.app.note(title, body, &[]);
                        }
                    }
                }
                Task::none()
            }

            RepoMessage::PrEndingLoaded(number, result) => {
                // Never the poll's trouble: the pull request is gone from the list
                // either way. How it ended is asked again with the next one.
                let Ok(detail) = *result else {
                    repo.prs.watcher.ending_unknown(number);
                    return Task::none();
                };

                let event = match detail.lifecycle {
                    hidegit_forge::Lifecycle::Merged => hidegit_forge::AlertEvent::PrMerged,
                    hidegit_forge::Lifecycle::Closed => hidegit_forge::AlertEvent::PrClosed,
                    // It is open after all — it fell off the page rather than
                    // ending, which a repository with more than `PAGE` open
                    // pull requests can do. Not an event.
                    hidegit_forge::Lifecycle::Open => return Task::none(),
                };

                let alert = hidegit_forge::Alert {
                    event,
                    number: detail.pr.number,
                    title: detail.pr.title.clone(),
                    url: detail.pr.url.clone(),
                };
                // The one on screen, or it would say that it is open until it is selected again.
                if let DetailPane::PullRequest(open) = &mut repo.detail
                    && open.pr.number == number
                {
                    **open = detail;
                }
                self.tell(&[alert], index)
            }

            RepoMessage::PrDetailLoaded(result) => {
                // Something else may have been selected while GitHub answered.
                let Some(Selection::PullRequest(wanted)) = repo.selection else {
                    return Task::none();
                };
                match *result {
                    Ok(detail) if detail.pr.number == wanted => {
                        repo.detail = DetailPane::PullRequest(Box::new(detail));
                    }
                    Err(error) if matches!(repo.detail, DetailPane::Loading) => {
                        repo.detail = DetailPane::Failed(error);
                    }
                    Ok(_) | Err(_) => {}
                }
                Task::none()
            }

            RepoMessage::PrOpenRequested(number) => {
                let (Some(client), Some(forge_repo)) =
                    (self.app.forge.client.as_ref(), repo.prs.repo.as_ref())
                else {
                    return Task::none();
                };

                // The pull request's own URL when it is known, because a
                // repository that has been renamed still answers on its old
                // path and an assembled URL would not.
                let url = repo.prs.find(number).map_or_else(
                    || forge::web_url(client, forge_repo, WebTarget::PullRequest(number)),
                    |pr| pr.url.clone(),
                );
                Task::done(Message::OpenUrl(url))
            }

            RepoMessage::PrCreateRequested {
                head,
                base,
                title,
                body,
            } => {
                let (Some(client), Some(forge_repo)) =
                    (self.app.forge.client.clone(), repo.prs.repo.clone())
                else {
                    return Task::none();
                };

                let fork = forge::fork_of(&forge_repo, repo.pushes_to());
                forge::create(
                    client,
                    index,
                    forge_repo,
                    NewPullRequest {
                        title,
                        body,
                        head,
                        fork,
                        base,
                        draft: false,
                    },
                )
            }

            RepoMessage::PrToBrowser(url) => {
                let (title, body) = ("toast.pr-browser.title", "toast.pr-browser.body");
                self.app.note(title, body, &[]);
                Task::done(Message::OpenUrl(url))
            }

            // It is shown as one that was opened, and what was typed is not in it.
            RepoMessage::PrFound(there) => {
                let (title, body) = ("toast.pr-there.title", "toast.pr-there.body");
                self.app.note(title, body, &[]);
                Task::done(Message::Repo(
                    index,
                    RepoMessage::PrCreated(Box::new(Ok(*there))),
                ))
            }

            RepoMessage::PrCreated(result) => match *result {
                Ok(created) => {
                    let number = created.number;
                    // Inserted rather than waited for: the poll that would have
                    // brought it may be minutes away, and a pull request that
                    // does not appear after being opened reads as a failure.
                    repo.prs.items.retain(|pr| pr.number != number);
                    repo.prs.items.insert(0, created);
                    repo.prs.state = PrState::Loaded;

                    Task::done(Message::Repo(
                        index,
                        RepoMessage::Selected(Selection::PullRequest(number)),
                    ))
                }
                Err(error) => {
                    self.app.toast(&error);
                    Task::none()
                }
            },

            other => unanswered(&other),
        }
    }

    /// Tells of `alerts`, and later of those that would be too many at once.
    fn tell(&mut self, alerts: &[hidegit_forge::Alert], index: usize) -> Task<Message> {
        if !self.app.notify(alerts, index) {
            return Task::none();
        }
        let later = tokio::time::sleep(hidegit_forge::notify::AT_ONCE);
        Task::perform(later, |()| Message::HeldNotificationsDue)
    }

    /// Shows a notification now, whatever keeps the others back: somebody waits for it.
    pub(super) fn test_notification(&self) {
        let text = &self.app.text;
        self.app.notifier.notify(hidegit_forge::Notification {
            title: text.get("settings.try.title").to_owned(),
            body: text.get("settings.try.body").to_owned(),
            subject: Subject::Nothing,
            sound: self.app.alerts.sound,
        });
    }

    /// Shows what a notification was about, in front of whatever is there.
    pub(super) fn notification_clicked(&self, subject: Subject) -> Task<Message> {
        let front = Task::request(UiRequest::ToFront);
        let (repository, one) = match subject {
            Subject::PullRequest {
                repository,
                number,
                url,
            } => (repository, Some((number, url))),
            Subject::PullRequests(repository) => (repository, None),
            Subject::Nothing => return front,
        };
        // It can be open more than once. The one in front is where somebody is already.
        let shows = |at: &usize| {
            let repo = self.app.repos.get(*at).and_then(|r| r.prs.repo.as_ref());
            repo.is_some_and(|repo| repo.is(&repository))
        };
        let mut all = self.app.active.into_iter().chain(0..self.app.repos.len());
        let Some(index) = all.find(shows) else {
            return front;
        };
        let next = match one {
            Some((number, _)) if self.app.repos[index].prs.find(number).is_some() => {
                let selected = RepoMessage::Selected(Selection::PullRequest(number));
                Task::done(Message::Repo(index, selected))
            }
            // Merged or closed. Only GitHub shows it.
            Some((_, url)) => Task::done(Message::OpenUrl(url)),
            None => Task::request(UiRequest::PullRequests),
        };
        let there = Task::done(Message::RepositorySelected(index));
        there.chain(front).chain(next)
    }

    /// Asks the forge for one repository's pull requests.
    ///
    /// Silent when there is nothing to ask: no client yet, not signed in, or a
    /// repository whose remotes name no forge. None of those is an error, and
    /// all three are ordinary.
    pub(super) fn poll_task(&mut self, index: usize) -> Task<Message> {
        let Some(client) = self.app.forge.client.clone() else {
            return Task::none();
        };
        if !self.app.forge.is_connected() {
            return Task::none();
        }
        let Some(panel) = self.app.repos.get_mut(index).map(|repo| &mut repo.prs) else {
            return Task::none();
        };
        let Some(repo) = panel.repo.clone() else {
            return Task::none();
        };
        self.app.forge.polls += 1;
        panel.asked.insert(self.app.forge.polls);

        let origin = &panel.origin;
        let asks = origin.own.clone();
        let asks = asks.filter(|_| origin.lineage == forge::Lineage::Unasked);
        forge::poll(client, index, asks, repo, self.app.forge.polls)
    }

    /// Asks for the pull requests of another repository than those that were shown.
    pub(super) fn poll_other(&mut self, index: usize) -> Task<Message> {
        let connected = self.app.forge.is_connected();
        let Some(repo) = self.app.repos.get_mut(index) else {
            return Task::none();
        };
        if connected && repo.prs.repo.is_some() {
            repo.prs.state = PrState::Loading;
        }
        // The number of the one that is open means another one there.
        let leaves = matches!(repo.selection, Some(Selection::PullRequest(_)));
        let leave = Selection::WorkingDirectory;
        let leave = leaves.then(|| Task::done(Message::Repo(index, RepoMessage::Selected(leave))));
        let polled = self.poll_task(index);
        Task::batch(leave.into_iter().chain([polled]))
    }

    /// Polls every open repository, and marks each as loading.
    ///
    /// Used when the session changes rather than when a repository does: signing
    /// in has to populate the panels of repositories that were opened before
    /// there was a token.
    pub(super) fn poll_every_repository(&mut self) -> Task<Message> {
        let indices: Vec<usize> = (0..self.app.repos.len()).collect();

        // Whose they are can depend on who asks.
        let login = self.app.forge.login();
        for repo in &mut self.app.repos {
            repo.prs.settle(&self.app.forks, login);
        }
        let mut polls = Vec::new();
        for index in indices {
            let poll = self.poll_other(index);
            polls.push(Self::begun(Some(self.app.repos[index].serial), poll));
        }
        Task::batch(polls)
    }
}
