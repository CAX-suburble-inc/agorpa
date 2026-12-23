#!/usr/bin/env python3 -I
"""Writes the notices every shipped dependency asks for: name, version, licence, and the
licence files that come with its source. Usage: third-party.py <Cargo.lock folder> <out>.
Reads `cargo metadata`, so run it where the dependencies are fetched."""
import json, pathlib, subprocess, sys

root = pathlib.Path(sys.argv[1]).resolve()
out = pathlib.Path(sys.argv[2])
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--format-version", "1", "--locked",
     "--filter-platform", sys.argv[3] if len(sys.argv) > 3 else "x86_64-unknown-linux-gnu"],
    cwd=root, check=True, capture_output=True, text=True, encoding="utf-8").stdout)
byid = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
seen, todo = set(), [r for r in meta["workspace_members"]
                     if byid[r]["name"] in ("agorpad", "agorpa-window", "agorpa-chrome-host", "agorpa-mcp", "agorpa-tray")]
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    # Build-only crates do not ship; normal dependencies do.
    todo += [d["pkg"] for d in nodes[i]["deps"]
             if any(k["kind"] in (None, "normal") for k in d["dep_kinds"])]
lines = ["AGORPA by CAX includes the following third-party software.\n"]
for i in sorted(seen, key=lambda i: byid[i]["name"]):
    p = byid[i]
    if p["name"].startswith("agorpa"):
        continue
    lines.append("=" * 72)
    lines.append(f'{p["name"]} {p["version"]}  ({p.get("license") or "see source"})')
    folder = pathlib.Path(p["manifest_path"]).parent
    texts = sorted(f for f in folder.iterdir()
                   if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")))
    for f in texts:
        lines.append(f"--- {f.name}")
        lines.append(f.read_text(encoding="utf-8", errors="replace").strip())
    if not texts:
        lines.append("(no licence file in the source; licence as named above)")
lines.append("=" * 72)
lines.append("Inter font, SIL Open Font License 1.1")
lines.append((root / "crates/agorpa-window/fonts/Inter-LICENSE.txt").read_text(encoding="utf-8").strip())
out.write_text("\n".join(lines) + "\n", encoding="utf-8")
print(f"wrote {out}: {len(seen) - sum(byid[i]['name'].startswith('agorpa') for i in seen)} crates")
