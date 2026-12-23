#!/bin/sh
# Runs inside the container started by docker.sh.
mkdir -p /work && cp -r /src/tests /src/packaging /src/gnome-helper /work/ && cd /work || exit 1
cp /agorpad /work/agorpad-test
# GNOME Shell wants a system bus to exist (it asks for network, power, login).
mkdir -p /run/dbus && dbus-daemon --system --fork
# A pretend logind with one active session, as GNOME Shell's own tests do.
python3 -m dbusmock --system --template logind >/dev/null 2>&1 &
sleep 2
gdbus call --system -d org.freedesktop.login1 -o /org/freedesktop/login1 -m org.freedesktop.DBus.Mock.AddUser \
    0 root true >/dev/null 2>&1 || echo "could not add the pretend user"
gdbus call --system -d org.freedesktop.login1 -o /org/freedesktop/login1 -m org.freedesktop.DBus.Mock.AddSession \
    c1 seat0 0 root true >/dev/null 2>&1 || echo "could not add the pretend session"
tests/nested/run.sh /work/agorpad-test
code=$?
echo "--- test output"; cat target/nested/bus.log
echo "--- apps log"; cat target/nested/apps.log 2>/dev/null
echo "--- shell log (the container has no system bus, so a few errors about it are expected)"
tail -${SHELL_LOG_LINES:-0} target/nested/shell-before-exit.log; [ -z "$SHOW_MARKER" ] || grep -a AGORPAMARKER target/nested/shell.log | cut -c1-300
exit $code
