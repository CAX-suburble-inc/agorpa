# AGORPA by CAX — TRD v0.1

Dec 12, 2026

AGORPA is a small Rust background service plus three thin helpers: a Slint window, a GNOME Shell extension and a Chrome extension. The service makes every decision; the helpers only see and show. Everything runs on the user's computer, with no network use.

## Architecture

&#91;embedded content: AGORPA architecture · 5 parts\]

The helpers report what they see and carry out one command at a time; only `agorpad` decides. Swapping the GNOME helper and the Linux layer for Windows equivalents is the whole Windows port.

## Components

Five parts, one repo. Rust everywhere except the two helpers that must be written in their host's language.

| Part | Job | Built with |
| --- | --- | --- |
| `agorpad` service | Watches memory, works out what is idle, names processes, applies rules, takes actions, keeps the log. The only part that decides anything. | Rust; zbus (D-Bus); rusqlite; procfs; runs as a systemd user service |
| AGORPA window | Dashboard, Rules, Activity, Settings, first run, focus picker. Reads and sends commands only. | Rust + Slint |
| GNOME helper | Top-bar icon and menu; the pop-up cards; reports the focused window and its process ID; closes a window politely (like clicking its X). | GNOME Shell extension, JavaScript (GJS) |
| Chrome helper | Reports tabs (id, site domain, active, playing audio, last used); puts tabs to sleep. It never wakes one. | Chrome extension, Manifest V3, JavaScript |
| `agorpa-chrome-host` | Bridges the Chrome helper to `agorpad`. Chrome starts it; it only passes messages. | Small Rust binary (Chrome native messaging over stdin/stdout) |

Inside `agorpad`, the work is split into modules with one job each: `watch` (memory pressure, processes), `focus` (what's in front, what's idle), `names` (plain process names), `rules` (the ask / notify / never ladder), `act` (close, sleep, pause, lower priority), `store` (database) and `platform` (everything Linux- or Windows-specific, so the rest is shared).

## Key flows

**Naming a process.** The first source that answers wins: the user's own name; the app's launcher name (app scope; scopes linked parent to child are one app); a short override list; the user service's description (never a temporary unit's, and not catch-all units); for interpreters and shells, the script or project name, then who started it; `gjs-console` by its app ID argument; the package description; a shipped rule list; who started it; else "Unknown: program". Packages come from an index built once from the `dpkg` lists and rebuilt when they change, with no commands run. No command line is kept.

**The closing moment.** Every action passes the same five checks; any failed check means "do nothing".

1. **Pressure.** `watch` reads the kernel's memory pressure figure (PSI, `/proc/pressure/memory`) and available memory every 6 seconds when calm, every 5 seconds under steady pressure, or every 2 seconds while memory is filling (predicted full within 5 minutes). Below the user's level (default 85% used) nothing else runs.
2. **Candidates.** `focus` lists apps and tabs not in front for at least the idle time (default 15 min for apps, 60 min for tabs), not playing audio, under 2% CPU and no network burst in the last minute, and not on the Never list. Terminals running a command count as busy.
3. **Rule.** `rules` looks up each candidate (by app ID or site domain) and picks the largest one. New item: Ask first. Learned: Notify, then close.
4. **Recheck.** Just before acting, `act` confirms the process is the same one (process ID plus its start time, so a reused ID never matches) and still idle.
5. **Act politely.** Apps: the GNOME helper closes the window the way a click on X does; if the app shows a save dialog or stays open for 10 s, AGORPA leaves it and logs "didn't close". Tabs: the Chrome helper calls Chrome's own tab sleep (`chrome.tabs.discard`). A sleeping tab gets a new tab ID (S3): the Chrome helper follows tabs.onReplaced and never stores tab IDs; rules stay keyed on site domain. No force-kill exists anywhere in the code. Close by window ID, rechecked against process ID and start time just before acting; app rules stay keyed on app ID. A close request returning true only means 'asked': AGORPA confirms success only when the window is gone (S1).

**Tuck away (out of v1; a v1.1 idea, decided 2026-12-20).** Nothing below ships in v0.1. A second, gentler action: ask the kernel to move an idle app's memory out of RAM (cgroup `memory.reclaim` on that app's own scope only), without freezing or closing it. Needs kernel 5.19 or later; AGORPA checks, and on an older kernel does nothing. If it comes back, it is behind a setting and needs a lag check on a real app first. S6 showed, on an idle test app, 165 MB → 9 MB while frozen and 160 MB → 10 MB without freezing.

**Focus mode.**

