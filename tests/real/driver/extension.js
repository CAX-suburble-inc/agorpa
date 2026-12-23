// TEST ONLY, never shipped. Lets the real-session test arrange windows. It runs in a
// real session, where any program of this user can call it, so it cannot type, click
// or close an app: it activates, moves and fullscreens windows, cancels a save dialog
// and presses "Not now" on AGORPA's card.
const { Gio } = imports.gi;
const Main = imports.ui.main;

const IFACE = `<node><interface name="org.cax.AgorpaTest">
  <method name="Activate"><arg type="t" direction="in"/></method>
  <method name="ToMonitor"><arg type="t" direction="in"/><arg type="i" direction="in"/></method>
  <method name="Fullscreen"><arg type="t" direction="in"/><arg type="b" direction="in"/></method>
  <method name="CancelDialog"><arg type="t" direction="in"/></method>
  <method name="NotNow"/>
  <method name="State"><arg type="s" direction="out"/></method>
</interface></node>`;

let dbus = null;

const windows = () => global.get_window_actors().map(a => a.meta_window);
const byId = id => windows().find(w => w.get_id() === Number(id));
const card = () => Main.layoutManager.uiGroup.get_children().find(a => a.style_class === 'agorpa-card');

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

const service = {
    Activate(id) {
        byId(id)?.activate(global.get_current_time());
    },
    ToMonitor(id, monitor) {
        byId(id)?.move_to_monitor(monitor);
    },
    Fullscreen(id, on) {
        if (on)
            byId(id)?.make_fullscreen();
        else
            byId(id)?.unmake_fullscreen();
    },
    // Closing a dialog is its Cancel.
    CancelDialog(parent) {
        windows().filter(w => w.get_transient_for()?.get_id() === Number(parent))
            .forEach(w => w.delete(global.get_current_time()));
    },
    NotNow() {
        const actor = card();
        if (actor)
            find(actor, a => a.label === 'Not now')?.emit('clicked', 1);
    },
    State() {
        const shown = card();
        return JSON.stringify({
            primary: Main.layoutManager.primaryIndex,
            monitors: Main.layoutManager.monitors.length,
            card: shown ? Main.layoutManager.findIndexForActor(shown) : null,
            windows: windows().map(w => ({
                id: w.get_id(), monitor: w.get_monitor(), fullscreen: w.is_fullscreen(),
                parent: w.get_transient_for()?.get_id() ?? 0,
            })),
        });
    },
};

function init() {}

function enable() {
    dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, service);
    dbus.export(Gio.DBus.session, '/org/cax/AgorpaTest');
}

function disable() {
    dbus.unexport();
    dbus = null;
}
