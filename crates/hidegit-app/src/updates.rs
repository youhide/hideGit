//! A newer hideGit: hearing of it, getting it, and starting it. See ADR-0015.

pub mod install;

use std::fmt::Display;

use futures::channel::mpsc;
use futures::stream::{self, StreamExt as _};
use hidegit_core::ops::CancelToken;
use hidegit_forge::update::{self, Update};

use crate::Hidegit;
use crate::format;
use crate::message::Message;
use crate::state::{App, Offer};
use crate::task::{Task, UiRequest};

use install::{Installed, Prepared};

/// The version that is running.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub enum UpdateMessage {
    /// Look for one. Only who `asked` hears that there is none.
    Look {
        asked: bool,
    },
    Looked {
        asked: bool,
        /// The copy that is running, if it can be replaced.
        installed: Option<Installed>,
        found: Result<Option<Update>, String>,
    },
    InstallRequested,
    CancelRequested,
    /// So many bytes are here.
    Progress {
        attempt: u64,
        bytes: u64,
    },
    Prepared {
        attempt: u64,
        outcome: Result<Prepared, String>,
    },
    RestartRequested,
    /// It is in place, or it could not be put there.
    Applied(Result<Prepared, String>),
}

/// Where updating stands.
#[derive(Debug, Clone, Default)]
pub struct Updates {
    found: Option<(Update, Option<Installed>)>,
    stage: Stage,
    /// What is said of it. One at a time.
    toast: Option<u64>,
    /// Tells a download from the one before it, whose end may arrive late.
    attempt: u64,
}

#[derive(Debug, Clone, Default)]
enum Stage {
    #[default]
    Idle,
    Downloading(CancelToken),
    Ready(Prepared),
    /// It is being put in place, or has been.
    Leaving,
}

impl From<UpdateMessage> for Message {
    fn from(message: UpdateMessage) -> Self {
        Self::Update(Box::new(message))
    }
}

/// Asks GitHub.
fn look(asked: bool) -> Task<Message> {
    let answer = async move {
        // It asks the system about the program, which may take a moment.
        let installed = tokio::task::spawn_blocking(|| install::this().cloned()).await;
        let installed = installed.ok().flatten();
        let package = installed.as_ref().map(Installed::package);
        let found = update::check(update::API, update::REPOSITORY, CURRENT, package).await;
        UpdateMessage::Looked {
            asked,
            installed,
            found: found.map_err(|error| error.to_string()),
        }
    };
    Task::perform(answer, Message::from)
}

/// Downloads and checks, and says how it goes.
fn get(update: &Update, installed: Installed, attempt: u64, cancel: CancelToken) -> Task<Message> {
    let Some(package) = update.package.clone() else {
        return Task::none();
    };
    let (sender, receiver) = mpsc::unbounded();
    let (version, step) = (update.version().to_owned(), package.size / 100);
    let mut said = 0;
    let progress = move |bytes| {
        // A hundred times is enough to see it move.
        if bytes >= said + step {
            said = bytes;
            let _ = sender.unbounded_send(UpdateMessage::Progress { attempt, bytes });
        }
    };
    let work = async move {
        let outcome = install::prepare(installed, package, version, cancel, progress).await;
        UpdateMessage::Prepared {
            attempt,
            outcome: outcome.map_err(|error| error.to_string()),
        }
    };
    Task::stream(stream::select(receiver, stream::once(work)).map(Message::from))
}

impl App {
    /// Says something of an update, by the keys of its title and its body, in the
    /// place of what was said before.
    fn tell(
        &mut self,
        (title, body): (&str, &str),
        values: &[(&str, &dyn Display)],
        offers: Vec<Offer>,
    ) {
        self.hush();
        let note = self.note(title, body, values);
        note.offers = offers;
        self.updates.toast = Some(note.id);
    }

    /// The same for what failed, with what the system or the network said.
    fn tell_failure(&mut self, what: (&str, &str), details: String) {
        let mut offers = Vec::new();
        if let Some((found, _)) = &self.updates.found {
            offers.push(Offer::Page(found.url.clone()));
        }
        self.tell(what, &[], offers);
        if let Some(toast) = self.toasts.last_mut() {
            toast.is_note = false;
            toast.details = details;
        }
    }

