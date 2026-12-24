#!/usr/bin/env pwsh
# Build, release-check and package the Windows builds: a portable zip and a per-user setup.exe.
# The checks are scripts/release-check.sh's: no debug-only or test-mode name in a shipped binary,
# inbox --version says it may open the real profile, and the test mode's switches are refused
# before anything is made. The packages are unsigned and need no administrator.
[CmdletBinding()]
param(
    [switch]$AllowDirty,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($env:OS -ne 'Windows_NT') { throw 'Windows is required' }
# Like bundle-mac.sh's nice -n 19: a build started from a terminal must not starve the machine.
(Get-Process -Id $PID).PriorityClass = [System.Diagnostics.ProcessPriorityClass]::BelowNormal

$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $root

function Get-Revision {
    if (-not (Test-Path -LiteralPath (Join-Path $root '.git'))) { return 'unknown' }
    $head = (& git rev-parse --verify HEAD) -join [char]10
    if ($LASTEXITCODE -ne 0) { throw 'Not a Git checkout: git rev-parse HEAD failed.' }
    $status = @(& git status --porcelain=v1 --untracked-files=all)
    if ($LASTEXITCODE -ne 0) { throw 'git status failed.' }
    $head = $head.Trim()
    if ($status.Count -gt 0) {
        if (-not $AllowDirty) { throw 'Dirty worktree; commit changes or pass -AllowDirty.' }
        return "$head-dirty"
    }
    return $head
}
$stamp = Get-Revision

$metadata = (& cargo metadata --locked --no-deps --format-version 1 | Out-String)
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
$package = ($metadata | ConvertFrom-Json).packages | Where-Object { $_.name -eq 'inbox-desktop' } | Select-Object -First 1
if ($null -eq $package) { throw 'Cargo has no inbox-desktop package.' }
$version = if ($env:CRYPT_RELEASE_VERSION) { $env:CRYPT_RELEASE_VERSION } else { $package.version }

$target = if ([string]::IsNullOrEmpty($env:CARGO_TARGET_DIR)) { Join-Path $root 'target' } else { $env:CARGO_TARGET_DIR }
New-Item -ItemType Directory -Force -Path $target | Out-Null
$bindir = Join-Path $target 'release'
if (-not $SkipBuild) {
    & cargo build --locked --release -p inbox-desktop -p inboxctl --no-default-features
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed.' }
}
if ((Get-Revision) -ne $stamp) { throw 'Worktree changed during the build; retry' }

$gui = Join-Path $bindir 'inbox.exe'
$ctl = Join-Path $bindir 'inboxctl.exe'
foreach ($exe in @($gui, $ctl)) {
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "Missing $exe; run without -SkipBuild or check CARGO_TARGET_DIR."
    }
}

# Kept equal to scripts/release-check.sh's debug_only and lab_only.
$debugOnly = 'INBOX_TEST_KEYCHAIN INBOX_TEST_KEYCHAIN_LOG INBOX_TEST_CREDENTIAL_LOG INBOX_TEST_PICTURE_HOST INBOX_KEYS_RUNE INBOX_KEYS_TRACE INBOX_TEST_ALERT_PNG INBOX_TEST_ALERT_ANSWERS INBOX_TEST_UNREPAIRABLE INBOX_TEST_CANNOT INBOX_TEST_CHECKING_HEADLESS INBOX_TEST_QUICKLOOK INBOX_TEST_ATTACH INBOX_TEST_WAKE INBOX_TEST_PANIC INBOX_TEST_FRONT INBOX_TEST_SAVE_TO INBOX_TEST_PRINT INBOX_TEST_LOGIN INBOX_TEST_REPAIR_PAUSE_MS' -split ' '
$labOnly = 'INBOX_FIXTURE_CA INBOX_FIXTURE_NETWORK INBOX_FIXTURE_BROWSER INBOX_FIXTURE_CAP INBOX_GOOGLE_API_BASE INBOX_GOOGLE_OAUTH_CONFIG INBOX_MS_AUTHORITY INBOX_MS_IMAP INBOX_MS_SMTP INBOX_POLL_SECS INBOX_DEMO INBOX_NOW INBOX_HOUR12 INBOX_REGION INBOX_CLOCK_FILE INBOX_TEST_DISCOVERY INBOX_TEST_KEYCHAIN_ASK INBOX_TEST_KEYCHAIN_FAIL INBOX_TEST_NATIVE_PATH INBOX_TEST_NO_BATCH INBOX_TEST_TIMING INBOX_TEST_BATCH_WAITED INBOX_TEST_NO_MOVEDKIM INBOX_TEST_QUOTA_SCALE INBOX_TEST_SCRUB_NOW INBOX_TEST_SEND_GATE INBOX_TEST_LINGER_MS' -split ' '

