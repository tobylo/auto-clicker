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
auto-clicker.old deleted. Any failure puts the old folder and the old Run
value back and starts the old program again.

Exit codes: 0 done; 1 failed, and the message says what, if anything, was
changed and whether the program runs; 2 an install failed and putting the
old one back failed too: the message says what is left where.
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
# Against PowerShell's location, which a caller's Set-Location moves and the
# process's directory does not.
$From = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($From)
$Licences = @(
    'LICENSE-MIT',
    'LICENSE-APACHE',
    'packaging\licenses\LicenseRef-Slint-Royalty-free-2.0.md'
)
$Live = Join-Path $env:LOCALAPPDATA 'Programs\auto-clicker'
$New = "$Live.new"
$Old = "$Live.old"
$RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run'
$RunName = 'auto-clicker'
$RunValue = '"{0}"' -f (Join-Path $Live "$Watchdog.exe")
$Ours = [pscustomobject]@{ Kind = [Microsoft.Win32.RegistryValueKind]::String; Data = $RunValue }
$Logs = Join-Path $env:LOCALAPPDATA 'auto-clicker\logs'
$DaemonLog = Join-Path $Logs 'auto-clicker.log'
$WatchdogLog = Join-Path $Logs 'auto-clicker-watchdog.log'
$TaskKill = Join-Path $env:SystemRoot 'System32\taskkill.exe'
$WaitSeconds = 10
$Session = (Get-Process -Id $PID).SessionId

# What an upgrade changed, for putting it back.
$script:WasRunning = $false
$script:HadInstall = $false
$script:PreviousRun = $null
$script:RunChanged = $false
$script:MovedLive = $false
$script:MovedNew = $false
$script:MadeNew = $false
# The daemons this run asked to quit.
$script:Asked = @()
# The watchdog this script last started.
$script:Started = $null
# Held open until the script ends: one run at a time for this user.
$script:Lock = $null
$LockFile = Join-Path $env:LOCALAPPDATA 'Programs\auto-clicker.install-lock'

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

function Assert-Runnable {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]$identity
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        Stop-Script 1 'run this from a PowerShell that is not running as administrator: the program refuses to run elevated'
    }
    # A 32-bit PowerShell cannot read where the 64-bit programs run from.
    if (-not [Environment]::Is64BitProcess) {
        Stop-Script 1 'run this from the 64-bit PowerShell (the one in the Start menu), not the x86 one'
    }
}

# Takes the user's install lock: a file beside the install, open with no
# sharing until the script ends, in any session, and deleted then. Windows
# closes it when the script ends however it ends.
function Lock-Install {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $LockFile) | Out-Null
    try {
        $script:Lock = New-Object IO.FileStream($LockFile, 'OpenOrCreate', 'ReadWrite', 'None', 1, 'DeleteOnClose')
    } catch {
        $err = $_.Exception
        while ($err.InnerException) { $err = $err.InnerException }
        # ERROR_SHARING_VIOLATION: another run holds it.
        if ($err.HResult -eq -2147024864) {
            Stop-Script 1 'another run of this script is under way for this user; let it finish first. Nothing was changed.'
        }
        Stop-Script 1 "the install lock $LockFile could not be made ($($err.Message)). Nothing was changed."
    }
}

# --- Deadlines, measured on a clock the wall clock's changes do not move --

function New-Deadline([int]$Seconds) {
    return [pscustomobject]@{
        Clock = [Diagnostics.Stopwatch]::StartNew()
        Limit = [TimeSpan]::FromSeconds($Seconds)
    }
}

# Milliseconds left before $Deadline, never below 0.
function Get-Left($Deadline) {
    return [int][Math]::Max(0, ($Deadline.Limit - $Deadline.Clock.Elapsed).TotalMilliseconds)
}

# --- Processes ------------------------------------------------------------

# The folder a process runs from, or $null when Windows does not say. Path
# asks Windows each time it is read, and a process that ended meanwhile
# has none, so it is read once.
function Get-Folder($Process) {
    $path = $Process.Path
    if (-not $path) { return $null }
    return Split-Path -Parent $path
}

