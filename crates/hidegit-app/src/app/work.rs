//! Running what blocks: on another thread, with its progress, with somebody to ask.

use std::path::PathBuf;

use futures::channel::mpsc;
use futures::{StreamExt as _, stream};
use hidegit_core::GitError;
use hidegit_core::ask::{self, Conversation};
use hidegit_core::ops::{CancelToken, ProgressSink, ProgressUpdate};

use super::reading::open_repository;
use crate::asking::AtTheWindow;
use crate::message::{Message, OpenedRepository, OperationOutcome, RepoMessage, UiError};
use crate::task::{Task, UiRequest};

/// Runs `f` on tokio's blocking pool and delivers its result as a message.
///
/// The whole concurrency model in one function: `update` returns this, work
/// happens off the UI thread, completion arrives as a `Message`.
pub(crate) fn blocking<T, F>(f: F) -> Task<Result<T, UiError>>
where
    F: FnOnce() -> Result<T, GitError> + Send + 'static,
    T: Send + 'static,
{
    Task::perform(
        async move {
            match tokio::task::spawn_blocking(f).await {
                Ok(result) => result.map_err(UiError::from),
                Err(join) => Err(UiError::new(
                    "a background Git operation panicked",
                    join.to_string(),
                )),
            }
        },
        |result| result,
    )
}

/// Gives back the memory of `what` on another thread. Of a hundred thousand commits, or of
/// the diffs of a thousand files, that takes longer than a frame may.
pub(super) fn elsewhere<T: Send + 'static>(what: T) {
    std::thread::spawn(move || drop(what));
}

/// [`blocking`] for something that somebody has just started, on this machine.
///
/// They are asked what the `operation` needs: the key that signs a commit can be
/// locked, and the server of Git LFS can want a password. That it is under
/// way is said by [`crate::working`].
pub(super) fn started<T, F>(
    operation: String,
    f: F,
    done: fn(usize, Result<T, UiError>) -> Message,
    index: usize,
) -> Task<Message>
where
    F: FnOnce() -> Result<T, GitError> + Send + 'static,
    T: Send + 'static,
{
    // Spawned on the stream's first poll, for the reason `streaming` gives.
    let start = async move {
        let (window, questions) = mpsc::unbounded();
        let worker = tokio::task::spawn_blocking(move || {
            let person = AtTheWindow { window, operation };
            ask::during(Conversation::with(person), f)
        });
        let ends = async move {
            let result = match worker.await {
                Ok(result) => result.map_err(UiError::from),
                Err(join) => Err(UiError::new(
                    "a background Git operation panicked",
                    join.to_string(),
                )),
            };
            done(index, result)
        };
        // The questions first: all of them were asked before the end.
        let first = |_: &mut ()| stream::PollNext::Left;
        stream::select_with_strategy(questions, stream::once(ends), first)
    };
    Task::stream(stream::once(start).flatten())
}

/// Feeds a [`ProgressSink`] into a channel the UI can await.
///
/// The adapter `hidegit-core` promises when it says progress goes through a trait
/// object so it stays free of any async runtime. `hidegit-core` reports; this
/// turns each report into a `Message`.
/// `futures`' channel rather than tokio's, because its receiver is already the
/// stream a `Task` wants and `unbounded_send` works from a blocking thread
/// without an async context.
struct ChannelSink<F> {
    window: mpsc::UnboundedSender<Message>,
    /// What a report is to the application.
    report: F,
    conversation: Conversation,
}

impl<F: Fn(ProgressUpdate) -> Message + Send + Sync> ChannelSink<F> {
    /// For the `operation` that somebody has just started, who is then there to be
    /// asked.
    fn new(window: mpsc::UnboundedSender<Message>, operation: String, report: F) -> Self {
        let person = AtTheWindow {
            window: window.clone(),
            operation,
        };
        Self {
            window,
            report,
            conversation: Conversation::with(person),
        }
    }
}

impl<F: Fn(ProgressUpdate) -> Message + Send + Sync> ProgressSink for ChannelSink<F> {
    fn report(&self, update: ProgressUpdate) {
        // A closed receiver means the UI stopped listening. The work carries on —
        // it is cancellation that stops it, not a missing audience.
        let _ = self.window.unbounded_send((self.report)(update));
    }

    fn conversation(&self) -> Option<&Conversation> {
        Some(&self.conversation)
    }
}