# The Mac release check reads strings; here the raw bytes are read as Latin-1, one character per
# byte. A name counts when what follows it cannot continue it ("INBOX_TEST_PICTURE_HOSTINBOX_METRICS"
# still counts: the two literals ran together), as scripts/release-check.sh's grep does.
function Test-NameBoundary([string]$Text, [int]$At) {
    if ($At -ge $Text.Length) { return $true }
    if (($Text.Length - $At) -ge 6 -and $Text.Substring($At, 6) -eq 'INBOX_') { return $true }
    if (($Text.Length - $At) -ge 5 -and $Text.Substring($At, 5) -eq 'RUNE_') { return $true }
    $code = [int]$Text[$At]
    return -not (($code -ge 65 -and $code -le 90) -or ($code -ge 48 -and $code -le 57) -or $code -eq 95)
}
function Find-ForbiddenName([string]$Path, [string[]]$Names) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $text = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
    foreach ($name in $Names) {
        $at = $text.IndexOf($name, [System.StringComparison]::Ordinal)
        while ($at -ge 0) {
            if (Test-NameBoundary $text ($at + $name.Length)) { return $name }
            $at = $text.IndexOf($name, $at + 1, [System.StringComparison]::Ordinal)
        }
    }
    return $null
}
foreach ($exe in @($gui, $ctl)) {
    $name = Find-ForbiddenName $exe $debugOnly
    if ($null -ne $name) { throw "debug-only name $name in $(Split-Path $exe -Leaf)" }
    $name = Find-ForbiddenName $exe $labOnly
    if ($null -ne $name) { throw "test-mode name $name in $(Split-Path $exe -Leaf)" }
}

# A native run with its own environment and captured output; the throwaway profile is the only
# place it can write. Inherited test-mode switches are removed, as release-check.sh's env -i does.
function Invoke-Program([string]$Path, [string[]]$Arguments, [hashtable]$Environment) {
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $Path
    $start.Arguments = (@($Arguments | ForEach-Object {
        if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
    }) -join ' ')
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($name in @('INBOX_PROFILE', 'RUNE_DIRS_ROOT', 'INBOX_REAL_PROFILE')) {
        [void]$start.EnvironmentVariables.Remove($name)
    }
    foreach ($name in $Environment.Keys) {
        $start.EnvironmentVariables[$name] = [string]$Environment[$name]
    }
    $process = [System.Diagnostics.Process]::Start($start)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    $process.WaitForExit()
    return [pscustomobject]@{
        ExitCode = $process.ExitCode
        Output = $stdout.Result + $stderr.Result
    }
}
function New-Sandbox([string]$Name) {
    $path = Join-Path $stage $Name
    New-Item -ItemType Directory -Path $path | Out-Null
    return $path
}

