# 0019 — A named pipe asks on Windows

- **Status:** Accepted
- **Date:** 2026-12-24
- **Supersedes:** "Not on Windows" in [ADR-0013](./0013-ask-what-git-would-ask.md). The rest of that one holds, on
  Windows too, but for one thing that this adds on every system: the askpass checks whom it has reached.

## Context

ADR-0013 lets hideGit ask for what Git and `ssh` would ask in a terminal, and left Windows out: a named pipe that only
this user may open takes `unsafe` code or a dependency, and nothing here could be run there. Without it an SSH key with a
passphrase needs an agent, which Windows has and does not start.

CI runs the suite on Windows now and opens the real program there, so that a restriction can be looked at where it counts.
`unsafe_code = "forbid"` stays.

A named pipe is not a socket in a folder. Its name is seen by everybody on the machine, anybody can make one of a name
that is free, by default everybody may read from it, it can be reached over the network, and whoever has the pipe can
act as whoever opens it. Each of those needs an answer.

## Decision

**The askpass, the questions and what is said between the two are the same code on every system.** Only the way there is
not: `ask/socket.rs` for Unix, `ask/pipe.rs` for Windows.

**The pipe is made by [`interprocess`](https://crates.io/crates/interprocess)**, which takes a security descriptor from a
string without `unsafe` in hideGit. What the folder of mode 0700 does on Unix is done by this:

| | Unix | Windows |
|---|---|---|
| Who gets in | Folder of mode 0700 | `D:P(A;;GA;;;OW)`: one entry, everything for the owner of the pipe, nothing inherited |
| Who else does | root | `SYSTEM` and administrators, who can take what they want |
| A process of the same user that is shut in | Gets in, if it sees the folder | `S:(ML;;NRNW;;;ME)`: lower integrity can neither read nor write |
| Somebody has the name already | Making the folder fails | Making the pipe fails, by `FILE_FLAG_FIRST_PIPE_INSTANCE`, and the name has 128 random bits |
| Somebody takes the name afterwards | The askpass notices | The askpass notices |
| Another machine | Cannot | Refused by `PIPE_REJECT_REMOTE_CLIENTS`, and the askpass only takes a name on this one |
| Whoever answers acts as the one who asks | Cannot | `SECURITY_IDENTIFICATION`: it can learn who asks, and do nothing as them |
| Secret, size, time limits | 32 bytes, 16 KB, 5 s | The same code |
| What a killed hideGit leaves | A folder, swept later | Nothing |

**The owner, and not the number of the user.** `OW` is "owner rights", whoever owns the pipe. That is the user, or the
administrators when hideGit runs with all their rights: what a process like that makes is theirs. Then a process of the
same user without those rights gets nowhere near, which with the user's own number it would. It is also the rule by which
.NET makes a pipe "for the current user only", and it needs no look at the token, which would be another
piece of Windows to call.

**The askpass checks whom it has reached, on every system.** It gets a second random value in its environment, and says
nothing until it has heard it. A name can be taken by somebody else once the operation is over, with an askpass still on its
way. That one must not hand over the secret and the question to whoever is there, or print what comes back.

**Which `ssh` asks is found by going up the processes.** An answer is used again for the same question from another
process, and the same process asking twice means that it was wrong. On Windows the standard library does not say who
started a program, and the `ssh` of Git for Windows starts a copy of itself for every question. The first of those that run
the same program is the one that asks. [`winsafe`](https://crates.io/crates/winsafe) lists the processes. If that fails, the
person is asked again rather than given an answer that may have been wrong.

**What comes first stays first.** Git Credential Manager is a credential helper, and those come before every askpass, as do
`GIT_ASKPASS` and `core.askPass`. An `SSH_ASKPASS` in the environment is left alone. Git Bash sets one, so a hideGit
that is started from there has the dialog of Git for Windows and not its own.

## What it costs

- Five crates more in `Cargo.lock`: `interprocess` 2.4 (0BSD or Apache-2.0), with `recvmsg` (0BSD), `widestring` (MIT or
  Apache-2.0) and `doctest-file` (0BSD), and `winsafe` 0.0.29 (MIT). They are built for Windows and nothing else. Of
  `windows-sys` it takes the version that is there already.
- Their `unsafe` code is trusted in place of our own. `interprocess` is mostly the work of one person, and has had
  releases since 2020, the last one in November 2026.
- One detail of `interprocess` decided the shape of `pipe.rs`: in its mode that does not wait, reading *bytes* gives the
  same answer for "nothing yet" and for "it is over", because the standard library puts both under one name. In *messages* it can
  tell the two apart. So the pipe is one of messages, and the askpass reads bytes from it, which Windows allows.

## Alternatives considered

**`windows-sys` and a little `unsafe` of our own.** Less code to trust, and all of it new, for a system that hideGit is
not written on. Rejected, as in ADR-0013.

**Tokio's named pipes.** Making one with a security descriptor is an `unsafe` function there.

**`named_pipe`, `miow`, `windows-permissions`.** The first and the last have had no release since 2019 and 2021. `miow`
takes the descriptor as a raw pointer, in an `unsafe` function.

**A Unix socket, which Windows 10 has too.** Who may connect goes by the rights of the file, and those by what the folder
hands down. To set them takes the same calls, and the standard library has the socket only in its unstable part.

**The number of the user, from `whoami /user`.** Starts a program for every operation and reads its words. `OW` needs none.

**Handing the pipe down open, without a name.** Git and `ssh` do not pass on what they do not know.

## Consequences

- With an OpenSSH before 8.4, `SSH_ASKPASS_REQUIRE` is not known. Git for Windows has had a newer one since 2.29, and
  hideGit wants Git 2.30. The one that Windows itself has can be older on a Windows 10 that is not up to date, and
  then it waits in a console that nobody sees, until Cancel.
- The `ssh` of Windows ends without a word when `ProgramData` is not in its environment. hideGit left that out, so
  that nobody who chose that `ssh` got anywhere. It is passed on now.
- `crates/hidegit-core/src/ask/pipe.rs` has a test that opens the pipe from another program, reads the descriptor off it, and
  tries as somebody without this user's rights. `crates/hidegit/tests/askpass.rs` has Git and the real `ssh-keygen` start
  the real hideGit. Both run on Windows in CI only. The rest runs on every system.
- What ADR-0013 does not protect from is not protected from here: another program of the same user, that runs with the same
  rights.
