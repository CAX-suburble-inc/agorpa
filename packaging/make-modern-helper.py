#!/usr/bin/env python3 -I
"""Makes the GNOME 45+ version of the helper from the GNOME 42 one.

The two differ only in how a shell extension is loaded (ES modules instead of `imports`),
so the code is written once and rewritten here. Every rewrite must match exactly once,
so a change to the source that breaks one stops the build instead of shipping wrong code.

Usage: make-modern-helper.py <helper|driver> <source folder> <output folder> [uuid]
"""
import json, pathlib, shutil, sys

kind, src, out = sys.argv[1], pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3])
uuid = sys.argv[4] if len(sys.argv) > 4 else None
# 46 (Ubuntu 24.04) and 50 (26.04) are tested; 47 to 49 are the releases between them.
shell_versions = ["46", "47", "48", "49", "50"]

def swap(text, old, new):
    assert text.count(old) == 1, f"expected exactly one: {old[:60]!r}, found {text.count(old)}"
    return text.replace(old, new)

text = (src / "extension.js").read_text()
if kind == "helper":
    text = swap(text, "// AGORPA's desktop helper for GNOME Shell 42.", "// AGORPA's desktop helper for GNOME Shell 45 and later. GENERATED from the GNOME 42 one by\n// packaging/make-modern-helper.py: change gnome-helper/extension.js, not this.")
    text = swap(text, """const { Gio, GLib, Meta, Pango, Shell, St, Clutter } = imports.gi;
const Main = imports.ui.main;
const PanelMenu = imports.ui.panelMenu;
const PopupMenu = imports.ui.popupMenu;
const ExtensionUtils = imports.misc.extensionUtils;
""", """import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import { Extension } from 'resource:///org/gnome/shell/extensions/extension.js';
""")
    text = swap(text, "    constructor() {\n        this.dir = ExtensionUtils.getCurrentExtension().dir;\n        this.settings = ExtensionUtils.getSettings();",
                      "    constructor(extension) {\n        this.dir = extension.dir;\n        this.settings = extension.getSettings();")
    tail = text.index("let helper = null;")
    text = text[:tail] + """let helper = null;

export default class AgorpaExtension extends Extension {
    enable() {
        helper = new Helper(this);
    }

    disable() {
        helper.destroy();
        helper = null;
    }
}
"""
else:  # the test-only driver
    text = swap(text, "const { Clutter, Gio, GLib, St } = imports.gi;\nconst Main = imports.ui.main;\n",
                "import Clutter from 'gi://Clutter';\nimport Gio from 'gi://Gio';\nimport GLib from 'gi://GLib';\nimport St from 'gi://St';\nimport * as Main from 'resource:///org/gnome/shell/ui/main.js';\nimport { Extension } from 'resource:///org/gnome/shell/extensions/extension.js';\n")
    text = swap(text, "Clutter.get_default_backend().get_default_seat()", "(Clutter.get_default_backend?.() ?? global.stage.context.get_backend()).get_default_seat()")
    tail = text.index("function init() {}")
    body = text[tail:]
    body = swap(body, "function init() {}\n\nfunction enable() {", "export default class DriverExtension extends Extension {\n  enable() {")
    body = swap(body, "}\n\nfunction disable() {", "}\n\n  disable() {")
    text = text[:tail] + body.rstrip() + "\n}\n"

meta = json.loads((src / "metadata.json").read_text())
meta["shell-version"] = shell_versions
if uuid:
    meta["uuid"] = uuid
shutil.rmtree(out, ignore_errors=True)
shutil.copytree(src, out)
(out / "extension.js").write_text(text)
(out / "metadata.json").write_text(json.dumps(meta, indent=2) + "\n")
