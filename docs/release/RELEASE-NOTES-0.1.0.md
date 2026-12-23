# AGORPA 0.1.0

First paid release, for Linux (Ubuntu 22.04, 24.04, 26.04 with GNOME) and Windows 10 and 11.

AGORPA keeps a low-memory computer usable. When memory runs short it finds apps and browser tabs you have not touched for a while and asks you before it closes or sleeps any of them. It acts only on apps on its allow list and only after you switch acting on.

Files
- `agorpa_0.1.0_amd64.deb` (Linux): `sudo apt install ./agorpa_0.1.0_amd64.deb`
- `agorpa-setup-0.1.0.exe` (Windows): per-user installer, no administrator rights. It is not code-signed yet, so Windows SmartScreen shows "Windows protected your PC": click More info, then Run anyway.
- `SHA256SUMS.txt`: check a download with `sha256sum -c SHA256SUMS.txt` (Linux) or `Get-FileHash` (Windows).
- `agorpa-symbols-0.1.0.tar.gz`: debug files for crash reports, not needed to use the app.

Known limits
- Pause and Tuck away are not in this version.
- Telegram is not on the allow list.
- On Windows, apps that AGORPA may close are limited to Obsidian for now (pending the real-app test result; see `docs/wp13-windows-acting.md`). Chrome tabs are handled on both systems.
- Windows installer is not code-signed in this version.
- Chrome only for tab sleeping (Firefox is not supported yet).
- Only GNOME on Ubuntu is supported on Linux.