1. The user picks an app or command. The task = the picked process and its child tree, plus processes that started in the same systemd scope after the task began (catches double-forked helpers; excludes the shell and earlier jobs). Apps split across several scopes are merged by app ID. Tasks started with systemd-run can't be followed and the preview says so. The preview lists the task's processes by plain name; unticking never marks anything for closing (S5).
2. `agorpad` builds the preview list (rested tabs and apps, with MB each) and sends it to the window. Nothing happens until Start.
3. On Start: listed tabs sleep, listed apps close politely, and other apps' CPU priority is lowered (`nice`, allowed for your own processes without admin rights). Pop-ups are held back.
4. On end (the picked process and its child tree have exited, the timer ends, or End focus): priorities go back, slept tabs stay asleep until the user clicks them, and one summary card shows.
5. Pause (cgroup freezer) is not in v1: GNOME shows 'not responding' on a frozen window and offers Force Quit, which risks lost work (S6). If pause returns later it must thaw instantly when the user focuses or clicks the app, and that must be tested first.

## Behaviour algorithms

Six small, explainable algorithms, not a black box: every action AGORPA takes can be explained in one sentence in the log.

1. **Pressure with hysteresis.** Start acting at 85% used or memory pressure (PSI "some", 10 s average) above 10%; stop once back under 75%. The gap stops AGORPA flicking on and off. A simple trend line on available memory estimates "time until full"; under 60 seconds counts as pressure even below 85%, so AGORPA acts before the freeze, not during it. "Used" is total minus available (not the "used" column of `free`). The trend is a straight-line fit over the last 60 s and needs at least 10 s of samples. Stopping needs under 75%, PSI under 5% and no under-60 s prediction; without PSI the other figures decide.
2. **Recency and frequency score ("frecency") per app and tab.** Each focus adds points that fade with a half-life of about 30 minutes. Something used often stays warm even if it isn't in front right now; something opened once an hour ago goes cold. Audio, CPU above 2%, network or disk activity, and unsaved-work signs set the score to "busy".
3. **Real memory, not reported memory.** Rank by what closing would actually free (unique memory from `/proc/<pid>/smaps_rollup`), not the bigger number task managers show, which counts memory shared with other apps. Report RAM and swap freed separately; prefer resting items whose memory is actually in RAM (S3 showed a discard can free mostly swap). For apps with their own scope, read the cgroup's memory.current (about 0.3 ms); for tasks inside a shared scope, sum each process's PSS (fair share), because unique memory undercounts processes that share memory (S5).
4. **Cheapest first, smallest set.** Score each candidate as memory freed × coldness ÷ cost to bring back. Tabs cost least (one reload), then apps with no open documents. Pick the fewest items that get back under 75%, instead of everything idle.
5. **Learning ladder with confidence.** Per app or site, count yeses and stops. Move to "Notify, then close" after 2 yeses and no stop in the last 7 days. Any Stop, or reopening within 10 minutes (a regret), moves it back to Ask. Old answers fade after 30 days, so habits can change.
6. **Safety brakes.** At most 3 actions per 10 minutes and one per item per hour. If 3 actions in a row fail or are stopped, automatic closing pauses for an hour and says so. After each action AGORPA measures what was really freed and corrects its estimate for that app next time.

**As built for the WP7 trial** (`agorpa-core/src/rules.rs`). Numbers the algorithms above don't give: a network burst is over 100 KB a minute and busy disk over 1 MB a minute; nothing under 20 MB of RAM is picked; "coldness" is 1 ÷ (1 + score), and the cost to bring back is 1 for a tab and 3 for an app. Only RAM ranks an item, since freed swap gives no RAM back. Browsers are never picked whole. The never-sleep list starts with mail, document and chat sites; a domain covers what is under it, and `agorpad --never add|remove <domain>` changes it. The user's entries are stored as site rules (domain only).

All numbers above are starting values, tuned during testing.

## Running as one background service

One service is the right shape: one place that decides means no two parts can disagree about what to close. It brings five risks, each with a fix.

| Risk | Why it matters | Fix |
| --- | --- | --- |
| It crashes | Nothing protects memory | Fails safe: a dead `agorpad` closes nothing. systemd restarts it within 5 s; a watchdog restarts it if it hangs. The top-bar menu says "AGORPA is starting", and "AGORPA is off" if the service has not come back after 8 s; helpers do nothing meanwhile. |
| It gets starved during the very pressure it watches | Swapped out or slow exactly when needed | Tiny and steady memory (under 25 MB, allocated up front); wakes on the kernel's pressure events instead of busy polling; its own few MB locked in RAM where the system allows. To be measured in S4-style testing on the 4 GB laptop. |
| One slow part blocks everything | A stuck helper call freezes all decisions | Async design (Tokio): every helper call has a 2 s timeout; scanning, rules and actions run as separate tasks. |
| It fights the system's own out-of-memory killer | Ubuntu's systemd-oomd kills whole app groups under heavy pressure | AGORPA acts earlier and gentler (85% and rising pressure), well before systemd-oomd's limits, and never overrides it. |
| Updates break helpers | A new service with an old extension | Versioned interface (`org.cax.Agorpa1`): helpers say which version they speak; old ones keep working or are told to update. |

Splitting into several services would add more of these problems (who decides?), not fewer.

