# koon-apps

Native desktop utilities for **Kōon OS**, written in Rust with [Iced](https://iced.rs) 0.14. The six apps share one glassmorphic theme, take their accent colour from the current wallpaper, and expose state to the rest of the desktop over D-Bus.

## Applications

| App | Purpose | D-Bus name | CLI flags | Suggested hotkey |
| --- | --- | --- | --- | --- |
| `koon-hub` | OS (`rpm-ostree`) and Flatpak updates, maintenance recipes, gaming stack | `org.koon.Hub` | none | |
| `koon-perf` | Power profiles, GPU mode, live system telemetry | `org.koon.Perf` | none | |
| `koon-audio` | Output devices, per-app volume, system-wide 10-band parametric EQ | `org.koon.Audio` | none | |
| `koon-capture` | Screenshots and instant replay | `org.koon.Capture` | `--fullscreen`, `--region`, `--window`, `--no-clipboard`, `--save-replay`, `--replay-start [SECS]`, `--replay-stop`, `--daemon [SECS]` | `PrintScreen` → `koon-capture --region` |
| `koon-clip` | Clipboard history and quick notes | `org.koon.Clip` | `--daemon`, `--toggle`, `--show`, `--hide`, `--clear`, `--clear-all` | `Super+V` → `koon-clip --toggle` |
| `koon-wall` | Wallpaper gallery and accent palette | `org.koon.Wall` | `--set PATH`, `--restore`, `--reset`, `--palette PATH` | |

`koon-capture`, `koon-clip` and `koon-wall` also accept `-h`/`--help` and `-V`/`--version`. Run any of the six without arguments to open its window.

**Hotkeys are not registered by the apps.** Bind them in your compositor or desktop settings. For example, in Hyprland:

```ini
bind = , Print, exec, koon-capture --region
bind = SUPER, V, exec, koon-clip --toggle
```

### D-Bus

All names are on the session bus, with object paths of the form `/org/koon/<Name>`. A name is available only while its owner is running:

- `org.koon.Hub`, `org.koon.Perf`, `org.koon.Audio`, `org.koon.Wall`: the app itself.
- `org.koon.Capture`: the replay daemon (`koon-capture --daemon`).
- `org.koon.Clip`: the clipboard daemon (`koon-clip --daemon`), or a popup when no daemon is running. The popup also owns `org.koon.Clip.Popup`.

### Autostart

Two entries are installed to `/etc/xdg/autostart` by a system-wide install:

- `koon-clip --daemon` records clipboard history.
- `koon-wall --restore` re-applies the saved wallpaper and accent colour.

### Files

| Path | Contents |
| --- | --- |
| `~/Pictures/Screenshots` | Screenshots |
| `~/Videos/Clips` | Replay clips |
| `~/.local/share/koon-clip/` | Clipboard history and quick notes |
| `~/.config/koon/theme.json` | Wallpaper and accent palette |

## Workspace layout

| Crate | Role |
| --- | --- |
| `crates/koon-ui` | Shared theme, typography, widgets and live accent updates |
| `crates/koon-ipc` | D-Bus services, client proxies and shared types (`org.koon.*`) |
| `crates/koon-sys` | Process execution, XDG paths, atomic writes, `pkexec` elevation (no GUI dependency) |
| `crates/koon-dist` | Release manifest: binaries, desktop entries and tarball layout, checked by tests |
| `apps/koon-*` | The six applications |

## Runtime dependencies

The apps call external tools. Install the ones for the features you use.

| Used by | Dependencies |
| --- | --- |
| `koon-audio` | `pipewire` (`pw-dump`, `pw-cli`), WirePlumber (`wpctl`), `pactl` |
| `koon-capture` screenshots | `grim`, `slurp` (region), `wl-clipboard`, `notify-send` (notifications) |
| `koon-capture` window capture | Hyprland, Sway or niri |
| `koon-capture` replay | `gpu-screen-recorder`, or `wf-recorder` with `ffmpeg` |
| `koon-clip` | `wl-clipboard` |
| `koon-wall` | `swww` or `swaybg` |
| `koon-perf` | `power-profiles-daemon`, `supergfxctl` (GPU mode), `nvidia-smi` (NVIDIA telemetry) |
| `koon-hub` | `rpm-ostree`, `flatpak`, `pkexec` |

## Building

Requirements:

- Linux
- Rust 1.89 or newer
- `pkg-config` and the development headers for `libxkbcommon`, Wayland and D-Bus. On Debian-based systems:

  ```sh
  sudo apt-get install pkg-config libxkbcommon-dev libwayland-dev libdbus-1-dev
  ```

```sh
cargo test --workspace   # run the tests
make lint                # rustfmt check and clippy
make build               # release binaries in target/release
make dist                # dist/koon-apps-linux-x86_64.tar.gz and .sha256
make dist-check          # verify the tarball against the koon-dist manifest
```

## Installing

`make install` copies already-built binaries, so build first:

```sh
make build
sudo make install PREFIX=/usr
```

The default `PREFIX` is `/usr/local`, and `DESTDIR` is supported for packaging. To remove the apps, run `sudo make uninstall PREFIX=/usr` with the same prefix you installed with.

### From a release tarball

```sh
tar -xzf koon-apps-linux-x86_64.tar.gz
cd koon-apps-linux-x86_64
./install.sh                   # current user, under ~/.local and ~/.config
sudo ./install.sh --system     # system-wide
```

Add `--uninstall` (with `--system` if you used it) to remove them.

## License

Copyright (C) 2026 Egehan Şımarık

This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version (`GPL-3.0-or-later`). It is distributed without any warranty. See [LICENSE](LICENSE) for the full text.
