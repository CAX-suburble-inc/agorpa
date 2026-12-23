#!/bin/sh
# Installs the helper and the test-only extension. "install.sh remove" removes the latter.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
to=${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/agorpa-test@cax.local
rm -rf "$to"
[ "${1:-}" != remove ] || { echo "removed $to"; exit 0; }
"$here/../../packaging/install-helper.sh"
cp -r "$here/driver" "$to"
echo "installed $to (test only)"