/// Runs a long operation, delivering its progress and then its result.
///
/// The difference from [`blocking`] is that this yields *many* messages. A network
/// operation is a one-shot, so it is a `Task::stream` rather than something on the
/// list in [`Hidegit::running`]: the stream ends when the work does.
///
/// The sink is moved into the blocking closure, so the sender is dropped exactly
/// when the work returns — which is what tells the stream to stop waiting for
/// progress and go and collect the result.
pub(super) fn streaming<F>(
    index: usize,
    id: u64,
    operation: String,
    cancel: CancelToken,
    f: F,
) -> Task<Message>
where
    F: FnOnce(&dyn ProgressSink, &CancelToken) -> Result<OperationOutcome, GitError>
        + Send
        + 'static,
{
    /// Not started, or started and reporting.
    ///
    /// The work is spawned on the stream's first poll rather than when the
    /// `Task` is built, for the same reason `opening` below does it: a `Task`
    /// is constructed inside `update`, which is not a runtime, and
    /// `spawn_blocking` needs one. Spawning eagerly here also put every
    /// streaming operation out of reach of the test harness, which cannot call
    /// `update` from inside a runtime.
    enum Step<F> {
        Start(F, String, CancelToken),
        Running(
            mpsc::UnboundedReceiver<Message>,
            tokio::task::JoinHandle<Result<OperationOutcome, GitError>>,
        ),
    }

    let stream = stream::unfold(
        Some(Step::Start(f, operation, cancel)),
        move |state| async move {
            let (mut receiver, worker) = match state? {
                Step::Start(f, operation, cancel) => {
                    let (sender, receiver) = mpsc::unbounded();
                    let worker = tokio::task::spawn_blocking(move || {
                        let sink = ChannelSink::new(sender, operation, move |update| {
                            Message::Repo(index, RepoMessage::OperationProgress(id, update))
                        });
                        f(&sink, &cancel)
                    });
                    (receiver, worker)
                }
                Step::Running(receiver, worker) => (receiver, worker),
            };

            match receiver.next().await {
                Some(message) => Some((message, Some(Step::Running(receiver, worker)))),
                // Every sender is gone, so the work has returned.
                None => {
                    let result = match worker.await {
                        Ok(result) => result.map_err(UiError::from),
                        Err(join) => Err(UiError::new(
                            "a background Git operation panicked",
                            join.to_string(),
                        )),
                    };
                    Some((
                        Message::Repo(index, RepoMessage::OperationFinished(id, Box::new(result))),
                        None,
                    ))
                }
            }
        },
    );

    Task::stream(stream)
}

/// Clones a repository, delivering its progress and then where it landed.
pub(super) fn cloning_into(
    url: String,
    into: PathBuf,
    operation: String,
    cancel: CancelToken,
) -> Task<Message> {
    // Spawned on the stream's first poll, for the reason `streaming` gives.
    let start = async move {
        let (sender, receiver) = mpsc::unbounded();
        let worker = tokio::task::spawn_blocking(move || {
            let sink = ChannelSink::new(sender, operation, Message::CloneProgress);
            hidegit_core::clone_repository(&url, &into, &sink, &cancel)
        });

        // The sender goes with the work, so the progress ends exactly when the
        // result is ready to be collected.
        let finish = async move {
            Message::CloneFinished(Box::new(match worker.await {
                Ok(result) => result.map_err(UiError::from),
                Err(join) => Err(UiError::new("the clone panicked", join.to_string())),
            }))
        };
        receiver.chain(stream::once(finish))
    };

    Task::stream(stream::once(start).flatten())
}

/// Asks for a folder with the platform's own picker.
pub(crate) fn pick_folder(title: String) -> Task<Option<PathBuf>> {
    Task::ask(|reply| UiRequest::PickFolder { title, reply })
}

/// Opens a repository, saying what it is doing on the way.
///
/// A `Task::stream` for the reason every other reporting operation is one: it
/// yields many messages and ends when the work does, which is a stream rather
/// than a long-lived subscription. The sender is moved into the blocking
/// closure, so it is dropped exactly when the open returns.
pub(super) fn opening(id: u64, path: PathBuf, known: Vec<PathBuf>) -> Task<Message> {
    /// Not started, or started and reporting.
    ///
    /// The work is spawned on the stream's first poll rather than when the
    /// `Task` is built: `spawn_blocking` needs a runtime, and a `Task` is
    /// constructed inside `update`, which is not one.
    enum Step {
        Start(PathBuf, Vec<PathBuf>),
        Running(
            mpsc::UnboundedReceiver<crate::state::OpenPhase>,
            tokio::task::JoinHandle<Result<OpenedRepository, GitError>>,
        ),
    }

    /// The open is over: collect what it produced.
    async fn finish(
        worker: tokio::task::JoinHandle<Result<OpenedRepository, GitError>>,
    ) -> Message {
        let result = match worker.await {
            Ok(result) => result.map_err(UiError::from),
            Err(error) => Err(UiError::new(
                "Opening the repository failed",
                error.to_string(),
            )),
        };
        Message::RepositoryOpened(Box::new(result))
    }

    let stream = stream::unfold(Some(Step::Start(path, known)), move |state| async move {
        let (mut receiver, worker) = match state? {
            Step::Start(path, known) => {
                let (sender, receiver) = mpsc::unbounded();
                let worker = tokio::task::spawn_blocking(move || {
                    open_repository(&path, &known, &|phase| {
                        // Nobody listening is not a failure: the window may
                        // have moved on.
                        let _ = sender.unbounded_send(phase);
                    })
                });
                (receiver, worker)
            }
            Step::Running(receiver, worker) => (receiver, worker),
        };

        match receiver.next().await {
            Some(phase) => Some((
                Message::OpeningProgress(id, phase),
                Some(Step::Running(receiver, worker)),
            )),
            // The sender is gone, so the work is over. `None` as the next state
            // ends the stream after this item.
            None => Some((finish(worker).await, None)),
        }
    });

    // `RepositoryOpened` first, then the banner clears — the other order would
    // blank the banner a frame before the repository appeared.
    Task::stream(stream).chain(Task::done(Message::OpeningFinished(id)))
}

pub(super) fn written(index: usize, result: Result<(), UiError>) -> Message {
    Message::Repo(index, RepoMessage::WriteFinished(Box::new(result)))
}

pub(super) fn write_task<F>(index: usize, f: F) -> Task<Message>
where
    F: FnOnce() -> Result<(), GitError> + Send + 'static,
{
    blocking(f).map(move |result| written(index, result))
}
