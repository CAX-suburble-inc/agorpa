"""What the watch-only trial costs. Three agorpads at once, each on a private bus of
its own: no desktop helper (the trial stays idle), a stand-in helper listing the
running apps, and the same while acting as under pressure. They read this computer's
real figures and send nothing. No window, no sound.

usage: cost.py <folder with a test-hooks build> [seconds]"""
import os, pathlib, shutil, sqlite3, subprocess, sys, tempfile, time
from gi.repository import Gio, GLib

ROOT = pathlib.Path(__file__).resolve().parents[2]
BINARY = pathlib.Path(sys.argv[1]).resolve() / "agorpad"
SECONDS = int(sys.argv[2]) if len(sys.argv) > 2 else 600


def windows():
    """One process from each app scope, under made-up app names."""
    slice_ = pathlib.Path(f"/sys/fs/cgroup/user.slice/user-{os.getuid()}.slice/"
                          f"user@{os.getuid()}.service/app.slice")
    pids = [p.read_text().split() for p in sorted(slice_.glob("app-*.scope/cgroup.procs"))]
    return [(n, int(found[0]), f"org.example.App{n}.desktop")
            for n, found in enumerate(filter(None, pids), 1)]


def figures(pid):
    """(CPU seconds, with the helper commands it waited for; RSS MB; peak MB)."""
    fields = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    status = dict(line.split(":", 1) for line in open(f"/proc/{pid}/status"))
    ticks = sum(int(n) for n in fields[11:15])
    mb = lambda name: int(status[name].split()[0]) / 1024
    return ticks / os.sysconf("SC_CLK_TCK"), mb("VmRSS"), mb("VmHWM")


work = pathlib.Path(tempfile.mkdtemp(prefix="agorpa-cost-"))
started, runs = [], []
try:
    for name, helper, extra in (("no helper", False, {}), ("watching", True, {}),
                                ("under pressure", True,
                                 {"AGORPA_TEST_PRESSURE": "1", "AGORPA_TEST_INTERVAL": "2"})):
        bus = subprocess.Popen(["dbus-daemon", f"--config-file={ROOT / 'tests/chrome/bus.conf'}",
                                "--print-address", "--nofork"], stdout=subprocess.PIPE, text=True)
        started.append(bus)
        address = bus.stdout.readline().strip()
        data = work / name.replace(" ", "-")
        env = dict(os.environ, DBUS_SESSION_BUS_ADDRESS=address, XDG_DATA_HOME=str(data),
                   AGORPA_TEST_SHELL_EXE=os.path.realpath(sys.executable), **extra)
        for gone in ("DISPLAY", "WAYLAND_DISPLAY"):
            env.pop(gone, None)
        flags = (Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
                 | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION)
        shell = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)
        shell.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                        "RequestName", GLib.Variant("(su)", ("org.gnome.Shell", 0)), None,
                        Gio.DBusCallFlags.NONE, -1, None)
        agorpad = subprocess.Popen([BINARY, "--service"], env=env, stderr=subprocess.DEVNULL)
        started.append(agorpad)

        def call(method, args=None, shell=shell):
            return shell.call_sync("org.cax.Agorpa1", "/org/cax/Agorpa1", "org.cax.Agorpa1",
                                   method, args, None, Gio.DBusCallFlags.NONE, -1, None)

        for _ in range(100):
            try:
                call("GetStatus")
                break
            except GLib.Error:
                time.sleep(0.2)
        if helper:
            call("HelperHello")
            listed = windows()
            call("ReportWindows", GLib.Variant("(a(tus))", (listed,)))
            call("ReportFocus", GLib.Variant("(tus)", (0, 0, "")))
        runs.append((name, agorpad, call, data))
    time.sleep(60)
    before = [figures(p.pid) for _, p, _, _ in runs]
    time.sleep(SECONDS)
    print(f"{len(windows())} apps listed; {SECONDS} s measured after 60 s")
    for (name, p, call, data), (cpu, _, _) in zip(runs, before):
        now_cpu, rss, peak = figures(p.pid)
        status = call("GetStatus").unpack()[0]
        db = sqlite3.connect(data / "agorpa/agorpa.db")
        unmanaged = db.execute("SELECT count(*) FROM unmanaged").fetchone()[0]
        print(f"{name:15} CPU {(now_cpu - cpu) / SECONDS * 100:.2f}%  RSS {rss:.1f} MB "
              f"(peak {peak:.1f})  memory {status['used_percent']:.0f}% used, "
              f"pressure {status['under_pressure']}, unmanaged rows {unmanaged}")
finally:
    for process in reversed(started):
        process.terminate()
        process.wait(10)
    shutil.rmtree(work, ignore_errors=True)
