#!/usr/bin/env bash
# Loads koon://newtab/ in the packaged browser without a display (called by
# `make browser-smoke`): the check that CEF starts, its sandbox works and the
# koon:// scheme answers.
#
#   scripts/smoke-browser.sh TARBALL
#
# KOON_SMOKE_FLAGS adds browser switches (word-split), KOON_SMOKE_PORT picks
# the DevTools port.
set -euo pipefail

fail() {
    echo "smoke-browser: $*" >&2
    [[ -f "${work:-}/log" ]] && tail -n 40 "$work/log" >&2
    exit 1
}

[[ $# -eq 1 ]] || fail "usage: smoke-browser.sh TARBALL"
tarball="$(realpath -- "$1")"
port="${KOON_SMOKE_PORT:-$((20000 + RANDOM % 20000))}"

work="$(mktemp -d)"
pid=
cleanup() {
    # The browser has its own process group: stop all of Chromium's processes.
    [[ -z "$pid" ]] || { kill -- "-$pid" 2>/dev/null && wait "$pid" 2>/dev/null; } || true
    rm -rf -- "$work" 2>/dev/null || true
}
trap cleanup EXIT

tar -xzf "$tarball" -C "$work" --no-same-owner
browser="$work/$(basename -- "$tarball" .tar.gz)/usr/lib/koon-browser/koon-browser"
install -d -m 700 "$work/home" "$work/run"

# A bare environment: no display, no session bus, an empty home, English.
read -ra extra <<<"${KOON_SMOKE_FLAGS:-}"
setsid env -i PATH=/usr/bin:/bin HOME="$work/home" XDG_RUNTIME_DIR="$work/run" LANG=C.UTF-8 \
    "$browser" --ozone-platform=headless --remote-debugging-port="$port" "${extra[@]}" \
    koon://newtab/ >"$work/log" 2>&1 &
pid=$!

# The title comes from the page itself; an error page has another one.
for _ in $(seq 60); do
    kill -0 "$pid" 2>/dev/null || fail "the browser exited"
    pages="$(curl -fsS --max-time 2 "http://127.0.0.1:$port/json/list" 2>/dev/null || true)"
    if python3 -I -c '
import json, sys
pages = json.loads(sys.argv[1] or "[]")
sys.exit(not any(p["type"] == "page" and p["url"] == "koon://newtab/" and p["title"] == "New Tab" for p in pages))
' "$pages" 2>/dev/null; then
        echo "smoke-browser: koon://newtab/ loaded"
        exit 0
    fi
    sleep 1
done
fail "koon://newtab/ did not load within 60 s: $pages"
