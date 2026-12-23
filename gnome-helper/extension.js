// AGORPA's desktop helper for GNOME Shell 42. It reports and shows; agorpad decides.
// It never reads a window's title, and it offers no D-Bus methods: it only obeys
// signals from whoever owns org.cax.Agorpa1.
const { Gio, GLib, Meta, Pango, Shell, St, Clutter } = imports.gi;
const Main = imports.ui.main;
const PanelMenu = imports.ui.panelMenu;
const PopupMenu = imports.ui.popupMenu;
const ExtensionUtils = imports.misc.extensionUtils;

const NAME = 'org.cax.Agorpa1';
const PATH = '/org/cax/Agorpa1';
// A window focused this recently is never closed, whatever agorpad was told.
const RECENT_US = 60 * 1000 * 1000;
const CLOSE_WAIT_S = 10;
const ASK_SECONDS = 60;
const LEVELS = { calm: 'Calm', full: 'Getting full', critical: 'Critical' };

// What a card may draw: a launcher ID, or "tab" or "service". Anything else is no icon.
function cardIconId(sent) {
    return typeof sent === 'string' && /^[A-Za-z0-9._+-]{1,128}$/.test(sent) ? sent : '';
}

// The app's own icon from its launcher (GNOME finds it, SVG included), else a plain one.
function cardIcon(id) {
    let gicon = null;
    if (id.endsWith('.desktop'))
        gicon = Shell.AppSystem.get_default().lookup_app(id)?.get_icon() ?? null;
    if (!gicon) {
        const name = id === 'tab' ? 'web-browser-symbolic'
            : id === 'service' ? 'system-run-symbolic' : 'application-x-executable-symbolic';
        gicon = new Gio.ThemedIcon({ name });
    }
    return new St.Icon({ gicon, icon_size: 32, y_align: Clutter.ActorAlign.CENTER });
}

function normalWindows() {
    return global.get_window_actors()
        .map(a => a.meta_window)
        .filter(w => w.get_window_type() === Meta.WindowType.NORMAL);
}

// A dialog counts as part of the window it belongs to.
function owner(window) {
    while (window && window.get_transient_for())
        window = window.get_transient_for();
    return window;
}

function appId(window) {
    const id = Shell.WindowTracker.get_default().get_window_app(window)?.get_id() ?? '';
    return id.endsWith('.desktop') ? id : '';
}

class Helper {
    constructor() {
        this.dir = ExtensionUtils.getCurrentExtension().dir;
        this.settings = ExtensionUtils.getSettings();
        this.bus = Gio.DBus.session;
        this.agorpad = null;
        this.connections = [];
        this.sources = new Set();
        this.closing = new Map();
        this.card = null;
        // A card is being held back by fullscreen or Do Not Disturb.
        this.waiting = false;
        this.banners = new Gio.Settings({ schema_id: 'org.gnome.desktop.notifications' });
        this.current = 0;
        // Before this was running nothing is known, so every window counts as recent.
        this.started = GLib.get_monotonic_time();
        this.focusedAt = new Map();

        this.button = new PanelMenu.Button(0.0, 'AGORPA', false);
        this.icon = new St.Icon({ style_class: 'system-status-icon' });
        this.button.add_child(this.icon);
        this.status = new PopupMenu.PopupMenuItem('', { reactive: false });
        this.button.menu.addMenuItem(this.status);
        // The way to turn acting off without a terminal. Off unless it was turned on.
        this.acting = new PopupMenu.PopupSwitchMenuItem('Acting: ask me, then close', false);
        this.acting.connect('toggled', (item, on) => this.setActing(on));
        this.button.menu.addMenuItem(this.acting);
        // Asks agorpad to look for what can be freed now; it answers in words and asks by card.
        this.room = new PopupMenu.PopupMenuItem('Make room now');
        this.room.connect('activate', () => this.makeRoom());
        this.button.menu.addMenuItem(this.room);
        // Opens the window. The launcher file is installed with AGORPA; without it nothing happens.
        const open = new PopupMenu.PopupMenuItem('Open AGORPA');
        open.connect('activate', () => this.openWindow());
        this.button.menu.addMenuItem(open);
        this.button.menu.connect('open-state-changed', (menu, open) => open && this.refresh());
        Main.panel.addToStatusArea('agorpa', this.button);
        this.showGone();

        this.connect(global.display, 'notify::focus-window', () => {
            this.focusChanged();
            this.fullscreenChanged();
        });
        this.connect(global.display, 'in-fullscreen-changed', () => this.fullscreenChanged());
        // Do Not Disturb is the notification banners being off.
        this.connect(this.banners, 'changed::show-banners', () => this.fullscreenChanged());
        this.connect(global.display, 'window-entered-monitor', () => this.fullscreenChanged());
        this.connect(Shell.WindowTracker.get_default(), 'tracked-windows-changed',
            () => this.later(200, 'windows', () => this.reportWindows()));

        this.signal = this.bus.signal_subscribe(NAME, NAME, null, PATH, null, Gio.DBusSignalFlags.NONE,
            (bus, sender, path, iface, name, params) => this.onSignal(sender, name, params.deepUnpack()));
        this.watch = Gio.bus_watch_name(Gio.BusType.SESSION, NAME, Gio.BusNameWatcherFlags.NONE,
            (bus, name, unique) => this.appeared(unique),
            () => this.vanished());
    }

