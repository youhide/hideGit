# Troubleshooting

When Git refuses something, hideGit shows what Git said. **Copy details** in the message copies it all.

## It asks for a password every time

hideGit does not keep your password. Git does, when it has a credential helper. In a terminal:

```sh
git config --global credential.helper osxkeychain   # macOS
git config --global credential.helper manager       # Windows
```

Most servers, GitHub among them, want an access token in the place of a password.

## The server accepts none of my SSH keys

Add your public key to your account on the server. If the key has a passphrase, hideGit asks for it. An SSH agent
remembers it: load the key there with `ssh-add`.

If it waits and nothing asks, your SSH may be older than OpenSSH 8.4, which `ssh -V` tells. Press **Cancel**, and update
it or load the key into the agent. On Windows this is about the SSH of Windows itself. The one of Git for Windows is
newer.

If it asks for the server's password instead of your key's passphrase, SSH may have skipped the key. The one of Windows
does that without a word when other users of the computer may read the file. Open the file's **Properties**, then
**Security**, and leave only yourself in the list.

## It asks whether to trust a server

SSH has not seen this server before. Compare the fingerprint with the one the server's owner publishes, and accept
it if they are the same. If hideGit says that the key of a server you know has **changed**, ask whoever runs it
before you go on.

## My pull requests do not appear

- **"No remote of this repository is on GitHub":** the list is for repositories on GitHub.
- **"The hideGit app is not installed on this repository":** press **Install hideGit on GitHub** and allow it.
- **"The hideGit app may not read pull requests here":** press **hideGit's settings on GitHub**, open the account that
  has the repository, and accept the permissions that wait there. In an organization, an owner has to do it.
- **"hideGit has nowhere safe to keep a token":** on Linux, install a keyring such as GNOME Keyring or KWallet.
- **"GitHub could not be reached":** what you see is the last answer. hideGit goes on trying.

## Files are full of strange text

If a file starts with `version https://git-lfs.github.com`, it is in Git LFS and its content was not downloaded.
Install [Git LFS](https://git-lfs.com) and run `git lfs pull` in the repository.

## A commit fails with "could not be signed"

Your Git is set up to sign commits, and the key could not be used. For an SSH key, run `ssh-add`. For GPG, install
a pinentry program that opens a window. What you wrote and staged is kept.

## The window does not open on Linux

hideGit needs Vulkan or OpenGL. Install the driver for your graphics card. On a virtual machine, install `libegl1`
on Debian and Ubuntu, or `mesa-libEGL` on Fedora.

If the folder picker does not open, install `xdg-desktop-portal` and the part for your desktop, such as
`xdg-desktop-portal-gtk`. Meanwhile, `hidegit /path/to/repository` opens one.

## What hideGit does not do yet

- Pull requests on servers other than GitHub.
- Bisecting. hideGit shows that one is in progress, and you finish it in a terminal.

## Report a problem

[Open an issue](https://github.com/youhide/hideGit/issues), and say your system and the version. The version is in
**About hideGit**: a click copies it.
