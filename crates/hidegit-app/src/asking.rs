//! A question of Git's or `ssh`'s, on its way to the window and back.
//!
//! The operation waits for the answer on a thread of its own. What it does with it is
//! `hidegit_core::ask`'s, and why it goes this way is in ADR-0013.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use hidegit_core::ask::{Answer, Person, Question, Secret, Wanted};

use crate::i18n::Catalogue;
use crate::message::Message;

/// One question on screen.
#[derive(Debug, Clone)]
pub struct Asking {
    pub id: u64,
    /// The operation that somebody started and that waits for this, in the words of
    /// its banner.
    pub operation: String,
    pub question: Question,
    reply: Sender<Answer>,
}

impl Asking {
    /// The question, and where its answer arrives.
    pub fn new(id: u64, operation: String, question: Question) -> (Self, Receiver<Answer>) {
        let (reply, answered) = channel();
        let asking = Self {
            id,
            operation,
            question,
            reply,
        };
        (asking, answered)
    }

    /// Lets the operation go on, or ends it with [`Answer::Cancelled`].
    pub fn reply(&self, answer: Answer) {
        // It can have ended by itself in the meantime.
        let _ = self.reply.send(answer);
    }

    /// What hideGit says about it, over what Git or `ssh` say.
    pub fn explained<'a>(&self, text: &'a Catalogue) -> &'a str {
        text.get(match self.question.wanted {
            Wanted::UserName => "ask.user-name",
            Wanted::Password => "ask.password",
            Wanted::Passphrase => "ask.passphrase",
            Wanted::Trust { .. } => "ask.trust",
            Wanted::Other => "ask.other",
        })
    }

    /// What the field is called.
    pub fn label<'a>(&self, text: &'a Catalogue) -> &'a str {
        text.get(match self.question.wanted {
            Wanted::UserName => "ask.label.user-name",
            Wanted::Password => "ask.label.password",
            Wanted::Passphrase => "ask.label.passphrase",
            Wanted::Trust { .. } => "ask.label.fingerprint",
            Wanted::Other => "ask.label.answer",
        })
    }
}

/// Whoever sits in front of the window.
pub(crate) struct AtTheWindow {
    pub(crate) window: UnboundedSender<Message>,
    pub(crate) operation: String,
}

/// How long a question can stay after nobody waits for it any more.
const LOOK: Duration = Duration::from_millis(50);

impl Person for AtTheWindow {
    fn ask(&self, question: &Question, waited_for: &dyn Fn() -> bool) -> Answer {
        static NEXT: AtomicU64 = AtomicU64::new(1);

        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (asking, answered) = Asking::new(id, self.operation.clone(), question.clone());
        let asked = Message::Asked(Box::new(asking));
        if self.window.unbounded_send(asked).is_err() {
            return Answer::TooLate;
        }
        loop {
            match answered.recv_timeout(LOOK) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) if waited_for() => {}
                // The window is gone, or nobody wants to know.
                Err(_) => {
                    let _ = self.window.unbounded_send(Message::AskedTooLong(id));
                    return Answer::TooLate;
                }
            }
        }
    }
}

/// The answer to whether a server is to be trusted.
pub(crate) fn yes() -> Secret {
    Secret::new("yes")
}
