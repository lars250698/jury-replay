# Tests the whole update path on Windows, the way an installed app at a
# venue takes an update: builds two installers, an "old" one whose app
# claims to be version 0.0.1 and the current version as the update, signs
# the update with a throwaway key, offers it from a local web server as
# latest.json (as a release does), installs and starts the old copy and
# checks that it
# - finds the update, downloads it and accepts its signature;
# - runs the new installer, which replaces the app and starts it again;
# - then is the new build, running and up to date.
# At the end it uninstalls the app.
#
# Usage: powershell -File packaging\test-update.ps1
#
# Needs what packaging works with (packaging/README.md, "By hand": FFmpeg
# from vcpkg, NASM, cargo-packager) except the NDI SDK and cargo-about.
# Both builds are made for this test only (src/update.rs, TEST_KEY: they
# trust the throwaway key and install updates without the button). It
# replaces an installed Jury Replay of the same user and removes it at the
# end. The installer starts the new version without the old one's
# arguments, so that one uses the usual settings folder
# (%APPDATA%\jury-replay); it opens the app's window for a while. CI runs it
# in .github/workflows/e2e.yml ("Update").
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot -Parent)

$work = Join-Path ([IO.Path]::GetTempPath()) "jr-update-$PID"
$dir = Join-Path $env:LOCALAPPDATA 'Jury Replay'
$exe = Join-Path $dir 'jury-replay.exe'
$cfg = Join-Path $work 'settings'
$usualLogs = Join-Path $env:APPDATA 'jury-replay\logs'
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$script:server = $null

