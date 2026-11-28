#!/bin/sh
# Opens the navigator in its own throwaway tab. IMPORTANT: use "tab" placement,
# NOT "overlay" — overlay injects a pane into your *active* tab and zooms it, and
# its teardown can leave your tab zoomed / splits scrambled. "tab" placement calls
# herdr's create_tab and never touches existing tabs' split layouts; the tab closes
# when the picker exits. HERDR_BIN_PATH is injected by herdr.
#
# The explicit `tab focus` works around herdr #4283 (0.9.x): `plugin pane open
# --focus` moves the server's focus but not the attached client's view, so the new
# tab opens hidden and the shortcut looks dead. `tab focus` does move the client.
# Harmless once herdr fixes it.
H="${HERDR_BIN_PATH:-herdr}"
out=$("$H" plugin pane open --plugin deck --entrypoint picker --placement tab --focus) || exit
tab=$(printf '%s\n' "$out" | sed -n 's/.*"tab_id":"\([^"]*\)".*/\1/p')
[ -n "$tab" ] || exit 0
exec "$H" tab focus "$tab"
