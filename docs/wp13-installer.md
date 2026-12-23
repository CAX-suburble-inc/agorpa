# WP13: the Windows installer

One file, `agorpa-setup-<version>.exe`, built with NSIS. It installs for the current user only: no administrator prompt, nothing under `Program Files` or `HKLM`.

## What it does

- Copies the programs to `%LOCALAPPDATA%\Programs\AGORPA`: `agorpad.exe`, `agorpa-window.exe`, `agorpa-chrome-host.exe`, `agorpa-mcp.exe`, `agorpa-tray.exe` (once the tray crate is merged), `LICENSE`, `THIRD-PARTY.txt`, the `chrome-helper\` folder (for loading the extension by hand) and `uninstall.exe`.
- Writes `org.cax.agorpa.json` (Chrome's native-messaging manifest, as UTF-8 without a byte order mark, converted with `WideCharToMultiByte` and written as bytes, so a folder or user name such as "Zoe" with a diaeresis works) with the real path to `agorpa-chrome-host.exe`. Only AGORPA's own extension IDs may start the host (the development ID, plus the store ID when `chrome-helper/store.id` exists).
- Registry, all under `HKCU`:
  - `Software\Google\Chrome\NativeMessagingHosts\org.cax.agorpa`, and the `Chromium` and `Microsoft\Edge` equivalents: default value = the manifest path.
  - `Software\Microsoft\Windows\CurrentVersion\Run`, value `AGORPA` = the tray program (it starts the service hidden). Written when the box "Start AGORPA when I sign in" on the components page is ticked (ticked by default, decided 2026-12-23; silent installs keep it ticked), and skipped while no tray program is in the build. `/NOAUTOSTART` unticks it.
  - `Software\Microsoft\Windows\CurrentVersion\Uninstall\AGORPA`: the Add/Remove Programs entry.
  - With a store ID: `Software\Google\Chrome\Extensions\<id>` value `update_url` (the Chrome offer, see below).
- A Start menu shortcut "AGORPA" for the window.

## Quitting a running copy (install over it, and uninstall)

This happens at the start of the real work (the install or uninstall section), after the user has confirmed, never when the installer or uninstaller is merely opened. Cancelling therefore never stops AGORPA.

1. Programs that other applications keep alive, `agorpa-chrome-host.exe` (Chrome, while the extension is connected) and `agorpa-mcp.exe` (an AI client): never asked to quit, never killed. If either is running (3 seconds of grace), nothing is changed: a message says "Close Chrome / your AI assistant, then try again", or in silent mode the exit code is 3 and the reason is in `%TEMP%\agorpa-setup.log`.
2. Then `WM_CLOSE` is posted to the tray's window (class `AgorpaTrayWindow`, normal or message-only), and the installer waits up to 10 seconds for `agorpad.exe`, `agorpa-tray.exe` and `agorpa-window.exe` to be gone. Nothing is ever killed. If one stays: same refusal, exit code 3.

"Running" is two checks combined: `tasklist` by name for the current user only (another user's copy does not block), and a probe that the program in the install folder can be opened for writing (a running `.exe` is locked). If `tasklist` itself fails, that is logged and the lock probe alone decides, so a missing `tasklist` cannot make the check pass blindly for a program that is really running from the install folder.

The refusal is `SetErrorLevel 3` followed by `Quit`, because it runs inside a Section. Not verified by running: that `Quit` in a Section really gives exit code 3 on NSIS 3.08 (the NSIS documentation was not available offline). The CI checks "exit code 3" prove it on the runner; if they fail, that is the first suspect.

Uninstall order: programs and files first (`Delete /REBOOTOK`; a file that is still there afterwards is logged and scheduled for the next restart), then the user's data (if asked), `uninstall.exe` and the empty folder, and the registry entries last (the Add/Remove Programs entry very last). The install folder is only removed if empty, so someone else's files in it survive.

## Switches

| Switch | Effect |
| --- | --- |
| `/S` | Silent. Starts nothing. |
| `/D=<folder>` | Install there (must be the last switch, no quotes). |
| `/NOAUTOSTART` | Unticks the sign-in box: no `Run` value. |
| `/DELETEDATA` | Uninstaller only: also delete `%APPDATA%\agorpa` and `%LOCALAPPDATA%\agorpa`. Without it a normal uninstall asks (Yes/No, default No; this is a question, not a tick box) and silent mode keeps the data. |

A silent uninstaller started plainly returns at once (Windows copies it to a temp folder first). To wait for it, run `uninstall.exe /S _?=<folder>`; it then leaves `uninstall.exe` and the empty folder behind for you to delete.

## The Chrome offer (not verified)

With a store ID the installer writes the HKCU `Extensions\<id>` key so that Chrome offers the extension at its next start (one Enable click). Whether Chrome honours that key per user is not verified; the documented key is the HKLM one, which needs administrator rights and is not used. See [chrome-auto-setup.md](chrome-auto-setup.md). Until the store listing exists there is no ID and none of this runs.

## Build and CI

- `packaging\windows\build-installer.ps1 -BinDir target\release [-RequireTray] [-ThirdParty <file>]` writes `target\windows\agorpa-setup-<version>.exe`. NSIS 3.08 is needed (`choco install nsis --version=3.08`). `-RequireTray` fails the build if `agorpa-tray.exe` is missing; the CI workflow passes it automatically once `crates/agorpa-tray` exists.
- `.github/workflows/windows-installer.yml` (runner `windows-2022`) builds, then runs `packaging\windows\test-installer.ps1`: refuses (exit code 3, kills nothing) while a throwaway `agorpad.exe`, `agorpa-chrome-host.exe` or `agorpa-mcp.exe` runs, for install, upgrade and uninstall; silent install, every file, manifest, registry value and shortcut, upgrade over the install, silent uninstall (everything gone, user data kept), `/NOAUTOSTART`, `/DELETEDATA`; the normal self-deleting uninstaller (waits up to 30 s for the folder and registry entry to disappear); `/D=` at an existing non-empty folder (the unrelated files survive); a folder named with a space, an e with a diaeresis, Japanese characters and an emoji (the manifest is read as strict UTF-8, parsed, and its `path` must exist). It also prints Defender's scan result of the installer as information only.

## Not verified

- A real Chrome using the manifest and the HKCU extension offer.
- SmartScreen: the installer is unsigned, so Windows will probably show "Windows protected your PC" on a downloaded copy.
- Nothing in the installer has run yet on Windows: the NSIS code compiles on Linux (makensis 3.08, dummy programs) and the CI test is the first real run. The newest, least certain parts: the `System::Call` UTF-8 manifest write, `Quit` giving exit code 3 from a Section, and the lock probe.
- The `/REBOOTOK` path (a locked file at uninstall, scheduled for the next restart) is not tested; the name and lock checks refuse before that point.
- A lock by something other than our own programs (for example a virus scanner holding a file while it scans it) can make the lock probe refuse an upgrade for a moment; the message then names the program and asking again fixes it.
- The installer has no icon of its own (no `.ico` in the repo yet).

## Steps on your Windows PC

1. Download `agorpa-setup-<version>.exe` from the draft release (see [release-howto.md](release/release-howto.md)).
2. Double-click `agorpa-setup-<version>.exe`. If SmartScreen appears, click "More info", then "Run anyway" (expected for an unsigned file). Note exactly what you saw.
3. Click through (the default folder is fine), tick "Start AGORPA now" and finish. You should see the AGORPA icon near the clock and "AGORPA" in the Start menu.
4. Open Chrome: `chrome://extensions` should not need anything for the host; load the extension from `...\Programs\AGORPA\chrome-helper` (developer mode, "Load unpacked") if it is not offered.
5. Uninstall: Settings, Apps, "AGORPA by CAX", Uninstall (or run `uninstall.exe` in the install folder). It asks whether to delete your data; answer No to keep it. The icon should disappear and the folder should be gone.
