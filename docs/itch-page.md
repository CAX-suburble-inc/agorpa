# itch.io page text (draft)

Page: https://redlord5132.itch.io/agorpa. Kind of project: Downloadable. Genre/category: Tools. Pricing: **$0 or donate** (pay what you want), suggested donation **USD 4**, one download page for Linux and Windows (decided 2026-12-24, replaces the USD 4 price). Tags: utility, productivity, memory, ram, linux, windows, focus, chrome-extension.

## Short description (the one-line field, max about 100 characters)

Keeps a low-memory computer usable. Asks first; after two yeses, a countdown with Stop.

## Description (paste into the page)

**Room for what you are doing.**

AGORPA is a small program for computers that run out of memory. When memory gets short, it finds the apps and browser tabs you have not touched for a while, and **asks you first** before it closes or sleeps one. You answer Close it, Not now or Never close this. It learns what you are happy to let go, and leaves the rest alone.

**What you get**
- **Asks first.** It asks first; after two yeses for the same app or site, it shows a 15 s countdown with Stop instead. Acting is off until you switch it on. Apps with unsaved work are left open.
- **Make room now.** One button: it goes through the biggest idle things, one at a time.
- **Focus mode.** Pick the app you are working in, see what would rest around it, untick anything, start. It ends on its own timer or when you say.
- **Idle browser tabs** sleep through a small Chrome extension that comes with AGORPA (optional; you add it to Chrome by hand, once). It sends site names to AGORPA on your computer, never page content, and nothing goes online.
- **Background services** you installed yourself (a local server, say) can be stopped when unused and started again from the window.
- **Works with AI assistants** through an optional read-only connection: status, biggest programs, what AGORPA did, your rules.
- **Real app icons**, a plain Rules screen, and an Activity log that deletes itself after 7 days.

**Private by design.** No account, no analytics, no network connection of its own. Everything stays on your computer. [Privacy details](https://cax-suburble-inc.github.io/privacy.html)

**Light.** The background service is small; the window uses about 30 MB while it is open.

**Price: pay what you want.** Free is fine. If AGORPA helps, $4 is the suggested donation.

Made with Slint. Built by CAX.

## System requirements

Version on the page: **0.1.1** (the number in `Cargo.toml`; the file names below change with it).

**Linux** (upload `agorpa_0.1.1_amd64.deb`, tick Linux)
- Ubuntu 22.04, 24.04 or 26.04 with the GNOME desktop (Wayland or X11), 64-bit (amd64).
- Install: double-click the file in the Files app, or run `sudo apt install ./agorpa_0.1.1_amd64.deb`. A small GNOME Shell helper is included.
- Chrome helper (optional, for sleeping tabs): Google Chrome or Chromium installed as a `.deb` (not the snap).
- Other distributions and desktops: not supported yet.

**Windows** (upload `agorpa-setup-0.1.1.exe`, tick Windows)
- Windows 10 or 11, 64-bit.
- Per-user installer: no administrator rights needed. Installs under your own account and adds a tray icon. The installer has a box "Start AGORPA when I sign in" (ticked; untick it if you prefer to start it yourself).
- The installer is not code-signed yet, so Windows SmartScreen may show "Windows protected your PC". Click **More info**, then **Run anyway**. (This page lists a SHA-256 for the file so you can check it.)
- Chrome helper (optional): Google Chrome.

**Both:** about 30 MB of disk space for the program and about 30 MB of memory while the window is open.

## Install notes (second text block)

1. Download the file for your system. Linux: install the `.deb` as above. Windows: run `agorpa-setup-0.1.1.exe` (More info, Run anyway if SmartScreen appears).
2. Open AGORPA from the app menu (Start menu on Windows). A short setup page shows what is missing, with a button for each.
   - Chrome tabs (optional, by hand, once): open `chrome://extensions`, turn on **Developer mode** and leave it on, press **Load unpacked** and choose the AGORPA helper folder (the setup page opens it and shows its path). To update AGORPA, close Chrome first (the Windows installer will not run while the helper is in use), then open it again afterwards.
3. Acting is off until you switch it on (the top-bar menu on Linux, the tray icon on Windows): until then AGORPA only watches.
4. To remove it: Linux `sudo apt remove agorpa`; Windows, Settings, Apps, AGORPA. Your rules and 7-day log stay on your computer until you delete them.

## Legal links (live once the site is pushed)

- Terms and licence: https://cax-suburble-inc.github.io/terms.html
- Refunds: https://cax-suburble-inc.github.io/refunds.html
- Privacy: https://cax-suburble-inc.github.io/privacy.html

Donations are taken by itch.io. If you paid and it does not work for you, you get a full refund within 14 days: email uragor000@gmail.com (details on the refunds page).

## Screenshots (upload in this order)

`docs/screenshots/1-dashboard.png`, `2-make-room.png`, `3-focus-preview.png`, `5-rules.png` (1280x720, dark theme, made-up data), plus the ask card (to be added).

## Not decided yet

A banner (the 630x500 cover is made: `itch-cover.png`, kept with the release downloads); the ask-card screenshot; SHA-256 lines to paste from `SHA256SUMS.txt` after the release build.
