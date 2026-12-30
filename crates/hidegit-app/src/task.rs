//! What `update` asks for.
//!
//! `update` only touches memory. Anything that takes time, and anything only a
//! window can do, is handed back as a [`Task`] for whatever is running the
//! interface to carry out. A view polls [`Task::into_stream`] on a tokio
//! runtime, feeds each [`Item::Message`] back into `update`, and does what each
//! [`Item::Request`] says.

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;

use futures::channel::oneshot;
use futures::stream::{self, BoxStream, SelectAll};
use futures::{FutureExt as _, Stream, StreamExt as _, future};

/// Where the answer to a question goes.
///
/// Dropping it unanswered is allowed, and means no message ever arrives.
pub type Reply<T> = oneshot::Sender<T>;

/// Something only the view can do.
#[derive(Debug)]
pub enum UiRequest {
    /// Puts the cursor in the field with this id, if it is on screen.
    Focus(&'static str),
    /// Moves focus to the next field, wrapping past the last.
    FocusNext,
    /// Says whether any text field has the keyboard.
    ///
    /// Asked rather than tracked: focus belongs to the field, and a click into
    /// one says nothing to `update`.
    IsTyping(Reply<bool>),
    /// Brings the window in front of all others.
    ToFront,
    /// Opens the list of the pull requests of the repository in front.
    PullRequests,
    /// Puts text on the clipboard.
    Copy(String),
    /// Quits, and opens `opens` once this hideGit is gone.
    Leave {
        opens: Option<PathBuf>,
        /// For it to open.
        repositories: Vec<PathBuf>,
    },
    /// Raises the platform's own folder picker. `None` when it is cancelled.
    PickFolder {
        title: String,
        reply: Reply<Option<PathBuf>>,
    },
}

/// One thing a [`Task`] produced.
#[derive(Debug)]
pub enum Item<T> {
    Message(T),
    Request(UiRequest),
}

/// Work to be done outside `update`, and the messages it will produce.
#[must_use = "a `Task` does nothing until it is handed back to be run"]
pub struct Task<T>(Option<BoxStream<'static, Item<T>>>);

impl<T> std::fmt::Debug for Task<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Task(..)"
        } else {
            "Task(none)"
        })
    }
}

