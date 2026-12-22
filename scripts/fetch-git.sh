#!/usr/bin/env bash
# Puts the Git that hideGit carries in reserve into a folder, ready to package.
# See docs/adr/0011-a-git-of-our-own-in-reserve.md.
#
# It is https://github.com/desktop/dugite-native at one version, checked against
# the hashes below. To move to another one, change the version, the build and the
# three hashes, which come from the .sha256 files of its release, and packaging/git,
# which has the licences of what is in it and where its source is.
#
# Usage: scripts/fetch-git.sh macos|windows FOLDER
#   macos    FOLDER/aarch64, FOLDER/x86_64 and FOLDER/licences
#   windows  FOLDER, for x86_64
set -euo pipefail

version=2.56.1-1
build=v2.56.1-43cd244

platform=${1:?usage: fetch-git.sh macos|windows FOLDER}
folder=${2:?usage: fetch-git.sh macos|windows FOLDER}
licences=$(cd "$(dirname "$0")/../packaging/git" && pwd)
if [[ -e $folder ]]; then
    echo "$folder is already there" >&2
    exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# fetch NAME SHA256 FOLDER
fetch() {
    local archive=$work/$1.tar.gz found
    curl --fail --silent --show-error --location --retry 3 --output "$archive" \
        "https://github.com/desktop/dugite-native/releases/download/v$version/dugite-native-$build-$1.tar.gz"
    found=$( (sha256sum "$archive" 2>/dev/null || shasum -a 256 "$archive") | cut -d' ' -f1)
    if [[ $found != "$2" ]]; then
        echo "unexpected $1 package: $found" >&2
        return 1
    fi
    mkdir -p "$3"
    tar -xzf "$archive" -C "$3"
}

macos() {
    local root=$folder/$1
    fetch "macOS-$2" "$3" "$root"
    # What serves repositories or speaks to other systems. hideGit runs none of it.
    (cd "$root" && rm -f bin/scalar libexec/git-core/{scalar,git-daemon,git-http-backend,git-http-push,git-imap-send,git-shell,git-instaweb,git-archimport,git-cvs*,git-send-email})
    # The Windows package already says both of these. A machine with no Git has
    # nobody to have said them here. They come before the machine's own file and
    # the user's, which can say otherwise.
    {
        cat <<'CONFIG'
[credential]
	helper = manager
[filter "lfs"]
	clean = git-lfs clean -- %f
	smudge = git-lfs smudge -- %f
	process = git-lfs filter-process
	required = true
CONFIG
        cat "$root/etc/gitconfig"
    } > "$work/$1.gitconfig"
    mv "$work/$1.gitconfig" "$root/etc/gitconfig"
}

case $platform in
    macos)
        macos aarch64 arm64 50d3cc0c2370304a137f52083912607b458fd05b2e1fed323379a8d264b5582a &
        first=$!
        macos x86_64 x64 4522e2bdcc52c8f205f5fe561d337a24fa0a16d190ac47eb85fcc09a5fdb9da4
        wait "$first"
        # The Windows package brings its own. The macOS one has none.
        mkdir "$folder/licences"
        cp "$licences"/* "$folder/licences/"
        ;;
    windows)
        fetch windows-x64 1f5d4b9bea63233fdf76edd66b5b9555da12e5ca6769fc5bed2937a7d9bd4725 "$folder"
        ;;
    *)
        echo "no Git to fetch for $platform" >&2
        exit 1
        ;;
esac