function Test-SameFolder([string]$A, [string]$B) {
    return [string]::Equals($A.TrimEnd('\'), $B.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)
}

# Whether $Path is $Folder or lies under it.
function Test-Within([string]$Path, [string]$Folder) {
    $inside = $Folder.TrimEnd('\') + '\'
    return (Test-SameFolder $Path $Folder) -or $Path.StartsWith($inside, [StringComparison]::OrdinalIgnoreCase)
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

# This session's processes of the programs run from anywhere else.
function Get-OtherCopies {
    return @(Get-SessionPrograms | Where-Object { -not (Test-SameFolder (Get-Folder $_) $Live) })
}

function Get-Description($Process) {
    $where = Get-Folder $Process
    if (-not $where) { $where = 'a folder Windows does not name' }
    return "$($Process.ProcessName) (process $($Process.Id)) runs from $where"
}

function Assert-NoOtherCopy {
    foreach ($other in Get-OtherCopies) {
        Stop-Script 1 "$(Get-Description $other) in this session; quit it first. Nothing was changed."
    }
}

# Asks a process to close its windows (WM_CLOSE), or with -Force ends it,
# in this session and only while its process id still names that program.
# Whether it ended is judged by waiting on it, not by taskkill's answer.
function Request-Close($Process, $Deadline, [switch]$Force) {
    $arguments = "/PID $($Process.Id) /FI `"SESSION eq $Session`" /FI `"IMAGENAME eq $($Process.ProcessName).exe`""
    if ($Force) { $arguments = "/F $arguments" }
    $start = New-Object Diagnostics.ProcessStartInfo($TaskKill, $arguments)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $closer = [Diagnostics.Process]::Start($start)
    if (-not $closer.WaitForExit((Get-Left $Deadline))) {
        $closer.Kill()
        throw [StepFailed]::new("taskkill did not answer within $WaitSeconds s")
    }
}

# Waits for each of $Processes until $Deadline; gives those still running.
function Wait-Exit($Processes, $Deadline) {
    $waited = @($Processes | Where-Object { $null -ne $_ })
    foreach ($process in $waited) {
        [void]$process.WaitForExit((Get-Left $Deadline))
    }
    return @($waited | Where-Object { -not $_.HasExited })
}

# --- Logs -----------------------------------------------------------------

function Open-Log([string]$Log) {
    return [IO.File]::Open($Log, 'Open', 'Read', 'ReadWrite, Delete')
}

# A log's length, read from an open handle: the folder's entry can lag
# behind a file another process writes.
function Get-LogLength([string]$Log) {
    if (-not (Test-Path -LiteralPath $Log)) { return 0 }
    $stream = Open-Log $Log
    try { return $stream.Length } finally { $stream.Dispose() }
}

# What a log gained since it held $Before bytes, as lines.
function Get-LogLinesSince([string]$Log, [long]$Before) {
    if (-not (Test-Path -LiteralPath $Log)) { return @() }
    $stream = Open-Log $Log
    try {
        # A smaller file is a new one: the old one was rotated.
        if ($stream.Length -ge $Before) { [void]$stream.Seek($Before, 'Begin') }
        $text = (New-Object IO.StreamReader($stream)).ReadToEnd()
    } finally {
        $stream.Dispose()
    }
    return @($text -split "`r?`n" | Where-Object { $_ })
}

# The watchdog's last lines, oldest first; $null when they cannot be
# read, a log that is not there included.
function Get-WatchdogLines {
    try {
        return ,@(Get-Content -LiteralPath $WatchdogLog -Tail 50 -ErrorAction Stop)
    } catch {
        return $null
    }
}

function Find-LastLine([object[]]$Lines, [string]$Pattern) {
    if ($null -eq $Lines) { return -1 }
    for ($i = $Lines.Count - 1; $i -ge 0; $i--) {
        if ($Lines[$i] -match $Pattern) { return $i }
    }
    return -1
}

# The title of the window a watchdog shows, or $null when it shows none.
# A watchdog shows one only when it could not start its daemon: its own
# message box, or one Windows shows inside the start for a file it cannot
# run ("Unsupported 16-Bit Application"; both measured in the VM). One
# that has a daemon, or stays to deliver a release, shows none.
function Get-Box($Process) {
    $Process.Refresh()
    if ($Process.HasExited -or -not $Process.MainWindowTitle) { return $null }
    return $Process.MainWindowTitle
}

# Why a watchdog whose daemon has ended is still running.
function Get-WatchdogReason {
    foreach ($each in Get-Installed $Watchdog) {
        $box = Get-Box $each
        if ($box) {
            return "the watchdog could not start the program and shows why in a window titled `"$box`"; close it"
        }
    }
    $lines = Get-WatchdogLines
    if ($null -eq $lines) {
        return "the watchdog has not ended, and its log $WatchdogLog could not be read; if a window running as administrator is in front, a key release may still be waiting: close that window"
    }
    if ((Find-LastLine $lines 'maybe not delivered') -gt (Find-LastLine $lines 'delivered$|still owed')) {
        return 'a key release is still waiting; close the window running as administrator'
    }
    return "the watchdog has not ended; see $WatchdogLog"
}

# --- Stopping the installed program ---------------------------------------

# Asks the installed program to quit and waits for all of it to end.
function Stop-Installed {
    if (@(Get-Installed).Count -eq 0) { return }
    $deadline = New-Deadline $WaitSeconds
    $daemons = @(Get-Installed $Daemon)
    $script:Asked = $daemons
    foreach ($each in $daemons) { Request-Close $each $deadline }
    if (@(Wait-Exit $daemons $deadline).Count -gt 0) {
        throw [StepFailed]::new("Auto Clicker was asked to quit and has not within $WaitSeconds s (is its tray menu open?); it may still quit")
    }
    $windows = @(Get-Installed $Settings)
    foreach ($each in $windows) { Request-Close $each $deadline }
    [void](Wait-Exit $windows $deadline)
    if (@(Wait-Exit (Get-Installed $Watchdog) $deadline).Count -gt 0) {
        throw [StepFailed]::new((Get-WatchdogReason))
    }
    if (@(Get-Installed).Count -gt 0) {
        throw [StepFailed]::new("the settings window did not close within $WaitSeconds s")
    }
}

# Whether this run asked a daemon to quit and it has, however the asking
# went.
function Test-ClosedDaemon {
    $asked = @($script:Asked)
    return $asked.Count -gt 0 -and @($asked | Where-Object { -not $_.HasExited }).Count -eq 0
}

# --- Starting and checking ------------------------------------------------

# Whether the daemon's log has said "running" since it held $Before bytes.
function Test-SaidRunning([long]$Before) {
    $lines = @(Get-LogLinesSince $DaemonLog $Before)
    return (Find-LastLine $lines 'auto-clicker [^ :]+: running') -ge 0
}

# The new daemon is the only one: another copy that started meanwhile
# could have written the "running" line.
function Assert-StartAlone {
    foreach ($other in Get-OtherCopies) {
        throw [StepFailed]::new("$(Get-Description $other), started during the install, so whether the new one runs cannot be told")
    }
}

# Whether the daemon of $Launched runs from the install and has said so
# since the log held $Before bytes, with $Launched still running: it is
# checked again after the log, as one that died while the log was read
# leaves a daemon that only says it lost its watchdog.
function Test-Ready($Launched, [long]$Before) {
    if (@(Get-Installed $Daemon).Count -eq 0) { return $false }
    if (-not (Test-SaidRunning $Before)) { return $false }
    return -not $Launched.HasExited
}

# Starts the installed watchdog and waits until its daemon says it runs.
function Start-Installed {
    $before = Get-LogLength $DaemonLog
    $exe = Join-Path $Live "$Watchdog.exe"
    $launched = Start-Process -FilePath $exe -WorkingDirectory $env:USERPROFILE -PassThru
    # Held from now on, so its exit code can be read once it has ended.
    [void]$launched.Handle
    $script:Started = $launched
    $deadline = New-Deadline $WaitSeconds
    while ((Get-Left $deadline) -gt 0) {
        if ($launched.HasExited) {
            throw [StepFailed]::new("the watchdog ended at once with $($launched.ExitCode); see $Logs")
        }
        if (Test-Ready $launched $before) {
            Assert-StartAlone
            return
        }
        Start-Sleep -Milliseconds 100
    }
    $box = Get-Box $launched
    if ($box) {
        throw [StepFailed]::new("the new watchdog could not start the program and shows a window titled `"$box`"")
    }
    throw [StepFailed]::new("the program did not say it runs within $WaitSeconds s; see $Logs")
}

# Ends whatever of a failed start still runs: the daemon by WM_CLOSE. A
# watchdog that shows a box never had a daemon (see Get-Box), so it holds
# nothing to release; WM_CLOSE from taskkill does not close its box
# (measured in the VM), so the one this script started is ended outright,
# in this session only, and only while it shows one.
function Stop-FailedStart {
    try {
        Stop-Installed
    } catch [StepFailed] {
        $started = $script:Started
        if ($null -eq $started -or -not (Get-Box $started)) { throw }
        $deadline = New-Deadline $WaitSeconds
        Request-Close $started $deadline -Force
        if (@(Wait-Exit (Get-Installed) $deadline).Count -gt 0) { throw }
    }
}

# --- Files ----------------------------------------------------------------

function Assert-Built {
    if (@(@($Live, $New, $Old) | Where-Object { Test-Within $From $_ }).Count -gt 0) {
        Stop-Script 1 "the build folder $From is one this script replaces; build in your checkout. Nothing was changed."
    }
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
    $script:MadeNew = $true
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

# --- The Run value --------------------------------------------------------

# The Run value as stored: its kind and its text unexpanded; $null when
# there is none. A key that cannot be read is an error, not "none".
function Get-RunEntry {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($RunKey, $false)
    if ($null -eq $key) { return $null }
    try {
        if ($key.GetValueNames() -notcontains $RunName) { return $null }
        return [pscustomobject]@{
            Kind = $key.GetValueKind($RunName)
            Data = $key.GetValue($RunName, $null, 'DoNotExpandEnvironmentNames')
        }
    } finally {
        $key.Dispose()
    }
}

# Writes the Run value as $Entry holds it, or removes it for $null.
function Set-RunEntry($Entry) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($RunKey)
    try {
        if ($null -ne $Entry) {
            $key.SetValue($RunName, $Entry.Data, $Entry.Kind)
        } elseif ($key.GetValueNames() -contains $RunName) {
            $key.DeleteValue($RunName)
        }
    } finally {
        $key.Dispose()
    }
}

# Makes the Run value ours, and notes that it did, unless it already is.
# Read again here: it may have changed while the program quit.
function Set-OurRunEntry {
    $previous = Get-RunEntry
    $script:PreviousRun = $previous
    if (Test-Ours $previous) { return }
    if ($null -ne $previous) {
        Say "the Run value $RunName was $($previous.Data) ($($previous.Kind)); it now starts this install"
    }
    Set-RunEntry $Ours
    $script:RunChanged = $true
}

# Compared ordinally, ignoring case as the file system does.
function Test-Ours($Entry) {
    if ($null -eq $Entry -or $Entry.Kind -ne $Ours.Kind) { return $false }
    return [string]::Equals([string]$Entry.Data, $Ours.Data, [StringComparison]::OrdinalIgnoreCase)
}

# --- Install and upgrade --------------------------------------------------

# Each move is recorded once it is made, so putting things back moves
# only what this run moved, whatever appeared beside it meanwhile.
function Install-New {
    Copy-ToNew
    if ($script:HadInstall) {
        Rename-Item -LiteralPath $Live -NewName (Split-Path -Leaf $Old)
        $script:MovedLive = $true
    }
    Rename-Item -LiteralPath $New -NewName (Split-Path -Leaf $Live)
    $script:MadeNew = $false
    $script:MovedNew = $true
    Set-OurRunEntry
    Start-Installed
}

# Removes the new folder and puts back the old one, as far as this run
# made and moved them.
function Restore-Folders {
    if ($script:MovedNew) {
        Remove-Item -LiteralPath $Live -Recurse -Force
        $script:MovedNew = $false
    }
    if ($script:MovedLive) {
        Rename-Item -LiteralPath $Old -NewName (Split-Path -Leaf $Live)
        $script:MovedLive = $false
    }
    if ($script:MadeNew) {
        Remove-Item -LiteralPath $New -Recurse -Force
        $script:MadeNew = $false
    }
}

# Ends the start this run made, if it made one. Without one, the old
# program is whatever runs, and nothing of it is closed: a copy the user
# started meanwhile makes this step fail instead.
function Stop-OwnStart {
    if ($null -ne $script:Started) {
        Stop-FailedStart
    } elseif (@(Get-Installed).Count -gt 0) {
        throw [StepFailed]::new('a copy of the program started during the install still runs')
    }
}

# Puts back the Run value this run changed, unless something else has
# changed it since: that value is newer than the one kept.
function Restore-RunEntry {
    if (-not $script:RunChanged) { return }
    $now = Get-RunEntry
    if (-not (Test-Ours $now)) {
        Say "left the Run value $RunName as it is: it changed during the install"
        return
    }
    Set-RunEntry $script:PreviousRun
}

# Runs one step of putting things back; adds what failed to $Failed.
function Invoke-Undo($Failed, [string]$What, [scriptblock]$Step) {
    try {
        & $Step
    } catch {
        $Failed.Add("$What failed ($($_.Exception.Message))")
    }
}

# Puts back what Install-New changed, each step whatever the others did,
# and starts the old program again if it ran. The folders are touched only
# once nothing from them runs, and the old program started only once all
# is back. Adds each step that failed to $Failed.
function Restore-Old($Failed) {
    Invoke-Undo $Failed 'ending the failed start' { Stop-OwnStart }
    if ($Failed.Count -eq 0) {
        Invoke-Undo $Failed 'putting the old folder back' { Restore-Folders }
    }
    Invoke-Undo $Failed "putting the Run value $RunName back$(Get-PreviousRunText)" { Restore-RunEntry }
    if ($Failed.Count -eq 0 -and $script:WasRunning) {
        Invoke-Undo $Failed 'starting the old program again' { Start-Installed }
    }
}

# The Run value as it was, for a user who must put it back by hand.
function Get-PreviousRunText {
    $previous = $script:PreviousRun
    if ($null -eq $previous) { return ' (there was none)' }
    return " (it was $($previous.Kind) $($previous.Data))"
}

# What to do when putting things back failed, from the moves still not
# undone.
function Get-RecoveryHint {
    if (-not $script:HadInstall) {
        return 'Once nothing of auto-clicker runs, run this again with -Uninstall to remove what is left.'
    }
    if (-not $script:MovedLive) {
        return "The old version is in ${Live}: run auto-clicker.exe in it."
    }
    if ($script:MovedNew) {
        return "The old version is in $Old and the failed one in ${Live}: once nothing of auto-clicker runs, delete $Live, rename $Old to auto-clicker and run auto-clicker.exe in it."
    }
    return "The old version is in ${Old}: rename it to auto-clicker and run auto-clicker.exe in it."
}

function Undo-Install([string]$Why) {
    $failed = New-Object 'Collections.Generic.List[string]'
    Restore-Old $failed
    if ($failed.Count -gt 0) {
        Stop-Script 2 "the install failed ($Why), and putting it back did not finish: $($failed -join '; '). $(Get-RecoveryHint)"
    }
    $state = if ($script:WasRunning) { 'the old version is back and runs' } elseif ($script:HadInstall) { 'the old version is back' } else { 'nothing is left of it' }
    Stop-Script 1 "the install failed ($Why); $state."
}

function Remove-OldInstall {
    if (-not $script:MovedLive) { return }
    try {
        Remove-Item -LiteralPath $Old -Recurse -Force
    } catch {
        Say "warning: the new version runs, but $Old could not be deleted ($($_.Exception.Message)); delete it by hand before the next upgrade"
    }
}

function Stop-ForUpgrade {
    try {
        Stop-Installed
    } catch {
        $why = $_.Exception.Message
        if ((Test-ClosedDaemon) -and @(Get-Installed $Daemon).Count -eq 0) { Restart-AfterRefusal $why }
        Stop-Script 1 "$why. Nothing was changed; run this again once that is done."
    }
    $script:WasRunning = Test-ClosedDaemon
}

# The daemon this run asked to quit has, but its watchdog stays: start the
# installed program again.
function Restart-AfterRefusal([string]$Why) {
    try {
        Start-Installed
    } catch {
        Stop-Script 1 "$Why. Nothing was changed, but the installed program did not start again: $($_.Exception.Message)."
    }
    Stop-Script 1 "$Why. Nothing was changed and the installed program runs again; run this again once that is done."
}

function Invoke-Install {
    Assert-Built
    Assert-NoOtherCopy
    Resolve-Leftovers
    $script:HadInstall = Test-Path -LiteralPath $Live
    $script:PreviousRun = Get-RunEntry
    Stop-ForUpgrade
    try {
        Install-New
    } catch {
        Undo-Install $_.Exception.Message
    }
    Remove-OldInstall
    Say "installed in $Live; it runs now, and starts at login unless it is turned off under Settings, Apps, Startup"
}

# --- Uninstall ------------------------------------------------------------

function Invoke-Uninstall {
    try {
        Stop-Installed
    } catch {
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
    try {
        $entry = Get-RunEntry
        if ($null -eq $entry) { return }
        if (-not (Test-Ours $entry)) {
            Say "left the Run value $RunName alone: it starts $($entry.Data), not this install"
            return
        }
        Set-RunEntry $null
    } catch {
        Stop-Script 1 "the program is stopped, but its Run value could not be removed ($($_.Exception.Message)); nothing was removed"
    }
}

function Remove-Folder([string]$Folder) {
    try {
        Remove-Item -LiteralPath $Folder -Recurse -Force
    } catch {
        Stop-Script 1 "the program is stopped and no longer starts at login, but $Folder could not be deleted ($($_.Exception.Message)); once nothing holds it open, run this again with -Uninstall to remove what is left"
    }
}

Assert-Runnable
Lock-Install
try {
    if ($Uninstall) { Invoke-Uninstall } else { Invoke-Install }
} finally {
    # Run with & from a PowerShell that stays open, the lock would
    # otherwise outlive the script.
    $script:Lock.Dispose()
}
exit 0
