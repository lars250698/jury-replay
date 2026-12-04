#!/bin/sh
# Sets a new version for a release (the Deploy workflow runs it; see
# packaging/README.md, "Making a release"):
#
#   packaging/bump-version.sh 0.5.0        (a leading "v" is fine too)
#
# The new version must be exactly one step up from the one in Cargo.toml:
# the next major (1.0.0), minor (0.5.0) or patch (0.4.2) version, written
# as plain MAJOR.MINOR.PATCH, and must not be tagged yet. Then writes it
# into Cargo.toml ([workspace.package] version) and Cargo.lock, and nothing
# else.
set -eu
cd "$(dirname "$0")/.."

fail() { echo "$*" >&2; exit 1; }

[ $# -eq 1 ] || fail "usage: packaging/bump-version.sh NEW_VERSION"
new=${1#v}
old=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
number='(0|[1-9][0-9]*)'
plain="^$number\\.$number\\.$number\$"
echo "$old" | grep -Eq "$plain" || fail "Cargo.toml's version \"$old\" isn't MAJOR.MINOR.PATCH"
echo "$new" | grep -Eq "$plain" ||
    fail "\"$1\" isn't a version like 1.2.3 (MAJOR.MINOR.PATCH, no leading zeros or suffix)"

IFS=. read -r major minor patch <<EOF
$old
EOF
next_major="$((major + 1)).0.0"
next_minor="$major.$((minor + 1)).0"
next_patch="$major.$minor.$((patch + 1))"
case $new in
    "$next_major" | "$next_minor" | "$next_patch") ;;
    *) fail "$new doesn't follow $old: the next version is $next_major, $next_minor or $next_patch" ;;
esac

if git rev-parse -q --verify "refs/tags/v$new" >/dev/null; then
    fail "the tag v$new already exists"
fi

# Only the first "version =" line at the start of a line: [workspace.package].
awk -v old="version = \"$old\"" -v new="version = \"$new\"" \
    '!done && $0 == old { $0 = new; done = 1 } { print }' Cargo.toml >Cargo.toml.new
mv Cargo.toml.new Cargo.toml
# The workspace's own crates take the new version; dependencies stay.
cargo update --workspace --quiet
echo "version $old -> $new"