$stage = Join-Path $target ('inbox-win-pack.' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
$failure = $null
try {
    $sandbox = New-Sandbox 'version'
    $run = Invoke-Program $gui @('--version') @{ USERPROFILE = $sandbox; APPDATA = $sandbox; LOCALAPPDATA = $sandbox }
    if ($run.ExitCode -ne 0) { throw "inbox --version exited $($run.ExitCode): $($run.Output.Trim())" }
    if ($run.Output -notmatch '(?m)^test mode: no') {
        throw "inbox --version does not say it has no test mode: $($run.Output.Trim())"
    }
    if ($run.Output -notmatch 'real profile: may open it') {
        throw "inbox --version does not say it may open the real profile: $($run.Output.Trim())"
    }

    function Test-Refusal([string]$What, [string[]]$Arguments, [hashtable]$Environment) {
        $dir = New-Sandbox ([Guid]::NewGuid().ToString('N'))
        $child = @{ USERPROFILE = $dir; APPDATA = $dir; LOCALAPPDATA = $dir }
        foreach ($name in $Environment.Keys) {
            $child[$name] = ([string]$Environment[$name]).Replace('{tmp}', $dir)
        }
        $arguments = @($Arguments | ForEach-Object { $_.Replace('{tmp}', $dir) })
        $run = Invoke-Program $gui $arguments $child
        if ($run.ExitCode -eq 0) { throw "inbox accepted $What (exit 0): $($run.Output.Trim())" }
        if (@(Get-ChildItem -LiteralPath $dir -Force).Count -ne 0) {
            throw "inbox made something in the throwaway folder for $What"
        }
    }
    Test-Refusal 'INBOX_PROFILE' @() @{ INBOX_PROFILE = '{tmp}\profile' }
    Test-Refusal 'RUNE_DIRS_ROOT' @() @{ RUNE_DIRS_ROOT = '{tmp}\root' }
    Test-Refusal '--snap' @('--snap', '{tmp}\snap.png') @{}
    Test-Refusal '--html-batch' @('--html-batch', '{tmp}\html') @{}

    $sandbox = New-Sandbox 'ctl-help'
    $run = Invoke-Program $ctl @('--help') @{ USERPROFILE = $sandbox; APPDATA = $sandbox; LOCALAPPDATA = $sandbox }
    if ($run.ExitCode -ne 0) { throw "inboxctl --help exited $($run.ExitCode): $($run.Output.Trim())" }

    $sandbox = New-Sandbox 'ctl-fixture'
    $profile = Join-Path $sandbox 'p'
    $run = Invoke-Program $ctl @('--profile', $profile, '--fixture', 'directory') @{ USERPROFILE = $sandbox; APPDATA = $sandbox; LOCALAPPDATA = $sandbox }
    if ($run.ExitCode -eq 0) { throw 'crypt accepted --fixture in a release build.' }
    if ($run.Output -notmatch 'no test mode') {
        throw "inboxctl --fixture did not say 'no test mode': $($run.Output.Trim())"
    }
    if (Test-Path -LiteralPath $profile) { throw 'inboxctl --fixture made the profile.' }
    if (@(Get-ChildItem -LiteralPath $sandbox -Force).Count -ne 0) {
        throw 'inboxctl --fixture made something in the throwaway folder.'
    }

    # These resources must be in the signed executables; never stamp them after signing.
    foreach ($exe in @($gui, $ctl)) {
        $info = (Get-Item -LiteralPath $exe).VersionInfo
        if ($info.ProductVersion -ne $version -or $info.CompanyName -ne 'Anomaly Innovations, Inc.') {
            throw "Wrong Windows version resources in $exe"
        }
    }
    $run = Invoke-Program $ctl @('--version') @{ USERPROFILE = $sandbox; APPDATA = $sandbox; LOCALAPPDATA = $sandbox }
    if ($run.ExitCode -ne 0 -or -not $run.Output.StartsWith("Crypt $version (")) { throw "CLI version mismatch: $($run.Output)" }
    $icon = Join-Path $root 'apps\desktop\assets\Crypt.ico'

    $packageDir = Join-Path $stage 'package'
    New-Item -ItemType Directory -Path $packageDir | Out-Null
    Copy-Item -LiteralPath $gui -Destination $packageDir
    Copy-Item -LiteralPath $ctl -Destination $packageDir
    Copy-Item -LiteralPath $icon -Destination (Join-Path $packageDir 'Inbox.ico')
    @("Crypt $version", $stamp) | Set-Content -LiteralPath (Join-Path $packageDir 'README.txt') -Encoding ASCII

    $dist = Join-Path $target 'dist'
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    $zip = Join-Path $dist "Inbox-$version-windows-x64.zip"
    Compress-Archive -LiteralPath @(
        (Join-Path $packageDir 'inbox.exe'),
        (Join-Path $packageDir 'inboxctl.exe'),
        (Join-Path $packageDir 'Inbox.ico'),
        (Join-Path $packageDir 'README.txt')
    ) -DestinationPath $zip -Force

    # setup.exe carries the portable zip inside it (include_bytes! reads INBOX_PAYLOAD_ZIP at
    # compile time), so the one file installs without a network or an administrator.
    $setup = Join-Path $stage "Inbox-$version-windows-x64-setup.exe"
    $build = Invoke-Program 'rustc' @('--edition', '2024', '-O', (Join-Path $PSScriptRoot 'win-installer.rs'), '-o', $setup) @{
        INBOX_PAYLOAD_ZIP = $zip
        INBOX_VERSION = $version
        INBOX_APP_ID = 'me.kainoa.aplos'
    }
    if ($build.ExitCode -ne 0) { throw "rustc failed for scripts/win-installer.rs: $($build.Output.Trim())" }
    $setup = Join-Path $dist "Inbox-$version-windows-x64-setup.exe"
    Copy-Item -LiteralPath (Join-Path $stage "Inbox-$version-windows-x64-setup.exe") -Destination $setup -Force

    Write-Output "Build revision: $stamp, version: $version"
    Write-Output 'inbox --version: no test mode; it may open the real profile'
    Write-Output "The test mode's switches refused: INBOX_PROFILE, RUNE_DIRS_ROOT, --snap, --html-batch, inboxctl --fixture"
    Write-Output "No debug-only or test-mode name in inbox.exe or inboxctl.exe ($($debugOnly.Count + $labOnly.Count) names, by raw bytes)"
    foreach ($file in @($zip, $setup)) {
        $item = Get-Item -LiteralPath $file
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Output ("{0}: {1} bytes, sha256 {2}" -f $item.FullName, $item.Length, $hash)
    }
} catch {
    $failure = $_.Exception.Message
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}
if ($null -ne $failure) {
    [Console]::Error.WriteLine("bundle-win: $failure")
    exit 1
}