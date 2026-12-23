//! Acting for real, one item at a time (an app, or a tab in Chrome). The only way
//! anything gets closed or slept:
//!
//! 1. the trial's rules pick an idle item: an app on the allow list with a single
//!    window, or a tab on a site that is not on the never list;
//! 2. a card goes to the user: Ask ("Close it / Not now / Never close this", or
//!    "Sleep it" for a tab), or, for something the user has said yes to twice, a
//!    notice with Stop;
//! 3. only "Close it" or a notice that ran out leads on; then the process ID and start
//!    time (or the tab and its site), the focus and the brakes are checked again,
//!    right then;
//! 4. the helper is asked to close the window politely, or the Chrome host to sleep
//!    the tab. Nothing is ever forced, and a slept tab wakes only when the user clicks it;
//! 5. what was freed is measured and written down, and brakes and answers are saved.
//!
//! Nothing here talks to the bus: it reads what the helper and host said and queues
//! what to send, and the service sends it after the scan. Acting is off unless the
//! `act` setting is `on`.

use crate::helper::{Command, Helper, Said, Target as Found};
use crate::platform::{Look, Paths, launcher_name};
use crate::services::{Picked, Reader};
use crate::store::{Action, Activity, Answer, Kind, Level, Outcome, Rule, Store, Target};
use crate::tabs::{TabTarget, Tabs};
use crate::trial::Chosen;
use agorpa_core::rules::{Brakes, REGRET};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const MB: u64 = 1024 * 1024;
/// "Not now" (and an ask nobody answered) stops the asking about that item for this long.
const NOT_NOW: i64 = 2 * 3600;
/// A notice nobody answered (it runs 15 s) is dropped after this many seconds.
const GIVE_UP: i64 = 90;
/// An ask card waits out fullscreen or Do Not Disturb and then shows for 60 s, so it
/// may be answered hours later (the recheck still guards the close). Dropped after this.
const ASK_WAITS: i64 = 3 * 3600;
/// The helper waits 10 s for a window to close, then says so.
const CLOSE_WAIT: i64 = 30;
/// A service gets this long to stop: systemd asks it to finish and waits for it.
const STOP_WAIT: i64 = 150;
/// Less than this freed counts as nothing: the app is not offered again that day.
const SMALL_MB: u32 = 20;
/// Measure what was freed once the app has had this long to go.
const MEASURE_AFTER: i64 = 5;

/// Sleeping a tab can lose typing the page has not saved (accepted for v1, TRD).
const TAB_WARNING: &str = "Text you haven't sent in this tab may be lost.";

enum Subject {
    App {
        window: u64,
        pid: u32,
    },
    Tab {
        host: String,
        id: i64,
        domain: String,
    },
    /// A user service, with its CPU time and the moment it was picked, for the last look.
    Service {
        cpu_usec: u64,
        picked: i64,
    },
}

struct Current {
    key: String,
    subject: Subject,
    mb: u32,
    card: u32,
    ask: bool,
    since: i64,
    closing: bool,
}

impl Current {
    fn target(&self) -> Target {
        match self.subject {
            Subject::App { .. } => app(&self.key),
            Subject::Tab { .. } => site(&self.key),
            Subject::Service { .. } => service(&self.key),
        }
    }

    fn action(&self) -> Action {
        match self.subject {
            Subject::App { .. } => Action::Close,
            Subject::Tab { .. } => Action::Sleep,
            Subject::Service { .. } => Action::Stop,
        }
    }
}

struct Closed {
    key: String,
    tab: bool,
    at: i64,
    /// Seen without a window (or, for a tab, without the site in front) since: only
    /// then does it showing again mean the user came back.
    gone: bool,
}

pub struct Actor {
    brakes: Brakes,
    current: Option<Current>,
    snoozed: HashMap<String, i64>,
    /// Not offered again on this day (it did not close, or freed almost nothing).
    not_today: HashMap<String, String>,
    closed: Vec<Closed>,
    /// (app, process, MB before, when closed)
    measuring: Option<(String, u32, u32, i64)>,
    /// The user's own services, if this runs inside their systemd.
    services: Option<Reader>,
    /// Which processes have a connection open. Replaced in tests.
    connected: fn() -> Option<HashSet<u32>>,
    /// Stops a service politely (systemd asks it to finish). Replaced in tests.
    stopper: fn(&str) -> bool,
    /// "Make room now": what is still to be asked about, biggest first, one card at a time.
    room: Vec<Chosen>,
    /// The item of the card that came from that list, to see how it was answered.
    room_last: Option<String>,
}

/// "Make room now" asks about at most this many things.
pub const ROOM_MOST: usize = 3;

pub(crate) fn real_connected() -> Option<HashSet<u32>> {
    Some(
        crate::platform::sockets()?
            .keys()
            .map(|(pid, _)| *pid)
            .collect(),
    )
}

/// `systemctl --user stop`: asks the service to finish, as logging out would. systemd,
/// not AGORPA, decides how long to wait; the call returns at once.
fn real_stop(unit: &str) -> bool {
    std::process::Command::new("systemctl")
        .args(["--user", "stop", "--no-block", "--", unit])
        .status()
        .is_ok_and(|s| s.success())
}

fn secs(now: i64) -> Duration {
    Duration::from_secs(now.max(0) as u64)
}

fn app(key: &str) -> Target {
    Target {
        kind: Kind::App,
        key: key.to_owned(),
    }
}

fn service(key: &str) -> Target {
    Target {
        kind: Kind::Service,
        key: key.to_owned(),
    }
}

fn site(key: &str) -> Target {
    Target {
        kind: Kind::Site,
        key: key.to_owned(),
    }
}

/// The oldest-numbered tab of this site that may be slept right now, as
/// (host, tab ID, domain).
fn ready_tab(tabs: &Tabs, key: &str, now: i64) -> Option<(String, i64, String)> {
    let now_ms = now.max(0) as u64 * 1000;
    let mut rows: Vec<_> = tabs.rows().into_iter().filter(|r| r.2 == key).collect();
    rows.sort_by_key(|r| (r.0.clone(), r.1));
    rows.into_iter()
        .find_map(|(host, id, ..)| match tabs.target(&host, id, now_ms) {
            TabTarget::Ready(domain) => Some((host, id, domain)),
            _ => None,
        })
}

impl Actor {
    /// Starts from the brakes as they were saved. If they cannot be read, nothing
    /// is allowed: the strictest brakes, never the loosest.
    pub fn load(store: &Store, now: i64) -> Actor {
        let brakes = store.load_brakes(now).unwrap_or_else(|e| {
            eprintln!("agorpad: acting: brakes could not be read, so nothing will close: {e}");
            Brakes::restore(Vec::new(), 0, Duration::MAX / 2, secs(now))
        });
        Actor {
            brakes,
            current: None,
            snoozed: HashMap::new(),
            not_today: HashMap::new(),
            closed: Vec::new(),
            measuring: None,
            room: Vec::new(),
            room_last: None,
            services: None,
            connected: real_connected,
            stopper: real_stop,
        }
    }

