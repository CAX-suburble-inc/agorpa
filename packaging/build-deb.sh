#!/bin/sh
# Builds the .deb from release binaries that are already built.
# Usage: packaging/build-deb.sh <folder with agorpad, agorpa-window, agorpa-chrome-host> [version]
# Writes target/deb/agorpa_<version>_amd64.deb. Run on the oldest Ubuntu you support
# (22.04), so the programs link against its libraries.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$here/..
bins=$(realpath "${1:?usage: build-deb.sh <folder with the three programs> [version]}")
version=${2:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)}
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
version=$(printf '%s' "$version" | tr '-' '~') # 0.1.0-rc.1 sorts before 0.1.0 as 0.1.0~rc.1
stage=$root/target/deb/stage
out=$root/target/deb
rm -rf "$stage"
mkdir -p "$stage/DEBIAN" "$stage/usr/lib/agorpa" "$stage/usr/lib/systemd/user" \
    "$stage/usr/share/applications" "$stage/usr/share/doc/agorpa"

for p in agorpad agorpa-window agorpa-chrome-host agorpa-mcp; do
    [ -x "$bins/$p" ] || { echo "missing $bins/$p" >&2; exit 1; }
    install -m 0755 "$bins/$p" "$stage/usr/lib/agorpa/$p"
done
sed 's|@BINARY@|/usr/lib/agorpa/agorpad|' "$here/agorpad.service" >"$stage/usr/lib/systemd/user/agorpad.service"
sed 's|@WINDOW@|/usr/lib/agorpa/agorpa-window|' "$here/org.cax.Agorpa.desktop" >"$stage/usr/share/applications/org.cax.Agorpa.desktop"

# Icons for the launcher.
for size in 16 24 32 48 64 128 256 512; do
    d=$stage/usr/share/icons/hicolor/${size}x${size}/apps
    mkdir -p "$d"
    install -m 0644 "$root/brand/agorpa/agorpa-icon-$size.png" "$d/agorpa.png"
done

# The GNOME helper goes where GNOME looks for extensions for every user, so nothing
# is copied into anyone's home and removing the package removes it. Two versions, because
# GNOME 45 changed how extensions load: each is for its own GNOME releases (its metadata
# says which) and GNOME skips the other.
modern_uuid=agorpa@cax-suburble-inc.github.io
legacy_uuid=$(sed -n 's/.*"uuid": *"\([^"]*\)".*/\1/p' "$root/gnome-helper/metadata.json")
for uuid in "$legacy_uuid" "$modern_uuid"; do
    ext=$stage/usr/share/gnome-shell/extensions/$uuid
    mkdir -p "$ext"
    if [ "$uuid" = "$modern_uuid" ]; then
        python3 -I "$here/make-modern-helper.py" helper "$root/gnome-helper" "$ext" "$uuid"
    else
        cp -r "$root/gnome-helper/." "$ext/"
    fi
    glib-compile-schemas "$ext/schemas"
    find "$ext" -type f -exec chmod 0644 {} +
    find "$ext" -type d -exec chmod 0755 {} +
done

