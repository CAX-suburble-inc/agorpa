//! The desktop helper's job on Windows, done inside the service: report the windows and
//! the one in front, and close a window politely when acting asks. The same guards as the
//! GNOME helper (`gnome-helper/extension.js`): a window in front, or in front within the
//! last minute, is never closed; a reused process number is noticed; a window that does
//! not go away within ten seconds (a save dialog, a program that ignores the request, one
//! that hides in the tray) is left alone and reported as still open.
//!
//! The decisions live here and use only the `Os` trait, so they are tested on any system;
//! `platform::windows` supplies the real Windows calls.

use crate::helper::{Helper, Said};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A window in front this recently is never closed.
pub const RECENT: Duration = Duration::from_secs(60);
/// How long a closing window gets before it counts as still open.
pub const CLOSE_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct WinInfo {
    /// The window handle.
    pub id: u64,
    pub pid: u32,
    /// The app as a launcher-style ID, e.g. `notepad.exe.desktop`.
    pub app: String,
}

/// What the helper needs from the operating system.
pub trait Os {
    /// Every ordinary top-level window: visible, not a tool or hidden shell window.
    fn windows(&self) -> Vec<WinInfo>;
    /// The window handle in front, if any.
    fn foreground(&self) -> Option<u64>;
    /// The same request as clicking the window's X.
    fn post_close(&self, id: u64);
    /// Whether the window still exists (visible or not).
    fn exists(&self, id: u64) -> bool;
    /// Whether the window cannot take input because it has a dialog open (a Save As or
    /// "Save changes?" box): closing it then could lose work.
    fn disabled(&self, _id: u64) -> bool {
        false
    }
    /// Whether this app may be closed at all. Overridden only by the Windows integration
    /// tests, to let their stand-in program be closed.
    fn closable(&self, app: &str) -> bool {
        agorpa_core::rules::app_closable(app)
    }
    /// Whether the program behind this window really is the app its file name says
    /// (see `identity_ok`). Unreadable means no.
    fn identity_ok(&self, _window: &WinInfo) -> bool {
        true
    }
}

/// A file name alone can be copied: for the apps that may be closed, the program's own
/// version resource must also name it. Apps with no rule here are not closable anyway
/// (`app_closable`), so this only narrows. `None` strings (unreadable) never pass.
pub fn identity_ok(app: &str, description: Option<&str>, product: Option<&str>) -> bool {
    let is = |t: Option<&str>, want: &str| t.is_some_and(|t| t.trim().eq_ignore_ascii_case(want));
    match app {
        "obsidian.exe.desktop" => is(product, "Obsidian") || is(description, "Obsidian"),
        _ => false,
    }
}

/// A program's file name as a launcher-style app ID, so every check made for Linux app
/// IDs holds: lower case, letters, digits and `._-+` only, ending `.desktop`.
pub fn app_id_from_exe(file_name: &str) -> String {
    let mut id: String = file_name
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-+".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    id.push_str(".desktop");
    id
}

/// A program's plain name for people: the version resource's `FileDescription`, else its
/// `ProductName`, else the file name tidied ("my-app.exe" -> "My App"). Never a path.
/// Empty, control-character-only or over-long (60) texts do not count.
pub fn friendly_name(description: Option<&str>, product: Option<&str>, exe: &str) -> String {
    let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    let stem = stem
        .strip_suffix(".exe")
        .or_else(|| stem.strip_suffix(".EXE"))
        .unwrap_or(stem);
    let clean = |t: &str| {
        let t: String = t.chars().filter(|c| !c.is_control()).collect();
        let t = t.trim().to_owned();
        (!t.is_empty() && t.len() <= 60).then_some(t)
    };
    if let Some(name) = description
        .and_then(clean)
        .or_else(|| product.and_then(clean))
    {
        return name;
    }
    let words: Vec<String> = stem
        .split(|c: char| c == '-' || c == '_' || c == '.' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            cs.next()
                .map_or(String::new(), |f| f.to_uppercase().chain(cs).collect())
        })
        .collect();
    if words.is_empty() {
        "Unknown program".into()
    } else {
        words.join(" ")
    }
}

pub struct WindowsHelper {
    started: Instant,
    current: Option<u64>,
    focused_at: HashMap<u64, Instant>,
    /// Window -> when it was first listed: a new window counts as just used for a minute.
    first_seen: HashMap<u64, Instant>,
    /// Window -> when to give up waiting.
    closing: HashMap<u64, Instant>,
    /// Window -> (process, its start time) as captured when the window was listed.
    listed: HashMap<u64, (u32, u64)>,
    last: Vec<WinInfo>,
}

