<#
.SYNOPSIS
Hands one command to the runner in tester's desktop and waits for its result.

.DESCRIPTION
Run over SSH by `vm run`. Writes the job into the queue's inbox (a temp file,
then a rename, so the runner never reads half a job) with an absolute
deadline, TimeoutSeconds from now, which the runner ends it at however long it
waited in the queue. It waits for result.json for that long plus a grace, prints the job's stdout and stderr, and exits with the
job's exit code: 124 when the job hit its deadline, 125 when the runner could
not run it, 126 when no result came back in time, 127 when this script itself
failed (it says why on stderr).

The command arrives base64-encoded (UTF-8) so no shell between the dev box and
here rewrites its quoting.
#>
param(
    [Parameter(Mandatory)] [string] $CommandBase64,
    [ValidateRange(1, 3600)] [int] $TimeoutSeconds = 120,
    [string] $WorkDir = 'C:\work',
    [ValidateSet('normal', 'high')] [string] $Queue = 'normal'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$QueueDir = "C:\wn01\queue\$Queue"
# Time the runner may take to pick a job up and write its result back.
$GraceSeconds = 60

# The job's text in a file of its outbox. Its processes are ended before
# result.json is written, but one may still be letting go of the file, which
# it held open for writing: sharing it both ways keeps that from failing the
# read. UTF-8, with a byte order mark honoured, as File.ReadAllText reads.
function Read-Output([string] $Path) {
    $share = [IO.FileShare]::ReadWrite
    $stream = New-Object IO.FileStream $Path, ([IO.FileMode]::Open), ([IO.FileAccess]::Read), $share
    $reader = New-Object IO.StreamReader $stream, ([Text.Encoding]::UTF8), $true
    try {
        return $reader.ReadToEnd()
    } finally {
        $reader.Dispose()
    }
}

function Wait-Result([string] $Path, [datetime] $Deadline) {
    # Queued events: a rename that lands between the check and the wait still
    # wakes the wait. Every name: result.json arrives by a rename.
    $watcher = New-Object IO.FileSystemWatcher (Split-Path $Path), '*'
    Register-ObjectEvent -InputObject $watcher -EventName Renamed -SourceIdentifier 'wn01-result' | Out-Null
    $watcher.EnableRaisingEvents = $true
    try {
        while (-not (Test-Path -LiteralPath $Path)) {
            $left = [int] [Math]::Ceiling(($Deadline - (Get-Date)).TotalSeconds)
            if ($left -le 0) {
                return $false
            }
            Wait-Event -SourceIdentifier 'wn01-result' -Timeout $left | Remove-Event
        }
        return $true
    } finally {
        Unregister-Event -SourceIdentifier 'wn01-result'
        $watcher.Dispose()
    }
}

# Writes the job into the inbox: a temp file, then a rename.
function Submit-Job([string] $Inbox, [string] $Id, [datetime] $Submitted) {
    $command = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($CommandBase64))
    New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null
    $expires = $Submitted.AddSeconds($TimeoutSeconds).ToString('o')
    $job = @{ command = $command; workDir = $WorkDir; timeoutSeconds = $TimeoutSeconds; expiresUtc = $expires } | ConvertTo-Json -Compress
    [IO.File]::WriteAllText((Join-Path $Inbox "$Id.tmp"), $job)
    Move-Item -LiteralPath (Join-Path $Inbox "$Id.tmp") -Destination (Join-Path $Inbox "$Id.json")
}

# Prints the job's output and what the runner said, and returns its exit code.
function Write-Result([string] $Out) {
    $result = Get-Content -LiteralPath (Join-Path $Out 'result.json') -Raw | ConvertFrom-Json
    foreach ($stream in @{ path = 'stdout.txt'; writer = [Console]::Out }, @{ path = 'stderr.txt'; writer = [Console]::Error }) {
        $file = Join-Path $Out $stream.path
        if (Test-Path -LiteralPath $file) {
            $stream.writer.Write((Read-Output $file))
        }
    }
    if ($result.error) {
        [Console]::Error.WriteLine("runner: $($result.error)")
    }
    if ($result.timedOut) {
        [Console]::Error.WriteLine("runner: the job hit its $TimeoutSeconds s deadline and was ended")
    }
    return [int] $result.exitCode
}

# Hands the job in and waits for its result; returns the exit code.
function Invoke-RunJob([string] $Inbox, [string] $Id, [string] $Out) {
    New-Item -ItemType Directory -Path $Out -Force | Out-Null
    $submitted = [DateTime]::UtcNow
    Submit-Job $Inbox $Id $submitted
    # By then the runner has ended the job, unless the runner itself is gone.
    if (-not (Wait-Result (Join-Path $Out 'result.json') $submitted.ToLocalTime().AddSeconds($TimeoutSeconds + $GraceSeconds))) {
        [Console]::Error.WriteLine("no result from the $Queue runner within $($TimeoutSeconds + $GraceSeconds) s; is it running?")
        return 126
    }
    return Write-Result $Out
}

$inbox = Join-Path $QueueDir 'inbox'
$id = [guid]::NewGuid().ToString('N')
$out = Join-Path $QueueDir "outbox\$id"
try {
    exit (Invoke-RunJob $inbox $id $out)
} catch {
    # A failure here must not pass for the job's own result.
    [Console]::Error.WriteLine("run-job.ps1 failed: $_")
    exit 127
} finally {
    Remove-Item -LiteralPath (Join-Path $inbox "$id.tmp"), (Join-Path $inbox "$id.json") -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $out -Recurse -Force -ErrorAction SilentlyContinue
}
