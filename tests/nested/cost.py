# Run by run.sh inside the headless session: GNOME Shell's CPU and memory over the
# same activity, with the helper or (AGORPA_WITHOUT=1) without it.
import json, os, re, subprocess, time
from gi.repository import Gio, GLib

W = os.environ['AGORPA_NESTED']
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(dest, path, iface, method, signature=None, *args):
    value = GLib.Variant(signature, args) if signature else None
    return bus.call_sync(dest, path, iface, method, value, None, 0, 5000, None).unpack()


def driver(method, signature=None, *args):
    return call('org.gnome.Shell', '/org/cax/TestDriver', 'org.cax.TestDriver', method, signature, *args)


def look():
    return json.loads(driver('Look')[0])


shell = call('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
             'GetConnectionUnixProcessID', '(s)', 'org.gnome.Shell')[0]


def cpu():
    fields = open(f'/proc/{shell}/stat').read().rsplit(')', 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf('SC_CLK_TCK')


def memory():
    lines = dict(l.split(':', 1) for l in open(f'/proc/{shell}/smaps_rollup').read().splitlines()[1:])
    mb = lambda key: int(lines[key].split()[0]) / 1024
    # Swapped pages count too, or memory pressure would look like a saving.
    return mb('Pss') + mb('SwapPss'), mb('Private_Dirty') + mb('SwapPss')


def others():
    """CPU seconds so far of every other program, by name."""
    used = {}
    for pid in filter(str.isdigit, os.listdir('/proc')):
        if int(pid) == shell:
            continue
        try:
            head, tail = open(f'/proc/{pid}/stat').read().rsplit(')', 1)
        except OSError:
            continue
        fields = tail.split()
        seconds = (int(fields[11]) + int(fields[12])) / os.sysconf('SC_CLK_TCK')
        name = head.split('(', 1)[1]
        used[name] = used.get(name, 0) + seconds
    return used


def machine():
    """Whole-laptop figures, so a run disturbed by other work can be told apart."""
    ticks = [int(x) for x in open('/proc/stat').readline().split()[1:9]]
    stall = int(open('/proc/pressure/memory').readline().rsplit('=', 1)[1])
    free = int(re.search(r'MemAvailable:\s+(\d+)', open('/proc/meminfo').read())[1]) // 1024
    return sum(ticks), ticks[3] + ticks[4], stall, free, time.time()


def load(a, b):
    cpu_used = 100 * (1 - (b[1] - a[1]) / (b[0] - a[0]))
    stalled = 100 * (b[2] - a[2]) / 1e6 / (b[4] - a[4])
    return f'{cpu_used:.0f}% cpu, {stalled:.1f}% memory stall, {min(a[3], b[3])} MB free'


agorpad = subprocess.Popen([os.environ['AGORPA_BINARY'], '--service'],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
env = dict(os.environ, WAYLAND_DISPLAY='agorpa-test', GDK_BACKEND='wayland')
apps = [subprocess.Popen(c, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for c in (['gedit', '--standalone', f'{W}/files/a.txt'], ['gnome-calculator'])]
time.sleep(8)
ids = [w['id'] for w in look()['windows'] if w['type'] == 0]
assert len(ids) == 2, ids
driver('Place', '(tiiii)', ids[0], 0, 60, 560, 600)
driver('Place', '(tiiii)', ids[1], 700, 60, 420, 600)
time.sleep(20)

began = machine()
before = others()
start = cpu()
for i in range(90):
    w = next(w for w in look()['windows'] if w['id'] == ids[i % 2])
    driver('Click', '(ii)', w['x'] + w['w'] // 2, w['y'] + w['h'] // 2)
    time.sleep(1)
busy = cpu() - start
busy_load = load(began, machine())
top = sorted(((s - before.get(n, 0), n) for n, s in others().items()), reverse=True)[:3]
busy_load += '; busiest others: ' + ', '.join(f'{n} {s:.0f} s' for s, n in top)
time.sleep(5)
began = machine()
start = cpu()
time.sleep(60)
idle = cpu() - start
idle_load = load(began, machine())
pss, dirty = memory()
kind = 'without' if os.environ.get('AGORPA_WITHOUT') else 'with'
print(f'COST {kind} pss {pss:.1f} dirty {dirty:.1f} busy {busy:.2f} idle {idle:.2f} '
      f'| laptop while busy: {busy_load} | while idle: {idle_load} | {time.strftime("%H:%M")}', flush=True)
for p in apps + [agorpad]:
    p.terminate()
    p.wait()
