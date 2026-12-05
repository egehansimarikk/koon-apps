#!/usr/bin/env bash
# Verifies the koon-browser release tarball (called by `make browser-dist-check`).
#
#   scripts/check-browser-dist.sh TARBALL EXPECTED_LIST
#
# Checks, as koon-os will: the .sha256 next to it, only directories and
# regular files under the archive's folder, exactly the files in
# EXPECTED_LIST (from `koon-dist --browser`), executable modes, that no
# library is missing (ldd), and that the binary prints its version.
set -euo pipefail

fail() {
    echo "check-browser-dist: $*" >&2
    exit 1
}

[[ $# -eq 2 ]] || fail "usage: check-browser-dist.sh TARBALL EXPECTED_LIST"
tarball="$(realpath -- "$1")"
expected="$(realpath -- "$2")"
name="$(basename -- "$tarball" .tar.gz)"

(cd "$(dirname -- "$tarball")" && sha256sum -c --quiet "$name.tar.gz.sha256") ||
    fail "$tarball does not match its .sha256"

while read -r type path; do
    case "$type" in
        d | -) ;;
        *) fail "unexpected entry type '$type' for $path" ;;
    esac
    [[ "$path" == "$name/"* ]] || fail "entry outside $name/: $path"
    [[ "/$path/" != */../* ]] || fail "entry with '..': $path"
done < <(tar -tvzf "$tarball" | awk '{ print substr($1, 1, 1), $NF }')

actual="$(tar -tzf "$tarball" | grep -v '/$' | LC_ALL=C sort)"
diff -u <(LC_ALL=C sort "$expected") <(printf '%s\n' "$actual") ||
    fail "the files differ from the manifest (- expected, + actual)"

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
tar -xzf "$tarball" -C "$work" --no-same-owner
lib="$work/$name/usr/lib/koon-browser"

for exe in usr/bin/koon-browser usr/lib/koon-browser/koon-browser usr/lib/koon-browser/libcef.so; do
    [[ "$(stat -c %a "$work/$name/$exe")" == 755 ]] || fail "$exe is not mode 0755"
done

# Default browser: the wrapper names the desktop entry in CHROME_DESKTOP, and
# the entry claims web pages and links (koon-os's build checks the same).
grep -qx 'export CHROME_DESKTOP=org.koon.Browser.desktop' "$work/$name/usr/bin/koon-browser" ||
    fail "usr/bin/koon-browser does not export CHROME_DESKTOP=org.koon.Browser.desktop"
entry="$work/$name/usr/share/applications/org.koon.Browser.desktop"
mime="$(sed -n 's/^MimeType=//p' "$entry")"
for type in text/html text/xml application/xhtml+xml x-scheme-handler/http x-scheme-handler/https; do
    [[ ";$mime" == *";$type;"* ]] || fail "org.koon.Browser.desktop does not list $type in MimeType"
done

# DefaultBrowserSettingEnabled=false does not only silence the prompt: it also
# disables "Make default" in Chromium's settings.
if grep -q '"DefaultBrowserSettingEnabled"' "$lib/policies/managed/koon.json"; then
    fail "policies/managed/koon.json sets DefaultBrowserSettingEnabled"
fi

# Recommended (user-changeable) policy: the bookmark bar shows on every tab by
# default (Chrome's BookmarkBarEnabled, i.e. bookmark_bar.show_on_all_tabs),
# in new profiles and in existing ones that never toggled it.
recommended="$lib/policies/recommended/koon.json"
grep -Eq '"BookmarkBarEnabled"[[:space:]]*:[[:space:]]*true' "$recommended" ||
    fail "policies/recommended/koon.json does not enable BookmarkBarEnabled"

# The binary finds libcef.so through its $ORIGIN runpath, with no LD_LIBRARY_PATH.
missing="$(env -u LD_LIBRARY_PATH ldd "$lib/koon-browser" "$lib/libcef.so" | grep 'not found' || true)"
[[ -z "$missing" ]] || fail "missing libraries:
$missing"

version="$(env -u LD_LIBRARY_PATH "$lib/koon-browser" --version)"
[[ "$version" == "koon-browser "* ]] || fail "unexpected --version output: $version"

echo "$tarball: $(printf '%s\n' "$actual" | wc -l) files match the manifest; $version"
