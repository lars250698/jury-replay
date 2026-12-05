#!/bin/sh
# Packs "Jury Replay.app" into the disk image people install from: the app,
# a shortcut to Applications to drag it to, and the licence agreement.
#
#   packaging/make-dmg.sh path/to/Jury\ Replay.app path/to/out.dmg
#
# Used by package-macos.sh and sign-macos.sh.
set -eu
app=$1
dmg=$2
licence="$(cd "$(dirname "$0")" && pwd)/licence-agreement.txt"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
cp "$licence" "$stage/Licence Agreement.txt"
rm -f "$dmg"
hdiutil create -quiet -volname "Jury Replay" -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
