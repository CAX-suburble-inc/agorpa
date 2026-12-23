#!/usr/bin/env python3
# The real-session tests of the GNOME helper. It opens its own throwaway windows, runs
# a test build of agorpad while it works, and touches no user file.
# Usage: tests/real/checklist.py [step numbers]     (no numbers: every step)
# Steps 2, 3, 7 and 11 run by themselves; the others need your eyes. See
# the work-package results.
import json, os, re, signal, subprocess, sys, time
from gi.repository import Gio, GLib

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
W = ROOT + '/target/wp5/real'
AGORPAD = os.environ.get('AGORPA_BINARY') or ROOT + '/target/wp5/agorpad-test'
TEST_EXTENSION = 'agorpa-test@cax.local'
MARKER = 'AGORPAMARKER7731'
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
results = []
opened = []
since = time.strftime('%Y-%m-%d %H:%M:%S')


def check(what, ok, detail=''):
    results.append((what, bool(ok)))
    print(('PASS ' if ok else 'FAIL ') + what + (f'  [{detail}]' if detail else ''), flush=True)


def ask(question):
    check(question, input(question + ' [y/n] ').strip().lower().startswith('y'))


def pause(text):
    input('\n' + text + '\nPress Enter here when ready. ')


def call(dest, path, iface, method, signature=None, *args):
    value = GLib.Variant(signature, args) if signature else None
    out = bus.call_sync(dest, path, iface, method, value, None, 0, 5000, None).unpack()
    return out[0] if out else None


def agorpa(method, signature=None, *args):
    return call('org.cax.Agorpa1', '/org/cax/Agorpa1', 'org.cax.Agorpa1.Test', method, signature, *args)


def driver(method, signature=None, *args):
    return call('org.gnome.Shell', '/org/cax/AgorpaTest', 'org.cax.AgorpaTest', method, signature, *args)


def state():
    return json.loads(driver('State'))


def window(wid):
    return next((w for w in state()['windows'] if w['id'] == wid), None)


def wait(test, seconds, every=0.3):
    end = time.time() + seconds
    while time.time() < end:
        try:
            value = test()
        except GLib.Error:
            value = None
        if value:
            return value
        time.sleep(every)
    return None


def events():
    return agorpa('Events')


def happened(line, seconds=10):
    return wait(lambda: line in events(), seconds)


def answer_of(number, seconds=70):
    """What became of a card, or None if it is still waiting."""
    found = wait(lambda: [e for e in events() if e.startswith(f'card {number} ')], seconds)
    return found[0].split(' ')[2] if found else None


def journal():
    return subprocess.run(['journalctl', '--since', since, '-o', 'cat', '/usr/bin/gnome-shell'],
                          capture_output=True, text=True).stdout


def open_window(command, text=None):
    before = {w[0] for w in agorpa('Windows')}
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL)
    if text:
        process.stdin.write(text.encode())
    process.stdin.close()
    opened.append(process)
    new = wait(lambda: [w for w in agorpa('Windows') if w[0] not in before and w[1] == process.pid], 20)
    if not new:
        sys.exit(f'No window from {command[0]} was reported. Is the helper enabled '
                 '(gnome-extensions info agorpa@cax.local)? Close any open ' + command[0] + ' and run this again.')
    time.sleep(1)
    return new[0][0]


def focus(wid, seconds=3):
    """Activates a window; how long until agorpad knows, in ms, or None."""
    began = time.time()
    driver('Activate', '(t)', wid)
    wanted = f'focus {wid} '

    def arrived():
        seen = [e for e in events() if e.startswith('focus ')]
        return seen and seen[-1].startswith(wanted)

    return (time.time() - began) * 1000 if wait(arrived, seconds, 0.02) else None


def test_extension(on):
    shell = Gio.Settings.new('org.gnome.shell')
    names = [n for n in shell.get_strv('enabled-extensions') if n != TEST_EXTENSION]
    shell.set_strv('enabled-extensions', names + [TEST_EXTENSION] if on else names)
    Gio.Settings.sync()


def remove_test_extension():
    """Runs however the script ends, so the test extension never stays behind."""
    def silent():
        try:
            state()
            return False
        except GLib.Error:
            return True

    test_extension(False)
    off = wait(silent, 10)
    subprocess.run([ROOT + '/tests/real/install.sh', 'remove'], stdout=subprocess.DEVNULL)
    there = os.path.exists(f'{GLib.get_user_data_dir()}/gnome-shell/extensions/{TEST_EXTENSION}')
    if off and not there:
        print('Test-only extension: disabled and removed. The normal helper stays.')
    else:
        print('WARNING: the test-only extension is ' + ('still on disk' if there else 'still running')
              + '. Run  ~/agorpa/tests/real/install.sh remove  and then log out and in.')


