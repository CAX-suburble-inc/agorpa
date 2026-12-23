// TEST ONLY. Lets a test click, type and look, inside a headless test session.
// Never install this in a real session.
const { Clutter, Gio, GLib, St } = imports.gi;
const Main = imports.ui.main;

const IFACE = `<node><interface name="org.cax.TestDriver">
  <method name="Click"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="Keys"><arg type="au" direction="in"/></method>
  <method name="Fullscreen"><arg type="t" direction="in"/><arg type="b" direction="in"/></method>
  <method name="Place"><arg type="t" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="OpenMenu"><arg type="b" direction="in"/></method>
  <method name="ToggleActing"/>
  <method name="MakeRoom"/>
  <method name="Look"><arg type="s" direction="out"/></method>
</interface></node>`;

let dbus = null, keyboard = null, pointer = null;

const later = ms => new Promise(done => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => { done(); return false; }));
const now = () => GLib.get_monotonic_time();
const windows = () => global.get_window_actors().map(a => a.meta_window);
const byId = id => windows().find(w => w.get_id() === Number(id));
const centre = actor => {
    const [x, y] = actor.get_transformed_position();
    const [w, h] = actor.get_transformed_size();
    return [Math.round(x + w / 2), Math.round(y + h / 2)];
};

function find(actor, test) {
    if (test(actor))
        return actor;
    for (const child of actor.get_children()) {
        const found = find(child, test);
        if (found)
            return found;
    }
    return null;
}

function look() {
    const card = Main.layoutManager.uiGroup.get_children().find(a => a.style_class === 'agorpa-card');
    let seen = null;
    // Not before GNOME has laid it out.
    if (card && card.has_allocation()) {
        const buttons = [];
        const collect = a => {
            if (a.constructor.name.includes('Button'))
                buttons.push({ label: a.label, at: centre(a), focused: global.stage.get_key_focus() === a });
            a.get_children().forEach(collect);
        };
        collect(card);
        const [x, y] = card.get_transformed_position();
        const [width, height] = card.get_transformed_size();
        const track = find(card, a => a.style_class === 'agorpa-track');
        seen = { x, y, width, height, needs: card.get_preferred_height(width)[1], buttons,
            line: track ? track.visible : null,
            // GNOME 46 and later turn animations off on software rendering, as in a container.
            animations: St.Settings.get().enable_animations };
    }
    const panel = Main.panel.statusArea.agorpa;
    const primary = Main.layoutManager.primaryMonitor;
    return JSON.stringify({
        card: seen,
        status: panel ? panel.menu._getMenuItems()[0].label.text : null,
        acting: panel ? panel.menu._getMenuItems()[1].state : null,
        overview: Main.overview.visible,
        monitors: Main.layoutManager.monitors.length,
        primary: [primary.x, primary.y, primary.width, primary.height],
        focus: global.display.focus_window?.get_id() ?? 0,
        windows: windows().map(w => {
            const r = w.get_frame_rect();
            return { id: w.get_id(), pid: w.get_pid(), type: w.get_window_type(),
                parent: w.get_transient_for()?.get_id() ?? 0, x: r.x, y: r.y, w: r.width, h: r.height };
        }),
    });
}

const service = {
    Click(x, y) {
        (async () => {
            pointer.notify_absolute_motion(now(), x, y);
            await later(150);
            pointer.notify_button(now(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState.PRESSED);
            pointer.notify_button(now(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState.RELEASED);
        })();
    },
    // Pressed in order and released in reverse: one key, or a shortcut.
    Keys(values) {
        for (const v of values)
            keyboard.notify_keyval(now(), v, Clutter.KeyState.PRESSED);
        for (const v of [...values].reverse())
            keyboard.notify_keyval(now(), v, Clutter.KeyState.RELEASED);
    },
    Fullscreen(id, on) {
        if (on)
            byId(id).make_fullscreen();
        else
            byId(id).unmake_fullscreen();
    },
    Place(id, x, y, width, height) {
        byId(id).move_resize_frame(true, x, y, width, height);
    },
    OpenMenu(open) {
        const menu = Main.panel.statusArea.agorpa.menu;
        if (open)
            menu.open();
        else
            menu.close();
    },
    ToggleActing() {
        Main.panel.statusArea.agorpa.menu._getMenuItems()[1].toggle();
    },
    MakeRoom() {
        Main.panel.statusArea.agorpa.menu._getMenuItems()[2].activate(null);
    },
    Look: look,
};

function init() {}

function enable() {
    const seat = Clutter.get_default_backend().get_default_seat();
    keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, service);
    dbus.export(Gio.DBus.session, '/org/cax/TestDriver');
    later(1500).then(() => Main.overview.hide());
}

function disable() {
    dbus.unexport();
    keyboard = pointer = dbus = null;
}
