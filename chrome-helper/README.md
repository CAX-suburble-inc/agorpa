# Chrome helper

A Manifest V3 extension with two permissions, `tabs` and `nativeMessaging`. It reports each tab's ID, site domain and state to AGORPA, and puts a tab to sleep when told to. It never wakes one: a slept tab reloads when you click it. It reads no page content, sends no address or title, and is off in private windows. Its native-messaging host is `crates/agorpa-chrome-host`. See [the TRD](../docs/trd.md).

To try it: build (`cargo build --release -j 2`), run `packaging/install-chrome.sh <profile>/NativeMessagingHosts`, then load this folder in `chrome://extensions` (Developer mode, Load unpacked). Users load it the same way, from the copy AGORPA installs. `extension.id` is the ID the public key in `manifest.json` gives, the only one the host accepts.

Tests: `tests/chrome/e2e.py` (headless Chrome, temporary profile, private bus) and `tests/chrome/cost.py`.
