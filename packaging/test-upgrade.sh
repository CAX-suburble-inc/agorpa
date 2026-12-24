#!/bin/sh
# Installs the .deb over an older copy of itself, for a throwaway user, and checks the
# service afterwards. Installs packages and adds a user: for a CI runner, run as root.
# Usage: sudo packaging/test-upgrade.sh <agorpa .deb>
set -eu
[ "${GITHUB_ACTIONS:-}" = true ] || [ "${AGORPA_THROWAWAY:-}" = 1 ] ||
    { echo "only on a throwaway machine (CI)" >&2; exit 1; }
new=$(realpath "${1:?usage: test-upgrade.sh <agorpa .deb>}")
tmp=$(mktemp -d)
chmod 0755 "$tmp"

# The older package: the same files with a lower version, an older and different unit,
# and, as 0.1.0-rc1 shipped, no postinst and a prerm that stops the service on upgrade.
dpkg-deb -R "$new" "$tmp/old"
sed -i 's/^Version: .*/Version: 0.0.1/' "$tmp/old/DEBIAN/control"
sed -i 's/remove|purge)/remove|purge|upgrade)/' "$tmp/old/DEBIAN/prerm"
grep -q 'upgrade)' "$tmp/old/DEBIAN/prerm"
rm "$tmp/old/DEBIAN/postinst"
unit=$tmp/old/usr/lib/systemd/user/agorpad.service
sed -i 's/^RestartSec=.*/RestartSec=3/' "$unit"
touch -d 2020-01-01 "$unit"
dpkg-deb -b "$tmp/old" "$tmp/old.deb" >/dev/null

# The service talks over the user's D-Bus, which a desktop has and a server image may not.
dpkg -s dbus-user-session >/dev/null 2>&1 && echo "dbus-user-session was installed" ||
    { echo "installing dbus-user-session"; apt-get install -y dbus-user-session >/dev/null; }

# The CI image hands its own account's XDG_RUNTIME_DIR to other users' services.
grep -n '^XDG_RUNTIME_DIR=' /etc/environment && sed -i '/^XDG_RUNTIME_DIR=/d' /etc/environment

user=agorpatest
useradd -m "$user"
loginctl enable-linger "$user"
uid=$(id -u "$user")
# On any failure, say why: the throwaway user's journal holds the service's own message.
trap '[ $? = 0 ] || journalctl --no-pager -n 40 _UID="$uid" || true' EXIT
ctl() { runuser -u "$user" -- env XDG_RUNTIME_DIR="/run/user/$uid" systemctl --user "$@"; }
for _ in $(seq 30); do
    if ctl show-environment >/dev/null 2>&1; then break; fi
    sleep 1
done
# In case it comes from somewhere else: services get this user's own folder and bus.
ctl set-environment "XDG_RUNTIME_DIR=/run/user/$uid" "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus"
ls -l "/run/user/$uid/bus"
pid() { ctl show -p MainPID --value agorpad.service; }
put() { apt-get install -y --allow-downgrades --reinstall "$1" >/dev/null; }
fail() { echo "FAIL $1"; ctl status agorpad.service --no-pager || true; exit 1; }
# The jobs are queued, not waited for.
running() {
    for _ in $(seq 60); do
        if [ "$(ctl is-active agorpad.service)" = active ]; then return; fi
        sleep 1
    done
    fail "$1: not running"
}
fresh() { # fresh <what> <pid before>
    for _ in $(seq 60); do
        now=$(pid)
        if [ "$now" != 0 ] && [ "$now" != "$2" ]; then break; fi
        sleep 1
    done
    running "$1"
    [ "$(pid)" != "$2" ] || fail "$1: the old program is still running"
    [ "$(ctl show -p NeedDaemonReload --value agorpad.service)" = no ] || fail "$1: unit not reloaded"
    echo "PASS $1"
}

apt-get purge -y agorpa >/dev/null
put "$new"
[ "$(ctl is-active agorpad.service)" = inactive ] || fail "a first install started the service"
echo "PASS a first install starts nothing"

put "$tmp/old.deb"
ctl daemon-reload
ctl enable --now agorpad.service
running "the older version"
before=$(pid)
put "$new"
fresh "upgrade from a package that stops the service" "$before"

ctl disable agorpad.service
before=$(pid)
put "$new"
fresh "reinstall with the service running, not set to start at login" "$before"

ctl stop agorpad.service
put "$new"
sleep 3
[ "$(ctl is-active agorpad.service)" = inactive ] || fail "started a service that was off"
echo "PASS an off service stays off"
ctl stop agorpad.service || true
