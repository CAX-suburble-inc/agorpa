# Security

AGORPA runs only on your own computer and sends nothing anywhere. It can close or sleep things, so safety matters to us.

## Report a problem

Email the address on the privacy page (https://cax-suburble-inc.github.io/privacy.html) with "AGORPA security" in the subject. Please include the version (About screen or `agorpad --version`), your system, and the steps. Do not include personal data. We aim to answer within 7 days.

## What AGORPA protects

- Only the account that runs AGORPA can talk to its background service (Linux: session bus checks; Windows: a per-user socket with a locked folder, plus a same-account check on every call).
- AGORPA never force-kills a program. It asks politely to close, and only for apps on a small tested allow list.
- Acting is off until you turn it on. The Stop shortcut turns it off.
- The Chrome extension reads tab domains only, never page text, titles or full addresses. Nothing leaves the computer.
- Details and tests: `docs/wp13-security.md`, `docs/trd.md`.

## Known limits

- Another program running as the same user can do whatever that user can do; AGORPA is not a sandbox against it.
- The Windows installer is not code-signed in v1, so SmartScreen shows a warning ("More info", then "Run anyway").
