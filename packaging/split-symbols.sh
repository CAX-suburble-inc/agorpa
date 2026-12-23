#!/bin/sh
# Splits release programs into stripped copies for the package and debug files kept
# for crash reports. Usage: packaging/split-symbols.sh <built programs> <stripped out> <symbols out>
# Build with CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_DEBUG=line-tables-only first.
set -eu
from=$(realpath "$1")
mkdir -p "$2" "$3"
to=$(realpath "$2")
syms=$(realpath "$3")
for p in agorpad agorpa-window agorpa-chrome-host agorpa-mcp; do
    objcopy --only-keep-debug "$from/$p" "$syms/$p.debug"
    objcopy --strip-unneeded --add-gnu-debuglink="$syms/$p.debug" "$from/$p" "$to/$p"
    chmod 0755 "$to/$p"
done
# One file per release, named by what it matches.
build_id=$(readelf -n "$from/agorpad" | sed -n 's/.*Build ID: *//p' | head -1)
echo "kept symbols in $syms (agorpad build id ${build_id:-unknown})"
