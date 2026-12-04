#!/bin/sh
# /usr/bin/koon-browser: the browser and its CEF runtime live together in
# /usr/lib/koon-browser, where it finds libcef.so and its resources.
exec /usr/lib/koon-browser/koon-browser "$@"
