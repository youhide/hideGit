#!/usr/bin/env bash
# Packages the two macOS release builds as hideGit.app, one universal binary,
# in a .dmg in dist/.
#
# With a Developer ID Application certificate in the keychain, the application
# and the .dmg are signed with it. With an App Store Connect API key in
# NOTARY_KEY, NOTARY_KEY_ID and NOTARY_ISSUER, both are notarized and their
# tickets stapled, so macOS opens them without a warning, even offline. Without
# them the ad-hoc signature `bundle-macos` made stays, which is enough here.
#
# Usage: scripts/package-macos.sh VERSION
set -euo pipefail
cd "$(dirname "$0")/.."

version=$1
target=${CARGO_TARGET_DIR:-target}
dmg=dist/hideGit-$version-macos-universal.dmg
mkdir -p dist target/release
stage=$(mktemp -d)
trap 'rm -rf "$stage" "$stage.programs"' EXIT

# `bundle-macos` reads target/release/hidegit, so the fused binary goes where a
# plain `cargo build --release` would have put it.
lipo -create -output target/release/hidegit \
    "$target/aarch64-apple-darwin/release/hidegit" \
    "$target/x86_64-apple-darwin/release/hidegit"
rm -rf target/release/bundle
cargo run --locked -p xtask -- bundle-macos
# What is about to be signed is this program, with this version and this icon.
made=target/release/bundle/hideGit.app/Contents
[[ $(plutil -extract CFBundleShortVersionString raw "$made/Info.plist") == "$version" ]] \
    || { echo "the application is not version $version" >&2; exit 1; }
# The signature changes the file, and not the identifier the linker gave each half.
halves() { xcrun dwarfdump --uuid "$1" | cut -d ' ' -f 2,3; }
[[ $(halves target/release/hidegit) == "$(halves "$made/MacOS/hidegit")" ]] \
    || { echo "the application is not the program that was built" >&2; exit 1; }
cmp assets/generated/hidegit.icns "$made/Resources/hidegit.icns"
app=$stage/hideGit.app
ditto target/release/bundle/hideGit.app "$app"
# The Git that steps in on a Mac that has none, or only an old one.
scripts/fetch-git.sh macos "$app/Contents/Resources/git"
plutil -lint "$app/Contents/Info.plist"
for licence in LICENSES.txt git/licences/git-COPYING.txt; do
    [[ -s $app/Contents/Resources/$licence ]] || { echo "$licence is not in the application" >&2; exit 1; }
done

identity=${SIGN_IDENTITY:-$(security find-identity -v -p codesigning \
    | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}
notarize() {
    xcrun notarytool submit "$1" --wait \
        --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER"
}

# Apple's timestamp service fails now and then, and asking again is all that helps. What
# `codesign` says is passed on each time, and any other error ends this at once.
sign() {
    local said pause status
    said=$(mktemp)
    for pause in 10 20 40 80 0; do
        status=0
        codesign --force --timestamp --sign "$identity" "$@" 2>"$said" || status=$?
        cat "$said" >&2
        if [[ $status == 0 || $pause == 0 ]] || ! grep -Eq \
            'The timestamp service is not available|A timestamp was expected but was not found' "$said"; then
            break
        fi
        echo "No timestamp from Apple: trying again in $pause seconds" >&2
        sleep "$pause"
    done
    rm -f "$said"
    return "$status"
}
# For the shells that `xargs` starts.
export identity
export -f sign

if [[ -n $identity ]]; then
    echo "Signing with the Developer ID certificate"
    # The hardened runtime is what notarization asks for, of every program in
    # there. The credential manager is .NET, which compiles as it runs.
    find "$app/Contents/Resources/git" -type f -print0 \
        | xargs -0 file --no-pad --separator '|' \
        | sed -n 's/^\(.*\)|.*Mach-O.*/\1/p' | grep -v ' (for architecture ' > "$stage.programs"
    managed='/git-credential-manager$'
    grep -v "$managed" "$stage.programs" | tr '\n' '\0' | xargs -0 -n 20 -P 4 \
        "$BASH" -c 'sign --options runtime "$@"' sign
    grep "$managed" "$stage.programs" | tr '\n' '\0' | xargs -0 \
        "$BASH" -c 'sign --options runtime --entitlements packaging/macos/dotnet.entitlements "$@"' sign
    sign --options runtime "$app"
else
    echo "No Developer ID certificate: an ad-hoc signature"
    codesign --force --sign - --timestamp=none "$app"
fi
codesign --verify --strict --verbose=2 "$app"

notary=false
if [[ -n $identity && -n ${NOTARY_KEY:-} && -n ${NOTARY_KEY_ID:-} && -n ${NOTARY_ISSUER:-} ]]; then
    notary=true
    # The application first, so that its own ticket is stapled: it then opens
    # offline once copied out of the disk image.
    zip=$stage/hideGit.zip
    ditto -c -k --keepParent "$app" "$zip"
    notarize "$zip"
    rm "$zip"
    xcrun stapler staple "$app"
fi

ln -s /Applications "$stage/Applications"
# With room to spare: the size `hdiutil` works out by itself has been too small for what
# it then copied. What stays empty is compressed away.
size=$(($(du -sm "$stage" | cut -f 1) * 5 / 4 + 64))
hdiutil create -volname hideGit -srcfolder "$stage" -size "${size}m" -ov -format ULMO "$dmg"

if [[ -n $identity ]]; then
    sign "$dmg"
fi
if $notary; then
    notarize "$dmg"
    xcrun stapler staple "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
fi
ls -l dist
