#!/bin/sh
# Lets AGORPA's Chrome extension, and no other, start the host.
# Usage: packaging/install-chrome.sh <NativeMessagingHosts folder> [path to agorpa-chrome-host]
# The folder has no default, so that no profile is touched by accident. For your own
# Chrome it is ~/.config/google-chrome/NativeMessagingHosts.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
[ $# -ge 1 ] || { echo "usage: $0 <NativeMessagingHosts folder> [host binary]" >&2; exit 1; }
binary=$(realpath "${2:-$here/../target/release/agorpa-chrome-host}")
[ -x "$binary" ] || { echo "no host at $binary: run cargo build --release -j 2" >&2; exit 1; }
[ -x "$(dirname "$binary")/agorpad" ] || echo "warning: agorpad only accepts a host installed beside it" >&2
id=$(cat "$here/../chrome-helper/extension.id")
mkdir -p "$1"
printf '{"name":"org.cax.agorpa","description":"AGORPA by CAX","path":"%s","type":"stdio","allowed_origins":["chrome-extension://%s/"]}\n' \
    "$binary" "$id" >"$1/org.cax.agorpa.json"
echo "installed $1/org.cax.agorpa.json"
echo "load chrome-helper/ in chrome://extensions (Developer mode, Load unpacked)"
