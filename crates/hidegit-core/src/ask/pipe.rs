//! A named pipe that only the owner of it may open. ADR-0019 has the reasons for every
//! property here.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::windows::fs::OpenOptionsExt as _;
use std::time::Instant;

use interprocess::os::windows::ToWtf16 as _;
use interprocess::os::windows::named_pipe::{
    DuplexPipeStream, PipeListener, PipeListenerOptions, PipeMode, pipe_mode::Messages,
};
use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use recvmsg::{MsgBuf, RecvMsg as _};
use winsafe::HPROCESSLIST;
use zeroize::Zeroizing;

use super::{LOOK, MOST, SOON, random};

const PIPES: &str = r"\\.\pipe\";

/// Everything for the owner of the pipe and nothing for anybody else, and none of what is
/// inherited. The owner is who hideGit runs as, or the administrators if it runs as one
/// of them with all rights. A process of lower integrity, such as what a browser shuts in,
/// can neither read nor write.
const ONLY_THE_OWNER: &str = "D:P(A;;GA;;;OW)S:(ML;;NRNW;;;ME)";

/// There is nothing to take away: a pipe goes with the process that has it open.
pub(super) fn sweep() {}

pub(super) struct Listener {
    name: String,
    /// In messages, because only of those it says whether any is there without waiting,
    /// and tells that from an end. The other side reads and writes bytes all the same.
    pipe: PipeListener<Messages, Messages>,
}

impl Listener {
    /// Fails if there is a pipe of this name, so it is this one's and nobody else's. Only
    /// from this machine it can be reached: both are how `interprocess` makes them.
    pub(super) fn open() -> std::io::Result<Self> {
        let name = format!("hidegit-{}", random(16)?.as_str());
        let sddl = ONLY_THE_OWNER.to_wtf_16().map_err(std::io::Error::other)?;
        let pipe = PipeListenerOptions::new()
            .path(format!("{PIPES}{name}").as_str())
            .mode(PipeMode::Messages)
            .nonblocking(true)
            .accept_remote(false)
            .security_descriptor(Some(SecurityDescriptor::deserialize(&sddl)?))
            // Everything that is said fits, so nobody waits for the other to read.
            .input_buffer_size_hint(MOST as u32)
            .output_buffer_size_hint(MOST as u32)
            .create_duplex()?;
        Ok(Self { name, pipe })
    }

    /// What [`connect`] needs to find it. Without what every name of a pipe begins with:
    /// the shell and the `ssh` of Git for Windows change what looks like a path to them.
    pub(super) fn at(&self) -> OsString {
        self.name.as_str().into()
    }

    /// Whoever is there, and an error if nobody is.
    pub(super) fn accept(&self) -> std::io::Result<Caller> {
        Ok(Caller {
            pipe: self.pipe.accept()?,
            said: Zeroizing::default(),
        })
    }
}

/// An askpass, seen from hideGit. No call on it waits: what does is a look every now and
/// then, because there is no time limit to be had.
pub(super) struct Caller {
    pipe: DuplexPipeStream<Messages>,
    /// What has come and was not read yet.
    said: Zeroizing<Vec<u8>>,
}

impl Caller {
    /// Whether it still waits.
    pub(super) fn is_there(&self) -> bool {
        self.pipe.peek_msg_len().is_ok()
    }

    /// Waits for the next message, and says whether there was one before the end.
    fn hear(&mut self) -> std::io::Result<bool> {
        let end = Instant::now() + SOON;
        let length = loop {
            match self.pipe.peek_msg_len() {
                Ok(0) if Instant::now() > end => return Err(ErrorKind::TimedOut.into()),
                Ok(0) => std::thread::sleep(LOOK),
                Ok(length) if length as u64 > MOST => return Err(ErrorKind::InvalidData.into()),
                Ok(length) => break length,
                Err(error) if error.kind() == ErrorKind::BrokenPipe => return Ok(false),
                Err(error) => return Err(error),
            }
        };
        let mut said = Zeroizing::new(vec![0; length]);
        let length = {
            let mut message = MsgBuf::from(said.as_mut_slice());
            self.pipe.recv_msg(&mut message, None)?;
            message.len_filled()
        };
        said.truncate(length);
        self.said = said;
        Ok(true)
    }
}

impl Read for Caller {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        // Otherwise a thread waits until everything that was sent is read, which somebody
        // who has said nothing may never do. For the answer, which comes last, it does.
        self.pipe.assume_flushed();
        if self.said.is_empty() && !self.hear()? {
            return Ok(0);
        }
        let length = into.len().min(self.said.len());
        into[..length].copy_from_slice(&self.said[..length]);
        self.said.drain(..length);
        Ok(length)
    }
}

