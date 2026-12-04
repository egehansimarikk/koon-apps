#!/bin/sh
# Installs the Kōon apps from this release archive.
#
#   ./install.sh                     per-user: ~/.local/bin, ~/.local/share/{applications,icons}, ~/.config/autostart
#   sudo ./install.sh --system       /usr/local/bin, /usr/local/share/{applications,icons}, /etc/xdg/autostart
#   ./install.sh --uninstall [--system]
set -eu

here=$(cd "$(dirname "$0")" && pwd)
icons=share/icons/hicolor/scalable/apps
mode=user
action=install
for arg in "$@"; do
    case "$arg" in
        --system) mode=system ;;
        --uninstall) action=uninstall ;;
        -h|--help) sed -n '2,7p' "$0"; exit 0 ;;
        *) echo "install.sh: unknown option $arg" >&2; exit 2 ;;
    esac
done

if [ "$mode" = system ]; then
    bindir=/usr/local/bin
    appdir=/usr/local/share/applications
    icondir="/usr/local/$icons"
    autodir=/etc/xdg/autostart
else
    : "${HOME:?HOME is not set}"
    bindir="$HOME/.local/bin"
    appdir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    icondir="${XDG_DATA_HOME:-$HOME/.local/share}/${icons#share/}"
    autodir="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
fi

if [ "$action" = uninstall ]; then
    for f in "$here"/bin/*; do rm -f -- "${bindir:?}/$(basename "$f")"; done
    for f in "$here"/share/applications/*.desktop; do rm -f -- "${appdir:?}/$(basename "$f")"; done
    for f in "$here/$icons"/*.svg; do rm -f -- "${icondir:?}/$(basename "$f")"; done
    for f in "$here"/etc/xdg/autostart/*.desktop; do rm -f -- "${autodir:?}/$(basename "$f")"; done
    echo "Kōon apps removed."
    exit 0
fi

mkdir -p "$bindir" "$appdir" "$icondir" "$autodir"
install -m755 "$here"/bin/* "$bindir/"
install -m644 "$here"/share/applications/*.desktop "$appdir/"
install -m644 "$here/$icons"/*.svg "$icondir/"
install -m644 "$here"/etc/xdg/autostart/*.desktop "$autodir/"
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$appdir" 2>/dev/null || true
fi

echo "Kōon apps installed to $bindir."
case ":$PATH:" in
    *":$bindir:"*) ;;
    *) echo "Note: $bindir is not on your PATH." ;;
esac
echo "Bind Super+V to: koon-clip --toggle"
