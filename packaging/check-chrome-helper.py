#!/usr/bin/env python3
"""Checks an installed unpacked Chrome helper against the checkout: same files, the pinned
extension ID, and a native-messaging manifest that accepts that ID and no other.
Usage: python3 -I packaging/check-chrome-helper.py <installed helper folder> <host manifest>"""
import base64, hashlib, json, pathlib, sys

ID = "jhbcpkmlbhnkcpdnfjjpfabgmhamdnjo"  # changing it breaks every user's setup
source = pathlib.Path(__file__).resolve().parent.parent / "chrome-helper"


def problems(helper, host_manifest):
    bad = [f"{name} is missing or differs from the checkout"
           for name in ("manifest.json", "background.js", "extension.id")
           if not (helper / name).is_file() or (helper / name).read_bytes() != (source / name).read_bytes()]
    if bad:
        return bad
    manifest = json.loads((helper / "manifest.json").read_text(encoding="utf-8"))
    digest = hashlib.sha256(base64.b64decode(manifest.get("key", ""))).hexdigest()[:32]
    got = "".join(chr(ord("a") + int(c, 16)) for c in digest)
    if got != ID or (helper / "extension.id").read_text().strip() != ID:
        bad.append(f"the helper's ID is {got}, not {ID}")
    if "update_url" in manifest:
        bad.append("an unpacked helper must not have update_url")
    origins = json.loads(host_manifest.read_text(encoding="utf-8"))["allowed_origins"]
    if origins != [f"chrome-extension://{ID}/"]:
        bad.append(f"the host accepts {origins}")
    return bad


if __name__ == "__main__":
    found = problems(pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]))
    for line in found:
        print(f"chrome helper: {line}")
    sys.exit(1 if found else 0)
