#!/usr/bin/env bash
# Downloads, verifies and unpacks the CEF runtime pinned in
# apps/koon-browser/cef.env, then prints the directory that holds it.
#
#   scripts/fetch-cef.sh          the runtime directory (downloads it once)
#   scripts/fetch-cef.sh --pin    download, check the CDN's SHA-1, and write the
#                                 archive's SHA-256 and API version into
#                                 cef.env (after a bump)
#
# The cache is $KOON_CEF_CACHE, or ${XDG_CACHE_HOME:-~/.cache}/koon-cef. The
# runtime goes to <cache>/runtime/<version>/: the files of the archive's
# Release/ and Resources/ folders (without chrome-sandbox: the browser uses the
# namespace sandbox) plus its LICENSE.txt and CREDITS.html. Only the two most
# recently used runtimes are kept.
#
# The CEF headers the binary is compiled against are not handled here: the
# cef-dll-sys build script downloads them to <cache>/<crate CEF version>/ when
# CEF_PATH=<cache> (the Makefile sets it).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
env_file="$root/apps/koon-browser/cef.env"
cache="${KOON_CEF_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/koon-cef}"
cdn="${CEF_DOWNLOAD_URL:-https://cef-builds.spotifycdn.com}"

fail() {
    echo "fetch-cef: $*" >&2
    exit 1
}

pin=false
case "${1:-}" in
    "") ;;
    --pin) pin=true ;;
    *) fail "unknown argument '$1' (use --pin or nothing)" ;;
esac

value() { # key
    local line
    line="$(grep -E "^$1=" "$env_file" | tail -n 1)" || fail "$1 is missing from $env_file"
    printf '%s' "${line#*=}"
}

version="$(value CEF_RUNTIME_VERSION)"
api_version="$(value CEF_RUNTIME_API_VERSION)"
sha1="$(value CEF_RUNTIME_SHA1)"
sha256="$(value CEF_RUNTIME_SHA256)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+\+g[0-9a-f]+\+chromium-[0-9.]+$ ]] ||
    fail "CEF_RUNTIME_VERSION '$version' is not a CEF version"
[[ "$sha1" =~ ^[0-9a-f]{40}$ ]] || fail "CEF_RUNTIME_SHA1 is not a SHA-1"
$pin || [[ "$sha256" =~ ^[0-9a-f]{64}$ ]] ||
    fail "CEF_RUNTIME_SHA256 is not set; run scripts/fetch-cef.sh --pin once and commit cef.env"

dest="$cache/runtime/$version"
if ! $pin && [[ -f "$dest/.koon-complete" ]]; then
    touch "$dest/.koon-complete"
    printf '%s\n' "$dest"
    exit 0
fi

name="cef_binary_${version}_linux64_minimal"
mkdir -p "$cache/runtime"
work="$(mktemp -d "$cache/.fetch.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# --- download and verify --------------------------------------------------------

echo "fetch-cef: downloading $name.tar.bz2" >&2
curl -fsSL --retry 5 -o "$work/archive.tar.bz2" "$cdn/${name//+/%2B}.tar.bz2"
echo "$sha1  $work/archive.tar.bz2" | sha1sum -c --status - ||
    fail "the archive does not match the CDN's SHA-1 $sha1"
actual256="$(sha256sum "$work/archive.tar.bz2" | cut -d' ' -f1)"
if $pin; then
    sed -i "s/^CEF_RUNTIME_SHA256=.*/CEF_RUNTIME_SHA256=$actual256/" "$env_file"
    echo "fetch-cef: pinned CEF_RUNTIME_SHA256=$actual256 in $env_file" >&2
elif [[ "$actual256" != "$sha256" ]]; then
    fail "the archive's SHA-256 ($actual256) is not the pinned $sha256"
fi

# --- check and unpack -------------------------------------------------------------

# Only directories and regular files, all inside the archive's own folder.
while read -r type path; do
    case "$type" in
        d | -) ;;
        *) fail "unexpected entry type '$type' for $path" ;;
    esac
    [[ "$path" == "$name/"* ]] || fail "entry outside $name/: $path"
    [[ "/$path/" != */../* ]] || fail "entry with '..': $path"
done < <(tar -tvjf "$work/archive.tar.bz2" | awk '{ print substr($1, 1, 1), $NF }')

tar -xjf "$work/archive.tar.bz2" -C "$work" --no-same-owner
src="$work/$name"

got_api="$(sed -n 's/^#define CEF_API_VERSION_LAST CEF_API_VERSION_\([0-9]*\)$/\1/p' "$src/include/cef_api_versions.h")"
if $pin; then
    [[ "$got_api" =~ ^[0-9]+$ ]] || fail "cannot read CEF_API_VERSION_LAST from the headers"
    sed -i "s/^CEF_RUNTIME_API_VERSION=.*/CEF_RUNTIME_API_VERSION=$got_api/" "$env_file"
elif [[ "$got_api" != "$api_version" ]]; then
    fail "the runtime's CEF_API_VERSION_LAST is '$got_api', cef.env says $api_version"
fi

staged="$work/runtime"
mkdir -p "$staged"
cp -a "$src/Release/." "$src/Resources/." "$staged/"
rm -f "$staged/chrome-sandbox"
cp "$src/LICENSE.txt" "$src/CREDITS.html" "$staged/"
for required in libcef.so icudtl.dat resources.pak v8_context_snapshot.bin locales/en-US.pak; do
    [[ -f "$staged/$required" ]] || fail "the runtime lacks $required"
done
sha256sum "$work/archive.tar.bz2" | cut -d' ' -f1 >"$staged/.koon-complete"

rm -rf "$dest"
mv "$staged" "$dest"

# Keep this runtime and the most recently used other one.
ls -1t "$cache/runtime" | tail -n +3 | while read -r old; do
    [[ "$old" == "$version" ]] || rm -rf "${cache:?}/runtime/$old"
done

printf '%s\n' "$dest"
