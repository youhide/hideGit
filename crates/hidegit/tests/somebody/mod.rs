//! Somebody who answers what `git` and `ssh` ask, through the program that hideGit is.

use std::process::Command;
use std::sync::{Arc, Mutex};

use hidegit_core::ask::{self, Answer, Conversation, Person, Question, Secret};
use hidegit_core::ops::{ProgressSink, ProgressUpdate};

pub type Asked = Arc<Mutex<Vec<Question>>>;

/// Somebody with one answer to everything of a kind, and the operation they started.
pub struct Started(pub Conversation, pub Asked);

struct Somebody<F>(F, Asked);

impl<F: Fn(&Question, &dyn Fn() -> bool) -> Answer + Send + Sync> Person for Somebody<F> {
    fn ask(&self, question: &Question, waited_for: &dyn Fn() -> bool) -> Answer {
        self.1.lock().unwrap().push(question.clone());
        (self.0)(question, waited_for)
    }
}

impl Started {
    pub fn by(
        answers: impl Fn(&Question, &dyn Fn() -> bool) -> Answer + Send + Sync + 'static,
    ) -> Self {
        ask::through(env!("CARGO_BIN_EXE_hidegit").into());
        let asked = Asked::default();
        let somebody = Somebody(answers, Arc::clone(&asked));
        Self(Conversation::with(somebody), asked)
    }

    pub fn asked(&self) -> Vec<Question> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
}

impl ProgressSink for Started {
    fn report(&self, _: ProgressUpdate) {}

    fn conversation(&self) -> Option<&Conversation> {
        Some(&self.0)
    }
}

pub fn given(text: &str) -> Answer {
    Answer::Given(Secret::new(text))
}

/// Whether this has been run already, without the askpass that whoever runs it has set.
/// Some editors set one in their terminal, and it would be the one that asks.
pub fn ran_without_own() -> bool {
    let names = ["SSH_ASKPASS", "GIT_ASKPASS"];
    if names.iter().all(|name| std::env::var_os(name).is_none()) {
        return false;
    }
    let this = std::thread::current();
    let mut again = Command::new(std::env::current_exe().unwrap());
    again.args(["--exact", this.name().unwrap(), "--nocapture"]);
    for name in names {
        again.env_remove(name);
    }
    let out = again.output().unwrap();
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
    true
}
