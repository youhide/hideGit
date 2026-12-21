hideGit is **pre-alpha**. Git 2.30 or newer must be installed and on your `PATH`.

| Platform | Download |
|---|---|
| macOS 11+ (Intel and Apple Silicon) | `hideGit-*-macos-universal.dmg` |
| Windows 10+ | `hideGit-*-windows-x86_64-setup.exe`, or `hidegit-*-windows-x86_64.zip` |
| Debian, Ubuntu 22.04+ | `hidegit_*_amd64.deb` |
| Fedora | `hidegit-*.x86_64.rpm` |
| Other Linux (glibc 2.35+) | `hideGit-*-x86_64.AppImage`, or `hidegit-*-linux-x86_64.tar.gz` |

**macOS**: open the disk image and drag hideGit to Applications. It is signed and notarized.

**Windows**: run the installer, which installs for you alone and asks for no administrator rights, or
unzip the archive and run `hidegit.exe`. Neither is signed, so SmartScreen shows "Windows protected
your PC"; choose **More info**, then **Run anyway**.

**Linux**: `sudo apt install ./hidegit_*_amd64.deb` or `sudo dnf install ./hidegit-*.x86_64.rpm`.
Anywhere else, `chmod +x` the AppImage and run it; there is nothing to unpack and nothing to install.
Or take the tarball, run `./hidegit`, and install the binary with its launcher entry and icons:

```sh
PREFIX=~/.local ./install.sh
```

Verify a download against `SHA256SUMS.txt` before running it.
