#!/bin/sh
# Proves agorpad refuses a caller who is another user. Run as yourself; it asks
# sudo for one thing only: to make the call as "nobody".
# Usage: tests/other-user/run.sh [path to agorpad; default: build and use this checkout's]
set -eu
[ "$(id -u)" != 0 ] || { echo "run this as yourself, not with sudo" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
root=$here/../..
# With no argument, build this checkout's agorpad (a stale binary once hid new methods).
if [ $# -ge 1 ]; then
    binary=$(realpath "$1")
else
    (cd "$root" && cargo build --locked -p agorpad -j 2) >&2
    binary=$(realpath "$root/target/debug/agorpad")
fi
data=$root/target/other-user
sudo -v

bus_pid= service_pid=
stop() {
    [ -z "$service_pid" ] || kill "$service_pid" 2>/dev/null || true
    [ -z "$bus_pid" ] || kill "$bus_pid" 2>/dev/null || true
}
trap stop EXIT

# An abstract socket: no file, and reachable by any user.
address=unix:abstract=agorpa-test-bus-$$
dbus-daemon --config-file="$here/bus.conf" --address="$address" --nofork &
bus_pid=$!
sleep 1
DBUS_SESSION_BUS_ADDRESS=$address XDG_DATA_HOME=$data "$binary" --service &
service_pid=$!

call() { busctl --address="$address" call org.cax.Agorpa1 /org/cax/Agorpa1 org.cax.Agorpa1 "$@"; }

# Wait for the first scan: a fixed sleep lost this race on a slow runner.
tries=0
until call GetStatus >/dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -lt 30 ] || { echo "FAIL: agorpad did not answer within 30 s"; exit 1; }
    sleep 1
done

# Each line: the method, then its arguments as busctl writes them. The window's
# methods are here too: each must answer the user and refuse everybody else.
while read -r method signature args; do
    # shellcheck disable=SC2086
    call $method $signature $args >/dev/null || { echo "FAIL: $method did not work for the same user"; exit 1; }
    echo "same user: $method answered"
    # dbus-send takes the same arguments as type:value, so they are given separately.
    case $method in
    SetRule) dsend="string:app string:org.example.App string:ask" ;;
    SetSetting) dsend="string:notice_seconds uint32:10" ;;
    *) dsend= ;;
    esac
    # dbus-send, because busctl hides who refused behind a bare "Access denied".
    # shellcheck disable=SC2086
    if reply=$(sudo -n -u nobody dbus-send --bus="$address" --print-reply \
        --dest=org.cax.Agorpa1 /org/cax/Agorpa1 org.cax.Agorpa1.$method $dsend 2>&1); then
        echo "FAIL: $method answered nobody"
        exit 1
    fi
    case $reply in
    *"DBus.Error.AccessDenied: only the user running AGORPA may ask"*) echo "nobody: $method refused: $reply" ;;
    *) echo "FAIL: $method failed for another reason: $reply"; exit 1 ;;
    esac
done <<'METHODS'
GetStatus
GetProcesses
GetRules
SetRule sss app org.example.App ask
ResetRules
GetActivity
ClearActivity
GetSettings
SetSetting su notice_seconds 10
GetHelpers
GetCandidates
MakeRoom
GetStoppedServices
GetWindowApps
GetFocus
EndFocus
METHODS
# StartService answers the user with an error unless AGORPA stopped that service, so for
# the same user it is checked by the unit tests; here, nobody must be refused first.
if reply=$(sudo -n -u nobody dbus-send --bus="$address" --print-reply --dest=org.cax.Agorpa1 \
    /org/cax/Agorpa1 org.cax.Agorpa1.StartService string:n8n.service 2>&1); then
    echo "FAIL: StartService answered nobody"; exit 1