    fn hush(&mut self) {
        if let Some(id) = self.updates.toast.take() {
            self.toasts.retain(|toast| toast.id != id);
        }
    }

    /// Says what there is to say at this stage.
    fn tell_stage(&mut self) {
        let Some((found, installed)) = self.updates.found.clone() else {
            return;
        };
        let version = found.version();
        match self.updates.stage {
            Stage::Idle => {
                let page = Offer::Page(found.url.clone());
                let (what, offers) = match installed.is_some() && found.package.is_some() {
                    true => (
                        ("toast.update.found.title", "toast.update.found.body"),
                        vec![page, Offer::Install],
                    ),
                    false => (
                        (
                            "toast.update.elsewhere.title",
                            "toast.update.elsewhere.body",
                        ),
                        vec![page],
                    ),
                };
                self.tell(
                    what,
                    &[("version", &version), ("current", &CURRENT)],
                    offers,
                );
            }
            Stage::Downloading(_) => {
                self.tell(
                    (
                        "toast.update.downloading.title",
                        "toast.update.downloading.body",
                    ),
                    &[("version", &version)],
                    vec![Offer::Cancel],
                );
                self.tell_progress(0);
            }
            Stage::Ready(_) => self.tell(
                ("toast.update.ready.title", "toast.update.ready.body"),
                &[("version", &version)],
                vec![Offer::Restart],
            ),
            Stage::Leaving => {}
        }
    }

    fn tell_progress(&mut self, bytes: u64) {
        let size = self.updates.found.as_ref();
        let size = size.and_then(|(found, _)| Some(found.package.as_ref()?.size));
        let (done, size) = (
            format::bytes(bytes),
            format::bytes(size.unwrap_or_default()),
        );
        let values: [(&str, &dyn Display); 2] = [("done", &done), ("size", &size)];
        let advice = self.text.fill("toast.update.downloading.body", &values);
        let id = self.updates.toast;
        if let Some(toast) = self.toasts.iter_mut().find(|toast| Some(toast.id) == id) {
            toast.advice = advice;
        }
    }

    /// The user closed a toast. When it told of a newer hideGit, that is not told
    /// again until there is a newer one still. One that failed to install is.
    pub(crate) fn update_dismissed(&mut self, id: u64) {
        if self.updates.toast != Some(id) {
            return;
        }
        self.updates.toast = None;
        let mut toasts = self.toasts.iter();
        if toasts.any(|toast| toast.id == id && !toast.is_note) {
            return;
        }
        if let (Stage::Idle, Some((found, _))) = (&self.updates.stage, &self.updates.found) {
            self.announced_update = Some(found.tag.clone());
        }
    }
}