function Read-Shared([string]$f) {
    # The app has its log open for writing.
    $s = [IO.File]::Open($f, 'Open', 'Read', 'ReadWrite')
    try { (New-Object IO.StreamReader($s)).ReadToEnd() } finally { $s.Dispose() }
}
# The old copy's logs, and the ones the new version writes in the usual
# settings folder since this test started.
function Logs {
    $old = Get-ChildItem (Join-Path $cfg 'logs\jury-replay-*.log') -ErrorAction SilentlyContinue
    $new = Get-ChildItem (Join-Path $usualLogs 'jury-replay-*.log') -ErrorAction SilentlyContinue |
        Where-Object { $_.CreationTime -ge $script:started }
    @($old) + @($new) | Where-Object { $_ } | Sort-Object CreationTime | Select-Object -ExpandProperty FullName
}
function Log-Text { (Logs | ForEach-Object { Read-Shared $_ }) -join "`n" }
function Stop-App {
    Get-Process jury-replay -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } |
        Stop-Process -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 50; $i++) {
        if (-not (Get-Process jury-replay -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) { return }
        Start-Sleep -Milliseconds 100
    }
}
function Uninstall {
    $u = Join-Path $dir 'uninstall.exe'
    if (-not (Test-Path $u)) { return }
    Start-Process -FilePath $u -ArgumentList '/S' -Wait
    for ($i = 0; $i -lt 300 -and (Test-Path $exe); $i++) { Start-Sleep -Milliseconds 100 }
}
function Clean-Up {
    Stop-App
    if ($script:server) { Stop-Job $script:server; Remove-Job -Force $script:server }
    Uninstall
}
function Fail([string]$why) {
    Write-Host "FAIL: $why"
    foreach ($f in Logs) {
        Write-Host "--- the app's log ${f}:"
        Write-Host (Read-Shared $f)
    }
    Clean-Up
    exit 1
}
function Wait-Log([string]$pattern, [int]$secs) {
    for ($i = 0; $i -lt $secs * 10; $i++) {
        if ((Log-Text) -match $pattern) { return }
        Start-Sleep -Milliseconds 100
    }
    Fail "no log line matching `"$pattern`" within $secs s"
}
# cargo packager writes Jury Replay_<version>_x64-setup.exe into $out.
function Package([string]$out) {
    # It looks for the program in target\release unless told the target
    # a build is set to (e.g. x64 on an Arm computer).
    $target = @()
    if ($env:CARGO_BUILD_TARGET) { $target = '--target', $env:CARGO_BUILD_TARGET }
    & cargo packager --release -p app -f nsis --out-dir $out @target | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "cargo packager failed" }
    (Get-ChildItem (Join-Path $out '*_x64-setup.exe')).FullName
}
# The program the last build made.
function Built-Exe {
    Get-ChildItem target -Recurse -Depth 3 -Filter jury-replay.exe | Where-Object { $_.FullName -match '\\release\\' } |
        Sort-Object LastWriteTime | Select-Object -Last 1 -ExpandProperty FullName
}

if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Path $work, "$work\serve" | Out-Null

Write-Host "== A throwaway update key"
& cargo packager signer generate --ci --path "$work\key" '--password=' | Out-Null
if ($LASTEXITCODE -ne 0) { throw "couldn't make a key" }
$env:JURY_REPLAY_TEST_UPDATE_KEY = (Get-Content "$work\key.pub" -Raw).Trim()

Write-Host "== The update: version $version"
$update = Join-Path "$work\serve" "Jury-Replay-$version-windows-x64-setup.exe"
Move-Item (Package "$work\new") $update
$newExe = Join-Path $work 'new.exe'
Copy-Item (Built-Exe) $newExe
& cargo packager signer sign -k "$work\key" '--password=' $update | Out-Null
if ($LASTEXITCODE -ne 0) { throw "couldn't sign the update" }
$port = Get-Random -Minimum 20000 -Maximum 60000
$prefix = "http://127.0.0.1:$port/"
@{
    version = $version
    pub_date = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    platforms = @{
        'windows-x86_64' = @{ url = "$prefix$(Split-Path $update -Leaf)"; signature = (Get-Content "$update.sig" -Raw).Trim(); format = 'nsis' }
    }
} | ConvertTo-Json -Depth 4 | Set-Content -Encoding ascii "$work\serve\latest.json"

Write-Host "== The old copy: version 0.0.1"
$env:JURY_REPLAY_TEST_VERSION = '0.0.1'
$oldSetup = Package "$work\old"
Remove-Item Env:\JURY_REPLAY_TEST_VERSION
Stop-App
$p = Start-Process -FilePath $oldSetup -ArgumentList '/S' -PassThru -Wait
if ($p.ExitCode -ne 0) { Fail "the old installer ended with exit code $($p.ExitCode)" }
if (-not (Test-Path $exe)) { Fail "no $exe after installing" }
$oldHash = (Get-FileHash $exe).Hash
if ($oldHash -eq (Get-FileHash $newExe).Hash) { Fail "the old and the new build are the same program" }

Write-Host "== Offering the update on port $port"
$script:server = Start-Job -ArgumentList $prefix, "$work\serve" -ScriptBlock {
    param($prefix, $root)
    $l = New-Object Net.HttpListener
    $l.Prefixes.Add($prefix)
    $l.Start()
    while ($true) {
        $c = $l.GetContext()
        $f = Join-Path $root ([Uri]::UnescapeDataString($c.Request.Url.AbsolutePath.TrimStart('/')))
        if (Test-Path $f -PathType Leaf) {
            $bytes = [IO.File]::ReadAllBytes($f)
            $c.Response.ContentLength64 = $bytes.Length
            $c.Response.OutputStream.Write($bytes, 0, $bytes.Length)
        } else {
            $c.Response.StatusCode = 404
        }
        $c.Response.Close()
    }
}
for ($i = 0; $i -lt 100; $i++) {
    try { $null = Invoke-WebRequest -UseBasicParsing "${prefix}latest.json"; break } catch { Start-Sleep -Milliseconds 100 }
}

Write-Host "== Starting the old copy"
$script:started = Get-Date
$env:JURY_REPLAY_UPDATE_URL = "${prefix}latest.json"
$null = Start-Process -FilePath $exe -PassThru -ArgumentList '--config', "`"$cfg\config.toml`"", '--synthetic', '1', '--windowed' `
    -RedirectStandardError "$work\stderr.txt" -RedirectStandardOutput "$work\stdout.txt"
Wait-Log 'Jury Replay [0-9.]+ started' 30
Wait-Log "updates: version $([regex]::Escape($version)) is available" 30
Wait-Log "updates: installing version $([regex]::Escape($version))" 10

Write-Host "== The new version starts"
# The installer closes the app, replaces it and starts it again: a log in
# the usual settings folder.
for ($i = 0; $i -lt 1200; $i++) {
    $relaunched = Get-ChildItem (Join-Path $usualLogs 'jury-replay-*.log') -ErrorAction SilentlyContinue |
        Where-Object { $_.CreationTime -ge $script:started }
    if ($relaunched) { break }
    Start-Sleep -Milliseconds 100
}
if (-not $relaunched) { Fail "the app didn't start again after the update" }
# Without the old copy's address it looks at GitHub's latest release, which
# is this version or nothing (no internet): either way nothing to install.
Wait-Log "updates: (up to date|couldn't check)" 30
if ((Get-FileHash $exe).Hash -ne (Get-FileHash $newExe).Hash) { Fail "the installed program isn't the update" }
if (-not (Get-Process jury-replay -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) {
    Fail "the new version isn't running"
}
if ((Log-Text) -cmatch ' ERROR |panic|restarted after') { Fail "errors in the log" }
foreach ($f in Logs) {
    Write-Host "== Log $f"
    Write-Host (Read-Shared $f)
}
Clean-Up
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
Write-Host "PASS: the old copy found, checked and installed the update, and started again as the new version"