# Lets AGORPA's Chrome extension, and no other, start the host. Chrome and Chromium read
# these system folders; the files are not in anyone's home.
id=$(cat "$root/chrome-helper/extension.id")
# Once the Chrome Web Store listing exists, its ID is in chrome-helper/store.id (or in
# AGORPA_STORE_ID for a test). It is allowed too, and Chrome is told to offer it.
store=${AGORPA_STORE_ID:-$(cat "$root/chrome-helper/store.id" 2>/dev/null || true)}
case $store in *[!a-p]*) echo "store ID must be 32 letters a-p" >&2; exit 1 ;; esac
[ -z "$store" ] || [ ${#store} -eq 32 ] || { echo "store ID must be 32 letters a-p" >&2; exit 1; }
origins=$(printf '"chrome-extension://%s/"' "$id")
if [ -n "$store" ] && [ "$store" != "$id" ]; then origins=$(printf '%s,"chrome-extension://%s/"' "$origins" "$store"); fi
manifest=$(printf '{"name":"org.cax.agorpa","description":"AGORPA by CAX","path":"/usr/lib/agorpa/agorpa-chrome-host","type":"stdio","allowed_origins":[%s]}\n' "$origins")
for d in etc/opt/chrome/native-messaging-hosts etc/chromium/native-messaging-hosts; do
    mkdir -p "$stage/$d"
    printf '%s\n' "$manifest" >"$stage/$d/org.cax.agorpa.json"
    chmod 0644 "$stage/$d/org.cax.agorpa.json"
done

# Chrome and Chromium offer an extension named in these folders, from the Web Store, with
# one "Enable" click. Nothing is installed behind the user's back.
if [ -n "$store" ]; then
    for d in usr/share/google-chrome/extensions usr/share/chromium/extensions; do
        mkdir -p "$stage/$d"
        printf '{"external_update_url":"https://clients2.google.com/service/update2/crx"}\n' >"$stage/$d/$store.json"
        chmod 0644 "$stage/$d/$store.json"
    done
fi

cat >"$stage/usr/share/doc/agorpa/copyright" <<'COPY'
AGORPA by CAX. Copyright (c) CAX. All rights reserved; sold under the terms on its itch.io page.
Third-party software and fonts are listed with their licences in THIRD-PARTY.txt.gz.
COPY
if [ -f "$root/docs/legal/eula.txt" ]; then gzip -9n -c "$root/docs/legal/eula.txt" >"$stage/usr/share/doc/agorpa/EULA.txt.gz"; fi
if [ -f "$out/THIRD-PARTY.txt" ]; then gzip -9n -c "$out/THIRD-PARTY.txt" >"$stage/usr/share/doc/agorpa/THIRD-PARTY.txt.gz"; else
    echo "warning: no $out/THIRD-PARTY.txt (run packaging/third-party.py first)" >&2
fi
printf 'agorpa (%s) stable; urgency=medium\n\n  * Release.\n\n -- CAX <noreply@example.invalid>  %s\n' \
    "$version" "$(date -R)" | gzip -9n >"$stage/usr/share/doc/agorpa/changelog.gz"

# What the programs need: the libraries they link, found from the files themselves.
needs=$(for p in agorpad agorpa-window agorpa-chrome-host agorpa-mcp; do ldd "$stage/usr/lib/agorpa/$p"; done |
    awk '/=> \//{print $3}' | sort -u | xargs -r realpath | xargs -r dpkg -S 2>/dev/null | cut -d: -f1 | sort -u)
# SQLite is compiled into agorpad (rusqlite "bundled"), so the package does not depend on the
# system's. The window loads Wayland, X11 and keyboard libraries when it starts, so ldd cannot see them.
fixed="libc6 (>= 2.35), libwayland-client0, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcursor1, libxi6, libxcb1"
found=$(printf '%s\n' $needs | grep -vxE 'libc6|libwayland-client0|libxkbcommon0|libxkbcommon-x11-0|libx11-6|libxcursor1|libxi6|libxcb1' | paste -sd, - | sed 's/,/, /g')
depends="$fixed${found:+, $found}"
size=$(du -sk "$stage" | cut -f1)
cat >"$stage/DEBIAN/control" <<CONTROL
Package: agorpa
Version: $version
Architecture: amd64
Maintainer: CAX <noreply@example.invalid>
Installed-Size: $size
Section: utils
Priority: optional
Depends: $depends
Recommends: gnome-shell
Description: AGORPA by CAX: room for what you're doing
 Keeps a low-memory computer usable by closing idle apps and putting idle browser
 tabs to sleep, only when memory runs low and only after asking.
 Runs on your computer; nothing leaves it.
CONTROL

# Stops a running service politely before the files go, for each signed-in user.
cat >"$stage/DEBIAN/prerm" <<'PRERM'
#!/bin/sh
set -e
case "$1" in
remove|purge|upgrade)
    for uid in $(ls /run/user 2>/dev/null); do
        user=$(getent passwd "$uid" | cut -d: -f1) || continue
        [ -n "$user" ] || continue
        runuser -u "$user" -- env XDG_RUNTIME_DIR="/run/user/$uid" \
            systemctl --user stop agorpad.service >/dev/null 2>&1 || true
    done
    ;;
esac
exit 0
PRERM
chmod 0755 "$stage/DEBIAN/prerm"

# Nothing group- or world-writable, whatever the builder's umask was.
find "$stage" -type d -exec chmod 0755 {} +
find "$stage" -type f ! -perm -u+x -exec chmod 0644 {} +
chmod 0755 "$stage/DEBIAN" "$stage/DEBIAN/prerm"
mkdir -p "$out"
fakeroot dpkg-deb --build "$stage" "$out/agorpa_${version}_amd64.deb" >/dev/null
echo "built $out/agorpa_${version}_amd64.deb"
dpkg-deb --info "$out/agorpa_${version}_amd64.deb" | sed -n '1,20p'
