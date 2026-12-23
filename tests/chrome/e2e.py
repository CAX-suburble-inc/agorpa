#!/usr/bin/env python3
"""WP6 end to end: tabs sleep, only you wake them, other extensions are refused, and only
domains leave Chrome. Takes about 3 minutes. Usage: tests/chrome/e2e.py <folder with a
test-hooks agorpad and agorpa-chrome-host>"""

import json, pathlib, shutil, subprocess, sys, time
from harness import EXTENSION, MARK, Harness, wait_for

TEST = "org.cax.Agorpa1.Test"
binaries = pathlib.Path(sys.argv[1]).resolve()
h = Harness()
seen_by_test = []
failed = False


def passed(what):
    print("PASS", what, flush=True)


def tabs():
    rows = (h.call("Tabs", interface=TEST) or [[]])[0]
    seen_by_test.append(json.dumps(rows))
    keys = ("host", "id", "domain", "active", "audible", "asleep", "used")
    return [dict(zip(keys, row)) for row in rows]


def tab(domain):
    return next((t for t in tabs() if t["domain"] == domain), None)


def events():
    return h.call("Events", interface=TEST)[0]


def ask_sleep(t):
    return h.call("SleepTab", "sx", t["host"], str(t["id"]), interface=TEST)[0]


def outcome_of(t, send):
    """What the extension answered to one command."""
    mine = lambda: [e for e in events() if e.startswith(f"tab {t['id']} ")]
    before = len(mine())
    send()
    return wait_for("an answer", lambda: mine()[before:])[0].split()[-1]


def force_sleep(t, domain=None):
    domain = t["domain"] if domain is None else domain
    return outcome_of(t, lambda: h.call("SendSleep", "sxs", t["host"], str(t["id"]), domain,
                                        interface=TEST))


def sleep(domain):
    t = tab(domain)
    assert outcome_of(t, lambda: ask_sleep(t)) == "slept", events()[-5:]
    return wait_for(f"{domain} asleep", lambda: (tab(domain) or {}).get("asleep") and tab(domain))


def typed(domain):
    page = h.attach("page", f"//{domain}")
    return h.evaluate(page, """({field: field.value, private: document.getElementById('private').value,
        area: area.value, rich: rich.textContent, draft: window.draft})""")


