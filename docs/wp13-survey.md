# WP13 Windows: survey (2026-12-23)

Checked with `cargo check --target x86_64-pc-windows-msvc` from Linux (Rust only; C code such as SQLite cannot be built that way, so the real compile loop is the GitHub Windows runner).

| Crate | Compiles for Windows today | What is missing |
|---|---|---|
| `agorpa-core` | yes | nothing (rules, names logic, pressure maths are portable) |
| `agorpa-mcp` | yes | its link to the service is D-Bus (`bus.rs`); needs the new pipe link |
| `agorpa-chrome-host` | yes (compiles) | talks to the service over D-Bus via zbus; needs the pipe link. Chrome starts it with its own native-messaging registration |
| `agorpad` | **no**: `std::os::unix` / `std::os::linux` in `platform/linux.rs`, `names.rs`, `signals.rs`, `service.rs` | process scan, memory reads, desktop IDs and launchers, the D-Bus service, systemd services (Linux only, skipped on Windows), cgroups |
| `agorpa-window` | not tried (the window itself is portable Slint) | bus client (D-Bus), icon lookup (`.desktop`, icon themes; Windows needs exe icons or none), first-run steps (GNOME helper, Chrome store) |

## Seams to cut

1. **Link between programs.** Everything (service, window, MCP, Chrome host) speaks D-Bus through zbus. Add one small trait with two implementations: D-Bus (Linux, unchanged) and a per-user named pipe with JSON lines (Windows). The method list stays identical, so the same tests run on both.
2. **Platform layer in `agorpad`.** `platform/` becomes `linux/` and `windows/` behind one interface: scan processes (pid, parent, start time, name, private memory), memory snapshot, foreground window, windows per app, polite close (`WM_CLOSE`), sound playing, network activity (Linux uses sockets; Windows can start without it), app identity (Linux desktop ID; Windows: exe path plus App User Model ID).
3. **Helper replacement.** On Linux the GNOME extension reports windows, focus and shows cards. On Windows the service itself reads windows (spike S-windows proved this) and shows cards from a small tray program.
4. **Skipped on Windows (v1):** systemd services (WP17), GNOME-only items, cgroup reads.

## First, smallest steps

1. DONE 2026-12-23: SQLite bundled on every platform (`rusqlite` 0.44, SQLite 3.55.0); the system-SQLite rules are gone.
2. Add `cfg(unix)` / `cfg(windows)` splits until `agorpad` compiles on the Windows runner (new CI job `windows-check`: `cargo check --locked -p agorpad`). Windows functions start as stubs that return nothing, so the build is green and the work is measurable.
3. Pipe link and the first real Windows functions: process scan with private working set (the spike read 0 MB, a bug to fix with `PROCESS_MEMORY_COUNTERS_EX2`/`PrivateWorkingSetSize`), foreground window, polite close.

Each step is its own commit and must be green on the Windows runner before the next.

## Risks

- The pipe link touches every client; it is the biggest single change.
- App identity on Windows is weaker than on Linux (no desktop IDs); rules for Windows apps will key on the exe name.
- Unsigned installers: SmartScreen; the Defender result from a real PC is still needed.
