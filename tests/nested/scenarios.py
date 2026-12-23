# Run by run.sh inside the headless session: the real extension against the real
# agorpad, driven by clicks and keys.
import json, os, re, subprocess, sys, time
from gi.repository import Gio, GLib

W = os.environ['AGORPA_NESTED']
MARKER = 'AGORPAMARKER7731'
SUPER, SHIFT, BACKSPACE, TAB, ENTER, ESC = 0xffeb, 0xffe1, 0xff08, 0xff09, 0xff0d, 0xff1b
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
failures = []


def check(what, ok, detail=''):
    print(('PASS ' if ok else 'FAIL ') + what + (f'  [{detail}]' if detail else ''), flush=True)
    if not ok:
        failures.append(what)


def call(dest, path, iface, method, signature=None, *args):
    value = GLib.Variant(signature, args) if signature else None
    return bus.call_sync(dest, path, iface, method, value, None, 0, 5000, None).unpack()


def driver(method, signature=None, *args):
    return call('org.gnome.Shell', '/org/cax/TestDriver', 'org.cax.TestDriver', method, signature, *args)


def agorpa(method, signature=None, *args, iface='org.cax.Agorpa1.Test'):
    out = call('org.cax.Agorpa1', '/org/cax/Agorpa1', iface, method, signature, *args)
    return out[0] if out else None


def look():
    return json.loads(driver('Look')[0])


def wait(test, seconds=10):
    end = time.time() + seconds
    while time.time() < end:
        value = test()
        if value:
            return value
        time.sleep(0.2)
    return None


def events():
    return agorpa('Events')


def happened(line, seconds=10):
    return wait(lambda: line in events(), seconds)


def click(at, settle=0.8):
    driver('Click', '(ii)', *at)
    time.sleep(settle)


def keys(*values, settle=0.5):
    driver('Keys', '(au)', list(values))
    time.sleep(settle)


def window(wid):
    return next((w for w in look()['windows'] if w['id'] == wid), None)


def middle(wid):
    w = window(wid)
    return (w['x'] + w['w'] // 2, w['y'] + w['h'] // 2)


def button(label):
    card = look()['card']
    return next(b for b in card['buttons'] if b['label'] == label)['at'] if card else None


def safe(test):
    # agorpad may not be answering yet.
    try:
        return test()
    except GLib.Error:
        return None


def start_agorpad():
    log = open(W + '/agorpad.log', 'a')
    return subprocess.Popen([os.environ['AGORPA_BINARY'], '--service'], stdout=log, stderr=log)


def app(*command):
    env = dict(os.environ, WAYLAND_DISPLAY='agorpa-test', GDK_BACKEND='wayland')
    before = {w['id'] for w in look()['windows']}
    process = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=open(f'{W}/apps.log', 'a'))
    new = wait(lambda: [w for w in look()['windows'] if w['id'] not in before and w['type'] == 0], 20)
    assert new, f'no window from {command[0]}'
    time.sleep(2)
    return new[0]['id'], process


monitor = subprocess.Popen(
    ['dbus-monitor', '--session', "interface='org.cax.Agorpa1'", "interface='org.cax.Agorpa1.Test'"],
    stdout=open(W + '/traffic.txt', 'w'))
agorpad = start_agorpad()
time.sleep(1)
check('the menu fills in without being opened',
      wait(lambda: (look()['status'] or '').endswith('GB used'), 20), look()['status'])

# Three throwaway windows; the file name carries a marker that must go nowhere.
secret = f'{W}/files/{MARKER}.txt'
open(secret, 'w').write('saved line\n')
a, gedit = app('gedit', '--standalone', secret)
b, calculator = app('gnome-calculator')
c, holder = app('gedit', '--standalone', f'{W}/files/holder.txt')
# Side by side, so each click can only land on the window meant.
driver('Place', '(tiiii)', a, 0, 60, 540, 600)
driver('Place', '(tiiii)', b, 580, 60, 420, 600)
driver('Place', '(tiiii)', c, 1060, 60, 520, 600)
time.sleep(1.5)
placed = [window(x) for x in (a, b, c)]
check('the three windows do not overlap',
      all(l['x'] + l['w'] <= r['x'] for l, r in zip(placed, placed[1:])),
      ' '.join(f"{w['x']}+{w['w']}" for w in placed))


