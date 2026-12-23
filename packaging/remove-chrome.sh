#!/bin/sh
# Removes the host registration. Remove the extension itself in chrome://extensions.
# Usage: packaging/remove-chrome.sh <NativeMessagingHosts folder>
set -eu
[ $# -eq 1 ] || { echo "usage: $0 <NativeMessagingHosts folder>" >&2; exit 1; }
rm -f "$1/org.cax.agorpa.json"
echo "removed $1/org.cax.agorpa.json"
