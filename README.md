# AGORPA by CAX

AGORPA keeps a laptop with little memory usable. It watches memory, shows what is using it in plain words, and, only when you allow it, asks before closing idle apps, sleeping idle Chrome tabs or resting everything except the task you are focused on. It runs entirely on your computer: nothing is sent anywhere. Linux (Ubuntu, GNOME) and Windows 10/11.

It is made of a Rust background service (`agorpad`) that makes every decision, a Slint window (`agorpa-window`), a GNOME Shell extension (Linux) or a tray program (`agorpa-tray`, Windows), a Chrome extension with a small native-messaging host (`agorpa-chrome-host`), and an optional MCP server (`agorpa-mcp`).

Acting (closing or sleeping anything) is off until you switch it on, asks first by default, never force-kills, and can be stopped with one shortcut.

- Install and release steps: [docs/release/release-howto.md](docs/release/release-howto.md), Windows installer notes in [docs/wp13-installer.md](docs/wp13-installer.md).
- Versions: [docs/release/versioning.md](docs/release/versioning.md). Changes: [CHANGELOG.md](CHANGELOG.md).
- Security reports: [SECURITY.md](SECURITY.md).
- The source is visible for transparency, not open source: see [LICENSE](LICENSE) and [docs/legal/](docs/legal/).

## Known limit: sleeping a Chrome tab

When AGORPA puts a Chrome tab to sleep (only after you say yes, or after a notice you did not stop), text you have typed there but not sent or saved may be lost when you wake it. Chrome keeps ordinary form fields, but not every field, rich-text editor or draft held by the page's script. AGORPA never sleeps mail, documents or chat sites on its default never-sleep list (you can edit it), only tabs idle for about an hour, and never the tab in front or one playing sound. The ask card says so each time: "Text you haven't sent in this tab may be lost." Acting is off until you turn it on, and the switch in the top bar turns it off again.

## Build

```sh
cargo build --locked -j 2
```

Building is for your own use only (see [LICENSE](LICENSE)). Release files are built only by CI, with `packaging/release-build.sh`, which keeps the build machine's paths out of the programs.

Planning documents are in [docs/](docs/).
