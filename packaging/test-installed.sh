#!/usr/bin/env bash
# Checks a finished macOS DMG the way it reaches a venue: installs the app
# from it into a temporary folder, then
# - a wrong command-line argument ends it with exit code 2, unrestarted;
# - it starts, finds the NDI library inside the app (not one installed on
#   the computer), knows it's an installed copy (so updates work), and
#   records from a test camera;
# - it runs on without errors for a few seconds.
# Then it ends the app and removes the copy. On a problem it prints the
# app's log and exits non-zero.
#
# Usage: packaging/test-installed.sh path/to/Jury-Replay-<version>-macos-arm64.dmg
#
# CI runs it on a fresh runner after packaging (.github/workflows/ci.yml,
# "Installed app"). It opens the app's window for a moment.
set -euo pipefail

dmg="${1:?usage: $0 path/to/app.dmg}"
# The resolved path: macOS's temporary folder lies under /var, a symlink,
# and the updater refuses to run from a path with a symlink in it (an app
# in /Applications has none).
work=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/jr-installed.XXXXXX")" && pwd -P)
mnt="$work/mnt"
app="$work/Jury Replay.app"
exe="$app/Contents/MacOS/jury-replay"
cfg="$work/settings"
pid=""

log_file() { ls -t "$cfg"/logs/jury-replay-*.log 2>/dev/null | head -1; }
stop_app() {
  [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null || true
  # The watcher's app process runs the same program.
  pkill -TERM -f "$exe" 2>/dev/null || true
  for _ in $(seq 50); do pgrep -f "$exe" >/dev/null || return 0; sleep 0.1; done
  pkill -KILL -f "$exe" 2>/dev/null || true
}
cleanup() {
  stop_app
  hdiutil detach -quiet "$mnt" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
fail() {
  echo "FAIL: $*" >&2
  if [ -n "$(log_file)" ]; then
    echo "--- the app's log ($(log_file)):" >&2
    cat "$(log_file)" >&2
  fi
  exit 1
}
# Waits up to $2 seconds for a log line matching the extended regex $1.
wait_for_log() {
  local pattern=$1 secs=$2
  for _ in $(seq $((secs * 10))); do
    if [ -n "$(log_file)" ] && grep -Eq "$pattern" "$(log_file)"; then return 0; fi
    if [ -n "$pid" ] && ! kill -0 "$pid" 2>/dev/null; then fail "the app ended while waiting for: $pattern"; fi
    sleep 0.1
  done
  fail "no log line matching \"$pattern\" within $secs s"
}

echo "== Installing from $(basename "$dmg")"
hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mnt" "$dmg"
cp -R "$mnt/Jury Replay.app" "$work/"
hdiutil detach -quiet "$mnt"
[ -x "$exe" ] || fail "no $exe in the DMG"
for f in Frameworks/libndi.dylib Resources/libndi_licenses.txt Resources/THIRD-PARTY-NOTICES.txt; do
  [ -f "$app/Contents/$f" ] || fail "no Contents/$f in the app"
done
codesign --verify --deep --strict "$app" || fail "the app's signature doesn't hold"
# A Developer ID build (packaging/sign-macos.sh) must also pass Gatekeeper
# with Apple's ticket stapled to it, which works offline. REQUIRE_NOTARIZED=1
# (the release's sign job) fails an ad-hoc build too.
if grep -q '^Authority=Developer ID Application' <<<"$(codesign -dvv "$app" 2>&1)"; then
  echo "== Gatekeeper (Developer ID)"
  xcrun stapler validate -q "$dmg" || fail "the DMG has no notarization ticket stapled to it"
  xcrun stapler validate -q "$app" || fail "the app has no notarization ticket stapled to it"
  spctl --assess --type open --context context:primary-signature -v "$dmg" || fail "Gatekeeper refuses the DMG"
  spctl --assess --type execute -v "$app" || fail "Gatekeeper refuses the app"
elif [ "${REQUIRE_NOTARIZED:-}" = 1 ]; then
  fail "the app isn't signed with a Developer ID"
fi

echo "== A wrong argument ends it with exit code 2"
set +e
"$exe" --no-such-argument >/dev/null 2>&1
code=$?
set -e
[ "$code" = 2 ] || fail "a wrong argument ended with exit code $code, not 2"

echo "== Starting with a test camera"
# Unreachable on purpose: only whether updates are on matters here.
JURY_REPLAY_UPDATE_URL="http://127.0.0.1:9/latest.json" \
  "$exe" --config "$cfg/config.toml" --synthetic 1 --windowed >"$work/stdout.txt" 2>&1 &
pid=$!
disown "$pid" # ended on purpose below: no "Terminated" from the shell
wait_for_log "Jury Replay [0-9.]+ started" 30
wait_for_log " NDI " 10
grep -Fq "$app/Contents/" <<<"$(grep -E " NDI " "$(log_file)")" ||
  fail "NDI didn't come from inside the app: $(grep -E ' NDI ' "$(log_file)")"
# The first look comes a few seconds after the start; it fails (nothing
# listens there), but only after the updater accepted this copy.
wait_for_log "updates: " 15
if grep -q "updates: off" "$(log_file)"; then fail "updates are off: $(grep 'updates: off' "$(log_file)")"; fi
grep -q "updates: couldn't check (.*127.0.0.1:9" "$(log_file)" ||
  fail "the update check didn't get as far as connecting: $(grep 'updates: ' "$(log_file)")"
wait_for_log "Camera 1 \(Front\): receiving" 30
wait_for_log "Camera 1 \(Front\): format 1920x1080" 10

echo "== Running on for a few seconds"
sleep 8
kill -0 "$pid" 2>/dev/null || fail "the app ended by itself"
if grep -Eq "ERROR|panic|restarted after" "$(log_file)"; then fail "errors in the log"; fi

stop_app
pid=""
echo "== Log"
cat "$(log_file)"
echo "PASS: the installed app starts, finds NDI inside itself and records"