**As built in WP4.** `agorpad --service` runs on single-threaded Tokio; a scan runs off that thread, so a slow read of `/proc` can't block D-Bus. It scans every 6 s when calm, every 5 s under pressure while memory is steady, and every 2 s only while memory is filling (WP8 tuning; before that, every 2 s under any pressure). systemd is pinged only while a scan finished in the last 30 s, with a 30 s watchdog: a hung loop restarts in about 30 s, a hung read in about 60 s (measured 30.1 s and 55.9 s). The target for a hung read is at most 60 s: the watchdog stays at 30 s, because a shorter one would restart the service falsely when the laptop is swapping hard. D-Bus `org.cax.Agorpa1` at `/org/cax/Agorpa1` is read only: `GetStatus`, `GetProcesses` (plain name, process count, RAM MB, swap MB), `StatusChanged` when pressure flips and `ProcessesChanged` (at most once a scan, when a name, a count or 10 MB changes). Every method checks that the caller is the same user. The user unit (`packaging/`) sets `Nice=5`, low best-effort disk priority, `MemoryHigh=64M` and no core dumps; `agorpad` also keeps its memory out of any crash dump. **Not yet built:** waking on the kernel's pressure events and locking memory in RAM.

**Ending a session (WP13, decided 2026-12-21).** Logging out or shutting down is a clean exit, never a failure. On Linux, losing the session bus while the service was healthy ends it the same orderly way as SIGTERM (stop, flush, exit status 0, one "stopping" line), found within 2 s by a bus check in the wait between scans or at once by a failed signal; `Restart=on-failure` therefore does not restart it into a dying session. A bus that is missing at start is still a failure. On Windows the tray answers `WM_QUERYENDSESSION` with TRUE and, on `WM_ENDSESSION`, answers an open card "postponed", asks the service to `Quit` (at most 2 s), removes its icon and exits 0; the service also stops on Ctrl+C, console close, log-off and shutdown, removes its socket and exits 0; `agorpa-chrome-host` exits 0 when Chrome's pipe closes. Details and what could not be tested: [WP13 lifecycle](wp13-lifecycle.md).

**The desktop helper (WP5).** The GNOME extension (`gnome-helper/`) reports the focused window as GNOME's window number, process ID and desktop file name, and the list of ordinary windows the same way. It never reads a title. `agorpad` accepts these calls only from the owner of `org.gnome.Shell` that is also `/usr/bin/gnome-shell`; this stops ordinary programs, not malware running as the user, which could add its own extension. The extension offers no D-Bus methods: it obeys `CloseWindow`, `ShowNotice` and `ShowAsk` signals only from the owner of `org.cax.Agorpa1`. `agorpad` rechecks the process start time before asking for a close; the extension refuses a window that is focused now or was in the last 60 s, then closes it politely and leaves it if it is still open after 10 s. Nothing decides to close or show a card until WP7 and WP8; test builds can.

**The Chrome helper and host (WP6).** The extension (`chrome-helper/`) sends each tab's ID, host name (without a leading `www.`, and empty for anything that isn't a web page), active, audible, asleep and last-used time: never an address, title or icon. `agorpa-chrome-host` copies only those fields to `agorpad` over D-Bus. `agorpad` accepts them only from the `agorpa-chrome-host` installed beside it (ordinary programs are refused, malware running as the user is not), keeps the list in memory only and drops it when the host leaves the bus. The one command is the `SleepTab(id, domain)` signal, which the host takes only from the owner of `org.cax.Agorpa1`. The extension refuses to sleep a tab that is active, audible, asleep, marked not to be discarded, used in the last 60 s, or no longer on that domain. **AGORPA never wakes a tab.** A slept tab stays asleep until the user clicks it, focus mode's end included; no build has a command that reloads one (WP6 measured that a background reload loses typed text which a click keeps). Chrome's last-used time is when a tab became active, so `agorpad` itself counts a tab that was just left as used (the extension's own check has only Chrome's time). `SleepTab` is sent by nothing until WP7 and WP8; test builds can.

**Decided for WP8: tabs and typed text.** Sleeping a tab can still lose unsent text: in headless Chrome 159 a slept tab that was then clicked kept a filled form field and a textarea, but lost a field with `autocomplete=off`, `contenteditable` text and a draft held by the page's script. So WP8 ships both of these: a default never-sleep list for mail, documents and chat, which the user can edit, and a longer idle time for tabs, about 60 min. Reading what is typed in a page is out of v1: it needs access to every site.

**The window (WP9).** `agorpa-window` is a separate Slint program that exits when closed. It polls `agorpad` every 3 s over D-Bus and sends the user's choices back; it decides nothing. Besides `GetStatus` and `GetProcesses`, `agorpad` answers `GetRules`, `SetRule` (never, ask or notify), `ResetRules`, `GetActivity`, `ClearActivity`, `GetSettings`, `SetSetting` and `GetHelpers`. Every one starts with the same-user check, and `tests/other-user/run.sh` proves each refuses another user. All values are checked in `manage.rs` (settings must be in range, sites and apps must pass the database's own shape checks), which the command line shares, so the window and the terminal cannot disagree. Four settings are live: idle minutes for apps (default 15) and tabs (60), the closing notice (10, 15 or 30 s) and the memory level at which AGORPA starts looking (60 to 95%, default 85, pressure ends ten points lower). The engine reads them every 30 s with the names, so a change lands within half a minute. There is no Undo in Activity in v1: a closed app cannot be reopened reliably and a slept tab wakes when clicked. Text is set in Inter (SIL OFL 1.1, bundled in `crates/agorpa-window/fonts/`). The software renderer is used, so no GPU libraries are loaded. `tests/render.rs` draws every tab at 100% and 200% scaling into memory, with no window on the desktop.

