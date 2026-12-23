#!/bin/sh
# Installs the agorpad user unit. Does not start it or enable it at login.
# Usage: packaging/install.sh [path to agorpad]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
binary=$(realpath "${1:-$here/../target/release/agorpad}")
[ -x "$binary" ] || { echo "no agorpad at $binary: run cargo build --release -j 2" >&2; exit 1; }
units=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
mkdir -p "$units"
sed "s|@BINARY@|$binary|" "$here/agorpad.service" >"$units/agorpad.service"
systemctl --user daemon-reload
# The launcher the top-bar menu's "Open AGORPA" uses; the window sits beside the service.
window=$(dirname "$binary")/agorpa-window
apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
mkdir -p "$apps"
sed "s|@WINDOW@|$window|" "$here/org.cax.Agorpa.desktop" >"$apps/org.cax.Agorpa.desktop"
echo "installed $units/agorpad.service"
echo "start:  systemctl --user start agorpad"
echo "stop:   systemctl --user stop agorpad"
echo "remove: packaging/remove.sh"
