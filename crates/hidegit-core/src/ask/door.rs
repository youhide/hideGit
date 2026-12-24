//! The way between the askpass that `git` and `ssh` start and the hideGit that has
//! started them: what is said on it, the same on every system. How the two reach each
//! other is not the same, and is in `socket.rs` and `pipe.rs`.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use zeroize::Zeroizing;

use super::{Answer, Conversation};
use crate::ops::CancelToken;

#[cfg(unix)]
#[path = "socket.rs"]
mod way;
#[cfg(windows)]
#[path = "pipe.rs"]
mod way;

const AT: &str = "HIDEGIT_ASK_AT";
const FROM: &str = "HIDEGIT_ASK_FROM";
const WITH: &str = "HIDEGIT_ASK_WITH";

/// Longer than any question, and short enough for whoever sends rubbish.
const MOST: u64 = 16 * 1024;
/// How long whoever is there may take to say what it wants.
const SOON: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(20);

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Names the program that Git and `ssh` start to ask, which calls [`answer_git`]. Until
/// then nobody is asked anything.
///
/// Also takes away what a hideGit that was killed in the middle of a question left.
pub fn through(program: PathBuf) {
    if PROGRAM.set(program).is_ok() {
        way::sweep();
    }
}

/// Where the questions of one command arrive.
pub(crate) struct Door {
    listener: way::Listener,
    /// What hideGit says first, so that the askpass knows whom it has reached.
    greeting: Zeroizing<String>,
    /// What the askpass says then.
    secret: Zeroizing<String>,
    closed: AtomicBool,
}

impl Door {
    pub(crate) fn open() -> std::io::Result<Self> {
        Ok(Self {
            greeting: random(32)?,
            secret: random(32)?,
            listener: way::Listener::open()?,
            closed: AtomicBool::new(false),
        })
    }

    /// What the command needs in its environment.
    pub(crate) fn environment(&self) -> Option<[(&'static str, OsString); 4]> {
        let program = PROGRAM.get()?;
        Some([
            ("SSH_ASKPASS", program.into()),
            (AT, self.listener.at()),
            (FROM, self.greeting.as_str().into()),
            (WITH, self.secret.as_str().into()),
        ])
    }

    /// Answers until [`Self::close`].
    pub(crate) fn serve(&self, conversation: &Conversation, cancel: &CancelToken) {
        while !self.closed.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok(caller) => {
                    if let Err(error) = self.hear(caller, conversation, cancel) {
                        tracing::warn!(%error, "a question was not answered");
                    }
                }
                Err(_) => std::thread::sleep(LOOK),
            }
        }
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    fn hear(
        &self,
        mut caller: way::Caller,
        conversation: &Conversation,
        cancel: &CancelToken,
    ) -> std::io::Result<()> {
        let greeting = Zeroizing::new(format!("{}\n", self.greeting.as_str()));
        caller.write_all(greeting.as_bytes())?;

        let mut from = BufReader::new((&mut caller).take(MOST));
        let mut line = Zeroizing::new(String::new());
        from.read_line(&mut line)?;
        if !is_same(line.trim_end().as_bytes(), self.secret.as_bytes()) {
            return Err(std::io::Error::other("whoever asked is not from here"));
        }
        line.clear();
        from.read_line(&mut line)?;
        let (process, length) = line.trim_end().split_once(' ').unwrap_or_default();
        let bad = |_| std::io::Error::other("the question makes no sense");
        let process = process.parse().map_err(bad)?;
        let length = length.parse::<usize>().map_err(bad)?;
        let mut prompt = vec![0; length.min(MOST as usize)];
        from.read_exact(&mut prompt)?;

        let waited_for =
            || caller.is_there() && !cancel.is_cancelled() && !self.closed.load(Ordering::Relaxed);
        let prompt = String::from_utf8_lossy(&prompt);
        match conversation.answer(&prompt, process, &waited_for) {
            Answer::Given(secret) => {
                caller.write_all(b"+")?;
                caller.write_all(secret.expose().as_bytes())
            }
            Answer::Cancelled => {
                cancel.cancel();
                Ok(())
            }
            Answer::TooLate => Ok(()),
        }
    }
}

/// `bytes` random ones, as hexadecimal digits.
fn random(bytes: usize) -> std::io::Result<Zeroizing<String>> {
    let mut raw = Zeroizing::new(vec![0; bytes]);
    getrandom::fill(&mut raw).map_err(|error| std::io::Error::other(error.to_string()))?;
    let digits = raw.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Zeroizing::new(digits))
}

/// Takes as long for a secret that is nearly right as for one that is all wrong.
fn is_same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |odd, (a, b)| odd | (a ^ b)) == 0
}

/// Does the work of an askpass program, if this process was started as one. To be called
/// before anything else. If there is something, the process has to end: `true` if it
/// printed an answer, `false` for a failure.
pub fn answer_git() -> Option<bool> {
    let at = std::env::var_os(AT)?;
    let greeting = std::env::var(FROM).ok()?;
    let secret = Zeroizing::new(std::env::var(WITH).ok()?);
    let mut arguments = std::env::args_os().skip(1);
    let prompt = arguments.next()?;
    if arguments.next().is_some() {
        return None;
    }
    // `ssh` says something this way too, and wants no answer.
    if std::env::var_os("SSH_ASKPASS_PROMPT").is_some_and(|kind| kind == "none") {
        return Some(true);
    }
    // Says nothing about what went wrong: what is printed is read as the answer.
    let answer = carry(&at, &greeting, &secret, &prompt.to_string_lossy());
    Some(matches!(answer, Ok(Some(answer)) if print(&answer).is_ok()))
}

/// Takes the question there and the answer back.
fn carry(
    at: &OsStr,
    greeting: &str,
    secret: &str,
    prompt: &str,
) -> std::io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut stream = way::connect(at)?;
    let mut said = Zeroizing::new(vec![0; greeting.len() + 1]);
    stream.read_exact(&mut said)?;
    if said.pop() != Some(b'\n') || !is_same(&said, greeting.as_bytes()) {
        return Err(std::io::Error::other("whoever answers is not hideGit"));
    }
    let head = Zeroizing::new(format!("{secret}\n{} {}\n", way::asker(), prompt.len()));
    stream.write_all(head.as_bytes())?;
    stream.write_all(prompt.as_bytes())?;
    // Room for any answer, so that no copy is left behind by growing.
    let mut answer = Zeroizing::new(Vec::with_capacity(MOST as usize));
    stream.take(MOST).read_to_end(&mut answer)?;
    Ok(match answer.split_first() {
        Some((b'+', answer)) => Some(Zeroizing::new(answer.to_vec())),
        _ => None,
    })
}

fn print(answer: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    use std::os::fd::AsFd as _;
    #[cfg(windows)]
    use std::os::windows::io::AsHandle as _;

    let line = Zeroizing::new([answer, b"\n"].concat());
    // Past the buffer of `Stdout`, which is not wiped.
    let out = std::io::stdout();
    #[cfg(unix)]
    let out = out.as_fd().try_clone_to_owned()?;
    #[cfg(windows)]
    let out = out.as_handle().try_clone_to_owned()?;
    std::fs::File::from(out).write_all(&line)
}

#[cfg(test)]
mod tests;
