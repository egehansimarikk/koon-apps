#!/usr/bin/env bash
# Stages the koon-browser release tree (called by `make browser-dist`).
#
#   scripts/stage-browser.sh BINARY STAGE_DIR LOCALE...
#
# STAGE_DIR must end in koon-browser-linux-x86_64; it is replaced. The tree
# mirrors / (usr/bin, usr/lib/koon-browser, usr/share): see
# crates/koon-dist (browser_tarball_entries) for the exact list.
set -euo pipefail

fail() {
    echo "stage-browser: $*" >&2
    exit 1
}

[[ $# -ge 3 ]] || fail "usage: stage-browser.sh BINARY STAGE_DIR LOCALE..."
binary="$1"
stage="$2"
shift 2
[[ "$(basename -- "$stage")" == koon-browser-linux-x86_64 ]] ||
    fail "the stage directory must be named koon-browser-linux-x86_64, not '$stage'"
[[ -x "$binary" ]] || fail "$binary is missing; build it first"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
assets="$root/apps/koon-browser/assets"
runtime="$("$root/scripts/fetch-cef.sh")"

rm -rf -- "$stage"
lib="$stage/usr/lib/koon-browser"
share="$stage/usr/share"
install -d "$lib/locales" "$lib/policies/managed" "$lib/policies/recommended" "$stage/usr/bin" \
    "$share/applications" "$share/icons/hicolor/scalable/apps" "$share/licenses/koon-browser"

# Program and CEF runtime. libcef.so is 1.4 GB with symbols, about 270 MB without.
install -m755 "$binary" "$lib/koon-browser"
strip --strip-unneeded -o "$lib/libcef.so" "$runtime/libcef.so"
chmod 0755 "$lib/libcef.so"
install -m755 "$runtime/libvk_swiftshader.so" "$runtime/libvulkan.so.1" "$lib/"
for file in chrome_100_percent.pak chrome_200_percent.pak icudtl.dat resources.pak \
    v8_context_snapshot.bin vk_swiftshader_icd.json; do
    install -m644 "$runtime/$file" "$lib/"
done
for locale in "$@"; do
    install -m644 "$runtime/locales/$locale.pak" "$lib/locales/"
done

# Kōon parts.
install -m644 "$assets/policies/managed/koon.json" "$lib/policies/managed/"
install -m644 "$assets/policies/recommended/koon.json" "$lib/policies/recommended/"
install -m755 "$assets/koon-browser.sh" "$stage/usr/bin/koon-browser"
install -m644 "$assets/org.koon.Browser.desktop" "$share/applications/"
install -m644 "$assets/org.koon.Browser.svg" "$share/icons/hicolor/scalable/apps/"

# Licenses: koon-browser (GPL-3.0-or-later), CEF, and Chromium's third parties.
install -m644 "$root/LICENSE" "$share/licenses/koon-browser/LICENSE"
install -m644 "$runtime/LICENSE.txt" "$share/licenses/koon-browser/LICENSE.cef"
install -m644 "$runtime/CREDITS.html" "$share/licenses/koon-browser/CREDITS.html"
