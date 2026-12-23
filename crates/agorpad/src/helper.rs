//! What the desktop helper has told us. All of it is held in memory only.

use crate::trial::Chosen;
use agorpa_core::helper::desktop_id;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

struct Window {
    pid: u32,
    start_time: u64,
    app: String,
}

/// Why a window cannot be closed, or the process it belongs to.
#[derive(Debug, PartialEq)]
pub enum Target {
    Ready(u32),
    NoHelper,
    UnknownWindow,
    /// The process ID now belongs to another process.
    Changed,
}

/// The window in front: GNOME's window number, process and app. All zero and empty
/// when no window has focus.
#[derive(Debug, Default, PartialEq)]
pub struct Focus {
    pub window: u64,
    pub pid: u32,
    pub app: String,
}

/// What the helper said that acting must hear: a card's answer, or how a close went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Card(u32, String),
    Close(u64, String),
    /// How a tab sleep went, from the Chrome host: the tab and a fixed word.
    Tab(i64, String),
}

/// A command for the helper. The service sends these after each scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// `yes` is the label of the main button: "Close it" or "Sleep it".
    /// `icon` is what the card draws: an app's launcher ID, "tab", "service" or empty.
    Ask {
        card: u32,
        text: String,
        yes: String,
        icon: String,
    },
    Notice {
        card: u32,
        text: String,
        seconds: u32,
        icon: String,
    },
    Close {
        window: u64,
        pid: u32,
    },
    /// Goes to the Chrome host `host`, not to the desktop helper.
    SleepTab {
        host: String,
        id: i64,
        domain: String,
    },
}

/// Most things waiting between two scans. Anything more is a helper gone wild.
const MOST_WAITING: usize = 100;

#[derive(Default)]
pub struct Helper {
    /// The helper's bus name, set by any call that passed the check.
    name: Option<String>,
    windows: HashMap<u64, Window>,
    pub focus: Focus,
    /// Recent answers and results, for tests to read. Numbers and fixed words only.
    events: VecDeque<String>,
    cards: u32,
    said: VecDeque<Said>,
    to_send: Vec<Command>,
    /// The top-bar switch, waiting for the next scan to write it to the settings.
    act_request: Option<bool>,
    /// Whether acting is on, as the last scan saw it (shown in the menu).
    pub acting: bool,
    /// What the window may offer to rest, worked out only while the window is asking.
    candidates: Vec<Chosen>,
    wanted_at: Option<Instant>,
    /// Rest clicks (tab, app ID or domain) waiting for the next scan.
    rest_requests: Vec<(bool, String)>,
    /// "Make room now" was asked for and the next scan has not dealt with it yet.
    make_room: bool,
    /// What the scan says about the last "Make room now", in words.
    room_note: Option<String>,
    /// Focus mode: a start or an end waiting for the next scan, and what the window may show.
    focus_start: Option<crate::focus::Request>,
    focus_end: bool,
    focus_info: crate::focus::Info,
}

/// The window is asking if it asked this recently.
const WANTED_FOR: Duration = Duration::from_secs(10);

const KEPT_EVENTS: usize = 1000;

/// Fixed words the helper may answer with; anything else is dropped.
pub const OUTCOMES: [&str; 7] = [
    "asked",
    "closed",
    "still-open",
    "gone",
    "refused-changed",
    "refused-focused",
    "refused-recent",
];
pub const ANSWERS: [&str; 8] = [
    "stopped",
    "expired",
    "close",
    "not-now",
    "never",
    "timeout",
    "postponed",
    "busy",
];

impl Helper {
    pub fn seen(&mut self, name: &str) {
        self.name = Some(name.to_owned());
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The helper left: nothing it said can be relied on any more.
    pub fn gone(&mut self) {
        self.name = None;
        self.windows.clear();
        self.focus = Focus::default();
        self.said.clear();
        self.to_send.clear();
    }

    /// The user flipped the top-bar switch. Turning off also drops every close or sleep
    /// not yet sent, so nothing more goes out; the scan writes the setting down.
    pub fn request_acting(&mut self, on: bool) {
        self.act_request = Some(on);
        self.acting = on;
        if !on {
            self.to_send
                .retain(|c| !matches!(c, Command::Close { .. } | Command::SleepTab { .. }));
        }
    }

    pub fn take_act_request(&mut self) -> Option<bool> {
        self.act_request.take()
    }

    /// The window asked what could rest: work it out for the next few seconds.
    pub fn want_candidates(&mut self) -> Vec<Chosen> {
        self.wanted_at = Some(Instant::now());
        self.candidates.clone()
    }

    pub fn candidates_wanted(&self) -> bool {
        self.wanted_at.is_some_and(|at| at.elapsed() < WANTED_FOR)
    }

    pub fn set_candidates(&mut self, candidates: Vec<Chosen>) {
        self.candidates = candidates;
    }

    pub fn request_rest(&mut self, tab: bool, key: String) {
        if self.rest_requests.len() < MOST_WAITING {
            self.rest_requests.push((tab, key));
        }
    }

    /// The user asked for room now. The next scan looks for what can be freed and asks.
    pub fn request_make_room(&mut self) {
        self.make_room = true;
        self.room_note = None;
    }

    pub fn make_room_pending(&self) -> bool {
        self.make_room
    }

    pub fn take_make_room(&mut self) -> bool {
        std::mem::take(&mut self.make_room)
    }

    pub fn set_room_note(&mut self, note: String) {
        self.room_note = Some(note);
    }

    pub fn room_note(&self) -> Option<String> {
        self.room_note.clone()
    }

    pub fn request_focus(&mut self, request: crate::focus::Request) {
        self.focus_start = Some(request);
    }

    pub fn request_focus_end(&mut self) {
        self.focus_end = true;
    }

    pub fn take_focus_start(&mut self) -> Option<crate::focus::Request> {
        self.focus_start.take()
    }

    pub fn take_focus_end(&mut self) -> bool {
        std::mem::take(&mut self.focus_end)
    }

    pub fn set_focus_info(&mut self, info: crate::focus::Info) {
        self.focus_info = info;
    }

    pub fn focus_info(&self) -> crate::focus::Info {
        self.focus_info.clone()
    }

    pub fn take_rest_requests(&mut self) -> Vec<(bool, String)> {
        std::mem::take(&mut self.rest_requests)
    }

    /// Keeps what the helper said until acting reads it. Only fixed words get here.
    pub fn hear(&mut self, said: Said) {
        if self.said.len() == MOST_WAITING {
            self.said.pop_front();
        }
        self.said.push_back(said);
    }

    pub fn take_said(&mut self) -> Vec<Said> {
        self.said.drain(..).collect()
    }

    pub fn send(&mut self, command: Command) {
        if self.to_send.len() < MOST_WAITING {
            self.to_send.push(command);
        }
    }

    pub fn take_to_send(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.to_send)
    }