    pub fn set_services(&mut self, reader: Option<Reader>) {
        self.services = reader;
    }

    /// Asks about stopping one unused user service. Always an ask card: a service never
    /// stops after a countdown, however often it was said yes to.
    pub fn offer_service(
        &mut self,
        pick: &Picked,
        store: &mut Store,
        helper: &mut Helper,
        now: i64,
    ) {
        if self.current.is_some() || helper.name().is_none() {
            return;
        }
        let key = &pick.unit;
        if self.avoid(store, now).contains(key) || !self.brakes.allows(key, secs(now)) {
            return;
        }
        match store.level_for(&service(key), now) {
            Ok(Level::Never) => return,
            Ok(_) => {}
            Err(e) => {
                eprintln!("agorpad: acting: {e}");
                return;
            }
        }
        let card = helper.next_card();
        helper.send(Command::Ask {
            card,
            text: format!(
                "Stop {}? It holds about {} MB and nothing has used it for {} min. \
                 You can start it again from AGORPA.",
                key.strip_suffix(".service").unwrap_or(key),
                pick.mb,
                pick.quiet_min
            ),
            yes: "Stop it".into(),
            icon: "service".into(),
        });
        self.current = Some(Current {
            key: key.clone(),
            subject: Subject::Service {
                cpu_usec: pick.cpu_usec,
                picked: now,
            },
            mb: pick.mb,
            card,
            ask: true,
            since: now,
            closing: false,
        });
    }

    /// The last look at a service: still the user's, still quiet, nobody connected.
    fn service_still_quiet(&self, key: &str, cpu_usec: u64, picked: i64, now: i64) -> bool {
        let Some(unit) = self.services.as_ref().and_then(|r| r.unit(key)) else {
            return false;
        };
        let elapsed = Duration::from_secs((now - picked).max(1) as u64);
        crate::services::still_quiet(&unit, cpu_usec, elapsed, (self.connected)().as_ref())
    }

    /// The user asked for room now: these can be freed, so ask about the biggest few, one
    /// card at a time, by the same rules as any other card.
    pub fn make_room(&mut self, mut found: Vec<Chosen>) {
        found.sort_by_key(|c| std::cmp::Reverse(c.ram_mb));
        found.truncate(ROOM_MOST);
        self.room = found;
        self.room_last = None;
    }

    /// Whether a card is open or more are queued by "Make room now".
    /// A card is open or something is closing.
    pub fn busy(&self) -> bool {
        self.current.is_some()
    }

    pub fn room_busy(&self) -> bool {
        self.current.is_some() || !self.room.is_empty()
    }

    /// Asks about the next item of "Make room now" when no card is open. A "Not now" or an
    /// ignored card ends the list: the user said enough.
    pub fn continue_room(
        &mut self,
        store: &mut Store,
        helper: &mut Helper,
        tabs: &Tabs,
        notice_seconds: u32,
        now: i64,
    ) {
        if self.current.is_some() || self.room.is_empty() {
            return;
        }
        if let Some(last) = self.room_last.take()
            && self.avoid(store, now).contains(&last)
        {
            self.room.clear();
            return;
        }
        while !self.room.is_empty() {
            let pick = self.room.remove(0);
            self.offer(&pick, store, helper, tabs, notice_seconds, now);
            if self.current.is_some() {
                self.room_last = Some(pick.key);
                return;
            }
        }
    }

    pub fn brakes(&self) -> &Brakes {
        &self.brakes
    }

    /// Items not to pick now: a card is open, or it was said no to, or nothing came of it.
    pub fn avoid(&self, store: &Store, now: i64) -> HashSet<String> {
        let day = store.local_day(now).unwrap_or_default();
        let mut avoid: HashSet<String> = self
            .snoozed
            .iter()
            .filter(|(_, until)| **until > now)
            .map(|(key, _)| key.clone())
            .collect();
        avoid.extend(
            self.not_today
                .iter()
                .filter(|(_, d)| **d == day)
                .map(|(key, _)| key.clone()),
        );
        avoid.extend(self.current.iter().map(|c| c.key.clone()));
        avoid
    }

    fn save(&self, store: &mut Store) {
        if let Err(e) = store.save_brakes(&self.brakes) {
            eprintln!("agorpad: acting: brakes not saved: {e}");
        }
    }

    fn log(&self, store: &mut Store, now: i64, what: (Target, Action), outcome: Outcome, mb: u32) {
        let activity = Activity {
            time: now,
            action: what.1,
            target: what.0,
            mb_freed: mb,
            outcome,
        };
        if let Err(e) = store.log(&activity) {
            eprintln!("agorpad: acting: {e}");
        }
    }

    fn failed(&mut self, store: &mut Store, now: i64) {
        self.brakes.result(false, secs(now));
        self.save(store);
    }

    /// The user clicked Rest: the same checks as an offer, then straight to the recheck
    /// and the polite close, with no card. A Never item is left alone. Brakes still apply.
    pub fn rest(
        &mut self,
        pick: &Chosen,
        store: &mut Store,
        helper: &mut Helper,
        tabs: &Tabs,
        now: i64,
        start_of: impl Fn(u32) -> Option<u64>,
    ) {
        if self.current.is_some() || helper.name().is_none() {
            return;
        }
        let key = &pick.key;
        if !self.brakes.allows(key, secs(now)) {
            return;
        }
        let subject = if pick.tab {
            let Some((host, id, domain)) = ready_tab(tabs, key, now) else {
                return;
            };
            Subject::Tab { host, id, domain }
        } else {
            let mut here = helper.windows().into_iter().filter(|(_, _, a)| a == key);
            let (Some((window, pid, _)), None) = (here.next(), here.next()) else {
                return;
            };
            Subject::App { window, pid }
        };
        let target = if pick.tab { site(key) } else { app(key) };
        if !matches!(store.level_for(&target, now), Ok(level) if level != Level::Never) {
            return;
        }
        self.current = Some(Current {
            key: key.clone(),
            subject,
            mb: pick.ram_mb,
            card: helper.next_card(),
            ask: false,
            since: now,
            closing: false,
        });
        self.recheck_and_act(store, helper, tabs, now, &start_of);
    }

