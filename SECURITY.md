# Security Policy

## Reporting a vulnerability

**Please do not open a public issue for a security vulnerability.**

Report it privately through GitHub's [private vulnerability reporting][pvr] on this repository
(Security → Report a vulnerability), or by email to **youri@youhide.com.br**.

Please include:

- What the vulnerability allows an attacker to do
- Steps to reproduce, or a proof of concept
- The affected version or commit
- Your platform (hideGit shells out to `git`, and the surface differs between Windows and Unix)

You can expect an acknowledgement within 72 hours and an assessment within 7 days. We will keep
you updated while a fix is prepared and will credit you in the release notes unless you prefer
otherwise. Please give us a reasonable window to ship a fix before disclosing publicly.

## Supported versions

hideGit is pre-1.0. Only the latest release, and `main`, receive security fixes.

## Security-relevant design

These are the areas where a bug is most likely to be exploitable, and where review attention is
most welcome.

### Credentials are never written to disk by hideGit

Forge access tokens — **and the refresh tokens that come with them** — live in the operating system
keychain (macOS Keychain, Windows Credential Manager, Secret Service on Linux) via the `keyring`
crate. They are **never** written to the configuration file, never logged, and never included in
diagnostic output.

That is enforced by the type rather than by discipline: a token is a `SecretString`, whose `Debug`
and `Display` both redact, so a struct that derives `Debug` around one cannot print it either.
Reading the real value requires calling `expose`, which is named so that grepping for it finds
every place a token can escape. One that is pasted is that from the field on.

**If no keychain is available** — a headless Linux session with no Secret Service — forge features
are disabled. There is no file fallback, deliberately: silently downgrading to plaintext storage
would give a user who chose an encrypted credential store a different one without telling them.

Authentication uses the OAuth Device Authorization Flow against hideGit's registered GitHub App,
with a personal access token as a first-class fallback. hideGit embeds **no client secret** — in an
open source desktop application, an embedded secret is public by definition. A report that hideGit
has begun shipping one is a valid security report. The App's *client identifier* is compiled in and
is not a secret: it names the application and authorises nothing on its own, which is exactly the
property the device flow is designed around.

A remote can have a password in its URL, which Git keeps as plain text in `.git/config`. hideGit shows it only
in the field where that URL is edited, and takes it out of error messages, the list of remotes, the log and
crash reports.

Git remote credentials are not stored by hideGit. They are delegated to your configured
Git credential helper, which is one of the reasons operations that touch a remote are delegated
to the system `git` binary. See [ADR-0002](./docs/adr/0002-git-backend-hybrid.md).

hideGit asks for what no helper and no agent has: a password, a passphrase, whether to trust a server. `git` and
`ssh` start the `hidegit` binary for it, which reaches the open window through a socket, or a named pipe on Windows.
[ADR-0013](./docs/adr/0013-ask-what-git-would-ask.md) and
[ADR-0019](./docs/adr/0019-a-named-pipe-asks-on-windows.md) have the design. What it promises:

- The way in is made for one command and goes with it. The socket is in a folder of mode 0700. The pipe lets in its
  owner and nobody else, from this machine and with no lower integrity.
- Whoever connects needs a random secret that is only in the environment of that `git`, and what it starts. Whoever
  answers has to say another one first, so that nothing is told to somebody who has only taken the name.
- The answer is in no argument, environment variable, file, log, crash report or `Debug` output. It is kept in
  memory while the operation lasts and then overwritten, as far as hideGit holds the only copy.
- What a server says is shown apart from what hideGit says, without control characters.
- A changed host key is never offered for acceptance.

What it does not do is protect from another program that runs as the same user, from root or the administrators of
the machine, or from a hook, which Git
starts with the same environment and which could ask a question of its own.

### A repository can say what else to clone

`workspace.toml` lists repositories to clone into folders of the one it is in. Whoever can push to that one, or made the
archive it came in, wrote it. [ADR-0017](./docs/adr/0017-a-list-of-repositories-when-asked.md) has the rules. What they promise:

