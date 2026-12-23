//! First run: the steps that change something outside the window. Each one is a button
//! the user presses; nothing here runs by itself.

use std::fs;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The Chrome helper's store page. None until the listing exists (WP11 fills it in).
pub const CHROME_STORE_URL: Option<&str> = None;

/// One screen of the first run. The numbers are what the Slint screen switches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Welcome = 1,
    /// GNOME only: the top-bar extension. On Windows the tray program is the helper and
    /// is installed with AGORPA, so there is nothing to add.
    Helper = 2,
    Chrome = 3,
    Login = 4,
    Done = 5,
}

/// The screens to show, in order. `windows` is a parameter so Linux tests can check both.
pub fn steps(windows: bool) -> &'static [Step] {
    if windows {
        &[Step::Welcome, Step::Chrome, Step::Login, Step::Done]
    } else {
        &[
            Step::Welcome,
            Step::Helper,
            Step::Chrome,
            Step::Login,
            Step::Done,
        ]
    }
}

/// What the Chrome step's button does.
#[derive(Debug, PartialEq, Eq)]
pub enum ChromeAction<'a> {
    /// Open the Chrome Web Store page.
    Store(&'a str),
    /// Windows, no store page yet: show the `chrome-helper` folder to load unpacked.
    Folder,
    /// Linux, no store page yet.
    NotYet,
}

pub fn chrome_action(windows: bool, store: Option<&str>) -> ChromeAction<'_> {
    match (store, windows) {
        (Some(url), _) => ChromeAction::Store(url),
        (None, true) => ChromeAction::Folder,
        (None, false) => ChromeAction::NotYet,
    }
}

/// GNOME 42 to 44 load the older helper; GNOME 45 and later load the newer one.
const LEGACY_EXTENSION: &str = "agorpa@cax.local";
const MODERN_EXTENSION: &str = "agorpa@cax-suburble-inc.github.io";
const SYSTEM_EXTENSIONS: &str = "/usr/share/gnome-shell/extensions";

/// "GNOME Shell 46.0" gives 46.
fn major_version(text: &str) -> Option<u32> {
    text.split_whitespace()
        .nth(2)?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// The helper this computer's GNOME loads.
fn extension_id() -> &'static str {
    let version = Command::new("gnome-shell").arg("--version").output().ok();
    let major = version.and_then(|o| major_version(&String::from_utf8_lossy(&o.stdout)));
    match major {
        Some(m) if m < 45 => LEGACY_EXTENSION,
        _ => MODERN_EXTENSION,
    }
}

/// `['a', 'b']` with `id` in it. None when it is already there or the text is not a list.
fn with_extension(list: &str, id: &str) -> Option<String> {
    let inner = list.trim().strip_prefix('[')?.strip_suffix(']')?;
    // An empty list is printed as `@as []`.
    let items: Vec<&str> = inner
        .split(',')
        .map(str::trim)
        .filter(|i| !i.is_empty())
        .collect();
    if items.iter().any(|i| i.trim_matches('\'') == id) {
        return None;
    }
    let mut all: Vec<String> = items.iter().map(|i| i.to_string()).collect();
    all.push(format!("'{id}'"));
    Some(format!("[{}]", all.join(", ")))
}

/// Switches the helper on in GNOME's own list, which works before GNOME has seen the new
/// folder: it is enabled at the next login.
fn enable_in_settings(id: &str) -> bool {
    let Ok(out) = Command::new("gsettings")
        .args(["get", "org.gnome.shell", "enabled-extensions"])
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim().trim_start_matches("@as").trim();
    match with_extension(text, id) {
        None => text.contains(id),
        Some(list) => Command::new("gsettings")
            .args(["set", "org.gnome.shell", "enabled-extensions", &list])
            .status()
            .is_ok_and(|s| s.success()),
    }
}

#[cfg(windows)]
fn marker() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    local
        .is_absolute()
        .then(|| local.join("agorpa/window-first-run"))
}

fn data_home() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_DATA_HOME").or_else(|| Some(absolute("HOME")?.join(".local/share")))
}

#[cfg(not(windows))]
fn marker() -> Option<PathBuf> {
    Some(data_home()?.join("agorpa/window-first-run"))
}

/// True until the user has been through (or skipped) the first run once.
pub fn needed() -> bool {
    marker().is_some_and(|m| !m.exists())
}

pub fn finish() {
    if let Some(m) = marker() {
        if let Some(dir) = m.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(m, "done\n");
    }
}

