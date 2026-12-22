#!/bin/sh
# Builds the .deb and the .rpm from a finished release binary.
#
#   cargo build --release
#   ./packaging/linux/packages.sh 0.1.0        # -> dist/hidegit_0.1.0_amd64.deb
#                                              #    dist/hidegit-0.1.0-1.x86_64.rpm
#
# Both hold exactly what `install.sh` installs, put under /usr by that script, so
# there is one list of files rather than three. Needs dpkg-deb and rpmbuild.
#
# ARCH is the machine the binary was built for: x86_64 or aarch64.

set -eu
# The directories of the packages take their permissions from here.
umask 022

version=${1:?usage: packages.sh VERSION}
arch=${ARCH:-x86_64}
case $arch in
	x86_64) deb_arch=amd64 ;;
	aarch64) deb_arch=arm64 ;;
	*) echo "unknown architecture: $arch" >&2; exit 1 ;;
esac

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
out="${OUT:-$root/dist}"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$out"

files=$stage/files
DESTDIR="$files" PREFIX=/usr "$here/install.sh" install >/dev/null
mkdir -p "$files/usr/share/doc/hidegit"
{
	printf 'hideGit is licensed under either of the two licences below, at your option.\n\n'
	cat "$root/LICENSE-MIT"
	printf '\n\n'
	cat "$root/LICENSE-APACHE"
	printf '\n\nThe fonts inside /usr/bin/hidegit are under a licence of their own:\n\n'
	cat "$root/assets/fonts/LICENSE-DejaVu.txt"
} > "$files/usr/share/doc/hidegit/copyright"
chmod 644 "$files/usr/share/doc/hidegit/copyright"

summary="A desktop Git client with pull request alerts built in"
homepage="https://github.com/youhide/hideGit"

# A pre-release sorts before its release: both package managers read `~` so.
package_version=$(printf %s "$version" | tr - '~')

# --- .deb ---------------------------------------------------------------------
#
# The libraries are named rather than read from the binary, because the windowing
# ones are opened at run time and no tool sees them. git has an epoch in Debian,
# and 2.30 is the oldest version hideGit accepts.
#
# Recommended rather than required: libegl1 draws where there is no GPU, xdg-utils
# opens links and folders, and the fonts are fuller than the ones hideGit carries.
deb=$stage/deb
mkdir -p "$deb/DEBIAN"
cp -R "$files/usr" "$deb/"
cat > "$deb/DEBIAN/control" <<CONTROL
Package: hidegit
Version: $package_version
Section: vcs
Priority: optional
Architecture: $deb_arch
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: git (>= 1:2.30), libc6 (>= 2.35), libgcc-s1, libvulkan1, libwayland-client0, libxcb1, libxkbcommon0, libxkbcommon-x11-0
Recommends: fonts-dejavu-core, libegl1, xdg-utils
Maintainer: hideGit contributors <noreply@github.com>
Homepage: $homepage
Description: $summary
 hideGit shows a repository's history as a graph, stages by the file, the hunk
 or the line, rebases, resolves conflicts, and says when a pull request needs
 you. It uses the git you already have, with your credentials and your hooks.
CONTROL
dpkg-deb --root-owner-group --build "$deb" \
	"$out/hidegit_${version}_${deb_arch}.deb" >/dev/null

# --- .rpm ---------------------------------------------------------------------
#
# rpmbuild reads what the binary links and requires it. What is opened at run
# time has to be said. git-core is the git that hideGit runs: the git beside it adds
# Perl and the commands that need it. The icon directories are the theme's.
rpm=$stage/rpm
mkdir -p "$rpm"
cat > "$rpm/hidegit.spec" <<SPEC
%global debug_package %{nil}
%global __os_install_post %{nil}
Name: hidegit
Version: $package_version
Release: 1
Summary: $summary
License: (MIT OR Apache-2.0) AND Bitstream-Vera
URL: $homepage
Requires: git-core >= 2.30
Requires: hicolor-icon-theme
Requires: libvulkan.so.1()(64bit)
Requires: libwayland-client.so.0()(64bit)
Recommends: libEGL.so.1()(64bit)
Recommends: dejavu-sans-fonts
Recommends: dejavu-sans-mono-fonts
Recommends: xdg-utils

%description
hideGit shows a repository's history as a graph, stages by the file, the hunk
or the line, rebases, resolves conflicts, and says when a pull request needs
you. It uses the git you already have, with your credentials and your hooks.

%install
mkdir -p %{buildroot}
cp -R "$files/usr" %{buildroot}/

%files
/usr/bin/hidegit
/usr/share/applications/com.youhide.hidegit.desktop
/usr/share/icons/hicolor/*/apps/com.youhide.hidegit.png
%dir /usr/share/doc/hidegit
%license /usr/share/doc/hidegit/copyright
SPEC
rpmbuild --quiet --define "_topdir $rpm" --define "_build_id_links none" \
	--target "$arch" -bb "$rpm/hidegit.spec"
cp "$rpm/RPMS/$arch"/hidegit-*.rpm "$out/hidegit-$version-1.$arch.rpm"

echo "built the .deb and the .rpm in $out"
