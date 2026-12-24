# AGORPA 0.1.1

First release, for Linux (Ubuntu 22.04, 24.04, 26.04 with GNOME) and Windows 10 and 11.

Get it at https://redlord5132.itch.io/agorpa: pay what you want, including $0. Suggested: $4.

AGORPA keeps a low-memory computer usable. When memory runs short it finds apps and browser tabs you have not touched for a while and asks you first before it closes or sleeps one. After two yeses for the same app or site, it shows a 15 s countdown with Stop instead. Acting is off until you switch it on, and it closes only apps on its allow list.

Files
- `agorpa_0.1.1_amd64.deb` (Linux): `sudo apt install ./agorpa_0.1.1_amd64.deb`
- `agorpa-setup-0.1.1.exe` (Windows): per-user installer, no administrator rights. It is not code-signed yet, so Windows SmartScreen shows "Windows protected your PC": click More info, then Run anyway.
- `SHA256SUMS.txt`: check a download with `sha256sum -c SHA256SUMS.txt` (Linux) or `Get-FileHash` (Windows).
- `agorpa-symbols-0.1.1.tar.gz`: debug files for crash reports, not needed to use the app.

Known limits
- Pause and Tuck away are not in this version.
- Telegram is not on the allow list.
- On Windows, apps that AGORPA may close are limited to Obsidian for now (tested with the real app; see `docs/wp13-windows-acting.md`). Chrome tabs are handled on both systems.
- Windows installer is not code-signed in this version.
- Chrome only for tab sleeping (Firefox is not supported yet).
- The Chrome helper is added by hand, once: `chrome://extensions`, Developer mode on (leave it on), Load unpacked, choose the helper folder (`/usr/share/agorpa/chrome-helper` on Linux, `%LOCALAPPDATA%\Programs\AGORPA\chrome-helper` on Windows). Chrome may remind you that developer-mode extensions are on. To update AGORPA, close Chrome first (the Windows installer will not run while the helper is in use), then open it again afterwards.
- Only GNOME on Ubuntu is supported on Linux.