- Nothing in the list is connected to before somebody pressed *Clone* with the address on screen.
- An entry cannot name a folder outside the repository or a `.git`, and no link on the way to one is followed.
- An address is one of a server. Paths, `file:` and helpers such as `ext::`, which run a program, are refused.
- hideGit writes no password or token into the list, and refuses an entry that has one.

### hideGit replaces itself

After its user presses Install, and never before. [ADR-0015](./docs/adr/0015-hidegit-replaces-itself.md) has the
design. What it promises:

- The file comes over HTTPS from the releases of this repository, and has the size and SHA-256 GitHub gives for it.
- On macOS the new application is signed with the same identifier by the same Developer ID team as the one that is
  running, and that is checked again when it is put in place.

On Linux and Windows the packages are not signed, so whoever can publish a release in this repository can replace
hideGit there. That is the same trust a download by hand asks for.

### Shelling out to `git`

hideGit runs `git` for push, merge and rebase: the installed one, or on macOS and Windows the one that
comes with hideGit when there is none or it is old. That one is downloaded at a fixed version and
checked against a hash when a release is packaged, and never by hideGit itself. This is the most
security-sensitive boundary in the application, so it is constrained:

- **Arguments are passed as a vector, never as a shell string.** No shell is spawned, so shell
  metacharacters in a branch name, path or remote URL are not interpreted.
- **`--` separates options from operands** wherever Git supports it, so a ref or path beginning
  with `-` cannot be absorbed as a flag.
- **`--end-of-options` is used instead for `git rev-parse --verify` and `git rev-list`.** To them
  `--` means *paths follow*. `--end-of-options` ends flag parsing without making that claim, which is
  the guarantee actually wanted. Using `--` reflexively on those commands trades a real bug for an
  imagined one.
- **`git reset` is only ever given a full object id.** `--` means *paths follow* there as well, so
  `git reset --hard -- HEAD~1` asks to reset a path named `HEAD~1` and fails, and Git as recent as
  2.43 refuses `--end-of-options`. The revision is resolved by `rev-parse` first, and an id cannot be
  read as an option.
- **`GIT_TERMINAL_PROMPT=0`** — a subprocess must never silently block waiting on hidden input.
  `SSH_ASKPASS_REQUIRE=force` says the same to `ssh`: a passphrase, or whether to trust a server, is asked
  by the program in `SSH_ASKPASS`, which is hideGit itself for an operation that somebody started, or not
  at all.
- The environment passed to the subprocess is controlled, not inherited wholesale. `GIT_SSL_NO_VERIFY` is
  left out on purpose. A repository that has to do without a verified certificate can say so with
  `http.sslVerify`.

A repository is untrusted input. Branch names, tag names, remote URLs, commit messages, author
names and file paths all come from a repository that may have been cloned from anywhere. Any code
path where one of those reaches a command line, a file path, or a rendered UI string without
validation is a bug worth reporting.

### Rendering untrusted repository content

Commit messages and file contents are attacker-controllable. hideGit renders them as text; it does
not interpret them as markup and does not follow links found in them without explicit user action.

A character that turns the direction of text can make a line read differently from what a compiler gets. hideGit draws
these, U+202A to U+202E and U+2066 to U+2069, as `⇄`, and what is around them in the order it is written in. Letters
that only look like others are not marked. Neither are the menu bar of macOS and the title of the window, which the
system draws.

*Open with default program* hands a file to the program the system has for it, which for some files means running
them. Those are refused, by their ending, by the executable bit on a name without one, and by where a link leads. The
list of endings cannot be complete, so a kind of file that runs when it is opened this way is worth reporting.

## Out of scope

- Vulnerabilities in `git`, gitoxide, GPUI or other dependencies — report those upstream. If a
  dependency vulnerability is exploitable *specifically because of how hideGit uses it*, that is
  in scope and we want to hear about it.
- Anything requiring an attacker to already have local code execution as the user.

[pvr]: https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability
