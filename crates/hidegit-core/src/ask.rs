//! Asking the person what `git` and `ssh` would ask in a terminal.
//!
//! They start the program in `SSH_ASKPASS` for it. That is hideGit's own binary: with
//! [`answer_git`] it hands the question to the hideGit that runs `git`, where a
//! [`Conversation`] puts it to the person. Why it is built like this, and what was
//! rejected, is in `docs/adr/0013-ask-what-git-would-ask.md`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use zeroize::Zeroizing;

use crate::redact::without_passwords;

/// Something that was typed and must not be seen: overwritten when it is dropped, and
/// `***` to whoever prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(typed: impl Into<String>) -> Self {
        Self(Zeroizing::new(typed.into()))
    }

    /// The text itself, named so that every place that reads it can be found.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

/// What is wanted of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    UserName,
    /// Or a token, which many servers want in its place.
    Password,
    /// Of an SSH key.
    Passphrase,
    /// Whether this is the server. The answer is "yes" or none.
    Trust {
        fingerprint: String,
    },
    /// Something hideGit does not know, such as a code from a telephone.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub wanted: Wanted,
    /// What Git or `ssh` said, or a server through them. Plain text: nothing in it
    /// can move the cursor or turn the direction of what is around it.
    pub said: String,
    /// Whether the last answer to this was not accepted.
    pub again: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Given(Secret),
    /// The person wants no more of the whole operation.
    Cancelled,
    /// Nobody waits for it any more.
    TooLate,
}

/// Somebody who can be asked.
pub trait Person: Send + Sync {
    /// Asks, and waits. `waited_for` says whether anybody still wants to know.
    fn ask(&self, question: &Question, waited_for: &dyn Fn() -> bool) -> Answer;
}

/// What is asked and answered while one operation lasts.
pub struct Conversation {
    person: Box<dyn Person>,
    memory: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    /// A pull goes to the server twice, and an update of submodules many times.
    answers: Vec<(String, Secret)>,
    /// Which process has had an answer to which question. The same one asks twice
    /// only if the first was wrong.
    told: Vec<(String, u32)>,
    /// Questions whose last answer was not accepted.
    wrong: Vec<String>,
    /// How often the command has run, and whether it asked anything this time.
    runs: u32,
    asked: bool,
    /// Whether the person wants no more of it.
    refused: bool,
}

/// As often as `ssh` asks.
const MOST_RUNS: u32 = 3;

thread_local! {
    static PRESENT: RefCell<Option<Rc<Conversation>>> = const { RefCell::new(None) };
}

/// Does `work` with somebody there to be asked, on this thread and only until it is
/// done.
///
/// For what makes a commit or a tag, whose key can be locked. That can be any command
/// of a rebase, so it is not handed through every one of them the way that an
/// operation on a remote hands its [`crate::ops::ProgressSink`] through.
pub fn during<T>(conversation: Conversation, work: impl FnOnce() -> T) -> T {
    /// Also when the work panics, or the next on this thread would ask too.
    struct Leaving(Option<Rc<Conversation>>);
    impl Drop for Leaving {
        fn drop(&mut self) {
            PRESENT.set(self.0.take());
        }
    }

    let _leaving = Leaving(PRESENT.replace(Some(Rc::new(conversation))));
    work()
}

/// Whoever is there now.
pub(crate) fn present() -> Option<Rc<Conversation>> {
    PRESENT.with_borrow(Clone::clone)
}

impl std::fmt::Debug for Conversation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Conversation")
    }
}

