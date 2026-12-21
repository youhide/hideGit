hideGit is **pre-alpha**. Git 2.30 or newer must be installed and on your `PATH`.

| Platform | Download |
|---|---|
| macOS 11+ (Intel and Apple Silicon) | `hideGit-*-macos-universal.dmg` |
| Windows 10+ | `hidegit-*-windows-x86_64.zip` |
| Linux (glibc 2.35+) | `hideGit-*-x86_64.AppImage`, or `hidegit-*-linux-x86_64.tar.gz` |

**macOS**: open the disk image and drag hideGit to Applications. It is signed and notarized.

**Windows**: unzip and run `hidegit.exe`. It is not signed, so SmartScreen shows "Windows protected
your PC"; choose **More info**, then **Run anyway**.

**Linux**: `chmod +x` the AppImage and run it; there is nothing to unpack and nothing to install. Or
take the tarball, run `./hidegit`, and install the binary with its launcher entry and icons:

```sh
PREFIX=~/.local ./install.sh
```

Verify a download against `SHA256SUMS.txt` before running it.
