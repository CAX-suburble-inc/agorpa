#!/bin/bash
# Builds the release programs with the build machine's paths rewritten, then checks that
# none is left. Release files come from CI only. Arguments go to `cargo build`.
set -eu
native() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else printf %s "$1"; fi; }
cd "$(dirname "$0")/.."
home=$(native "$HOME")
flags=
add() { flags+="${flags:+$'\x1f'}--remap-path-prefix=$1=$2"; }
# rustc applies the last match, so the widest prefix comes first.
add "$home" home
add "$(native "${CARGO_HOME:-$HOME/.cargo}")" cargo
add "$(native "$PWD")" agorpa
if [ -n "${CARGO_TARGET_DIR:-}" ]; then add "$(native "$CARGO_TARGET_DIR")" target; fi
export CARGO_ENCODED_RUSTFLAGS="$flags"
# The bundled SQLite is C.
if ! command -v cygpath >/dev/null; then export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=home"; fi
cargo build --locked --release "$@"
out=${CARGO_TARGET_DIR:-target}/release
for name in agorpad agorpa-window agorpa-chrome-host agorpa-mcp agorpa-tray; do
    for program in "$out/$name" "$out/$name.exe"; do
        [ -f "$program" ] || continue
        if LC_ALL=C grep -aqF -e "$home" -e "$HOME/" "$program"; then
            echo "release-build: $program holds a home path" >&2
            exit 1
        fi
    done
done
