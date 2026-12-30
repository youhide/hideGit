# Settings and themes

`Cmd+,` opens the settings. A change applies at once, with nothing to save.

## Appearance

hideGit follows your system between **Dark** and **Light**, or keeps the one you choose. Its language is your
system's: English or Brazilian Portuguese.

**Reduce motion** takes away the animations: menus and marks are where they end up at once. On macOS hideGit also does so
when the system asks for it.

## Editor and terminal

`Cmd+Shift+E` opens the repository in your editor, and `Cmd+Shift+T` in your terminal. hideGit finds the ones you
have. Under **Programs**, choose which to use.

| | It knows |
|---|---|
| Editors | Visual Studio Code, Cursor, Zed, Sublime Text, VSCodium, IntelliJ IDEA, RustRover, Nova, Xcode |
| Terminals | hideTerm, Ghostty, iTerm, Warp, WezTerm, Alacritty, kitty, Terminal, Windows Terminal, GNOME Terminal, Konsole, xterm |

## Git

hideGit uses the Git on your computer, with your own configuration: your name, your credentials, your hooks, Git
LFS. On macOS and Windows it brings one too, for when yours is missing or older than 2.39. **Programs** says
which is in use, and lets you choose.

## The settings file

The settings are also in a text file, `config.toml`, which you can edit or copy to another computer:

| System | Folder |
|---|---|
| macOS | `~/Library/Application Support/com.youhide.hidegit/` |
| Windows | `%APPDATA%\youhide\hidegit\config\` |
| Linux | `~/.config/hidegit/` |

Every line is optional:

```toml
[theme]
name = "system"             # or "hidegit-dark", "hidegit-light", or a theme of yours

[tools]
editor = "zed"
terminal = "ghostty"
git = "installed"           # or "bundled"; without it, hideGit chooses

[window]
remember_geometry = true    # reopen where the window was
reduce_motion = false       # no animations

[pull_requests.forks]
"you/app" = "own"           # the fork's own pull requests, and not the project's

[alerts]
enabled = true
sound = true                # false: notifications are silent
muted = ["owner/noisy"]     # say nothing about these repositories

[alerts.events]
checks_passed = true

[alerts.quiet_hours]
enabled = true
from = 22
to = 8

[diagnostics]
check_for_updates = true
panic_reports = false       # write a report to this computer when hideGit fails
```

hideGit reads the file when it starts. Changes made in the settings keep your comments in it.

## Make a theme

Put a file in the folder `themes`, beside `config.toml`. Its name is the theme's name: `themes/ocean.toml` is
`ocean`.

```toml
based_on = "hidegit-dark"
background = "#0f1b2d"
text = "#e6edf3"
accent = "#4cc2ff"
lanes = ["#4cc2ff", "#7ee787", "#d2a8ff", "#ffa657", "#ff7b72", "#f2cc60"]
```

Say only what you want to change: the rest comes from `based_on`. The other names are `surface`, `border`, `muted`,
`success`, `warning`, `danger`, `added`, `removed`, `selection` and `selection_idle`. `lanes` are the colours of the
history's lines, and there have to be six.

Then choose it under **Appearance**, or with `name` in `config.toml`. If a theme cannot be used, hideGit says why.

## Privacy

hideGit sends no usage data. It talks to the servers of your repositories, and to GitHub for pull requests and to
look for a new version. A failure report, if you turn that on, stays on your computer.
