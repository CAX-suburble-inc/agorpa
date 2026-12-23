# Version numbering

Current version: `0.1.0`

One number for the whole product, written once in the root `Cargo.toml` (`[workspace.package] version`). Every crate uses `version.workspace = true`. The About screen, `agorpad --version`, `agorpa-window --version`, `agorpa-mcp --version`, the `.deb`, the Windows installer (file name and the Add/Remove entry) and the Chrome and GNOME helpers all follow it.

## The scheme

Semantic versioning, `MAJOR.MINOR.PATCH`.

| What | Form | Example |
| --- | --- | --- |
| First paid release | `0.1.0` (people see "AGORPA 0.1") | `0.1.0` |
| Fix release | PATCH goes up | `0.1.1` |
| New features | MINOR goes up, PATCH resets | `0.2.0` |
| Release candidate | `-rc.N` after the number | `0.1.0-rc.1` |
| Git tag | `v` plus the number | `v0.1.0`, `v0.1.0-rc.1` |

Only `-rc.N` is accepted as a pre-release suffix.

## How each place spells it

| Place | `0.1.0` | `0.1.0-rc.1` | Why |
| --- | --- | --- | --- |
| Cargo.toml, Cargo.lock, `--version`, About, installer file name | `0.1.0` | `0.1.0-rc.1` | as written |
| Debian package | `0.1.0` | `0.1.0~rc.1` | Debian sorts `~` before the release, so the candidate is older than the final |
| Chrome `manifest.json` | `0.1.0` | `0.1.0.1` | Chrome allows only 1 to 4 dot-separated integers. A candidate is sent to the store only for testing, never alongside the final |
| Windows file-version resource | `0.1.0.0` | `0.1.0.1` | Windows wants four numbers |
| GNOME `metadata.json` | `version-name` is the number; `version` stays a whole number that only goes up when the extension package changes for extensions.gnome.org | | the GNOME site requires an integer |

## How to bump

```
packaging/bump-version.sh 0.1.1
```

It edits Cargo.toml, Cargo.lock, the Chrome manifest, the GNOME `version-name` and the docs that quote the number (the lines "Current version", the `.deb` name and the Chrome zip name), prints every file it changed, then checks that everything agrees. Running it twice changes nothing the second time. It does not commit or tag.

## The check

`python3 -I packaging/check-version.py` fails when any of those disagree, or when a crate has its own version, or when `packaging/build-deb.sh` stops reading the number from Cargo.toml. With `--tag v0.1.0` it also fails when the tag differs from Cargo.toml. CI runs it on every push (`.github/workflows/version.yml`) and for every pushed `v*` tag. Its own tests: `python3 -I -m unittest discover -s packaging -p 'test_*.py'`.

## Releasing

1. `packaging/bump-version.sh X.Y.Z`, commit, merge to main.
2. Tag the merge commit `vX.Y.Z` (the tag check must pass), push the tag.
3. Build from the tag. Do not bump again after tagging.
