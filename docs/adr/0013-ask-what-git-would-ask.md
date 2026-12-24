# 0013 — Ask what Git and ssh would ask in a terminal

- **Status:** Accepted. [0019](./0019-a-named-pipe-asks-on-windows.md) supersedes "Not on Windows", and lets the
  askpass check whom it has reached.
- **Date:** 2026-12-22

## Context

[ADR-0002](./0002-git-backend-hybrid.md) leaves everything that touches a remote to `git`, and with it who
may get in: credential helpers, keys, agents. In a terminal Git and `ssh` fill the gaps by asking: for a user
name and a password, for the passphrase of a key, for whether to trust a server. hideGit has no terminal, so
those failed, and the message said what to run in one.

Both have a way out. When there is a program in `SSH_ASKPASS`, they start it with the question as its
argument and read the answer from its stdout. `ssh` does so in every case with `SSH_ASKPASS_REQUIRE=force`,
and Git does when neither `GIT_ASKPASS` nor `core.askPass` names another.

What travels here is the most secret thing hideGit handles, and part of what is on screen is written by a
server that nobody has checked yet.

## Decision

**The askpass is the `hidegit` binary.** Started with one argument and with two variables in its environment,
it is not the application: it hands the question to the window that is running, prints the answer and ends.
That is decided before anything else in `main`, so there is no log and no crash report to be in.

**The way between them is a Unix socket**, in a folder made for that one command with mode 0700, inside
`$XDG_RUNTIME_DIR` or the temporary folder. Whoever connects must first give 32 random bytes that are only in
the environment of that one `git`. The folder and the socket go when the command ends. What a hideGit that
was killed left is taken away when the next one starts. A connection without
the secret gets nothing, and neither does a question that comes when no command runs, because then nobody
listens.

**The answer goes only that way**: from the field to the thread that waits, through the socket, to stdout of
the askpass. It is never an argument or a variable, and is not written anywhere. The type that holds it
prints itself as `***` and is overwritten when it is dropped. That is as far as it goes: the text field, the
allocator and Git have copies that hideGit cannot reach.

**hideGit stores nothing.** After a password was right Git gives it to the credential helper, if there is
one. While one operation lasts the answers are kept in memory, because a pull goes to the server twice and
an update of submodules many times, and nobody wants to be asked that often. They are used for the same
question from another process. The same process asking twice means that the first answer was wrong.

**A wrong password is asked for again.** `ssh` does that itself. Git gives up, so hideGit runs the command
again, up to three times, and the question says that the last answer was not accepted.

**What is asked, and what is not:**

- A user name, a password or token, a passphrase, and any other question that wants a text, such as a code
  from a telephone. Only the user name is legible while it is typed.
- Whether to trust a server that `ssh` does not know, with its fingerprint in full. Enter does not say yes.
- Never whether to accept a *changed* key. `ssh` refuses that by itself. It does ask about a server that it
  knows by a key of another kind, which can be the same thing, and hideGit answers that and every other
  yes-or-no question with no.

**What Git and `ssh` say is shown as what they say**: apart from hideGit's own words, monospaced, without
control characters and with those that change the direction of text written out. The title names the operation
that the person started.

**Only for what somebody started.** An operation gets a conversation from the window that shows it. Without
one there is no askpass, and it fails as before. What makes commits and tags has one too, for a locked key that
signs them. There Cancel does not stop `git`: without its answer it ends by itself, and in the middle of a write
that is the better end.

**Somebody else's askpass stays.** With `SSH_ASKPASS` set, hideGit's is not. `GIT_ASKPASS` and `core.askPass`
come before it in Git's own order, and credential helpers before all of them.

**Not on Windows.** The equivalent is a named pipe that only this user may open. The standard library has
none, and making one takes `unsafe` code or a dependency, on a system where nothing here can be run to see
whether the restriction holds. It stays as it was there. Git for Windows comes with Git Credential Manager,
which asks in a window of its own.

## Alternatives considered

**A pseudo-terminal, reading the questions off it.** Works with every version of `ssh`. Every line would have
to be told apart by its wording, by a program that types passwords into what it believes to be the right one.
Rejected.

**A TCP port on localhost with the same secret.** Would do for Windows too. Every user of the machine can
connect to it, so the secret would be all there is. Rejected as the weaker way.

**A script written to disk that prints the answer.** The usual trick, and it puts the password in a file.
Rejected.

**`GIT_ASKPASS` as well.** It comes before `core.askPass`, and would take the place of a program that somebody
has chosen. `SSH_ASKPASS` alone reaches both.

**A credential helper of our own, with a store.** Then hideGit would keep passwords, next to helpers that do
that well. Rejected, as in ADR-0002.

## Consequences

- An operation can wait for a person, and Cancel in the dialog cancels it. A server that hangs up meanwhile
  takes the question away.
- Everything Git starts inherits the way to ask, hooks included. A hook can already do whatever the person
  can, and its question is shown as text from Git.
- Another program of the same user can read the environment of `git`, and so the secret. It could also read
  the memory of hideGit. This does not protect from that.
- OpenSSH before 8.4 does not know `SSH_ASKPASS_REQUIRE`. Started from a terminal, it still asks there.
- A security key that wants to be touched does not say so.
- The questions are recognised by their wording. One that is not is shown all the same, as text, with a field
  that hides what is typed.
