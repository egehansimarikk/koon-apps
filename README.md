# koon-apps

Native desktop utilities for **Kōon OS**, written in Rust. Kōon Hub and Kōon Welcome use [Slint](https://slint.dev) 1.19 and a shared Material You 3 library (`crates/koon-m3`: tonal surfaces on `#0b0e17`, Kōon Sky `#38bdf8` accent, light and dark modes, no shadows or blur, so they draw the same with OpenGL or Slint's software renderer). The other apps use [Iced](https://iced.rs) 0.14. All of them take their accent colour from the current wallpaper and expose state to the rest of the desktop over D-Bus.

## Applications

| App | Purpose | D-Bus name | CLI flags | Suggested hotkey |
| --- | --- | --- | --- | --- |
| `koon-hub` | System updates and rollback (`bootc`), Flatpak updates, setup recipes, game launchers, gaming stack, media and codec status for Prism, error alerts | `org.koon.Hub` | `--tab updates\|apps\|tools`, `--install-pick ID`, `--alert`, `--watch-errors`, `--background`, `--dry-run`, `--webhid-access VVVV:PPPP` | |
| `koon-welcome` | First-start window: system overview (OS, kernel, CPU, GPU, RAM), quick setup for Kōon DSP, gaming tools and the graphics driver, "Show on startup" | `org.koon.Welcome` | `--autostart`, `--status` | |
| `koon-perf` | Power profiles, GPU mode, live system telemetry | `org.koon.Perf` | none | |
| `koon-audio` | Output devices, per-app volume, system-wide 10-band parametric EQ | `org.koon.Audio` | none | |
| `koon-capture` | Screenshots and instant replay | `org.koon.Capture` | `--fullscreen`, `--region`, `--window`, `--no-clipboard`, `--save-replay`, `--replay-start [SECS]`, `--replay-stop`, `--daemon [SECS]` | `PrintScreen` → `koon-capture --region` |
| `koon-clip` | Clipboard history and quick notes | `org.koon.Clip` | `--daemon`, `--toggle`, `--show`, `--hide`, `--clear`, `--clear-all` | `Super+V` → `koon-clip --toggle` |
| `koon-wall` | Wallpaper gallery and accent palette | `org.koon.Wall` | `--set PATH`, `--restore`, `--reset`, `--palette PATH` | |

`koon-hub`, `koon-welcome`, `koon-capture`, `koon-clip` and `koon-wall` also accept `-h`/`--help` and `-V`/`--version`. Run any of the seven without arguments to open its window.

**Hotkeys are not registered by the apps.** Bind them in your compositor or desktop settings. For example, in Hyprland:

```ini
bind = , Print, exec, koon-capture --region
bind = SUPER, V, exec, koon-clip --toggle
```

### System maintenance and error alerts

`koon-hub` has three tabs (`--tab` picks the first one):

- **Updates**: the booted, staged and previous system images (a **Roll Back** button asks first, then a password), pending OS and Flatpak updates, and **Check & Stage Update** (`bootc upgrade`, then `flatpak update -y`). While they download, a card shows the amount (`418 MB / 1.42 GB`, or `Downloaded: 418 MB` with a layer or package count when the total is unknown), the speed every 500 ms (`14.6 MB/s`, from the tool's own byte counter or else the network interfaces' received bytes, smoothed), a progress bar and percentage, and the elapsed time; the full output is in a drawer below. **Pause** stops the updater's process group (`SIGSTOP`; the clock and the speed stop, and the speed reads `0.0 MB/s — Paused`), **Resume** continues it (`SIGCONT`), and if the connection dropped meanwhile, the updater is restarted and continues from the layers it already has. **Cancel** stops it cleanly (`SIGTERM`, then `rpm-ostree cancel` where that applies), so no lock is left behind. **Restart and Apply** reboots into the staged image. The OS update runs as `pkexec koon-hub --system-upgrade bootc|rpm-ostree`, a small privileged helper that runs the updater, reports progress as JSON lines and obeys pause, resume and cancel from the hub.
- **Apps** (Kōon Picks): one-click install, update and removal of Kōon DSP, Neiro and Nocturne from their GitHub releases, Steam, Heroic, Lutris, ProtonUp-Qt, OBS Studio, Vesktop and VLC from Flathub, and AppImages and archives from a file.
- **Tools**: `ujust` quick actions (gaming setup, switching an older NVIDIA card to `nouveau`, the Hi-Res audio buffer, GPU check, Secure Boot key, codecs, boot options), **Roll Back** (`bootc rollback`), the gaming stack, **Graphics & GPU Drivers** and certificates.

Privileged steps ask for a password through the desktop's polkit agent. A system with layered `rpm-ostree` packages is updated with `rpm-ostree` instead. On a system that was not booted from an image (no `/run/ostree-booted`, for example PikaOS), `bootc` and `rpm-ostree` are not asked at all even when installed: the Updates tab says there is no system image to manage and still updates Flatpaks.

**Graphics & GPU Drivers** (Tools tab) only reads. It lists each graphics card with its kernel driver and power state (a sleeping NVIDIA GPU stays asleep: `nvidia-smi` is not run), the NVIDIA driver's version from `/proc/driver/nvidia/version`, and the graphics profile: the `supergfxctl -g` mode when it exists, otherwise Integrated, Hybrid or Dedicated from which cards have a driver and which one is primary. On hybrid laptops it adds the command that runs a program on the discrete GPU (`prime-run` or `switcherooctl launch`). A missing NVIDIA driver is flagged unless the GPU was switched off with `supergfxctl` or handed to `vfio-pci`.

`koon-hub --watch-errors` watches `bootc-fetch-apply-updates`, `supergfxd`, `nvidia-powerd`, `bluetooth` and `NetworkManager`, and the user's `pipewire`, `pipewire-pulse` and `wireplumber`. When one fails it sends a notification and opens a dialog with recovery buttons and the journal. Tasks that fail inside the hub open the same dialog. It uses only systemd, D-Bus and XDG autostart, so it works on any desktop. Compositors that do not run XDG autostart (labwc, for example) must start it themselves.

`koon-hub --background` keeps Kōon Hub in the system tray with no window. About 45 seconds after login and every 4 hours it runs `rpm-ostree upgrade --check` and `flatpak remote-ls --updates`; when it finds an update it has not announced yet, it sends a desktop notification in your language, and clicking the notification or the tray icon opens the hub on **Updates**. The tray menu has **Open Kōon Hub**, **Check for Updates** and **Quit**. Closing the hub window leaves the tray running (a running update keeps the window, minimised). The **Run in the background** switch on the Updates tab turns the login autostart on and off. The tray is a StatusNotifierItem: KDE, XFCE, Cinnamon and COSMIC show it, GNOME needs its AppIndicator extension, and notifications work without one. What it announced is remembered in `~/.local/share/koon/hub-notified.json`.

Once a minute the watcher also checks things no failed unit reports:

- **Disk space** on the system disk (`/sysroot` on ostree and bootc systems, whose `/` is a read-only image that always looks full; `/` elsewhere) and `/var/home`. It warns below 5 GB, or below 10 % while under 20 GB, and is critical below 2 GB. It alerts again after 6 hours, on turning critical, or after another 512 MB is lost. The dialog offers **Clean Caches** (unused Flatpak runtimes, and journals beyond 200 MB) and **Open Kōon Hub**.
- **NVIDIA driver.** With an NVIDIA GPU and the proprietary driver installed, it reports a module that is not loaded, a failing `nvidia-smi` (run once per session, never on a suspended GPU) or a failed `akmods` unit. A Secure Boot signature rejection offers **Enroll Secure Boot Key** (`ujust koon-secureboot`); anything else offers **Rebuild GPU Driver** (`akmods --force`) and **Rollback OS**. A GPU switched off with `supergfxctl` or bound to `vfio-pci` is ignored.
- **Drive health.** S.M.A.R.T. trouble as UDisks2 reports it: an ATA drive that is failing, or an NVMe critical warning. Each is mentioned once a day.

Every 15 seconds it also reads temperatures and memory, from the same sensors as `koon-perf` (which need not be installed). These warnings need three samples in a row and repeat after 30 minutes at the earliest. They arrive as a notification only, so no window opens over a game; **Show Details** opens the dialog.

- **Overheating:** CPU or GPU above 90 °C (`coretemp`, `k10temp`, `zenpower`, `amdgpu` edge, `nouveau`, or `nvidia-smi`). A suspended GPU is not woken, and an NVIDIA GPU below 70 °C is asked only once a minute. **Use Power Saver** runs `powerprofilesctl set power-saver`.
- **Memory pressure:** less than 5 % of RAM available with less than 10 % of swap free (or no swap), or every task stalled on memory for 15 % of the last minute.

**Apps & Gaming** has a card each for Steam, Heroic Games Launcher, Lutris and ProtonUp-Qt: install from Flathub with one click, or uninstall after a confirmation. A card shows the app's size from `flatpak list` and its data in `~/.var/app`. Uninstalling never deletes that data. The tab does not offer to `rpm-ostree install` GameMode or MangoHud on bootc systems, or when their launchers are already on `PATH`. Its **Media & Codec Status** card only reads: whether Prism is installed, whether its optional H.264/AAC runtime is in `~/.local/share/prism/cef-runtime/`, whether a Widevine module (`_platform_specific/<platform>/libwidevinecdm.so`) is in `~/.local/share/prism/WidevineCdm` or in a system browser's folder (Chrome, Brave, Edge, Vivaldi, Chromium, `/var/lib/widevine`), and whether GStreamer (`gst-inspect-1.0`) and FFmpeg (`ffmpeg -decoders`) have H.264 and AAC decoders. It installs, copies and changes nothing.

To try a dialog without changing anything:

```sh
koon-hub --alert --payload apps/koon-hub/testdata/bluetooth.json --dry-run
koon-hub --alert --unit pipewire.service --user --dry-run
```

A payload is JSON with a `kind` of `unit_failed` (with `unit` and `scope`), `os_update_failed`, `flatpak_update_failed`, `rollback_failed`, `layer_reset_failed`, `recipe_failed` (with `recipe`), `install_failed` (with `component`), `low_disk_space` (with `mount`, `free_bytes` and `critical`) `gpu_driver` (with `cause`: `secure_boot` or `driver`), `uninstall_failed` (with `component`), `overheating` (with `sensor`: `cpu` or `gpu`, and `celsius`), `memory_pressure` (with `ram_percent`, and optionally `swap_percent` and `largest`) or `drive_health` (with `model` and `fault`: `temperature`, `backup_memory`, `spare_low`, `failing` or `read_only`), plus optional `exit_code` and `log`.

### Kōon Welcome

`koon-welcome` shows the OS version, kernel, processor, graphics cards and memory, and cards for Kōon DSP (installed with `koon-hub --install-pick koondsp`, or opened when it is there), the gaming tools (`ujust setup-gaming`), the graphics driver (NVIDIA driver loaded, `nouveau`, a card too old for the driver, or Mesa), the Secure Boot key (checked with `mokutil`; **Enroll Key** runs `ujust koon-secureboot`), the WebHID and controller rules (`99-webhid.rules`, an empty `92-viia.rules` override, and the devices the session can open), a card that opens Prism, where bookmarks, passwords and history are imported from another browser (Prism has no import switch on its command line), the developer container (`ujust koon-dev`) and Kōon Hub. The footer links to the project on GitHub, Kreosus and Ko-fi. A second start brings the open window forward. **Show on startup** is stored in `~/.config/koon-os/welcome.conf` (`[Welcome] ShowOnStartup=true|false`), the file the earlier Kōon OS welcome window used; without it, `~/.local/state/koon/welcome-done` means off. The login entry runs `koon-welcome --autostart`, which opens the window only while the switch is on. `koon-welcome --status` prints the overview.

### Languages

`koon-hub` and `koon-welcome` speak English, Turkish, German, Russian, French, Spanish and Japanese. They use the language in `~/.config/koon/locale.json` (`{"schema": 1, "language": "de"}`, or `"auto"`), else `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` or `LANG`, else `/etc/locale.conf`, else English. The other five apps are in English. Numbers use a decimal point in every language (`14.6 MB/s`). Command output and most error details in the hub stay in English too.

The strings are in `crates/koon-i18n/locales/`; a test checks that every language has the same keys, placeholders and plural forms as English.

### D-Bus

All names are on the session bus, with object paths of the form `/org/koon/<Name>`. A name is available only while its owner is running:

- `org.koon.Hub`, `org.koon.Perf`, `org.koon.Audio`, `org.koon.Wall`: the app itself.
- `org.koon.Welcome`: the welcome window; its `Activate` method brings it forward.
- `org.koon.Hub.Watch`: the error watcher (`koon-hub --watch-errors`).
- `org.koon.Hub.Background`: the tray and update notifier (`koon-hub --background`); its `Quit` method stops it.
- `org.koon.Capture`: the replay daemon (`koon-capture --daemon`).
- `org.koon.Clip`: the clipboard daemon (`koon-clip --daemon`), or a popup when no daemon is running. The popup also owns `org.koon.Clip.Popup`.

### Autostart

Five entries are installed to `/etc/xdg/autostart` by a system-wide install:

- `koon-clip --daemon` records clipboard history.
- `koon-hub --watch-errors` raises alerts for failed services.
- `koon-hub --background` runs the tray icon and update notifications.
- `koon-wall --restore` re-applies the saved wallpaper and accent colour.
- `koon-welcome --autostart` opens the welcome window while **Show on startup** is on.

### Files

| Path | Contents |
| --- | --- |
| `~/Pictures/Screenshots` | Screenshots |
| `~/Videos/Clips` | Replay clips |
| `~/.local/share/koon-clip/` | Clipboard history and quick notes |
| `~/.config/koon/theme.json` | Wallpaper and accent palette |
| `~/.config/koon/locale.json` | Language override |

## WebHID access

Opening a device from a browser needs read and write access to its `/dev/hidraw*` node. Kōon OS grants that for common keyboards and mice. For any other connected device, `koon-hub --webhid-access VVVV:PPPP` asks for confirmation and a password, then adds one line for the device to `/etc/udev/rules.d/70-koon-webhid-user.rules`. Delete the line and run `udevadm control --reload` to take access back.

## Workspace layout

| Crate | Role |
| --- | --- |
| `crates/koon-m3` | Material You 3 components for Slint (`ui/`), and the runtime the Slint apps share: messages, background tasks and window sync |
| `crates/koon-ui` | Shared theme, typography, widgets and live accent updates for the Iced apps |
| `crates/koon-i18n` | Message catalogs and language selection for `koon-hub` and `koon-welcome` |
| `crates/koon-ipc` | D-Bus services, client proxies and shared types (`org.koon.*`) |
| `crates/koon-sys` | Process execution, XDG paths, atomic writes, `pkexec` elevation (no GUI dependency) |
| `crates/koon-dist` | Release manifest: binaries, desktop entries, icons and tarball layout, checked by tests |
| `apps/koon-*` | The seven applications |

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
| `koon-welcome` | `lspci` (graphics card names); `mokutil` (Secure Boot); `koon-hub` (Kōon DSP, opening the hub); `ujust` (gaming tools, Secure Boot key, developer container); `xdg-open` (links) |
| `koon-hub` | `bootc` and/or `rpm-ostree`, `flatpak`, `pkexec`, `systemctl`, `journalctl`, `df`, `du`; UDisks2 for drive health; `powerprofilesctl` and `koon-perf` for the overheating buttons; `ujust` for the setup recipes; `nvidia-smi` and `akmods` for the driver check and rebuild; `udevadm` for WebHID access; `gst-inspect-1.0` and `ffmpeg` (codec status, optional) |

## Building

Requirements:

- Linux
- Rust 1.89 or newer; 1.95 or newer for `koon-hub`, `koon-welcome` and `crates/koon-m3` (Slint 1.19)
- No system development packages or `pkg-config`: Wayland, xkbcommon and fontconfig are loaded at run time (`libwayland-client.so.0`, `libxkbcommon.so.0`, `libfontconfig.so.1`), so only the libraries themselves need to be installed to run the apps.

```sh
make test                # run the tests
make lint                # rustfmt check and clippy
make build               # release binaries in target/release
make dist                # dist/koon-apps-linux-x86_64.tar.gz and .sha256
make dist-check          # verify the tarball against the koon-dist manifest
```

## Installing

`make install` copies already-built binaries, their desktop entries, icons (`share/icons/hicolor/scalable/apps/`, sources in `assets/icons/`) and autostart entries, so build first:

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
