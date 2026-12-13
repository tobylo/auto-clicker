<#
.SYNOPSIS
Installs, upgrades or uninstalls auto-clicker for the current user.

.DESCRIPTION
Run it unelevated, with -ExecutionPolicy Bypass, from a checkout of this
repository after `cargo build --locked --release`:

    powershell -ExecutionPolicy Bypass -File packaging\windows\install.ps1
    powershell -ExecutionPolicy Bypass -File packaging\windows\install.ps1 -Uninstall

It copies the three programs and the licences from the build to
%LOCALAPPDATA%\Programs\auto-clicker, registers the watchdog (which starts
the daemon) under the user's Run key, and starts it. It downloads nothing.

Over a running install it first asks the daemon to quit (WM_CLOSE, as
Quit does) and waits up to 10 s for the daemon, its watchdog and the
settings window to end. The new files go to auto-clicker.new beside the
install; the install becomes auto-clicker.old, the new folder takes its
place, the new watchdog is started and checked, and only then is
auto-clicker.old deleted. Any failure puts the old folder back and starts
the old program again.

Exit codes: 0 done; 1 failed, with the install as it was (the message says
whether the program still runs); 2 failed and could not put the old
install back: the message says where it is and what to do.
#>
[CmdletBinding()]
param(
    # Remove the program and its start at login; keeps settings and recordings.
    [switch]$Uninstall,
    # The folder holding the built programs; target\release by default.
    [string]$From
)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
# Whatever no step handles ends the script with 1, never 0.
trap {
    $Host.UI.WriteErrorLine("install: unexpected error: $_")
    exit 1
}

$Daemon = 'auto-clicker'
$Watchdog = 'auto-clicker-watchdog'
$Settings = 'auto-clicker-settings'
$Programs = @($Daemon, $Watchdog, $Settings)
$Repository = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
if (-not $From) { $From = Join-Path $Repository 'target\release' }
$Licences = @(
    'LICENSE-MIT',
    'LICENSE-APACHE',
    'packaging\licenses\LicenseRef-Slint-Royalty-free-2.0.md'
)
$Live = Join-Path $env:LOCALAPPDATA 'Programs\auto-clicker'
$New = "$Live.new"
$Old = "$Live.old"
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$RunName = 'auto-clicker'
$RunValue = '"{0}"' -f (Join-Path $Live "$Watchdog.exe")
$Logs = Join-Path $env:LOCALAPPDATA 'auto-clicker\logs'
$WaitSeconds = 10
$Session = (Get-Process -Id $PID).SessionId

# What an upgrade changed, for putting it back.
$script:WasRunning = $false
$script:HadInstall = $false
$script:PreviousRun = $null
# The watchdog this script last started, and whether a daemon from the
# install folder was seen while it started.
$script:Started = $null
$script:SawDaemon = $false

# A step that failed, with what to tell the user.
class StepFailed : Exception {
    StepFailed([string]$message) : base($message) {}
}

function Say([string]$Text) {
    Write-Host "install: $Text"
}

function Stop-Script([int]$Code, [string]$Text) {
    $Host.UI.WriteErrorLine("install: $Text")
    exit $Code
}

function Assert-NotElevated {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]$identity
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        Stop-Script 1 'run this from a PowerShell that is not running as administrator: the program refuses to run elevated'
    }
}

# --- Processes ------------------------------------------------------------

# The folder a process runs from, or $null when Windows does not say.
function Get-Folder($Process) {
    if (-not $Process.Path) { return $null }
    return Split-Path -Parent $Process.Path
}

function Test-SameFolder([string]$A, [string]$B) {
    return [string]::Equals($A, $B, [StringComparison]::OrdinalIgnoreCase)
}

# This session's processes of the three programs, wherever they run from.
function Get-SessionPrograms {
    $all = Get-Process -Name $Programs -ErrorAction SilentlyContinue
    return @($all | Where-Object { $_.SessionId -eq $Session })
}

# This session's processes of the programs run from the install folder.
function Get-Installed([string]$Name) {
    $mine = Get-SessionPrograms | Where-Object { Test-SameFolder (Get-Folder $_) $Live }
    if ($Name) { $mine = $mine | Where-Object { $_.ProcessName -eq $Name } }
    return @($mine)
}

function Assert-NoOtherCopy {
    $others = Get-SessionPrograms | Where-Object { -not (Test-SameFolder (Get-Folder $_) $Live) }
    foreach ($other in $others) {
        $where = Get-Folder $other
        if (-not $where) { $where = 'a folder Windows does not name' }
        Stop-Script 1 "$($other.ProcessName) (process $($other.Id)) runs from $where in this session; quit it first. Nothing was changed."
    }
}