/// Where the GNOME helper's files are: beside the installed program, or in the checkout
/// when run from a build folder.
pub fn helper_source() -> Option<PathBuf> {
    let from_env = std::env::var_os("AGORPA_GNOME_HELPER").map(PathBuf::from);
    let exe = std::env::current_exe().ok()?;
    let candidates = [
        from_env,
        Some(PathBuf::from("/usr/share/agorpa/gnome-helper")),
        exe.ancestors().nth(3).map(|root| root.join("gnome-helper")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|dir| dir.join("extension.js").is_file() && dir.join("metadata.json").is_file())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Puts the helper's files in the user's GNOME extensions folder. Returns that folder.
/// Replaces an older copy of this one extension only.
pub fn copy_helper(source: &Path, data_home: &Path) -> std::io::Result<PathBuf> {
    let to = data_home
        .join("gnome-shell/extensions")
        .join(LEGACY_EXTENSION);
    let _ = fs::remove_dir_all(&to);
    fs::create_dir_all(&to)?;
    for file in ["metadata.json", "extension.js", "stylesheet.css"] {
        let from = source.join(file);
        if from.is_file() {
            fs::copy(from, to.join(file))?;
        }
    }
    for folder in ["icons", "schemas"] {
        if source.join(folder).is_dir() {
            copy_dir(&source.join(folder), &to.join(folder))?;
        }
    }
    Ok(to)
}

/// The "Add the helper" button: copy, compile its settings schema, ask GNOME to enable it.
/// GNOME on Wayland only sees a new extension after the next login, so the message says so.
pub fn install_helper() -> Result<String, String> {
    // The package puts the extension where GNOME looks for every user's extensions.
    // Then there is nothing to copy: it only needs switching on.
    let id = extension_id();
    if Path::new(SYSTEM_EXTENSIONS)
        .join(id)
        .join("extension.js")
        .is_file()
    {
        let enabled = Command::new("gnome-extensions")
            .args(["enable", id])
            .status();
        if enabled.is_ok_and(|s| s.success()) {
            return Ok("Switched on.".into());
        }
        // GNOME has not seen it yet (it was installed after this login).
        return if enable_in_settings(id) {
            Ok("Added. Log out and back in to switch it on.".into())
        } else {
            Err("The helper is installed but could not be switched on.".into())
        };
    }
    let source = helper_source().ok_or("The helper's files were not found next to AGORPA.")?;
    let home = data_home().ok_or("No home folder.")?;
    let to = copy_helper(&source, &home).map_err(|e| format!("Could not copy the helper: {e}"))?;
    let schemas = to.join("schemas");
    if schemas.is_dir() {
        let compiled = Command::new("glib-compile-schemas").arg(&schemas).status();
        if !compiled.is_ok_and(|s| s.success()) {
            return Err("The helper was copied but its settings could not be prepared.".into());
        }
    }
    // Fails until GNOME has seen the new folder; the login that follows does the rest.
    let _ = Command::new("gnome-extensions")
        .args(["enable", LEGACY_EXTENSION])
        .status();
    Ok("Added. Log out and back in to switch it on.".into())
}

/// Opens a web page in the user's browser.
fn open_url(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    let opener = "explorer.exe";
    #[cfg(not(windows))]
    let opener = "xdg-open";
    Command::new(opener)
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open the browser: {e}"))
}

pub fn open_store_page() -> Result<(), String> {
    let url = CHROME_STORE_URL.ok_or("The Chrome helper arrives with the store listing.")?;
    open_url(url)
}

/// The Chrome step's button, on either system. Returns the note to show under it.
pub fn open_chrome_step() -> Result<String, String> {
    match chrome_action(cfg!(windows), CHROME_STORE_URL) {
        ChromeAction::Store(url) => open_url(url).map(|()| String::new()),
        ChromeAction::NotYet => Err("The Chrome helper arrives with the store listing.".into()),
        ChromeAction::Folder => {
            let folder = std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.join("chrome-helper")))
                .filter(|dir| dir.join("manifest.json").is_file())
                .ok_or("The Chrome helper's folder was not found next to AGORPA.")?;
            Command::new("explorer.exe")
                .arg(&folder)
                .spawn()
                .map_err(|e| format!("Could not open the folder: {e}"))?;
            Ok(
                "In Chrome open chrome://extensions, turn on Developer mode, press \
                Load unpacked and choose the folder that just opened."
                    .into(),
            )
        }
    }
}

/// The "Start AGORPA" button: starts the service for this user, now.
#[cfg(not(windows))]
pub fn start_service() -> Result<(), String> {
    let done = Command::new("systemctl")
        .args(["--user", "start", "agorpad.service"])
        .status()
        .map_err(|e| format!("Could not start it: {e}"))?;
    if done.success() {
        Ok(())
    } else {
        Err("Could not start it.".into())
    }
}

/// Windows: the tray program starts the service (and does nothing when it already runs).
#[cfg(windows)]
pub fn start_service() -> Result<(), String> {
    let tray = tray_exe().ok_or("The tray program was not found next to AGORPA.")?;
    Command::new(tray)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start it: {e}"))
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn tray_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe()
        .ok()?
        .with_file_name("agorpa-tray.exe");
    exe.is_file().then_some(exe)
}