impl Conversation {
    pub fn with(person: impl Person + 'static) -> Self {
        Self {
            person: Box::new(person),
            memory: Mutex::default(),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether to run a command again whose user name or password was not accepted.
    /// Git asks once and gives up; a terminal would be there to start again in.
    ///
    /// Also when nothing was asked, once: then a helper had a wrong one, which Git
    /// has told it to forget.
    pub(crate) fn may_run_again(&self) -> bool {
        let mut memory = self.memory();
        memory.runs += 1;
        let again = memory.runs < MOST_RUNS && (memory.asked || memory.runs == 1);
        memory.asked = false;
        memory.told.clear();
        let answers = std::mem::take(&mut memory.answers);
        memory.wrong = answers.into_iter().map(|(said, _)| said).collect();
        again
    }

    /// The same for a signature whose passphrase was wrong. Of what was typed only that
    /// can have been it.
    pub(crate) fn may_sign_again(&self) -> bool {
        self.memory().asked && self.may_run_again()
    }

    /// Whether the last question was answered with an end to all of it.
    pub(crate) fn was_refused(&self) -> bool {
        self.memory().refused
    }

    /// The answer to what `process` asks.
    #[cfg_attr(not(unix), allow(dead_code, reason = "nothing listens there"))]
    fn answer(&self, prompt: &str, process: u32, waited_for: &dyn Fn() -> bool) -> Answer {
        let Some(mut question) = read(prompt) else {
            tracing::info!("answered a question with no, without asking");
            return Answer::TooLate;
        };
        // As it came, and not as it is shown: without the user name that is in it, the
        // password of one account would be the answer for another.
        let key = prompt.to_owned();
        {
            let mut memory = self.memory();
            let again = memory.told.contains(&(key.clone(), process));
            let known = memory.answers.iter().find(|(said, _)| *said == key);
            if let (false, Some((_, answer))) = (again, known) {
                let answer = answer.clone();
                memory.told.push((key, process));
                return Answer::Given(answer);
            }
            question.again = again || memory.wrong.contains(&key);
            memory.asked = true;
        }
        let answer = self.person.ask(&question, waited_for);
        self.memory().refused = answer == Answer::Cancelled;
        if let Answer::Given(given) = &answer {
            let mut memory = self.memory();
            memory.answers.retain(|(said, _)| *said != key);
            memory.answers.push((key.clone(), given.clone()));
            memory.told.push((key, process));
        }
        answer
    }
}

/// Makes a question of what Git or `ssh` say. `None` for one that is answered with no.
fn read(prompt: &str) -> Option<Question> {
    let said = plain(prompt);
    let starts = |with: &str| said.starts_with(with);
    let wanted = if said.contains("(yes/no") {
        // A server it knows by another key: that can be one that only pretends.
        let is_known = said.contains("already known for this host");
        if !starts("The authenticity of host ") || is_known {
            return None;
        }
        let fingerprint = said.lines().find_map(|line| {
            // With a colon or without, and with a full stop or without.
            let (_, print) = line.split_once(" key fingerprint is")?;
            let print = print.trim_start_matches(':').trim();
            Some(print.trim_end_matches('.').to_owned())
        })?;
        Wanted::Trust { fingerprint }
    } else if starts("Username for ") {
        Wanted::UserName
    } else if starts("Enter passphrase") {
        Wanted::Passphrase
    } else if starts("Password for ") || said.trim_end().ends_with("'s password:") {
        Wanted::Password
    } else {
        Wanted::Other
    };
    Some(Question {
        wanted,
        said,
        again: false,
    })
}

/// No question is longer than this, and one that is must not fill the window.
const LONGEST: usize = 2_000;

/// `text` with nothing in it but what is seen.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for c in text.replace("\r\n", "\n").trim().chars().take(LONGEST) {
        match c {
            '\n' => out.push(c),
            // Those that have no width, and those that turn the text around, can make
            // it read like something else.
            c if c.is_control()
                || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}') =>
            {
                out.extend(c.escape_unicode());
            }
            c => out.push(c),
        }
    }
    without_passwords(&out).into_owned()
}

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Names the program that Git and `ssh` start to ask, which calls [`answer_git`]. Until
/// then nobody is asked anything.
///
/// Also takes away what a hideGit that was killed in the middle of a question left.
pub fn through(program: PathBuf) {
    let is_first = PROGRAM.set(program).is_ok();
    #[cfg(unix)]
    if is_first {
        // Not waited for: a folder for temporary files can have a great many.
        std::thread::spawn(|| socket::sweep(&socket::parent()));
    }
    #[cfg(not(unix))]
    let _ = is_first;
}

