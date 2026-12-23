#!/usr/bin/env python3 -I
"""Builds the zip to upload to the Chrome Web Store: chrome-helper/ without the development
`key` (the store gives the item its own ID; copy that key back afterwards so IDs match).
Usage: packaging/chrome-store-zip.py [out folder, default target/store]"""
import json, pathlib, sys, zipfile

root = pathlib.Path(__file__).resolve().parent.parent
src = root / "chrome-helper"
out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else root / "target/store")
out.mkdir(parents=True, exist_ok=True)

manifest = json.loads((src / "manifest.json").read_text())
manifest.pop("key", None)
# The two permissions are the whole promise on the listing: fail if one is added.
assert sorted(manifest["permissions"]) == ["nativeMessaging", "tabs"], manifest["permissions"]
assert "host_permissions" not in manifest and "content_scripts" not in manifest
name = f"agorpa-chrome-helper-{manifest['version']}.zip"
with zipfile.ZipFile(out / name, "w", zipfile.ZIP_DEFLATED) as z:
    for path, data in (("manifest.json", json.dumps(manifest, indent=2) + "\n"),
                       ("background.js", (src / "background.js").read_text())):
        info = zipfile.ZipInfo(path, (2026, 1, 1, 0, 0, 0))  # same bytes every time
        info.external_attr = 0o644 << 16
        z.writestr(info, data, zipfile.ZIP_DEFLATED)
print(out / name)
