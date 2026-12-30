#!/bin/sh
# Starts the program HEADLESS_SHELL names (headless-browser.mjs) without access to macOS's WindowServer.
# A shell script, not Node: exec keeps the pipes through which Playwright controls the browser, and Node closes them.
exec /usr/bin/sandbox-exec -p '(version 1)(allow default)(deny mach-lookup (global-name-prefix "com.apple.windowserver"))' "$HEADLESS_SHELL" "$@"