    /// `start_of` gives a process's start time, so a reused process ID is noticed.
    pub fn set_windows(
        &mut self,
        list: &[(u64, u32, String)],
        start_of: impl Fn(u32) -> Option<u64>,
    ) {
        self.windows = list
            .iter()
            .filter_map(|(id, pid, app)| {
                let start_time = start_of(*pid)?;
                let app = desktop_id(app).to_owned();
                Some((
                    *id,
                    Window {
                        pid: *pid,
                        start_time,
                        app,
                    },
                ))
            })
            .collect();
    }

    /// (window, process, app), for tests to read.
    pub fn windows(&self) -> Vec<(u64, u32, String)> {
        self.windows
            .iter()
            .map(|(&id, w)| (id, w.pid, w.app.clone()))
            .collect()
    }

    pub fn set_focus(&mut self, window: u64, pid: u32, app: &str) {
        self.focus = Focus {
            window,
            pid,
            app: desktop_id(app).to_owned(),
        };
    }

    /// Rechecked just before asking for a close.
    pub fn target(&self, window: u64, start_of: impl Fn(u32) -> Option<u64>) -> Target {
        if self.name.is_none() {
            return Target::NoHelper;
        }
        match self.windows.get(&window) {
            None => Target::UnknownWindow,
            Some(w) if start_of(w.pid) == Some(w.start_time) => Target::Ready(w.pid),
            Some(_) => Target::Changed,
        }
    }

    /// Kept only where something can read it: tests and test builds. A release
    /// build holds no history of what had focus.
    pub fn note(&mut self, event: String) {
        if !cfg!(any(test, feature = "test-hooks")) {
            return;
        }
        if self.events.len() == KEPT_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn events(&self) -> Vec<String> {
        self.events.iter().cloned().collect()
    }

    pub fn next_card(&mut self) -> u32 {
        self.cards += 1;
        self.cards
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helper() -> Helper {
        let mut h = Helper::default();
        h.seen(":1.5");
        h.set_windows(&[(7, 100, "a.desktop".into())], |_| Some(1));
        h
    }

    #[test]
    fn a_close_is_rechecked_against_the_process_start_time() {
        let h = helper();
        assert_eq!(h.target(7, |_| Some(1)), Target::Ready(100));
        assert_eq!(h.target(7, |_| Some(2)), Target::Changed);
        assert_eq!(h.target(7, |_| None), Target::Changed);
        assert_eq!(h.target(8, |_| Some(1)), Target::UnknownWindow);
    }

    #[test]
    fn nothing_is_trusted_once_the_helper_leaves() {
        let mut h = helper();
        h.set_focus(7, 100, "a.desktop");
        h.gone();
        assert_eq!(h.target(7, |_| Some(1)), Target::NoHelper);
        assert_eq!(h.focus, Focus::default());
    }

    #[test]
    fn focus_keeps_no_text_but_an_app_id() {
        let mut h = helper();
        h.set_focus(7, 100, "Secret plans - gedit");
        assert_eq!(h.focus.app, "");
        h.set_windows(&[(7, 100, "/home/x/plans".into())], |_| Some(1));
        assert_eq!(h.windows(), [(7, 100, String::new())]);
    }

    #[test]
    fn old_events_are_dropped() {
        let mut h = helper();
        for i in 0..KEPT_EVENTS + 50 {
            h.note(i.to_string());
        }
        assert_eq!(h.events().len(), KEPT_EVENTS);
        assert_eq!(h.events()[0], "50");
    }

    #[test]
    fn turning_acting_off_drops_what_was_not_yet_sent() {
        let mut h = Helper::default();
        h.send(Command::Close { window: 1, pid: 2 });
        h.send(Command::SleepTab {
            host: ":1.9".into(),
            id: 3,
            domain: "example.com".into(),
        });
        h.send(Command::Notice {
            card: 1,
            text: "x".into(),
            seconds: 15,
            icon: String::new(),
        });
        h.request_acting(false);
        assert_eq!(h.take_to_send().len(), 1);
        assert_eq!(h.take_act_request(), Some(false));
        assert_eq!(h.take_act_request(), None);
    }
}
