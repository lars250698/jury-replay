# Checks a finished Windows installer the way it reaches a venue: installs
# it silently for the current user, then
# - the NDI library and the notices sit next to the program;
# - a wrong command-line argument ends it with exit code 2, unrestarted;
# - it starts, loads NDI from its own folder (not one installed on the
#   computer), knows it's an installed copy (so updates work), and records
#   from a test camera;
# - it runs on without errors for a few seconds.
# Then it ends the app and uninstalls it, and checks nothing is left. On a
# problem it prints the app's log and exits non-zero.
#
# Usage: powershell -File packaging\test-installed.ps1 path\to\Jury-Replay-<version>-windows-x64-setup.exe
#
# It replaces an installed Jury Replay of the same user, and removes it at
# the end. CI runs it on a fresh runner after packaging
# (.github/workflows/ci.yml, "Installed app"). It opens the app's window
# for a moment.
param([Parameter(Mandatory = $true)][string]$Setup)
$ErrorActionPreference = 'Stop'

$Setup = (Resolve-Path $Setup).Path
$dir = Join-Path $env:LOCALAPPDATA 'Jury Replay'
$exe = Join-Path $dir 'jury-replay.exe'
$work = Join-Path ([IO.Path]::GetTempPath()) "jr-installed-$PID"
$cfg = Join-Path $work 'settings'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
$script:app = $null

function Log-File {
    Get-ChildItem (Join-Path $cfg 'logs\jury-replay-*.log') -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime | Select-Object -Last 1 -ExpandProperty FullName
}
function Log-Text {
    $f = Log-File
    if (-not $f) { return '' }
    # The app has the file open for writing.
    $s = [IO.File]::Open($f, 'Open', 'Read', 'ReadWrite')
    try { (New-Object IO.StreamReader($s)).ReadToEnd() } finally { $s.Dispose() }
}
function Stop-App {
    # The watcher and the app it watches run the same program.
    Get-Process jury-replay -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } |
        Stop-Process -Force -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 50; $i++) {
        if (-not (Get-Process jury-replay -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) { return }
        Start-Sleep -Milliseconds 100
    }
}
function Fail([string]$why) {
    Write-Host "FAIL: $why"
    $f = Log-File
    if ($f) {
        Write-Host "--- the app's log ($f):"
        Write-Host (Log-Text)
    }
    Stop-App
    exit 1
}
# Waits up to $secs seconds for a log line matching the regex $pattern.
function Wait-Log([string]$pattern, [int]$secs) {
    for ($i = 0; $i -lt $secs * 10; $i++) {
        if ((Log-Text) -match $pattern) { return }
        if ($script:app -and $script:app.HasExited) { Fail "the app ended while waiting for: $pattern" }
        Start-Sleep -Milliseconds 100
    }
    Fail "no log line matching `"$pattern`" within $secs s"
}
function Log-Line([string]$pattern) {
    (Log-Text) -split "`r?`n" | Where-Object { $_ -match $pattern } | Select-Object -First 1
}

if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Path $work | Out-Null

Write-Host "== Installing $(Split-Path $Setup -Leaf)"
Stop-App
$p = Start-Process -FilePath $Setup -ArgumentList '/S' -PassThru -Wait
if ($p.ExitCode -ne 0) { Fail "the installer ended with exit code $($p.ExitCode)" }
if (-not (Test-Path $exe)) { Fail "no $exe after installing" }
foreach ($f in 'Processing.NDI.Lib.x64.dll', 'Processing.NDI.Lib.Licenses.txt', 'THIRD-PARTY-NOTICES.txt', 'uninstall.exe') {
    if (-not (Test-Path (Join-Path $dir $f))) {
        Fail "$f isn't next to the program; installed: $((Get-ChildItem $dir).Name -join ', ')"
    }
}
if (-not (Get-ItemProperty $uninstallKey -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq 'Jury Replay' })) {
    Fail "Jury Replay isn't in the list of installed programs"
}

Write-Host "== A wrong argument ends it with exit code 2"
$p = Start-Process -FilePath $exe -ArgumentList '--no-such-argument' -PassThru -Wait -WindowStyle Hidden
if ($p.ExitCode -ne 2) { Fail "a wrong argument ended with exit code $($p.ExitCode), not 2" }

Write-Host "== Starting with a test camera"
# Unreachable on purpose: only whether updates are on matters here. NDI
# from the SDK or NDI Tools must not be what's found.
$env:JURY_REPLAY_UPDATE_URL = 'http://127.0.0.1:9/latest.json'
Remove-Item Env:\JURY_REPLAY_NDI_LIB -ErrorAction SilentlyContinue
$script:app = Start-Process -FilePath $exe -PassThru `
    -ArgumentList '--config', "`"$cfg\config.toml`"", '--synthetic', '1', '--windowed' `
    -RedirectStandardError (Join-Path $work 'stderr.txt') -RedirectStandardOutput (Join-Path $work 'stdout.txt')
Wait-Log 'Jury Replay [0-9.]+ started' 30
Wait-Log ' NDI ' 10
$ndi = Log-Line ' NDI '
if (-not $ndi.Contains("$dir\Processing.NDI.Lib.x64.dll")) { Fail "NDI didn't come from the program's folder: $ndi" }
# The first look comes a few seconds after the start; it fails (nothing
# listens there), but only after the updater accepted this copy.
Wait-Log 'updates: ' 15
if ((Log-Text) -match 'updates: off') { Fail "updates are off: $(Log-Line 'updates: off')" }
if ((Log-Text) -notmatch "updates: couldn't check \(.*127\.0\.0\.1:9") {
    Fail "the update check didn't get as far as connecting: $(Log-Line 'updates: ')"
}
Wait-Log 'Camera 1 \(Front\): receiving' 30
Wait-Log 'Camera 1 \(Front\): format 1920x1080' 10

Write-Host "== Running on for a few seconds"
Start-Sleep -Seconds 8
if ($script:app.HasExited) { Fail "the app ended by itself" }
if ((Log-Text) -cmatch ' ERROR |panic|restarted after') { Fail "errors in the log" }
Stop-App
$script:app = $null
Write-Host "== Log"
Write-Host (Log-Text)

Write-Host "== Uninstalling"
$p = Start-Process -FilePath (Join-Path $dir 'uninstall.exe') -ArgumentList '/S' -PassThru -Wait
if ($p.ExitCode -ne 0) { Fail "the uninstaller ended with exit code $($p.ExitCode)" }
# The uninstaller copies itself away and carries on from there.
for ($i = 0; $i -lt 300 -and (Test-Path $exe); $i++) { Start-Sleep -Milliseconds 100 }
if (Test-Path $exe) { Fail "the program is still there after uninstalling" }
if (Get-ItemProperty $uninstallKey -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -eq 'Jury Replay' }) {
    Fail "Jury Replay is still in the list of installed programs"
}
Remove-Item -Recurse -Force $work
Write-Host "PASS: the installed app starts, loads NDI from its own folder and records; it uninstalls cleanly"