def lags():
    return [int(x) for x in re.findall(r'reached agorpad (\d+) ms', open(W + '/shell.log').read())]


click(middle(c))

# Focus, by mouse click.
seen = 0
already = len(lags())
for i in range(21):
    target = (a, b, c)[i % 3]
    click(middle(target), 0.7)
    wanted = f'focus {target} {window(target)["pid"]} '
    seen += any(e.startswith(wanted) for e in events()[-3:])
check('21 clicks each reach agorpad with the right window and process', seen == 21, f'{seen}/21')
took = lags()[already:]
check('each within 1 s of the click', len(took) == 21 and max(took) < 1000,
      f'{len(took)} timed, slowest {max(took, default=-1)} ms')
apps = {e.split(' ')[3] for e in events() if e.startswith('focus ') and len(e.split(' ')) == 4}
check('apps are named by desktop file', 'org.gnome.gedit.desktop' in apps and 'org.gnome.Calculator.desktop' in apps,
      ', '.join(sorted(x for x in apps if x)))

# Refusals that must hold whatever agorpad is told.
click(middle(a))
keys(ord('x'))
check('closing the focused window is refused', agorpa('Close', '(t)', a) == 'sent'
      and happened(f'close {a} refused-focused') and window(a))
check('closing a window just left is refused', agorpa('Close', '(t)', c) == 'sent'
      and happened(f'close {c} refused-recent') and window(c))
check('a window agorpad never heard of is not asked for', agorpa('Close', '(t)', 12345) == 'UnknownWindow')

# Forged commands: a signal sent straight to GNOME Shell by another program.
shell = call('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
             'GetNameOwner', '(s)', 'org.gnome.Shell')[0]
before = events()
bus.emit_signal(shell, '/org/cax/Agorpa1', 'org.cax.Agorpa1', 'CloseWindow',
                GLib.Variant('(tu)', (c, window(c)['pid'])))
bus.emit_signal(shell, '/org/cax/Agorpa1', 'org.cax.Agorpa1', 'ShowAsk', GLib.Variant('(us)', (99, 'forged')))
time.sleep(2)
check('forged close and card signals are ignored',
      window(c) and look()['card'] is None and not any(' 99 ' in e for e in events()[len(before):]))
try:
    agorpa('HelperHello', iface='org.cax.Agorpa1')
    check('another program cannot act as the helper', False)
except GLib.Error as error:
    check('another program cannot act as the helper', 'only GNOME Shell may report as the helper' in error.message)

# Polite close, after the windows have been left alone.
click(middle(a))
click(middle(c))
print('waiting 62 s for the recent-focus guard', flush=True)
time.sleep(62)
check('an idle window closes like clicking X', agorpa('Close', '(t)', b) == 'sent'
      and happened(f'close {b} asked') and happened(f'close {b} closed') and not window(b))
check('unsaved text: asked, then left open', agorpa('Close', '(t)', a) == 'sent'
      and happened(f'close {a} asked') and happened(f'close {a} still-open', 15) and window(a))
dialog = [w for w in look()['windows'] if w['parent'] == a]
check('the app shows its save dialog', len(dialog) == 1)
check('the file on disk is unchanged', open(secret).read() == 'saved line\n')
if dialog:
    click(middle(dialog[0]['id']))
    keys(ESC, settle=1.5)
check('the window is still there after Cancel', window(a) and not any(w['parent'] == a for w in look()['windows']))

# Cards.
click(middle(c))
focus = look()['focus']
card = agorpa('Notice', '(su)', 'Closing Calculator · frees 80 MB', 4)
seen = wait(lambda: look()['card'])
px, py, pw, ph = look()['primary']
check('a notice shows on the primary monitor without taking focus', seen and look()['focus'] == focus
      and px <= seen['x'] and seen['x'] + seen['width'] <= px + pw and seen['height'] >= seen['needs'] - 1,
      seen and f"x={seen['x']:.0f} y={seen['y']:.0f} {seen['width']:.0f}x{seen['height']:.0f}")
check('an unanswered notice expires', happened(f'card {card} expired') and look()['card'] is None)

