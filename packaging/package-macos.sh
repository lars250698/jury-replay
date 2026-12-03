#!/bin/sh
# Builds "Jury Replay.app" and a .dmg with it in target/packages/.
#
#   packaging/package-macos.sh
#
# Needs: cargo-packager (cargo install cargo-packager --locked), Homebrew's
# jpeg-turbo (linked statically, see .cargo/config.toml) and the NDI 6 SDK
# (https://ndi.video/for-developers/ndi-sdk/), whose library goes into the
# app; NDI_SDK_DIR overrides where it is looked for.
#
# Signing: without MACOS_SIGNING_IDENTITY the app is signed ad hoc, so macOS
# asks "unidentified developer" on first open (right-click → Open). With a
# Developer ID ("Developer ID Application: Name (TEAMID)") it is signed with
# the hardened runtime; notarize the .dmg afterwards with `xcrun notarytool`.
set -eu
cd "$(dirname "$0")/.."

cargo packager --release -p app -f app
app="target/packages/Jury Replay.app"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)

# The NDI library and its third-party licences, in the app's own Frameworks
# folder (the app looks there first; see crates/ndi/src/lib.rs).
sdk=${NDI_SDK_DIR:-"/Library/NDI SDK for Apple"}
if [ ! -f "$sdk/lib/macOS/libndi.dylib" ]; then
    echo "NDI SDK not found in $sdk; install it from https://ndi.video/for-developers/ndi-sdk/" >&2
    exit 1
fi
mkdir -p "$app/Contents/Frameworks"
cp "$sdk/lib/macOS/libndi.dylib" "$sdk/licenses/libndi_licenses.txt" "$app/Contents/Frameworks/"
echo "bundled $(cat "$sdk/Version.txt")"

if [ -n "${MACOS_SIGNING_IDENTITY:-}" ]; then
    codesign --force --deep --options runtime --timestamp -s "$MACOS_SIGNING_IDENTITY" "$app"
else
    codesign --force --deep -s - "$app"
fi
codesign --verify --deep --strict "$app"

# A plain disk image: the app and a shortcut to Applications to drag it to.
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
cp packaging/licence-agreement.txt "$stage/Licence Agreement.txt"
dmg="target/packages/Jury-Replay-$version-macos-$arch.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname "Jury Replay" -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
if [ -n "${MACOS_SIGNING_IDENTITY:-}" ]; then
    codesign --force --timestamp -s "$MACOS_SIGNING_IDENTITY" "$dmg"
fi
echo "built $dmg"