# Asks a process to close its windows (WM_CLOSE), within this session only.
# Whether it ended is judged by waiting on it, not by taskkill's answer.
function Request-Close($Process) {
    & taskkill.exe /PID $Process.Id /FI "SESSION eq $Session" | Out-Null
}

function Wait-Exit($Processes, [datetime]$Until) {
    foreach ($process in $Processes) {
        $left = [int][Math]::Max(0, ($Until - (Get-Date)).TotalMilliseconds)
        [void]$process.WaitForExit($left)
    }
    return @($Processes | Where-Object { $null -ne $_ -and -not $_.HasExited })
}

# --- Stopping the installed program ---------------------------------------

# The watchdog's last lines, oldest first.
function Get-WatchdogLines {
    $log = Join-Path $Logs 'auto-clicker-watchdog.log'
    if (-not (Test-Path -LiteralPath $log)) { return @() }
    return @(Get-Content -LiteralPath $log -Tail 50)
}

# The line saying the watchdog could not start its daemon, when that is the
# latest it said of a daemon; $null otherwise.
function Get-WatchdogBoxLine {
    $lines = Get-WatchdogLines
    $box = Find-LastLine $lines 'could not be (started|made)'
    $later = [Math]::Max((Find-LastLine $lines 'ended with'), (Find-LastLine $lines 'maybe not delivered'))
    if ($box -gt $later) { return $lines[$box] }
    return $null
}

# Why a watchdog whose daemon has ended is still running, from its log.
function Get-WatchdogReason {
    $box = Get-WatchdogBoxLine
    if ($box) {
        return "the watchdog could not start the program and shows why in a message box ($box); close it"
    }
    $lines = Get-WatchdogLines
    if ((Find-LastLine $lines 'maybe not delivered') -gt (Find-LastLine $lines 'delivered$|still owed')) {
        return 'a key release is still waiting; close the window running as administrator'
    }
    return "the watchdog has not ended; see $(Join-Path $Logs 'auto-clicker-watchdog.log')"
}

function Find-LastLine($Lines, [string]$Pattern) {
    for ($i = $Lines.Count - 1; $i -ge 0; $i--) {
        if ($Lines[$i] -match $Pattern) { return $i }
    }
    return -1
}

# Asks the installed program to quit and waits for all of it to end.
# Returns whether anything of it was running.
function Stop-Installed {
    $running = @(Get-Installed)
    if ($running.Count -eq 0) { return $false }
    $until = (Get-Date).AddSeconds($WaitSeconds)
    Get-Installed $Daemon | ForEach-Object { Request-Close $_ }
    if (@(Wait-Exit (Get-Installed $Daemon) $until).Count -gt 0) {
        throw [StepFailed]::new("Auto Clicker was asked to quit and has not within $WaitSeconds s (is its tray menu open?); it may still quit")
    }
    Get-Installed $Settings | ForEach-Object { Request-Close $_ }
    [void](Wait-Exit (Get-Installed $Settings) $until)
    if (@(Wait-Exit (Get-Installed $Watchdog) $until).Count -gt 0) {
        throw [StepFailed]::new((Get-WatchdogReason))
    }
    if (@(Get-Installed).Count -gt 0) {
        throw [StepFailed]::new("the settings window did not close within $WaitSeconds s")
    }
    return $true
}

# --- Starting and checking ------------------------------------------------

# The daemon's log's length, read from an open handle: the folder's entry
# can lag behind a file another process writes.
function Get-LogLength {
    $log = Join-Path $Logs 'auto-clicker.log'
    if (-not (Test-Path -LiteralPath $log)) { return 0 }
    $stream = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite, Delete')
    try { return $stream.Length } finally { $stream.Dispose() }
}

# Whether the daemon's log has said "running" since it held $Before bytes.
function Test-SaidRunning([long]$Before) {
    $log = Join-Path $Logs 'auto-clicker.log'
    if (-not (Test-Path -LiteralPath $log)) { return $false }
    $stream = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite, Delete')
    try {
        # A smaller file is a new one: the old one was rotated.
        if ($stream.Length -ge $Before) { [void]$stream.Seek($Before, 'Begin') }
        $text = (New-Object IO.StreamReader($stream)).ReadToEnd()
    } finally {
        $stream.Dispose()
    }
    return $text -match 'auto-clicker [^ :]+: running'
}

