# WP13 Windows acting: closing apps, with the same guards as Linux

Status: written 2026-12-23 on branch `v1-winclose`. Nothing here has run on Windows yet.
It is proven, or not, by `.github/workflows/windows-acting.yml` on the `windows-2022`
runner; the coordinator reads that result and fills in "Result" at the bottom.

## What was built

- **Windows allow list** (`CLOSABLE_WINDOWS_APPS` in `crates/agorpa-core/src/rules.rs`):
  one entry, `obsidian.exe` (app ID `obsidian.exe.desktop`), the twin of Linux's notes
  app. Matched exactly (nothing may follow `.desktop`). `explorer.exe`, browsers,
  terminals and shells stay in `app_protected`. Linux IDs are checked against the Linux
  list, `*.exe.desktop` IDs against the Windows list only.
  **Rule:** the entry stays only while the `obsidian` job of the workflow passes. If that
  job cannot be made reliable, set `CLOSABLE_WINDOWS_APPS` to `[]` (one line; the test
  `only_the_listed_windows_program_is_closable` then needs its first assertion removed)
  and Windows v1 ships watch-only for apps, with tab sleeping still working.
- **The Windows platform pieces acting needs**, which were stubs before (without them no
  app was ever a candidate): `processes()` (parent, start, private working set, CPU,
  disk), `members()` (an app's window processes and its children; a child counts only
  if it started after its parent, because Windows reuses process numbers), `audio()`
  (WASAPI sessions of the default speaker and microphone: a stream that is active
  counts as playing; if Windows cannot be asked the answer is `None`, which the trial
  reads as "everything is playing"), and the `Namer` (below).
- **Close-time start-time check.** `WindowsHelper::tick` records, for every listed
  window, the process and its start time. `WindowsHelper::close` now refuses with
  `refused-changed` unless the pid is the one acting asked about AND the process's start
  time right now equals the one recorded when the window was listed. A window whose
  start time could not be read when listed is refused too. `Command::Close` did not need
  to change (so Linux is untouched): acting already rechecks pid + start time against the
  same list when the card is answered; this adds the second check at the moment of the
  close.
- **Friendly names.** The `Namer` reads `FileDescription`, else `ProductName`, from the
  program's version resource (`GetFileVersionInfoW`/`VerQueryValueW`), else tidies the
  file name ("my-app.exe" becomes "My App"). Cached per program path; paths and titles
  are never logged. `launcher_name` (card text, reports) uses the same cache.
