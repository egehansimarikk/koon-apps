# koon-apps

Native desktop utilities for **Kōon OS**, written in Rust. Kōon Hub and Kōon Welcome use [Slint](https://slint.dev) 1.19 and a shared Material You 3 library (`crates/koon-m3`: tonal surfaces on `#0b0e17`, Kōon Sky `#38bdf8` accent, light and dark modes, no shadows or blur, so they draw the same with OpenGL or Slint's software renderer). The other apps use [Iced](https://iced.rs) 0.14. All of them take their accent colour from the current wallpaper and expose state to the rest of the desktop over D-Bus.

## Applications

| App | Purpose | D-Bus name | CLI flags | Suggested hotkey |
| --- | --- | --- | --- | --- |
| `koon-hub` | System updates and rollback (`bootc`), Flatpak updates, setup recipes, game launchers, gaming stack, Widevine for Kōon Browser, error alerts | `org.koon.Hub` | `--tab updates\|apps\|tools`, `--install-pick ID`, `--alert`, `--watch-errors`, `--background`, `--dry-run`, `--webhid-access VVVV:PPPP` | |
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

- **Updates**: the booted, staged and previous system images, pending OS and Flatpak updates, and **Check & Stage Update** (`bootc upgrade`, then `flatpak update -y`). While they download, a card shows the amount (`418 MB / 1.42 GB`, or `Downloaded: 418 MB` with a layer or package count when the total is unknown), the speed every 500 ms (`14.6 MB/s`, from the tool's own byte counter or else the network interfaces' received bytes, smoothed), a progress bar and percentage, and the elapsed time; the full output is in a drawer below. **Pause** stops the updater's process group (`SIGSTOP`; the clock and the speed stop, and the speed reads `0.0 MB/s — Paused`), **Resume** continues it (`SIGCONT`), and if the connection dropped meanwhile, the updater is restarted and continues from the layers it already has. **Cancel** stops it cleanly (`SIGTERM`, then `rpm-ostree cancel` where that applies), so no lock is left behind. **Restart and Apply** reboots into the staged image. The OS update runs as `pkexec koon-hub --system-upgrade bootc|rpm-ostree`, a small privileged helper that runs the updater, reports progress as JSON lines and obeys pause, resume and cancel from the hub.
- **Apps** (Kōon Picks): one-click install, update and removal of Kōon DSP, Neiro and Nocturne from their GitHub releases, Steam, Heroic, Lutris, ProtonUp-Qt, OBS Studio, Vesktop and VLC from Flathub, AppImages and archives from a file, and Widevine.
- **Tools**: `ujust` quick actions (gaming setup, switching an older NVIDIA card to `nouveau`, the Hi-Res audio buffer, GPU check, Secure Boot key, codecs, boot options), **Roll Back** (`bootc rollback`), the gaming stack and certificates.

Privileged steps ask for a password through the desktop's polkit agent. A system with layered `rpm-ostree` packages is updated with `rpm-ostree` instead.

`koon-hub --watch-errors` watches `bootc-fetch-apply-updates`, `supergfxd`, `nvidia-powerd`, `bluetooth` and `NetworkManager`, and the user's `pipewire`, `pipewire-pulse` and `wireplumber`. When one fails it sends a notification and opens a dialog with recovery buttons and the journal. Tasks that fail inside the hub open the same dialog. It uses only systemd, D-Bus and XDG autostart, so it works on any desktop. Compositors that do not run XDG autostart (labwc, for example) must start it themselves.

`koon-hub --background` keeps Kōon Hub in the system tray with no window. About 45 seconds after login and every 4 hours it runs `rpm-ostree upgrade --check` and `flatpak remote-ls --updates`; when it finds an update it has not announced yet, it sends a desktop notification in your language, and clicking the notification or the tray icon opens the hub on **Updates**. The tray menu has **Open Kōon Hub**, **Check for Updates** and **Quit**. Closing the hub window leaves the tray running (a running update keeps the window, minimised). The **Run in the background** switch on the Updates tab turns the login autostart on and off. The tray is a StatusNotifierItem: KDE, XFCE, Cinnamon and COSMIC show it, GNOME needs its AppIndicator extension, and notifications work without one. What it announced is remembered in `~/.local/share/koon/hub-notified.json`.

Once a minute the watcher also checks things no failed unit reports:

- **Disk space** on the system disk (`/sysroot` on ostree and bootc systems, whose `/` is a read-only image that always looks full; `/` elsewhere) and `/var/home`. It warns below 5 GB, or below 10 % while under 20 GB, and is critical below 2 GB. It alerts again after 6 hours, on turning critical, or after another 512 MB is lost. The dialog offers **Clean Caches** (unused Flatpak runtimes, and journals beyond 200 MB) and **Open Kōon Hub**.
- **NVIDIA driver.** With an NVIDIA GPU and the proprietary driver installed, it reports a module that is not loaded, a failing `nvidia-smi` (run once per session, never on a suspended GPU) or a failed `akmods` unit. A Secure Boot signature rejection offers **Enroll Secure Boot Key** (`ujust koon-secureboot`); anything else offers **Rebuild GPU Driver** (`akmods --force`) and **Rollback OS**. A GPU switched off with `supergfxctl` or bound to `vfio-pci` is ignored.
- **Drive health.** S.M.A.R.T. trouble as UDisks2 reports it: an ATA drive that is failing, or an NVMe critical warning. Each is mentioned once a day.

Every 15 seconds it also reads temperatures and memory, from the same sensors as `koon-perf` (which need not be installed). These warnings need three samples in a row and repeat after 30 minutes at the earliest. They arrive as a notification only, so no window opens over a game; **Show Details** opens the dialog.

- **Overheating:** CPU or GPU above 90 °C (`coretemp`, `k10temp`, `zenpower`, `amdgpu` edge, `nouveau`, or `nvidia-smi`). A suspended GPU is not woken, and an NVIDIA GPU below 70 °C is asked only once a minute. **Use Power Saver** runs `powerprofilesctl set power-saver`.
- **Memory pressure:** less than 5 % of RAM available with less than 10 % of swap free (or no swap), or every task stalled on memory for 15 % of the last minute.

**Apps & Gaming** has a card each for Steam, Heroic Games Launcher, Lutris and ProtonUp-Qt: install from Flathub with one click, or uninstall after a confirmation. A card shows the app's size from `flatpak list` and its data in `~/.var/app`. Uninstalling never deletes that data. The tab does not offer to `rpm-ostree install` GameMode or MangoHud on bootc systems, or when their launchers are already on `PATH`. Its **Media & DRM Support** card installs Google's Widevine module for Kōon Browser on request. The module is downloaded from Google with `curl`, checked against the SHA-512 in the list [Mozilla publishes for Firefox](https://github.com/mozilla-firefox/firefox/blob/main/toolkit/content/gmp-sources/widevinecdm.json), and installed in `~/.local/share/koon-browser/WidevineCdm/`, without root. The card also removes it.

To try a dialog without changing anything:

```sh
koon-hub --alert --payload apps/koon-hub/testdata/bluetooth.json --dry-run
koon-hub --alert --unit pipewire.service --user --dry-run
```

A payload is JSON with a `kind` of `unit_failed` (with `unit` and `scope`), `os_update_failed`, `flatpak_update_failed`, `rollback_failed`, `layer_reset_failed`, `recipe_failed` (with `recipe`), `install_failed` (with `component`), `low_disk_space` (with `mount`, `free_bytes` and `critical`) `gpu_driver` (with `cause`: `secure_boot` or `driver`), `uninstall_failed` (with `component`), `overheating` (with `sensor`: `cpu` or `gpu`, and `celsius`), `memory_pressure` (with `ram_percent`, and optionally `swap_percent` and `largest`) or `drive_health` (with `model` and `fault`: `temperature`, `backup_memory`, `spare_low`, `failing` or `read_only`), plus optional `exit_code` and `log`.

### Kōon Welcome

`koon-welcome` shows the OS version, kernel, processor, graphics cards and memory, and cards for Kōon DSP (installed with `koon-hub --install-pick koondsp`, or opened when it is there), the gaming tools (`ujust setup-gaming`), the graphics driver (NVIDIA driver loaded, `nouveau`, a card too old for the driver, or Mesa), the Secure Boot key (checked with `mokutil`; **Enroll Key** runs `ujust koon-secureboot`), the WebHID and controller rules (`99-webhid.rules`, an empty `92-viia.rules` override, and the devices the session can open), the developer container (`ujust koon-dev`) and Kōon Hub. The footer links to the project on GitHub, Kreosus and Ko-fi. A second start brings the open window forward. **Show on startup** is stored in `~/.config/koon-os/welcome.conf` (`[Welcome] ShowOnStartup=true|false`), the file the earlier Kōon OS welcome window used; without it, `~/.local/state/koon/welcome-done` means off. The login entry runs `koon-welcome --autostart`, which opens the window only while the switch is on. `koon-welcome --status` prints the overview.

### Languages

`koon-hub`, `koon-welcome` and Kōon Browser speak English, Turkish, German, Russian, French, Spanish and Japanese. They use the language in `~/.config/koon/locale.json` (`{"schema": 1, "language": "de"}`, or `"auto"`), else `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` or `LANG`, else `/etc/locale.conf`, else English. `koon://settings` in the browser writes that file. The other five apps are in English. Numbers use a decimal point in every language (`14.6 MB/s`). Command output and most error details in the hub stay in English too.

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

## Kōon Browser

`apps/koon-browser` is a web browser built on Chromium through [CEF](https://bitbucket.org/chromiumembedded/cef) and the [`cef`](https://crates.io/crates/cef) crate. It has Chromium's own tabs, address bar, downloads, bookmarks and permission prompts, including the WebHID device chooser that keyboard and mouse configurators (VIA, QMK, Wooting and others) need. It opens on a dark Kōon new tab page (`koon://newtab`).

**Kōon pages.** `koon://settings` holds what Kōon adds: language, hardware acceleration, access to connected HID devices (the same grant as the notification below, for when none appeared) and Widevine status. `koon://about` shows versions, licenses and limits. Everything else is in Chromium's own settings. Web pages cannot open or frame `koon://` pages.

**Language and accent.** Chromium's menus follow the language above; a change reaches them on the next start, `koon://` pages at once. The accent comes from `theme.json` and `org.koon.Wall`, and a new wallpaper recolors the running browser. Without either it is Kōon Sky. A preset pinned in `shell.toml` (`[appearance] accent`, as set in Kōon Settings) wins over the wallpaper.

It is released on its own, not in the suite's tarball: tags `browser-v*` publish `koon-browser-linux-x86_64.tar.gz`, a tree to copy to `/` (`usr/bin/koon-browser`, the program and CEF in `usr/lib/koon-browser/`, the desktop entry `org.koon.Browser`, its icon and licenses).

| Path | Contents |
| --- | --- |
| `~/.local/share/koon-browser/` | Profile: bookmarks, history, cookies, saved passwords, site permissions, and `WidevineCdm/` once installed |
| `~/.cache/koon-browser/` | HTTP cache and `chromium.log` |
| `~/.config/koon/browser.json` | The browser's own options (`hardware_acceleration`, `update_check`) |
| `~/.config/koon/browser-flags.conf` | Extra Chromium switches, whitespace-separated (`#` comments), for example `--disable-gpu` |

`koon-browser [--new-window] [URL|FILE]...` opens tabs; a second start hands them to the running browser. It picks Wayland or X11 by itself; `KOON_BROWSER_OZONE=x11` or `wayland` forces one. Policies shipped in `usr/lib/koon-browser/policies/` set the new tab page and turn off Google sign-in, sync and usage reports. The browser never asks at start to become the default; **Make default** in Chromium's settings (`chrome://settings/defaultBrowser`) sets it.

**WebHID devices.** Opening a device needs read and write access to its `/dev/hidraw*` node. Kōon OS grants that for common keyboards and mice. When a site is refused any other connected device, the browser shows a notification with **Grant access**. That button runs `koon-hub --webhid-access VVVV:PPPP`, which asks for confirmation and a password, then adds one line for the device to `/etc/udev/rules.d/70-koon-webhid-user.rules`. Delete the line and run `udevadm control --reload` to take access back. Sites keep their permission across restarts only for devices that report a serial number.

**Updates.** The browser does not update itself: it arrives with the OS image. It says so on the new tab page, and with one notification, when `rpm-ostree status` shows a staged deployment (restart to apply it) or GitHub has a newer `browser-v*` release (check for system updates). Both lead to Kōon Hub. GitHub is asked once a day with `curl`, without any identifier; `koon://settings` turns the whole notice off.

**DRM video.** Kōon OS does not include Widevine. Install it from Kōon Hub (**Apps & Gaming**, **Media & DRM Support**), then restart the browser. Protected VP9 video plays; services that send only H.264 do not.

Limits of the stock CEF builds it uses: no H.264 or AAC (YouTube plays VP9/AV1 and Opus; Twitch does not play), no Google Safe Browsing warnings, and window titles end in "Chromium".

### Releasing the browser

1. Set `version` in `apps/koon-browser/Cargo.toml`, run `cargo update --offline -w`, and write `.github/release-notes/browser-v<version>.md`.
2. Push the tag `browser-v<version>`. `.github/workflows/browser-release.yml` lints, tests, packages, verifies, loads `koon://newtab` headless and publishes the tarball with its `.sha256`. It does not become the repository's "latest" release.
3. In koon-os, set `VERSION` and `SHA256` in `files/scripts/koon-browser.sh`.

**CEF updates.** `.github/workflows/cef-update.yml` runs `scripts/update-cef.sh` every day. When there is a newer stable CEF build, it builds it and opens a pull request with the new pins and a patch version; `[needs work]` in the title means the build or a check failed. CEF releases carry Chromium's security fixes, and they reach users only after the merge, the tag and the koon-os pin. The repository setting that lets GitHub Actions create pull requests must be on.

Both workflows use the self-hosted runner, which needs `curl`, `python3`, `bzip2`, `strip`, CEF's runtime libraries and unprivileged user namespaces.

## Workspace layout

| Crate | Role |
| --- | --- |
| `crates/koon-m3` | Material You 3 components for Slint (`ui/`), and the runtime the Slint apps share: messages, background tasks and window sync |
| `crates/koon-ui` | Shared theme, typography, widgets and live accent updates for the Iced apps |
| `crates/koon-i18n` | Message catalogs and language selection for `koon-hub` and `koon-browser` |
| `crates/koon-ipc` | D-Bus services, client proxies and shared types (`org.koon.*`) |
| `crates/koon-sys` | Process execution, XDG paths, atomic writes, `pkexec` elevation (no GUI dependency) |
| `crates/koon-dist` | Release manifest: binaries, desktop entries, icons and tarball layout, checked by tests |
| `apps/koon-*` | The seven applications, and `koon-browser` |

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
| `koon-browser` | `curl` (update notice); `rpm-ostree` (staged updates); `koon-hub` (WebHID access, Widevine) |
| `koon-welcome` | `lspci` (graphics card names); `mokutil` (Secure Boot); `koon-hub` (Kōon DSP, opening the hub); `ujust` (gaming tools, Secure Boot key, developer container); `xdg-open` (links) |
| `koon-hub` | `bootc` and/or `rpm-ostree`, `flatpak`, `pkexec`, `systemctl`, `journalctl`, `df`, `du`; UDisks2 for drive health; `powerprofilesctl` and `koon-perf` for the overheating buttons; `ujust` for the setup recipes; `nvidia-smi` and `akmods` for the driver check and rebuild; `udevadm` for WebHID access; `curl` for Widevine |

## Building

Requirements:

- Linux
- Rust 1.89 or newer; 1.95 or newer for `koon-hub`, `koon-welcome` and `crates/koon-m3` (Slint 1.19)
- No system development packages or `pkg-config`: Wayland, xkbcommon and fontconfig are loaded at run time (`libwayland-client.so.0`, `libxkbcommon.so.0`, `libfontconfig.so.1`), so only the libraries themselves need to be installed to run the apps.

```sh
make test                # run the tests (all crates but koon-browser)
make lint                # rustfmt check and clippy
make build               # release binaries in target/release
make dist                # dist/koon-apps-linux-x86_64.tar.gz and .sha256
make dist-check          # verify the tarball against the koon-dist manifest
```

`koon-browser` has its own targets, because it needs CEF (about 2 GB once unpacked, kept in `~/.cache/koon-cef`). `make browser-build`, `browser-test` and `browser-lint` download the CEF headers the `cef` crate is built against. `make browser-dist` also fetches the CEF runtime pinned in `apps/koon-browser/cef.env` (checked against its SHA-1 and SHA-256), `make browser-dist-check` verifies the result, and `make browser-smoke` loads `koon://newtab` from it without a display. Avoid a bare `cargo build --workspace`: without `CEF_PATH`, the `cef` crate downloads CEF into `target/` on every clean build.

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