#[cfg(unix)]
mod socket {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::os::unix::fs::DirBuilderExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::ops::CancelToken;

    const AT: &str = "HIDEGIT_ASK_AT";
    const WITH: &str = "HIDEGIT_ASK_WITH";

    /// Longer than any question, and short enough for whoever sends rubbish.
    const MOST: u64 = 16 * 1024;
    const SOON: Duration = Duration::from_secs(5);
    const LOOK: Duration = Duration::from_millis(20);

    const PREFIX: &str = "hidegit-";

    /// Where the folders for questions are made.
    pub(super) fn parent() -> PathBuf {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        runtime
            .filter(|dir| dir.is_absolute() && dir.is_dir())
            .unwrap_or_else(std::env::temp_dir)
    }

    /// Takes away the folders in `parent` that nobody answers in any more.
    ///
    /// They are this user's, because nobody else gets into them. One without a socket
    /// is left: another hideGit may be about to put it there.
    pub(super) fn sweep(parent: &Path) {
        for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let digits = name.to_str().and_then(|name| name.strip_prefix(PREFIX));
            let is_ours = digits.is_some_and(|digits| {
                digits.len() == 16 && digits.bytes().all(|b| b.is_ascii_hexdigit())
            });
            if !is_ours || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let socket = entry.path().join("ask");
            let gone = UnixStream::connect(&socket)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused);
            if gone {
                // Nothing else is ever in it, and if something is, it stays.
                let _ = std::fs::remove_file(&socket);
                let _ = std::fs::remove_dir(entry.path());
            }
        }
    }

    /// Where the questions of one command arrive. The folder goes with it.
    pub(crate) struct Door {
        folder: PathBuf,
        listener: UnixListener,
        secret: Zeroizing<String>,
        closed: AtomicBool,
    }

    impl Door {
        pub(crate) fn open() -> std::io::Result<Self> {
            let name = random(8)?;
            let folder = parent().join(format!("{PREFIX}{}", name.as_str()));
            let secret = random(32)?;
            // Fails if anything is there, so it is this user's and nobody else's.
            std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
            let made = UnixListener::bind(folder.join("ask"))
                .and_then(|listener| listener.set_nonblocking(true).map(|()| listener));
            match made {
                Ok(listener) => Ok(Self {
                    folder,
                    listener,
                    secret,
                    closed: AtomicBool::new(false),
                }),
                Err(error) => {
                    let _ = std::fs::remove_dir_all(&folder);
                    Err(error)
                }
            }
        }

        /// What the command needs in its environment.
        pub(crate) fn environment(&self) -> Option<[(&'static str, std::ffi::OsString); 3]> {
            let program = PROGRAM.get()?;
            Some([
                ("SSH_ASKPASS", program.into()),
                (AT, self.folder.join("ask").into()),
                (WITH, self.secret.as_str().into()),
            ])
        }

        /// Answers until [`Self::close`].
        pub(crate) fn serve(&self, conversation: &Conversation, cancel: &CancelToken) {
            while !self.closed.load(Ordering::Relaxed) {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        if let Err(error) = self.hear(&stream, conversation, cancel) {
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
            stream: &UnixStream,
            conversation: &Conversation,
            cancel: &CancelToken,
        ) -> std::io::Result<()> {
            // On a Mac it is as the listener was.
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(SOON))?;
            stream.set_write_timeout(Some(SOON))?;
            let mut from = BufReader::new(stream.take(MOST));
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

            stream.set_nonblocking(true)?;
            let waited_for = || {
                // It has nothing more to say, so there is only the end to be read.
                let there = !matches!((&*stream).read(&mut [0]), Ok(0));
                there && !cancel.is_cancelled() && !self.closed.load(Ordering::Relaxed)
            };
            let prompt = String::from_utf8_lossy(&prompt);
            let answer = conversation.answer(&prompt, process, &waited_for);
            stream.set_nonblocking(false)?;
            match answer {
                Answer::Given(secret) => {
                    let mut to = stream;
                    to.write_all(b"+")?;
                    to.write_all(secret.expose().as_bytes())
                }
                Answer::Cancelled => {
                    cancel.cancel();
                    Ok(())
                }
                Answer::TooLate => Ok(()),
            }
        }
    }

    impl Drop for Door {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.folder) {
                tracing::warn!(%error, "a folder for questions is left behind");
            }
        }
    }

    /// `bytes` random ones, as hexadecimal digits.
    fn random(bytes: usize) -> std::io::Result<Zeroizing<String>> {
        let mut raw = Zeroizing::new(vec![0; bytes]);
        std::fs::File::open("/dev/urandom")?.read_exact(&mut raw)?;
        let digits = raw.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(Zeroizing::new(digits))
    }

    /// Takes as long for a secret that is nearly right as for one that is all wrong.
    fn is_same(a: &[u8], b: &[u8]) -> bool {
        a.len() == b.len() && a.iter().zip(b).fold(0, |odd, (a, b)| odd | (a ^ b)) == 0
    }

    pub(super) fn answer_git() -> Option<bool> {
        let at = std::env::var_os(AT)?;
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
        Some(carry(Path::new(&at), &secret, &prompt.to_string_lossy()).unwrap_or_default())
    }

    /// Takes the question there and the answer back.
    fn carry(at: &Path, secret: &str, prompt: &str) -> std::io::Result<bool> {
        let mut stream = UnixStream::connect(at)?;
        let asks = std::os::unix::process::parent_id();
        let head = Zeroizing::new(format!("{secret}\n{asks} {}\n", prompt.len()));
        stream.write_all(head.as_bytes())?;
        stream.write_all(prompt.as_bytes())?;
        // Room for any answer, so that no copy is left behind by growing.
        let mut answer = Zeroizing::new(Vec::with_capacity(MOST as usize));
        stream.take(MOST).read_to_end(&mut answer)?;
        let Some((b'+', answer)) = answer.split_first() else {
            return Ok(false);
        };
        let line = Zeroizing::new([answer, b"\n"].concat());
        // Past the buffer of `Stdout`, which is not wiped.
        let out = std::os::fd::AsFd::as_fd(&std::io::stdout()).try_clone_to_owned()?;
        std::fs::File::from(out).write_all(&line)?;
        Ok(true)
    }
}

