#!/usr/bin/env bash
# Runs the GNOME helper in a headless GNOME Shell (two virtual monitors, no window
# on your screen), with a test build of agorpad, on a private bus and folders.
# Usage: tests/nested/run.sh <test build of agorpad> [script to run inside]
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
# AGORPA_MODERN=1 tests the GNOME 45+ helper (made by packaging/make-modern-helper.py); run it
# where gnome-shell is 45 or later (tests/nested/docker.sh).
HELPER_UUID=agorpa@cax.local
[[ -z ${AGORPA_MODERN:-} ]] || HELPER_UUID=agorpa@cax-suburble-inc.github.io
export HELPER_UUID
W=$ROOT/target/nested

if [[ ${1:-} == inner ]]; then
    # AGORPA_WITHOUT=1 leaves the helper off, to measure what it costs.
    enabled="'$HELPER_UUID', 'driver@cax.local'"
    [[ -z ${AGORPA_WITHOUT:-} ]] || enabled="'driver@cax.local'"
    gsettings set org.gnome.shell enabled-extensions "[$enabled]"
    gsettings set org.gnome.shell welcome-dialog-last-shown-version '999'
    gsettings --schemadir "$XDG_DATA_HOME/gnome-shell/extensions/$HELPER_UUID/schemas" \
        set org.gnome.shell.extensions.agorpa debug true
    gnome-shell --headless --wayland --wayland-display=agorpa-test \
        --virtual-monitor 1600x900 --virtual-monitor 1280x720 >"$W/shell.log" 2>&1 &
    shell=$!
    for _ in {1..40}; do
        gdbus call --session -d org.gnome.Shell -o /org/cax/TestDriver -m org.cax.TestDriver.Look >/dev/null 2>&1 && break
        sleep 1
    done
    # Arguments for the script come from AGORPA_ARGS.
    WAYLAND_DISPLAY=agorpa-test GDK_BACKEND=wayland python3 "$3" ${AGORPA_ARGS:-}
    echo $? >"$W/result"
    # Lines after this come from GNOME Shell shutting down.
    cp "$W/shell.log" "$W/shell-before-exit.log"
    kill -TERM "$shell"
    wait "$shell"
    exit
fi

[[ -x ${1:-} ]] || { echo "usage: $0 <test build of agorpad> [script]" >&2; exit 2; }
script=$(realpath "${2:-$ROOT/tests/nested/scenarios.py}")
rm -rf "$W"
mkdir -p "$W"/{run,config,cache,data,files}
chmod 700 "$W/run"
XDG_DATA_HOME=$W/data "$ROOT/tests/real/install.sh" >/dev/null || exit 1
if [[ -n ${AGORPA_MODERN:-} ]]; then
    ext=$W/data/gnome-shell/extensions
    rm -rf "$ext/agorpa@cax.local"
    python3 -I "$ROOT/packaging/make-modern-helper.py" helper "$ROOT/gnome-helper" "$ext/$HELPER_UUID" "$HELPER_UUID" || exit 1
    glib-compile-schemas "$ext/$HELPER_UUID/schemas"
    python3 -I "$ROOT/packaging/make-modern-helper.py" driver "$ROOT/tests/nested/driver" "$ext/driver@cax.local" || exit 1
else
    cp -r "$ROOT/tests/nested/driver" "$W/data/gnome-shell/extensions/driver@cax.local"
fi

# Processes started here carry a marker, so only they are ever signalled.
ours() {
    local p
    for p in /proc/[0-9]*; do
        grep -qzx "AGORPA_NESTED=$W" "$p/environ" 2>/dev/null && echo "${p#/proc/}"
    done
}
cleanup() {
    local p
    for p in $(ours); do kill -TERM "$p" 2>/dev/null; done
    for _ in {1..10}; do [[ -z $(ours) ]] && break; sleep 1; done
    echo "processes left over: $(ours | wc -l)"
}
trap cleanup EXIT

env -u WAYLAND_DISPLAY -u DISPLAY -u XAUTHORITY -u GNOME_SHELL_SESSION_MODE \
    AGORPA_NESTED="$W" AGORPA_BINARY="$(realpath "$1")" NO_AT_BRIDGE=1 GVFS_DISABLE_FUSE=1 \
    XDG_RUNTIME_DIR="$W/run" XDG_CONFIG_HOME="$W/config" XDG_DATA_HOME="$W/data" XDG_CACHE_HOME="$W/cache" \
    timeout 900 dbus-run-session -- "$ROOT/tests/nested/run.sh" inner "$1" "$script" 2>"$W/bus.log"

bad='JS ERROR|JS WARNING|CRITICAL|agorpa: .* failed'
# The pretend logind used in a container (tests/nested/docker.sh) cannot answer one question
# GNOME 50 asks about the user; that is the test setup, not AGORPA.
errors=$(grep -E "$bad" "$W/shell-before-exit.log" | grep -vc "Could not get a proxy for user")
echo "errors in the GNOME Shell log during the tests: $errors"
[[ $errors == 0 ]] || grep -E -A3 "$bad" "$W/shell-before-exit.log" | head -30
echo "error lines naming the helper, shutdown included: $(grep -E 'JS ERROR|JS WARNING|CRITICAL' "$W/shell.log" | grep -ci agorpa)"
[[ $errors == 0 && $(cat "$W/result" 2>/dev/null) == 0 ]]