    /// Offers the pick to the user, if nothing else is going on. At most one card.
    pub fn offer(
        &mut self,
        pick: &Chosen,
        store: &mut Store,
        helper: &mut Helper,
        tabs: &Tabs,
        notice_seconds: u32,
        now: i64,
    ) {
        if self.current.is_some() || helper.name().is_none() {
            return;
        }
        let key = &pick.key;
        if self.avoid(store, now).contains(key) || !self.brakes.allows(key, secs(now)) {
            return;
        }
        let subject = if pick.tab {
            let Some((host, id, domain)) = ready_tab(tabs, key, now) else {
                return;
            };
            Subject::Tab { host, id, domain }
        } else {
            let mut here = helper.windows().into_iter().filter(|(_, _, a)| a == key);
            let (Some((window, pid, _)), None) = (here.next(), here.next()) else {
                return;
            };
            Subject::App { window, pid }
        };
        let target = if pick.tab { site(key) } else { app(key) };
        let level = match store.level_for(&target, now) {
            Ok(Level::Never) => return,
            Ok(level) => level,
            Err(e) => {
                eprintln!("agorpad: acting: {e}");
                return;
            }
        };
        let card = helper.next_card();
        helper.send(match (&subject, level == Level::Notify) {
            (Subject::App { .. }, true) => {
                let name = launcher_name(&Paths::system(), key).unwrap_or_else(|| key.clone());
                Command::Notice {
                    card,
                    // The helper shows the countdown on its own line.
                    text: format!("Closing {name} · frees about {} MB", pick.ram_mb),
                    seconds: notice_seconds,
                    icon: agorpa_core::helper::desktop_id(key).to_owned(),
                }
            }
            (Subject::App { .. }, false) => {
                let name = launcher_name(&Paths::system(), key).unwrap_or_else(|| key.clone());
                Command::Ask {
                    card,
                    text: format!(
                        "{name} has been idle for {} min and holds about {} MB. Close it?",
                        pick.idle_min, pick.ram_mb
                    ),
                    yes: "Close it".into(),
                    icon: agorpa_core::helper::desktop_id(key).to_owned(),
                }
            }
            (Subject::Tab { .. }, true) => Command::Notice {
                card,
                text: format!(
                    "Sleeping a tab on {key} · frees about {} MB. {TAB_WARNING}",
                    pick.ram_mb
                ),
                seconds: notice_seconds,
                icon: "tab".into(),
            },
            // Services are offered by `offer_service`, never from here.
            (Subject::Service { .. }, _) => return,
            (Subject::Tab { .. }, false) => Command::Ask {
                card,
                text: format!(
                    "A tab on {key} has been idle for {} min. Put it to sleep? \
                     It wakes when you click it. {TAB_WARNING}",
                    pick.idle_min
                ),
                yes: "Sleep it".into(),
                icon: "tab".into(),
            },
        });
        self.current = Some(Current {
            key: key.clone(),
            subject,
            mb: pick.ram_mb,
            card,
            ask: level != Level::Notify,
            since: now,
            closing: false,
        });
    }

    /// Call after every scan, before picking: hears the helper and the Chrome host,
    /// drops what went stale, and notices an item coming back soon after it was closed.
    pub fn listen(
        &mut self,
        store: &mut Store,
        helper: &mut Helper,
        tabs: &Tabs,
        windows: &[(u32, String)],
        now: i64,
        start_of: impl Fn(u32) -> Option<u64>,
    ) {
        let mut heard = helper.take_said();
        // A Stop beats the end of a notice heard in the same scan, whichever came
        // first: the user pressed it, so nothing closes. The sort keeps the rest in order.
        heard.sort_by_key(|said| !matches!(said, Said::Card(_, a) if a == "stopped"));
        for said in heard {
            match said {
                Said::Card(card, answer) => {
                    self.card(card, &answer, store, helper, tabs, now, &start_of)
                }
                Said::Close(window, outcome) => self.closing(window, &outcome, store, now),
                Said::Tab(id, outcome) => self.tab_result(id, &outcome, store, now),
            }
        }
        self.tick(store, helper, now);
        let front: HashSet<String> = tabs
            .rows()
            .into_iter()
            .filter(|r| r.3)
            .map(|r| r.2)
            .collect();
        self.regret(windows, &front, store, now);
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &mut self,
        card: u32,
        answer: &str,
        store: &mut Store,
        helper: &mut Helper,
        tabs: &Tabs,
        now: i64,
        start_of: &impl Fn(u32) -> Option<u64>,
    ) {
        let Some(current) = self
            .current
            .as_ref()
            .filter(|c| c.card == card && !c.closing)
        else {
            return;
        };
        let (key, target) = (current.key.clone(), current.target());
        let said = |store: &mut Store, how| {
            if let Err(e) = store.answer(&target, how, now) {
                eprintln!("agorpad: acting: {e}");
            }
        };
        match answer {
            "close" => {
                said(store, Answer::Yes);
                self.recheck_and_act(store, helper, tabs, now, start_of);
            }
            // The notice ran out without a Stop. That is not a yes: it teaches nothing.
            "expired" => self.recheck_and_act(store, helper, tabs, now, start_of),
            "stopped" => {
                said(store, Answer::Stop);
                self.failed(store, now);
                if let Some(current) = &self.current {
                    self.log(
                        store,
                        now,
                        (current.target(), current.action()),
                        Outcome::Undone,
                        0,
                    );
                }
                self.current = None;
            }
            "not-now" | "timeout" => {
                self.snoozed.insert(key, now + NOT_NOW);
                self.current = None;
            }
            "never" => {
                let rule = Rule {
                    target,
                    level: Level::Never,
                    yes_count: 0,
                    stop_count: 0,
                    updated: now,
                    last_stop: None,
                };
                if let Err(e) = store.set_rule(&rule) {
                    eprintln!("agorpad: acting: {e}");
                }
                self.current = None;
            }
            // Postponed (fullscreen or Do Not Disturb) or busy: nothing happened, and
            // it can be asked again.
            _ => self.current = None,
        }
    }

    /// The last look before acting. Anything that changed means nothing is done.
    fn recheck_and_act(
        &mut self,
        store: &mut Store,
        helper: &mut Helper,
        tabs: &Tabs,
        now: i64,
        start_of: &impl Fn(u32) -> Option<u64>,
    ) {
        let Some(mut current) = self.current.take() else {
            return;
        };
        let same = match &current.subject {
            Subject::App { window, pid } => {
                let one_window = helper
                    .windows()
                    .iter()
                    .filter(|(_, _, a)| *a == current.key)
                    .count()
                    == 1;
                one_window
                    && helper.target(*window, start_of) == Found::Ready(*pid)
                    && helper.focus.app != current.key
            }
            Subject::Tab { host, id, domain } => {
                tabs.target(host, *id, now.max(0) as u64 * 1000) == TabTarget::Ready(domain.clone())
            }
            Subject::Service { cpu_usec, picked } => {
                self.service_still_quiet(&current.key, *cpu_usec, *picked, now)
            }
        };
        if !(same && self.brakes.allows(&current.key, secs(now))) {
            self.log(
                store,
                now,
                (current.target(), current.action()),
                Outcome::Refused,
                0,
            );
            return;
        }
        self.brakes.acted(&current.key, secs(now));
        self.save(store);
        if matches!(current.subject, Subject::Service { .. }) {
            if !(self.stopper)(&current.key) {
                self.failed(store, now);
                self.log(
                    store,
                    now,
                    (current.target(), current.action()),
                    Outcome::Refused,
                    0,
                );
                return;
            }
            current.closing = true;
            current.since = now;
            self.current = Some(current);
            return;
        }
        helper.send(match &current.subject {
            Subject::App { window, pid } => Command::Close {
                window: *window,
                pid: *pid,
            },
            Subject::Tab { host, id, domain } => Command::SleepTab {
                host: host.clone(),
                id: *id,
                domain: domain.clone(),
            },
            Subject::Service { .. } => return,
        });
        current.closing = true;
        current.since = now;
        self.current = Some(current);
    }