card = agorpa('Notice', '(su)', 'Closing Calculator · frees 80 MB', 30)
wait(lambda: look()['card'])
second = agorpa('Ask', '(s)', 'A second card?')
check('only one card at a time', happened(f'card {second} busy'))
keys(SUPER, SHIFT, BACKSPACE)
check('the shortcut stops a notice, keeps focus and opens no overview',
      happened(f'card {card} stopped') and look()['focus'] == focus and not look()['overview'])

card = agorpa('Notice', '(su)', 'Closing Calculator · frees 80 MB', 30)
wait(lambda: look()['card'])
click(button('Stop'))
check('clicking Stop stops it and focus stays', happened(f'card {card} stopped') and look()['focus'] == focus)

card = agorpa('Ask', '(s)', 'Calculator has been idle for 20 min and holds 80 MB. Close it?')
wait(lambda: look()['card'])
check('an ask card takes no focus by itself', look()['focus'] == focus
      and not any(x['focused'] for x in look()['card']['buttons']))
keys(SUPER, SHIFT, BACKSPACE)
check('the shortcut moves the keyboard to the card', look()['card']['buttons'][0]['focused'])
keys(ESC)
check('Escape gives it back', look()['card'] and look()['focus'] == focus
      and not any(x['focused'] for x in look()['card']['buttons']))
keys(SUPER, SHIFT, BACKSPACE)
def focused():
    return [x['focused'] for x in look()['card']['buttons']]


keys(TAB)
check('Tab moves between buttons', focused() == [False, True, False], str(focused()))
keys(SHIFT, TAB)
check('Shift+Tab moves back', focused() == [True, False, False], str(focused()))
keys(TAB)
keys(ENTER)
check('Enter chooses', happened(f'card {card} not-now') and look()['card'] is None)
check('focus returns to the window', wait(lambda: look()['focus'] == focus, 3))

card = agorpa('AskTab', '(s)', 'A tab on example.com has been idle for 30 min. Put it to sleep? It wakes when you click it. Text you haven\'t sent in this tab may be lost.')
wait(lambda: look()['card'])
click(button('Sleep it'))
check('a tab card says "Sleep it" and it answers close', happened(f'card {card} close'))

card = agorpa('AskService', '(s)', 'Stop n8n? It holds about 450 MB and nothing has used it for 190 min. You can start it again from AGORPA.')
wait(lambda: look()['card'])
click(button('Stop it'))
check('a service card says "Stop it" and it answers close', happened(f'card {card} close'))

for label, answer in (('Close it', 'close'), ('Never close this', 'never')):
    card = agorpa('Ask', '(s)', 'Close it?')
    wait(lambda: look()['card'])
    click(button(label))
    check(f'clicking "{label}" answers {answer}', happened(f'card {card} {answer}'))

# Fullscreen.
driver('Fullscreen', '(tb)', c, True)
time.sleep(1.5)
card = agorpa('Notice', '(su)', 'Closing', 15)
check('over fullscreen a notice is postponed', happened(f'card {card} postponed') and look()['card'] is None)
card = agorpa('Ask', '(s)', 'Close it?')
time.sleep(1)
check('over fullscreen an ask card waits', look()['card'] is None)
driver('Fullscreen', '(tb)', c, False)
check('and shows when fullscreen ends', wait(lambda: look()['card'], 5))
click(button('Not now'))
happened(f'card {card} not-now')
card = agorpa('Notice', '(su)', 'Closing', 15)
wait(lambda: look()['card'])
driver('Fullscreen', '(tb)', c, True)
check('fullscreen during a notice postpones it', happened(f'card {card} postponed') and look()['card'] is None)
driver('Fullscreen', '(tb)', c, False)
time.sleep(1.5)

