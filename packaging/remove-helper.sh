#!/bin/sh
# Disables and removes the GNOME helper. Its code leaves memory at the next logout.
set -eu
to=${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/agorpa@cax.local
gnome-extensions disable agorpa@cax.local 2>/dev/null || true
rm -rf "$to"
dconf reset -f /org/gnome/shell/extensions/agorpa/
echo "removed $to"
