# Windows

These steps are for Windows 11 on an x64 PC. As on Linux, the computer builds the program itself from this repository, and the install script copies what it built: nothing is downloaded but the build tools and the Rust libraries the program uses, from crates.io, at the exact versions in `Cargo.lock`. The program opens no network connection. Each command is one line; paste it into PowerShell (Terminal in the Start menu) as your own user, not as administrator.

The rest of the guide holds on Windows too, with the files under other folders (see [Files](#files)), except where it names something of Linux's (layer-shell, the session bus, `/dev/uinput`); what differs is under [What is different on Windows](#what-is-different-on-windows).

## Once per computer

1. Install the build tools: Microsoft's C++ compiler and the Windows SDK, Rust, and Git. Each asks for permission to change the computer:
   `winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --source winget --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`
   `winget install --id Rustlang.Rustup --exact --source winget`
   `winget install --id Git.Git --exact --source winget`
2. Close PowerShell and open it again, so it finds the new tools, then pick Rust's stable toolchain:
   `rustup default stable`
3. Download this repository:
   `git clone https://github.com/tobylo/auto-clicker.git $HOME\auto-clicker`

## Build and install

1. Build it. The first build takes a few minutes:
   `cd $HOME\auto-clicker; cargo build --locked --release`
2. Install it, and start it now and at every login:
   `powershell -ExecutionPolicy Bypass -File $HOME\auto-clicker\packaging\windows\install.ps1`

The script copies the three programs (`auto-clicker.exe`, the program; `auto-clicker-watchdog.exe`, which starts it and lets go of every key and button should it die; and `auto-clicker-settings.exe`, the settings window) and the licences to `%LOCALAPPDATA%\Programs\auto-clicker`. It registers the watchdog to start at login, under the name `auto-clicker` in your user's `Run` key, and starts it. It needs no administrator rights, and it refuses to run as administrator, as the program does.

The icon then appears in the system tray, at first among the hidden icons behind the arrow (^) beside the clock. To keep it in view, drag it from there onto the taskbar, or turn it on under Settings, Personalization, Taskbar, Other system tray icons. After **Quit**, start it again by logging in again, or with:
`& "$env:LOCALAPPDATA\Programs\auto-clicker\auto-clicker.exe"`

To stop it starting at login without uninstalling, turn off "auto-clicker-watchdog" under Settings, Apps, Startup.

## SmartScreen and Defender

The program is not signed. SmartScreen asks about programs that came from a download, and one you built yourself does not: in the test VM, the programs built and installed this way started without a prompt. If Windows does show "Windows protected your PC", choose **More info**, then **Run anyway**. Smart App Control (Windows Security, App and browser control), when it is on, can block programs that are not signed, and Windows offers no way to allow a single program past it.

Microsoft Defender may report the program, since it presses keys and clicks for you as some unwanted programs do. If it does, open Windows Security, Virus and threat protection, Protection history, check that the file it names is one of the three programs, in `%LOCALAPPDATA%\Programs\auto-clicker` or in `target\release` of your copy of the repository, and that the report came as you built or installed it; only then choose **Allow on device**. Allow nothing else it reports. Then run the install command again.

## Updating

The program does not update itself. To install a newer version:

1. Fetch the new commits and list them:
   `cd $HOME\auto-clicker; git fetch; git log --oneline HEAD..origin/main`
2. Read what they change, all of it in one diff:
   `git diff HEAD origin/main`
   The program presses keys and reads keyboards: don't go on past a change you don't trust.
3. Bring them in:
   `git merge --ff-only origin/main`
4. If that succeeded, build:
   `cargo build --locked --release`
5. If that succeeded, install it over the running one:
   `powershell -ExecutionPolicy Bypass -File $HOME\auto-clicker\packaging\windows\install.ps1`

The script asks the running program to quit, as **Quit** does, and waits up to 10 seconds for it, the watchdog and the settings window to end; quitting closes the settings window, unsaved changes included. It copies the new programs to `auto-clicker.new` beside the installed folder, renames the installed folder to `auto-clicker.old` and the new one into its place, starts the new one, and then deletes `auto-clicker.old`. It counts the new version as started only once it has said it runs. Only one run of the script goes at a time. If any step fails, it puts the old folder back, starts the old program again, says what failed and exits with 1; if even that fails, it says where the old program is and what to do, and exits with 2. If the program does not quit within the 10 seconds (its tray menu left open, say), the script changes nothing and says so. If only the last step fails, the new version runs and the script warns that `auto-clicker.old` is left: delete it before the next update, which otherwise stops and names it.

If a key or button the program held is still waiting to be let go, because a window running as administrator is in front (see [Programs running as administrator](#programs-running-as-administrator)), the watchdog stays until it can let it go, and the script stops with "a key release is still waiting; close the window running as administrator", changes nothing, and starts the installed program again (which starts nothing until the release is delivered). Close that window or switch away from it, then run the script again.

## If it does not start

The program writes its messages to `%LOCALAPPDATA%\auto-clicker\logs\auto-clicker.log`, and the watchdog to `auto-clicker-watchdog.log` beside it. When another copy already runs in your session, or it was started as administrator, it says so in a message box; other failures at start are only in the log. When it runs but cannot click or read hotkeys, or cannot start a run yet (an earlier copy is still letting go of held keys, say), the tray's tooltip says why.

## Uninstall

1. Quit the program, remove it and its start at login:
   `powershell -ExecutionPolicy Bypass -File $HOME\auto-clicker\packaging\windows\install.ps1 -Uninstall`
2. Optionally, delete the downloaded copy and the build:
   `Remove-Item -Recurse -Force $HOME\auto-clicker`
   and the build tools, under Settings, Apps, Installed apps, if nothing else of yours needs them.
3. Optionally, delete your settings:
   `Remove-Item -Recurse -Force "$env:APPDATA\auto-clicker"`
4. Optionally, delete your recordings, which can hold the keys you typed while recording, and the program's remembered state and logs:
   `Remove-Item -Recurse -Force "$env:LOCALAPPDATA\auto-clicker"`

## Files

| What | Where |
| --- | --- |
| The programs | `%LOCALAPPDATA%\Programs\auto-clicker` |
| Settings (`config.toml`) | `%APPDATA%\auto-clicker` |
| Recordings, the current recording, logs | `%LOCALAPPDATA%\auto-clicker` |

The program reads `config.toml` when it starts, and the settings window writes all of it anew on a save. To edit it by hand, quit the program first, then start it again (see [Configuration](configuration.md)).

## What is different on Windows

### Hotkeys

The hotkeys work as on Linux, with the same defaults, and the settings window changes them. Windows itself decides which program gets a combination: one that another program has taken is refused, and the tooltip names the hotkey and why.

- **Keys that share a code with their keypad twin are refused.** Windows sends the same hotkey for Enter and keypad Enter, and for Home, End, the arrows, Page Up, Page Down, Insert and Delete and their keypad keys, without saying which was pressed, so a hotkey on any of those keys is refused.
- **Games that switch hotkeys off.** A game can ask Windows to switch off every other program's hotkeys while it has the focus. While such a game is in front, a hotkey does not start clicking, recording or playback: the game gets the key instead. Start from the tray (its countdown gives you time to switch to the game) and the run's own stop hotkey still works, since the program reads the keyboard while a run is active and looks only for the hotkeys that stop it. No game has been seen doing this yet; the guide will name the ones that are.

### Programs running as administrator

Windows does not let a program reach a window that runs as administrator unless it runs as administrator too, and this program refuses to: it would then read its settings, recordings and its own files, which any of your programs can change, with an administrator's rights. So it cannot click into a game that runs as administrator, and Windows does not say when it drops what the program sends there.

- **A start into such a window is refused.** The clicking and playback hotkeys, with such a window in front, start nothing, and the tooltip says "Auto Clicker can't click into a program running as administrator". A game whose anti-cheat hides how it runs from other programs is treated the same way, so its hotkey starts are refused too; start from the tray and switch to the game during the countdown. The recording hotkey is not refused: a recording only reads, and starts as usual.
- **A release Windows drops is sent again.** When a run lets go of a key or button while such a window is in front (or the screen is locked, or the session is switched away), the release may not arrive. The program keeps it and sends it again as soon as it can: when another window comes in front, the screen unlocks or the session returns. It then lands in whatever window is in front at that moment, which may not be the game that got the press.
- **It tries five more times, then waits.** If a release is refused while nothing changes, the program tries again five times over about three seconds (100 ms after the refusal, then each wait twice the last). A program that blocks input through all five and then lets it through, with the same window in front, leaves the release waiting until the next change of window, desktop or session.
- **A button let go over a window running as administrator** may not arrive when that window is not the one in front: the program can only tell whether the window in front would take it.
- **Games whose anti-cheat ignores injected input** ignore this program's clicks and keys too, whatever they run as. The program never installs a driver to get past that.

### The program itself

- The countdown and the badges show in windows of the program's own, on every screen, so no layer-shell is needed; the settings and switches are those of [Using it](using.md).
- Exit statuses: 0 after Quit; 3 when another copy already runs in the session; 4 when started as administrator; 5 when started with arguments it does not take, or when it could not start its watchdog; 6 when its watchdog ended; 1 for any other failure. The watchdog ends with the status the program ended with, or 1 when it could not start it.

### Recordings and the stop

A recording keeps where the pointer was, as on Linux (see [Recording](recording.md)). One detail applies to the stop, when you stop a recording with its registered hotkey and the recording keeps the pointer's position at the stop: the pointer showing, on the screens as last read (no change of the screens handled at or after the stop), and those the recording's own screens.

- A last move followed by nothing but the stop plays as mouse movement, and the pointer is then put back where it was. The exception is a move recorded within 5 ms of the stop's position, with every press, release or wheel turn between them within 2 ms of it: the position replaces that move, and the pointer goes straight to where it was at the stop. These are recorded times, which Windows' clock can bring closer together or farther apart than the moves were.
- With no position kept at the stop (the pointer hidden, a change of the screens handled first, or other screens), that move plays as recorded and nothing puts the pointer back.
- A stop read from the keyboard, behind a game that switches hotkeys off, places that move as any other event.

### Fast clicks

Clicks at 10 to 15 ms can arrive later than the program sent them, in two cases the program cannot prevent: a mouse button's press waits for Windows to draw the screen.

- **Keep a laptop's lid open.** With the lid closed and no other display, a press can land up to about 16 ms late, and clicks at 10 to 15 ms miss the program's timing bound (99 in 100 clicks within 1 ms of their time). With the lid open, the measured laptop met that bound in 18 of 18 runs, at 300 and at 60 Hz. That is one laptop, not a promise; the lid closed with an external monitor, and a monitor switched off at its own button, were not measured ([decision record 0008](../decisions/0008-button-sendinput-waits-for-dwm.md)).
- **Let Windows settle after it starts.** While Windows' own interface draws (on the measured PC, the Widgets board, Explorer and Settings), a press can wait a frame or two of the display: 3.3 ms at 300 Hz. A 10 ms run through such a spell can miss the bound. It happens most in the first minutes after Windows starts, so before relying on clicks at 10 to 15 ms, wait about ten minutes after Windows starts. Waiting does not rule it out: one smaller spell came 30 minutes after a restart. A 60 Hz display after a boot was not measured. This too was measured on one PC and is not a promise ([decision record 0009](../decisions/0009-button-stalls-while-windows-draws.md)).

While a run is active, the program asks Windows to keep the display on, since a display turning off stops the run, as a locked screen or sleep does.

### What is not let go

The watchdog lets go of every key and button the program held when the program ends, even when it crashes or is ended from Task Manager. Two cases remain: ending the watchdog and the program together (End process tree on the watchdog), and logging off while the program holds something.
