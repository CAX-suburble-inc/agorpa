//! Focus mode: the user picks the app they are working in and ticks what may rest. While it
//! is on, those items rest one at a time through the normal polite close, nothing else is
//! asked, and it ends by itself when the app's windows are gone or the timer runs out.
//! It never changes CPU priority: without admin rights a lowered priority cannot be put back.

use crate::trial::Chosen;

/// The most items one session may rest, and the longest a timer may be (12 hours).
pub const MOST_ITEMS: usize = 50;
pub const MOST_MINUTES: u32 = 12 * 60;

/// What the window asked for: the task's app ID, what to rest (tab?, key) and a timer in minutes (0 = none).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub task: String,
    pub items: Vec<(bool, String)>,
    pub minutes: u32,
}

/// What the window may show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub on: bool,
    pub task: String,
    /// Minutes until the timer ends it; 0 when there is none.
    pub minutes_left: u32,
    pub queued: u32,
    /// How the last session ended, in words; empty before the first.
    pub summary: String,
}

pub struct Session {
    pub task: String,
    pub started: i64,
    until: Option<i64>,
    /// What may rest, as ticked: (tab?, key). An item waits for the scan to list it as idle.
    wanted: Vec<(bool, String)>,
}

/// How long an item the scan does not list as idle is waited for, in seconds.
const PATIENCE: i64 = 120;

impl Session {
    pub fn start(req: &Request, now: i64) -> Session {
        // The task's own app is never rested, whatever was ticked.
        let wanted = req
            .items
            .iter()
            .filter(|(tab, key)| *tab || *key != req.task)
            .take(MOST_ITEMS)
            .cloned()
            .collect();
        Session {
            task: req.task.clone(),
            started: now,
            until: (req.minutes > 0).then(|| now + i64::from(req.minutes.min(MOST_MINUTES)) * 60),
            wanted,
        }
    }

    /// The next ticked item the scan lists as idle now. Items it never lists are dropped
    /// after `PATIENCE` seconds: they were not idle, so they are left alone.
    pub fn next(&mut self, found: &[Chosen], now: i64) -> Option<Chosen> {
        if now - self.started > PATIENCE {
            self.wanted.clear();
            return None;
        }
        let at = self
            .wanted
            .iter()
            .position(|(tab, key)| found.iter().any(|c| c.tab == *tab && c.key == *key))?;
        let (tab, key) = self.wanted.remove(at);
        found.iter().find(|c| c.tab == tab && c.key == key).cloned()
    }

    pub fn queued(&self) -> u32 {
        self.wanted.len() as u32
    }

    pub fn minutes_left(&self, now: i64) -> u32 {
        self.until
            .map_or(0, |u| ((u - now).max(0) as u32).div_ceil(60))
    }

    /// Why it should end now, if it should. `task_open` is whether any window of the task's
    /// app exists; it is only trusted when the desktop helper reports any windows at all.
    pub fn ending(&self, now: i64, task_open: bool, windows_known: bool) -> Option<&'static str> {
        if self.until.is_some_and(|u| now >= u) {
            Some("the timer ran out")
        } else if windows_known && !task_open {
            Some("the app you were working in closed")
        } else {
            None
        }
    }
}

/// "Focus on Terminal ended (the timer ran out). Rested 3, freed about 700 MB."
pub fn summary(name: &str, why: &str, rested: u32, mb: u32) -> String {
    if rested == 0 {
        format!("Focus on {name} ended ({why}). Nothing was rested.")
    } else {
        format!("Focus on {name} ended ({why}). Rested {rested}, freed about {mb} MB.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found() -> Vec<Chosen> {
        let c = |key: &str, tab, ram_mb| Chosen {
            key: key.into(),
            tab,
            ram_mb,
            idle_min: 30,
        };
        vec![
            c("terminal", false, 300),
            c("calc", false, 80),
            c("news.example", true, 90),
            c("notes", false, 200),
        ]
    }

    fn request(minutes: u32) -> Request {
        Request {
            task: "terminal".into(),
            items: vec![
                (false, "terminal".into()),
                (false, "calc".into()),
                (true, "news.example".into()),
                (false, "gone".into()),
            ],
            minutes,
        }
    }

    #[test]
    fn rests_only_what_was_ticked_and_is_listed_idle_and_never_the_task() {
        let mut s = Session::start(&request(0), 1000);
        // "terminal" is the task, so three of the four ticked items wait.
        assert_eq!(s.queued(), 3);
        assert_eq!(s.next(&found(), 1001).unwrap().key, "calc");
        assert_eq!(s.next(&found(), 1002).unwrap().key, "news.example");
        // "gone" is not listed idle: it waits, then is dropped. "notes" was never ticked.
        assert!(s.next(&found(), 1003).is_none());
        assert_eq!(s.queued(), 1);
        assert!(s.next(&found(), 1000 + PATIENCE + 1).is_none());
        assert_eq!(s.queued(), 0);
    }

    #[test]
    fn a_site_with_the_tasks_name_is_not_the_task() {
        let mut req = request(0);
        req.items.push((true, "terminal".into()));
        assert_eq!(Session::start(&req, 0).queued(), 4);
    }

    #[test]
    fn it_ends_on_the_timer_or_when_the_task_app_is_gone_but_not_when_nothing_is_known() {
        let s = Session::start(&request(60), 1000);
        assert_eq!(s.minutes_left(1000), 60);
        assert_eq!(s.minutes_left(1000 + 59 * 60 + 1), 1);
        assert_eq!(s.ending(1000 + 59 * 60, true, true), None);
        assert_eq!(s.ending(1000 + 3600, true, true), Some("the timer ran out"));
        assert_eq!(
            s.ending(1500, false, true),
            Some("the app you were working in closed")
        );
        // The desktop helper left: no windows are known, so that proves nothing.
        assert_eq!(s.ending(1500, false, false), None);
        let no_timer = Session::start(&request(0), 1000);
        assert_eq!(
            (
                no_timer.minutes_left(5000),
                no_timer.ending(10_000_000, true, true)
            ),
            (0, None)
        );
        // A silly timer is capped.
        assert_eq!(
            Session::start(&request(u32::MAX), 0).minutes_left(0),
            MOST_MINUTES
        );
    }

    #[test]
    fn the_summary_says_what_happened() {
        assert_eq!(
            summary("Terminal", "the timer ran out", 0, 0),
            "Focus on Terminal ended (the timer ran out). Nothing was rested."
        );
        assert!(
            summary("Terminal", "you ended it", 3, 700).ends_with("Rested 3, freed about 700 MB.")
        );
    }
}
