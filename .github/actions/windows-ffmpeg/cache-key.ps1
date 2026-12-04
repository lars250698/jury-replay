# Tidies vcpkg's cache of built packages before it is saved and writes two
# lines for GITHUB_OUTPUT (action.yml):
#
#   key=vcpkg-ffmpeg-<hash>       the packages installed in this job
#   contents=vcpkg-ffmpeg-<hash>  every package left in the cache
#
# The cache also holds packages built on other kinds of runner; those are
# removed once they are older than -MaxAgeDays.
param(
    [Parameter(Mandatory)] [string] $StatusFile,
    [Parameter(Mandatory)] [string] $CacheDir,
    [int] $MaxAgeDays = 14
)
$ErrorActionPreference = 'Stop'

function Get-ShortHash([string[]] $lines) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $bytes = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($lines -join "`n"))
    (-join ($bytes | ForEach-Object { $_.ToString('x2') })).Substring(0, 16)
}

# vcpkg's status file has one paragraph per package; its cached build is
# <cache>/<first two characters>/<Abi>.zip.
$status = Get-Content -Raw $StatusFile
$abis = @($status -split '(\r?\n){2,}' |
    Where-Object { $_ -match '(?m)^Status: install ok installed' -and $_ -match '(?m)^Abi: ([0-9a-f]+)' } |
    ForEach-Object { [regex]::Match($_, '(?m)^Abi: ([0-9a-f]+)').Groups[1].Value } |
    Sort-Object -Unique)
if ($abis.Count -eq 0) { throw "No installed packages found in vcpkg's status file" }

$installed = @{}; $abis | ForEach-Object { $installed["$_.zip"] = $true }
$oldest = (Get-Date).AddDays(-$MaxAgeDays)
Get-ChildItem $CacheDir -Recurse -File |
    Where-Object { -not $installed.ContainsKey($_.Name) -and $_.LastWriteTime -lt $oldest } |
    ForEach-Object {
        # Write-Host: not part of the output lines.
        Write-Host "Removing old package $($_.Name)"
        Remove-Item $_.FullName
    }
$files = @(Get-ChildItem $CacheDir -Recurse -File | ForEach-Object { $_.Name } | Sort-Object -Unique)

"key=vcpkg-ffmpeg-$(Get-ShortHash $abis)"
"contents=vcpkg-ffmpeg-$(Get-ShortHash $files)"
