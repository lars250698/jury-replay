#!/bin/sh
# Builds "Jury Replay.app" and a .dmg with it in target/packages/.
#
#   packaging/package-macos.sh
#
# Needs: cargo-packager (cargo install cargo-packager --locked --version
# 0.11.8), cargo-about for the third-party notices (cargo install cargo-about
# --locked --version 0.9.3 --features cli), Homebrew's
# jpeg-turbo (linked statically, see .cargo/config.toml), cmake (for
# packaging/build-ffmpeg.sh, which builds the FFmpeg the app links statically
# into target/ffmpeg the first time, or into FFMPEG_PREFIX) and the NDI 6 SDK
# (https://ndi.video/for-developers/ndi-sdk/), whose library goes into the
# app; NDI_SDK_DIR overrides where it is looked for.
#
# Signing: the app is signed ad hoc, so macOS warns on first open (see
# README.md, "Signing"). With MACOS_SIGNING_IDENTITY (a Developer ID,
# "Developer ID Application: Name (TEAMID)") and notarization credentials it
# then runs packaging/sign-macos.sh, which signs and notarizes both files.
#
# Updates: it also writes the update, the app as .app.tar.gz. With
# UPDATE_SIGNING_KEY (and UPDATE_SIGNING_KEY_PASSWORD if the key has one) it
# signs it too, writing its .sig (see packaging/README.md, "Updates"). CI
# builds without the key and signs in a separate job.
set -eu
cd "$(dirname "$0")/.."

# Those make a build for the update test (packaging/test-update.sh), which
# trusts a throwaway key.
if [ -n "${JURY_REPLAY_TEST_UPDATE_KEY:-}${JURY_REPLAY_TEST_VERSION:-}" ]; then
    echo "JURY_REPLAY_TEST_UPDATE_KEY or JURY_REPLAY_TEST_VERSION is set: that's for the update test, not a package" >&2
    exit 1
fi

packaging/third-party-notices.sh
ffmpeg=${FFMPEG_PREFIX:-target/ffmpeg}
packaging/build-ffmpeg.sh "$ffmpeg"
ffmpeg=$(cd "$ffmpeg" && pwd)
PKG_CONFIG_PATH="$ffmpeg/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}" \
    cargo packager --release -p app -f app
app="target/packages/Jury Replay.app"
# FFmpeg must be inside the program, not a library from this computer.
if otool -L "$app/Contents/MacOS/jury-replay" | grep -E 'libav|libsw|libsrt|mbed|/opt/homebrew|/usr/local'; then
    echo "the app links libraries from this computer (above); see packaging/README.md, FFmpeg" >&2
    exit 1
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)

# The NDI library in the app's own Frameworks folder (the app looks there
# first; see crates/ndi/src/lib.rs), its third-party licences in Resources:
# with a Developer ID, everything in Frameworks must be signed code.
sdk=${NDI_SDK_DIR:-"/Library/NDI SDK for Apple"}
if [ ! -f "$sdk/lib/macOS/libndi.dylib" ]; then
    echo "NDI SDK not found in $sdk; install it from https://ndi.video/for-developers/ndi-sdk/" >&2
    exit 1
fi
mkdir -p "$app/Contents/Frameworks" "$app/Contents/Resources"
cp "$sdk/lib/macOS/libndi.dylib" "$app/Contents/Frameworks/"
cp "$sdk/licenses/libndi_licenses.txt" "$app/Contents/Resources/"
echo "bundled $(cat "$sdk/Version.txt")"

# Ad hoc; sign-macos.sh signs it properly below when there's an identity.
# The entitlements let the app use cameras on this computer (needed with
# the hardened runtime of a Developer ID signature).
codesign --force --deep --entitlements packaging/entitlements.plist -s - "$app"
codesign --verify --deep --strict "$app"

# The update: the finished app, packed with the .app folder at the top,
# which is what the updater unpacks into /Applications.
update="target/packages/Jury-Replay-$version-macos-$arch.app.tar.gz"
rm -f "$update" "$update.sig"
COPYFILE_DISABLE=1 tar -czf "$update" -C target/packages "Jury Replay.app"
dmg="target/packages/Jury-Replay-$version-macos-$arch.dmg"
packaging/make-dmg.sh "$app" "$dmg"

if [ -n "${MACOS_SIGNING_IDENTITY:-}" ]; then
    packaging/sign-macos.sh "$update"
else
    echo "built $dmg (signed ad hoc)"
fi

# Signed for updates last: the signature covers the final file.
if [ -n "${UPDATE_SIGNING_KEY:-}" ]; then
    CARGO_PACKAGER_SIGN_PRIVATE_KEY="$UPDATE_SIGNING_KEY" \
        CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD="${UPDATE_SIGNING_KEY_PASSWORD:-}" \
        cargo packager signer sign "$update"
    echo "built $update (signed)"
else
    echo "built $update (not signed for updates)"
fi