# Starts the installed watchdog and waits until its daemon says it runs.
function Start-Installed {
    $before = Get-LogLength
    $exe = Join-Path $Live "$Watchdog.exe"
    $launched = Start-Process -FilePath $exe -WorkingDirectory $env:USERPROFILE -PassThru
    # Held from now on, so its exit code can be read once it has ended.
    [void]$launched.Handle
    $script:Started = $launched
    $script:SawDaemon = $false
    $until = (Get-Date).AddSeconds($WaitSeconds)
    while ((Get-Date) -lt $until) {
        if ($launched.HasExited) {
            throw [StepFailed]::new("the watchdog ended at once with $($launched.ExitCode); see $Logs")
        }
        # Not $daemon: names are case-blind, and $Daemon is the program's.
        $runs = @(Get-Installed $Daemon).Count -gt 0
        $script:SawDaemon = $script:SawDaemon -or $runs
        if ($runs -and (Test-SaidRunning $before)) { return }
        Start-Sleep -Milliseconds 100
    }
    $box = Get-WatchdogBoxLine
    if (-not $script:SawDaemon -and $box) {
        throw [StepFailed]::new("the new watchdog could not start the program ($box)")
    }
    throw [StepFailed]::new("the program did not say it runs within $WaitSeconds s; see $Logs")
}

# Ends whatever of a failed start still runs: the daemon by WM_CLOSE. A
# watchdog that never had a daemon holds nothing to release, and is then
# waiting in a box: its own, saying why it could not start the daemon,
# which WM_CLOSE from taskkill does not close, or one Windows shows inside
# the start for a program it cannot run ("Unsupported 16-Bit Application";
# both measured in the VM). So the one this script started is ended
# outright, in this session only.
function Stop-FailedStart {
    try {
        [void](Stop-Installed)
    } catch [StepFailed] {
        if (-not (Test-StartedHadNoDaemon)) { throw }
        & taskkill.exe /F /PID $script:Started.Id /FI "SESSION eq $Session" | Out-Null
        if (@(Wait-Exit (Get-Installed) (Get-Date).AddSeconds($WaitSeconds)).Count -gt 0) { throw }
    }
}

# Whether the watchdog this script started still runs and no daemon from
# the install folder was seen since it started.
function Test-StartedHadNoDaemon {
    if ($null -eq $script:Started -or $script:Started.HasExited) { return $false }
    return -not $script:SawDaemon -and @(Get-Installed $Daemon).Count -eq 0
}

# --- Files ----------------------------------------------------------------

function Assert-Built {
    foreach ($name in $Programs) {
        if (-not (Test-Path -LiteralPath (Join-Path $From "$name.exe") -PathType Leaf)) {
            Stop-Script 1 "$name.exe is not in $From; build first with: cargo build --locked --release. Nothing was changed."
        }
    }
}

function Get-Sources {
    $files = @($Programs | ForEach-Object { Join-Path $From "$_.exe" })
    $files += @($Licences | ForEach-Object { Join-Path $Repository $_ })
    return $files
}

function Copy-ToNew {
    New-Item -ItemType Directory -Path $New | Out-Null
    foreach ($source in Get-Sources) {
        $target = Join-Path $New (Split-Path -Leaf $source)
        Copy-Item -LiteralPath $source -Destination $target
        if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $target).Hash) {
            throw [StepFailed]::new("the copy of $source differs from it")
        }
    }
}

# What an earlier run left behind, made right or named.
function Resolve-Leftovers {
    if ((Test-Path -LiteralPath $Old) -and -not (Test-Path -LiteralPath $Live)) {
        Say "an earlier run left the install in $Old; putting it back"
        Rename-Item -LiteralPath $Old -NewName (Split-Path -Leaf $Live)
    }
    if (Test-Path -LiteralPath $Old) {
        Stop-Script 1 "an earlier run left $Old beside $Live. If the installed program works, delete $Old and run this again; if not, delete $Live, rename $Old to auto-clicker and run this again. Nothing was changed."
    }
    if (Test-Path -LiteralPath $New) {
        Remove-Item -LiteralPath $New -Recurse -Force
    }
}

function Get-RunValue {
    $item = Get-ItemProperty -LiteralPath $RunKey -Name $RunName -ErrorAction SilentlyContinue
    if ($item) { return $item.$RunName }
    return $null
}

# Writes the Run value, or removes it for $null (an untyped parameter: a
# [string] one would turn $null into '').
function Set-RunValue($Value) {
    if ($null -eq $Value) {
        Remove-ItemProperty -LiteralPath $RunKey -Name $RunName -ErrorAction SilentlyContinue
        return
    }
    if (-not (Test-Path -LiteralPath $RunKey)) { New-Item -Path $RunKey -Force | Out-Null }
    New-ItemProperty -LiteralPath $RunKey -Name $RunName -PropertyType String -Value $Value -Force | Out-Null
}

# --- Install and upgrade --------------------------------------------------

