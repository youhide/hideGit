From 0.1.0 on this installs itself: press Install when hideGit says that it is there.

## Notifications

- **They come from hideGit**, with its name and icon. On Windows they were PowerShell's, and on macOS the Finder's. macOS
  asks once whether hideGit may send them.
- **A click shows the pull request**, in its repository. One that is merged or closed opens on GitHub.
- **They make a sound.** *Play a sound*, in the settings under Notifications, turns it off.
- *Send Test Notification*, on the same page, shows what one looks like.
- There is none about the pull request that you have in front of you.
- With several repositories open, at most three come at once. The rest is one summary.

## Fixes

- After the settings were closed, hideGit could stop hearing of what it does in the background, so that a fetch or a
  status never ended. It took bad luck: something had to arrive before the main window was drawn again.
- Files that were touched but did not change, as after a checkout to another branch and back, are read once and no longer
  after every save. hideGit writes their times to Git's index, as `git status` does.
