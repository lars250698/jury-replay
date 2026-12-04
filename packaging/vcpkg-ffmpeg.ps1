# Windows: builds the FFmpeg libraries Jury Replay links statically for
# network streams (RTSP, SRT, RTMP), with vcpkg: FFmpeg's libavformat,
# libavcodec, libavutil and libswscale plus SRT (with OpenSSL), in the
# versions packaging/vcpkg/vcpkg.json pins. LGPL; no GPL parts. vcpkg comes with the GitHub runners (and Visual Studio); elsewhere
# set VCPKG_ROOT. Then build with:
#
#   cargo build --release -p app --features bundled-ffmpeg
#
# The script sets VCPKG_ROOT and VCPKGRS_TRIPLET for the following CI steps
# (GITHUB_ENV), which is how ffmpeg-sys-next finds the libraries.
$ErrorActionPreference = 'Stop'
$root = if ($env:VCPKG_ROOT) { $env:VCPKG_ROOT } else { $env:VCPKG_INSTALLATION_ROOT }
if (-not $root -or -not (Test-Path (Join-Path $root 'vcpkg.exe'))) {
    throw "vcpkg not found; set VCPKG_ROOT (https://vcpkg.io)"
}
# Static libraries, with the same C runtime (DLL) as Rust programs use.
$triplet = 'x64-windows-static-md'
# The versions are pinned in packaging/vcpkg/vcpkg.json (builtin-baseline),
# whatever vcpkg the computer has. That commit must be in vcpkg's history.
$manifest = Join-Path $PSScriptRoot 'vcpkg'
$baseline = (Get-Content -Raw (Join-Path $manifest 'vcpkg.json') | ConvertFrom-Json).'builtin-baseline'
# (--quiet: no error text, which Windows PowerShell would turn into an error.)
git -C $root rev-parse --quiet --verify "$baseline^{commit}" | Out-Null
if ($LASTEXITCODE -ne 0) {
    git -C $root fetch --quiet origin $baseline
    if ($LASTEXITCODE -ne 0) { throw "vcpkg in $root doesn't have commit $baseline and couldn't fetch it" }
}
# Installed where vcpkg installs without a manifest, which is where
# ffmpeg-sys-next looks (VCPKG_ROOT\installed\<triplet>).
& (Join-Path $root 'vcpkg.exe') install --triplet $triplet --clean-after-build `
    "--x-manifest-root=$manifest" "--x-install-root=$(Join-Path $root 'installed')"
if ($LASTEXITCODE -ne 0) { throw "vcpkg couldn't build FFmpeg" }
if ($env:GITHUB_ENV) {
    "VCPKG_ROOT=$root" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
    "VCPKGRS_TRIPLET=$triplet" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
} else {
    $env:VCPKG_ROOT = $root
    $env:VCPKGRS_TRIPLET = $triplet
}
Write-Host "FFmpeg ready in $root\installed\$triplet"