impl<T: Send + 'static> Task<T> {
    /// Nothing to do.
    pub fn none() -> Self {
        Self(None)
    }

    /// Produces `value` straight away.
    pub fn done(value: T) -> Self {
        Self::future(future::ready(value))
    }

    /// Runs a future, and produces what it returns.
    pub fn future(future: impl Future<Output = T> + Send + 'static) -> Self {
        Self::stream(stream::once(future))
    }

    /// Runs a future, and turns what it returns into a message.
    pub fn perform<A: Send + 'static>(
        future: impl Future<Output = A> + Send + 'static,
        f: impl FnOnce(A) -> T + Send + 'static,
    ) -> Self {
        Self::future(future.map(f))
    }

    /// Runs a stream to its end, producing each item.
    ///
    /// A panic is an end too. Without that it would take along everything that runs
    /// beside it: what talks to the forge starts together with the repository that
    /// is being opened. The panic hook has written its report by then.
    pub fn stream(stream: impl Stream<Item = T> + Send + 'static) -> Self {
        let contained = AssertUnwindSafe(stream)
            .catch_unwind()
            .filter_map(|item| future::ready(item.ok()));
        Self(Some(contained.map(Item::Message).boxed()))
    }

    /// Asks the view to do something that has no answer.
    pub fn request(request: UiRequest) -> Self {
        Self(Some(
            stream::once(future::ready(Item::Request(request))).boxed(),
        ))
    }

    /// Asks the view a question, and produces the answer.
    pub fn ask(question: impl FnOnce(Reply<T>) -> UiRequest) -> Self {
        let (reply, answer) = oneshot::channel();
        let answer =
            stream::once(answer).filter_map(|answer| future::ready(answer.ok().map(Item::Message)));

        Self(Some(
            stream::once(future::ready(Item::Request(question(reply))))
                .chain(answer)
                .boxed(),
        ))
    }

    /// Runs several at once, producing messages in whatever order they arrive.
    pub fn batch(tasks: impl IntoIterator<Item = Self>) -> Self {
        let all: SelectAll<_> = tasks.into_iter().filter_map(|task| task.0).collect();
        Self((!all.is_empty()).then(|| all.boxed()))
    }

    /// Starts `next` once this one has finished completely.
    pub fn chain(self, next: Self) -> Self {
        Self(match (self.0, next.0) {
            (Some(first), Some(second)) => Some(first.chain(second).boxed()),
            (first, second) => first.or(second),
        })
    }

    /// Turns every message into another.
    pub fn map<O: Send + 'static>(self, mut f: impl FnMut(T) -> O + Send + 'static) -> Task<O> {
        Task(self.0.map(|stream| {
            stream
                .map(move |item| match item {
                    Item::Message(message) => Item::Message(f(message)),
                    Item::Request(request) => Item::Request(request),
                })
                .boxed()
        }))
    }

    /// Whether it does anything at all.
    pub fn does_something(&self) -> bool {
        self.0.is_some()
    }

    /// Everything the task will produce, or `None` when it does nothing.
    pub fn into_stream(self) -> Option<BoxStream<'static, Item<T>>> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a task produced, with each request answered by `answer`.
    fn run(task: Task<u32>, answer: impl Fn(UiRequest)) -> Vec<u32> {
        let Some(stream) = task.into_stream() else {
            return Vec::new();
        };

        futures::executor::block_on(
            stream
                .filter_map(|item| {
                    future::ready(match item {
                        Item::Message(message) => Some(message),
                        Item::Request(request) => {
                            answer(request);
                            None
                        }
                    })
                })
                .collect(),
        )
    }

    fn unasked(request: UiRequest) {
        panic!("nothing should have been asked of the view: {request:?}");
    }

    #[test]
    fn nothing_batched_with_nothing_is_still_nothing() {
        // A view starts no work for `None`, so a batch of nothing has to be one.
        assert!(
            Task::<u32>::batch([Task::none(), Task::none()])
                .into_stream()
                .is_none()
        );
    }

    #[test]
    fn a_batch_produces_what_every_task_in_it_does() {
        let mut got = run(
            Task::batch([Task::done(1), Task::none(), Task::done(2)]),
            unasked,
        );
        got.sort_unstable();

        assert_eq!(got, [1, 2]);
    }

    #[test]
    fn a_task_that_panics_ends_alone() {
        let broken = Task::perform(async { panic!("on purpose") }, |(): ()| 1);
        assert_eq!(run(Task::batch([broken, Task::done(2)]), unasked), [2]);

        let broken = Task::future(async { panic!("on purpose") });
        assert_eq!(run(broken.chain(Task::done(3)), unasked), [3]);
    }

    #[test]
    fn a_chained_task_waits_for_the_one_before_it() {
        let first = Task::stream(stream::iter([1, 2]));

        assert_eq!(run(first.chain(Task::done(3)), unasked), [1, 2, 3]);
        assert_eq!(run(Task::none().chain(Task::done(3)), unasked), [3]);
        assert_eq!(run(Task::done(3).chain(Task::none()), unasked), [3]);
    }

    #[test]
    fn an_answer_arrives_as_a_message_and_goes_through_map() {
        let task = Task::ask(UiRequest::IsTyping).map(u32::from);

        assert_eq!(
            run(task, |request| match request {
                UiRequest::IsTyping(reply) => reply.send(true).expect("still listening"),
                other => panic!("asked for something else: {other:?}"),
            }),
            [1]
        );
    }

    #[test]
    fn a_question_nobody_answers_produces_nothing() {
        // A view that cannot answer drops the reply. The task ends there rather
        // than waiting for ever, and no answer is made up on its behalf.
        let task = Task::ask(UiRequest::IsTyping).map(u32::from);

        assert!(run(task, drop).is_empty());
    }
}