function Install-New {
    Copy-ToNew
    if ($script:HadInstall) { Rename-Item -LiteralPath $Live -NewName (Split-Path -Leaf $Old) }
    Rename-Item -LiteralPath $New -NewName (Split-Path -Leaf $Live)
    if ($script:PreviousRun -and $script:PreviousRun -ne $RunValue) {
        Say "the Run value $RunName was $($script:PreviousRun); it now starts this install"
    }
    Set-RunValue $RunValue
    Start-Installed
}

# Puts back what Install-New changed, and starts the old program again if
# it ran. Throws when that fails too.
function Restore-Old {
    Stop-FailedStart
    Set-RunValue $script:PreviousRun
    if ($script:HadInstall -and (Test-Path -LiteralPath $Old)) {
        if (Test-Path -LiteralPath $Live) { Remove-Item -LiteralPath $Live -Recurse -Force }
        Rename-Item -LiteralPath $Old -NewName (Split-Path -Leaf $Live)
    } elseif (-not $script:HadInstall -and (Test-Path -LiteralPath $Live)) {
        Remove-Item -LiteralPath $Live -Recurse -Force
    }
    if (Test-Path -LiteralPath $New) { Remove-Item -LiteralPath $New -Recurse -Force }
    if ($script:WasRunning) { Start-Installed }
}

function Remove-OldInstall {
    if (-not (Test-Path -LiteralPath $Old)) { return }
    try {
        Remove-Item -LiteralPath $Old -Recurse -Force
    } catch {
        Say "warning: the new version runs, but $Old could not be deleted ($($_.Exception.Message)); delete it by hand"
    }
}

function Stop-ForUpgrade {
    try {
        $script:WasRunning = Stop-Installed
    } catch [StepFailed] {
        $why = $_.Exception.Message
        if (@(Get-Installed $Daemon).Count -eq 0 -and $script:HadInstall) {
            Restart-AfterRefusal $why
        }
        Stop-Script 1 "$why. Nothing was changed; run this again once that is done."
    }
}

# The daemon quit but its watchdog stays: start the installed program again.
function Restart-AfterRefusal([string]$Why) {
    try {
        Start-Installed
        Stop-Script 1 "$Why. Nothing was changed and the installed program runs again; run this again once that is done."
    } catch [StepFailed] {
        Stop-Script 1 "$Why. Nothing was changed, but the installed program did not start again: $($_.Exception.Message)."
    }
}

function Invoke-Install {
    Assert-Built
    Assert-NoOtherCopy
    Resolve-Leftovers
    $script:HadInstall = Test-Path -LiteralPath $Live
    $script:PreviousRun = Get-RunValue
    Stop-ForUpgrade
    try {
        Install-New
    } catch {
        Undo-Install $_.Exception.Message
    }
    Remove-OldInstall
    Say "installed in $Live; it starts at login and runs now"
}

function Undo-Install([string]$Why) {
    try {
        Restore-Old
    } catch {
        $where = if ($script:HadInstall) { "The old version is in $Old (or $Live): rename that folder to auto-clicker and run auto-clicker.exe in it." } else { "Delete $Live and $New if they are there." }
        Stop-Script 2 "the install failed ($Why), and putting it back failed too ($($_.Exception.Message)). $where"
    }
    $state = if ($script:WasRunning) { 'the old version is back and runs' } elseif ($script:HadInstall) { 'the old version is back' } else { 'nothing is left of it' }
    Stop-Script 1 "the install failed ($Why); $state."
}

# --- Uninstall ------------------------------------------------------------

function Invoke-Uninstall {
    try {
        [void](Stop-Installed)
    } catch [StepFailed] {
        $state = if (@(Get-Installed $Daemon).Count -eq 0) { 'Auto Clicker has quit, but nothing was removed' } else { 'Nothing was removed' }
        Stop-Script 1 "$($_.Exception.Message). $state; run this again once that is done."
    }
    Remove-RunValue
    foreach ($folder in @($Live, $New, $Old)) {
        if (Test-Path -LiteralPath $folder) { Remove-Folder $folder }
    }
    Say 'uninstalled; settings and recordings are kept (see docs/guide/windows.md)'
}

function Remove-RunValue {
    $value = Get-RunValue
    if ($null -eq $value) { return }
    if ($value -ne $RunValue) {
        Say "left the Run value $RunName alone: it starts $value, not this install"
        return
    }
    Set-RunValue $null
}

function Remove-Folder([string]$Folder) {
    try {
        Remove-Item -LiteralPath $Folder -Recurse -Force
    } catch {
        Stop-Script 1 "the program is stopped and no longer starts at login, but $Folder could not be deleted ($($_.Exception.Message)); delete it by hand"
    }
}

Assert-NotElevated
if ($Uninstall) { Invoke-Uninstall } else { Invoke-Install }
exit 0