**Cards.** On the primary monitor, under the top bar. While the primary screen, or the screen of the window in use, is fullscreen, none is shown: an ask card waits and a closing notice is postponed. A notice already showing when that starts is removed and reported as postponed, so nothing closes; a later attempt is a new notice with its full countdown. The Stop shortcut (default Super+Shift+Backspace) stops a notice; on an ask card it moves the keyboard to the card (Tab and arrows move, Enter chooses, Escape returns).

**Open for WP11.** GNOME Shell's update check sends the IDs of installed extensions, AGORPA's included, to extensions.gnome.org. Decide between listing the extension there and shipping it in the `.deb`, and choose its final ID before release (not `@cax.local`).

**Decided for WP8** (approved 2026-12-14; build starts after the WP7 trial).

- Only apps on a tested allow list are closed, never terminals or browsers, and only an app with a single window. The list is `CLOSABLE_APPS` in `rules.rs`. It starts with the two apps the trial picked and the user marked right every time (a file manager and a notes app); each needs its closing test with unsaved work before acting is switched on. The chat app the trial also picked (Telegram) was left out of v1 on 2026-12-21: closing it may only hide it in the tray, which frees almost nothing, and that could not be tested without a login. For v1.1: if a close frees under 20 MB (the app hid instead of quitting), remember that for the app for good, not just for the day; that could bring it back safely. Anything else, including the most-used app, is added only after its own test.
- **Windows (WP13):** the allow list is `CLOSABLE_WINDOWS_APPS` (one entry, `obsidian.exe`, kept only while its real-app CI job passes). The same guards apply, with the close-time start-time check done inside the service; the guard table and the known gaps (no network guard, no measured CPU figure) are in [WP13 Windows acting](wp13-windows-acting.md).
- GNOME Do Not Disturb counts like fullscreen: no cards, closes postponed. While either holds something back under pressure, the top-bar icon and menu say "Memory full, waiting".
- "Not now" stops asking about that item for 2 hours (tunable). It is neither a yes nor a Stop on the ladder.
- Acting is off until turned on (`agorpad --act on`), and the top-bar menu can turn it off.
- An app that didn't close, or freed almost nothing, is not offered again that day.
- A WP8 build never opens the real database while the trial copy uses it: an older build sets a newer database aside.
- CPU under 0.5% under pressure too, not only when idle. The tuning is planned for after the trial.
- The service log says what started each pressure period: percentage used, PSI or time-until-full (all that applied).

**WP8 step 2: the action steps** (built 2026-12-20, in `acting.rs`). One app at a time:

- While acting is on, the trial's picks are narrowed before `choose` runs: only an app on the allow list with a single window, not asked about lately; tabs follow the same rules (see step 4 below). Watch-only records stop while acting is on, so the trial and the real brakes do not count each other.
- A card goes to the helper: Ask for something new, a 15 s notice for what the ladder says to notify. "Close it" or a notice that ran out leads on, and only then is the process ID plus start time, the window count, the focus and the brakes checked again. A change at that point closes nothing and is written down as refused.
- The helper closes politely and reports. A window still open, or no report in 30 s, is a failure for the brakes (3 in a row, or Stops, pause it for an hour); a window that went by itself is nothing.
- What was freed is measured after 5 s and written to `activity`. An app that did not close, or freed under 20 MB, is not offered again that day.
- "Not now", and an ask nobody answered (60 s), both stop the asking about that item for 2 hours (my reading of the plan, for the ignored ask). A notice that ran out teaches the ladder nothing; Stop, and an app coming back within 10 minutes of its close, count as a Stop. "Never close this" is kept as a Never rule for the app.
- Everything the helper says is queued by the service and heard on the next scan; commands are sent after the scan, to the helper alone. Nothing is sent when the helper is absent.
- Turned on and off with `agorpad --act on|off` (setting `act`, off by default). The top-bar "Acting on / off" switch (WP8 step 5, replacing the dropped Tuck away step) is still to come and must be built before the real-session step: turning acting off must not need a terminal.
- A Stop wins over the end of a notice heard in the same scan, whichever came first. In the helper, Stop is immediate: pressing it removes the card and its countdown and tells agorpad at once, and agorpad only ever closes after hearing that a notice ran out.

