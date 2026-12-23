#!/bin/sh
# Stops agorpad and removes its user unit. The database is kept.
set -eu
units=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user
if [ -e "$units/agorpad.service" ]; then
    systemctl --user disable --now agorpad.service
    rm "$units/agorpad.service"
fi
rm -rf "$units/agorpad.service.d"
systemctl --user daemon-reload
rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/applications/org.cax.Agorpa.desktop"
echo "removed; data stays in ${XDG_DATA_HOME:-$HOME/.local/share}/agorpa"