# Do Not Disturb (the notification banners off) counts like fullscreen.
banners = Gio.Settings.new('org.gnome.desktop.notifications')
banners.set_boolean('show-banners', False)
time.sleep(1)
card = agorpa('Notice', '(su)', 'Closing', 15)
check('with Do Not Disturb a notice is postponed', happened(f'card {card} postponed') and look()['card'] is None)
driver('OpenMenu', '(b)', True)
time.sleep(1)
check('and the menu says memory is full and it is waiting', look()['status'] == 'Memory full, waiting', look()['status'])
driver('OpenMenu', '(b)', False)
card = agorpa('Ask', '(s)', 'Close it?')
time.sleep(1)
check('with Do Not Disturb an ask card waits', look()['card'] is None)
banners.set_boolean('show-banners', True)
check('and shows when Do Not Disturb ends', wait(lambda: look()['card'], 5))
driver('OpenMenu', '(b)', True)
time.sleep(1)
check('and the menu no longer says it is waiting', 'waiting' not in (look()['status'] or ''), look()['status'])
driver('OpenMenu', '(b)', False)
click(button('Not now'))
happened(f'card {card} not-now')
card = agorpa('Notice', '(su)', 'Closing', 15)
wait(lambda: look()['card'])
banners.set_boolean('show-banners', False)
check('Do Not Disturb during a notice postpones it', happened(f'card {card} postponed') and look()['card'] is None)
banners.set_boolean('show-banners', True)
time.sleep(1.5)

# Fullscreen on the second monitor, where the cards do not appear.
driver('Place', '(tiiii)', c, 1700, 100, 700, 500)
time.sleep(1)
click(middle(c))
driver('Fullscreen', '(tb)', c, True)
time.sleep(1.5)
card = agorpa('Notice', '(su)', 'Closing', 15)
check('working fullscreen on the other screen postpones a notice',
      happened(f'card {card} postponed') and look()['card'] is None)
card = agorpa('Ask', '(s)', 'Close it?')
time.sleep(1)
check('and holds an ask card', look()['card'] is None)
click(middle(a))
check('which shows once the user works on the primary screen', wait(lambda: look()['card'], 5))
click(button('Not now'))
happened(f'card {card} not-now')
card = agorpa('Notice', '(su)', 'Closing', 20)
check('a notice shows while the other screen is fullscreen but not in use', wait(lambda: look()['card'], 5))
click(middle(c))
check('turning to the fullscreen window removes it and postpones',
      happened(f'card {card} postponed') and look()['card'] is None)
driver('Fullscreen', '(tb)', c, False)
time.sleep(1.5)
card = agorpa('Notice', '(su)', 'Closing', 20)
wait(lambda: look()['card'])
driver('Fullscreen', '(tb)', c, True)
check('going fullscreen there during a notice postpones it',
      happened(f'card {card} postponed') and look()['card'] is None)
driver('Fullscreen', '(tb)', c, False)
time.sleep(1.5)

# Second monitor, reduce motion, larger text.
driver('Place', '(tiiii)', c, 1700, 100, 700, 500)
time.sleep(1)
click(middle(c))
card = agorpa('Notice', '(su)', 'Closing', 20)
seen = wait(lambda: look()['card'])
check('with focus on the second monitor the card stays on the primary', seen and seen['x'] + seen['width'] <= px + pw)
check('the countdown line shows when the shell has animations on', seen and seen['line'] == seen['animations'], f"animations {seen['animations']}")
keys(SUPER, SHIFT, BACKSPACE)
happened(f'card {card} stopped')
interface = Gio.Settings.new('org.gnome.desktop.interface')
interface.set_boolean('enable-animations', False)
interface.set_double('text-scaling-factor', 1.5)
Gio.Settings.sync()
time.sleep(2)
card = agorpa('Ask', '(s)', 'Calculator has been idle for 20 min and holds 80 MB. Close it?')
seen = wait(lambda: look()['card'])
check('at 150% text the card is not cut off', seen and seen['height'] >= seen['needs'] - 1
      and all(px < x['at'][0] < px + pw for x in seen['buttons']),
      seen and f"{seen['width']:.0f}x{seen['height']:.0f}")
click(button('Not now'))
card = agorpa('Notice', '(su)', 'Closing', 20)
seen = wait(lambda: look()['card'])
check('with reduce motion, no moving line', seen and seen['line'] is False)
click(button('Stop'))
happened(f'card {card} stopped')

# An unanswered ask card goes away, and nothing happens.
card = agorpa('Ask', '(s)', 'Close it?')
check('an ask card times out after 60 s', happened(f'card {card} timeout', 70) and look()['card'] is None)