**WP8 step 5: the Acting switch** (2026-12-20). The helper's top-bar menu has a switch, "Acting: ask me, then close", off by default. It calls the helper-only `SetActing(on)`; `agorpad` writes the `act` setting at its next scan and `GetStatus` reports `acting`, so the menu shows the truth when it opens. Turning it off drops every close or sleep command not yet sent, the helper withdraws a card on screen (so a late click does nothing), and the next scan discards the acting state; nothing closes or sleeps afterwards. It works without a terminal; `agorpad --act on|off` still works too. Tested: unit test (queued commands dropped), `tests/acting.rs` (off: no card for a listed idle app, on: a card), nested GNOME (default off, toggle, agreement when the menu opens, card withdrawn).

**WP8 step 4: tabs** (2026-12-20). A tab is acted on like an app, with the site as its key: the same trial rules pick it (idle about 60 min, not on the never list, not in front, not playing sound), the same ask or notice card shows ("A tab on example.com has been idle for 30 min. Put it to sleep? It wakes when you click it. Text you haven't sent in this tab may be lost.", main button "Sleep it"; the notice says the same), and the same ladder, brakes and 2 hour "Not now" apply, with the site's own answers. After a yes (or a notice that ran out) `agorpad` rechecks the tab (same host and tab ID, still ready, not in front, not used in the last minute, brakes allow) and sends `SleepTab` to the Chrome host; the extension checks again and answers with a fixed word, and `agorpad` logs "done" with the tab's share of Chrome's memory (an estimate: Chrome does not say what one tab holds) or "refused". AGORPA still never wakes a tab. Known limit, unchanged from WP6: sleeping can lose typing the page has not saved (a field with autocomplete off, rich text, a script's draft). The never-sleep list, the 60 min idle time and the ask-first card are the answer; a tab with typing is not detected. Tested: unit tests (yes, front by then, extension refused, never), and `tests/chrome/act.py` in headless Chrome with a stand-in for GNOME Shell: a yes sleeps only that tab, Not now sleeps nothing, the tab in front and the one playing sound are never asked about.

**WP8 step 3: Do Not Disturb and card wording** (2026-12-20). The helper treats GNOME's Do Not Disturb (`org.gnome.desktop.notifications` `show-banners` off) like fullscreen: no cards; a notice is reported as postponed, so nothing closes; an ask card waits, hidden, and shows when it ends. While something is held back, the top-bar menu says "Memory full, waiting". An ask that waited can be answered hours later; agorpad keeps it open for up to 3 hours, and the recheck still guards the close. Wording: Ask "Calculator has been idle for 20 min and holds 80 MB. Close it?"; notice "Closing Calculator · frees about 80 MB", with the helper's own countdown line. Not done: the top-bar icon does not change while waiting (it needs its own icon file).

## Data

One SQLite file per user at `~/.local/share/agorpa/agorpa.db` (Windows: `%APPDATA%\agorpa\agorpa.db`). No full URLs, window titles or file names are ever written to disk.