fi
case $reply in
*"only the user running AGORPA may ask"*) echo "nobody: StartService refused" ;;
*) echo "FAIL: StartService failed for another reason: $reply"; exit 1 ;;
esac
# StartFocus needs acting on for the same user; here, nobody must be refused first, by AGORPA's
# own check. gdbus prints the error's message text (busctl hides it), so a refusal by the bus
# itself could not pass for ours. An array of pairs is written as a GVariant: an empty one.
if reply=$(sudo -n -u nobody gdbus call --address "$address" --dest org.cax.Agorpa1 \
    --object-path /org/cax/Agorpa1 --method org.cax.Agorpa1.StartFocus \
    "'org.example.App'" "@a(ss) []" "uint32 0" 2>&1); then
    echo "FAIL: StartFocus answered nobody"; exit 1
fi
case $reply in
*"only the user running AGORPA may ask"*) echo "nobody: StartFocus refused" ;;
*) echo "FAIL: StartFocus failed for another reason: $reply"; exit 1 ;;
esac
# Rest only works while acting is on, so for the same user it is checked by the unit
# tests; here, nobody must be refused before that matters.
if reply=$(sudo -n -u nobody dbus-send --bus="$address" --print-reply --dest=org.cax.Agorpa1 \
    /org/cax/Agorpa1 org.cax.Agorpa1.Rest string:app string:org.example.App 2>&1); then
    echo "FAIL: Rest answered nobody"; exit 1
fi
case $reply in
*"DBus.Error.AccessDenied: only the user running AGORPA may ask"*) echo "nobody: Rest refused" ;;
*) echo "FAIL: Rest failed for another reason: $reply"; exit 1 ;;
esac
# Only GNOME Shell may report as the desktop helper, even for the same user.
if reply=$(dbus-send --bus="$address" --print-reply --dest=org.cax.Agorpa1 \
    /org/cax/Agorpa1 org.cax.Agorpa1.HelperHello 2>&1); then
    echo "FAIL: another program was accepted as the helper"; exit 1
fi
case $reply in
*"only GNOME Shell may report as the helper"*) echo "not GNOME Shell: refused as helper" ;;
*) echo "FAIL: HelperHello failed for another reason: $reply"; exit 1 ;;
esac

# Only AGORPA's own Chrome host may report tabs, even for the same user.
if reply=$(dbus-send --bus="$address" --print-reply --dest=org.cax.Agorpa1 \
    /org/cax/Agorpa1 org.cax.Agorpa1.ChromeHello 2>&1); then
    echo "FAIL: another program was accepted as the Chrome host"; exit 1
fi
case $reply in
*"only AGORPA's Chrome host may report tabs"*) echo "not the Chrome host: refused" ;;
*) echo "FAIL: ChromeHello failed for another reason: $reply"; exit 1 ;;
esac
# A release build has no way to ask it to close or sleep anything.
for call in "Close uint64:1" "SleepTab string::1.1 int64:1"; do
    set -- $call
    method=$1
    shift
    if reply=$(dbus-send --bus="$address" --print-reply --dest=org.cax.Agorpa1 \
        /org/cax/Agorpa1 "org.cax.Agorpa1.Test.$method" "$@" 2>&1); then
        echo "FAIL: a release build obeyed Test.$method"; exit 1
    fi
    case $reply in
    *DBus.Error.UnknownInterface* | *DBus.Error.UnknownMethod*) echo "no Test.$method in a release build" ;;
    *) echo "FAIL: Test.$method failed for another reason: $reply"; exit 1 ;;
    esac
done

# Your real session bus should not even let another user in.
if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    if sudo -n -u nobody busctl --address="$DBUS_SESSION_BUS_ADDRESS" call \
        org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetId >/dev/null 2>&1; then
        echo "FAIL: nobody can use your real session bus"; exit 1
    fi
    echo "nobody: your real session bus refused the connection"
fi
if DBUS_SESSION_BUS_ADDRESS=$address XDG_DATA_HOME=$data timeout 10 "$binary" --service; then
    echo "FAIL: a second copy stopped without an error"; exit 1
elif [ $? = 124 ]; then
    echo "FAIL: a second copy kept running"; exit 1
fi
kill -0 "$service_pid" || { echo "FAIL: the first copy is gone"; exit 1; }
call GetStatus >/dev/null || { echo "FAIL: the first copy lost the name"; exit 1; }
echo "a second copy is refused; the first still answers"
echo PASS