# Steps that run by themselves.

def step2(w):
    a = w.editor()
    b = w.other()
    took = [focus((a, b)[i % 2]) for i in range(20)]
    arrived = [t for t in took if t is not None]
    check('2. 20 focus changes each reach agorpad within 1 s', len(arrived) == 20 and max(arrived) < 1000,
          f'{len(arrived)} arrived, slowest {max(arrived, default=0):.0f} ms')


def step3(w):
    editor = open_window(['gedit', '--standalone', '-'], f'{MARKER} unsaved text\n')
    calculator = open_window(['gnome-calculator'])
    elsewhere = w.other()
    print('3. Leaving the unsaved gedit and Calculator alone for 65 s. Please do not click them.')
    for attempt in (1, 2, 3):
        focus(elsewhere)
        since_then = len(events())
        time.sleep(65)
        if not any(e.startswith((f'focus {editor} ', f'focus {calculator} ')) for e in events()[since_then:]):
            break
        print('   one of them got focus; waiting again')
    agorpa('Close', '(t)', calculator)
    check('4. the idle Calculator closed like clicking its X', happened(f'close {calculator} closed'))
    agorpa('Close', '(t)', editor)
    outcome = wait(lambda: [e.split(' ')[2] for e in events()
                            if e.startswith(f'close {editor} ') and not e.endswith(' asked')], 20)
    check('3. gedit with unsaved text was asked, and left open', outcome == ['still-open']
          and happened(f'close {editor} asked'), f'answer: {outcome and outcome[0]}')
    dialogs = [x for x in state()['windows'] if x['parent'] == editor]
    check('3. gedit showed its save dialog', len(dialogs) == 1)
    driver('CancelDialog', '(t)', editor)
    check('3. after Cancel the window is still there', wait(
        lambda: window(editor) and not any(x['parent'] == editor for x in state()['windows']), 5))


def step7(w):
    mover = w.other()
    laptop = w.editor()
    primary = state()['primary']
    driver('ToMonitor', '(ti)', laptop, primary)
    screens = [('the primary screen', primary)]
    screens += [('the second screen', i) for i in range(state()['monitors']) if i != primary][:1]
    if len(screens) == 1:
        print('   only one screen: the second-screen checks are skipped')

    def fullscreen(on):
        driver('Fullscreen', '(tb)', mover, on)
        wait(lambda: window(mover)['fullscreen'] == on, 5)
        time.sleep(1.5)

    def card_gone(number):
        return happened(f'card {number} postponed') and state()['card'] is None

    def card_on_primary():
        return wait(lambda: state()['card'] == primary, 5)

    def dismiss(number):
        driver('NotNow')
        answer_of(number, 5)

    for name, monitor in screens:
        driver('ToMonitor', '(ti)', mover, monitor)
        focus(mover)
        fullscreen(True)
        number = agorpa('Notice', '(su)', 'Closing', 15)
        check(f'7. fullscreen on {name}: a notice is postponed', card_gone(number))
        number = agorpa('Ask', '(s)', 'Close it?')
        time.sleep(1.5)
        check(f'7. fullscreen on {name}: an ask card waits', state()['card'] is None)
        fullscreen(False)
        check(f'7. leaving fullscreen on {name}: it appears, on the primary screen', card_on_primary())
        dismiss(number)
        number = agorpa('Notice', '(su)', 'Closing', 30)
        card_on_primary()
        fullscreen(True)
        check(f'7. going fullscreen on {name} during a notice removes and postpones it', card_gone(number))
        fullscreen(False)

    if len(screens) == 2:
        fullscreen(True)
        focus(laptop)
        number = agorpa('Notice', '(su)', 'Closing', 30)
        check('7. second screen fullscreen but not in use: the notice shows', card_on_primary())
        focus(mover)
        check('7. turning to that window removes and postpones it', card_gone(number))
        number = agorpa('Ask', '(s)', 'Close it?')
        time.sleep(1.5)
        held = state()['card'] is None
        focus(laptop)
        check('7. a held ask card appears when you turn back to the primary screen',
              held and card_on_primary())
        dismiss(number)
        fullscreen(False)


