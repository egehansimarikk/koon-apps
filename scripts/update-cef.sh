#!/usr/bin/env bash
# Moves koon-browser to the newest stable CEF build (.github/workflows/cef-update.yml).
#
#   scripts/update-cef.sh --check    print the version it would move to, if any
#   scripts/update-cef.sh            update the files in the working tree
#
# The newest stable linux64 "minimal" build in the CDN's index counts, if the
# `cef` crate supports its major. The update rewrites apps/koon-browser/cef.env
# (downloading the archive to pin its SHA-256), the crate pin in Cargo.toml for
# a new major, the browser's patch version, Cargo.lock and the release notes.
# Nothing is built or committed here.
#
# CEF_INDEX_FILE and CEF_CRATES_FILE replace the two downloads (for testing).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
env_file=apps/koon-browser/cef.env
manifest=apps/koon-browser/Cargo.toml
cdn="${CEF_DOWNLOAD_URL:-https://cef-builds.spotifycdn.com}"

fail() {
    echo "update-cef: $*" >&2
    exit 1
}

check=false
case "${1:-}" in
    "") ;;
    --check) check=true ;;
    *) fail "unknown argument '$1' (use --check or nothing)" ;;
esac

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

index="${CEF_INDEX_FILE:-}"
if [[ -z "$index" ]]; then
    index="$work/index.json"
    curl -fsSL --retry 5 -o "$index" "$cdn/index.json"
fi
crates="${CEF_CRATES_FILE:-}"
if [[ -z "$crates" ]]; then
    crates="$work/crates.json"
    # crates.io asks API clients to name themselves.
    curl -fsSL --retry 5 -A "koon-apps cef-update" -o "$crates" https://crates.io/api/v1/crates/cef/versions
fi

current="$(sed -n 's/^CEF_RUNTIME_VERSION=//p' "$env_file")"
pinned_crate="$(sed -n 's/^cef = "=\([0-9.]*\)"$/\1/p' Cargo.toml)"
[[ -n "$current" && -n "$pinned_crate" ]] || fail "cannot read the current CEF version"

# Prints "VERSION SHA1 CHROMIUM CRATE", or nothing when up to date.
found="$(python3 -I - "$index" "$crates" "$current" "$pinned_crate" <<'PY'
import json, re, sys

index_file, crates_file, current, pinned = sys.argv[1:]

def numbers(text):
    return tuple(int(n) for n in re.match(r"(\d+)\.(\d+)\.(\d+)", text).groups())

# Per major: the newest crate and the CEF version it was built against.
supported = {}
for crate in json.load(open(crates_file))["versions"]:
    match = re.fullmatch(r"(\d+\.\d+\.\d+)\+(\d+\.\d+\.\d+)", crate["num"])
    if crate["yanked"] or not match:
        continue
    version, headers = match.groups()
    major = numbers(headers)[0]
    if major not in supported or numbers(version) > numbers(supported[major][0]):
        supported[major] = (version, headers)

best = None
for build in json.load(open(index_file))["linux64"]["versions"]:
    version = build["cef_version"]
    if build["channel"] != "stable" or numbers(version) <= numbers(current):
        continue
    major = numbers(version)[0]
    if major == numbers(current)[0]:
        crate = pinned
    elif major in supported and numbers(version) >= numbers(supported[major][1]):
        crate = supported[major][0]
    else:
        continue
    sha1 = next((f["sha1"] for f in build["files"] if f["type"] == "minimal"), None)
    if sha1 and (best is None or numbers(version) > numbers(best[0])):
        best = (version, sha1, build["chromium_version"], crate)

if best:
    # Everything printed ends up in files and a pull request: check it.
    patterns = (r"\d+\.\d+\.\d+\+g[0-9a-f]+\+chromium-[0-9.]+", r"[0-9a-f]{40}", r"[0-9.]+", r"[0-9.]+")
    assert all(re.fullmatch(p, v) for p, v in zip(patterns, best)), best
    print(*best)
PY
)"

if [[ -z "$found" ]]; then
    echo "update-cef: $current is current" >&2
    exit 0
fi
read -r version sha1 chromium crate <<<"$found"
if $check; then
    echo "$version"
    exit 0
fi

sed -i \
    -e "s/^CEF_RUNTIME_VERSION=.*/CEF_RUNTIME_VERSION=$version/" \
    -e "s/^CEF_RUNTIME_SHA1=.*/CEF_RUNTIME_SHA1=$sha1/" \
    "$env_file"
scripts/fetch-cef.sh --pin >/dev/null

old="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$manifest")"
[[ "$old" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "cannot read the browser version from $manifest"
new="${old%.*}.$((${old##*.} + 1))"
sed -i "s/^version = \"$old\"$/version = \"$new\"/" "$manifest"

if [[ "$crate" != "$pinned_crate" ]]; then
    sed -i "s/^cef = \"=$pinned_crate\"$/cef = \"=$crate\"/" Cargo.toml
    cargo update -p cef --precise "$crate"
fi
cargo update --workspace

notes=".github/release-notes/browser-v$new.md"
cat >"$notes" <<NOTES
# Kōon Browser $new

Security and engine update: Chromium $chromium (CEF ${version%%+*}).

Kōon Browser arrives with system updates; there is nothing to install by hand.
NOTES

echo "update-cef: $current -> $version, koon-browser $old -> $new" >&2
echo "$version"
