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
install -m 644 "$root/LICENSE" "$files/usr/share/doc/hidegit/copyright"

summary="A desktop Git client with pull request alerts built in"
homepage="https://github.com/youhide/hideGit"

# A pre-release sorts before its release: both package managers read `~` so.
package_version=$(printf %s "$version" | tr - '~')

# --- .deb ---------------------------------------------------------------------
#
# The libraries are named rather than read from the binary, because the windowing
# ones are opened at run time and no tool sees them. git has an epoch in Debian,
# and 2.30 is the oldest version hideGit accepts.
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
Depends: git (>= 1:2.30), libc6 (>= 2.35), libfontconfig1, libfreetype6, libxkbcommon0, libxkbcommon-x11-0, libxcb1, libx11-xcb1, libwayland-client0, libvulkan1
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
# time has to be said.
rpm=$stage/rpm
mkdir -p "$rpm"
cat > "$rpm/hidegit.spec" <<SPEC
%global debug_package %{nil}
%global __os_install_post %{nil}
Name: hidegit
Version: $package_version
Release: 1
Summary: $summary
License: GPL-3.0-only
URL: $homepage
Requires: git >= 2.30
Requires: libvulkan.so.1()(64bit)
Requires: libwayland-client.so.0()(64bit)
Requires: libxkbcommon.so.0()(64bit)
Requires: libxkbcommon-x11.so.0()(64bit)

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
%license /usr/share/doc/hidegit/copyright
SPEC
rpmbuild --quiet --define "_topdir $rpm" --define "_build_id_links none" \
	--target "$arch" -bb "$rpm/hidegit.spec"
cp "$rpm/RPMS/$arch"/hidegit-*.rpm "$out/hidegit-$version-1.$arch.rpm"

echo "built the .deb and the .rpm in $out"
