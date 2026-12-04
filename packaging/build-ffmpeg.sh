#!/bin/sh
# Builds the FFmpeg libraries Jury Replay links into the macOS app for
# network streams (RTSP, SRT, RTMP): FFmpeg with only what receiving and
# decoding those needs, plus libsrt (SRT) and mbedTLS (encryption for SRT,
# rtmps:// and rtsps://). Static libraries, so the app carries no extra
# dylibs. LGPL (v3, because of mbedTLS's Apache licence); no GPL parts.
#
#   packaging/build-ffmpeg.sh [PREFIX]        (default: target/ffmpeg)
#
# Needs: cmake and pkg-config (brew install cmake pkgconf) and Xcode's
# command line tools. Skips the work if PREFIX already holds this exact
# build. Use it for builds:
#
#   PKG_CONFIG_PATH=$PWD/target/ffmpeg/lib/pkgconfig \
#       cargo build --release -p app --features bundled-ffmpeg
#
# package-macos.sh does this by itself. Without bundled-ffmpeg the app links
# whatever FFmpeg pkg-config finds (Homebrew's, which has no SRT).
set -eu
cd "$(dirname "$0")/.."

FFMPEG=9.1
FFMPEG_SHA=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
SRT=1.5.7
SRT_SHA=017cd1e437ef2073a4dd10ddf7b55e86bc3d6ebac0393d13bd22f6a57055d32b
MBEDTLS=3.6.8
MBEDTLS_SHA=bc54b818e87f49c0b3281dd85d24adaede0e63b4e822e3fbd49c005a38b9595b
# Change when the configuration below changes, to force a rebuild.
RECIPE="ffmpeg-$FFMPEG srt-$SRT mbedtls-$MBEDTLS r3"

prefix=${1:-target/ffmpeg}
mkdir -p "$prefix"
prefix=$(cd "$prefix" && pwd)
if [ "$(cat "$prefix/recipe.txt" 2>/dev/null)" = "$RECIPE" ]; then
    echo "FFmpeg already built in $prefix ($RECIPE)"
    exit 0
fi
for tool in cmake pkg-config; do
    command -v "$tool" >/dev/null || { echo "$tool is missing (brew install cmake pkgconf)" >&2; exit 1; }
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
jobs=$(sysctl -n hw.ncpu)
export MACOSX_DEPLOYMENT_TARGET=13.0 # as the app (crates/app/Cargo.toml)

fetch() { # url sha256 file
    curl -fsSL -o "$work/$3" "$1"
    echo "$2  $work/$3" | shasum -a 256 -c - >/dev/null || { echo "checksum mismatch: $1" >&2; exit 1; }
    tar -xf "$work/$3" -C "$work"
}
fetch "https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-$MBEDTLS/mbedtls-$MBEDTLS.tar.bz2" "$MBEDTLS_SHA" mbedtls.tar.bz2
fetch "https://github.com/Haivision/srt/archive/refs/tags/v$SRT.tar.gz" "$SRT_SHA" srt.tar.gz
fetch "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz" "$FFMPEG_SHA" ffmpeg.tar.xz

rm -rf "$prefix"/*
echo "== mbedTLS $MBEDTLS"
cmake -S "$work/mbedtls-$MBEDTLS" -B "$work/mbedtls-build" -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$prefix" -DENABLE_PROGRAMS=OFF -DENABLE_TESTING=OFF \
    -DUSE_SHARED_MBEDTLS_LIBRARY=OFF -DUSE_STATIC_MBEDTLS_LIBRARY=ON >/dev/null
cmake --build "$work/mbedtls-build" -j "$jobs" >/dev/null
cmake --install "$work/mbedtls-build" >/dev/null

echo "== SRT $SRT"
cmake -S "$work/srt-$SRT" -B "$work/srt-build" -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_PREFIX_PATH="$prefix" \
    -DENABLE_SHARED=OFF -DENABLE_STATIC=ON -DENABLE_APPS=OFF -DENABLE_CXX_DEPS=ON \
    -DENABLE_STDCXX_SYNC=ON \
    -DUSE_ENCLIB=mbedtls -DMBEDTLS_PREFIX="$prefix" >/dev/null
cmake --build "$work/srt-build" -j "$jobs" >/dev/null
cmake --install "$work/srt-build" >/dev/null

echo "== FFmpeg $FFMPEG"
(
    cd "$work/ffmpeg-$FFMPEG"
    PKG_CONFIG_PATH="$prefix/lib/pkgconfig" ./configure \
        --prefix="$prefix" --pkg-config-flags=--static \
        --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib" \
        --enable-static --disable-shared --disable-programs --disable-doc \
        --disable-autodetect --enable-pthreads \
        --enable-version3 --disable-gpl --disable-nonfree \
        --disable-everything --disable-avdevice --disable-avfilter --disable-swresample \
        --enable-avcodec --enable-avformat --enable-swscale --enable-network \
        --enable-libsrt --enable-mbedtls \
        --enable-protocol=tcp,udp,rtp,libsrt,rtmp,rtmps,tls \
        --enable-demuxer=rtsp,sdp,rtp,flv,live_flv,mpegts,h264,hevc \
        --enable-decoder=h264,hevc,mjpeg,mpeg2video,mpeg4 \
        --enable-parser=h264,hevc,mjpeg,mpegvideo,mpeg4video \
        --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb >"$work/configure.log" ||
        { tail -30 "$work/configure.log" ffbuild/config.log >&2; exit 1; }
    make -j "$jobs" >/dev/null
    make install >/dev/null
)
for p in srt libavformat; do
    grep -q "^Libs.private" "$prefix/lib/pkgconfig/$p.pc" || { echo "no $p.pc" >&2; exit 1; }
done
echo "$RECIPE" >"$prefix/recipe.txt"
# Rust copies static libraries into the crate that links them, and cargo
# doesn't notice when they change: without this, builds would go on using
# the previous FFmpeg until ffmpeg-sys-next happened to rebuild.
cargo clean -q -p ffmpeg-sys-next
cargo clean -q --release -p ffmpeg-sys-next
echo "built $RECIPE into $prefix"
