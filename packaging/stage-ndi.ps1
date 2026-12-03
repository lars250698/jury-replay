# Copies the NDI library and its third-party licences from the installed
# NDI 6 SDK into target\ndi\, from where the Windows installer picks them up
# (see crates/app/Cargo.toml, resources). Run before `cargo packager`:
#
#   powershell -File packaging\stage-ndi.ps1
#
# Fails if the SDK isn't installed, so no installer is built without NDI.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$sdk = Join-Path $env:ProgramFiles 'NDI\NDI 6 SDK'
$bin = Join-Path $sdk 'Bin\x64'
$dll = Join-Path $bin 'Processing.NDI.Lib.x64.dll'
if (-not (Test-Path $dll)) {
    throw "NDI 6 SDK not found ($dll missing). Install it from https://ndi.video/for-developers/ndi-sdk/"
}
# NDI asks for its licence file to sit next to the library.
$lic = Get-ChildItem -Path $sdk -Recurse -Filter 'Processing.NDI.Lib.Licenses.txt' | Select-Object -First 1
if (-not $lic) {
    throw "Processing.NDI.Lib.Licenses.txt not found in $sdk"
}
$out = Join-Path $root 'target\ndi'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Path $out | Out-Null
Copy-Item $dll $out
Copy-Item $lic.FullName $out
$version = (Get-Item $dll).VersionInfo.ProductVersion
Write-Host "staged NDI $version from $sdk into $out"