- **Stand-in app** `crates/agorpad/examples/standin.rs` (an example: never part of any
  package or installer). Modes: `close`, `save` (answers WM_CLOSE with an owned "Save
  changes?" dialog and a disabled window), `save-open` (dialog already up), `tray`
  (hides on WM_CLOSE, keeps running), `busy` (never reads messages), plus `front`.

## Guards: Linux against Windows

| Guard | Linux | Windows | Proof on Windows |
|---|---|---|---|
| Unsaved work / unanswered close | helper leaves a window that is still open after 10 s | `WindowsHelper` waits 10 s (`CLOSE_WAIT`) and reports `still-open`; a Save/Save As dialog disables the owner, and `disabled()` makes the close refuse before asking; the program is never killed | `a_window_with_a_save_dialog_open_is_refused`, `a_program_that_answers_with_a_save_dialog_is_left_open_and_alive`, and the real Obsidian test (text typed just before the close is on disk afterwards). Gap: AGORPA cannot see unsaved text; it relies on the program's own save prompt and on the allow list only holding an app that autosaves |
| Reused process ID | start time rechecked at the answer and in the helper | start time rechecked at the answer (`helper.target`) and again at the close (new) | unit test `a_process_that_started_again_under_the_same_number_is_refused`; real-runner check in `a_quiet_window_is_closed_politely_after_every_guard...` (pid changed, start time changed) |
| Caller check | only the owner of `org.gnome.Shell` may speak as the helper; every method same-user | the close runs inside the service; only the tray may speak as helper (`check_helper`), every method checks the caller's SID | `docs/wp13-security.md`, `windows-security.yml` |
| Brakes (3 failures, stops, pause an hour) | `acting.rs` | the same code (portable) | unit tests in `acting.rs`; `still-open` from Windows feeds them the same way |
| Recent use (60 s) | helper | `RECENT`; a new window counts as just used for 60 s | `the_front_window_and_a_recent_one_are_never_closed` (unit), `a_quiet_window...` (runner, `refused-recent`) |
| In front | helper | `foreground()`; a dialog counts as its owner; `disabled()` | `the_window_in_front_is_refused` (runner) |
| Never list | rules in the store | same code; `explorer.exe`, browsers, terminals, shells are `app_protected` | `windows_browsers_and_shell_are_protected`, `only_the_listed_windows_program_is_closable` |
| Do Not Disturb as full screen | GNOME `show-banners` | tray: `SHQueryUserNotificationState` (full screen, game, presentation, Focus Assist) answers `busy` and holds the card | `agorpa-tray --selftest` (`windows-tray.yml`) |
| "Not now" for 2 h | `acting.rs` | the same code | unit tests in `acting.rs` |
| CPU budget | measured on Linux | **not measured on Windows**; per-tick work is a process snapshot, a window list and a WASAPI query | gap: measure on a real PC after release candidate |
| Stop hotkey | Super+Shift+Backspace | tray: Ctrl+Alt+Shift+S | `agorpa-tray --selftest` |
| Playing or recording sound | `pactl` | WASAPI sessions (new) | `audio_sessions_can_be_asked` (runner). Gap: a runner has no sound device, so "a playing app is skipped" is not proven on Windows |
| Network traffic | `ss` bytes per app | **off**: `sockets()` answers `Some(empty map)`, meaning "no traffic known", so every app counts as sending 0 bytes and `Skip::Network` never fires. (`None` is NOT used: the trial reads `None` as "could not ask" and then picks nothing at all, which made every Windows decision inert until 2026-12-23.) | unit test `with_no_traffic_known_an_idle_allow_listed_windows_app_is_picked` (also shows `None` picks nothing). With no network guard, Obsidian is acceptable on the allow list only because it is a local notes app (it does not sync unless the user pays for Sync). Revisit before adding any app that syncs or downloads |
| Hidden in the tray | not an issue for the two Linux apps | window leaves the list but still exists: `still-open`, counts as a failure for the brakes | `a_program_that_hides_in_the_tray_is_still_open_and_never_killed` |
| Hung program | 10 s then `still-open` | asked once; no second request while waiting | `a_hung_program_is_asked_once_and_left_alive` |
| Never killed | no kill code | no kill code; tests assert the program is alive after every refusal and unanswered close (`s.alive()`) | all stand-in tests |

## The whole decision chain on Windows, and every gate's value

From the scan to the card (`trial.rs` `Watcher::step`, `Trial::decide/items`, `rules::skip/choose`, then `acting.rs`):

1. `now.windows` (from `WindowsHelper::tick`, every couple of seconds, via the helper) must be non-empty: **yes** while any ordinary window is listed.
2. Pressure: `report.reading.under_pressure`; Windows has no PSI (`None`), so only the used-memory percentages decide (`pressure.rs`). **Works**; a calm PC simply acts on nothing.
3. `processes()`: **real** (private working set, CPU, disk); needs two samples (`counters.len() >= 2`): **yes** after two scans.
4. `members()`: **real** (window processes plus children started after their parent). `anon` is `None` (no tuck figure; Tuck is out of v1).
5. `audio()`: `Some(set of playing pids)`. `None` (could not ask, now also any failure except "no device") means everything is playing, so nothing is picked; an empty set means nothing plays. A runner has no sound device, so the "no device" answer is `Some(empty)`.
6. `sockets()`: **`Some(empty)`** (see the table). Before the fix this was `None`: the trial cleared its samples and `decide()` and `candidates()` returned nothing while `sockets.len() < 2`, so on Windows nothing was ever picked (acting, Rest, Focus, automatic tab sleep). On Windows the figure is also fetched when memory is calm (it costs nothing), so the "Could be freed" list and "Make room now" see a second sample. (On Linux it is still only fetched under pressure; that is the existing behaviour.)
7. Per item (`skip`): idle at least the idle limit, no audio, CPU, network (always 0), disk, running shell child (a shell is a process named like `cmd.exe`/`powershell.exe` with a child of its own), size. All real on Windows except the network.
8. `protected` (for acting): `app_protected` (browsers, shell, terminals), the user's Never list, then `app_closable` (Windows list: `obsidian.exe` only), "asked lately", and exactly one window (`now.windows` counts one entry per window).
9. `choose` with the brakes; then `acting.rs` asks (card via the tray, which holds it during full screen / Focus Assist), then the close goes to `WindowsHelper::close`.
10. `WindowsHelper::close` guards, in order: window still listed (`gone`); **the app is allow-listed again (`Os::closable`, new) and the program's version resource says `Obsidian` (`Os::identity_ok`, new; unreadable means no) or `refused-changed`**; same pid and same start time as when listed; not in front, no dialog open (`refused-focused`); not used within a minute (`refused-recent`); then `WM_CLOSE`, ten seconds, `closed` or `still-open`. Never a kill.

Tab sleep needs no Windows-specific piece beyond 1-6 above.

## What the real-Obsidian job does

Installs Obsidian (Chocolatey first, the official installer from GitHub releases as the
fallback; the job prints which one worked), writes a throwaway vault with `note.md` open
and a throwaway `--user-data-dir`, starts it, types a marker into the editor with real
key presses (and fails loudly if the marker never reaches `note.md`: then the test
proves nothing), checks the refusals (in front, reused id), then starts the stand-in,
brings Obsidian to the front, types a second marker, switches to the stand-in at once and
closes through the real `WindowsHelper`, all within well under Obsidian's roughly 2 second
autosave delay. **The test fails (never passes) unless the second marker was provably not on
disk when the close was posted**; the sequence is retried up to 10 times with a fresh marker (most attempts find it already saved),
and then the test fails loudly. After the close it requires `closed`, the program exits by
itself, and both markers are in `note.md`. If the runner is too slow for this to hold, the
coordinator drops Obsidian from the Windows allow list (see Rule above). Not proven: that
Obsidian never loses text under other conditions; the Linux test has the same limit
(the Linux real-session close tests).

## Open points

- Whether `choco install obsidian` works on the runner, whether `obsidian.json` +
  `workspace.json` make the vault open with the note in the editor, and whether
  `SendInput` reaches Obsidian's editor on a runner are unknown until the job runs.
- The Windows CPU figure has not been measured.
- Result (2026-12-24, `windows-2022` runner, Obsidian 1.16.2): the `obsidian` job passed.
  Refused while in front and with a changed process identity; a marker not yet on disk when
  the close was posted was on disk after Obsidian closed itself. `obsidian.exe` stays on the
  allow list. Not tested on a real PC.