    makeRoom() {
        // The answer can take a few seconds: it comes from the next look at the programs.
        this.status.label.text = 'Looking…';
        this.call('MakeRoom', null, reply => {
            this.status.label.text = String(reply.deepUnpack()[0]).slice(0, 160);
            this.later(10000, 'room-note', () => this.refresh());
        }, why => {
            this.debug(`make room: ${why}`);
            this.refresh();
        }, 15000);
    }

    openWindow() {
        try {
            Gio.DesktopAppInfo.new('org.cax.Agorpa.desktop')?.launch([], null);
        } catch (e) {
            this.debug(`window did not open: ${e.message}`);
        }
    }

    debug(message) {
        if (this.settings.get_boolean('debug'))
            log(`agorpa: ${message}`);
    }

    connect(object, signal, handler) {
        this.connections.push([object, object.connect(signal, handler)]);
    }

    // One pending timer per key; all are removed when the extension is disabled.
    later(milliseconds, key, run) {
        for (const source of this.sources) {
            if (source.key === key)
                this.cancel(source);
        }
        const source = { key };
        source.id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, milliseconds, () => {
            this.sources.delete(source);
            run();
            return GLib.SOURCE_REMOVE;
        });
        this.sources.add(source);
        return source;
    }

    cancel(source) {
        if (this.sources.delete(source))
            GLib.source_remove(source.id);
    }

    call(method, parameters, then = null, failed = null, timeout = 2000) {
        if (!this.agorpad)
            return;
        this.bus.call(this.agorpad, PATH, NAME, method, parameters, null,
            Gio.DBusCallFlags.NO_AUTO_START, timeout, null, (bus, result) => {
                try {
                    const reply = bus.call_finish(result);
                    then?.(reply);
                } catch (error) {
                    const why = Gio.DBusError.get_remote_error(error) ?? 'no reply';
                    // agorpad stopping or restarting is expected; the icon says so.
                    if (failed || /\.(NameHasNoOwner|ServiceUnknown|NoReply)$/.test(why))
                        failed ? failed(why) : this.debug(`${method}: agorpad is away`);
                    else
                        log(`agorpa: ${method} failed: ${why}`);
                }
            });
    }

    appeared(unique) {
        this.agorpad = unique;
        this.call('HelperHello', null);
        this.reportWindows();
        this.focusChanged();
        this.refresh();
    }

    vanished() {
        this.agorpad = null;
        this.showGone();
    }

    onSignal(sender, name, args) {
        // A signal can be sent straight to us by anyone; only agorpad is obeyed.
        if (sender !== this.agorpad)
            return;
        if (name === 'CloseWindow')
            this.close(...args);
        else if (name === 'ShowNotice')
            this.showCard({ kind: 'notice', id: args[0], text: args[1], seconds: args[2],
                icon: cardIconId(args[3]) });
        else if (name === 'ShowAsk')
            this.showCard({ kind: 'ask', id: args[0], text: args[1],
                // Only these labels; anything else is the usual one.
                yes: ['Sleep it', 'Stop it'].includes(args[2]) ? args[2] : 'Close it',
                icon: cardIconId(args[3]) });
        else if (name === 'LevelChanged')
            this.refresh();
    }

    // Top bar

    setLevel(level) {
        const name = level in LEVELS ? level : 'calm';
        this.icon.gicon = Gio.icon_new_for_string(
            this.dir.get_child('icons').get_child(`agorpa-${name}-symbolic.svg`).get_path());
        this.icon.opacity = 255;
    }

    showGone() {
        this.setLevel('calm');
        this.icon.opacity = 100;
        // systemd brings agorpad back within seconds after a crash; if it has not
        // come back by then, it was stopped on purpose.
        this.status.label.text = 'AGORPA is starting';
        this.acting.setSensitive(false);
        this.later(8000, 'gone-is-off', () => {
            if (!this.agorpad)
                this.status.label.text = 'AGORPA is off';
        });
    }

    setActing(on) {
        this.call('SetActing', new GLib.Variant('(b)', [on]), () => {}, why => {
            this.debug(`acting switch not saved: ${why}`);
            this.refresh();
        });
        // Off means off now: a card still on screen is withdrawn, so a late click does nothing.
        if (!on && this.card)
            this.finish('postponed');
    }

    refresh() {
        this.call('GetStatus', null, reply => {
            const status = reply.recursiveUnpack()[0];
            const gb = mb => (mb / 1024).toFixed(1);
            this.setLevel(status.level);
            this.acting.setSensitive(true);
            this.acting.setToggleState(status.acting === true);
            this.status.label.text = this.waiting ? 'Memory full, waiting' :
                `${LEVELS[status.level] ?? ''} · ` +
                `${gb(status.total_mb - status.available_mb)} of ${gb(status.total_mb)} GB used`;
            // Just started: LevelChanged follows the first scan.
        }, why => this.debug(`no status yet: ${why}`));
    }

    // Reports

    reportWindows() {
        const list = normalWindows().map(w => [w.get_id(), Math.max(w.get_pid(), 0), appId(w)]);
        this.call('ReportWindows', new GLib.Variant('(a(tus))', [list]));
    }

    focusChanged() {
        const now = GLib.get_monotonic_time();
        // The window being left was in use until this moment.
        if (this.current)
            this.focusedAt.set(this.current, now);
        const window = owner(global.display.focus_window);
        this.current = window ? window.get_id() : 0;
        if (window)
            this.focusedAt.set(this.current, now);
        const id = this.current;
        const report = [id, window ? Math.max(window.get_pid(), 0) : 0, window ? appId(window) : ''];
        const input = window ? window.get_user_time() : 0;
        this.call('ReportFocus', new GLib.Variant('(tus)', report), () => {
            const since = Math.floor(GLib.get_monotonic_time() / 1000) % 2 ** 32 - input;
            if (id)
                this.debug(`focus ${id} reached agorpad ${since} ms after input`);
        });
    }

    // Close

    close(id, pid) {
        const result = outcome => {
            this.debug(`close ${id} ${outcome}`);
            this.call('CloseResult', new GLib.Variant('(ts)', [id, outcome]));
        };
        const window = normalWindows().find(w => w.get_id() === id);
        if (!window)
            return result('gone');
        if (window.get_pid() !== pid)
            return result('refused-changed');
        if (this.current === id || owner(global.display.focus_window)?.get_id() === id)
            return result('refused-focused');
        if (GLib.get_monotonic_time() - (this.focusedAt.get(id) ?? this.started) < RECENT_US)
            return result('refused-recent');
        if (this.closing.has(id))
            return undefined;
        const gone = window.connect('unmanaged', () => {
            this.cancel(this.closing.get(id).timer);
            this.closing.delete(id);
            result('closed');
        });
        // A save dialog, or an app that ignores the request: leave it alone.
        const timer = this.later(CLOSE_WAIT_S * 1000, `close ${id}`, () => {
            window.disconnect(gone);
            this.closing.delete(id);
            result('still-open');
        });
        this.closing.set(id, { window, gone, timer });
        result('asked');
        // The same request as clicking the window's X.
        window.delete(global.get_current_time());
        return undefined;
    }

    // Cards

    answer(id, answer) {
        this.debug(`card ${id} ${answer}`);
        this.call('CardAnswer', new GLib.Variant('(us)', [id, answer]));
    }

    // Cards keep away from fullscreen: on the primary screen, where they appear, or on
    // the screen of the window in use, which is where the user is looking.
    fullscreen() {
        const window = global.display.focus_window;
        return [Main.layoutManager.primaryIndex, window ? window.get_monitor() : -1]
            .some(i => i >= 0 && global.display.get_monitor_in_fullscreen(i));
    }

    // Fullscreen and Do Not Disturb both mean: do not interrupt.
    held() {
        return !this.banners.get_boolean('show-banners') || this.fullscreen();
    }

    setWaiting(waiting) {
        this.waiting = waiting;
        if (this.button.menu.isOpen)
            this.refresh();
    }

    showCard(card) {
        if (this.card) {
            this.answer(card.id, 'busy');
            return;
        }
        this.card = card;
        if (!this.held())
            this.present();
        else if (card.kind === 'notice')
            // No notice can be shown, so nothing may close.
            this.finish('postponed');
        else
            // An ask card waits until fullscreen or Do Not Disturb ends.
            this.setWaiting(true);
    }

    fullscreenChanged() {
        const held = this.held();
        if (!held && this.waiting)
            this.setWaiting(false);
        if (!this.card)
            return;
        if (!held) {
            if (!this.card.actor)
                this.present();
        } else if (this.card.kind === 'notice') {
            this.finish('postponed');
        } else {
            this.hide();
            this.setWaiting(true);
        }
    }

    makeButton(label, style, onClick) {
        // Not focusable until the keyboard is asked for, so a click moves no focus.
        const button = new St.Button({ label, style_class: style, can_focus: false, reactive: true });
        button.connect('clicked', onClick);
        return button;
    }

    present() {
        const card = this.card;
        card.actor = new St.BoxLayout({ vertical: true, style_class: 'agorpa-card', reactive: true });
        const text = new St.Label({ text: card.text.slice(0, 200), x_expand: true });
        text.clutter_text.line_wrap = true;
        text.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        card.buttons = [];

        if (card.kind === 'notice') {
            const left = new St.BoxLayout({ vertical: true, x_expand: true });
            const count = new St.Label({ text: `${card.seconds} s`, style_class: 'agorpa-seconds' });
            left.add_child(text);
            left.add_child(count);
            const row = new St.BoxLayout({ style_class: 'agorpa-row' });
            row.add_child(cardIcon(card.icon));
            row.add_child(left);
            card.buttons.push(this.makeButton('Stop', 'agorpa-stop', () => this.finish('stopped')));
            row.add_child(card.buttons[0]);
            card.actor.add_child(row);
            const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
            const track = new St.BoxLayout({ style_class: 'agorpa-track' });
            const line = new St.Widget({ style_class: 'agorpa-line', width: 360 * scale });
            track.add_child(line);
            // Reduce motion: the number alone carries the countdown.
            track.visible = St.Settings.get().enable_animations;
            card.actor.add_child(track);
            const end = GLib.get_monotonic_time() + card.seconds * 1e6;
            card.tick = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
                const remaining = (end - GLib.get_monotonic_time()) / 1e6;
                if (remaining <= 0) {
                    card.tick = 0;
                    this.finish('expired');
                    return GLib.SOURCE_REMOVE;
                }
                count.text = `${Math.ceil(remaining)} s`;
                line.width = Math.round(360 * scale * remaining / card.seconds);
                return GLib.SOURCE_CONTINUE;
            });
        } else {
            const head = new St.BoxLayout({ style_class: 'agorpa-row' });
            head.add_child(cardIcon(card.icon));
            head.add_child(text);
            card.actor.add_child(head);
            const row = new St.BoxLayout({ style_class: 'agorpa-row' });
            for (const [label, answer, style] of [
                [card.yes ?? 'Close it', 'close', 'agorpa-button agorpa-primary'],
                ['Not now', 'not-now', 'agorpa-button'],
                ['Never close this', 'never', 'agorpa-button'],
            ]) {
                const button = this.makeButton(label, style, () => this.finish(answer));
                card.buttons.push(button);
                row.add_child(button);
            }
            card.actor.add_child(row);
            card.timer = this.later(ASK_SECONDS * 1000, 'ask', () => this.finish('timeout'));
        }

        card.actor.connect('key-press-event', (actor, event) => this.onKey(event.get_key_symbol()));

        // Always on the primary monitor, under the top bar.
        Main.layoutManager.addChrome(card.actor);
        const monitor = Main.layoutManager.primaryMonitor;
        const [, width] = card.actor.get_preferred_width(-1);
        // Without the height at this width, wrapped text is cut off.
        card.actor.set_size(width, card.actor.get_preferred_height(width)[1]);
        card.actor.set_position(monitor.x + Math.floor((monitor.width - width) / 2),
            monitor.y + Main.panel.height + 8);

        const action = Main.wm.addKeybinding('stop-shortcut', this.settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT, Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW,
            () => card.kind === 'notice' ? this.finish('stopped') : this.takeKeyboard());
        card.bound = action !== Meta.KeyBindingAction.NONE;
        if (!card.bound)
            log('agorpa: the shortcut could not be registered');
        this.debug(`card ${card.id} shown`);
    }

    // While the card has the keyboard. Enter and Space press the focused button.
    onKey(key) {
        if (key === Clutter.KEY_Escape) {
            this.releaseKeyboard();
            return Clutter.EVENT_STOP;
        }
        const back = key === Clutter.KEY_ISO_Left_Tab || key === Clutter.KEY_Left;
        if (!back && key !== Clutter.KEY_Tab && key !== Clutter.KEY_Right)
            return Clutter.EVENT_PROPAGATE;
        const buttons = this.card.buttons;
        const at = buttons.indexOf(global.stage.get_key_focus());
        buttons[(at + (back ? buttons.length - 1 : 1)) % buttons.length].grab_key_focus();
        return Clutter.EVENT_STOP;
    }

    // Only on request: the card takes the keyboard until answered or Escape.
    takeKeyboard() {
        const card = this.card;
        if (!card?.actor || card.grab)
            return;
        card.buttons.forEach(b => (b.can_focus = true));
        card.grab = Main.pushModal(card.actor, { actionMode: Shell.ActionMode.SYSTEM_MODAL });
        card.buttons[0].grab_key_focus();
        this.debug(`card ${card.id} has the keyboard`);
    }

    releaseKeyboard() {
        const card = this.card;
        if (!card?.grab)
            return;
        Main.popModal(card.grab);
        card.grab = null;
        card.buttons.forEach(b => (b.can_focus = false));
    }

    // Removes what is on screen. The card itself may still be waiting.
    hide() {
        const card = this.card;
        if (!card?.actor)
            return;
        this.releaseKeyboard();
        if (card.tick)
            GLib.source_remove(card.tick);
        card.tick = 0;
        if (card.timer)
            this.cancel(card.timer);
        if (card.bound)
            Main.wm.removeKeybinding('stop-shortcut');
        card.bound = false;
        Main.layoutManager.removeChrome(card.actor);
        card.actor.destroy();
        card.actor = null;
    }

    finish(answer) {
        const card = this.card;
        // Already finished (a Stop and the end of the countdown together): once only.
        if (!card)
            return;
        this.hide();
        this.card = null;
        // A postponed notice leaves "waiting" on, for as long as it is held back.
        this.setWaiting(answer === 'postponed' && this.held());
        this.answer(card.id, answer);
    }

    destroy() {
        // Gone before its countdown ended, so nothing may close.
        if (this.card)
            this.finish('postponed');
        this.call('HelperGone', null);
        this.agorpad = null;
        Gio.bus_unwatch_name(this.watch);
        this.bus.signal_unsubscribe(this.signal);
        for (const [object, id] of this.connections)
            object.disconnect(id);
        for (const { window, gone } of this.closing.values())
            window.disconnect(gone);
        for (const source of [...this.sources])
            this.cancel(source);
        this.button.destroy();
    }
}

let helper = null;

function init() {}

function enable() {
    helper = new Helper();
}

function disable() {
    helper.destroy();
    helper = null;
}
