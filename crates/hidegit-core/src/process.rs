//! The one place hideGit invokes the system `git` binary.
//!
//! This is the most security-sensitive boundary in the application, because
//! branch names, paths and remote URLs come from repositories that may have
//! been cloned from anywhere. Every invocation goes through [`GitCommand`],
//! which enforces the invariants in `docs/ARCHITECTURE.md#shelling-out-safely`:
//!
//! - arguments are passed as a vector and **no shell is ever spawned**, so a
//!   `;` or `$(…)` in a branch name is data and never code;
//! - `--` precedes operands, so a ref or path starting with `-` cannot be
//!   absorbed as a flag;
//! - the environment is an allowlist rather than the user's shell wholesale;
//! - `stderr` is surfaced verbatim on failure, because Git's error messages
//!   are good and paraphrasing them destroys information;
//! - every invocation is logged at `debug` with its full argument vector.

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::ask::{Conversation, Door};
use crate::error::{GitError, Version, is_wrong_password};
use crate::ops::{CancelToken, ProgressSink, ProgressUpdate};
use crate::program::Program;
use crate::redact::without_passwords;

/// The oldest `git` hideGit runs against.
///
/// 2.30 is where the porcelain formats hideGit parses are stable and where
/// every platform's packaged Git had caught up.
pub const MINIMUM_GIT_VERSION: Version = Version::new(2, 30, 0);

/// Environment variables passed through to `git`.
///
/// The environment is rebuilt rather than inherited so a stray `GIT_DIR`,
/// `GIT_INDEX_FILE` or alias configuration in the user's shell cannot redirect
/// an invocation somewhere unexpected. Anything a credential helper or an SSH
/// agent genuinely needs is added here deliberately, not by default.
const INHERITED_VARS: &[&str] = &[
    // Locating the binary and the user's own configuration.
    "PATH",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    // Windows needs these to start a process at all.
    "SYSTEMROOT",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "APPDATA",
    "LOCALAPPDATA",
    // Where the `ssh` that Windows has looks for its settings. Without it, it ends and
    // says nothing.
    "PROGRAMDATA",
    // Temporary files.
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CONFIG_HOME",
    // How to reach an SSH server, and with what.
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_SSH_VARIANT",
    // Who asks for a password or a passphrase, and what it needs to be on screen.
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    // Where credential helpers keep what they know: the keyring of the desktop,
    // the store Git Credential Manager was told to use, `pass` and GnuPG.
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "GCM_CREDENTIAL_STORE",
    "PASSWORD_STORE_DIR",
    "GNUPGHOME",
    "KRB5CCNAME",
    // The way out of this network, in the spellings that curl and Git LFS read.
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    // And whose certificates to believe there.
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
];

/// What [`INHERITED_VARS`] hold here.
pub(crate) fn inherited() -> impl Iterator<Item = (OsString, OsString)> {
    INHERITED_VARS
        .iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (OsString::from(name), value)))
}

/// A `git` invocation, built argument by argument.
#[derive(Debug, Clone)]
pub struct GitCommand {
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    /// Whether this command may take `index.lock`.
    ///
    /// Read-adjacent commands set `GIT_OPTIONAL_LOCKS=0` so a background
    /// refresh never contends with something the user started.
    takes_locks: bool,
    may_ask: bool,
    /// Variables set deliberately for this invocation, on top of the
    /// allowlist. Used for the `GIT_*` knobs a specific command needs.
    extra_env: Vec<(OsString, OsString)>,
}

