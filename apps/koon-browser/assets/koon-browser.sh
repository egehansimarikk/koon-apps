#!/bin/sh
# /usr/bin/koon-browser: the browser and its CEF runtime live together in
# /usr/lib/koon-browser, where it finds libcef.so and its resources.
# CHROME_DESKTOP names the desktop entry, which Chromium uses (through
# xdg-settings) to tell whether it is the default browser and to set it.
export CHROME_DESKTOP=org.koon.Browser.desktop
exec /usr/lib/koon-browser/koon-browser "$@"