try:
    h.start_agorpad(binaries / "agorpad")
    monitor = h.spawn(["dbus-monitor", "--address", h.address],
                      stdout=(h.work / "dbus.log").open("w"), stderr=subprocess.DEVNULL)

    # The host is started through a wrapper that keeps a copy of what Chrome sends.
    wrapper = h.work / "host-wrapper"
    wrapper.write_text(f"#!/bin/sh\necho start >>'{h.work}/starts'\n"
                       f"tee -a '{h.work}/raw.in' | '{binaries}/agorpa-chrome-host' \"$@\"\n")
    wrapper.chmod(0o755)
    h.install_host(wrapper)

    local = h.work / f"{MARK}-local.html"
    local.write_text(f"<title>{MARK} local</title>")
    h.start_chrome(h.url("one.test", f"{MARK}-path?q={MARK}"))
    for url in (h.url("form.test"), h.url("tone.test"), local.as_uri(),
                h.url("www.two.test")):
        h.cdp("Target.createTarget", {"url": url})
    ours = h.load(EXTENSION)
    assert ours == (EXTENSION / "extension.id").read_text().strip(), ours
    domains = {"one.test", "form.test", "tone.test", "two.test", ""}
    wait_for("the tab list", lambda: domains <= {t["domain"] for t in tabs()})
    passed(f"tab list reaches agorpad: {sorted(t['domain'] or '(none)' for t in tabs())}")

    # How long a change takes to arrive.
    start = time.time()
    h.cdp("Target.createTarget", {"url": h.url("late.test"), "background": True})
    wait_for("the new tab", lambda: tab("late.test"))
    print(f"     a new tab reached agorpad in {time.time() - start:.2f} s")

    page = h.attach("page", "//form.test")
    h.cdp("Page.bringToFront", session=page)
    for element in ("field", "private", "area", "rich"):
        h.evaluate(page, f"document.getElementById('{element}').focus()")
        h.cdp("Input.insertText", {"text": f"{MARK}-typed"}, page)
    h.evaluate(page, f"window.draft = '{MARK}-typed'")
    front = h.attach("page", "www.two.test")
    h.cdp("Page.bringToFront", session=front)
    wait_for("two.test in front", lambda: (tab("two.test") or {}).get("active"))

    assert ask_sleep(tab("one.test")) == "Recent"
    assert force_sleep(tab("one.test")) == "refused-recent"
    passed("a tab used in the last 60 s is refused, by agorpad and by the extension")
    print("     waiting 65 s so the tabs count as idle", flush=True)
    time.sleep(65)

    worker = h.attach("service_worker", ours)
    h.evaluate(worker, """chrome.tabs.query({}).then(all => chrome.tabs.update(
        all.find(t => t.url.includes('tone.test')).id, {muted: true})).then(() => 1)""")
    h.evaluate(h.attach("page", "tone.test"), "play()")
    wait_for("audio", lambda: (tab("tone.test") or {}).get("audible"))
    if shutil.which("pactl"):
        streams = subprocess.run(["pactl", "list", "sink-inputs"], capture_output=True, text=True)
        found = streams.stdout.lower().count('application.process.binary = "chrome')
        print(f"     Chrome streams at your sound server: {found}")
    for domain, checked, answer in (("two.test", "Active", "refused-active"),
                                    ("tone.test", "Audible", "refused-audible")):
        t = tab(domain)
        assert (ask_sleep(t), force_sleep(t)) == (checked, answer), domain
        passed(f"{answer}: by agorpad and by the extension")
    # Chrome's "last used" is when the tab came to the front, so agorpad notes when it left.
    h.cdp("Page.bringToFront", session=h.attach("page", "late.test"))
    left = wait_for("two.test left", lambda: not tab("two.test")["active"] and tab("two.test"))
    age = time.time() - left["used"] / 1000
    assert ask_sleep(left) == "Recent"
    passed(f"a tab just left is refused, though Chrome says it was last used {age:.0f} s ago")
    h.cdp("Page.bringToFront", session=front)
    wait_for("two.test in front", lambda: tab("two.test")["active"])

    assert ask_sleep(tab("")) == "NoDomain" and force_sleep(tab("")) == "refused-changed"
    passed("a tab that is not a web page is refused")
    assert force_sleep(tab("one.test"), "elsewhere.test") == "refused-changed"
    assert not tab("one.test")["asleep"]
    passed("a command for a domain the tab no longer shows is refused")

    old = tab("one.test")["id"]
    asleep = sleep("one.test")
    assert asleep["id"] != old
    assert ask_sleep(asleep) == "Asleep" and force_sleep(asleep) == "refused-asleep"
    passed(f"sleep: tab {old} is asleep under new ID {asleep['id']}")
    before = typed("form.test")
    assert all(v == f"{MARK}-typed" for v in before.values()), before
    form = sleep("form.test")

    # agorpad restarts: the host introduces itself again, and nothing wakes.
    h.agorpad.terminate()
    h.agorpad.wait(20)
    h.start_agorpad(binaries / "agorpad")
    wait_for("tabs after restart", lambda: tab("two.test"))
    assert tab("one.test")["asleep"] and tab("form.test")["asleep"]
    passed("after agorpad restarts the list comes back and slept tabs are still asleep")

    worker = h.attach("service_worker", ours)
    h.evaluate(worker, f"chrome.tabs.update({form['id']}, {{active: true}}).then(() => 1)")
    wait_for("awake", lambda: not tab("form.test")["asleep"])
    assert tab("one.test")["asleep"]
    time.sleep(4)
    print("     typed text after switching to the slept tab:",
          ", ".join(f"{k}={'kept' if v else 'LOST'}" for k, v in typed("form.test").items()))
    h.cdp("Page.bringToFront", session=front)
    wait_for("form.test left", lambda: not tab("form.test")["active"])
    assert ask_sleep(tab("form.test")) == "Recent"
    passed("switching to a slept tab wakes it, and only that one")

    intruder = h.work / "intruder"
    intruder.mkdir()
    (intruder / "manifest.json").write_text(json.dumps({
        "manifest_version": 3, "name": "intruder", "version": "1",
        "permissions": ["nativeMessaging"], "background": {"service_worker": "w.js"}}))
    (intruder / "w.js").write_text(
        "chrome.runtime.connectNative('org.cax.agorpa').onDisconnect.addListener("
        "() => { globalThis.refused = chrome.runtime.lastError?.message; });")
    starts = (h.work / "starts").read_text()
    other = h.load(intruder)
    assert other != ours
    worker = h.attach("service_worker", other)
    why = wait_for("refusal", lambda: h.evaluate(worker, "globalThis.refused || ''"))
    assert "forbidden" in why and (h.work / "starts").read_text() == starts, why
    passed(f"unknown extension refused: {why}")

    seen_by_test.append(json.dumps(events()))
    h.stop_chrome()
    wait_for("tabs dropped", lambda: not tabs(), 30)
    passed("when Chrome and its host exit, their tabs are dropped")

    monitor.terminate()
    monitor.wait(10)
    raw = (h.work / "raw.in").read_bytes()
    bus = (h.work / "dbus.log").read_bytes()
    service = (h.work / "agorpad.err").read_bytes()
    host = b"\n".join(line for line in (h.work / "chrome.err").read_bytes().splitlines()
                      if line.startswith(b"agorpa-chrome-host"))
    data = [p for p in (h.work / "data").rglob("*") if p.is_file()]
    stored = b"".join(p.read_bytes() for p in data)
    assert b"one.test" in raw and b"ReportTabs" in bus and data, "the search would prove nothing"
    places = {"extension to host": raw, "D-Bus traffic": bus, "agorpad output": service,
              "host output": host, "data folder": stored,
              "test interface": "".join(seen_by_test).encode()}
    for name, text in places.items():
        assert MARK.encode() not in text, f"marker found in {name}"
    for name in ("agorpad output", "host output", "data folder"):
        assert b".test" not in places[name], f"a domain found in {name}"
    passed("privacy: marker nowhere (" + ", ".join(f"{n} {len(t)} B" for n, t in places.items())
           + "); no domain in output or data folder")
    print("ALL PASSED")
except BaseException:
    failed = True
    raise
finally:
    h.close(keep=failed)