/// The folder that `folder` is in, under the name it was given and under its own. Git goes
/// by the second, which is another one after a link, or where Windows shortens a name.
fn around(folder: &Path) -> Option<OsString> {
    let own = folder.canonicalize().ok().map(|own| {
        // Windows gives it in a form that Git does not know.
        let known = own.to_str().filter(|_| cfg!(windows)).and_then(|own| {
            let share = own.strip_prefix(r"\\?\UNC\").map(|at| format!(r"\\{at}"));
            share.or_else(|| own.strip_prefix(r"\\?\").map(str::to_owned))
        });
        known.map_or(own, PathBuf::from)
    });
    let both = [Some(folder), own.as_deref()].into_iter().flatten();
    let around = both.filter_map(Path::parent);
    std::env::join_paths(around.filter(|at| at.is_absolute())).ok()
}

impl GitCommand {
    /// Starts a command. `subcommand` is a fixed string in hideGit's own
    /// source, never anything derived from repository content.
    pub fn new(subcommand: &'static str) -> Self {
        Self {
            args: vec![OsString::from(subcommand)],
            cwd: None,
            takes_locks: false,
            may_ask: false,
            extra_env: Vec::new(),
        }
    }

    /// Sets one environment variable for this invocation.
    ///
    /// The name is a fixed string in hideGit's own source. This is how a
    /// command asks for a specific `GIT_*` knob without widening the
    /// allowlist for every other invocation.
    pub fn env(mut self, name: &'static str, value: impl AsRef<OsStr>) -> Self {
        self.extra_env
            .push((OsString::from(name), value.as_ref().to_os_string()));
        self
    }

    /// Runs the command in `path`.
    pub fn cwd(mut self, path: impl Into<PathBuf>) -> Self {
        self.cwd = Some(path.into());
        self
    }

    /// Declares that this command writes and therefore needs the index lock.
    pub fn takes_locks(mut self) -> Self {
        self.takes_locks = true;
        self
    }

    /// Marks a local command that can want something from somebody, if there is one:
    /// the passphrase of the key that signs a commit or a tag, or what the server of
    /// Git LFS asks for when files are checked out.
    #[must_use]
    pub fn may_ask(mut self) -> Self {
        self.may_ask = true;
        self
    }

    /// Appends one argument. Passed to `exec` as a single element, so its
    /// contents are never interpreted.
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    /// Appends several arguments.
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    /// Appends `--` followed by operands.
    ///
    /// Everything after `--` is a ref or a path, never a flag, which is what
    /// stops a branch named `--upload-pack=…` from becoming one.
    pub fn operands<I, S>(mut self, operands: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args.push(OsString::from("--"));
        self.args
            .extend(operands.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    /// Appends `--` followed by the names of files, taken literally.
    ///
    /// For every command that takes paths. After `--` a path is no flag, but it
    /// is still a *pattern*: `git restore -- '*'` restores everything, and a
    /// repository can hold a file of that name. Not set for every command,
    /// because hooks inherit it, and one that asks for `'*.rs'` means a pattern.
    pub fn paths<I, S>(self, paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.env("GIT_LITERAL_PATHSPECS", "1").operands(paths)
    }

    /// Reads the names of files from standard input, each ended by a NUL, literally.
    ///
    /// For as many files as somebody has changed: Windows takes 32,767 characters of
    /// arguments and no more. `git clean` cannot do it.
    pub fn paths_on_stdin(self) -> Self {
        self.env("GIT_LITERAL_PATHSPECS", "1")
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
    }

    /// Appends `--end-of-options` followed by revisions.
    ///
    /// The counterpart to [`GitCommand::operands`] for commands that take
    /// revisions and no paths. `--` cannot be used there: to `git rev-parse` and
    /// `git rev-list` it means *paths follow*. `--end-of-options` stops flag
    /// parsing without claiming what comes next is a path, which is the
    /// guarantee actually wanted: a revision that begins with a dash stays a
    /// revision and never becomes a flag.
    ///
    /// **Not for every command that takes revisions.** `git rev-parse --verify`
    /// and `git rev-list` accept it on 2.30, the oldest git hideGit runs on.
    /// `git reset` still refused it in 2.43, so it is given a full object id
    /// instead, which needs no marker. Run a command on an old git before adding
    /// it here.
    pub fn revisions<I, S>(mut self, revisions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args.push(OsString::from("--end-of-options"));
        self.args
            .extend(revisions.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    /// The argument vector for logs and error reports: lossily stringified, and
    /// without the passwords that a URL can have in it.
    pub fn argv(&self) -> Vec<String> {
        self.args
            .iter()
            .map(|a| without_passwords(&a.to_string_lossy()).into_owned())
            .collect()
    }

    /// The environment this command runs with, as `(name, value)` pairs.
    fn environment(&self, program: &Program) -> Vec<(OsString, OsString)> {
        let mut env: Vec<_> = inherited().collect();
        env.extend(program.environment(std::env::var_os("PATH").as_deref()));

        // A subprocess blocking on a hidden prompt is an app that appears to
        // hang, so prompting is off and a missing credential is an error.
        env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
        // `ssh` does not go by that. It asks in the terminal hideGit was started
        // from, where nobody looks, unless it is told to leave that to a program:
        // the one in `SSH_ASKPASS`, or none, and then it gives up. OpenSSH before
        // 8.4 does not know this, and Cancel is the way out there.
        env.push(("SSH_ASKPASS_REQUIRE".into(), "force".into()));
        // Git's output must not shift under the user's locale.
        env.push(("LC_ALL".into(), "C".into()));
        env.push(("LANG".into(), "C".into()));
        if !self.takes_locks {
            env.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
        }
        // A command is for the repository in that folder, and not for one around it.
        if let Some(around) = self.cwd.as_deref().and_then(around) {
            env.push(("GIT_CEILING_DIRECTORIES".into(), around));
        }

        env.extend(self.extra_env.iter().cloned());

        env
    }

    /// Runs the command to completion.
    ///
    /// Returns [`GitError::Command`] with Git's own stderr on a non-zero exit,
    /// and [`GitError::GitNotFound`] when there is no `git` on `PATH`.
    pub fn run(&self) -> Result<GitOutput, GitError> {
        self.run_with_stdin(None)
    }

    /// Runs the command, feeding `input` to its standard input.
    ///
    /// How content reaches Git without ever touching a shell or a temporary
    /// file: patches go to `git apply --cached` this way, which is what makes
    /// hunk- and line-level staging one code path.
    pub fn run_with_stdin(&self, input: Option<&[u8]>) -> Result<GitOutput, GitError> {
        let present = self.may_ask.then(crate::ask::present).flatten();
        let Some(conversation) = present else {
            return self.run_to_the_end(input, Vec::new());
        };
        // It is not stopped half way through a write. Without its answer it ends by
        // itself, and what it says then is not what went wrong.
        let cancel = CancelToken::new();
        let outcome = with_a_way_to_ask(&conversation, &cancel, |asks| {
            self.run_to_the_end(input, asks)
        });
        match outcome {
            Err(_) if conversation.was_refused() => Err(self.cancelled()),
            outcome => outcome,
        }
    }

    fn run_to_the_end(
        &self,
        input: Option<&[u8]>,
        asks: Vec<(OsString, OsString)>,
    ) -> Result<GitOutput, GitError> {
        use std::io::Write as _;

        let argv = self.argv();
        tracing::debug!(argv = ?argv, cwd = ?self.cwd, "running git");

        let program = Program::chosen();
        let mut command = Command::new(&program.path);
        command
            .args(&self.args)
            .env_clear()
            .envs(self.environment(&program))
            .envs(asks)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        without_a_terminal(&mut command);

        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(GitError::GitNotFound);
            }
            Err(e) => return Err(GitError::Io(e)),
        };

        if let Some(input) = input {
            // Dropping the handle closes the pipe, which is what tells Git the
            // input is complete. Without it, a command that reads to EOF hangs.
            let mut stdin = child.stdin.take().expect("stdin was piped");
            match stdin.write_all(input) {
                // Git refused without reading it all, and what it says about that
                // is the answer.
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
                written => written?,
            }
            drop(stdin);
        }

        let output = child.wait_with_output()?;
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        if !output.status.success() {
            return Err(GitError::Command {
                argv,
                status: output.status.code(),
                stderr: reason(stderr, &output.stdout),
            });
        }

        Ok(GitOutput {
            stdout: output.stdout,
            stderr,
        })
    }
}

/// How long to wait for more stderr before checking the cancel flag again.
///
/// Short enough that Cancel feels immediate, long enough that a quiet fetch does
/// not spin a core. The read itself is what blocks, so this is only the ceiling
/// on how stale the cancellation check can be.
const CANCEL_POLL: Duration = Duration::from_millis(50);

impl GitCommand {
    /// Runs a long command, reporting progress and honouring cancellation.
    ///
    /// The difference from [`GitCommand::run`] is that stderr is read
    /// *incrementally* instead of at the end. Git writes `--progress` output
    /// there and rewrites each line in place with a bare carriage return, so a
    /// reader that waits for a newline sees nothing until the operation is over —
    /// which is exactly the report the user wanted while it was running.
    ///
    /// Everything is still accumulated verbatim, so a failure carries Git's own
    /// words the way `run` does. Cancellation kills the child and then checks for
    /// a leftover `index.lock`, which is **reported, never deleted**: whatever
    /// holds it may still be working.
    ///
    /// Where there is somebody to ask, what Git and `ssh` want to know is asked, and
    /// the command runs again when a password was wrong. See [`crate::ask`].
    pub fn run_streaming(
        &self,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<GitOutput, GitError> {
        let Some(conversation) = progress.conversation() else {
            return self.run_once(progress, cancel, Vec::new());
        };
        loop {
            let outcome = self.run_asking(conversation, progress, cancel);
            let refused = matches!(&outcome, Err(error) if is_wrong_password(error));
            if !refused || !conversation.may_run_again() {
                return outcome;
            }
        }
    }

    fn run_asking(
        &self,
        conversation: &Conversation,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> Result<GitOutput, GitError> {
        with_a_way_to_ask(conversation, cancel, |asks| {
            self.run_once(progress, cancel, asks)
        })
    }

    fn run_once(
        &self,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
        asks: Vec<(OsString, OsString)>,
    ) -> Result<GitOutput, GitError> {
        // Checked before spawning as well as during: a click on Cancel while the
        // task was still queued should not start a network operation at all.
        if cancel.is_cancelled() {
            return Err(self.cancelled());
        }

        let argv = self.argv();
        tracing::debug!(argv = ?argv, cwd = ?self.cwd, "running git with progress");

        let program = Program::chosen();
        let mut command = Command::new(&program.path);
        command
            .args(&self.args)
            .env_clear()
            .envs(self.environment(&program))
            .envs(asks)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        without_a_terminal(&mut command);

        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }

        // `git` starts others for the connection, and they are stopped with it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(GitError::GitNotFound);
            }
            Err(e) => return Err(GitError::Io(e)),
        };

        // stdout is drained on its own thread. A command whose output fills the
        // pipe buffer while this thread reads stderr would deadlock otherwise,
        // and `git push --porcelain` produces enough to matter.
        let mut stdout_pipe = child.stdout.take().expect("stdout was piped");
        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            buf
        });

        // stderr is read on its own thread too, and chunks arrive over a channel.
        // Reading the pipe directly would block, and a fetch that stalls on the
        // network produces no output at all — so a Cancel during the stall, which
        // is exactly when a user reaches for it, would do nothing until the
        // network gave up. `recv_timeout` bounds the wait instead.
        let mut stderr_pipe = child.stderr.take().expect("stderr was piped");
        let (chunks, incoming) = std::sync::mpsc::channel::<Vec<u8>>();
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match stderr_pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if chunks.send(buf[..n].to_vec()).is_err() {
                            // The main thread gave up on us — it cancelled.
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        let mut stderr = String::new();
        let mut pending = String::new();

        loop {
            if cancel.is_cancelled() {
                stop(&mut child, &incoming);
                // The threads that read are not waited for. They end with the pipes,
                // and those are open for as long as anybody down the line holds them.
                return Err(self.cancelled());
            }

            match incoming.recv_timeout(CANCEL_POLL) {
                Ok(chunk) => {
                    let chunk = String::from_utf8_lossy(&chunk);
                    stderr.push_str(&chunk);
                    pending.push_str(&chunk);
                    report_complete_lines(&mut pending, progress);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                // The sender is gone, so stderr is at end of file.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        // Whatever is left has no separator after it, which is how the final
        // `100% (n/n), done.` of a phase usually arrives.
        report_line(&pending, progress);
        let _ = stderr_reader.join();

        let status = child.wait()?;
        let stdout = stdout_reader
            .join()
            .unwrap_or_else(|_| panic!("the stdout reader thread panicked"));

        if !status.success() {
            // A killed child looks like a failure. Reporting it as one would
            // put a wall of stderr in front of a user who pressed Cancel.
            if cancel.is_cancelled() {
                return Err(self.cancelled());
            }
            return Err(GitError::Command {
                argv,
                status: status.code(),
                stderr: reason(without_progress(&stderr), &stdout),
            });
        }

        Ok(GitOutput { stdout, stderr })
    }

    /// The cancellation error, naming a lock the killed process left behind.
    fn cancelled(&self) -> GitError {
        // The lock lives in the git directory, and what this command was given
        // is a worktree — so it is discovered from there rather than assumed.
        let stale_lock = self
            .cwd
            .as_deref()
            .and_then(git_dir_of)
            .as_deref()
            .and_then(index_lock);

        GitError::Cancelled { stale_lock }
    }
}

/// Runs `work` with what `git` needs in its environment to ask, and answers meanwhile.
fn with_a_way_to_ask<T>(
    conversation: &Conversation,
    cancel: &CancelToken,
    work: impl FnOnce(Vec<(OsString, OsString)>) -> T,
) -> T {
    /// Also when the command panics, or the scope would wait for ever.
    struct Closing<'a>(&'a Door);
    impl Drop for Closing<'_> {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    // Somebody who has one of their own keeps it.
    let has_own = std::env::var_os("SSH_ASKPASS").is_some();
    let door = (!has_own).then(Door::open).transpose();
    let door = door.unwrap_or_else(|error| {
        tracing::warn!(%error, "nobody can be asked for a password");
        None
    });
    let door = door.as_ref();
    let Some((door, asks)) = door.and_then(|door| Some((door, door.environment()?))) else {
        return work(Vec::new());
    };
    let asks = asks.map(|(name, value)| (name.into(), value));
    std::thread::scope(|scope| {
        scope.spawn(|| door.serve(conversation, cancel));
        let _closing = Closing(door);
        work(asks.into())
    })
}

/// How long `git` has to clean up after itself.
const TIME_TO_CLEAN_UP: Duration = Duration::from_secs(3);

/// Stops `git` and everything it started: the program behind the connection, the
/// one that unpacks. They hold its pipes, and one that waits for a server that says
/// nothing does not notice that `git` is gone.
///
/// Asked first and killed after a while. Asked, `git` takes away its locks, the
/// packs it was writing and the folder of a clone.
fn stop(child: &mut Child, output: &std::sync::mpsc::Receiver<Vec<u8>>) {
    signal_all(child, false);
    let end = Instant::now() + TIME_TO_CLEAN_UP;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match output.recv_timeout(left) {
            Ok(_) => {}
            // Every one of them has let go of the pipe.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            // Somebody is there still, so the group is, and is this one.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                signal_all(child, true);
                break;
            }
        }
    }
    // Without its pipe it is as good as gone.
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn signal_all(child: &Child, at_once: bool) {
    use rustix::process::{Pid, Signal, kill_process_group};

    let signal = if at_once { Signal::KILL } else { Signal::TERM };
    // It leads a group of its own, by its own number.
    if let Err(error) = kill_process_group(Pid::from_child(child), signal) {
        tracing::debug!(%error, "nothing left to stop");
    }
}

/// There is no asking on Windows: a program without a window has nothing to be
/// asked through. So the first time already takes them all.
#[cfg(not(unix))]
fn signal_all(child: &Child, _at_once: bool) {
    let stopped = without_a_terminal(&mut Command::new("taskkill"))
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(error) = stopped {
        tracing::warn!(%error, "could not stop what git had started");
    }
}

/// For a program that writes to a terminal and is not to have one. On Windows hideGit has
/// none that it could share, so the system would open one, on top of everything, for as
/// long as the program runs. What the program starts has none either.
pub fn without_a_terminal(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
    }
    command
}

/// What is left of Git's stderr when it stops counting. Every step of every
/// percentage is in it, and the reason comes after all of them.
fn without_progress(stderr: &str) -> String {
    let counts = |line: &str| {
        let line = line.trim_start_matches("remote: ");
        ProgressUpdate::parse(line).is_some()
            // These go with it, and have no steps.
            || line.starts_with("Enumerating objects: ")
            || line.starts_with("Delta compression using ")
            || (line.starts_with("Total ") && line.contains("pack-reused"))
    };
    let mut kept = String::new();
    // `ssh` ends its lines in both.
    for line in stderr.replace("\r\n", "\n").split(['\r', '\n']) {
        // What the server says is filled up with spaces, to cover what was there.
        let line = line.trim_end();
        if !counts(line) && !(line.is_empty() && kept.is_empty()) {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept.truncate(kept.trim_end().len());
    kept
}

/// What Git said about a failure. Some of it goes to stdout, "nothing to commit"
/// for one, and then stderr is empty.
fn reason(stderr: String, stdout: &[u8]) -> String {
    let said = if stderr.trim().is_empty() {
        String::from_utf8_lossy(stdout).into_owned()
    } else {
        stderr
    };
    // Git leaves them out itself. A hook, a helper or an older one may not.
    without_passwords(&said).into_owned()
}

/// Reports every progress line that is terminated, leaving any partial tail.
///
/// Git separates progress updates with a bare carriage return so each rewrites
/// the last, and ends a phase with a newline. Both count as terminators, which is
/// the whole reason a line-based reader is not enough here.
fn report_complete_lines(pending: &mut String, progress: &dyn ProgressSink) {
    while let Some(end) = pending.find(['\r', '\n']) {
        let line: String = pending.drain(..=end).collect();
        report_line(&line, progress);
    }
}

fn report_line(line: &str, progress: &dyn ProgressSink) {
    if let Some(update) = ProgressUpdate::parse(line) {
        progress.report(update);
    }
}

/// Finds the git directory for a worktree, for locating `index.lock`.
///
/// A plain `.git` join covers the ordinary case; a `.git` *file* means a worktree
/// or a submodule, where the real directory is named inside it.
fn git_dir_of(workdir: &Path) -> Option<PathBuf> {
    let dot_git = workdir.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let contents = std::fs::read_to_string(&dot_git).ok()?;
        let path = contents.strip_prefix("gitdir:")?.trim();
        return Some(workdir.join(path));
    }
    // A bare repository is its own git directory.
    workdir
        .join("HEAD")
        .is_file()
        .then(|| workdir.to_path_buf())
}

/// What a successful invocation produced.
#[derive(Debug, Clone)]
pub struct GitOutput {
    pub stdout: Vec<u8>,
    /// Git writes warnings and progress here even on success.
    pub stderr: String,
}

impl GitOutput {
    /// `stdout` as text, with trailing whitespace removed.
    pub fn trimmed_stdout(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim_end().to_owned()
    }
}

/// Pulls a version out of `git --version` output.
///
/// Distributions decorate the line freely — `git version 2.39.5 (Apple
/// Git-154)`, `git version 2.45.1.windows.1` — so this takes the first three
/// dot-separated numbers and ignores everything after them.
pub(crate) fn parse_version(line: &str) -> Option<Version> {
    let rest = line.strip_prefix("git version ")?;
    let mut parts = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u32>().ok());

    Some(Version {
        major: parts.next()??,
        minor: parts.next()??,
        // A two-component version is legal: `git version 2.30`.
        patch: parts.next().flatten().unwrap_or(0),
    })
}

/// Whether `git lfs` answers at all.
///
/// The question is only ever "is the tool there", never which version, because
/// hideGit does not drive it — Git does, through the clean and smudge filters a
/// repository's own `.gitattributes` configures. What this changes is what
/// hideGit can *tell* the user: an LFS repository opened without the tool
/// checks out pointer files everywhere, which looks like corruption and is not.
///
/// Deliberately not parsed. `git lfs version` prints `git-lfs/3.4.1 (GitHub;
/// …)` rather than anything resembling `git --version`, and hideGit has no
/// minimum to enforce, so reading a number out of it would be inventing a
/// requirement to go with it.
pub fn lfs_available() -> bool {
    GitCommand::new("lfs").arg("version").run().is_ok()
}

/// Whether a stale `index.lock` is sitting in `git_dir`.
///
/// Cancelling an operation kills the child process, and a killed `git` may
/// leave its lock behind. hideGit reports that rather than deleting it: the
/// lock may equally belong to a process that is still running.
pub fn index_lock(git_dir: &Path) -> Option<PathBuf> {
    let lock = git_dir.join("index.lock");
    lock.exists().then_some(lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::NoProgress;

    #[test]
    fn arguments_are_never_concatenated_into_a_shell_string() {
        // A branch name that would be catastrophic if a shell ever saw it.
        let hostile = "main; rm -rf ~ #$(whoami)`id`";
        let cmd = GitCommand::new("log").arg("--oneline").operands([hostile]);

        assert_eq!(
            cmd.argv(),
            vec!["log", "--oneline", "--", hostile],
            "the hostile name must survive as exactly one argument"
        );
    }

    #[test]
    fn operands_are_separated_from_flags_by_a_double_dash() {
        // A ref that looks like a flag must land after `--`.
        let cmd = GitCommand::new("log").operands(["--upload-pack=evil"]);
        let argv = cmd.argv();

        let dash = argv.iter().position(|a| a == "--").expect("`--` present");
        assert!(
            argv[dash + 1..].contains(&"--upload-pack=evil".to_owned()),
            "the flag-shaped operand must sit after `--`"
        );
    }

    #[test]
    fn prompting_and_locale_are_pinned_on_every_invocation() {
        let env = GitCommand::new("status").environment(&Program::chosen());
        let get = |k: &str| {
            env.iter()
                .find(|(name, _)| name == k)
                .map(|(_, v)| v.to_string_lossy().into_owned())
        };

        assert_eq!(get("GIT_TERMINAL_PROMPT").as_deref(), Some("0"));
        assert_eq!(get("LC_ALL").as_deref(), Some("C"));
    }

    #[test]
    fn read_adjacent_commands_do_not_contend_for_the_index_lock() {
        let reading = GitCommand::new("status").environment(&Program::chosen());
        assert!(
            reading
                .iter()
                .any(|(k, v)| k == "GIT_OPTIONAL_LOCKS" && v == "0")
        );

        let writing = GitCommand::new("commit")
            .takes_locks()
            .environment(&Program::chosen());
        assert!(
            !writing.iter().any(|(k, _)| k == "GIT_OPTIONAL_LOCKS"),
            "a command that legitimately writes must be allowed to lock"
        );
    }

    #[test]
    fn the_environment_is_an_allowlist_not_an_inheritance() {
        // Cargo sets this in every test process, and it is not on the
        // allowlist — so if it reaches the child, the environment is being
        // inherited wholesale.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());

        let env = GitCommand::new("status").environment(&Program::chosen());
        assert!(
            !env.iter().any(|(k, _)| k == "CARGO_MANIFEST_DIR"),
            "variables from the surrounding process must not reach git"
        );
        assert!(
            env.iter().any(|(k, _)| k == "PATH"),
            "PATH is on the allowlist because git has to be findable"
        );
    }

    #[test]
    fn version_parsing_survives_vendor_decoration() {
        assert_eq!(
            parse_version("git version 2.39.5 (Apple Git-154)"),
            Some(Version::new(2, 39, 5))
        );
        assert_eq!(
            parse_version("git version 2.45.1.windows.1"),
            Some(Version::new(2, 45, 1))
        );
        assert_eq!(
            parse_version("git version 2.30"),
            Some(Version::new(2, 30, 0))
        );
        assert_eq!(parse_version("not git output"), None);
    }

    #[test]
    fn versions_order_by_component_not_lexically() {
        assert!(Version::new(2, 9, 0) < Version::new(2, 30, 0));
        assert!(Version::new(2, 30, 0) >= MINIMUM_GIT_VERSION);
    }

    #[test]
    fn a_streamed_command_that_reports_nothing_still_returns_its_output() {
        // `rev-parse --git-dir` writes no progress at all. The streaming path
        // must not need any in order to complete.
        let output = GitCommand::new("--version")
            .run_streaming(&NoProgress, &CancelToken::new())
            .expect("git --version succeeds");

        assert!(output.trimmed_stdout().starts_with("git version"));
    }

    #[test]
    fn a_streamed_command_cancelled_before_it_runs_is_never_spawned() {
        let cancel = CancelToken::new();
        cancel.cancel();

        // A subcommand that does not exist: if this were spawned, the error
        // would be `Command`, not `Cancelled`.
        let error = GitCommand::new("definitely-not-a-git-subcommand")
            .run_streaming(&NoProgress, &cancel)
            .expect_err("a cancelled command does not run");

        assert!(matches!(error, GitError::Cancelled { stale_lock: None }));
    }

    #[test]
    fn a_streamed_failure_carries_gits_own_stderr_like_an_ordinary_one() {
        let error = GitCommand::new("cat-file")
            .arg("-p")
            .arg("0000000000000000000000000000000000000000")
            .cwd(std::env::temp_dir())
            .run_streaming(&NoProgress, &CancelToken::new())
            .expect_err("bogus object must fail");

        match error {
            GitError::Command { argv, stderr, .. } => {
                assert_eq!(argv[0], "cat-file");
                assert!(!stderr.is_empty(), "git's message must be preserved");
            }
            other => panic!("expected a Command error, got {other:?}"),
        }
    }

    #[test]
    fn progress_lines_separated_by_carriage_returns_are_each_reported() {
        // The reason a line reader is not enough: git rewrites its progress line
        // in place with a bare CR, so a reader waiting for a newline would see
        // nothing until the operation was already over.
        struct Collect(std::sync::Mutex<Vec<(String, u64)>>);
        impl ProgressSink for Collect {
            fn report(&self, update: ProgressUpdate) {
                self.0.lock().unwrap().push((update.phase, update.done));
            }
        }

        let sink = Collect(std::sync::Mutex::new(Vec::new()));
        let mut pending = String::from(
            "Counting objects:  33% (1/3)\rCounting objects:  66% (2/3)\r\
             Counting objects: 100% (3/3), done.\nReceiving objects:  50% (1/2)\r",
        );
        report_complete_lines(&mut pending, &sink);

        assert_eq!(
            sink.0.into_inner().unwrap(),
            vec![
                ("Counting objects".to_owned(), 1),
                ("Counting objects".to_owned(), 2),
                ("Counting objects".to_owned(), 3),
                ("Receiving objects".to_owned(), 1),
            ]
        );
        assert!(pending.is_empty(), "every line here was terminated");
    }

    #[test]
    fn a_partial_progress_line_waits_for_its_terminator() {
        struct Count(std::sync::atomic::AtomicUsize);
        impl ProgressSink for Count {
            fn report(&self, _update: ProgressUpdate) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }

        let sink = Count(std::sync::atomic::AtomicUsize::new(0));
        // A chunk boundary can fall anywhere, including mid-number. Reporting
        // `(4/` as progress would show a nonsense count.
        let mut pending = String::from("Receiving objects:  40% (4/");
        report_complete_lines(&mut pending, &sink);

        assert_eq!(sink.0.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(
            pending, "Receiving objects:  40% (4/",
            "kept for the next read"
        );
    }

    #[test]
    fn the_git_directory_is_found_for_a_worktree_and_for_a_bare_repository() {
        let repo = tempfile::tempdir().expect("a temporary directory");
        GitCommand::new("init")
            .args(["-b", "main"])
            .operands([repo.path()])
            .takes_locks()
            .run()
            .expect("git init");
        assert_eq!(
            git_dir_of(repo.path()),
            Some(repo.path().join(".git")),
            "an ordinary worktree keeps its git directory beside it"
        );

        let bare = tempfile::tempdir().expect("a temporary directory");
        GitCommand::new("init")
            .args(["--bare", "-b", "main"])
            .operands([bare.path()])
            .takes_locks()
            .run()
            .expect("git init --bare");
        assert_eq!(
            git_dir_of(bare.path()),
            Some(bare.path().to_path_buf()),
            "a bare repository is its own git directory"
        );

        assert_eq!(
            git_dir_of(std::env::temp_dir().as_path()),
            None,
            "somewhere that is not a repository has no git directory"
        );
    }

    #[test]
    fn a_lock_left_by_a_cancelled_command_is_reported_and_never_deleted() {
        let repo = tempfile::tempdir().expect("a temporary directory");
        GitCommand::new("init")
            .args(["-b", "main"])
            .operands([repo.path()])
            .takes_locks()
            .run()
            .expect("git init");

        // Stands in for the lock a killed `git` leaves behind.
        let lock = repo.path().join(".git").join("index.lock");
        std::fs::write(&lock, b"").expect("a writable git directory");

        let cancel = CancelToken::new();
        cancel.cancel();
        let error = GitCommand::new("status")
            .cwd(repo.path())
            .run_streaming(&NoProgress, &cancel)
            .expect_err("cancelled");

        match error {
            GitError::Cancelled {
                stale_lock: Some(reported),
            } => assert_eq!(reported, lock),
            other => panic!("expected a reported stale lock, got {other:?}"),
        }
        assert!(
            lock.exists(),
            "the lock is named, never removed — it may belong to a live process"
        );
    }

    #[test]
    fn a_failing_command_carries_its_argv_and_gits_own_stderr() {
        let err = GitCommand::new("cat-file")
            .arg("-p")
            .arg("0000000000000000000000000000000000000000")
            .cwd(std::env::temp_dir())
            .run()
            .expect_err("bogus object must fail");

        match err {
            GitError::Command { argv, stderr, .. } => {
                assert_eq!(argv[0], "cat-file");
                assert!(!stderr.is_empty(), "git's message must be preserved");
            }
            other => panic!("expected a Command error, got {other:?}"),
        }
    }
}