impl Write for Caller {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.pipe.send(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Without this whoever has the pipe could act as this user. So it can only learn who it is.
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
/// Others are being answered.
const ERROR_PIPE_BUSY: i32 = 231;

pub(super) fn connect(at: &OsStr) -> std::io::Result<File> {
    // Nothing that leads to another machine.
    let name = at.to_str().filter(|at| !at.contains(['\\', '/']));
    let path = format!("{PIPES}{}", name.ok_or(ErrorKind::InvalidInput)?);
    loop {
        let opened = File::options()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(&path);
        match opened {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                std::thread::sleep(LOOK);
            }
            opened => return opened,
        }
    }
}

/// The process that wants to know. If it cannot be found out it is 0 every time, and then
/// the person is asked again rather than given an answer that may have been wrong.
pub(super) fn asker() -> u32 {
    processes().map_or(0, |all| asker_of(std::process::id(), &all))
}

/// Of every process: which has started it, and what program it runs.
type Processes = HashMap<u32, (u32, String)>;

fn processes() -> winsafe::SysResult<Processes> {
    let all = winsafe::co::TH32CS::SNAPPROCESS;
    let mut list = HPROCESSLIST::CreateToolhelp32Snapshot(all, None)?;
    list.iter_processes()
        .map(|process| {
            let process = process?;
            let program = process.szExeFile().to_ascii_lowercase();
            let id = process.th32ProcessID;
            Ok((id, (process.th32ParentProcessID, program)))
        })
        .collect()
}

/// The `ssh` of Git for Windows starts a copy of itself for every question, which starts
/// the askpass. What stays the same is the first of them.
fn asker_of(askpass: u32, all: &Processes) -> u32 {
    let parent = |of: u32| {
        let (parent, _) = all.get(&of)?;
        let (_, program) = all.get(parent)?;
        Some((*parent, program))
    };
    let Some((mut asker, program)) = parent(askpass) else {
        return 0;
    };
    // Numbers are used again, so that there could be a circle.
    for _ in 0..all.len() {
        match parent(asker) {
            Some((before, same)) if same == program => asker = before,
            _ => break,
        }
    }
    asker
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// Read and tried by another program, on the pipe that is open, and not from what it
    /// was made with.
    #[test]
    fn the_pipe_that_is_open_lets_only_its_owner_in() {
        let listener = Listener::open().unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/pipe-rights.ps1");
        let is_over = AtomicBool::new(false);
        let tried = std::thread::scope(|scope| {
            scope.spawn(|| {
                // Kept, because there has to be something to read the rights of.
                let mut callers = Vec::new();
                while !is_over.load(Ordering::Relaxed) {
                    callers.extend(listener.accept());
                    std::thread::sleep(LOOK);
                }
            });
            let tried = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                ])
                .args(["-File", script, "-Name", &listener.name])
                .output();
            is_over.store(true, Ordering::Relaxed);
            tried.unwrap()
        });
        let wrong = String::from_utf8_lossy(&tried.stderr);
        // Two ways to write the same label.
        let said = String::from_utf8_lossy(&tried.stdout)
            .replace("NRNW", "NWNR")
            .replace("S:AI(", "S:(");
        assert!(tried.status.success(), "{said}\n{wrong}");
        let said: Vec<_> = said.lines().map(str::trim).collect();
        let expected = [
            // Protected from what is inherited, and one entry: everything, for the owner.
            "rights D:P(A;;FA;;;OW)S:(ML;;NWNR;;;ME)",
            "owned by who it runs as: True",
            "this user: 0",
            // ERROR_ACCESS_DENIED
            "another: 5",
            "another, where all may: 0",
        ];
        assert_eq!(said, expected);
    }

    #[test]
    fn nobody_can_make_a_pipe_of_a_name_that_is_taken() {
        let listener = Listener::open().unwrap();
        let again = PipeListenerOptions::new()
            .path(format!("{PIPES}{}", listener.name).as_str())
            .mode(PipeMode::Messages)
            .create_duplex::<Messages>();
        assert!(again.is_err());
    }

    #[test]
    fn a_name_that_leads_elsewhere_is_not_followed() {
        for name in [r"\\far\pipe\hidegit-0", r"..\hidegit-0", "a/b"] {
            let error = connect(OsStr::new(name)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name}");
        }
    }

    #[test]
    fn the_ssh_that_asks_is_the_same_for_every_question() {
        let all = |list: &[(u32, u32, &str)]| -> Processes {
            let one = |&(id, parent, program): &(u32, u32, &str)| (id, (parent, program.into()));
            list.iter().map(one).collect()
        };
        // hideGit, git, ssh, its copy, and the askpass.
        let bundled = all(&[
            (10, 1, "hidegit.exe"),
            (20, 10, "git.exe"),
            (30, 20, "ssh.exe"),
            (41, 30, "ssh.exe"),
            (51, 41, "hidegit.exe"),
            (42, 30, "ssh.exe"),
            (52, 42, "hidegit.exe"),
        ]);
        assert_eq!(asker_of(51, &bundled), 30);
        assert_eq!(asker_of(52, &bundled), 30);
        // The one of Windows makes none.
        let system = all(&[
            (20, 10, "git.exe"),
            (30, 20, "ssh.exe"),
            (50, 30, "hidegit.exe"),
        ]);
        assert_eq!(asker_of(50, &system), 30);
        assert_eq!(asker_of(50, &all(&[(50, 30, "hidegit.exe")])), 0);
        let circle = all(&[(2, 3, "a.exe"), (3, 2, "a.exe"), (1, 2, "b.exe")]);
        assert!([2, 3].contains(&asker_of(1, &circle)));
    }

    #[test]
    fn this_process_is_among_them_and_has_a_parent() {
        assert!(processes().unwrap().contains_key(&std::process::id()));
        assert_ne!(asker(), 0);
    }
}
