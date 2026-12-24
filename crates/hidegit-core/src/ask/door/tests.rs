//! Over the real way, whichever the system has.

use std::sync::{Arc, Mutex};

use super::*;
use crate::ask::{Person, Question, Secret};

struct Says(Answer, Arc<Mutex<Vec<String>>>);

impl Person for Says {
    fn ask(&self, question: &Question, _: &dyn Fn() -> bool) -> Answer {
        self.1.lock().unwrap().push(question.said.clone());
        self.0.clone()
    }
}

/// Runs `work` against a door where `answer` is said to everything, and gives back what
/// was asked meanwhile.
fn answering(answer: Answer, cancel: &CancelToken, work: impl FnOnce(&Door)) -> Vec<String> {
    let asked = Arc::default();
    let conversation = Conversation::with(Says(answer, Arc::clone(&asked)));
    let door = Door::open().unwrap();
    std::thread::scope(|scope| {
        /// Also when the work panics, or the scope would wait for ever.
        struct Closing<'a>(&'a Door);
        impl Drop for Closing<'_> {
            fn drop(&mut self) {
                self.0.close();
            }
        }
        scope.spawn(|| door.serve(&conversation, cancel));
        let _closing = Closing(&door);
        work(&door);
    });
    std::mem::take(&mut *asked.lock().unwrap())
}

fn given(text: &str) -> Answer {
    Answer::Given(Secret::new(text))
}

const PROMPT: &str = "Enter passphrase for key '/k\u{e9}y': ";

fn ask(door: &Door, prompt: &str) -> std::io::Result<Option<Zeroizing<Vec<u8>>>> {
    carry(&door.listener.at(), &door.greeting, &door.secret, prompt)
}

/// What comes back to somebody who says `bytes` where the secret is expected.
fn says(door: &Door, bytes: &[u8]) -> Vec<u8> {
    let mut stream = way::connect(&door.listener.at()).unwrap();
    let mut greeting = vec![0; door.greeting.len() + 1];
    stream.read_exact(&mut greeting).unwrap();
    assert_eq!(greeting, format!("{}\n", door.greeting.as_str()).as_bytes());
    // It may hang up in the middle of it, which is as good as an end.
    let _ = stream.write_all(bytes);
    let mut back = Vec::new();
    let _ = stream.read_to_end(&mut back);
    back
}

#[test]
fn a_question_goes_there_and_the_answer_comes_back() {
    let asked = answering(given("p\u{e4}ss w\u{f6}rd"), &CancelToken::new(), |door| {
        for prompt in [PROMPT, "Password for 'https://h': "] {
            let answer = ask(door, prompt).unwrap().unwrap();
            assert_eq!(*answer, "p\u{e4}ss w\u{f6}rd".as_bytes());
        }
    });
    assert_eq!(asked, [PROMPT.trim(), "Password for 'https://h':"]);
}

#[test]
fn an_empty_answer_is_one() {
    answering(given(""), &CancelToken::new(), |door| {
        assert_eq!(*ask(door, PROMPT).unwrap().unwrap(), b"");
    });
}

#[test]
fn questions_at_once_are_all_answered() {
    let asked = answering(given("one"), &CancelToken::new(), |door| {
        std::thread::scope(|scope| {
            let all: Vec<_> = (0..6)
                .map(|at| scope.spawn(move || ask(door, &format!("Code {at}: "))))
                .collect();
            for one in all {
                let answer = one.join().unwrap().unwrap().unwrap();
                assert_eq!(*answer, b"one");
            }
        });
    });
    assert_eq!(asked.len(), 6);
}

#[test]
fn whoever_has_the_wrong_secret_is_told_nothing_and_nobody_is_asked() {
    let asked = answering(given("hunter2"), &CancelToken::new(), |door| {
        let greeting = door.greeting.as_str();
        let wrong = "0".repeat(64);
        for secret in ["", "0", &wrong, greeting, &door.secret[..63]] {
            let answer = carry(&door.listener.at(), greeting, secret, PROMPT);
            assert!(!matches!(answer, Ok(Some(_))), "{secret}");
            assert_eq!(says(door, format!("{secret}\n1 1\nx").as_bytes()), b"");
        }
        // And whoever has it is still heard.
        assert_eq!(*ask(door, PROMPT).unwrap().unwrap(), b"hunter2");
    });
    assert_eq!(asked.len(), 1);
}

