<#
.SYNOPSIS
Checks install.ps1 against a fresh build, in a Windows desktop session.

.DESCRIPTION
Run it unelevated in the test VM's desktop, after a release build, with
nothing of auto-clicker installed or running in the session and no
auto-clicker Run value:

    scripts/windows-vm/vm run --timeout 600 --workdir C:\work\<tree> -- powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\check-install.ps1

It installs, upgrades over the running install to a second build and back,
forces two failed upgrades (a daemon that is not a program, and a file held
open in the install) that must put the old install and Run value back and
start it again, refuses an upgrade beside a leftover auto-clicker.old, one
while another run holds the lock, one from a build in the folder it stages
in, an install from the 32-bit PowerShell, and one while another copy
runs, puts back an install an earlier run left as auto-clicker.old (and
keeps it through a failed install), and uninstalls, removing leftovers and leaving a Run value that starts
something else alone. It prints one line per check and exits with the
number of checks that failed. It leaves nothing installed.
#>
[CmdletBinding()]
param(
    # The folder holding the built programs; target\release by default.
    [string]$From
)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'

$Repository = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
if (-not $From) { $From = Join-Path $Repository 'target\release' }
# Against PowerShell's location, which a caller's Set-Location moves and the
# process's directory does not.
$From = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($From)
# Without a trailing separator, as Split-Path gives a process's folder; a
# drive's root keeps its own.
if ($From.Length -gt 3) { $From = $From.TrimEnd('\') }
$Script = Join-Path $PSScriptRoot 'install.ps1'
$Live = Join-Path $env:LOCALAPPDATA 'Programs\auto-clicker'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$Foreign = '"C:\elsewhere\auto-clicker-watchdog.exe"'
$Session = (Get-Process -Id $PID).SessionId
$script:Failed = 0

function Check([bool]$Passed, [string]$What) {
    if ($Passed) {
        Write-Host "PASS $What"
    } else {
        Write-Host "FAIL $What"
        $script:Failed++
    }
}

# Runs install.ps1 with $Arguments in a PowerShell of its own, from the
# build under check unless $Arguments name another, and gives its exit code.
function Invoke-Script([string[]]$Arguments) {
    if ($Arguments -notcontains '-From' -and $Arguments -notcontains '-Uninstall') { $Arguments += @('-From', $From) }
    Write-Host "> install.ps1 $Arguments"
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Script @Arguments | Write-Host
    return $LASTEXITCODE
}

function Get-Running([string]$Name, [string]$Folder) {
    $all = Get-Process -Name $Name -ErrorAction SilentlyContinue
    $here = $all | Where-Object { $_.SessionId -eq $Session -and ($path = $_.Path) -and (Split-Path -Parent $path) -eq $Folder }
    return @($here)
}

function Get-RunValue {
    $item = Get-ItemProperty -LiteralPath $RunKey -Name 'auto-clicker' -ErrorAction SilentlyContinue
    if ($item) { return $item.'auto-clicker' }
    return $null
}

function Test-Leftovers {
    return (Test-Path -LiteralPath "$Live.new") -or (Test-Path -LiteralPath "$Live.old")
}

# Whether $Folder holds the programs of $Build (the build under check by
# default).
function Test-SameFiles([string]$Folder, [string]$Build = $From) {
    foreach ($name in 'auto-clicker.exe', 'auto-clicker-watchdog.exe', 'auto-clicker-settings.exe') {
        if (-not (Test-Path -LiteralPath (Join-Path $Folder $name))) { return $false }
        $a = Get-FileHash -LiteralPath (Join-Path $Build $name)
        $b = Get-FileHash -LiteralPath (Join-Path $Folder $name)
        if ($a.Hash -ne $b.Hash) { return $false }
    }
    return $true
}

function Test-Runs {
    return @(Get-Running 'auto-clicker' $Live).Count -eq 1 -and @(Get-Running 'auto-clicker-watchdog' $Live).Count -eq 1
}

function Get-DaemonId {
    $daemon = @(Get-Running 'auto-clicker' $Live)
    if ($daemon.Count -ne 1) { return 0 }
    return $daemon[0].Id
}

function Test-Fresh {
    Check ((Invoke-Script @()) -eq 0) 'a fresh install exits 0'
    $files = @(Get-ChildItem -LiteralPath $Live -Name -ErrorAction SilentlyContinue | Sort-Object)
    $expected = @('auto-clicker.exe', 'auto-clicker-settings.exe', 'auto-clicker-watchdog.exe', 'LICENSE-APACHE', 'LICENSE-MIT', 'LicenseRef-Slint-Royalty-free-2.0.md') | Sort-Object
    Check (($files -join ',') -eq ($expected -join ',')) "the folder holds the programs and licences ($($files -join ', '))"
    Check (Test-SameFiles $Live) 'the installed programs are the build'
    $value = Get-RunValue
    Check ($value -eq ('"{0}"' -f (Join-Path $Live 'auto-clicker-watchdog.exe'))) "the Run value is the watchdog's quoted path ($value)"
    Check (Test-Runs) 'the watchdog and the daemon run from the install'
}

# Copies the build's programs into $Destination, reading $From as a
# literal path.
function Copy-Build([string]$Destination) {
    Get-ChildItem -LiteralPath $From -Filter '*.exe' | Copy-Item -Destination $Destination
}

# A second build that differs from the first: its settings program carries
# a byte more at its end, which Windows ignores.
function New-SecondBuild {
    $second = Join-Path $env:TEMP "auto-clicker-check-second-$PID"
    New-Item -ItemType Directory -Path $second | Out-Null
    Copy-Build $second
    $stream = [IO.File]::Open((Join-Path $second 'auto-clicker-settings.exe'), 'Append')
    try { $stream.WriteByte(0) } finally { $stream.Dispose() }
    return $second
}

function Test-Upgrade {
    $second = New-SecondBuild
    try {
        $before = Get-DaemonId
        Check ((Invoke-Script @('-From', $second)) -eq 0) 'an upgrade over the running install exits 0'
        Check (-not (Get-Process -Id $before -ErrorAction SilentlyContinue)) 'the old daemon quit'
        Check ((Test-Runs) -and (Get-DaemonId) -ne $before) 'a new daemon runs from the install'
        Check (Test-SameFiles $Live $second) 'the install holds the new build'
        Check (-not (Test-Leftovers)) 'no .new or .old is left'
        Check ((Invoke-Script @()) -eq 0) 'an upgrade back to the first build exits 0'
        Check ((Test-Runs) -and (Test-SameFiles $Live)) 'and runs it'
    } finally {
        Remove-Item -LiteralPath $second -Recurse -Force
    }
}

# A build whose daemon is not a program: a watchdog cannot start it, says
# so and shows its box.
function New-BadBuild {
    $bad = Join-Path $env:TEMP "auto-clicker-check-bad-$PID"
    New-Item -ItemType Directory -Path $bad | Out-Null
    Copy-Build $bad
    [IO.File]::WriteAllBytes((Join-Path $bad 'auto-clicker.exe'), [byte[]]@())
    return $bad
}

# The Run value's kind and unexpanded text, or nothing when there is none.
function Get-RunKindAndData($Key) {
    $data = $Key.GetValue('auto-clicker', $null, 'DoNotExpandEnvironmentNames')
    if ($null -eq $data) { return 'none' }
    return "$($Key.GetValueKind('auto-clicker')) $data"
}

# An upgrade to a build whose daemon cannot start: it is rolled back.
function Test-BadDaemon {
    $bad = New-BadBuild
    # A Run value of another kind, which the rollback must put back as it was.
    $ours = Get-RunValue
    $other = '%SystemRoot%\elsewhere.exe'
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Software\Microsoft\Windows\CurrentVersion\Run')
    $key.SetValue('auto-clicker', $other, 'ExpandString')
    $before = Get-DaemonId
    try {
        Check ((Invoke-Script @('-From', $bad)) -eq 1) 'an upgrade whose daemon cannot start exits 1'
        Check ((Test-Runs) -and (Get-DaemonId) -ne $before) 'the old program runs again'
        Check (Test-SameFiles $Live) 'the install is the old build again'
        Check (-not (Test-Leftovers)) 'no .new or .old is left'
        $found = Get-RunKindAndData $key
        Check ($found -eq "ExpandString $other") "the Run value is back as it was ($found)"
    } finally {
        $key.SetValue('auto-clicker', $ours, 'String')
        $key.Dispose()
        Remove-Item -LiteralPath $bad -Recurse -Force
    }
}

# Runs this script refuses, changing nothing: one while another holds the
# install lock, and one whose build lies in the folder it stages in.
function Test-Refusals {
    $before = Get-DaemonId
    $lockFile = Join-Path $env:LOCALAPPDATA 'Programs\auto-clicker.install-lock'
    $lock = New-Object IO.FileStream($lockFile, 'OpenOrCreate', 'ReadWrite', 'None', 1, 'DeleteOnClose')
    try {
        Check ((Invoke-Script @()) -eq 1) 'an install while another run holds the lock exits 1'
    } finally {
        $lock.Dispose()
    }
    $staged = Join-Path "$Live.new" 'release'
    New-Item -ItemType Directory -Path $staged | Out-Null
    Copy-Build $staged
    Check ((Invoke-Script @('-From', $staged)) -eq 1) 'an install from a build in the folder it stages in exits 1'
    Check ((Test-Path -LiteralPath (Join-Path $staged 'auto-clicker.exe')) -and (Test-SameFiles $staged)) 'and leaves that build alone'
    Remove-Item -LiteralPath "$Live.new" -Recurse -Force
    Check ((Test-Runs) -and (Get-DaemonId) -eq $before -and (Test-SameFiles $Live)) 'both leave the program running untouched'
}

# A file held open in the install: the install cannot be renamed.
function Test-HeldFile {
    $before = Get-DaemonId
    $held = [IO.File]::Open((Join-Path $Live 'LICENSE-MIT'), 'Open', 'Read', 'Read')
    try {
        Check ((Invoke-Script @()) -eq 1) 'an upgrade whose install cannot be renamed exits 1'
    } finally {
        $held.Dispose()
    }
    Check ((Test-Runs) -and (Get-DaemonId) -ne $before) 'the old program runs again'
    Check (Test-SameFiles $Live) 'the install is untouched'
    Check (-not (Test-Leftovers)) 'no .new or .old is left'
}

# A leftover auto-clicker.old beside the install: either could be the one
# that works, so the upgrade changes nothing.
function Test-StaleOld {
    New-Item -ItemType Directory -Path "$Live.old" | Out-Null
    $before = Get-DaemonId
    Check ((Invoke-Script @()) -eq 1) 'an upgrade beside a leftover .old exits 1'
    Check ((Test-Runs) -and (Get-DaemonId) -eq $before) 'and leaves the program running untouched'
    Check (Test-SameFiles $Live) 'and the install untouched'
    Remove-Item -LiteralPath "$Live.old" -Recurse -Force
}

# A copy run from the build folder: the install refuses.
function Test-OtherCopy {
    Check ((Invoke-Script @('-Uninstall')) -eq 0) 'uninstall before starting another copy'
    Check ($null -eq (Get-RunValue)) 'and its Run value is gone'
    # With nothing running, so only that refusal can stop it.
    $x86 = Join-Path $env:SystemRoot 'SysWOW64\WindowsPowerShell\v1.0\powershell.exe'
    & $x86 -NoProfile -ExecutionPolicy Bypass -File $Script -From $From | Write-Host
    Check ($LASTEXITCODE -eq 1 -and -not (Test-Path -LiteralPath $Live)) 'an install from the 32-bit PowerShell exits 1 and installs nothing'
    $daemon = Join-Path $From 'auto-clicker.exe'
    Start-Process -FilePath $daemon -WorkingDirectory $env:USERPROFILE
    $until = (Get-Date).AddSeconds(10)
    while (@(Get-Running 'auto-clicker' $From).Count -eq 0 -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 100 }
    Check ((Invoke-Script @()) -eq 1) 'an install while another copy runs in the session exits 1'
    Check (-not (Test-Path -LiteralPath $Live)) 'and installs nothing'
    Get-Running 'auto-clicker' $From | ForEach-Object { Close-Bounded $_ }
    Get-Running 'auto-clicker-watchdog' $From | ForEach-Object { [void]$_.WaitForExit(10000) }
    Check (@(Get-Running 'auto-clicker-watchdog' $From).Count -eq 0) 'the other copy quit'
}

# Asks $Process to quit through taskkill, waiting at most 10 s for
# taskkill and 10 s for the process.
function Close-Bounded($Process) {
    $kill = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\taskkill.exe') -ArgumentList "/PID $($Process.Id)" -WindowStyle Hidden -PassThru
    if (-not $kill.WaitForExit(10000)) { $kill.Kill() }
    [void]$Process.WaitForExit(10000)
}

# An install an earlier run left as auto-clicker.old, with no install: the
# next run puts it back first, so a failed upgrade leaves it in place, and
# a good one upgrades it.
function Test-LeftAsOld {
    New-Item -ItemType Directory -Path "$Live.old" | Out-Null
    Copy-Build "$Live.old"
    $bad = New-BadBuild
    Check ((Invoke-Script @('-From', $bad)) -eq 1) 'a failed install with only a leftover .old exits 1'
    Check ((Test-SameFiles $Live) -and -not (Test-Leftovers)) 'and leaves that .old as the install'
    Remove-Item -LiteralPath $bad -Recurse -Force
    Check ((Invoke-Script @()) -eq 0) 'an install with only a leftover .old exits 0'
    Check ((Test-Runs) -and (Test-SameFiles $Live)) 'and runs from the install'
    Check (-not (Test-Leftovers)) 'no .new or .old is left'
}

# Uninstall, with the Run value starting something else by then and a
# .new and .old an earlier run might have left.
function Test-Uninstall {
    Set-ItemProperty -LiteralPath $RunKey -Name 'auto-clicker' -Value $Foreign
    New-Item -ItemType Directory -Path "$Live.new", "$Live.old" | Out-Null
    Check ((Invoke-Script @('-Uninstall')) -eq 0) 'uninstall exits 0'
    Check (-not (Test-Path -LiteralPath $Live)) 'the folder is gone'
    Check (-not (Test-Leftovers)) 'no .new or .old is left'
    Check ((Get-RunValue) -eq $Foreign) 'a Run value that starts something else is left alone'
    Remove-ItemProperty -LiteralPath $RunKey -Name 'auto-clicker'
    $left = Get-Process -Name 'auto-clicker', 'auto-clicker-watchdog', 'auto-clicker-settings' -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $Session }
    Check (@($left).Count -eq 0) 'nothing of the program runs in the session'
}

if ((Test-Path -LiteralPath $Live) -or (Test-Leftovers)) {
    Write-Host "$Live, or a .new or .old beside it, exists already: uninstall first"
    exit 100
}
# The checks set and remove the Run value; one there already is not theirs.
if ($null -ne (Get-RunValue)) {
    Write-Host "the Run value auto-clicker exists already: remove it first"
    exit 100
}
try {
    Test-Fresh
    Test-Upgrade
    Test-BadDaemon
    Test-HeldFile
    Test-StaleOld
    Test-Refusals
    Test-OtherCopy
    Test-LeftAsOld
    Test-Uninstall
} finally {
    # A check that threw leaves its install: remove it, so the next run
    # can start.
    try {
        if ((Test-Path -LiteralPath $Live) -or (Test-Leftovers)) { [void](Invoke-Script @('-Uninstall')) }
    } finally {
        # Uninstall leaves a Run value that starts something else, as
        # Test-Uninstall's is meant to; remove it while it is still that.
        if ((Get-RunValue) -eq $Foreign) { Remove-ItemProperty -LiteralPath $RunKey -Name 'auto-clicker' }
    }
}
Write-Host "$script:Failed checks failed"
exit $script:Failed
