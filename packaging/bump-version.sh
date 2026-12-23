#!/bin/sh
# Usage: packaging/bump-version.sh <x.y.z | x.y.z-rc.N>
# Writes the version into Cargo.toml, Cargo.lock, the Chrome manifest, the GNOME metadata and the
# docs that quote it, prints each file it changed (nothing when already at that version), then
# checks that everything agrees. Safe to run twice. Does not commit or tag.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
exec python3 -I "$here/check-version.py" --set "${1:?usage: bump-version.sh <x.y.z>}"
