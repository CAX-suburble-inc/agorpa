#!/bin/sh
# Copies the GNOME helper into your extensions folder. Does not enable it.
set -eu
here=$(cd "$(dirname "$0")/../gnome-helper" && pwd)
to=${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/agorpa@cax.local
rm -rf "$to"
mkdir -p "$to"
cp -r "$here/metadata.json" "$here/extension.js" "$here/stylesheet.css" "$here/icons" "$here/schemas" "$to/"
glib-compile-schemas "$to/schemas"
echo "installed $to"
echo "now: log out and in, then run: gnome-extensions enable agorpa@cax.local"
