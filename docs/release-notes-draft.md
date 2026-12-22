# hideGit VERSION

*A draft. `VERSION` is where the number goes, and [packaging/release-notes.md](../packaging/release-notes.md) has
the downloads, which are put under it.*

For whoever uses 0.0.3: this is another window over the same idea, and a great deal of repair under it. Your
settings, your themes and your shortcuts are read from the files where they were.

**Update even if you like the old one.** 0.0.3 stops answering and uses up memory on the diff of some files, such
as JavaScript with `a = b /* c */`. On Linux it also reads an open repository over and over while nothing changes,
which on a large one keeps two processor cores busy.

## A new window

- One bar on top with the repository, the branch and **the next thing to do**: fetch, pull, push or publish.
- On the left your changes or your history. A file has one row and one checkbox, and the message and the Commit
  button are under them.
- The graph is in the history now, in the column or over the whole window. The button beside the search changes it.
- Branches, tags, stashes, remotes, worktrees, submodules and pull requests are behind the branch, in one panel
  with a search field. The sidebar is gone.
- Light and dark follow your system, or stay as you choose.
- All of it is in Brazilian Portuguese too, where the system is.
- It can be used with the keyboard alone, and there is text for a screen reader on every screen.

## New

- **hideGit asks.** A password, a token, the passphrase of an SSH key or whether to trust a new server is asked in
  a dialog, where 0.0.3 could only fail. Nothing of it is kept; your credential helper or SSH agent does that. Not
  on Windows, where Git Credential Manager asks in a window of its own.
- **Signing.** Commits, merges, rebases and tags with a message are signed where your Git is set up to, and a locked
  SSH key asks for its passphrase. If it cannot be signed, your message and what you staged stay.
- **Undo the last commit**, right after making it and while it has not been pushed.
- **Pull asks** whether to merge or to rebase when both sides have commits, unless your Git has the answer.
- Open a repository or a file in your editor, your terminal or the file manager.
- Pictures in a diff, before and after. New files show what they hold.
- A conflict in a picture, a binary file, a link or a submodule, or a file that one side deleted, is settled in
  hideGit.
- Cherry-pick and revert a merge.
- hideGit says what to do next when there is nothing to commit.
- On macOS and Windows a Git comes along, for a machine that has none or an old one. Yours is used first.

## Safer

- hideGit asks before Git replaces an *ignored* file that is in no commit, which Git does without a word: in a
  checkout, a merge, a rebase, a pull or a hard reset.
- A force push is refused when the remote has commits that you have only fetched and not looked at.
- A new branch started from `origin/main` is published under its own name, and does not go into `main`.
- Discarding one file no longer touches another, a renamed file is staged and discarded whole, and a file that was
  edited elsewhere meanwhile is not written over.
- A password or token in the address of a remote is left out of messages, lists and logs.
- Closing a repository while it was being read could show its files in the next one. Not any more.

## Repaired

- A long operation on your own machine says that it is under way.
- Pull request alerts come once each, and go on after eight hours.
- A cancelled fetch ends even when the server says nothing.
- On Linux the memory of a repository that is closed is given back, and hideGit starts on a machine without fonts or
  without a graphics card.
- On Linux a repository opens on a machine without root certificates, and where nothing can show a folder picker
  hideGit says what to install.

## Other downloads

- macOS: a signed and notarized `.dmg`. No more allowing it by hand.
- Windows: an installer beside the `.zip`. Neither is signed, so SmartScreen still warns.
- Linux: `.deb` and `.rpm` beside the AppImage and the tarball.

## Another licence

hideGit is under MIT or Apache-2.0, whichever you prefer, from this version on. 0.0.3 and what came before it stay
under GPL-3.0.

## What to know

- Still pre-alpha. Pull requests are for GitHub only.
- `Tab` goes from one control to the next, and not from pane to pane. `Cmd+/`, or `Ctrl+/`, lists every shortcut.
- Your own theme keeps the colours it names. The rest is worked out anew, so look at it once.
- With a screen reader, text fields are read whole and not by the letter, and the lines of the graph are not
  described. On Linux a button that is off sounds like one that is on.
- On Windows, an SSH key with a passphrase needs an agent.
- There is no way to leave changes of whitespace out of a diff.