    fn closing(&mut self, window: u64, outcome: &str, store: &mut Store, now: i64) {
        let Some(current) = self.current.as_ref().filter(|c| {
            c.closing && matches!(c.subject, Subject::App { window: w, .. } if w == window)
        }) else {
            return;
        };
        let (key, mb) = (current.key.clone(), current.mb);
        let Subject::App { pid, .. } = current.subject else {
            return;
        };
        let what = (current.target(), current.action());
        match outcome {
            // The helper asked politely and is waiting to see.
            "asked" => {}
            "closed" => {
                self.brakes.result(true, secs(now));
                self.save(store);
                self.closed.push(Closed {
                    key: key.clone(),
                    tab: false,
                    at: now,
                    gone: false,
                });
                self.measuring = Some((key, pid, mb, now));
                self.current = None;
            }
            "still-open" => {
                self.failed(store, now);
                self.not_again_today(&key, store, now);
                self.log(store, now, what, Outcome::Refused, 0);
                self.current = None;
            }
            // The window went by itself: nothing to do or to count.
            "gone" => self.current = None,
            // The helper refused (changed, in front, used a moment ago): all is as it was.
            _ => {
                self.log(store, now, what, Outcome::Refused, 0);
                self.current = None;
            }
        }
    }

    /// How a tab sleep went, as the Chrome host said it.
    fn tab_result(&mut self, id: i64, outcome: &str, store: &mut Store, now: i64) {
        let Some(current) = self
            .current
            .as_ref()
            .filter(|c| c.closing && matches!(c.subject, Subject::Tab { id: i, .. } if i == id))
        else {
            return;
        };
        let (key, mb) = (current.key.clone(), current.mb);
        let what = (current.target(), current.action());
        match outcome {
            "slept" => {
                self.brakes.result(true, secs(now));
                self.save(store);
                self.closed.push(Closed {
                    key,
                    tab: true,
                    at: now,
                    gone: false,
                });
                // A tab's own memory cannot be told apart in Chrome: this is the share
                // the pick was based on.
                self.log(store, now, what, Outcome::Done, mb);
            }
            "gone" => {}
            "failed" => {
                self.failed(store, now);
                self.not_again_today(&key, store, now);
                self.log(store, now, what, Outcome::Refused, 0);
            }
            // The extension refused (in front, playing, changed, used a moment ago).
            _ => self.log(store, now, what, Outcome::Refused, 0),
        }
        self.current = None;
    }

    fn not_again_today(&mut self, key: &str, store: &Store, now: i64) {
        if let Ok(day) = store.local_day(now) {
            self.not_today.insert(key.to_owned(), day);
        }
    }

    fn tick(&mut self, store: &mut Store, helper: &Helper, now: i64) {
        let Some(current) = &self.current else { return };
        let what = (current.target(), current.action());
        if current.closing && matches!(current.subject, Subject::Service { .. }) {
            let (key, mb) = (current.key.clone(), current.mb);
            let gone = self.services.as_ref().is_none_or(|r| !r.running(&key));
            if gone {
                self.brakes.result(true, secs(now));
                self.save(store);
                self.log(store, now, what, Outcome::Done, mb);
                self.current = None;
            } else if now - current.since > STOP_WAIT {
                // systemd is still waiting for it: that is not a stop that worked.
                self.failed(store, now);
                self.not_again_today(&key, store, now);
                self.log(store, now, what, Outcome::Refused, 0);
                self.current = None;
            }
        } else if current.closing && now - current.since > CLOSE_WAIT {
            // It never said how the close went: count it as one that failed.
            self.failed(store, now);
            self.log(store, now, what, Outcome::Refused, 0);
            self.current = None;
        } else if !current.closing {
            let limit = if current.ask { ASK_WAITS } else { GIVE_UP };
            if now - current.since > limit || helper.name().is_none() {
                self.current = None;
            }
        }
    }

    /// An item that comes back within ten minutes of being closed was closed too soon:
    /// that counts as a Stop, and it is asked about again. For an app, back means a
    /// window again; for a site, a tab of it in front.
    fn regret(
        &mut self,
        windows: &[(u32, String)],
        front: &HashSet<String>,
        store: &mut Store,
        now: i64,
    ) {
        self.closed.retain(|c| now - c.at < REGRET.as_secs() as i64);
        let mut back = Vec::new();
        for c in &mut self.closed {
            let open = if c.tab {
                front.contains(&c.key)
            } else {
                windows.iter().any(|(_, a)| *a == c.key)
            };
            if !open {
                c.gone = true;
            } else if c.gone {
                back.push((c.key.clone(), c.tab));
            }
        }
        for (key, tab) in back {
            self.closed.retain(|c| !(c.key == key && c.tab == tab));
            let target = if tab { site(&key) } else { app(&key) };
            if let Err(e) = store.answer(&target, Answer::Stop, now) {
                eprintln!("agorpad: acting: {e}");
            }
        }
    }