#[test]
fn what_is_too_long_is_not_read_to_its_end() {
    let asked = answering(given("hunter2"), &CancelToken::new(), |door| {
        let secret = door.secret.as_str();
        let most = MOST as usize;
        // Without an end to the first line, with one, and with a length that is not so.
        let endless = vec![b'x'; most * 4];
        assert_eq!(says(door, &endless), b"");
        let long = [format!("{secret}\n1 {}\n", most * 4).as_bytes(), &endless].concat();
        assert_eq!(says(door, &long), b"");
        assert_eq!(says(door, format!("{secret}\n1 -1\nx").as_bytes()), b"");
        assert_eq!(*ask(door, PROMPT).unwrap().unwrap(), b"hunter2");
    });
    assert_eq!(asked.len(), 1);
}

#[test]
fn somebody_who_only_pretends_to_be_hidegit_is_told_nothing() {
    // As if another had made the door after hideGit was gone, who cannot know the greeting.
    let door = Door::open().unwrap();
    std::thread::scope(|scope| {
        let asks = scope.spawn(|| carry(&door.listener.at(), &"0".repeat(64), "secret", PROMPT));
        let mut caller = loop {
            match door.listener.accept() {
                Ok(caller) => break caller,
                Err(_) => std::thread::sleep(LOOK),
            }
        };
        let greeting = format!("{}\n", door.greeting.as_str());
        caller.write_all(greeting.as_bytes()).unwrap();
        let mut told = Vec::new();
        let _ = caller.read_to_end(&mut told);
        assert_eq!(told, b"");
        assert!(asks.join().unwrap().is_err());
    });
}

#[test]
fn no_answer_is_none_and_cancels_what_was_started() {
    let cancel = CancelToken::new();
    answering(Answer::Cancelled, &cancel, |door| {
        assert!(ask(door, PROMPT).unwrap().is_none());
    });
    assert!(cancel.is_cancelled());
    let cancel = CancelToken::new();
    answering(Answer::TooLate, &cancel, |door| {
        assert!(ask(door, PROMPT).unwrap().is_none());
    });
    assert!(!cancel.is_cancelled());
}

/// Waits until nobody wants to know any more.
struct Waits;

impl Person for Waits {
    fn ask(&self, _: &Question, waited_for: &dyn Fn() -> bool) -> Answer {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while waited_for() {
            assert!(
                std::time::Instant::now() < end,
                "nobody waits, and it still says so"
            );
            std::thread::sleep(LOOK);
        }
        Answer::TooLate
    }
}

#[test]
fn a_question_ends_with_the_askpass_and_with_the_operation() {
    let conversation = Conversation::with(Waits);
    let cancel = CancelToken::new();
    let door = Door::open().unwrap();
    let head = format!("{}\n1 1\nx", door.secret.as_str());
    std::thread::scope(|scope| {
        // The askpass is killed, or the server hangs up.
        let hears = scope.spawn(|| door.serve(&conversation, &cancel));
        let mut stream = way::connect(&door.listener.at()).unwrap();
        let mut greeting = vec![0; door.greeting.len() + 1];
        stream.read_exact(&mut greeting).unwrap();
        stream.write_all(head.as_bytes()).unwrap();
        std::thread::sleep(LOOK * 5);
        drop(stream);
        // Whoever is next is answered, so the first is not waited for.
        let next = scope.spawn(|| ask(&door, PROMPT));
        std::thread::sleep(LOOK * 10);
        assert!(!next.is_finished());
        // Cancel in the window.
        cancel.cancel();
        assert!(next.join().unwrap().unwrap().is_none());
        door.close();
        hears.join().unwrap();
    });
}

#[test]
fn nothing_is_left_when_the_door_is_gone() {
    let door = Door::open().unwrap();
    let at = door.listener.at();
    drop(door);
    assert!(way::connect(&at).is_err());
}
