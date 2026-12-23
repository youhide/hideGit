# Getting started

hideGit shows what changed in your project, and lets you commit it, share it and look back at it. This page takes
you from the download to the first push.

![The hideGit window: the changed files on the left, and what changed in one of them on the right](../../site/assets/window.png)

## Install

**macOS 11 or newer.** [Download the disk image](https://github.com/youhide/hideGit/releases/latest), open it and
drag hideGit to Applications. With [Homebrew](https://brew.sh):

```sh
brew install --cask youhide/tap/hidegit
```

**Windows 10 or newer.** [Download the installer](https://github.com/youhide/hideGit/releases/latest), the file
that ends in `-setup.exe`, and run it. It installs for you alone and asks for no administrator rights. It is not
signed, so Windows may say "Windows protected your PC": choose **More info**, then **Run anyway**.

**Linux.** From [the same page](https://github.com/youhide/hideGit/releases/latest):

| You have | Take | Then |
|---|---|---|
| Debian 12, Ubuntu 22.04 or newer | `.deb` | `sudo apt install ./hidegit_*_amd64.deb` |
| Fedora | `.rpm` | `sudo dnf install ./hidegit-*.x86_64.rpm` |
| Another distribution | `.AppImage` | `chmod +x` it and run it |

Linux needs Git 2.30 or newer installed. On macOS and Windows hideGit brings one, for a computer without Git.

## Open a repository

The first time, hideGit asks for a repository. Later it opens the one you had last.

- **One on your computer:** **Open…**, or `Cmd+O`, and choose its folder.
- **One on a server:** **Clone…**, or `Cmd+Shift+O`. Paste its URL, then choose the folder to put it in.
- **From a terminal:** `hidegit /path/to/repository`.

On Windows and Linux, `Ctrl` takes the place of `Cmd` everywhere in this guide.

To go to another repository, press its name at the top left. The list has the ones that are open and the recent
ones. Press a heading to fold what is under it, or type part of a name to look in all of them. A dot is for a
repository, or a folded group, with something you have not committed.

![The list of repositories: a workspace with its repositories, another one folded, and one more below](../../site/assets/repositories.png)

Without the list, `Cmd+1` to `Cmd+9` go straight to an open one.

## The window

Three buttons at the top answer three questions:

| Button | Says | Press it to |
|---|---|---|
| **Repository** | Where you are | Go to another one, open or clone |
| **Current branch** | What you are working on | Change branch, or make one |
| **The third** | What comes next: Fetch, Pull, Push or Publish | Do it |

Below them, the column has two sides. **Changes** is what you have not committed yet, and **History** is what was.

At the top right are the command palette, your pull requests and the settings.

## Your first commit

1. Change a file in your editor. It appears under **Changes**, and what changed is on the right.
2. Every file is ticked, and goes into the commit. Take the tick from what should wait.
3. Write what you did in **Summary**, and press **Commit**.
4. Press **Push** at the top. It says how many commits will go.

[Committing changes](./committing.md) goes on from here.

## Updates

hideGit looks for a new version when it starts and every hour. It tells you, and installs it when you press
**Install**. To look now, choose **Check for updates** in the command palette, `Cmd+P`.

The `.deb`, the `.rpm` and the Windows `.zip` do not replace themselves: hideGit tells you, and you update it the
way you installed it. You can turn the check off in the settings, under **Diagnostics**.
