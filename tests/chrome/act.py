#!/usr/bin/env python3
"""WP8 step 4: acting on tabs, in headless Chrome, on a private bus. A stand-in for
GNOME Shell (this script) shows no card to anyone: it reads agorpad's ask cards and
answers them. Checks that only an idle tab, the one this script says yes to, is slept;
a tab in front or one playing sound is never slept; and "Not now" sleeps nothing.
Not covered here: unsaved typing. Sleeping can lose some of it (TRD, "Decided for WP8:
tabs and typed text"), which the never-sleep list and the ask-first card answer. About 3 minutes. No window, no sound.
Usage: tests/chrome/act.py <folder with a test-hooks agorpad and agorpa-chrome-host>"""

import os, pathlib, stat, subprocess, sys, threading, time
import gi
gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib
from harness import EXTENSION, MARK, Harness, wait_for

TEST = "org.cax.Agorpa1.Test"
binaries = pathlib.Path(sys.argv[1]).resolve()
h = Harness()
failed = False
asked = []   # (card, domain, yes-label)


def passed(what):
    print("PASS", what, flush=True)


def tabs():
    rows = (h.call("Tabs", interface=TEST) or [[]])[0]
    keys = ("host", "id", "domain", "active", "audible", "asleep", "used")
    return [dict(zip(keys, row)) for row in rows]


def tab(domain):
    return next((t for t in tabs() if t["domain"] == domain), None)


def events():
    return h.call("Events", interface=TEST)[0]


try:
    # A stand-in that hears nothing playing: the real sound server is not asked.
    bin_dir = h.work / "bin"
    bin_dir.mkdir()
    pactl = bin_dir / "pactl"
    pactl.write_text("#!/bin/sh\nexit 0\n")
    pactl.chmod(stat.S_IRWXU)
    h.env.update(PATH=f"{bin_dir}:{os.environ['PATH']}", AGORPA_TEST_TRIAL="1",
                 AGORPA_TEST_INTERVAL="1",
                 AGORPA_TEST_SHELL_EXE=os.path.realpath(sys.executable))
    # Acting is off until turned on: turn it on in this private data folder.
    subprocess.run([str(binaries / "agorpad"), "--act", "on"], env=h.env, check=True,
                   capture_output=True)
    h.start_agorpad(binaries / "agorpad")

    # The stand-in for GNOME Shell: it owns the name, says hello, reports one window of an
    # app that is not on the allow list, and answers cards as the script decides.
    bus = Gio.DBusConnection.new_for_address_sync(
        h.address, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
        | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
    Gio.bus_own_name_on_connection(bus, "org.gnome.Shell", Gio.BusNameOwnerFlags.NONE,
                                   None, None)
    GLib.MainContext.default().iteration(False)
    sleeper = h.spawn(["sleep", "3000"])

    def call(method, args):
        bus.call_sync("org.cax.Agorpa1", "/org/cax/Agorpa1", "org.cax.Agorpa1", method, args,
                      None, Gio.DBusCallFlags.NONE, 5000, None)

    def on_signal(_c, _s, _p, _i, member, args, *_):
        if member == "ShowAsk":
            card, text, yes, *_icon = args.unpack()  # the card also carries an icon name
            domain = text.split("A tab on ")[1].split(" ")[0] if "A tab on " in text else "?"
            asked.append((card, domain, yes))

    bus.signal_subscribe(None, "org.cax.Agorpa1", "ShowAsk", None, None,
                         Gio.DBusSignalFlags.NONE, on_signal)
    loop = GLib.MainLoop()
    threading.Thread(target=loop.run, daemon=True).start()
    call("HelperHello", None)
    call("ReportWindows", GLib.Variant("(a(tus))", ([(1, sleeper.pid, "org.example.Sleeper.desktop")],)))
    call("ReportFocus", GLib.Variant("(tus)", (0, 0, "")))

    wrapper = h.work / "host-wrapper"
    wrapper.write_text(f"#!/bin/sh\nexec '{binaries}/agorpa-chrome-host' \"$@\"\n")
    wrapper.chmod(0o755)
    h.install_host(wrapper)
    h.start_chrome(h.url("one.test", f"{MARK}-path"))
    for url in (h.url("tone.test"), h.url("late.test"), h.url("front.test")):
        h.cdp("Target.createTarget", {"url": url})
    ours = h.load(EXTENSION)
    wait_for("the tab list", lambda: all(tab(d) for d in
             ("one.test", "tone.test", "late.test", "front.test")))

    # A tone playing and one tab in front.
    worker = h.attach("service_worker", ours)
    h.evaluate(worker, """chrome.tabs.query({}).then(all => chrome.tabs.update(
        all.find(t => t.url.includes('tone.test')).id, {muted: true})).then(() => 1)""")
    h.evaluate(h.attach("page", "tone.test"), "play()")
    wait_for("audio", lambda: (tab("tone.test") or {}).get("audible"))
    h.cdp("Page.bringToFront", session=h.attach("page", "front.test"))
    wait_for("front.test in front", lambda: (tab("front.test") or {}).get("active"))
    print("     waiting 70 s so the tabs count as idle", flush=True)
    time.sleep(70)

    answers = {"one.test": "close", "late.test": "not-now"}
    done = set()

    def answer_new():
        for card, domain, yes in list(asked):
            if card in done:
                continue
            done.add(card)
            assert yes == "Sleep it", yes
            assert domain not in ("front.test", "tone.test"), f"asked about {domain}"
            call("CardAnswer", GLib.Variant("(us)", (card, answers.get(domain, "not-now"))))
        return {d for _, d, _ in asked} >= set(answers)

    wait_for("a card for each idle tab", answer_new, 120)
    passed(f"asked about {sorted({d for _, d, _ in asked})} with the label 'Sleep it'; "
           "never about the tab in front or the one playing sound")
    wait_for("one.test asleep", lambda: (tab("one.test") or {}).get("asleep"), 30)
    passed("a yes sleeps that tab")
    time.sleep(8)
    assert not tab("late.test")["asleep"], "'Not now' slept a tab"
    passed("'Not now' sleeps nothing")
    assert any(e.endswith("slept") for e in events()), events()
    passed("the Chrome host reported the sleep back to agorpad")
    assert not tab("front.test")["asleep"] and not tab("tone.test")["asleep"]
    passed("the tab in front and the one playing sound stay awake")
    print("ALL PASSED")
except BaseException:
    failed = True
    raise
finally:
    h.close(keep=failed)