| Table | Holds | Kept |
| --- | --- | --- |
| `rules` | kind (app or site), key (app ID or domain), level (ask, notify, never), yes count, stop count, updated, time of the last Stop (schema 3). The ladder reads these: two yeses and no Stop in 7 days give a notice; answers fade after 30 days; Never learns nothing | Until reset or uninstall |
| `names` | a key and the plain name the user gave it. The key is `program:<file name>`; for scripts `script:<project>/<file name>` or `module:<name>`; for gjs-console `app:<app ID>`. Never a path or a command line | Until changed |
| `activity` | time, action, target key, MB freed, result (done, refused, undone) | 7 days, then deleted |
| `settings` | the Settings screen's values, and the brakes' failure count and pause end (`brake_failures`, `brake_paused_until`) | Until changed |
| `skips` | WP8 tuning (schema 4): per pressure period, item (app ID or domain) and reason, how many checks (`seen`), when it was last checked and the most RAM MB it held; why each candidate was left alone. Names and domains only. `--review` prints a daily count of items per reason; `--pressure-report` shows, per pressure period, the memory that could have been freed in three groups (soft-blocked, never allowed, outside reach from `unmanaged`) against what `activity` says was freed | 7 days, or at once with `agorpad --trial-delete` |
| `brake_actions` | time and target key of each recent action, so the brakes (3 per 10 min, 1 per item per hour) survive a restart (schema 3) | Rewritten on every save; nothing older than 7 days |
| `focus_sessions` | start, end, target app ID, MB freed, items rested | 7 days |
| `trial` | WP7 watch-only: time, would-be action, app ID or domain, idle minutes, pressure figures, expected RAM and swap, what Tuck away could move, minutes until the user went back, their mark | 7 days counted in local dates (a day's records go together), or at once with `agorpad --trial-delete` |
| `unmanaged` | WP7: day, name, RAM and swap of the ten biggest programs with no window | 7 days, or at once with `agorpad --trial-delete` |

All SQL is in one module, which rejects web addresses, absolute paths and text over 100 characters, and requires app IDs, domains and name keys to have their exact shape. It cannot tell a window title from other text, so no field takes one. Deleted rows are overwritten. A damaged or newer database is renamed to `agorpa.db.broken-<date>` and a fresh one started; a locked or unreadable one is left alone. Beside it, `package-index` caches the program-to-package list (system paths only, no user data) until the `dpkg` files change.\n\nWindow titles and tab URLs live only in memory while AGORPA runs, to show the dashboard. Built-in process names ("Part of OmniRoute") come from a small read-only list shipped with the app plus what the system already knows (systemd unit, app launcher file, installed package).

## Security design

AGORPA has no accounts, server, uploads or network use (tags NET, ACCT, WEB = no; PAY and DIST = yes, later). Its real risk is power: it can close other people's apps, so that power is kept narrow.

- **No admin rights, ever.** `agorpad` runs as the user. It can only touch the user's own processes, which the system enforces.
- **Narrow command list.** The D-Bus interface offers "close this candidate", "sleep this tab", "start focus with this preview". There is no "close any process ID" command, so another program can't use AGORPA as a tool to kill things.
- **Know who's calling.** `agorpad` checks the caller of every command (D-Bus peer credentials) and accepts actions only from its own window, GNOME helper and Chrome host.
- **Chrome host allowlist.** The native messaging manifest lists only AGORPA's extension ID, so no other extension can start the host.
- **Small extension permissions.** The Chrome helper asks for `tabs` and `nativeMessaging` only: no access to page content, no content scripts, no website permissions.
- **No reused IDs.** Every action is rechecked against process ID plus start time.
- **Dependencies.** `cargo audit` and `cargo deny` in CI; gitleaks before anything goes public; commits use the GitHub noreply email.
- **Logs.** Never write titles, URLs, file names or command arguments; app IDs and domains only.

**Threat register, first draft** (likelihood × impact, each 1–5; kept later in `docs/release/threats.md`)

| Entry point | Threat | Control | Test | L×I |
| --- | --- | --- | --- | --- |
| Close action | Closes an app with unsaved work | Polite close only; save dialog or 10 s wait = leave it; allow list for apps that close without asking | Each app on the allow list closes without losing work in 5 runs on its own real risk (agreed 2026-12-21: Nautilus not closed while a large copy runs and closed cleanly when idle; Obsidian keeps typed text) | 3×4 = 12 High |
| Close action | Process ID reused, wrong app closed | Check ID plus start time just before acting | Recycle a PID in a test; no action | 1×5 = 5 Moderate |
| D-Bus interface | Another local program asks AGORPA to close things | No arbitrary-PID command; caller check | Script calls the interface; refused | 2×3 = 6 Moderate |
| Chrome host | Another extension talks to the host | `allowed_origins` = AGORPA's ID only | Second test extension is refused | 1×3 = 3 Low |
| Activity log, database | Reveals browsing or work | Domains and app IDs only; 7-day log; Clear log | Grep the database for `http` and titles after a day of use | 2×3 = 6 Moderate |
| Focus mode | Pauses or slows the wrong process family | cgroup grouping; preview with ticks; End focus always restores | Focus on a terminal job; other apps unchanged after end | 2×3 = 6 Moderate |
| Updates (later) | Tampered download | Checksums published; Windows ships unsigned at first (decided 2026-12-22), so say it on the itch.io page; code signing is a later upgrade | Verify sha256 on each release | 2×4 = 8 Moderate |

The single High row gets its own work package and test before any automatic closing is switched on.

## Performance budget

A RAM tool that eats RAM defeats itself, so AGORPA's own cost is capped and measured on the 4 GB laptop.

| Part | Memory | CPU when idle |
| --- | --- | --- |
| `agorpad` | under 25 MB | under 0.5% (one check every 6 s when calm) |
| GNOME helper | under 10 MB extra in GNOME Shell | near 0 (event-driven) |
| Chrome helper + host | under 15 MB together | near 0 |
| AGORPA window | under 80 MB while open; 0 when closed | n/a |

Measured in WP5: the helper adds 0.7 MB to GNOME Shell and no idle CPU; `agorpad` with the helper connected used 0.30% CPU and 3.5 MB over 5 minutes.

The window is a separate program that exits when closed, so day to day AGORPA costs about 50 MB in total. Process scans read `/proc` directly and only re-read details for processes that changed. Every 2 s only `statm` is read; owner, name and start time are read for new processes and re-checked every 30 s. Detail figures are re-read, at most every 30 s, when a process's RAM moves by more than 4 MB or the reading is over 5 minutes old. Measured in WP1 with about 105 processes: 0.45% CPU and about 2 MB RAM. With names and the database (WP3), `--watch` measured 0.495% over 5 minutes including startup, against the 0.5% budget, and about 5 MB RAM; re-measure after WP4's adaptive interval. WP4 measured the service over 10 minutes, startup included: 0.31% CPU calm (5 s), 0.52% with the pressure interval (2 s) forced, and 6.9 MB peak RAM. The 0.52% under pressure is accepted: the 0.5% budget is for idle. WP7's watch-only trial (release build, stand-in helper listing 14 running apps, 10 minutes): 0.24% CPU with no helper, 0.41% watching, 0.74% acting as under pressure, helper commands included; 5.5 MB RAM. The 0.74% is accepted for the trial; the network check is tuned afterwards if needed. In the real session the trial used 0.94% over its first half hour, under pressure nearly all of it. From WP8 the 0.5% target holds under pressure too, since this laptop is under pressure most of the time. WP8 day one (real session, acting on, 2 s under any pressure) measured 0.51% calm and 0.81% under pressure (0.78% to 0.95% in half hours of constant pressure), so WP8 tuning scans every 5 s under steady pressure and every 6 s when calm (day one's 0.51% calm was just over the line). New targets: under 0.5% calm, under 0.7% under pressure. Scan-only benchmark (isolated service, no helper, same 4-minute windows side by side, under pressure): old 0.66% and 0.59%, new 0.37% and 0.26%. The trial step every 30 s adds to this in the real session; the real figure is measured after install. **To confirm (2026-12-22):** the tuning was merged on the benchmark above. The installed build ran calm for its first 21 minutes at about 0.42% CPU (a Slint compile was running beside it), and `--pressure-report` had no pressure period to show yet. The real figure under pressure, and the three-group report, are to be filled in when a pressure period happens. Not a blocker.

