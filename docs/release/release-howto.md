# How to cut a release (plain steps)

These steps need the maintainer's accounts. Release files are built only by CI: never upload a locally built one.
Replace `0.1.0` with the version you are releasing. The version lives in one place: `version = "..."` in the top-level `Cargo.toml`.

## 1. Get the code ready

1. Make sure the work is merged into `main` (open a pull request from the release branch, wait for the green checks, merge).
2. `git checkout main`, then `git pull`.
3. Run the local checks (10 to 20 minutes on a small machine): `packaging/readiness.sh`
   Every line should say PASS (or SKIP for a tool you do not have installed). Fix any FAIL first. Add `--no-deb` to skip the package build.
4. Check the Actions page on GitHub for `main`: CI, windows-installer, Windows tray and Windows security should all be green on the latest commit.

## 2. Tag and push

```
git tag -a v0.1.0 -m "AGORPA 0.1.0"
git push origin main
git push origin v0.1.0
```

The tag must match the Cargo.toml version (`v0.1.0` for `0.1.0`); the release workflow stops with a clear message if it does not.
To try a build first, tag a release candidate (`v0.1.0-rc1`): the same build into a draft marked pre-release. Its files still carry the number `0.1.0`, so to put the final `.deb` over a candidate use `sudo apt install --reinstall ./agorpa_0.1.0_amd64.deb`.
To rehearse without a tag: Actions, "release", "Run workflow". It builds everything and prints the checksums in the log, but keeps no files and creates no release (files in a public repository's artifacts could be downloaded by anyone).

## 3. Wait for the build

The "release" workflow (about 20 to 30 minutes) builds the `.deb` on Ubuntu 22.04, builds and tests the Windows installer, uploads them straight to a DRAFT release, adds `SHA256SUMS.txt`. The draft is named "AGORPA 0.1.0" on GitHub. A draft is visible only to people with access to the repository. The release notes come from `docs/release/RELEASE-NOTES-0.1.0.md`.

## 4. Download and test the draft files

1. GitHub, Releases, open the draft, download `agorpa_0.1.0_amd64.deb`, `agorpa-setup-0.1.0.exe` and `SHA256SUMS.txt`.
2. Check them: `sha256sum -c SHA256SUMS.txt` in the download folder (a line for the symbols file will fail if you did not download it: that is fine).
3. Install on a clean Ubuntu (a fresh VM is best) with `sudo apt install ./agorpa_0.1.0_amd64.deb`, open AGORPA, walk the first-run page.
4. Install on a clean Windows 10 or 11 account. SmartScreen will say "Windows protected your PC" because the installer is not signed: More info, Run anyway. Walk the first-run page, check the tray icon.

## 5. Upload to itch.io (by hand)

You need the itch page first (create it once; `docs/itch-page.md` has all the text and settings).

1. itch.io, Dashboard, your project, Edit game, Uploads.
2. Upload the `.deb` and tick "Linux" for it. Upload the `.exe` and tick "Windows". Do not upload the symbols file.
3. Set the version on the page to 0.1.0. Under Pricing choose "$0 or donate" and set the suggested donation to $4.
4. Paste the SHA-256 lines from `SHA256SUMS.txt` into the description, so buyers can check.
5. Save. While the page is still Draft or Restricted, use "Download as owner" and test the download.
6. Set the page Public when you are satisfied.

### Optional: butler instead of the web upload (off by default)

butler is itch.io's command-line uploader. It needs your API key, so it is not in the workflow. If you want it:

1. Create the itch page first (butler cannot create the page). Note the page name, for example `<itch-user>/agorpa`.
2. Install butler and run `butler login` once (it opens a browser).
3. From the folder with the downloaded files:
   ```
   butler push agorpa_0.1.0_amd64.deb <itch-user>/agorpa:linux --userversion 0.1.0
   butler push agorpa-setup-0.1.0.exe <itch-user>/agorpa:windows --userversion 0.1.0
   ```
   The channels `linux` and `windows` make itch tag each file for its platform.
4. To run it from GitHub instead, you would add a secret named `BUTLER_API_KEY` (Settings, Secrets and variables, Actions) holding a key from itch.io (Settings, API keys), and add a step after the draft step that runs the same two commands. That step is deliberately not written. Do it only if manual uploads become a chore.

## 6. GitHub release: keep it a draft

The repository is public. **Never publish the release**: publishing would hand out the files outside the itch.io page, where donations are asked for. Leave it as a Draft, which only people with write access can see; it is the archive of exactly what was released.

## 7. Roll back

- Bad build found before the itch page is Public: delete the files on itch.io and upload fixed ones. Delete the draft release and the tag (`git tag -d v0.1.0`, then delete the tag on GitHub from the Tags page), fix, tag again.
- Bad build found after people downloaded it: upload a fixed build as the next version (0.1.1) and delete the bad file in itch.io Uploads, so nobody new gets it. People keep what they downloaded; say so in a devlog post. Never reuse a version number for different files.
- Users' data lives on their own computer (`~/.local/share/agorpa` on Linux, `%APPDATA%\agorpa` on Windows). An upgrade keeps it, and uninstalling keeps it unless they choose to remove it.
- Keep the last good files (itch upload or earlier GitHub draft) until the next release has been out for a week.
