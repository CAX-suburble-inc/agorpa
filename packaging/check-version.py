#!/usr/bin/env python3
"""One version number for the whole product: `[workspace.package] version` in the root Cargo.toml.

  python3 -I packaging/check-version.py                 check that everything agrees
  python3 -I packaging/check-version.py --tag v0.1.0    ...and that a pushed git tag matches too (or v0.1.0-rc1)
  python3 -I packaging/check-version.py --set 0.2.0     write the new number everywhere (see bump-version.sh)

Rules are in docs/release/versioning.md. Exit status 0 = consistent, 1 = something disagrees.
"""
import argparse
import json
import re
import sys
from pathlib import Path

SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$")
DOC_MARK = re.compile(r"(Current version: `)([^`]+)(`)")


def parse(v):
    m = SEMVER.match(v)
    if not m:
        raise SystemExit(f"version {v!r} is not MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-rc.N")
    return m


def chrome(v):
    """Chrome wants 1-4 dot-separated integers: 0.1.0-rc.1 -> 0.1.0.1, 0.1.0 stays 0.1.0."""
    m = parse(v)
    return ".".join(m.group(i) for i in (1, 2, 3)) + (f".{m.group(4)}" if m.group(4) else "")


def deb(v):
    """Debian sorts 0.1.0~rc.1 before 0.1.0, as a release candidate should."""
    return v.replace("-", "~")


CARGO_VERSION = re.compile(r'(?ms)(^\[workspace\.package\].*?^version = ")([^"]*)(")')
DEB_NAME = re.compile(r"(agorpa_)(\d[^_\s]*)(_amd64\.deb)")


def cargo_version(root):
    m = CARGO_VERSION.search((root / "Cargo.toml").read_text())
    if not m:
        raise SystemExit("no [workspace.package] version in Cargo.toml")
    return m.group(2)


def workspace_names(root):
    names = []
    for toml in sorted((root / "crates").glob("*/Cargo.toml")):
        text = toml.read_text()
        m = re.search(r'(?m)^name = "([^"]+)"', text)
        names.append((toml, m.group(1) if m else toml.parent.name, text))
    return names


LOCK_BLOCK = re.compile(r'(\[\[package\]\]\nname = "([^"]+)"\nversion = ")([^"]*)(")')


def lock_fix(text, names, version):
    """Returns the lock text with workspace crates (the ones with no source) at `version`."""
    def sub(m):
        block_end = text.find("\n\n", m.end())
        block = text[m.start(): block_end if block_end != -1 else len(text)]
        if m.group(2) in names and "\nsource = " not in block:
            return m.group(1) + version + m.group(4)
        return m.group(0)
    return LOCK_BLOCK.sub(sub, text)


def targets(root, v):
    """(path, regex, replacement-for-group-2) for every text file that quotes the version."""
    out = [
        (root / "Cargo.toml", CARGO_VERSION, v),
        (root / "chrome-helper/manifest.json", re.compile(r'(?m)(^\s*"version": ")([^"]*)(")'), chrome(v)),
        (root / "gnome-helper/metadata.json", re.compile(r'(?m)(^\s*"version-name": ")([^"]*)(")'), v),
    ]
    for doc in sorted((root / "docs").rglob("*.md")):
        text = doc.read_text()
        for pattern, value in ((DOC_MARK, v), (DEB_NAME, deb(v))):
            if pattern.search(text):
                out.append((doc, pattern, value))
    return out


def problems(root, tag=None):
    bad = []
    v = cargo_version(root)
    parse(v)
    for toml, name, text in workspace_names(root):
        if not re.search(r"(?m)^version\.workspace = true", text):
            bad.append(f"{toml.relative_to(root)}: must use `version.workspace = true`")
    lock = (root / "Cargo.lock").read_text()
    names = {n for _, n, _ in workspace_names(root)}
    if lock_fix(lock, names, v) != lock:
        bad.append(f"Cargo.lock: workspace crates are not at {v} (run packaging/bump-version.sh {v})")
    for path, pattern, want in targets(root, v):
        for m in pattern.finditer(path.read_text()):
            if m.group(2) != want:
                bad.append(f"{path.relative_to(root)}: says {m.group(2)}, expected {want}")
    meta = json.loads((root / "gnome-helper/metadata.json").read_text())
    if "version-name" not in meta:
        bad.append('gnome-helper/metadata.json: no "version-name"')
    script = (root / "packaging/build-deb.sh").read_text()
    if "Cargo.toml" not in script or re.search(r"version=\$\{version:-\d", script):
        bad.append("packaging/build-deb.sh: must take the version from Cargo.toml, with no number of its own")
    # A release candidate may be tagged without bumping Cargo.toml: vX.Y.Z-rc1 or -rc.1.
    rc = "" if "-" in v else r"(-rc\.?\d+)?"
    if tag is not None and not re.fullmatch(f"v{re.escape(v)}{rc}", tag):
        bad.append(f"git tag {tag} does not match Cargo.toml version {v} (expected v{v} or v{v}-rcN)")
    return bad


def set_version(root, v):
    parse(v)
    for path, pattern, want in targets(root, v):
        text = path.read_text()
        new = pattern.sub(lambda m: m.group(1) + want + m.group(3), text)
        if new != text:
            path.write_text(new)
            print(f"changed {path.relative_to(root)} -> {want}")
    names = {n for _, n, _ in workspace_names(root)}
    lock = root / "Cargo.lock"
    new = lock_fix(lock.read_text(), names, v)
    if new != lock.read_text():
        lock.write_text(new)
        print(f"changed Cargo.lock -> {v}")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    ap.add_argument("--tag", help="a pushed git tag, e.g. v0.1.0")
    ap.add_argument("--set", metavar="X.Y.Z", help="write this version everywhere")
    a = ap.parse_args(argv)
    if a.set:
        set_version(a.root, a.set)
    bad = problems(a.root, a.tag)
    for line in bad:
        print("VERSION MISMATCH:", line)
    if not bad:
        print(f"version {cargo_version(a.root)}: everything agrees")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
