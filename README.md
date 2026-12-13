<img src="assets/icon.svg" width="64" height="64" alt="">

# auto-clicker

An auto clicker with macro record and playback for KDE Plasma on Wayland. It lives in the system tray, and its hotkeys work inside fullscreen games. It also runs on niri and Hyprland ([setup](docs/guide/install.md#on-niri-and-hyprland)), and on Windows 11 ([install](#install-on-windows)). Written in Rust to stay light while idle.

- **Click** fast, hold a button, repeat a key or hold one, at the cursor or a fixed point.
- **Record** what the mouse and keyboard do, and **play it back** with its timing, at any speed, as often as you like.
- **Nothing stays pressed**: stopping, quitting, locking the screen or sleep lets go of every button and key.
- **No network**: the program opens no connection, and installs only from this repository.

| Hotkey | Does |
| --- | --- |
| Ctrl+Shift+F6 | Start or stop clicking |
| Ctrl+Shift+F7 | Start recording, or stop and save it |
| Ctrl+Shift+F8 | Play the current recording, or stop it |

## Install

On CachyOS or Arch Linux, with Plasma, niri or Hyprland, one line at a time in a terminal:

```fish
sudo pacman -Syu
sudo pacman -S --needed base-devel git
git clone https://github.com/tobylo/auto-clicker.git ~/auto-clicker
cd ~/auto-clicker/packaging/arch && makepkg -sif
```

To record macros, and to have the hotkeys read from the keyboards rather than Plasma's shortcuts, the person who uses it also needs the `input` group. It lets every program of theirs read every keyboard and mouse, not just this one, so read [what the permissions mean](docs/guide/install.md#what-the-permissions-mean) first. On Plasma, clicking and Plasma's shortcuts work without it; on niri and Hyprland, give them the group, since the hotkeys are read from the keyboards there. To add it (`NAME` is their login name):

```fish
sudo usermod -aG input NAME
```

On niri and Hyprland, first set up a bar with a tray and, on Hyprland without uwsm, the lines that start the service from its config: see [On niri and Hyprland](docs/guide/install.md#on-niri-and-hyprland). Then restart the computer and, logged in as that person:

```fish
systemctl --user enable --now auto-clicker
```

The icon appears in the tray.

## Install on Windows

On Windows 11, build it with Microsoft's C++ build tools, Rust and Git installed (the [Windows guide](docs/guide/windows.md) says how), then install it with the script, one line at a time in PowerShell, as your own user rather than as administrator:

```text
git clone https://github.com/tobylo/auto-clicker.git $HOME\auto-clicker
cd $HOME\auto-clicker; cargo build --locked --release
powershell -ExecutionPolicy Bypass -File $HOME\auto-clicker\packaging\windows\install.ps1
```

It installs to `%LOCALAPPDATA%\Programs\auto-clicker`, starts at every login, and the icon appears among the tray's hidden icons. The same script upgrades a running install and, with `-Uninstall`, removes it. The program is not signed: read [SmartScreen and Defender](docs/guide/windows.md#smartscreen-and-defender) and [what is different on Windows](docs/guide/windows.md#what-is-different-on-windows) first.

## Documentation

The [user guide](docs/guide/README.md) covers everything else:

- [Install, update and remove](docs/guide/install.md)
- [Windows](docs/guide/windows.md): building, installing, updating and what is different there
- [Using it](docs/guide/using.md): the tray, the hotkey, and when it stops by itself
- [Recording](docs/guide/recording.md) and its file format
- [Playing a recording](docs/guide/playback.md)
- [Settings window](docs/guide/settings-window.md)
- [Configuration](docs/guide/configuration.md): `config.toml` and key names
- [Routes: kernel or portal](docs/guide/routes.md): how clicks and hotkeys reach the desktop

What the program will do and why is in the [map](docs/planning/map.md); the work is on [the Project](https://github.com/users/tobylo/projects/4).

## Contributing

Bug reports and ideas are welcome as [issues](https://github.com/tobylo/auto-clicker/issues). The program installs only from this repository, and a pull request from outside is merged only by the maintainer, so it may wait a while or be turned down.

The [project page](https://tobylo.github.io/auto-clicker-site/) shows the install commands, hotkeys, measured figures and platform status from [`docs/facts.json`](docs/facts.json), read at a commit its repository pins. A test (`crates/core/tests/facts`) fails when the file's commands or hotkeys differ from this README as GitHub shows it, so change both together, and keep this README plain Markdown after its icon (no HTML, images or footnotes) so the test reads what GitHub shows; the page shows the change once its pin moves to a commit of `main` that has it.

Report a security problem privately, with "Report a vulnerability" under the repository's [Security tab](https://github.com/tobylo/auto-clicker/security), not in a public issue.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option. Unless you state otherwise, any contribution you submit for inclusion is licensed the same way, with no additional terms.
