<#
.SYNOPSIS
Checks that install.ps1 names a key release still owed behind a window
running as administrator, in a Windows desktop session.

.DESCRIPTION
Run it elevated in the test VM's desktop, after a release build, with
nothing of auto-clicker installed or running in the session:

    scripts/windows-vm/vm run --elevated --timeout 400 --workdir C:\work\<tree> -- powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\check-owed-release.ps1

The program and install.ps1 refuse to run elevated, so this script runs its
unelevated half (-Step) through a one-off scheduled task, as the daemon's
device tests do. That half installs the program set to hold F13, brings a
window of its own in front and starts the hold with the clicking hotkey.
This half then brings an elevated window in front, so the daemon's release
of F13 cannot arrive, and upgrades: install.ps1 must exit 1 naming the
owed release. Once the elevated window has closed, an upgrade must pass.
It uninstalls at the end and puts back any config.toml it found. It prints
one line per check and exits with the number of checks that failed.
#>
[CmdletBinding()]
param(
    # The unelevated half's step: hold, upgrade or uninstall.
    [string]$Step,
    # Where the unelevated half writes its result.
    [string]$Out
)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'

$Install = Join-Path $PSScriptRoot 'install.ps1'
$Work = Join-Path $env:TEMP 'auto-clicker-owed'
$Config = Join-Path $env:APPDATA 'auto-clicker\config.toml'
$Hold = "version = 1`ntray_start_delay = 0`n`n[clicker]`nmode = `"hold_key`"`nkey = `"f13`"`n"
$script:Failed = 0

Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class OwedInput
{
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort vk, scan; public uint flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Explicit)] struct UNION { [FieldOffset(0)] public MOUSEINPUT m; [FieldOffset(0)] public KEYBDINPUT k; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public UNION u; }
    [StructLayout(LayoutKind.Sequential)] struct RECT { public int left, top, right, bottom; }

    [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out RECT rect);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vk);

    static uint Send(INPUT[] inputs) { return SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT))); }

    static INPUT Key(ushort vk, bool up)
    {
        var input = new INPUT { type = 1 };
        input.u.k.vk = vk;
        input.u.k.flags = up ? 2u : 0u;
        return input;
    }

    static INPUT Button(uint flags)
    {
        var input = new INPUT { type = 0 };
        input.u.m.flags = flags;
        return input;
    }

    // A left click on the window's title bar, which brings it in front.
    public static uint ClickTitle(IntPtr window)
    {
        RECT r;
        GetWindowRect(window, out r);
        SetCursorPos((r.left + r.right) / 2, r.top + 15);
        return Send(new[] { Button(2), Button(4) });
    }

    // Ctrl+Shift+F6, pressed and let go: the clicking hotkey.
    public static uint Hotkey()
    {
        return Send(new[] { Key(0x11, false), Key(0x10, false), Key(0x75, false), Key(0x75, true), Key(0x10, true), Key(0x11, true) });
    }

    public static bool F13Down() { return (GetAsyncKeyState(0x7C) & 0x8000) != 0; }
}
'@

function Check([bool]$Passed, [string]$What) {
    if ($Passed) {
        Write-Host "PASS $What"
    } else {
        Write-Host "FAIL $What"
        $script:Failed++
    }
}