impl WindowsHelper {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            current: None,
            focused_at: HashMap::new(),
            first_seen: HashMap::new(),
            closing: HashMap::new(),
            listed: HashMap::new(),
            last: Vec::new(),
        }
    }

    /// Reports the windows and focus, and settles windows being closed. Called every
    /// couple of seconds.
    pub fn tick(
        &mut self,
        os: &impl Os,
        helper: &mut Helper,
        now: Instant,
        start_of: impl Fn(u32) -> Option<u64>,
    ) {
        helper.seen("windows");
        self.last = os.windows();
        let list: Vec<_> = self
            .last
            .iter()
            .map(|w| (w.id, w.pid, w.app.clone()))
            .collect();
        helper.set_windows(&list, &start_of);
        // Kept only while the window is listed; a window first seen with an unreadable
        // start time has no entry, and a close for it is refused.
        self.listed = self
            .last
            .iter()
            .filter_map(|w| Some((w.id, (w.pid, start_of(w.pid)?))))
            .collect();
        self.current = os
            .foreground()
            .filter(|id| self.last.iter().any(|w| w.id == *id));
        match self
            .current
            .and_then(|id| self.last.iter().find(|w| w.id == id))
        {
            Some(w) => {
                self.focused_at.insert(w.id, now);
                helper.set_focus(w.id, w.pid, &w.app);
            }
            None => helper.set_focus(0, 0, ""),
        }
        for w in &self.last {
            self.first_seen.entry(w.id).or_insert(now);
        }
        self.focused_at
            .retain(|id, _| self.last.iter().any(|w| w.id == *id));
        self.first_seen
            .retain(|id, _| self.last.iter().any(|w| w.id == *id));
        let waiting: Vec<_> = self.closing.iter().map(|(id, t)| (*id, *t)).collect();
        for (id, deadline) in waiting {
            if !os.exists(id) {
                self.closing.remove(&id);
                helper.hear(Said::Close(id, "closed".into()));
            } else if now >= deadline {
                self.closing.remove(&id);
                helper.hear(Said::Close(id, "still-open".into()));
            }
        }
    }

    /// One close request from acting. Answers with a fixed word, as the GNOME helper does.
    pub fn close(
        &mut self,
        os: &impl Os,
        helper: &mut Helper,
        window: u64,
        pid: u32,
        now: Instant,
        start_of: impl Fn(u32) -> Option<u64>,
    ) {
        let said = |helper: &mut Helper, word: &str| helper.hear(Said::Close(window, word.into()));
        let Some(info) = os.windows().into_iter().find(|w| w.id == window) else {
            return said(helper, "gone");
        };
        // Defence in depth: whatever asked, only an allow-listed app whose program really
        // is that app is ever sent a close request. "refused-changed" is the closest fixed word.
        if !os.closable(&info.app) || !os.identity_ok(&info) {
            return said(helper, "refused-changed");
        }
        // The pid must be the one acting checked, and the process must still be the one
        // that owned the window when it was listed (a reused pid has a new start time).
        let same_process = self
            .listed
            .get(&window)
            .is_some_and(|(listed_pid, start)| *listed_pid == pid && start_of(pid) == Some(*start));
        if info.pid != pid || !same_process {
            return said(helper, "refused-changed");
        }
        if self.current == Some(window) || os.foreground() == Some(window) || os.disabled(window) {
            return said(helper, "refused-focused");
        }
        let at = self
            .focused_at
            .get(&window)
            .or_else(|| self.first_seen.get(&window))
            .copied()
            .unwrap_or(self.started);
        if now.saturating_duration_since(at) < RECENT {
            return said(helper, "refused-recent");
        }
        if self.closing.contains_key(&window) {
            return;
        }
        self.closing.insert(window, now + CLOSE_WAIT);
        said(helper, "asked");
        os.post_close(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        windows: RefCell<Vec<WinInfo>>,
        front: RefCell<Option<u64>>,
        asked: RefCell<Vec<u64>>,
        disabled: RefCell<Vec<u64>>,
        impostor: RefCell<bool>,
    }

    impl Os for Fake {
        fn windows(&self) -> Vec<WinInfo> {
            self.windows.borrow().clone()
        }
        fn foreground(&self) -> Option<u64> {
            *self.front.borrow()
        }
        fn post_close(&self, id: u64) {
            self.asked.borrow_mut().push(id);
        }
        fn exists(&self, id: u64) -> bool {
            self.windows.borrow().iter().any(|w| w.id == id)
        }
        fn disabled(&self, id: u64) -> bool {
            self.disabled.borrow().contains(&id)
        }
        fn identity_ok(&self, _window: &WinInfo) -> bool {
            !*self.impostor.borrow()
        }
    }

    fn win(id: u64, pid: u32) -> WinInfo {
        WinInfo {
            id,
            pid,
            app: "obsidian.exe.desktop".into(),
        }
    }

    fn heard(helper: &mut Helper) -> Vec<Said> {
        helper.take_said()
    }

    fn setup() -> (Fake, Helper, WindowsHelper, Instant) {
        let t = Instant::now();
        let os = Fake::default();
        os.windows.borrow_mut().extend([win(1, 10), win(2, 20)]);
        (os, Helper::default(), WindowsHelper::new(t), t)
    }

    const START: fn(u32) -> Option<u64> = |_| Some(1);

    #[test]
    fn the_front_window_and_a_recent_one_are_never_closed() {
        let (os, mut helper, mut w, t) = setup();
        *os.front.borrow_mut() = Some(1);
        w.tick(&os, &mut helper, t, START);
        w.close(&os, &mut helper, 1, 10, t + Duration::from_secs(120), START);
        // 1 is in front now; 2 has not been in front since the helper started.
        w.close(&os, &mut helper, 2, 20, t + Duration::from_secs(30), START);
        assert_eq!(
            heard(&mut helper),
            [
                Said::Close(1, "refused-focused".into()),
                Said::Close(2, "refused-recent".into())
            ]
        );
        assert!(os.asked.borrow().is_empty());
        // Once 1 is no longer in front it stays "recent" for a minute, then it is free.
        *os.front.borrow_mut() = Some(2);
        w.tick(&os, &mut helper, t + Duration::from_secs(10), START);
        w.close(&os, &mut helper, 1, 10, t + Duration::from_secs(40), START);
        w.close(&os, &mut helper, 1, 10, t + Duration::from_secs(80), START);
        assert_eq!(
            heard(&mut helper),
            [
                Said::Close(1, "refused-recent".into()),
                Said::Close(1, "asked".into())
            ]
        );
        assert_eq!(*os.asked.borrow(), [1]);
    }

    #[test]
    fn a_new_window_is_protected_and_one_with_a_dialog_is_left_alone() {
        let (os, mut helper, mut w, t) = setup();
        // The service has run for an hour; window 3 appears only now and was never in front.
        let later = t + Duration::from_secs(3600);
        w.tick(&os, &mut helper, later, START);
        os.windows.borrow_mut().push(win(3, 30));
        w.tick(&os, &mut helper, later + Duration::from_secs(5), START);
        w.close(
            &os,
            &mut helper,
            3,
            30,
            later + Duration::from_secs(20),
            START,
        );
        // Window 1 has a Save As dialog open: its owner window is disabled.
        os.disabled.borrow_mut().push(1);
        w.close(
            &os,
            &mut helper,
            1,
            10,
            later + Duration::from_secs(200),
            START,
        );
        assert_eq!(
            heard(&mut helper),
            [
                Said::Close(3, "refused-recent".into()),
                Said::Close(1, "refused-focused".into())
            ]
        );
        assert!(os.asked.borrow().is_empty());
    }

    #[test]
    fn friendly_names_prefer_the_version_resource_then_tidy_the_file_name() {
        let f = friendly_name;
        assert_eq!(
            f(Some("Obsidian"), Some("Other"), "obsidian.exe"),
            "Obsidian"
        );
        assert_eq!(f(Some("  "), Some("Notes Pro"), "n.exe"), "Notes Pro");
        assert_eq!(
            f(None, None, "C:\\Program Files\\x\\some_tool.v2.EXE"),
            "Some Tool V2"
        );
        assert_eq!(f(Some(&"x".repeat(80)), None, "ok.exe"), "Ok");
        assert_eq!(f(Some("A\u{7}B"), None, "q.exe"), "AB");
        assert_eq!(f(None, None, ".exe"), "Unknown program");
    }

    #[test]
    fn program_names_become_valid_app_ids() {
        for (exe, id) in [
            ("Notepad.exe", "notepad.exe.desktop"),
            ("my app (x86).exe", "my_app__x86_.exe.desktop"),
            ("Ünï.exe", "_n_.exe.desktop"),
        ] {
            assert_eq!(app_id_from_exe(exe), id);
            assert_eq!(agorpa_core::helper::desktop_id(id), id);
        }
        let long = app_id_from_exe(&"a".repeat(300));
        assert_eq!(agorpa_core::helper::desktop_id(&long), long);
    }

    #[test]
    fn a_reused_process_number_or_a_missing_window_is_refused() {
        let (os, mut helper, mut w, t) = setup();
        let later = t + Duration::from_secs(300);
        w.tick(&os, &mut helper, t, START);
        w.close(&os, &mut helper, 1, 99, later, START);
        w.close(&os, &mut helper, 77, 10, later, START);
        assert_eq!(
            heard(&mut helper),
            [
                Said::Close(1, "refused-changed".into()),
                Said::Close(77, "gone".into())
            ]
        );
        assert!(os.asked.borrow().is_empty());
    }

    #[test]
    fn a_window_that_goes_away_is_closed_and_one_that_stays_is_still_open() {
        let (os, mut helper, mut w, t) = setup();
        let at = t + Duration::from_secs(300);
        w.tick(&os, &mut helper, t, START);
        w.close(&os, &mut helper, 1, 10, at, START);
        w.close(&os, &mut helper, 2, 20, at, START);
        w.close(&os, &mut helper, 2, 20, at, START); // asked twice: only one request
        assert_eq!(os.asked.borrow().len(), 2);
        os.windows.borrow_mut().retain(|w| w.id != 1);
        w.tick(&os, &mut helper, at + Duration::from_secs(2), START);
        w.tick(&os, &mut helper, at + Duration::from_secs(11), START);
        let said = heard(&mut helper);
        assert!(said.contains(&Said::Close(1, "closed".into())));
        assert!(said.contains(&Said::Close(2, "still-open".into())));
        assert_eq!(
            said.iter()
                .filter(|s| matches!(s, Said::Close(2, w) if w == "asked"))
                .count(),
            1
        );
    }

    #[test]
    fn a_process_that_started_again_under_the_same_number_is_refused() {
        let (os, mut helper, mut w, t) = setup();
        w.tick(&os, &mut helper, t, |_| Some(1));
        let at = t + Duration::from_secs(300);
        // Same pid, new start time: the window now belongs to another program.
        w.close(&os, &mut helper, 1, 10, at, |_| Some(2));
        // The start time cannot be read at all.
        w.close(&os, &mut helper, 2, 20, at, |_| None);
        // A window never listed with a readable start time is refused too.
        w.tick(&os, &mut helper, t, |_| None);
        w.close(&os, &mut helper, 1, 10, at, |_| Some(1));
        assert_eq!(
            heard(&mut helper),
            [
                Said::Close(1, "refused-changed".into()),
                Said::Close(2, "refused-changed".into()),
                Said::Close(1, "refused-changed".into())
            ]
        );
        assert!(os.asked.borrow().is_empty());
        // Unchanged start time: asked.
        w.tick(&os, &mut helper, t, |_| Some(1));
        w.close(&os, &mut helper, 1, 10, at, |_| Some(1));
        assert_eq!(heard(&mut helper), [Said::Close(1, "asked".into())]);
    }

    #[test]
    fn only_an_allow_listed_app_with_the_right_identity_is_ever_asked() {
        let (os, mut helper, mut w, t) = setup();
        os.windows.borrow_mut().push(WinInfo {
            id: 3,
            pid: 30,
            app: "notepad.exe.desktop".into(),
        });
        let at = t + Duration::from_secs(300);
        w.tick(&os, &mut helper, t, START);
        // Not on the allow list: refused however it got here.
        w.close(&os, &mut helper, 3, 30, at, START);
        // On the list by name, but its version resource does not say so.
        *os.impostor.borrow_mut() = true;
        w.close(&os, &mut helper, 1, 10, at, START);
        assert_eq!(
            heard(&mut helper),
            [
                Said::Close(3, "refused-changed".into()),
                Said::Close(1, "refused-changed".into())
            ]
        );
        assert!(os.asked.borrow().is_empty());
        *os.impostor.borrow_mut() = false;
        w.close(&os, &mut helper, 1, 10, at, START);
        assert_eq!(*os.asked.borrow(), [1]);
    }

    #[test]
    fn identity_needs_the_version_resource_to_say_obsidian() {
        let id = identity_ok;
        let app = "obsidian.exe.desktop";
        assert!(id(app, Some("Obsidian"), None));
        assert!(id(app, None, Some(" obsidian ")));
        assert!(!id(app, None, None));
        assert!(!id(app, Some("Notepad"), Some("Microsoft Windows")));
        assert!(!id(
            "notepad.exe.desktop",
            Some("Obsidian"),
            Some("Obsidian")
        ));
    }
}