/// `reg.exe` quietly; true when it succeeded.
#[cfg(windows)]
fn reg(args: &[&str]) -> bool {
    Command::new("reg.exe")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Whether AGORPA's service starts at login.
#[cfg(not(windows))]
pub fn login_enabled() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-enabled", "--quiet", "agorpad.service"])
        .status()
        .is_ok_and(|s| s.success())
}

/// Windows: the installer's "start with Windows" entry for the tray program.
#[cfg(windows)]
pub fn login_enabled() -> bool {
    reg(&["query", RUN_KEY, "/v", "AGORPA"])
}

#[cfg(not(windows))]
pub fn set_login(on: bool) -> Result<(), String> {
    let verb = if on { "enable" } else { "disable" };
    let done = Command::new("systemctl")
        .args(["--user", verb, "agorpad.service"])
        .status()
        .map_err(|e| format!("Could not change it: {e}"))?;
    if done.success() {
        Ok(())
    } else {
        Err("Could not change it.".into())
    }
}

#[cfg(windows)]
pub fn set_login(on: bool) -> Result<(), String> {
    let done = if on {
        let tray = tray_exe().ok_or("The tray program was not found next to AGORPA.")?;
        let command = format!("\"{}\"", tray.display());
        reg(&[
            "add", RUN_KEY, "/v", "AGORPA", "/t", "REG_SZ", "/d", &command, "/f",
        ])
    } else {
        // Already off is fine.
        !login_enabled() || reg(&["delete", RUN_KEY, "/v", "AGORPA", "/f"])
    };
    if done {
        Ok(())
    } else {
        Err("Could not change it.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_is_copied_into_its_own_folder_and_nothing_else() {
        let base = std::env::temp_dir().join(format!("agorpa-fr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (source, home) = (base.join("src"), base.join("home"));
        fs::create_dir_all(source.join("schemas")).unwrap();
        fs::create_dir_all(source.join("icons")).unwrap();
        for file in [
            "metadata.json",
            "extension.js",
            "stylesheet.css",
            "README.md",
        ] {
            fs::write(source.join(file), file).unwrap();
        }
        fs::write(source.join("schemas/a.xml"), "x").unwrap();
        // An older copy is replaced, and a neighbour extension is left alone.
        let ours = home.join("gnome-shell/extensions").join(LEGACY_EXTENSION);
        fs::create_dir_all(&ours).unwrap();
        fs::write(ours.join("old.js"), "old").unwrap();
        let other = home.join("gnome-shell/extensions/other@x");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("keep"), "keep").unwrap();

        let to = copy_helper(&source, &home).unwrap();
        assert_eq!(to, ours);
        assert!(to.join("extension.js").is_file() && to.join("schemas/a.xml").is_file());
        assert!(!to.join("old.js").exists() && !to.join("README.md").exists());
        assert!(other.join("keep").is_file());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn windows_has_no_gnome_helper_step_and_linux_keeps_all_five() {
        let windows = steps(true);
        assert_eq!(
            windows,
            &[Step::Welcome, Step::Chrome, Step::Login, Step::Done]
        );
        assert!(!windows.contains(&Step::Helper));
        let linux = steps(false);
        assert_eq!(linux.len(), 5);
        assert_eq!(linux[1], Step::Helper);
        for list in [windows, linux] {
            assert_eq!(list.first(), Some(&Step::Welcome));
            assert_eq!(list.last(), Some(&Step::Done));
        }
    }

    #[test]
    fn the_chrome_button_loads_the_folder_on_windows_until_the_store_page_exists() {
        assert_eq!(chrome_action(true, None), ChromeAction::Folder);
        assert_eq!(chrome_action(false, None), ChromeAction::NotYet);
        let url = "https://example.invalid/x";
        assert_eq!(chrome_action(true, Some(url)), ChromeAction::Store(url));
        assert_eq!(chrome_action(false, Some(url)), ChromeAction::Store(url));
    }

    #[test]
    fn the_chrome_step_says_so_until_the_listing_exists() {
        if CHROME_STORE_URL.is_none() {
            assert!(open_store_page().unwrap_err().contains("store listing"));
        }
    }

    #[test]
    fn the_gnome_version_picks_the_helper_and_the_list_gains_it_once() {
        assert_eq!(major_version("GNOME Shell 46.0\n"), Some(46));
        assert_eq!(major_version("GNOME Shell 42.9"), Some(42));
        assert_eq!(major_version("nonsense"), None);
        assert_eq!(with_extension("[]", "x@y").as_deref(), Some("['x@y']"));
        assert_eq!(
            with_extension("['a@b']", "x@y").as_deref(),
            Some("['a@b', 'x@y']")
        );
        assert_eq!(with_extension("['a@b', 'x@y']", "x@y"), None);
        assert_eq!(with_extension("garbage", "x@y"), None);
    }
}
