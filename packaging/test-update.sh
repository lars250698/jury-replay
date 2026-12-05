#!/usr/bin/env bash
# Tests the whole update path on macOS, the way an installed app at a venue
# takes an update: builds the app twice, an "old" copy that claims to be
# version 0.0.1 and the current version as the update, signs the update
# with a throwaway key, offers it from a local web server as latest.json
# (as a release does), starts the old copy and checks that it
# - finds the update, downloads it and accepts its signature;
# - replaces itself with it and starts again by itself;
# - then is the new build, running and up to date.
#
# Usage: packaging/test-update.sh
#
# Needs what packaging/package-macos.sh needs, except the NDI SDK and
# cargo-about; it builds FFmpeg into target/ffmpeg (or FFMPEG_PREFIX) the
# first time. Both builds are made for this test only (src/update.rs,
# TEST_KEY: they trust the throwaway key and install updates without the
# button) and go to a temporary folder; it opens the app's window for a
# while. CI runs it in .github/workflows/e2e.yml ("Update").
set -euo pipefail
cd "$(dirname "$0")/.."

# The resolved path: the updater refuses to run from a path with a symlink
# in it, and macOS's temporary folder lies under /var, a symlink.
work=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/jr-update.XXXXXX")" && pwd -P)
app="$work/installed/Jury Replay.app"
exe="$app/Contents/MacOS/jury-replay"
cfg="$work/settings"
pid=""
server=""
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

stop_app() {
  [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null || true
  pkill -TERM -f "$exe" 2>/dev/null || true
  for _ in $(seq 50); do pgrep -f "$exe" >/dev/null || return 0; sleep 0.1; done
  pkill -KILL -f "$exe" 2>/dev/null || true
}
cleanup() {
  stop_app
  [ -n "$server" ] && kill "$server" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
logs() { ls "$cfg"/logs/jury-replay-*.log 2>/dev/null | sort; }
fail() {
  echo "FAIL: $*" >&2
  for f in $(logs); do
    echo "--- the app's log $f:" >&2
    cat "$f" >&2
  done
  exit 1
}
# Waits up to $2 seconds for a line matching the extended regex $1 in any
# of the app's logs.
wait_for_log() {
  local pattern=$1 secs=$2
  for _ in $(seq $((secs * 10))); do
    # shellcheck disable=SC2046 # one word per log file
    if [ -n "$(logs)" ] && grep -Eq "$pattern" $(logs); then return 0; fi
    sleep 0.1
  done
  fail "no log line matching \"$pattern\" within $secs s"
}

echo "== FFmpeg"
ffmpeg=${FFMPEG_PREFIX:-target/ffmpeg}
packaging/build-ffmpeg.sh "$ffmpeg"
ffmpeg=$(cd "$ffmpeg" && pwd)
export PKG_CONFIG_PATH="$ffmpeg/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

echo "== A throwaway update key"
cargo packager signer generate --ci --path "$work/key" --password "" >/dev/null
JURY_REPLAY_TEST_UPDATE_KEY=$(cat "$work/key.pub")
export JURY_REPLAY_TEST_UPDATE_KEY

echo "== The update: version $version"
cargo packager --release -p app -f app --out-dir "$work/new"
mkdir -p "$work/serve"
update="$work/serve/Jury-Replay-$version-macos-arm64.app.tar.gz"
COPYFILE_DISABLE=1 tar -czf "$update" -C "$work/new" "Jury Replay.app"
CARGO_PACKAGER_SIGN_PRIVATE_KEY=$(cat "$work/key") CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD="" \
  cargo packager signer sign "$update" >/dev/null
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
jq -n --arg version "$version" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg url "http://127.0.0.1:$port/$(basename "$update")" --arg sig "$(cat "$update.sig")" \
  '{version: $version, pub_date: $date, platforms: {
      "macos-aarch64": {url: $url, signature: $sig, format: "app"}}}' >"$work/serve/latest.json"

echo "== The old copy: version 0.0.1"
JURY_REPLAY_TEST_VERSION=0.0.1 cargo packager --release -p app -f app --out-dir "$work/old"
mkdir -p "$work/installed"
cp -R "$work/old/Jury Replay.app" "$work/installed/"
if cmp -s "$exe" "$work/new/Jury Replay.app/Contents/MacOS/jury-replay"; then
  fail "the old and the new build are the same program"
fi

echo "== Offering the update on port $port"
python3 -m http.server --bind 127.0.0.1 --directory "$work/serve" "$port" >"$work/server.txt" 2>&1 &
server=$!
disown "$server"

echo "== Starting the old copy"
JURY_REPLAY_UPDATE_URL="http://127.0.0.1:$port/latest.json" \
  "$exe" --config "$cfg/config.toml" --synthetic 1 --windowed >"$work/stdout.txt" 2>&1 &
pid=$!
disown "$pid" # ended on purpose below: no "Terminated" from the shell
wait_for_log "Jury Replay [0-9.]+ started" 30
wait_for_log "updates: version $version is available" 30
wait_for_log "updates: version $version installed, starting again" 60

echo "== The new version starts"
# A new log file: the app started again.
for _ in $(seq 300); do [ "$(logs | wc -l)" -ge 2 ] && break; sleep 0.1; done
[ "$(logs | wc -l)" -ge 2 ] || fail "the app didn't start again after the update"
new_log=$(logs | tail -1)
wait_for_log "updates: up to date" 30
grep -q "updates: up to date" "$new_log" || fail "the started-again app isn't up to date"
cmp -s "$exe" "$work/new/Jury Replay.app/Contents/MacOS/jury-replay" ||
  fail "the installed program isn't the update"
pgrep -f "$exe" >/dev/null || fail "the new version isn't running"
# shellcheck disable=SC2046 # one word per log file
if grep -Eq " ERROR |panic|restarted after" $(logs); then fail "errors in the log"; fi

stop_app
pid=""
for f in $(logs); do echo "== Log $f"; cat "$f"; done
echo "PASS: the old copy found, checked and installed the update, and started again as the new version"
