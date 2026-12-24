# WP13: sleeping Chrome tabs on Windows

Status: built and checked on Linux (unit tests, clippy, Windows compile check). The
end-to-end run on a real Windows runner (`.github/workflows/windows-chrome.yml`) has NOT
run yet: nothing below under "Proven on Windows" is proven until that job is green.

## What the test does (`tests/windows-chrome/e2e.mjs`)

Real Google Chrome (the runner image's, headless, a throwaway `--user-data-dir`), the real
helper extension loaded unpacked, the real `agorpa-chrome-host.exe`, the real `agorpad.exe
--service` built with `test-hooks`, in throwaway APPDATA, LOCALAPPDATA and socket folders.
A throwaway native-messaging registration `HKCU\Software\Google\Chrome\NativeMessagingHosts\org.cax.agorpa`
points at a manifest whose `allowed_origins` is the dev extension ID; it is deleted at the
end. The script refuses to run outside GitHub Actions.

Decisions and why:

- **Extension loading.** Recent branded Chrome ignores `--load-extension`. The test uses
  the same route as Linux: the DevTools command `Extensions.loadUnpacked` over
  `--remote-debugging-pipe` with `--enable-unsafe-extension-debugging`. On Windows the pipe
  is hard to open from Python, so the driver is Node with `puppeteer-core` (pinned,
  installed in CI, no browser download). Whether this works on the runner's Chrome is
  recorded by the first run (the log prints the Chrome version).
- **Cards.** There is no tray on the runner. A stand-in (`agorpa-wintest tray`, copied to
  `agorpa-tray.exe` beside the service so the service's sibling check accepts it) answers
  cards itself: "close" for one domain, "not-now" for the rest. The sleep therefore goes
  through the real path: service decides, asks a card, gets the answer, sends `sleep_tab`
  to the host, the extension discards the tab. The Linux test hooks (`SleepTab`,
  `SendSleep`, `Tabs`, `Events`) also work on Windows now, for the guard checks.
- **One step.** Node starts the service, the stand-in and Chrome itself, so the WMI trick
  (needed only when a later step must find a process) is not used.
- **Service restart** is done with `TerminateProcess` on the test's own service (Node has
  no gentler way); this also exercises a stale socket file.

Checked by the script (each prints PASS or fails with what it saw):

1. Framing: the real host answers `{"cmd":"list"}`, reads a length-prefixed list, drops
   fields it does not know, writes nothing but frames to stdout and nothing to stderr, and
   exits 0 when stdin closes; the service then drops its tabs.
2. A host started for another extension ID refuses and exits; a copy named
   `other-host.exe` is refused by the service (its tabs never appear).
3. Real chain Chrome, extension, host, service: tabs listed by domain; pinned tab not
   offered.
4. Guards, in the service and again in the extension: tab in front, tab playing sound,
   pinned, used in the last 60 s, domain changed.
5. After 70 s: cards only for idle tabs, labelled "Sleep it", never for the front tab, the
   playing tab or a never-sleep domain; "yes" sleeps (new tab ID); "not now" sleeps
   nothing; the host reports "slept".
6. AGORPA never wakes a tab: slept tabs stay asleep; switching to one wakes only it.
7. An unknown extension ID is refused by Chrome ("forbidden") and starts no host.
8. Service restart: the host ends with the connection, the extension starts a new host and
   the list returns.
9. Chrome closes: host exits, tabs dropped.
10. Privacy: a marker in path, query and title appears nowhere in the data folder or
    service output; no domain in the service output (the data folder keeps domains by design).

## Code changes this needed

- Host (`agorpa-chrome-host`): framing split into `read_frame` / `write_frame` with unit
  tests (LF, CR, Ctrl-Z bytes in lengths and bodies, cut and oversized frames). On
  Windows it reads signals with `MessageStream` on the socket, as the tray does, because
  there is no bus name to match. `command()` now ignores anything that is not a signal.
- Extension: a pinned tab is reported with no domain (never offered) and refused by the
  extension (`refused-protected`); this applies on Linux too. If a host that had been
  talking ends (the Windows service restarted), the extension retries once after 5 s.
- Service (small): Windows peers list is reachable by the test hooks; a host whose program
  has exited counts as gone even if the socket still looks open; the test interface is
  served on Windows connections of test-hooks builds only.
- Test tool `agorpa-wintest` (feature `wintest`, not built or shipped by default).

## Not covered

- Typed-text loss on sleep (same as Linux, see the TRD).
- Real sound: the runner has no speakers, so "audible" depends on Chrome reporting a tone
  without a device. If it does not, the test fails with a message saying so.
- Edge, and Chrome profiles other than the throwaway one.
- Bytes sent by the extension to the host are not captured (Linux uses a `tee` wrapper);
  the host's field filtering is covered by a unit test and by step 1.
- A host start while the service is down: the host exits and the extension tries again at
  the next tab event (same design as before).