    /// Call at every sample: measures what a close really freed. An app that went but
    /// freed almost nothing is not offered again that day.
    pub fn sampled(&mut self, store: &mut Store, look: &Look, now: i64) {
        let Some((key, pid, before, at)) = self.measuring.clone() else {
            return;
        };
        if now - at < MEASURE_AFTER {
            return;
        }
        let left: u64 = match look.apps.get(&key) {
            Some(members) => look
                .procs
                .iter()
                .filter(|p| members.pids.contains(&p.pid))
                .map(|p| p.ram)
                .sum(),
            // No window now: what the window's own process still holds, if it runs on.
            None => look
                .procs
                .iter()
                .filter(|p| p.pid == pid)
                .map(|p| p.ram)
                .sum(),
        };
        let freed = before.saturating_sub((left / MB) as u32);
        self.log(store, now, (app(&key), Action::Close), Outcome::Done, freed);
        if freed < SMALL_MB {
            self.not_again_today(&key, store, now);
        }
        self.measuring = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Proc;
    use std::fs;
    use std::path::PathBuf;

    const NOW: i64 = 1_800_000_000;
    const APP: &str = "org.gnome.Nautilus.desktop";

    struct Fixture {
        folder: PathBuf,
        store: Store,
        helper: Helper,
        tabs: Tabs,
        actor: Actor,
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            let folder =
                std::env::temp_dir().join(format!("agorpa-act-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            let (store, _) = Store::open(&folder, NOW).unwrap();
            let mut helper = Helper::default();
            helper.seen(":1.5");
            helper.set_windows(&[(7, 100, APP.into())], |_| Some(1));
            let actor = Actor::load(&store, NOW);
            Fixture {
                folder,
                store,
                helper,
                tabs: Tabs::default(),
                actor,
            }
        }

        fn pick(&self) -> Chosen {
            Chosen {
                key: APP.into(),
                tab: false,
                ram_mb: 300,
                idle_min: 20,
            }
        }

        fn offer(&mut self, now: i64) -> Vec<Command> {
            let pick = self.pick();
            self.actor.offer(
                &pick,
                &mut self.store,
                &mut self.helper,
                &self.tabs,
                crate::manage::UserSettings::default().notice_seconds,
                now,
            );
            self.helper.take_to_send()
        }

        /// A click on Rest, with the start time the helper listed for the window.
        fn rest(&mut self, now: i64, start: u64) -> Vec<Command> {
            let pick = self.pick();
            self.actor.rest(
                &pick,
                &mut self.store,
                &mut self.helper,
                &self.tabs,
                now,
                |_| Some(start),
            );
            self.helper.take_to_send()
        }

        fn say(&mut self, said: Said, now: i64, start: u64) -> Vec<Command> {
            self.helper.hear(said);
            self.actor.listen(
                &mut self.store,
                &mut self.helper,
                &self.tabs,
                &[(100, APP.into())],
                now,
                |_| Some(start),
            );
            self.helper.take_to_send()
        }

        fn level(&self, now: i64) -> Level {
            self.store.level_for(&app(APP), now).unwrap()
        }

        fn activity(&self) -> Vec<(Outcome, u32)> {
            self.store
                .activity()
                .unwrap()
                .iter()
                .map(|a| (a.outcome, a.mb_freed))
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    fn closes() -> Vec<Command> {
        vec![Command::Close {
            window: 7,
            pid: 100,
        }]
    }

    fn proc(pid: u32, mb: u64) -> Proc {
        Proc {
            pid,
            ram: mb * MB,
            ..Proc::default()
        }
    }

    #[test]
    fn yes_means_recheck_then_a_polite_close_then_a_measure() {
        let mut f = Fixture::new("yes");
        let sent = f.offer(NOW);
        let [Command::Ask { card, text, .. }] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert!(text.contains("idle for 20 min") && text.contains("300 MB"));
        let card = *card;
        // Nothing closes before the answer.
        assert!(
            f.say(Said::Close(7, "closed".into()), NOW + 1, 1)
                .is_empty()
        );
        assert_eq!(
            f.say(Said::Card(card, "close".into()), NOW + 5, 1),
            closes()
        );
        assert_eq!(f.level(NOW + 6), Level::Ask);
        assert_eq!(f.store.rules().unwrap()[0].yes_count, 1);
        assert!(f.say(Said::Close(7, "asked".into()), NOW + 6, 1).is_empty());
        f.say(Said::Close(7, "closed".into()), NOW + 16, 1);
        assert!(!f.actor.brakes().allows(APP, secs(NOW + 16)));
        // The app is gone: 300 MB freed, and that is written down.
        f.actor.sampled(&mut f.store, &Look::default(), NOW + 25);
        assert_eq!(f.activity(), [(Outcome::Done, 300)]);
        // And the brakes were saved.
        let saved = f.store.load_brakes(NOW + 30).unwrap();
        assert!(!saved.allows(APP, secs(NOW + 30)));
    }

    #[test]
    fn a_click_on_rest_closes_without_a_card_but_keeps_every_guard() {
        // The user's own yes: no card, straight to the polite close, and it is logged.
        let mut f = Fixture::new("rest");
        assert_eq!(f.rest(NOW, 1), closes());
        f.say(Said::Close(7, "closed".into()), NOW + 10, 1);
        f.actor.sampled(&mut f.store, &Look::default(), NOW + 20);
        assert_eq!(f.activity(), [(Outcome::Done, 300)]);
        // Resting does not teach the ladder anything: it was not a card answer.
        assert!(f.store.rules().unwrap().is_empty());

        // A process ID that now belongs to another process is not closed.
        let mut f = Fixture::new("rest-reused");
        assert!(f.rest(NOW, 2).is_empty());
        assert_eq!(f.activity(), [(Outcome::Refused, 0)]);

        // Whatever is in front by then is not closed.
        let mut f = Fixture::new("rest-front");
        f.helper.set_focus(7, 100, APP);
        assert!(f.rest(NOW, 1).is_empty());
        assert_eq!(f.activity(), [(Outcome::Refused, 0)]);

        // Never means never, even for a click.
        let mut f = Fixture::new("rest-never");
        crate::manage::move_rule(&mut f.store, app(APP), Level::Never, NOW).unwrap();
        assert!(f.rest(NOW, 1).is_empty());
        assert!(f.activity().is_empty());

        // Paused brakes hold for a click too.
        let mut f = Fixture::new("rest-brakes");
        assert_eq!(f.rest(NOW, 1), closes());
        assert!(!f.actor.brakes().allows(APP, secs(NOW + 1)));
        f.say(Said::Close(7, "closed".into()), NOW + 10, 1);
        assert!(f.rest(NOW + 11, 1).is_empty());
    }

    #[test]
    fn a_process_id_that_now_belongs_to_another_process_is_not_closed() {
        let mut f = Fixture::new("reused");
        let [Command::Ask { card, .. }] = f.offer(NOW)[..] else {
            panic!()
        };
        // The start time is not the one the helper listed (1).
        assert!(
            f.say(Said::Card(card, "close".into()), NOW + 5, 2)
                .is_empty()
        );
        assert_eq!(f.activity(), [(Outcome::Refused, 0)]);
        assert!(f.actor.brakes().allows(APP, secs(NOW + 6)));
    }

    #[test]
    fn something_in_front_by_then_is_not_closed() {
        let mut f = Fixture::new("front");
        let [Command::Ask { card, .. }] = f.offer(NOW)[..] else {
            panic!()
        };
        f.helper.set_focus(7, 100, APP);
        assert!(
            f.say(Said::Card(card, "close".into()), NOW + 5, 1)
                .is_empty()
        );
        assert_eq!(f.activity(), [(Outcome::Refused, 0)]);
    }

    #[test]
    fn only_a_single_window_app_is_offered() {
        let mut f = Fixture::new("windows");
        f.helper
            .set_windows(&[(7, 100, APP.into()), (8, 100, APP.into())], |_| Some(1));
        assert!(f.offer(NOW).is_empty());
        f.helper.gone();
        f.helper.seen(":1.5");
        f.helper.set_windows(&[(7, 100, APP.into())], |_| Some(1));
        assert_eq!(f.offer(NOW).len(), 1);
        // Only one card at a time.
        assert!(f.offer(NOW + 1).is_empty());
    }

    #[test]
    fn not_now_and_an_ignored_card_stop_the_asking_for_two_hours() {
        for answer in ["not-now", "timeout"] {
            let mut f = Fixture::new(answer);
            let [Command::Ask { card, .. }] = f.offer(NOW)[..] else {
                panic!()
            };
            assert!(
                f.say(Said::Card(card, answer.into()), NOW + 60, 1)
                    .is_empty()
            );
            assert!(f.offer(NOW + 61).is_empty());
            assert!(f.actor.avoid(&f.store, NOW + 61).contains(APP));
            assert!(f.offer(NOW + 2 * 3600 - 1).is_empty());
            assert_eq!(f.offer(NOW + 2 * 3600 + 61).len(), 1, "{answer}");
            // It neither taught the ladder nor counted against the brakes.
            assert!(f.store.rules().unwrap().is_empty());
            assert!(f.actor.brakes().allows(APP, secs(NOW + 62)));
        }
    }

    #[test]
    fn make_room_asks_about_the_biggest_one_card_at_a_time_and_stops_at_not_now() {
        const CALC: &str = "org.gnome.Calculator.desktop";
        let chosen = |key: &str, ram_mb| Chosen {
            key: key.into(),
            tab: false,
            ram_mb,
            idle_min: 30,
        };
        let settings = crate::manage::UserSettings::default().notice_seconds;
        for answer in ["not-now", "never"] {
            let mut f = Fixture::new(&format!("room-{answer}"));
            f.helper
                .set_windows(&[(7, 100, APP.into()), (8, 101, CALC.into())], |_| Some(1));
            // The biggest has no window any more, so it is skipped without a card.
            f.actor.make_room(vec![
                chosen(CALC, 50),
                chosen(APP, 300),
                chosen("gone.desktop", 900),
                chosen("fourth.desktop", 1),
            ]);
            assert!(f.actor.room_busy());
            f.actor
                .continue_room(&mut f.store, &mut f.helper, &f.tabs, settings, NOW);
            let [Command::Ask { card, .. }] = f.helper.take_to_send()[..] else {
                panic!("{answer}: the biggest that can be asked about comes first, alone")
            };
            // While that card is open, nothing else is asked.
            f.actor
                .continue_room(&mut f.store, &mut f.helper, &f.tabs, settings, NOW + 1);
            assert!(f.helper.take_to_send().is_empty());
            f.say(Said::Card(card, answer.into()), NOW + 5, 1);
            f.actor
                .continue_room(&mut f.store, &mut f.helper, &f.tabs, settings, NOW + 6);
            let next = f.helper.take_to_send();
            if answer == "not-now" {
                assert!(next.is_empty(), "not now ends the list");
                assert!(!f.actor.room_busy());
            } else {
                assert!(matches!(next[..], [Command::Ask { .. }]), "{next:?}");
            }
        }
    }

    thread_local! {
        /// How many times the pretend `systemctl stop` ran on this test's thread.
        static STOPPED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    fn stopped_ok(_: &str) -> bool {
        STOPPED.with(|n| n.set(n.get() + 1));
        true
    }

    fn stops() -> u32 {
        STOPPED.with(|n| n.get())
    }

    fn nobody_connected() -> Option<HashSet<u32>> {
        Some(HashSet::new())
    }

    fn pid_900_connected() -> Option<HashSet<u32>> {
        Some(HashSet::from([900]))
    }

    /// A pretend user systemd with one running service of the user's own.
    fn with_service(f: &mut Fixture, name: &str) -> PathBuf {
        let root = f.folder.join("cg");
        let unit = root.join("slice/n8n.service");
        fs::create_dir_all(&unit).unwrap();
        fs::create_dir_all(root.join("units")).unwrap();
        fs::write(root.join("units/n8n.service"), "[Service]\n").unwrap();
        fs::write(unit.join("memory.current"), format!("{}\n", 450 * MB)).unwrap();
        fs::write(unit.join("cpu.stat"), "usage_usec 5000000\n").unwrap();
        fs::write(unit.join("cgroup.procs"), "900\n").unwrap();
        f.actor.set_services(Some(Reader::at(
            root.join("slice"),
            vec![root.join("units")],
        )));
        f.actor.stopper = stopped_ok;
        let _ = name;
        unit
    }

    fn n8n() -> Picked {
        Picked {
            unit: "n8n.service".into(),
            mb: 450,
            quiet_min: 190,
            cpu_usec: 5_000_000,
        }
    }

    #[test]
    fn a_service_is_asked_about_rechecked_stopped_politely_and_measured() {
        let mut f = Fixture::new("service");
        let unit = with_service(&mut f, "n8n");
        f.actor.connected = nobody_connected;
        let before = stops();
        f.actor
            .offer_service(&n8n(), &mut f.store, &mut f.helper, NOW);
        let [
            Command::Ask {
                card, text, yes, ..
            },
        ] = &f.helper.take_to_send()[..]
        else {
            panic!("an ask card, never a countdown notice")
        };
        assert_eq!(yes, "Stop it");
        assert!(
            text.starts_with("Stop n8n? It holds about 450 MB"),
            "{text}"
        );
        let card = *card;
        // Nothing is stopped until the user says yes.
        assert_eq!(stops(), before);
        f.say(Said::Card(card, "close".into()), NOW + 600, 1);
        assert_eq!(stops(), before + 1, "stopped once, politely");
        // Still running: nothing is claimed yet.
        f.say(Said::Card(0, "x".into()), NOW + 610, 1);
        assert!(f.activity().is_empty());
        fs::remove_dir_all(&unit).unwrap();
        f.say(Said::Card(0, "x".into()), NOW + 620, 1);
        assert_eq!(f.activity(), vec![(Outcome::Done, 450)]);
    }

    #[test]
    fn a_service_someone_connected_to_or_that_worked_is_not_stopped() {
        for why in ["connected", "worked", "gone"] {
            let mut f = Fixture::new(&format!("service-{why}"));
            let unit = with_service(&mut f, "n8n");
            f.actor.connected = nobody_connected;
            f.actor
                .offer_service(&n8n(), &mut f.store, &mut f.helper, NOW);
            let [Command::Ask { card, .. }] = f.helper.take_to_send()[..] else {
                panic!()
            };
            match why {
                "connected" => f.actor.connected = pid_900_connected,
                // A minute of work since the pick, in ten minutes.
                "worked" => fs::write(unit.join("cpu.stat"), "usage_usec 70000000\n").unwrap(),
                _ => fs::remove_dir_all(&unit).unwrap(),
            }
            let before = stops();
            f.say(Said::Card(card, "close".into()), NOW + 600, 1);
            assert_eq!(stops(), before, "{why}: nothing stopped");
            assert_eq!(f.activity(), vec![(Outcome::Refused, 0)], "{why}");
        }
    }

    #[test]
    fn a_service_is_not_offered_when_never_is_set_or_the_user_said_not_now() {
        let mut f = Fixture::new("service-never");
        with_service(&mut f, "n8n");
        f.store
            .set_rule(&Rule {
                target: service("n8n.service"),
                level: Level::Never,
                yes_count: 0,
                stop_count: 0,
                updated: NOW,
                last_stop: None,
            })
            .unwrap();
        f.actor
            .offer_service(&n8n(), &mut f.store, &mut f.helper, NOW);
        assert!(f.helper.take_to_send().is_empty());
    }

    #[test]
    fn never_close_this_is_kept_and_obeyed() {
        let mut f = Fixture::new("never");
        let [Command::Ask { card, .. }] = f.offer(NOW)[..] else {
            panic!()
        };
        f.say(Said::Card(card, "never".into()), NOW + 3, 1);
        assert_eq!(f.level(NOW + 4), Level::Never);
        assert!(f.offer(NOW + 3 * DAY).is_empty());
    }

    const DAY: i64 = 24 * 3600;

    #[test]
    fn after_two_yeses_a_notice_comes_and_stop_goes_back_to_asking() {
        let mut f = Fixture::new("stop");
        for i in 0..2 {
            let t = NOW + i * 4000;
            let [Command::Ask { card, .. }] = f.offer(t)[..] else {
                panic!("{i}")
            };
            assert_eq!(f.say(Said::Card(card, "close".into()), t + 2, 1), closes());
            f.say(Said::Close(7, "closed".into()), t + 3, 1);
            // The app is opened and used again, but not within ten minutes.
            f.helper.set_windows(&[(7, 100, APP.into())], |_| Some(1));
        }
        assert_eq!(f.level(NOW + 9000), Level::Notify);
        let t = NOW + 9000;
        let sent = f.offer(t);
        let [Command::Notice { card, seconds, .. }] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!(*seconds, 15);
        let card = *card;
        assert!(
            f.say(Said::Card(card, "stopped".into()), t + 4, 1)
                .is_empty()
        );
        assert_eq!(f.level(t + 5), Level::Ask);
        assert!(f.activity().contains(&(Outcome::Undone, 0)));
    }

    #[test]
    fn a_notice_that_runs_out_closes_and_teaches_nothing() {
        let mut f = Fixture::new("expired");
        let rule = Rule {
            target: app(APP),
            level: Level::Notify,
            yes_count: 2,
            stop_count: 0,
            updated: NOW - 10,
            last_stop: None,
        };
        f.store.set_rule(&rule).unwrap();
        let [Command::Notice { card, .. }] = f.offer(NOW)[..] else {
            panic!()
        };
        assert_eq!(
            f.say(Said::Card(card, "expired".into()), NOW + 15, 1),
            closes()
        );
        assert_eq!(f.store.rules().unwrap()[0].yes_count, 2);
    }

    #[test]
    fn a_notice_nobody_answers_is_dropped_but_an_ask_may_wait_hours() {
        let mut f = Fixture::new("waits");
        let rule = Rule {
            target: app(APP),
            level: Level::Notify,
            yes_count: 2,
            stop_count: 0,
            updated: NOW - 10,
            last_stop: None,
        };
        f.store.set_rule(&rule).unwrap();
        let [Command::Notice { text, .. }] = &f.offer(NOW)[..] else {
            panic!()
        };
        assert!(
            text.starts_with("Closing ") && text.ends_with("frees about 300 MB"),
            "{text}"
        );
        f.actor
            .listen(&mut f.store, &mut f.helper, &f.tabs, &[], NOW + 91, |_| {
                Some(1)
            });
        assert!(f.actor.avoid(&f.store, NOW + 92).is_empty());
    }

    #[test]
    fn a_stop_and_the_end_of_the_notice_in_one_scan_close_nothing() {
        // Both orders: the end heard first, or the Stop.
        for order in [["expired", "stopped"], ["stopped", "expired"]] {
            let mut f = Fixture::new(&format!("same-scan-{}", order[0]));
            let rule = Rule {
                target: app(APP),
                level: Level::Notify,
                yes_count: 2,
                stop_count: 0,
                updated: NOW - 10,
                last_stop: None,
            };
            f.store.set_rule(&rule).unwrap();
            let [Command::Notice { card, .. }] = f.offer(NOW)[..] else {
                panic!()
            };
            for answer in order {
                f.helper.hear(Said::Card(card, answer.into()));
            }
            f.actor
                .listen(&mut f.store, &mut f.helper, &f.tabs, &[], NOW + 15, |_| {
                    Some(1)
                });
            assert!(f.helper.take_to_send().is_empty(), "{order:?}");
            assert_eq!(f.level(NOW + 16), Level::Ask, "{order:?}");
            assert_eq!(f.activity(), [(Outcome::Undone, 0)], "{order:?}");
            // And the brakes count it as a Stop.
            assert!(f.actor.brakes().allows(APP, secs(NOW + 16)));
        }
    }

    #[test]
    fn coming_back_within_ten_minutes_counts_as_a_stop() {
        let mut f = Fixture::new("regret");
        let rule = Rule {
            target: app(APP),
            level: Level::Notify,
            yes_count: 2,
            stop_count: 0,
            updated: NOW - 10,
            last_stop: None,
        };
        f.store.set_rule(&rule).unwrap();
        let [Command::Notice { card, .. }] = f.offer(NOW)[..] else {
            panic!()
        };
        f.say(Said::Card(card, "expired".into()), NOW + 15, 1);
        f.say(Said::Close(7, "closed".into()), NOW + 16, 1);
        assert_eq!(f.level(NOW + 17), Level::Notify);
        // Still listed a moment after the close: not a return.
        f.actor.listen(
            &mut f.store,
            &mut f.helper,
            &f.tabs,
            &[(100, APP.into())],
            NOW + 17,
            |_| None,
        );
        assert_eq!(f.level(NOW + 18), Level::Notify);
        // Seen gone, then back inside ten minutes.
        f.actor
            .listen(&mut f.store, &mut f.helper, &f.tabs, &[], NOW + 30, |_| {
                None
            });
        f.actor.listen(
            &mut f.store,
            &mut f.helper,
            &f.tabs,
            &[(100, APP.into())],
            NOW + 120,
            |_| None,
        );
        assert_eq!(f.level(NOW + 121), Level::Ask);
    }

    #[test]
    fn a_close_that_leaves_the_window_open_is_a_failure_and_three_pause_everything() {
        let mut f = Fixture::new("open");
        for (i, key) in ["a.desktop", "b.desktop", "c.desktop"]
            .into_iter()
            .enumerate()
        {
            let t = NOW + i as i64 * 700;
            f.helper.set_windows(&[(7, 100, key.into())], |_| Some(1));
            let pick = Chosen {
                key: key.into(),
                ..f.pick()
            };
            f.actor
                .offer(&pick, &mut f.store, &mut f.helper, &f.tabs, 15, t);
            let [Command::Ask { card, .. }] = f.helper.take_to_send()[..] else {
                panic!("{key}")
            };
            f.helper.hear(Said::Card(card, "close".into()));
            f.actor
                .listen(&mut f.store, &mut f.helper, &f.tabs, &[], t + 1, |_| {
                    Some(1)
                });
            f.helper.take_to_send();
            f.helper.hear(Said::Close(7, "still-open".into()));
            f.actor
                .listen(&mut f.store, &mut f.helper, &f.tabs, &[], t + 12, |_| {
                    Some(1)
                });
        }
        assert_eq!(f.activity().len(), 3);
        // Three failures in a row: paused for an hour, and that was saved.
        let later = NOW + 2 * 700 + 60;
        assert!(!f.actor.brakes().allows("d.desktop", secs(later)));
        assert!(
            !f.store
                .load_brakes(later)
                .unwrap()
                .allows("d.desktop", secs(later))
        );
        assert!(
            f.actor
                .brakes()
                .allows("d.desktop", secs(NOW + 2 * 700 + 12 + 3600))
        );
        // And each of them is left alone for the rest of the day.
        assert!(f.actor.avoid(&f.store, later).contains("a.desktop"));
    }

    #[test]
    fn what_was_freed_is_measured_and_a_small_gain_means_not_again_today() {
        let mut f = Fixture::new("measure");
        let [Command::Ask { card, .. }] = f.offer(NOW)[..] else {
            panic!()
        };
        f.say(Said::Card(card, "close".into()), NOW + 2, 1);
        f.say(Said::Close(7, "closed".into()), NOW + 12, 1);
        // The window is gone, but its process runs on holding 290 of the 300 MB.
        let look = Look {
            procs: vec![proc(100, 290)],
            ..Look::default()
        };
        f.actor.sampled(&mut f.store, &look, NOW + 13);
        assert!(f.activity().is_empty(), "too early to measure");
        f.actor.sampled(&mut f.store, &look, NOW + 20);
        assert_eq!(f.activity(), [(Outcome::Done, 10)]);
        assert!(f.actor.avoid(&f.store, NOW + 21).contains(APP));
    }

    #[test]
    fn nothing_is_sent_without_a_helper_and_old_cards_are_dropped() {
        let mut f = Fixture::new("nohelper");
        f.helper.gone();
        assert!(f.offer(NOW).is_empty());
        f.helper.seen(":1.5");
        f.helper.set_windows(&[(7, 100, APP.into())], |_| Some(1));
        assert_eq!(f.offer(NOW).len(), 1);
        // An ask can wait hidden behind fullscreen or Do Not Disturb: still ours.
        f.actor
            .listen(&mut f.store, &mut f.helper, &f.tabs, &[], NOW + 91, |_| {
                Some(1)
            });
        assert!(f.actor.avoid(&f.store, NOW + 92).contains(APP));
        f.actor.listen(
            &mut f.store,
            &mut f.helper,
            &f.tabs,
            &[],
            NOW + 3 * 3600 + 1,
            |_| Some(1),
        );
        assert!(f.actor.avoid(&f.store, NOW + 3 * 3600 + 2).is_empty());
        // A card that is not ours, or no longer open, is ignored.
        assert!(
            f.say(Said::Card(99, "close".into()), NOW + 93, 1)
                .is_empty()
        );
    }

    const HOST: &str = ":1.9";
    const SITE: &str = "example.com";

    fn tab_pick() -> Chosen {
        Chosen {
            key: SITE.into(),
            tab: true,
            ram_mb: 150,
            idle_min: 30,
        }
    }

    fn one_tab(f: &mut Fixture, active: bool, now: i64) {
        let used = (now as u64 - 3600) * 1000;
        let rows = vec![(5, SITE.into(), active, false, false, used)];
        f.tabs.report(HOST, rows, now as u64 * 1000);
    }

    fn sleeps() -> Vec<Command> {
        vec![Command::SleepTab {
            host: HOST.into(),
            id: 5,
            domain: SITE.into(),
        }]
    }

    #[test]
    fn a_tab_is_asked_about_then_rechecked_then_slept_by_the_chrome_host() {
        let mut f = Fixture::new("tab-yes");
        one_tab(&mut f, false, NOW);
        f.actor
            .offer(&tab_pick(), &mut f.store, &mut f.helper, &f.tabs, 15, NOW);
        let sent = f.helper.take_to_send();
        let [
            Command::Ask {
                card, text, yes, ..
            },
        ] = &sent[..]
        else {
            panic!("{sent:?}");
        };
        assert_eq!(yes, "Sleep it");
        assert!(
            text.contains(SITE)
                && text.contains("wakes when you click")
                && text.contains(TAB_WARNING),
            "{text}"
        );
        let card = *card;
        assert_eq!(
            f.say(Said::Card(card, "close".into()), NOW + 5, 1),
            sleeps()
        );
        f.helper.hear(Said::Tab(5, "slept".into()));
        f.say(Said::Card(0, "none".into()), NOW + 6, 1);
        assert_eq!(f.activity(), [(Outcome::Done, 150)]);
        assert_eq!(f.store.level_for(&site(SITE), NOW + 7).unwrap(), Level::Ask);
        assert_eq!(f.store.rules().unwrap()[0].yes_count, 1);
        assert!(f.actor.avoid(&f.store, NOW + 8).is_empty());
    }

    #[test]
    fn a_tab_that_came_to_the_front_after_the_card_is_not_slept() {
        let mut f = Fixture::new("tab-front");
        one_tab(&mut f, false, NOW);
        f.actor
            .offer(&tab_pick(), &mut f.store, &mut f.helper, &f.tabs, 15, NOW);
        let sent = f.helper.take_to_send();
        let [Command::Ask { card, .. }] = &sent[..] else {
            panic!("{sent:?}");
        };
        one_tab(&mut f, true, NOW + 4);
        assert!(
            f.say(Said::Card(*card, "close".into()), NOW + 5, 1)
                .is_empty()
        );
        assert_eq!(f.activity(), [(Outcome::Refused, 0)]);
    }

    #[test]
    fn a_tab_the_extension_refused_counts_as_refused_and_nothing_else() {
        let mut f = Fixture::new("tab-refused");
        one_tab(&mut f, false, NOW);
        f.actor
            .offer(&tab_pick(), &mut f.store, &mut f.helper, &f.tabs, 15, NOW);
        let sent = f.helper.take_to_send();
        let [Command::Ask { card, .. }] = &sent[..] else {
            panic!("{sent:?}");
        };
        assert_eq!(
            f.say(Said::Card(*card, "close".into()), NOW + 5, 1),
            sleeps()
        );
        f.helper.hear(Said::Tab(5, "refused-audible".into()));
        f.say(Said::Card(0, "none".into()), NOW + 6, 1);
        assert_eq!(f.activity(), [(Outcome::Refused, 0)]);
        // A refusal is not a failure: nothing is paused, other items are still allowed.
        assert!(f.actor.brakes().allows("other.example", secs(NOW + 7)));
    }

    #[test]
    fn a_site_that_is_never_slept_is_not_offered() {
        let mut f = Fixture::new("tab-never");
        one_tab(&mut f, false, NOW);
        f.actor
            .offer(&tab_pick(), &mut f.store, &mut f.helper, &f.tabs, 15, NOW);
        let sent = f.helper.take_to_send();
        let [Command::Ask { card, .. }] = &sent[..] else {
            panic!("{sent:?}");
        };
        f.say(Said::Card(*card, "never".into()), NOW + 5, 1);
        f.actor.offer(
            &tab_pick(),
            &mut f.store,
            &mut f.helper,
            &f.tabs,
            15,
            NOW + 3 * 3600,
        );
        assert!(f.helper.take_to_send().is_empty());
    }
}