## Platforms and packaging

Linux (Ubuntu with GNOME) and Windows both ship in v1 (decided 2026-12-22); Windows reuses everything except the `platform` module and the GNOME helper. Windows builds run on GitHub Actions Windows runners.

| Need | Linux (v1) | Windows (v1) |
| --- | --- | --- |
| Memory pressure | PSI, `/proc/meminfo` | Memory resource notifications, `GlobalMemoryStatusEx` |
| Window in front | GNOME helper | `GetForegroundWindow` |
| Polite close | GNOME helper (like clicking X) | `WM_CLOSE` message, as the old Memory Guard did |
| Top-bar icon and pop-ups | GNOME helper | `agorpa-tray`: tray icon and pop-up cards in raw Win32 (see Windows tray below) |
| Process family | systemd scope (cgroup) | Job objects and parent process tree |
| Lower priority | `nice` | `SetPriorityClass` |
| Start with login | systemd user service | Per-user Run key (no admin) |
| Package | `.deb` (service, window, host, GNOME helper) | NSIS installer |

**Windows tray (WP13).** `agorpa-tray.exe` (crate `agorpa-tray`, raw Win32 through `windows-sys`, no GUI toolkit) is the Windows stand-in for the GNOME helper and the only program allowed to speak as the helper. It shows the tray icon (the brand icon tinted calm, full or critical from `LevelChanged`) with a menu: Acting, Make room now, Open AGORPA, Quit. Cards are top-most pop-ups with `WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW` and `WS_EX_TOPMOST`, shown without activation at the bottom right of the work area, clicked by mouse only; an ask card answers close, not-now, never or timeout (60 s), a notice answers stopped or expired. A card is not shown, and is answered `busy`, while `SHQueryUserNotificationState` reports a full-screen app, a full-screen Direct3D game, presentation mode or Quiet time (Focus Assist); a notice already up is postponed if one starts. Ctrl+Alt+Shift+S turns acting off and dismisses the card (stopped for a notice, not-now for an ask). The tray starts `agorpad.exe --service` hidden if nobody answers, starts it again if it goes away, runs once per user (named mutex), and on Quit calls the Windows-only `Quit` method so the service leaves its loop and removes its socket. Its hidden window class is `AgorpaTrayWindow`; `WM_CLOSE` posted to it ends the tray and the service (the installer uses this). `agorpa-tray.exe --selftest` checks the card style, focus, hold rules, hotkey and `WM_CLOSE` on the CI runner. The decisions (holds, card answers, timers) are in a portable module with unit tests that run on Linux.