# The top-bar switch: off by default, and off means off without a terminal.
check('acting is off until it is turned on', look()['acting'] is False, str(look()['acting']))
driver('ToggleActing')
check('the switch turns acting on', look()['acting'] is True)
driver('OpenMenu', '(b)', True)
time.sleep(1.5)
check('and agorpad agrees when the menu opens', look()['acting'] is True)
driver('OpenMenu', '(b)', False)
card = agorpa('Ask', '(s)', 'Close it?')
wait(lambda: look()['card'])
driver('ToggleActing')
check('turning it off withdraws a card on screen',
      happened(f'card {card} postponed') and look()['card'] is None and look()['acting'] is False)
driver('OpenMenu', '(b)', True)
time.sleep(1.5)
check('and agorpad agrees it is off', look()['acting'] is False)
driver('OpenMenu', '(b)', False)

# Make room now: off means it says so; on, it answers in words and asks by card.
driver('MakeRoom')
check('Make room now says acting is off', wait(lambda: (look()['status'] or '').startswith('Acting is off'), 10), look()['status'])
driver('ToggleActing')
wait(lambda: look()['acting'] is True)
driver('MakeRoom')
check('with acting on, Make room now answers in words',
      wait(lambda: re.match(r'(Asking about|Nothing can be freed)', look()['status'] or ''), 20), look()['status'])
# Whatever it asked is withdrawn when acting goes off, like any card.
driver('ToggleActing')
wait(lambda: look()['acting'] is False)
time.sleep(1)

# The menu, and agorpad going away and coming back.
driver('OpenMenu', '(b)', True)
time.sleep(1)
status = look()['status']
check('the menu says how full memory is', re.match(r'(Calm|Getting full|Critical) · [\d.]+ of [\d.]+ GB used$', status or ''), status)
driver('OpenMenu', '(b)', False)
agorpad.terminate()
agorpad.wait()
# Focus changes while it is gone must not be logged as errors.
click(middle(a))
click(middle(c))
time.sleep(1)
check('without agorpad the menu says so', look()['status'] == 'AGORPA is starting')
check('and a few seconds later that it is off', wait(lambda: look()['status'] == 'AGORPA is off', 15))
agorpad = start_agorpad()
check('the helper says hello again after a restart', wait(lambda: safe(lambda: any(e.startswith('focus ') for e in events())), 20))

# Disabling the helper leaves nothing behind and agorpad forgets it.
card = agorpa('Notice', '(su)', 'Closing', 30)
wait(lambda: look()['card'])
# The setting that `gnome-extensions enable` and `disable` change.
extensions = Gio.Settings.new('org.gnome.shell')
extensions.set_strv('enabled-extensions', ['driver@cax.local'])
Gio.Settings.sync()
check('disabling removes the card and icon and postpones the close',
      happened(f'card {card} postponed') and wait(lambda: look()['card'] is None and look()['status'] is None))
check('agorpad then has no helper', agorpa('Close', '(t)', c) == 'NoHelper')
extensions.set_strv('enabled-extensions', ['driver@cax.local', os.environ['HELPER_UUID']])
Gio.Settings.sync()
check('enabling it again reconnects', wait(lambda: look()['status'] and look()['status'] not in ('AGORPA is starting', 'AGORPA is off'), 10))

# Privacy: the marker is in a file name, so it is in a window title.
time.sleep(1)
agorpad.terminate()
agorpad.wait()
monitor.terminate()
monitor.wait()
for p in (gedit, calculator, holder):
    p.terminate()
traffic = open(W + '/traffic.txt').read()
check('the record holds focus reports', traffic.count('member=ReportFocus') > 20, str(traffic.count('member=ReportFocus')))
for name, path in (('D-Bus traffic', W + '/traffic.txt'), ('agorpad log', W + '/agorpad.log'),
                   ('GNOME Shell log', W + '/shell.log'), ('database', W + '/data/agorpa/agorpa.db')):
    data = open(path, 'rb').read()
    if name == 'GNOME Shell log':
        # mutter itself names a window in some of its own warnings (GNOME 50: "Tried to ping
        # window ... with a bad serial"); only what AGORPA's code writes is ours to keep clean.
        data = b'\n'.join(l for l in data.split(b'\n') if not l.startswith(b'(gnome-shell:') or b'libmutter-' not in l)
    check(f'no window title in the {name}', MARKER.encode() not in data)

print(f'{len(failures)} failed')
sys.exit(1 if failures else 0)
