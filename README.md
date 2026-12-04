# koon-apps

Native desktop utilities for **Kōon OS**, written in Rust with [Iced](https://iced.rs) 0.14. The six apps share one glassmorphic theme, take their accent colour from the current wallpaper, and expose state to the rest of the desktop over D-Bus.

## Applications

| App | Purpose | D-Bus name | CLI flags | Suggested hotkey |
| --- | --- | --- | --- | --- |
| `koon-hub` | System updates and rollback (`bootc`), Flatpak updates, setup recipes, gaming stack, error alerts | `org.koon.Hub` | `--alert`, `--watch-errors`, `--dry-run` | |
| `koon-perf` | Power profiles, GPU mode, live system telemetry | `org.koon.Perf` | none | |
| `koon-audio` | Output devices, per-app volume, system-wide 10-band parametric EQ | `org.koon.Audio` | none | |
| `koon-capture` | Screenshots and instant replay | `org.koon.Capture` | `--fullscreen`, `--region`, `--window`, `--no-clipboard`, `--save-replay`, `--replay-start [SECS]`, `--replay-stop`, `--daemon [SECS]` | `PrintScreen` → `koon-capture --region` |
| `koon-clip` | Clipboard history and quick notes | `org.koon.Clip` | `--daemon`, `--toggle`, `--show`, `--hide`, `--clear`, `--clear-all` | `Super+V` → `koon-clip --toggle` |
| `koon-wall` | Wallpaper gallery and accent palette | `org.koon.Wall` | `--set PATH`, `--restore`, `--reset`, `--palette PATH` | |

`koon-hub`, `koon-capture`, `koon-clip` and `koon-wall` also accept `-h`/`--help` and `-V`/`--version`. Run any of the six without arguments to open its window.

**Hotkeys are not registered by the apps.** Bind them in your compositor or desktop settings. For example, in Hyprland:

```ini
bind = , Print, exec, koon-capture --region
bind = SUPER, V, exec, koon-clip --toggle
```

### System maintenance and error alerts

`koon-hub` opens on **System & Maintenance**: the booted, staged and previous system images, **Check & Stage Update** (`bootc upgrade`, then `flatpak update`), **Rollback to Previous Version**, and the `ujust` setup recipes (Secure Boot key, gaming, codecs, boot options, audio). Privileged steps ask for a password through the desktop's polkit agent. A system with layered `rpm-ostree` packages is updated with `rpm-ostree` instead. The new text is in Turkish on `tr` locales and English otherwise.

`koon-hub --watch-errors` watches `bootc-fetch-apply-updates`, `supergfxd`, `nvidia-powerd`, `bluetooth` and `NetworkManager`, and the user's `pipewire`, `pipewire-pulse` and `wireplumber`. When one fails it sends a notification and opens a dialog with recovery buttons and the journal. Tasks that fail inside the hub open the same dialog. It uses only systemd, D-Bus and XDG autostart, so it works on any desktop. Compositors that do not run XDG autostart (labwc, for example) must start it themselves.

Once a minute the watcher also checks two things no failed unit reports:

- **Disk space** on the system disk (`/sysroot` on ostree and bootc systems, whose `/` is a read-only image that always looks full; `/` elsewhere) and `/var/home`. It warns below 5 GB, or below 10 % while under 20 GB, and is critical below 2 GB. It alerts again after 6 hours, on turning critical, or after another 512 MB is lost. The dialog offers **Clean Caches** (unused Flatpak runtimes, and journals beyond 200 MB) and **Open System & Maintenance**.
- **NVIDIA driver.** With an NVIDIA GPU and the proprietary driver installed, it reports a module that is not loaded, a failing `nvidia-smi` (run once per session, never on a suspended GPU) or a failed `akmods` unit. A Secure Boot signature rejection offers **Enroll Secure Boot Key** (`ujust koon-secureboot`); anything else offers **Rebuild GPU Driver** (`akmods --force`) and **Rollback OS**. A GPU switched off with `supergfxctl` or bound to `vfio-pci` is ignored.

**Apps & Gaming** does not offer to `rpm-ostree install` GameMode or MangoHud on bootc systems, or when their launchers are already on `PATH`.

To try a dialog without changing anything:

```sh
koon-hub --alert --payload apps/koon-hub/testdata/bluetooth.json --dry-run
koon-hub --alert --unit pipewire.service --user --dry-run
```

A payload is JSON with a `kind` of `unit_failed` (with `unit` and `scope`), `os_update_failed`, `flatpak_update_failed`, `rollback_failed`, `layer_reset_failed`, `recipe_failed` (with `recipe`), `install_failed` (with `component`), `low_disk_space` (with `mount`, `free_bytes` and `critical`) or `gpu_driver` (with `cause`: `secure_boot` or `driver`), plus optional `exit_code` and `log`.

### D-Bus

All names are on the session bus, with object paths of the form `/org/koon/<Name>`. A name is available only while its owner is running:

- `org.koon.Hub`, `org.koon.Perf`, `org.koon.Audio`, `org.koon.Wall`: the app itself.
- `org.koon.Hub.Watch`: the error watcher (`koon-hub --watch-errors`).
- `org.koon.Capture`: the replay daemon (`koon-capture --daemon`).
- `org.koon.Clip`: the clipboard daemon (`koon-clip --daemon`), or a popup when no daemon is running. The popup also owns `org.koon.Clip.Popup`.

### Autostart

Three entries are installed to `/etc/xdg/autostart` by a system-wide install:

- `koon-clip --daemon` records clipboard history.
- `koon-hub --watch-errors` raises alerts for failed services.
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
| `koon-hub` | `bootc` and/or `rpm-ostree`, `flatpak`, `pkexec`, `systemctl`, `journalctl`, `df`; `ujust` for the setup recipes; `nvidia-smi` and `akmods` for the driver check and rebuild |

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
