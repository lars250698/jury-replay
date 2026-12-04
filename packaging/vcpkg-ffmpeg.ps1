# Windows: builds the FFmpeg libraries Jury Replay links statically for
# network streams (RTSP, SRT, RTMP), with vcpkg: FFmpeg's libavformat,
# libavcodec, libavutil and libswscale (all of FFmpeg's own decoders,
# demuxers and protocols) plus SRT (with OpenSSL), in the versions
# packaging/vcpkg/vcpkg.json pins. LGPL; no GPL parts. vcpkg comes with the
# GitHub runners (and Visual Studio); elsewhere set VCPKG_ROOT. Then build
# with:
#
#   cargo build --release -p app --features bundled-ffmpeg
#
# The script sets VCPKG_ROOT and VCPKGRS_TRIPLET for the following CI steps
# (GITHUB_ENV), which is how ffmpeg-sys-next finds the libraries. With
# -Installed it only does that: CI restored the libraries from its cache.
param([switch] $Installed)
$ErrorActionPreference = 'Stop'
$root = if ($env:VCPKG_ROOT) { $env:VCPKG_ROOT } else { $env:VCPKG_INSTALLATION_ROOT }
if (-not $root -or -not (Test-Path (Join-Path $root 'vcpkg.exe'))) {
    throw "vcpkg not found; set VCPKG_ROOT (https://vcpkg.io)"
}
# Static libraries, with the same C runtime (DLL) as Rust programs use, and
# release builds only: packaging/vcpkg/triplets.
$triplet = 'x64-windows-static-md-release'
# The versions are pinned in packaging/vcpkg/vcpkg.json: a commit of
# microsoft/vcpkg that vcpkg fetches as a git registry. The computer's own
# vcpkg checkout only provides the vcpkg program; its ports may be older.
$manifest = Join-Path $PSScriptRoot 'vcpkg'
# Installed where vcpkg installs without a manifest, which is where
# ffmpeg-sys-next looks (VCPKG_ROOT\installed\<triplet>).
if (-not $Installed) {
    & (Join-Path $root 'vcpkg.exe') install --triplet $triplet --clean-after-build `
        "--x-manifest-root=$manifest" "--x-install-root=$(Join-Path $root 'installed')"
    if ($LASTEXITCODE -ne 0) { throw "vcpkg couldn't build FFmpeg" }
}
if ($env:GITHUB_ENV) {
    "VCPKG_ROOT=$root" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
    "VCPKGRS_TRIPLET=$triplet" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
} else {
    $env:VCPKG_ROOT = $root
    $env:VCPKGRS_TRIPLET = $triplet
}
Write-Host "FFmpeg ready in $root\installed\$triplet"
