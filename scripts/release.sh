#!/usr/bin/env bash
# Publishes the version in Cargo.toml. Run it on a Mac, from main, once the
# version bump is pushed: it builds the macOS application here, signs and
# notarizes it, puts it in a draft release and pushes the tag. The Release
# workflow then builds the Linux and Windows packages on GitHub, adds them and
# publishes the release.
#
# The macOS application is built here because the certificate and the notary key
# are here, and neither has to be handed to GitHub this way.
#
# Usage: scripts/release.sh
set -euo pipefail
cd "$(dirname "$0")/.."

fail() {
    echo "release: $*" >&2
    exit 1
}

[[ $(uname -s) == Darwin ]] || fail "run this on a Mac: it builds the macOS application"
version=$(cargo metadata --no-deps --format-version 1 \
    | jq -r '.packages[] | select(.name == "hidegit") | .version')
tag=v$version

[[ -z $(git status --porcelain) ]] || fail "commit or stash your changes first"
[[ $(git branch --show-current) == main ]] || fail "release from main"
git fetch -q origin main
[[ $(git rev-parse HEAD) == $(git rev-parse origin/main) ]] \
    || fail "push main first, so the tag is on a commit GitHub has"
if git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null; then
    fail "$tag exists already: bump the version in Cargo.toml"
fi

# The API key's details live in scripts/release.env, kept out of Git.
[[ -f scripts/release.env ]] && source scripts/release.env
: "${NOTARY_KEY:?set NOTARY_KEY, NOTARY_KEY_ID and NOTARY_ISSUER in scripts/release.env}"
: "${NOTARY_KEY_ID:?set NOTARY_KEY_ID in scripts/release.env}"
: "${NOTARY_ISSUER:?set NOTARY_ISSUER in scripts/release.env}"
export NOTARY_KEY NOTARY_KEY_ID NOTARY_ISSUER
[[ -f $NOTARY_KEY ]] || fail "the API key named in scripts/release.env is not there"
probe=$(mktemp)
cp /usr/bin/true "$probe"
if ! codesign --force --timestamp=none --sign "Developer ID Application" "$probe" 2>/dev/null; then
    rm -f "$probe"
    fail "cannot sign: is there a Developer ID Application certificate, and is its keychain unlocked? (docs/RELEASING.md)"
fi
rm -f "$probe"

rustup target add aarch64-apple-darwin x86_64-apple-darwin
# From these sources, whatever is in the target folder. When two worktrees share it,
# Cargo has taken the program of an older commit for a current one.
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo clean --quiet --release --target "$target" \
        -p hidegit -p hidegit-app -p hidegit-ui -p hidegit-core -p hidegit-forge
done
cargo clean --quiet -p xtask
cargo build --release --locked -p hidegit --target aarch64-apple-darwin
cargo build --release --locked -p hidegit --target x86_64-apple-darwin
rm -rf dist
scripts/package-macos.sh "$version"

# A leftover draft from a run that stopped halfway, and only a draft.
if [[ $(gh release view "$tag" --json isDraft -q .isDraft 2>/dev/null) == true ]]; then
    gh release delete "$tag" --yes
fi
# What is new first, when it is written, and then the downloads.
notes=$(mktemp)
if [[ -f docs/releases/$version.md ]]; then
    cat "docs/releases/$version.md" >"$notes"
    printf '\n## Downloads\n\n' >>"$notes"
fi
cat packaging/release-notes.md >>"$notes"
gh release create "$tag" "dist/hideGit-$version-macos-universal.dmg" \
    --draft \
    --title "hideGit $version" \
    --notes-file "$notes" \
    --generate-notes \
    --target "$(git rev-parse HEAD)"
rm -f "$notes"

git tag "$tag"
# Signed in as `gh` is, which made the draft. Git's own helper asks the login keychain,
# and that can be locked by now.
git -c credential.helper= -c credential.helper='!gh auth git-credential' \
    push origin "refs/tags/$tag"
echo
echo "Pushed $tag. The Release workflow adds the Linux and Windows packages and"
echo "publishes the release: gh run watch \$(gh run list -w release.yml -L 1 --json databaseId -q '.[0].databaseId')"
