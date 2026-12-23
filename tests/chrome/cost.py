#!/usr/bin/env python3
"""What the Chrome helper and host cost. About 12 minutes, headless and silent.
Usage: tests/chrome/cost.py <folder with release builds> [seconds to watch agorpad, 300]"""

import os, pathlib, statistics, subprocess, sys, time
from harness import EXTENSION, Harness, wait_for

binaries = pathlib.Path(sys.argv[1]).resolve()
TICK = os.sysconf("SC_CLK_TCK")
WATCH = int(sys.argv[2]) if len(sys.argv) > 2 else 300


def descendants(root):
    parents = {}
    for entry in os.listdir("/proc"):
        if entry.isdigit():
            try:
                stat = pathlib.Path(f"/proc/{entry}/stat").read_text()
            except OSError:
                continue
            parents[int(entry)] = int(stat.rsplit(")", 1)[1].split()[1])
    found = {root}
    while True:
        more = {p for p, parent in parents.items() if parent in found} - found
        if not more:
            return found
        found |= more


def read(pid, name):
    try:
        return pathlib.Path(f"/proc/{pid}/{name}").read_bytes().decode(errors="replace")
    except OSError:
        return ""


def memory_mb(pids):
    """Fair share of RAM plus swap."""
    kb = sum(int(line.split()[1]) for pid in pids for line in read(pid, "smaps_rollup").splitlines()
             if line.startswith(("Pss:", "SwapPss:")))
    return kb / 1024


def cpu_seconds(pids):
    total = 0
    for pid in pids:
        fields = read(pid, "stat").rsplit(")", 1)[-1].split()
        if fields:
            total += int(fields[11]) + int(fields[12])
    return total / TICK


def extension_processes(tree):
    return {p for p in tree if "--extension-process" in read(p, "cmdline")}


def ours(h):
    tree = descendants(h.chrome.pid)
    host = [p for p in tree if "agorpa-chrome-host" in read(p, "comm") + read(p, "cmdline")]
    # Chrome has built-in extensions of its own: ours is what appeared when we loaded it.
    worker = sorted(extension_processes(tree) - h.before)
    return tree, host, worker


def session(with_helper, tab_count):
    h = Harness()
    h.start_agorpad(binaries / "agorpad")
    h.install_host(binaries / "agorpa-chrome-host")
    h.start_chrome(h.url("bulk.test", "0"))
    for n in range(1, tab_count):
        h.cdp("Target.createTarget", {"url": h.url("bulk.test", str(n))})
    time.sleep(10)
    h.before = extension_processes(descendants(h.chrome.pid))
    if with_helper:
        h.load(EXTENSION)
        wait_for("the host", lambda: ours(h)[1])
    return h


totals = {True: [], False: []}
parts = []
for run in range(5):
    for with_helper in (True, False):
        h = session(with_helper, 5)
        try:
            time.sleep(15)
            tree, host, worker = ours(h)
            totals[with_helper].append(memory_mb(tree))
            if with_helper:
                assert len(worker) == 1, f"{len(worker)} new extension processes"
                parts.append((memory_mb(host), memory_mb(worker), len(host), len(worker)))
        finally:
            h.close()
extra = statistics.median(totals[True]) - statistics.median(totals[False])
print(f"whole test Chrome, median of 5, MB: with {statistics.median(totals[True]):.1f} "
      f"without {statistics.median(totals[False]):.1f} extra {extra:+.1f}")
print("  with:", [round(x) for x in totals[True]], "without:", [round(x) for x in totals[False]])
host_mb = statistics.median(p[0] for p in parts)
worker_mb = statistics.median(p[1] for p in parts)
print(f"host alone {host_mb:.1f} MB, extension process {worker_mb:.1f} MB "
      f"(processes found: {parts[0][2]} and {parts[0][3]})")

h = session(True, 30)
try:
    time.sleep(20)
    _, host, worker = ours(h)
    before = cpu_seconds(host), cpu_seconds(worker)
    time.sleep(60)
    print(f"idle 60 s, CPU seconds: host {cpu_seconds(host) - before[0]:.2f} "
          f"extension {cpu_seconds(worker) - before[1]:.2f}")

    pages = [t["targetId"] for t in h.cdp("Target.getTargets")["targetInfos"] if t["type"] == "page"]
    before = cpu_seconds(host), cpu_seconds(worker), cpu_seconds([h.agorpad.pid])
    for n in range(90):
        h.cdp("Target.activateTarget", {"targetId": pages[n % len(pages)]})
        time.sleep(1)
    print(f"a tab switch a second for 90 s, CPU seconds: host {cpu_seconds(host) - before[0]:.2f} "
          f"extension {cpu_seconds(worker) - before[1]:.2f} "
          f"agorpad {cpu_seconds([h.agorpad.pid]) - before[2]:.2f}")

    if WATCH:
        pid = h.agorpad.pid
        start = cpu_seconds([pid])
        time.sleep(WATCH)
        assert h.agorpad.poll() is None and ours(h)[1], "agorpad or the host stopped"
        print(f"agorpad, host connected, 30 tabs: {(cpu_seconds([pid]) - start) * 100 / WATCH:.2f}% CPU over "
              f"{WATCH} s, {memory_mb([pid]):.1f} MB")
finally:
    h.close()