impl Hidegit {
    pub(crate) fn update_updates(&mut self, message: UpdateMessage) -> Task<Message> {
        // It would lose the program it runs.
        let is_at_work = self.is_at_work();
        let app = &mut self.app;
        match message {
            UpdateMessage::Look { asked } => match app.updates.stage {
                Stage::Idle => return look(asked),
                _ if asked => app.tell_stage(),
                _ => {}
            },

            UpdateMessage::Looked { .. } if !matches!(app.updates.stage, Stage::Idle) => {}
            UpdateMessage::Looked {
                asked,
                installed,
                found: Ok(Some(found)),
            } => {
                let known = app.updates.found.as_ref().map(|(known, _)| &known.tag);
                let is_shown = app.updates.toast.is_some() && known == Some(&found.tag);
                let is_dismissed = app.announced_update.as_ref() == Some(&found.tag);
                app.updates.found = Some((found, installed));
                if asked || !(is_shown || is_dismissed) {
                    app.tell_stage();
                }
            }
            UpdateMessage::Looked {
                asked,
                found: Ok(None),
                ..
            } => {
                app.updates.found = None;
                app.hush();
                if asked {
                    app.tell(
                        ("toast.update.none.title", "toast.update.none.body"),
                        &[("current", &CURRENT)],
                        Vec::new(),
                    );
                }
            }
            UpdateMessage::Looked {
                asked,
                found: Err(error),
                ..
            } => {
                tracing::debug!(%error, "the update check found nothing out");
                if asked {
                    app.tell_failure(
                        ("toast.update.unknown.title", "toast.update.unknown.body"),
                        error,
                    );
                }
            }

            UpdateMessage::InstallRequested => {
                let Some((found, Some(installed))) = app.updates.found.clone() else {
                    return Task::none();
                };
                if !matches!(app.updates.stage, Stage::Idle) {
                    return Task::none();
                }
                let cancel = CancelToken::new();
                app.updates.attempt += 1;
                app.updates.stage = Stage::Downloading(cancel.clone());
                app.tell_stage();
                return get(&found, installed, app.updates.attempt, cancel);
            }
            UpdateMessage::CancelRequested => {
                if let Stage::Downloading(cancel) = &app.updates.stage {
                    cancel.cancel();
                    app.updates.stage = Stage::Idle;
                    app.tell_stage();
                }
            }
            UpdateMessage::Progress { attempt, bytes } => {
                if app.is_getting(attempt) {
                    app.tell_progress(bytes);
                }
            }
            UpdateMessage::Prepared { attempt, outcome } => {
                if !app.is_getting(attempt) {
                    return Task::none();
                }
                match outcome {
                    Ok(prepared) => {
                        app.updates.stage = Stage::Ready(prepared);
                        app.tell_stage();
                    }
                    Err(error) => app.update_failed(error),
                }
            }

            UpdateMessage::RestartRequested => {
                if is_at_work {
                    app.note("toast.update.busy.title", "toast.update.busy.body", &[]);
                    return Task::none();
                }
                let stage = std::mem::replace(&mut app.updates.stage, Stage::Leaving);
                let Stage::Ready(prepared) = stage else {
                    app.updates.stage = stage;
                    return Task::none();
                };
                let work = tokio::task::spawn_blocking;
                let work = async move {
                    let done = work(move || prepared.apply(true).map(|()| prepared)).await;
                    let done = done.map_err(|error| error.to_string());
                    done.and_then(|done| done.map_err(|error| error.to_string()))
                };
                return Task::perform(work, |done| UpdateMessage::Applied(done).into());
            }
            UpdateMessage::Applied(Ok(prepared)) => {
                let mut repositories: Vec<_> =
                    app.repos.iter().map(|repo| repo.path.clone()).collect();
                // The last one given is the one on screen.
                if let Some(active) = app.active.filter(|at| *at < repositories.len()) {
                    let active = repositories.remove(active);
                    repositories.push(active);
                }
                return Task::request(UiRequest::Leave {
                    opens: prepared.opens(),
                    repositories,
                });
            }
            UpdateMessage::Applied(Err(error)) => app.update_failed(error),
        }
        Task::none()
    }

    /// Puts a hideGit that is ready in the place of this one, which is about to end.
    /// Blocks.
    pub fn on_the_way_out(&mut self) {
        if self.is_at_work() {
            return;
        }
        if let Stage::Ready(prepared) = std::mem::take(&mut self.app.updates.stage)
            && let Err(error) = prepared.apply(false)
        {
            tracing::error!(%error, "the newer hideGit could not be put in place");
        }
    }
}

impl App {
    fn is_getting(&self, attempt: u64) -> bool {
        matches!(self.updates.stage, Stage::Downloading(_)) && self.updates.attempt == attempt
    }

    fn update_failed(&mut self, error: String) {
        tracing::error!(%error, "the newer hideGit could not be installed");
        self.updates.stage = Stage::Idle;
        self.tell_failure(
            ("toast.update.failed.title", "toast.update.failed.body"),
            error,
        );
        if let Some(toast) = self.toasts.last_mut() {
            toast.offers.push(Offer::Retry);
        }
    }
}

#[cfg(test)]
mod tests;
