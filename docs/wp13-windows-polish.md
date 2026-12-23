# WP13: Windows polish (icon, identity, first run, installer look)

Status 2026-12-23: written on branch `v1-winpolish`. Nothing here has run on Windows yet;
the proof is the new workflow `.github/workflows/windows-polish.yml` (see "What the Windows runner must show").

## What was done

**Icon file.** `brand/make-ico.py` (standard library only, deterministic) packs the seven PNGs
`brand/agorpa/agorpa-icon-{16,24,32,48,64,128,256}.png` into `brand/agorpa/agorpa.ico`
(PNG-compressed ICO). Run it again after changing a PNG and commit the result. The tray still
decodes `agorpa-icon-32.png` for its notification-area icon (unchanged).

**Exe identity.** Every program (`agorpad`, `agorpa-window`, `agorpa-tray`, `agorpa-chrome-host`,
`agorpa-mcp`) has a `build.rs` that includes `brand/winres.rs`. On a Windows computer building for
Windows it embeds the icon and a VERSIONINFO resource: CompanyName "CAX", ProductName
"AGORPA by CAX", a plain-words FileDescription per program, FileVersion and ProductVersion
from the crate version, LegalCopyright "Copyright 2026 CAX", OriginalFilename. Explorer,
Task Manager, SmartScreen and Defender read these. The tool is the `winresource` crate (MIT,
one tiny dependency `version_check`, already allowed by `deny.toml`; default features off, so no
`toml`). It is a build dependency for Windows hosts only (`[target.'cfg(windows)'.build-dependencies]`),
so Linux builds do not compile it. When the build computer is not Windows (for example
`cargo check --target x86_64-pc-windows-msvc` from Linux) the step is skipped without error.
On Windows a failure stops the build on purpose (needs `rc.exe`, which the Windows SDK that
the MSVC linker already needs provides).

**Window.** The Slint window already had its title ("AGORPA by CAX") and icon
(`agorpa-icon-64.png`), and it follows the system light/dark setting on Windows through
Slint's `Palette.color-scheme` (same code as Linux). Added: the first run now picks its steps
by system (`firstrun::steps(windows)`, a parameter so Linux tests cover both):

| Step | Linux | Windows |
|---|---|---|
| Welcome | yes | yes |
| GNOME helper (log out and back in) | yes | no (the tray program is the helper and is installed with AGORPA) |
| Chrome helper | store page (when a listing exists) | store page when a listing exists, else opens the installed `chrome-helper` folder with the "Load unpacked" instructions |
| Start with login | systemd user unit | the tray program's `Run` entry (`reg.exe`, the same value the installer writes) |
| Done | yes | yes |

Also made Windows-correct in `firstrun.rs`: the first-run marker (`%LOCALAPPDATA%\agorpa\window-first-run`,
before it needed `$HOME` so the first run never showed), "Start AGORPA" (starts `agorpa-tray.exe`,
which starts the service and is single-instance) and "open a web page" (`explorer.exe`).
The Slint screen switches on `step-kind` and shows "Step N of `step-total`".

**Installer.** `agorpa.nsi` uses the icon for the installer and uninstaller (`MUI_ICON`/`MUI_UNICON`,
only if the `.ico` exists), `DisplayIcon` points at the installed exe, adds a `LegalCopyright`
version key, and shows a "License Agreement" page only when `/DEULA=<file>` is passed.
`build-installer.ps1` passes it when `docs/legal/eula.txt` exists. NSIS skips the page in
silent mode, so CI installs are unaffected. The text file should be saved as UTF-8 with a BOM
or UTF-16 (the installer is Unicode; plain UTF-8 without BOM is read as ANSI).

## Decisions and gaps

- **Taskbar identity (AppUserModelID `org.cax.agorpa`): not set.** Stock NSIS (3.08 here, 3.10 on the
  runner) has no plug-in to put an AppUserModelID on a `.lnk`, and a window ID that the Start-menu
  shortcut does not carry would make the pinned shortcut and the running window two separate
  taskbar buttons. Without either, Windows groups them by program path, which works. To do it
  later: set the ID on the shortcut with `System::Call` COM (`IPropertyStore`, `PKEY_AppUserModel_ID`)
  or a plug-in, and call `SetCurrentProcessExplicitAppUserModelID` in `agorpa-window` in the same change.
- **Real app icons in the window on Windows: not done, gap.** `icons.rs` reads `.desktop` launcher
  files; on Windows there are none, so apps get the plain fallback icon. The service's calls
  (`GetProcesses`, `GetWindowApps`) return the app ID, name and memory only, not the program's
  path (the service knows it: `platform::windows::exe_path`). Reading the icon with
  `ExtractIconExW` needs the path, so it needs a new field or call on the service interface. That
  is interface surface and was deliberately not invented here. If wanted (a product choice, v1.1):
  add an optional `path` to the Windows app rows (same-account check as the other methods), then
  `SHGetFileInfoW` in the window. Until then the generic icon stays.
- **EULA text** is written by someone else; this change only wires the page.
- **Windows first run is not clicked through.** The pure step logic is unit-tested on Linux; the
  Windows-only code (`reg.exe`, `explorer.exe`, tray start) compiles in the Windows check but has not run.

## What the Windows runner must show (workflow `Windows polish`)

1. `cargo build --release --locked` succeeds (so `rc.exe` found the SDK and the `.ico` embedded).
2. For each of the five release programs: CompanyName `CAX`, ProductName `AGORPA by CAX`, a
   FileDescription, FileVersion/ProductVersion starting with the Cargo version, LegalCopyright
   `Copyright 2026 CAX`, OriginalFilename `<program>.exe`, one icon group and seven icon images
   (counted with `EnumResourceNamesW`), and `ExtractAssociatedIcon` returns an icon.
3. `cargo test --locked -p agorpa-window` passes (first-run step logic, render test with the new properties).

If step 2 fails on the icon count, first suspect: `rc.exe` rejecting a PNG-compressed 256 px entry
(then store the 256 entry as BMP in `make-ico.py`).

## Checked on Linux

Both unit tests for the step logic, `cargo clippy -D warnings`, `winck-lock.sh` (Rust compile check
for Windows), and `makensis` compiling the installer in three variants (icon only, icon plus licence
page, neither).