#[cfg(unix)]
pub(crate) use socket::Door;

/// Does the work of an askpass program, if this process was started as one. To be called
/// before anything else. If there is something, the process has to end: `true` if it
/// printed an answer, `false` for a failure.
pub fn answer_git() -> Option<bool> {
    #[cfg(unix)]
    return socket::answer_git();
    #[cfg(not(unix))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "The authenticity of host 'h (1.2.3.4)' can't be established.\r\n\
                        ED25519 key fingerprint is SHA256:abc/def+123.\r\n";
    const YES: &str = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

    fn wanted(prompt: &str) -> Option<Wanted> {
        read(prompt).map(|question| question.wanted)
    }

    #[test]
    fn each_question_is_known_by_its_words() {
        for (prompt, expected) in [
            ("Username for 'https://h': ", Wanted::UserName),
            ("Password for 'https://ana@h': ", Wanted::Password),
            ("ana@h's password: ", Wanted::Password),
            ("Enter passphrase for key '/k': ", Wanted::Passphrase),
            // To sign with, and it does not say which key.
            ("Enter passphrase: ", Wanted::Passphrase),
            ("(ana@h) Verification code: ", Wanted::Other),
        ] {
            assert_eq!(wanted(prompt), Some(expected), "{prompt}");
        }
        let fingerprint = "SHA256:abc/def+123".to_owned();
        let trust = Wanted::Trust { fingerprint };
        assert_eq!(wanted(&format!("{HOST}{YES}")), Some(trust));
    }

    #[cfg(unix)]
    #[test]
    fn what_a_killed_hidegit_left_is_taken_away_and_nothing_else() {
        use std::os::unix::net::UnixListener;
        let parent = tempfile::tempdir().unwrap();
        let folder = |name: &str| {
            let folder = parent.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            folder
        };
        let killed = folder("hidegit-0123456789abcdef");
        drop(UnixListener::bind(killed.join("ask")).unwrap());
        let alive = folder("hidegit-0123456789abcde0");
        let _answers = UnixListener::bind(alive.join("ask")).unwrap();
        let begun = folder("hidegit-0123456789abcde1");
        let theirs = folder("hidegit-notes");
        drop(UnixListener::bind(theirs.join("ask")).unwrap());

        socket::sweep(parent.path());
        assert!(!killed.exists());
        assert!(alive.join("ask").exists() && begun.exists() && theirs.join("ask").exists());
    }

    #[test]
    fn a_changed_key_is_never_put_to_anybody() {
        for prompt in [
            // A server that is known by a key of another kind.
            format!("{HOST}but keys of different type are already known for this host.\n{YES}"),
            "Accept updated hostkeys? (yes/no): ".to_owned(),
            // Without the fingerprint there is nothing to compare.
            format!("The authenticity of host 'h' can't be established.\n{YES}"),
        ] {
            assert_eq!(wanted(&prompt), None, "{prompt}");
        }
    }

    #[test]
    fn what_is_said_cannot_look_like_something_else() {
        let said = plain("a\u{202e}b\u{1b}[2Jc\u{200b}d\r\ne https://ana:pw@h/r");
        assert_eq!(said, "a\\u{202e}b\\u{1b}[2Jc\\u{200b}d\ne https://***@h/r");
        assert_eq!(plain(&"x".repeat(LONGEST * 2)).len(), LONGEST);
    }

    #[test]
    fn a_secret_does_not_print_itself() {
        let answer = Answer::Given(Secret::new("hunter2"));
        assert_eq!(format!("{answer:?}"), "Given(***)");
    }

    /// Gives one answer after the other, and remembers whether it was asked again.
    struct Script(Mutex<Vec<&'static str>>, std::sync::Arc<Mutex<Vec<bool>>>);

    impl Person for Script {
        fn ask(&self, question: &Question, _: &dyn Fn() -> bool) -> Answer {
            self.1.lock().unwrap().push(question.again);
            Answer::Given(Secret::new(self.0.lock().unwrap().remove(0)))
        }
    }

    #[test]
    fn an_answer_serves_the_whole_operation_and_a_wrong_one_does_not() {
        let asked = std::sync::Arc::default();
        let script = Script(
            Mutex::new(vec!["one", "two", "three"]),
            std::sync::Arc::clone(&asked),
        );
        let conversation = Conversation::with(script);
        let password = "Password for 'https://ana@h': ";
        let ask = |process| match conversation.answer(password, process, &|| true) {
            Answer::Given(secret) => secret.expose().to_owned(),
            other => panic!("{other:?}"),
        };
        // Two processes, one question. Then the second asks again: it was wrong.
        assert_eq!([ask(1), ask(2), ask(2)], ["one", "one", "two"]);
        // And the server said so.
        assert!(conversation.may_run_again());
        assert_eq!(ask(3), "three");
        assert_eq!(*asked.lock().unwrap(), [false, true, true]);
        assert!(conversation.may_run_again());
        assert!(!conversation.may_run_again());
    }

    #[test]
    fn the_password_of_one_account_is_not_given_for_another() {
        let asked = std::sync::Arc::default();
        let script = Script(Mutex::new(vec!["anas", "bobs"]), asked);
        let conversation = Conversation::with(script);
        for (who, theirs) in [("ana", "anas"), ("bob", "bobs"), ("ana", "anas")] {
            let prompt = format!("Password for 'https://{who}@h': ");
            let answer = conversation.answer(&prompt, 1, &|| true);
            let answer = match answer {
                Answer::Given(secret) => secret.expose().to_owned(),
                other => panic!("{other:?}"),
            };
            assert_eq!(answer, theirs);
            // The next is another process.
            conversation.memory().told.clear();
        }
    }
}