# Lets a window of this script draw and take clicks for $Ms milliseconds.
function Wait-Pumping([int]$Ms) {
    $until = (Get-Date).AddMilliseconds($Ms)
    while ((Get-Date) -lt $until) {
        [System.Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 20
    }
}

# A topmost window of this script, clicked until it is in front.
function Show-InFront([string]$Title) {
    $form = New-Object System.Windows.Forms.Form
    $form.Text = $Title
    $form.TopMost = $true
    $form.Width = 600
    $form.Height = 400
    $form.StartPosition = 'CenterScreen'
    $form.Show()
    Wait-Pumping 1000
    for ($i = 0; $i -lt 5 -and [OwedInput]::GetForegroundWindow() -ne $form.Handle; $i++) {
        [void][OwedInput]::ClickTitle($form.Handle)
        Wait-Pumping 1000
    }
    return $form
}

# --- The unelevated half --------------------------------------------------

# Runs install.ps1 and gives its exit code and output.
function Invoke-Install([string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $text = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Install @Arguments 2>&1 | Out-String
    return "exit=$LASTEXITCODE`n$text"
}

function Start-Hold {
    $result = Invoke-Install @()
    $form = Show-InFront 'unelevated'
    $front = [OwedInput]::GetForegroundWindow() -eq $form.Handle
    [void][OwedInput]::Hotkey()
    $until = (Get-Date).AddSeconds(10)
    while (-not [OwedInput]::F13Down() -and (Get-Date) -lt $until) { Wait-Pumping 50 }
    $form.Close()
    return "$result`nfront=$front held=$([OwedInput]::F13Down())"
}

function Invoke-Step {
    $result = switch ($Step) {
        'hold' { Start-Hold }
        'upgrade' { Invoke-Install @() }
        'uninstall' { Invoke-Install @('-Uninstall') }
    }
    Set-Content -LiteralPath "$Out.tmp" -Value $result
    Move-Item -LiteralPath "$Out.tmp" -Destination $Out -Force
}

# --- The elevated half ----------------------------------------------------

# Runs a step unelevated, in this desktop, and gives what it wrote.
function Invoke-Unelevated([string]$Name) {
    $result = Join-Path $Work "$Name.out"
    Remove-Item -LiteralPath $result -ErrorAction SilentlyContinue
    $task = "auto-clicker-owed-$Name"
    $command = "powershell -NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Step $Name -Out `"$result`""
    & schtasks.exe /create /tn $task /tr $command /sc once /st 23:59 /rl limited /it /f | Out-Null
    & schtasks.exe /run /tn $task | Out-Null
    $until = (Get-Date).AddSeconds(90)
    while (-not (Test-Path -LiteralPath $result) -and (Get-Date) -lt $until) { Wait-Pumping 200 }
    & schtasks.exe /delete /tn $task /f | Out-Null
    if (-not (Test-Path -LiteralPath $result)) { return "no result from $Name" }
    $text = Get-Content -LiteralPath $result -Raw
    Write-Host $text
    return $text
}

function Set-HoldConfig {
    New-Item -ItemType Directory -Force -Path (Split-Path $Config) | Out-Null
    if (Test-Path -LiteralPath $Config) { Copy-Item -LiteralPath $Config -Destination (Join-Path $Work 'config.toml') }
    [IO.File]::WriteAllText($Config, $Hold)
}

function Restore-Config {
    Remove-Item -LiteralPath $Config
    $kept = Join-Path $Work 'config.toml'
    if (Test-Path -LiteralPath $kept) { Move-Item -LiteralPath $kept -Destination $Config }
}

function Invoke-Check {
    New-Item -ItemType Directory -Force -Path $Work | Out-Null
    Set-HoldConfig
    try {
        $held = Invoke-Unelevated 'hold'
        Check ($held -match 'exit=0' -and $held -match 'held=True') 'installed, and the hotkey started holding F13'
        $elevated = Show-InFront 'elevated'
        Check ([OwedInput]::GetForegroundWindow() -eq $elevated.Handle) 'an elevated window is in front'
        $owed = Invoke-Unelevated 'upgrade'
        Check ($owed -match 'exit=1') 'the upgrade exits 1'
        Check ($owed -match 'a key release is still waiting; close the window running as administrator') 'and names the release still owed'
        Check ($owed -match 'the installed program runs again') 'and starts the installed program again'
        $elevated.Close()
        Wait-Pumping 3000
        Check ((Invoke-Unelevated 'upgrade') -match 'exit=0') 'once the elevated window closed, the upgrade exits 0'
        Check ((Invoke-Unelevated 'uninstall') -match 'exit=0') 'uninstall exits 0'
    } finally {
        Restore-Config
    }
    Write-Host "$script:Failed checks failed"
    exit $script:Failed
}

if ($Step) { Invoke-Step } else { Invoke-Check }
