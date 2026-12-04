#!/bin/sh
# Writes target/notices/THIRD-PARTY-NOTICES.txt: the licences of the other
# people's code inside the app (libjpeg-turbo, FFmpeg with SRT and its TLS
# library, and the Rust libraries), which
# the installers carry next to the program (see crates/app/Cargo.toml,
# resources). package-macos.sh runs it; CI runs it before the Windows
# installer. Needs cargo-about (cargo install cargo-about --locked --features cli).
#
#   packaging/third-party-notices.sh
#
# The Rust part comes from about.toml (accepted licences, targets) and the
# template next to this script. NDI isn't in here: its licences ship next
# to the NDI library, and the licence agreement covers it.
set -eu
cd "$(dirname "$0")/.."
out=target/notices/THIRD-PARTY-NOTICES.txt
mkdir -p target/notices
rust=$(mktemp)
trap 'rm -f "$rust"' EXIT
cargo about generate --fail -m crates/app/Cargo.toml packaging/third-party-notices.hbs -o "$rust"
{
    cat <<'TEXT'
JURY REPLAY - THIRD-PARTY NOTICES

Jury Replay contains software written by other people, used under the
licences below. Jury Replay itself is under the MIT licence; the NDI
runtime library comes with its own licence files and is covered by the
licence agreement.

The source code of each Rust library is available on crates.io
(https://crates.io/crates/NAME), libjpeg-turbo's at https://libjpeg-turbo.org.

================================================================================
TEXT
    cat packaging/licences/libjpeg-turbo.txt
    echo
    echo "================================================================================"
    cat packaging/licences/ffmpeg.txt
    for f in FFmpeg-LGPLv3 GPLv3 SRT-MPL-2.0 Apache-2.0-mbedTLS; do
        echo
        echo "--------------------------------------------------------------------------------"
        echo "$f"
        echo
        cat "packaging/licences/$f.txt"
    done
    echo
    echo "================================================================================"
    echo "Rust libraries"
    cat "$rust"
} > "$out"
echo "wrote $out"