def step11(w):
    before = {x[0] for x in agorpa('Windows')}
    process = subprocess.Popen(['xterm'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    opened.append(process)
    check('11. an XWayland app reports the right process ID', wait(
        lambda: [x for x in agorpa('Windows') if x[0] not in before and x[1] == process.pid], 15))


# Steps that need you.

def step1(w):
    ask('1. Is the two-circle icon in the top bar, and does its menu show "... GB used"?')


def card(method, signature, *args, seconds_to_switch=6):
    print(f'Click into the window you want to be in. The card comes in {seconds_to_switch} s.')
    time.sleep(seconds_to_switch)
    return agorpa(method, signature, *args)


def step5(w):
    print('\n5. The shortcut. Start typing somewhere and keep typing; when the card appears,\n'
          '   press Super+Shift+Backspace.')
    number = card('Notice', '(su)', 'Closing Calculator · frees 80 MB', 20)
    got = answer_of(number, 25)
    check('5. the shortcut stopped the notice', got == 'stopped', f'answer: {got}')
    ask('5. Was your typing uninterrupted, with no Activities overview?')


def step6(w):
    print('\n6. A question card. Press Super+Shift+Backspace, then Tab, Shift+Tab, Escape.\n'
          '   Then click any button.')
    number = card('Ask', '(s)', 'Calculator has been idle for 20 min and holds 80 MB. Close it?')
    got = answer_of(number)
    check('6. you answered the question', got in ('close', 'not-now', 'never'), f'answer: {got}')
    ask('6. Did the keyboard move only when you asked, and return on Escape?')


def looks(number, text, question):
    pause(f'{number}. {text}')
    shown = card('Notice', '(su)', 'Closing Calculator · frees 80 MB', 12)
    answer_of(shown, 20)
    ask(f'{number}. {question}')


def step8(w):
    looks(8, 'Move your window to the second monitor and click in it.',
          'Did the card appear on the primary monitor?')


def step9(w):
    looks(9, 'In Settings → Displays set Scale to 200% (skip if not offered).',
          'Was the card complete and readable?')


def step10(w):
    looks(10, 'Set Displays back, then turn Animations off (Settings → Accessibility).',
          'Was there a number only, with no moving line?')
    pause('Turn Animations back on.')


class Windows:
    """The two throwaway windows the steps share, opened when first needed."""

    def __init__(self):
        self._editor = self._other = None

    def editor(self):
        self._editor = self._editor or open_window(['gedit', '--standalone', f'{W}/{MARKER}.txt'])
        return self._editor

    def other(self):
        self._other = self._other or open_window(['gedit', '--standalone', f'{W}/other.txt'])
        return self._other


STEPS = {1: step1, 2: step2, 3: step3, 5: step5, 6: step6, 7: step7, 8: step8, 9: step9,
         10: step10, 11: step11}
AUTOMATIC = {2, 3, 7, 11}


def main(chosen):
    # Closing the terminal or a plain kill must clean up like Ctrl+C does.
    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, lambda *_: sys.exit(1))
    monitor = agorpad = None
    try:
        if not os.path.exists(AGORPAD):
            sys.exit(f'No test build at {AGORPAD}')
        os.makedirs(W, exist_ok=True)
        subprocess.run(['systemctl', '--user', 'stop', 'agorpad'], stderr=subprocess.DEVNULL)
        monitor = subprocess.Popen(['dbus-monitor', '--session', "interface='org.cax.Agorpa1'"],
                                   stdout=open(W + '/traffic.txt', 'w'))
        log = open(W + '/agorpad.log', 'w')
        agorpad = subprocess.Popen([AGORPAD, '--service'], stdout=log, stderr=log)
        if AUTOMATIC & set(chosen):
            test_extension(True)
            if not wait(state, 15):
                sys.exit('The test extension did not start. Run tests/real/install.sh and try '
                         'again; if it still does not, log out and in first.')
        if not wait(lambda: agorpa('Windows') is not None, 30):
            sys.exit('The test build of agorpad did not answer. See target/wp5/real/agorpad.log')
        # A window of our own, which only a connected helper can report.
        windows = Windows()
        windows.other()
        for number in chosen:
            STEPS[number](windows)
    finally:
        # A second Ctrl+C must not interrupt the cleanup.
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        for p in opened + [agorpad, monitor]:
            if p:
                p.terminate()
        remove_test_extension()
    errors = [l for l in journal().splitlines()
              if re.search('JS ERROR|JS WARNING|CRITICAL', l) and 'agorpa' in l.lower()]
    check('no helper errors in the GNOME Shell journal', not errors)
    seen = open(W + '/traffic.txt', 'rb').read() + open(W + '/agorpad.log', 'rb').read() + journal().encode()
    check('the marker (a window title and document text) is in no traffic or log', MARKER.encode() not in seen)
    failed = [w for w, ok in results if not ok]
    print(f'\n{len(results) - len(failed)} passed, {len(failed)} failed')
    for what in failed:
        print('  failed:', what)
    sys.exit(1 if failed else 0)


chosen = [int(a) for a in sys.argv[1:]] or list(STEPS)
if set(chosen) - set(STEPS):
    sys.exit(f'Steps are {sorted(STEPS)} (4 is part of 3).')
main(chosen)
