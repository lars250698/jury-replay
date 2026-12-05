#!/usr/bin/env bash
# Signs a built macOS package with a Developer ID and has Apple notarize it,
# so macOS opens it without warnings, also offline at a venue.
#
#   MACOS_SIGNING_IDENTITY="Developer ID Application: Name (TEAMID)" \
#     packaging/sign-macos.sh target/packages/Jury-Replay-<version>-macos-arm64.app.tar.gz
#
# It takes what package-macos.sh built: the update (the app, signed ad
# hoc), and the .dmg next to it. Both are replaced by signed, notarized
# copies with Apple's ticket stapled to them: the update's app, the DMG,
# and the app inside the DMG too, because a computer without internet can't
# look the ticket up. A .sig of the update is deleted: sign the new file
# again (cargo packager signer sign, see README.md, "Updates").
#
# Notarizing needs one of:
# - an App Store Connect API key: APPLE_API_KEY_PATH (the .p8 file),
#   APPLE_API_KEY_ID and APPLE_API_ISSUER (CI uses this);
# - a stored notarytool profile: NOTARY_PROFILE, made once with
#   `xcrun notarytool store-credentials` (handy by hand);
# - SKIP_NOTARIZE=1: sign only, to try the signed app on this Mac. Other
#   computers refuse such an app, so never ship it.
set -euo pipefail

update=${1:?usage: $0 path/to/Jury-Replay-<version>-macos-<arch>.app.tar.gz}
[ -f "$update" ] || { echo "no $update" >&2; exit 1; }
update="$(cd "$(dirname "$update")" && pwd)/$(basename "$update")"
cd "$(dirname "$0")/.."
id=${MACOS_SIGNING_IDENTITY:?set MACOS_SIGNING_IDENTITY to the Developer ID Application identity}

if [ -n "${APPLE_API_KEY_PATH:-}" ]; then
    auth=(--key "$APPLE_API_KEY_PATH" --key-id "${APPLE_API_KEY_ID:?}" --issuer "${APPLE_API_ISSUER:?}")
elif [ -n "${NOTARY_PROFILE:-}" ]; then
    auth=(--keychain-profile "$NOTARY_PROFILE")
elif [ "${SKIP_NOTARIZE:-}" = 1 ]; then
    auth=()
else
    echo "no notarization credentials: set APPLE_API_KEY_PATH, APPLE_API_KEY_ID and APPLE_API_ISSUER, or NOTARY_PROFILE (or SKIP_NOTARIZE=1 to only sign)" >&2
    exit 1
fi

case $update in
    *.app.tar.gz) dmg=${update%.app.tar.gz}.dmg ;;
    *) echo "$update isn't an .app.tar.gz" >&2; exit 1 ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$update" -C "$work"
app="$work/Jury Replay.app"
[ -d "$app" ] || { echo "no Jury Replay.app in $update" >&2; exit 1; }

# Sends a file to Apple and waits for the verdict; on a refusal prints why.
notarize() {
    local file=$1 out="$work/notary.json"
    echo "notarizing $(basename "$file") (takes a few minutes)"
    xcrun notarytool submit "$file" "${auth[@]}" --wait --output-format json >"$out" || true
    local status id
    status=$(plutil -extract status raw "$out" 2>/dev/null || echo "no answer")
    id=$(plutil -extract id raw "$out" 2>/dev/null || echo "")
    if [ "$status" != Accepted ]; then
        cat "$out" >&2
        [ -n "$id" ] && xcrun notarytool log "$id" "${auth[@]}" >&2 || true
        echo "Apple didn't notarize $(basename "$file"): $status" >&2
        exit 1
    fi
}

# Inside out: the NDI library first, then the app, with the hardened
# runtime and a secure timestamp, as notarization requires. The NDI
# library has to carry this team's signature too: the hardened runtime
# only loads libraries signed by the app's own team.
for lib in "$app"/Contents/Frameworks/*.dylib; do
    codesign --force --options runtime --timestamp -s "$id" "$lib"
done
codesign --force --options runtime --timestamp --entitlements packaging/entitlements.plist -s "$id" "$app"
codesign --verify --deep --strict "$app"

if [ ${#auth[@]} -gt 0 ]; then
    ditto -c -k --keepParent "$app" "$work/app.zip"
    notarize "$work/app.zip"
    xcrun stapler staple -q "$app"
    spctl --assess --type execute -v "$app"
fi

rm -f "$update" "$update.sig"
COPYFILE_DISABLE=1 tar -czf "$update" -C "$work" "Jury Replay.app"
echo "signed $update"

packaging/make-dmg.sh "$app" "$dmg"
codesign --force --timestamp -s "$id" "$dmg"
if [ ${#auth[@]} -gt 0 ]; then
    notarize "$dmg"
    xcrun stapler staple -q "$dmg"
    spctl --assess --type open --context context:primary-signature -v "$dmg"
    echo "signed and notarized $dmg"
else
    echo "signed $dmg (NOT notarized: only for this Mac)"
fi
