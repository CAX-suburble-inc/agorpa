# WP13: logout and shutdown are a clean exit

Decision (2026-12-21): "old agorpad exited with status 1 (D-Bus: I/O error: Broken pipe) when the session ended" must not count as a failure.

## Linux

| Program | What happens at logout | Status |
| --- | --- | --- |
| `agorpad --service` | SIGTERM or SIGINT: stops (as before). Session bus lost while running (a failed signal or call with an I/O or "disconnected" error, or a bus that stops answering `GetId`, checked every 2 s in the wait between scans): the same stop. | exit 0, one `agorpad: stopping` line, no error text |
| `agorpa-chrome-host` | Chrome closes its pipe, or the signal stream ends: ends. A broken pipe to Chrome while writing is also a normal end. | exit 0 (was 1 for the broken pipe) |
| `agorpa-mcp` | Ends when the assistant closes its input. A bus that is gone only makes each tool call say so. | exit 0, unchanged |
| `agorpa-window` | Shows "service stopped" and keeps trying to reconnect; it is ended by the session itself. Never a service, so no status is watched. | unchanged |

What the stop leaves: the database is committed after each write. A bus loss noticed while a scan is running is handled when the scan ends; SIGTERM during a scan stops at once and the scan gets 1 s to finish (existing behaviour). Not checked: how the GNOME helper's top bar looks when the service vanishes at logout (the helper is gone with the session anyway).

`packaging/agorpad.service` keeps `Restart=on-failure`: exit 0 is not a failure, so no restart. `STOPPING=1` is sent first, which also ends the watchdog, so `WatchdogSec=30` cannot fire during the stop. A bus that is missing at start stays a failure (status 1, restarted after 2 s) on purpose: at login that is a real fault.

Tests: `crates/agorpad/tests/logout.rs` starts the service on a private `dbus-daemon`, kills that daemon, and requires exit 0 within 10 s (it took 2.0 s) with a "stopping" line and no "D-Bus" error text; the same file requires exit 0 on SIGTERM. Without the change the first test fails (status 1).

## Windows

- `agorpa-tray`: `WM_QUERYENDSESSION` answers TRUE (sign-out is never blocked). `WM_ENDSESSION` with TRUE: an open card is answered "postponed" (nothing is closed), the `Quit` method is sent to the service and waited for at most 2 s, the icon and hotkey go, exit 0. `WM_ENDSESSION` with FALSE (sign-out cancelled) changes nothing.
- `agorpad.exe`: stops on Ctrl+C, console close, log-off and shutdown, removes its socket, exits 0. Windows may end a program without a console before any of these arrive; the service then simply disappears and the next start clears the stale socket (the lock file and the connect check in `bind_socket`).
- `agorpa-chrome-host`: exits 0 when Chrome's pipe closes; the link ending ends it too (as before).

## What the CI run proves, and what it cannot

`.github/workflows/windows-lifecycle.yml` on `windows-2022`:

1. The tray's session-end messages, sent by hand with `SendMessage`: query answers TRUE, a cancel leaves the window and card alone, an end exits with status 0.
2. The real service and the real tray: `WM_CLOSE` on the tray makes it send `Quit`; the service exits with code 0, logs "stopping", and removes its socket file; the tray ends. Then a second start works, and a service killed with `Kill()` leaves a stale socket that the next start clears and serves.

It cannot show a true sign-out. A runner has no user session to end, so Windows itself never sends `WM_ENDSESSION` or `CTRL_LOGOFF_EVENT`, and `GenerateConsoleCtrlEvent` cannot send the log-off event. The logoff and shutdown signal handlers in the service and the message handlers in the tray are therefore checked only by compiling and by the hand-sent messages. They need one real sign-out on a Windows PC with the installed app; that check is on the release checklist.