**SQLite.** `rusqlite` with its `bundled` feature on every platform: one SQLite (3.55.0 in `libsqlite3-sys` 0.41), compiled into `agorpad`, so Linux and Windows behave the same and the `.deb` has no SQLite dependency (decided 2026-12-23; before this Linux used Ubuntu's library and the package pinned its patched versions). Security fixes now arrive by updating `rusqlite` and shipping a new release, so `cargo audit` and `cargo deny` run with no exceptions: a RUSTSEC advisory against SQLite fails CI and must be answered by a dependency update. The build needs a C compiler (`build-essential`, present on the CI runners and the Windows runner).

**GNOME versions.** Ubuntu 22.04 ships GNOME 42; Ubuntu 24.04 ships GNOME 46, which changed how extensions are written (JavaScript modules). The helper is written for 46 and back-ported to 42 for GNOME 42, or the reverse; decided by spike S1.

**Chrome helper delivery.** Manual install, on both platforms (decided 2026-12-24; no store listing for v1). The helper ships unpacked with the program (`/usr/share/agorpa/chrome-helper/` in the `.deb`, `chrome-helper\` in the Windows install folder) and the user loads it once in `chrome://extensions` (Developer mode, Load unpacked), guided by the first-run screen, which shows done when the helper connects. The `key` in `chrome-helper/manifest.json` fixes the extension ID (`chrome-helper/extension.id`), the only one the host manifest accepts; CI checks both installers for this. The `.deb` installs the host manifest in the system folders Chrome and Chromium read (`/etc/opt/chrome/native-messaging-hosts/` and `/etc/chromium/native-messaging-hosts/`), not in anyone's home, so removing the package removes it. The GNOME helper is shipped in the package too, in `/usr/share/gnome-shell/extensions/<uuid>/`, which GNOME reads for every user (decided 2026-12-22, instead of extensions.gnome.org: no review wait, and an update arrives with the package); the first-run button only switches it on.

**Repo.** `agorpa` in the CAX-suburble-inc GitHub org, public for transparency (see `LICENSE`). Docs live in `docs/`.

**Windows needs its own thinking in five places.**

- **Not a Windows Service.** Windows Services run in a separate session and can't see the user's windows. On Windows `agorpad` is a normal per-user background program started at sign-in (Run key, no admin), with the tray icon in the same process.
- **Lowering priority.** Besides `SetPriorityClass`, Windows 11 has Efficiency mode (EcoQoS), which also tells the CPU to run that app slower and cooler: a better fit for focus mode.
- **No freezer.** Windows has no safe equivalent of the cgroup freezer for normal apps (suspending a process can hang it), so pause stays Linux-only.
- **Memory already compressed.** Windows compresses idle memory itself, so the "really freed" measurement matters more: AGORPA must check the gain before claiming it.
- **Trust.** An unsigned installer triggers SmartScreen warnings; a paid Windows release needs code signing, and testing on a real Windows PC.

## Room to grow

v1 is built so later versions add parts instead of rewriting them.

- **Shared core.** All decision logic lives in a `agorpa-core` library with no Linux or Windows code in it. Each platform and each edition (Linux and Windows, both paid, later others) is a thin layer on top.
- **Sources and actions as plug-in points.** A *source* is anything that holds memory and can report idleness (apps, Chrome tabs; later VS Code windows, Docker containers, loaded Ollama models). An *action* is a way to free it (close, sleep, pause; later "unload model", "stop container"). New ones add a module; the rules and algorithms stay the same.
- **Versioned interface and data.** The D-Bus interface is `org.cax.Agorpa1`; a v2 sits beside it. The database has a schema version with step-by-step upgrades.
- **Feature switches.** Editions and experiments (pause, MCP) are switched on or off by build flag or setting, so one codebase ships several versions.

**AI access through MCP (planned, off by default).** MCP (Model Context Protocol) is the standard way AI tools such as Claude Code connect to other programs. A small optional program, `agorpa-mcp`, would speak MCP on one side and AGORPA's own interface on the other, so it's a thin adapter, not a second brain. It would only work on this computer (no network).

- **Read tools (low risk):** memory status, the apps list with plain names, recent activity. Window titles and URLs are left out by default, because they can contain private data and text that tries to trick an AI.
- **Request tools (gated):** "make room", "start focus on this task". These go through the same preview and pop-up as a human request: the AI can ask, the user approves. No AI gets a direct close or kill command.
- **Example use:** Claude Code starts a long build and calls "start focus on this terminal"; AGORPA shows the preview; the user taps Start.
- **When:** the interface is designed now so the adapter is easy; `agorpa-mcp` itself ships in a v1.x release after v1 is stable.

## Risk spikes

Six small throwaway tests run before any real building. Each answers one question with a yes or no on the test machine; a no changes the plan before code is written around it.

| Spike | Question | Pass means |
| --- | --- | --- |
| S1 Focus and close on Wayland | Can a GNOME extension report the focused app and its process ID, and close a window like a click on X? | Both work on Ubuntu 22.04 (GNOME 42); notes on what changes for GNOME 46 |
| S2 Pop-up card | Can the extension show a rounded card at top centre with a live countdown and a Stop button, without stealing keyboard focus? | Card shows, counts down, Stop reaches `agorpad` |
| S3 Chrome sleep | Can an extension list tabs and sleep one on command from a Rust host via native messaging? | Tab sleeps and wakes on click; host refuses an unknown extension |
| S4 Plain names | How many of the processes on a real machine can be named correctly (for example Ollama, Claude Code, node, python)? | At least 80% named right without help |
| S5 Task grouping | Does the systemd scope find every process of a task started from a terminal (e.g. a Python script with helpers)? | All child processes found, nothing extra |
| S6 Pause | Is freezing an app with the cgroup freezer safe, and does the system then move its memory out? | App resumes cleanly; memory drops; network apps reconnect. If not, pause is dropped from v1 |

S1, S3 and S4 are the riskiest and go first; they're independent, so they can run in parallel.

## Open decisions

- [ ] Which GNOME version the helper targets first (decided by S1).
- [x] Whether pause is in v1: no (S6).
- [ ] Licence-key check for the paid versions: offline key, or itch.io's own download gate.
- [x] Windows test machine: a real Windows PC (2026-12-22).
- [ ] Firefox helper: after v1.
