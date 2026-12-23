# GNOME helper

The GNOME Shell 42 extension: top-bar icon and menu, pop-up cards, focused-window reports and polite window close. It reports and shows; `agorpad` decides. See [the TRD](../docs/trd.md).

Install with `packaging/install-helper.sh`, then log out and in. On Wayland a changed extension loads only after a new login.

Tests: `tests/nested/run.sh` (headless) and `tests/real/checklist.py` (your session).
