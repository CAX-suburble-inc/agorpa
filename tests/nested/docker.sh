#!/bin/sh
# Runs the headless GNOME Shell scenarios against the GNOME 45+ helper, in a throwaway
# container with a newer Ubuntu's GNOME Shell. Nothing is installed on this computer and no
# window opens. Usage: tests/nested/docker.sh <image> <test build of agorpad>
# Images are built from tests/nested/images/Dockerfile.<ubuntu version> and named
# agorpa-gnome-2404 and agorpa-gnome-2604.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
image=${1:?usage: docker.sh <image> <test build of agorpad>}
binary=$(realpath "${2:?usage: docker.sh <image> <test build of agorpad>}")
# The repository is mounted read-only; the test works on a copy.
exec docker run --rm --security-opt seccomp=unconfined --security-opt apparmor=unconfined --cap-add SYS_ADMIN -e AGORPA_MODERN=1 -e SHELL_LOG_LINES="${SHELL_LOG_LINES:-0}" -e SHOW_MARKER="${SHOW_MARKER:-}" \
    -v "$root:/src:ro" -v "$binary:/agorpad:ro" "$image" sh /src/tests/nested/docker-inner.sh
