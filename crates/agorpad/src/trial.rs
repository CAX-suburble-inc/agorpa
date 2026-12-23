//! The watch-only trial: decides what AGORPA would close or sleep, and writes it
//! down. Nothing here can act: it has no way to reach a helper or a process.

use crate::acting::Actor;
use crate::engine::{Engine, Report, now as unix_time};
use crate::hooks;
use crate::manage::UserSettings;
use crate::platform::{self as signals, Look, Proc};
use crate::service::{SharedHelper, SharedTabs, lock};
use crate::store::{Action, Kind, Pick, Store, Target};
use agorpa_core::pressure::Settings;
use agorpa_core::rules::{
    Brakes, Frecency, Item, Limits, Skip, app_closable, app_protected, choose, needed,
    site_protected, skip,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

const MB: u64 = 1024 * 1024;
/// Linux has reported 100 ticks a second to programs for every common machine.
const TICKS: f64 = 100.0;
/// Coming back this soon after a pick is noted.
const RETURNED_WITHIN: Duration = Duration::from_secs(10 * 60);
/// Samples kept, so that "busy" looks back about a minute.
const SAMPLES: usize = 3;
const SHELLS: [&str; 8] = [
    "bash",
    "zsh",
    "fish",
    "sh",
    "dash", // Windows program names, lower case:
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
];

/// What the helpers say right now.
#[derive(Debug, Default)]
pub struct Now {
    /// The app in front, or "".
    pub front: String,
    /// (window process, app).
    pub windows: Vec<(u32, String)>,
    /// (host, tab ID, domain, active, audible, asleep).
    pub tabs: Vec<(String, i64, String, bool, bool, bool)>,
}

/// The memory figures behind a decision.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub used_percent: u32,
    pub psi: Option<u32>,
}

/// (when, bytes per (process, socket)).
type Sockets = (Duration, HashMap<(u32, u32), u64>);

struct Seen {
    /// When it was last in front, or first seen.
    front: Duration,
    used: Frecency,
}

#[derive(Default)]
struct Counters {
    at: Duration,
    /// Process: (start time, ticks, disk bytes).
    procs: HashMap<u32, (u64, u64, u64)>,
}

/// What was picked: the app ID or domain, and the figures behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub key: String,
    pub tab: bool,
    pub ram_mb: u32,
    pub idle_min: u32,
}

struct Waiting {
    key: String,
    tab: bool,
    at: Duration,
    row: i64,
}

#[derive(Default)]
pub struct Trial {
    pub limits: Limits,
    apps: HashMap<String, Seen>,
    /// By (host, tab ID).
    tabs: HashMap<(String, i64), Duration>,
    sites: HashMap<String, Frecency>,
    front: String,
    active: HashSet<(String, i64)>,
    counters: VecDeque<Counters>,
    sockets: VecDeque<Sockets>,
    brakes: Brakes,
    waiting: Vec<Waiting>,
    /// Set while acting for real: the apps not to pick now (asked about lately).
    /// Then only an app on the allow list with a single window can be picked; tabs
    /// are picked by the usual rules, minus the sites asked about lately.
    pub actable: Option<HashSet<String>>,
    /// Set by the service to the clock time of this check: then the reasons for
    /// leaving items alone are kept. Tests leave it empty.
    pub log_skips_at: Option<i64>,
    /// When this pressure period was first seen (clock time).
    period: Option<i64>,
}

impl Trial {
    /// Follows what is in front. Call often: it reads nothing.
    pub fn watch(&mut self, at: Duration, now: &Now, store: &mut Store) {
        let front = &now.front;
        let changed = *front != self.front;
        for app in now.windows.iter().map(|(_, app)| app) {
            self.apps.entry(app.clone()).or_insert(Seen {
                front: at,
                used: Frecency::default(),
            });
        }
        if let Some(seen) = self.apps.get_mut(front) {
            seen.front = at;
            if changed {
                seen.used.focus(at, &self.limits);
                self.returned(front.clone(), false, at, store);
            }
        }
        self.front = front.clone();

        let mut active = HashSet::new();
        for (host, id, domain, is_active, ..) in &now.tabs {
            let tab = (host.clone(), *id);
            let first = !self.tabs.contains_key(&tab);
            let front = self.tabs.entry(tab.clone()).or_insert(at);
            if !*is_active {
                continue;
            }
            *front = at;
            if !first && !self.active.contains(&tab) && !domain.is_empty() {
                let limits = self.limits;
                self.sites
                    .entry(domain.clone())
                    .or_default()
                    .focus(at, &limits);
                self.returned(domain.clone(), true, at, store);
            }
            active.insert(tab);
        }
        self.active = active;
        let here: HashSet<(String, i64)> = now
            .tabs
            .iter()
            .map(|(host, id, ..)| (host.clone(), *id))
            .collect();
        self.tabs.retain(|tab, _| here.contains(tab));
    }

    fn returned(&mut self, key: String, tab: bool, at: Duration, store: &mut Store) {
        self.waiting.retain(|w| at - w.at <= RETURNED_WITHIN);
        self.waiting.retain(|w| {
            if w.key != key || w.tab != tab {
                return true;
            }
            let minutes = (at - w.at).as_secs().div_ceil(60) as u32;
            if let Err(e) = store.returned(w.row, &w.key, minutes) {
                eprintln!("agorpad: trial: {e}");
            }
            false
        });
    }

    /// While acting, the picks must obey the real brakes, not the trial's own.
    pub fn use_brakes(&mut self, brakes: Brakes) {
        self.brakes = brakes;
    }

    /// Takes one set of readings. Under pressure, records what it would do, if
    /// `record_at` gives the time, and returns what was picked. `pressure` is None when memory
    /// is calm.
    pub fn decide(
        &mut self,
        at: Duration,
        now: &Now,
        look: &Look,
        pressure: Option<Memory>,
        store: &mut Store,
        record_at: Option<i64>,
    ) -> Vec<Chosen> {
        let counters = Counters {
            at,
            procs: look
                .procs
                .iter()
                .map(|p| (p.pid, (p.start, p.ticks, p.disk)))
                .collect(),
        };
        self.counters.push_back(counters);
        while self.counters.len() > SAMPLES {
            self.counters.pop_front();
        }
        match &look.sockets {
            Some(sockets) => self.sockets.push_back((at, sockets.clone())),
            None => self.sockets.clear(),
        }
        while self.sockets.len() > SAMPLES {
            self.sockets.pop_front();
        }

        let Some(memory) = pressure else {
            self.period = None;
            return Vec::new();
        };
        // Without an earlier reading nothing can be called idle.
        if self.counters.len() < 2 || self.sockets.len() < 2 {
            return Vec::new();
        }
        let items = match self.items(at, now, look, store) {
            Ok(items) => items,
            Err(e) => {
                eprintln!("agorpad: trial: {e}");
                return Vec::new();
            }
        };
        let just: Vec<Item> = items.iter().map(|(item, _)| item.clone()).collect();
        let leave = Settings::default().leave_used_percent;
        let need = needed(memory.total, memory.used, leave);
        let mut chosen = Vec::new();
        let picked = choose(&just, need, &self.brakes, at, &self.limits);
        if let Some(time) = self.log_skips_at {
            self.keep_skips(time, at, &items, &picked, store);
        }
        for i in picked {
            let (item, anon) = &items[i];
            let mb = |bytes: u64| (bytes / MB) as u32;
            chosen.push(Chosen {
                key: item.key.clone(),
                tab: item.tab,
                ram_mb: mb(item.ram),
                idle_min: (item.idle.as_secs() / 60) as u32,
            });
            let Some(time) = record_at else { continue };
            let pick = Pick {
                time,
                action: if item.tab {
                    Action::Sleep
                } else {
                    Action::Close
                },
                target: Target {
                    kind: if item.tab { Kind::Site } else { Kind::App },
                    key: item.key.clone(),
                },
                idle_min: (item.idle.as_secs() / 60) as u32,
                used_percent: memory.used_percent,
                psi: memory.psi,
                ram_mb: mb(item.ram),
                swap_mb: mb(item.swap),
                tuck_mb: anon.map(mb),
            };
            self.brakes.acted(&item.key, at);
            match store.record_pick(&pick) {
                Ok(row) => self.waiting.push(Waiting {
                    key: item.key.clone(),
                    tab: item.tab,
                    at,
                    row,
                }),
                Err(e) => eprintln!("agorpad: trial: {e}"),
            }
        }
        chosen
    }

    /// What could be rested right now whether or not memory is short: idle, not busy,
    /// not protected, and allowed by the brakes. For the window's "Could be freed" list.
    pub fn candidates(
        &mut self,
        at: Duration,
        now: &Now,
        look: &Look,
        store: &Store,
    ) -> Vec<Chosen> {
        if self.counters.len() < 2 || self.sockets.len() < 2 {
            return Vec::new();
        }
        let Ok(items) = self.items(at, now, look, store) else {
            return Vec::new();
        };
        items
            .into_iter()
            .map(|(item, _)| item)
            .filter(|item| skip(item, &self.limits).is_none() && self.brakes.allows(&item.key, at))
            .map(|item| Chosen {
                key: item.key,
                tab: item.tab,
                ram_mb: (item.ram / MB) as u32,
                idle_min: (item.idle.as_secs() / 60) as u32,
            })
            .collect()
    }

    /// Notes why each item that was not picked was left alone. An item that passed every
    /// rule but was not needed, or was held back by the brakes, is noted too.
    fn keep_skips(
        &mut self,
        time: i64,
        at: Duration,
        items: &[(Item, Option<u64>)],
        picked: &[usize],
        store: &mut Store,
    ) {
        let period = *self.period.get_or_insert(time);
        let mut rows: HashMap<(bool, &str, &'static str), u32> = HashMap::new();
        for (i, (item, _)) in items.iter().enumerate() {
            if picked.contains(&i) {
                continue;
            }
            let why = skip(item, &self.limits).unwrap_or(if self.brakes.allows(&item.key, at) {
                Skip::NotNeeded
            } else {
                Skip::Brakes
            });
            let mb = (item.ram / MB) as u32;
            let most = rows
                .entry((item.tab, item.key.as_str(), why.word()))
                .or_default();
            *most = (*most).max(mb);
        }
        let rows: Vec<_> = rows
            .into_iter()
            .map(|((tab, key, why), mb)| (if tab { Kind::Site } else { Kind::App }, key, why, mb))
            .collect();
        if let Err(e) = store.keep_skips(time, period, &rows) {
            eprintln!("agorpad: trial: {e}");
        }
    }

    /// Every app with a window and every tab that could be asleep, with what is
    /// known about each, and what Tuck away could move out of an app.
    fn items(
        &mut self,
        at: Duration,
        now: &Now,
        look: &Look,
        store: &Store,
    ) -> Result<Vec<(Item, Option<u64>)>, crate::store::Error> {
        let rules = store.rules()?;
        let never_app: HashSet<&str> = rules
            .iter()
            .filter(|r| r.target.kind == Kind::App && r.level == crate::store::Level::Never)
            .map(|r| r.target.key.as_str())
            .collect();
        let sites: Vec<(String, bool)> = rules
            .iter()
            .filter(|r| r.target.kind == Kind::Site)
            .map(|r| (r.target.key.clone(), r.level == crate::store::Level::Never))
            .collect();

        let by_pid: HashMap<u32, &Proc> = look.procs.iter().map(|p| (p.pid, p)).collect();
        let (Some(old), Some(new)) = (self.counters.front(), self.counters.back()) else {
            return Ok(Vec::new());
        };
        let seconds = (new.at - old.at).as_secs_f64().max(0.001);
        let per_minute = |bytes: u64| (bytes as f64 * 60.0 / seconds) as u64;
        // A process that was not there before counts nothing: what a short-lived
        // child used is added to its parent when it ends.
        let used = |pid: &u32| {
            let (start, ticks, disk) = *new.procs.get(pid)?;
            let before = old.procs.get(pid).filter(|b| b.0 == start)?;
            Some((
                ticks.saturating_sub(before.1),
                disk.saturating_sub(before.2),
            ))
        };
        let traffic: HashMap<u32, u64> = match (self.sockets.front(), self.sockets.back()) {
            (Some((from, before)), Some((to, after))) => {
                let window = (*to - *from).as_secs_f64().max(0.001);
                let mut sum = HashMap::new();
                for (socket, bytes) in after {
                    let moved = bytes.saturating_sub(before.get(socket).copied().unwrap_or(0));
                    *sum.entry(socket.0).or_insert(0) += (moved as f64 * 60.0 / window) as u64;
                }
                sum
            }
            _ => HashMap::new(),
        };

        let mut items = Vec::new();
        let (mut browser_ram, mut browser_swap) = (0, 0);
        for (app, members) in &look.apps {
            let mine = || members.pids.iter().filter_map(|pid| by_pid.get(pid));
            let ram = mine().map(|p| p.ram).sum();
            let swap = mine().map(|p| p.swap).sum();
            if app.starts_with("google-chrome") || app.starts_with("chromium") {
                browser_ram += ram;
                browser_swap += swap;
            }
            let Some(seen) = self.apps.get(app) else {
                continue;
            };
            let (ticks, disk) = members
                .pids
                .iter()
                .filter_map(used)
                .fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1));
            let item = Item {
                key: app.clone(),
                tab: false,
                ram,
                swap,
                idle: at - seen.front,
                score: seen.used.value(at, &self.limits),
                cpu_percent: (ticks as f64 / TICKS / seconds * 100.0) as f32,
                // If sound cannot be asked about, assume everything is playing.
                audio: look
                    .audio
                    .as_ref()
                    .is_none_or(|a| a.iter().any(|pid| members.pids.contains(pid))),
                network_per_min: members.pids.iter().filter_map(|pid| traffic.get(pid)).sum(),
                disk_per_min: per_minute(disk),
                running_command: mine().any(|p| {
                    SHELLS.contains(&p.name.to_lowercase().as_str())
                        && mine().any(|child| child.ppid == p.pid)
                }),
                protected: if app_protected(app) {
                    Some(Skip::Protected)
                } else if never_app.contains(app.as_str()) {
                    Some(Skip::NeverList)
                } else {
                    self.actable.as_ref().and_then(|avoid| {
                        if !app_closable(app) {
                            Some(Skip::NotClosable)
                        } else if avoid.contains(app) {
                            Some(Skip::Asked)
                        } else if now.windows.iter().filter(|(_, a)| a == app).count() != 1 {
                            Some(Skip::ManyWindows)
                        } else {
                            None
                        }
                    })
                },
            };
            items.push((item, members.anon));
        }

        // Chrome does not say what a tab holds: share its memory among those awake.
        let awake = now.tabs.iter().filter(|t| !t.5).count().max(1) as u64;
        for (host, id, domain, active, audible, asleep) in &now.tabs {
            let Some(front) = self.tabs.get(&(host.clone(), *id)) else {
                continue;
            };
            if *active || *asleep || domain.is_empty() {
                continue;
            }
            let item = Item {
                key: domain.clone(),
                tab: true,
                ram: browser_ram / awake,
                swap: browser_swap / awake,
                idle: at - *front,
                score: self
                    .sites
                    .get(domain)
                    .map_or(0.0, |s| s.value(at, &self.limits)),
                audio: *audible,
                protected: if site_protected(domain, &sites) {
                    Some(Skip::NeverList)
                } else if self
                    .actable
                    .as_ref()
                    .is_some_and(|avoid| avoid.contains(domain))
                {
                    Some(Skip::Asked)
                } else {
                    None
                },
                ..Item::default()
            };
            items.push((item, None));
        }
        Ok(items)
    }
}

/// Connects the trial to the running service.
pub(crate) struct Watcher {
    trial: Trial,
    start: Instant,
    every: Duration,
    sampled: Option<Duration>,
    /// Test builds may skip pressure and app scopes, to decide within seconds.
    test: bool,
    /// Only while the `act` setting is `on`.
    actor: Option<Actor>,
    /// The closing notice's length, from Settings.
    notice_seconds: u32,
    /// The user's own systemd services, and how long each has been quiet.
    services: (Option<crate::services::Reader>, crate::services::Tracker),
    /// Focus mode, while it is on, and how the last one ended.
    focus: Option<crate::focus::Session>,
    focus_summary: String,
}

impl Watcher {
    pub(crate) fn new() -> Watcher {
        let test = hooks::trial_test();
        let mut trial = Trial::default();
        let mut every = Settings::default().detail_every;
        if test {
            trial.limits.idle_app = Duration::from_secs(2);
            trial.limits.idle_tab = Duration::from_secs(2);
            trial.limits.smallest_gain = 0;
            every = Duration::from_secs(1);
        }
        Watcher {
            trial,
            start: Instant::now(),
            every,
            sampled: None,
            test,
            actor: None,
            notice_seconds: UserSettings::default().notice_seconds,
            services: (
                if test {
                    None
                } else {
                    crate::services::Reader::system()
                },
                crate::services::Tracker::default(),
            ),
            focus: None,
            focus_summary: String::new(),
        }
    }

    /// Ends focus mode: writes it down, keeps the words for the window, and lets acting speak again.
    fn end_focus(
        (focus, summary): (&mut Option<crate::focus::Session>, &mut String),
        why: &str,
        store: &mut Store,
        helper: &SharedHelper,
    ) {
        let Some(session) = focus.take() else {
            return;
        };
        let end = unix_time();
        let (mut rested, mut mb) = (0, 0);
        for a in store.activity().unwrap_or_default() {
            if a.time >= session.started
                && a.outcome == crate::store::Outcome::Done
                && matches!(a.action, Action::Close | Action::Sleep)
            {
                rested += 1;
                mb += a.mb_freed;
            }
        }
        let name = crate::service::plain(Kind::App, &session.task);
        *summary = crate::focus::summary(&name, why, rested, mb);
        if let Err(e) = store.add_focus_session(&crate::store::FocusSession {
            start: session.started,
            end,
            app_id: session.task,
            mb_freed: mb,
            items_rested: rested,
        }) {
            eprintln!("agorpad: focus: {e}");
        }
        lock(helper).set_focus_info(crate::focus::Info {
            summary: summary.clone(),
            ..Default::default()
        });
    }

    /// Acting follows the `act` setting, which is off unless the user turned it on.
    /// While it is on, this hears the helper and keeps the picks to what can be
    /// acted on.
    fn act(
        &mut self,
        store: &mut Store,
        now: &Now,
        (helper, tabs): (&SharedHelper, &SharedTabs),
        proc: &Path,
    ) {
        // The top-bar switch comes first: it is the user's latest word.
        let request = lock(helper).take_act_request();
        if let Some(on) = request
            && let Err(e) = store.set_setting("act", if on { "on" } else { "off" })
        {
            eprintln!("agorpad: acting: the switch could not be saved: {e}");
        }
        let on = matches!(store.setting("act"), Ok(Some(v)) if v == "on");
        lock(helper).acting = on;
        if !on {
            Self::end_focus(
                (&mut self.focus, &mut self.focus_summary),
                "acting was switched off",
                store,
                helper,
            );
            self.actor = None;
            self.trial.actable = None;
            return;
        }
        let time = unix_time();
        if self.actor.is_none() {
            // Whatever the helper said before acting was on belongs to no card of ours.
            lock(helper).take_said();
        }
        let reader = self.services.0.clone();
        let actor = self.actor.get_or_insert_with(|| {
            let mut actor = Actor::load(store, time);
            actor.set_services(reader);
            actor
        });
        actor.listen(
            store,
            &mut lock(helper),
            &lock(tabs),
            &now.windows,
            time,
            |pid| signals::start_time(proc, pid),
        );
        // A click on Rest: the user's own yes, so no ask card. The recheck, the polite
        // close and every guard still apply.
        let asked = lock(helper).take_rest_requests();
        if !asked.is_empty() {
            let found = lock(helper).want_candidates();
            for (tab, key) in asked {
                if let Some(pick) = found.iter().find(|c| c.tab == tab && c.key == key) {
                    actor.rest(pick, store, &mut lock(helper), &lock(tabs), time, |pid| {
                        signals::start_time(proc, pid)
                    });
                }
            }
        }
        // Focus mode: a start, an end, the next item, and the timer.
        let (start, end) = {
            let mut helper = lock(helper);
            (helper.take_focus_start(), helper.take_focus_end())
        };
        if end {
            Self::end_focus(
                (&mut self.focus, &mut self.focus_summary),
                "you ended it",
                store,
                helper,
            );
        }
        if let Some(request) = start {
            Self::end_focus(
                (&mut self.focus, &mut self.focus_summary),
                "another focus was started",
                store,
                helper,
            );
            self.focus = Some(crate::focus::Session::start(&request, time));
        }
        let over = self.focus.as_ref().and_then(|session| {
            let open = now.windows.iter().any(|(_, app)| *app == session.task);
            session.ending(time, open, !now.windows.is_empty())
        });
        if let Some(why) = over {
            Self::end_focus(
                (&mut self.focus, &mut self.focus_summary),
                why,
                store,
                helper,
            );
        } else if let Some(session) = &mut self.focus {
            // Asking for the list also keeps the scan working it out.
            let found = lock(helper).want_candidates();
            if !actor.busy()
                && let Some(pick) = session.next(&found, time)
            {
                actor.rest(&pick, store, &mut lock(helper), &lock(tabs), time, |pid| {
                    signals::start_time(proc, pid)
                });
            }
            lock(helper).set_focus_info(crate::focus::Info {
                on: true,
                task: crate::service::plain(Kind::App, &session.task),
                minutes_left: session.minutes_left(time),
                queued: session.queued(),
                summary: String::new(),
            });
        }
        self.trial.actable = Some(actor.avoid(store, time));
        self.trial.use_brakes(actor.brakes().clone());
    }

    /// Call after every scan.
    pub(crate) fn step(
        &mut self,
        engine: &mut Engine,
        report: &Report,
        helper: &SharedHelper,
        tabs: &SharedTabs,
    ) {
        let at = self.start.elapsed();
        let now = {
            let helper = lock(helper);
            Now {
                front: helper.focus.app.clone(),
                windows: helper
                    .windows()
                    .into_iter()
                    .filter(|(_, _, app)| !app.is_empty())
                    .map(|(_, pid, app)| (pid, app))
                    .collect(),
                tabs: lock(tabs)
                    .rows()
                    .into_iter()
                    .map(|(host, id, domain, active, audible, asleep, _)| {
                        (host, id, domain, active, audible, asleep)
                    })
                    .collect(),
            }
        };
        // Settings: what counts as idle, and how long a notice waits. Test builds keep
        // their short idle times.
        let user = engine.user();
        if !self.test {
            self.trial.limits.idle_app = user.idle_app();
            self.trial.limits.idle_tab = user.idle_tab();
        }
        self.notice_seconds = user.notice_seconds;
        let proc = engine.proc().to_path_buf();
        let Some(store) = engine.store_mut() else {
            return;
        };
        self.trial.watch(at, &now, store);
        self.act(store, &now, (helper, tabs), &proc);
        // Without the desktop helper nothing is known to be in front or idle.
        // "Make room now" does not wait for the next sample.
        let room_pending = lock(helper).make_room_pending();
        if now.windows.is_empty() {
            if room_pending {
                lock(helper).take_make_room();
                lock(helper).set_room_note(
                    "AGORPA's desktop helper is not running, so it cannot tell what is in use."
                        .into(),
                );
            }
            return;
        }
        if !room_pending && self.sampled.is_some_and(|then| at - then < self.every) {
            return;
        }
        self.sampled = Some(at);

        let forced = self.test || hooks::trial_pressure();
        let pressure = (report.reading.under_pressure || forced).then(|| {
            let s = &report.snapshot;
            Memory {
                total: s.total,
                used: s.total.saturating_sub(s.available),
                used_percent: s.used_percent().round() as u32,
                psi: s.psi_some_avg10.map(|p| p.round() as u32),
            }
        });
        let mut procs = signals::processes(&proc);
        // The scan's fair-share figures are better than resident size.
        let detail: HashMap<(u32, u64), _> = report
            .processes
            .iter()
            .filter_map(|p| Some(((p.id.pid, p.id.start_time), p.detail?)))
            .collect();
        for p in &mut procs {
            if let Some(d) = detail.get(&(p.pid, p.start)) {
                (p.ram, p.swap) = (d.pss, d.swap_pss);
            }
        }
        let look = Look {
            apps: signals::members(&proc, &procs, &now.windows, !self.test),
            audio: signals::audio(),
            // Costs the most on Linux, so only while it can matter. Windows answers "no traffic
            // known" for free, and without it nothing could be listed as freeable when calm.
            sockets: if pressure.is_some() || cfg!(windows) {
                signals::sockets()
            } else {
                None
            },
            procs,
        };
        if look.audio.is_none() {
            eprintln!("agorpad: trial: sound could not be asked about, so no app is idle");
        }
        self.trial.log_skips_at = Some(unix_time());
        let record_at = self.actor.is_none().then(unix_time);
        let chosen = self
            .trial
            .decide(at, &now, &look, pressure, store, record_at);
        if lock(helper).candidates_wanted() {
            let found = self.trial.candidates(at, &now, &look, store);
            lock(helper).set_candidates(found);
        }
        // The user's own request, answered from this same look.
        let quiet = self.focus.is_some();
        let room = lock(helper)
            .take_make_room()
            .then(|| self.trial.candidates(at, &now, &look, store));
        if room.is_some() && quiet {
            lock(helper).set_room_note(
                "Focus mode is on, so nothing else is asked about. End focus first.".into(),
            );
        }
        let room = room.filter(|_| !quiet);
        if room.is_some() && self.actor.is_none() {
            lock(helper)
                .set_room_note("Acting is off. Turn it on in the top-bar menu first.".into());
        }
        if let Some(actor) = &mut self.actor {
            actor.sampled(store, &look, unix_time());
            let mut helper = lock(helper);
            let tabs = lock(tabs);
            if let Some(found) = room {
                let (count, mb) = {
                    let mut top: Vec<u32> = found.iter().map(|c| c.ram_mb).collect();
                    top.sort_unstable_by(|a, b| b.cmp(a));
                    top.truncate(crate::acting::ROOM_MOST);
                    (top.len(), top.iter().sum::<u32>())
                };
                actor.make_room(found);
                actor.continue_room(store, &mut helper, &tabs, self.notice_seconds, unix_time());
                helper.set_room_note(if count == 0 || !actor.room_busy() {
                    "Nothing can be freed right now: what is idle is in use, protected, or was just asked about."
                        .into()
                } else {
                    format!("Asking about {count} (about {mb} MB), biggest first. Watch for the card.")
                });
            }
            for pick in chosen.iter().filter(|_| !quiet) {
                actor.offer(
                    pick,
                    store,
                    &mut helper,
                    &tabs,
                    self.notice_seconds,
                    unix_time(),
                );
            }
            if !quiet {
                actor.continue_room(store, &mut helper, &tabs, self.notice_seconds, unix_time());
            }
            // An unused service of the user's own, at most one card at a time.
            if let Some(reader) = self.services.0.as_ref().filter(|_| !quiet) {
                let picks =
                    self.services
                        .1
                        .observe(&reader.units(), at, crate::acting::real_connected);
                if let Some(pick) = picks.first() {
                    actor.offer_service(pick, store, &mut helper, unix_time());
                }
            }
        }
        keep_unmanaged(&look, &report.names, store);
        if let Some(usage) = own_usage(&proc, at)
            && let Err(e) = store.set_setting("trial_usage", &usage)
        {
            eprintln!("agorpad: trial: {e}");
        }
    }
}

/// How much memory programs with no window hold, by name.
fn keep_unmanaged(look: &Look, names: &HashMap<u32, String>, store: &mut Store) {
    let managed: HashSet<u32> = look.apps.values().flat_map(|m| &m.pids).copied().collect();
    let mut sums: HashMap<&str, (u64, u64)> = HashMap::new();
    for p in &look.procs {
        if managed.contains(&p.pid) || p.pid == std::process::id() {
            continue;
        }
        let name = names.get(&p.pid).unwrap_or(&p.name);
        let sum = sums.entry(name).or_default();
        *sum = (sum.0 + p.ram, sum.1 + p.swap);
    }
    let mut sums: Vec<_> = sums.into_iter().collect();
    sums.sort_by_key(|(_, (ram, swap))| std::cmp::Reverse(ram + swap));
    let now = unix_time();
    for (name, (ram, swap)) in sums.into_iter().take(10) {
        // A name the database refuses is simply not listed.
        let _ = store.keep_unmanaged(now, name, (ram / MB) as u32, (swap / MB) as u32);
    }
}

/// AGORPA's own cost since it started. Nothing in the first ten minutes, when
/// starting up would be most of the figure.
fn own_usage(proc: &Path, running: Duration) -> Option<String> {
    if running < Duration::from_secs(10 * 60) {
        return None;
    }
    let me = std::process::id();
    let status = std::fs::read_to_string(proc.join(format!("{me}/status"))).ok()?;
    let rss = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let rss: u64 = rss.split_whitespace().next()?.parse().ok()?;
    let stat = std::fs::read_to_string(proc.join(format!("{me}/stat"))).ok()?;
    let ticks: u64 = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .skip(11)
        .take(4)
        .filter_map(|n| n.parse::<u64>().ok())
        .sum();
    let cpu = ticks as f64 / TICKS / running.as_secs_f64() * 100.0;
    Some(format!(
        "{cpu:.2}% CPU and {} MB over {:.1} h",
        rss / 1024,
        running.as_secs_f64() / 3600.0
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Members;

    const MINUTE: Duration = Duration::from_secs(60);
    const FULL: Memory = Memory {
        total: 1000 * MB,
        used: 900 * MB,
        used_percent: 90,
        psi: None,
    };

    fn process(pid: u32, ppid: u32, name: &str, megabytes: u64) -> Proc {
        Proc {
            pid,
            ppid,
            start: 1,
            name: name.into(),
            ram: megabytes * MB,
            ..Proc::default()
        }
    }

    fn look(procs: Vec<Proc>, apps: &[(&str, &[u32])]) -> Look {
        Look {
            apps: apps
                .iter()
                .map(|(app, pids)| {
                    let members = Members {
                        pids: pids.iter().copied().collect(),
                        anon: Some(60 * MB),
                    };
                    (app.to_string(), members)
                })
                .collect(),
            procs,
            audio: Some(HashSet::new()),
            sockets: Some(HashMap::new()),
        }
    }

    struct Run {
        trial: Trial,
        store: Store,
        folder: std::path::PathBuf,
    }

    impl Run {
        fn new(name: &str) -> Run {
            let folder =
                std::env::temp_dir().join(format!("agorpa-trial-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            Run {
                trial: Trial::default(),
                store: Store::open(&folder, 0).unwrap().0,
                folder,
            }
        }

        /// Follows `now` once, then reads twice, 30 s apart, after `later`.
        fn pass(&mut self, later: Duration, now: &Now, first: &Look, second: &Look) {
            let half = Duration::from_secs(30);
            self.trial.watch(Duration::ZERO, now, &mut self.store);
            for (at, look) in [(later - half, first), (later, second)] {
                self.trial.watch(at, now, &mut self.store);
                self.trial
                    .decide(at, now, look, Some(FULL), &mut self.store, Some(0));
            }
        }

        fn keys(&self) -> Vec<String> {
            let picks = self.store.picks().unwrap();
            picks.into_iter().map(|p| p.pick.target.key).collect()
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    fn windows(list: &[(u32, &str)]) -> Vec<(u32, String)> {
        list.iter().map(|(pid, a)| (*pid, a.to_string())).collect()
    }

    #[test]
    fn only_the_idle_app_is_picked_and_a_return_is_noted() {
        let mut run = Run::new("apps");
        let apps = [
            "idle.desktop",
            "busy.desktop",
            "term.desktop",
            "loud.desktop",
            "talking.desktop",
        ];
        let now = Now {
            front: String::new(),
            windows: windows(&[
                (1, apps[0]),
                (2, apps[1]),
                (3, apps[2]),
                (5, apps[3]),
                (6, apps[4]),
            ]),
            tabs: Vec::new(),
        };
        let make = |ticks: u64, sent: u64| {
            let mut busy = process(2, 0, "busy", 500);
            busy.ticks = ticks;
            let procs = vec![
                process(1, 0, "idle", 100),
                busy,
                process(3, 0, "term", 400),
                process(30, 3, "bash", 1),
                process(31, 30, "cargo", 1),
                process(5, 0, "loud", 400),
                process(6, 0, "talking", 400),
            ];
            let mut look = look(
                procs,
                &[
                    (apps[0], &[1]),
                    (apps[1], &[2]),
                    (apps[2], &[3, 30, 31]),
                    (apps[3], &[5]),
                    (apps[4], &[6]),
                ],
            );
            look.audio = Some(HashSet::from([5]));
            look.sockets = Some(HashMap::from([((6, 3), sent)]));
            look
        };
        // 30 s later "busy" has used 3 s of CPU and "talking" has sent 1 MB.
        run.pass(16 * MINUTE, &now, &make(0, 0), &make(300, MB));
        assert_eq!(run.keys(), ["idle.desktop"]);
        let first = &run.store.picks().unwrap()[0];
        assert_eq!(
            (first.pick.ram_mb, first.pick.tuck_mb, first.pick.idle_min),
            (100, Some(60), 16)
        );
        assert_eq!(first.returned_min, None);

        let back = Now {
            front: "idle.desktop".into(),
            ..now
        };
        run.trial.watch(20 * MINUTE, &back, &mut run.store);
        assert_eq!(run.store.picks().unwrap()[0].returned_min, Some(4));
    }

    #[test]
    fn acting_picks_only_what_it_can_act_on() {
        let apps = [
            "org.gnome.Nautilus.desktop",
            "md.obsidian.Obsidian.desktop",
            "org.gnome.Nautilus._ab12.desktop",
            "com.anthropic.Claude.desktop",
            "org.gnome.Calculator.desktop",
        ];
        // Obsidian has two windows; the second Nautilus ID was just said no to; Claude and the
        // calculator are not on the allow list.
        let now = Now {
            front: String::new(),
            windows: windows(&[
                (1, apps[0]),
                (2, apps[1]),
                (2, apps[1]),
                (3, apps[2]),
                (4, apps[3]),
                (5, apps[4]),
            ]),
            tabs: Vec::new(),
        };
        let procs = || {
            vec![
                process(1, 0, "a", 100),
                process(2, 0, "b", 100),
                process(3, 0, "c", 100),
                process(4, 0, "d", 500),
                process(5, 0, "e", 100),
            ]
        };
        let look = || {
            look(
                procs(),
                &[
                    (apps[0], &[1]),
                    (apps[1], &[2]),
                    (apps[2], &[3]),
                    (apps[3], &[4]),
                    (apps[4], &[5]),
                ],
            )
        };
        let tight = Memory {
            total: 1000 * MB,
            used: 990 * MB,
            used_percent: 99,
            psi: None,
        };
        let picks = |actable: Option<HashSet<String>>| {
            let mut run = Run::new("acting");
            run.trial.actable = actable;
            run.trial.log_skips_at = Some(1_800_000_000);
            let (first, second) = (look(), look());
            let mut chosen = Vec::new();
            run.trial.watch(Duration::ZERO, &now, &mut run.store);
            for (at, look) in [
                (16 * MINUTE - Duration::from_secs(30), &first),
                (16 * MINUTE, &second),
            ] {
                run.trial.watch(at, &now, &mut run.store);
                chosen = run
                    .trial
                    .decide(at, &now, look, Some(tight), &mut run.store, None);
            }
            assert!(run.store.picks().unwrap().is_empty(), "nothing recorded");
            let mut keys: Vec<_> = chosen.into_iter().map(|c| c.key).collect();
            keys.sort();
            // Every item left alone says why: items, not checks (two checks were made).
            let why: Vec<_> = run
                .store
                .skip_counts()
                .unwrap()
                .into_iter()
                .map(|(_, reason, items, _)| format!("{items} {reason}"))
                .collect();
            if run.trial.actable.is_some() {
                assert_eq!(
                    why,
                    ["2 not closable", "1 recently asked", "1 several windows"]
                );
            } else {
                assert!(why.iter().all(|w| !w.ends_with("not closable")), "{why:?}");
            }
            keys
        };
        // Watching considers everything...
        assert!(picks(None).contains(&"com.anthropic.Claude.desktop".to_string()));
        // ...acting only the listed single-window app nobody just said no to.
        let avoid = HashSet::from([apps[2].to_string()]);
        assert_eq!(picks(Some(avoid)), ["org.gnome.Nautilus.desktop"]);
    }

    /// Windows has no per-program traffic figure: `sockets()` answers an empty map, which must
    /// leave the trial able to pick (None would make it pick nothing, ever).
    #[test]
    fn with_no_traffic_known_an_idle_allow_listed_windows_app_is_picked() {
        let app = "obsidian.exe.desktop";
        let now = Now {
            windows: windows(&[(1, app), (2, "explorer.exe.desktop")]),
            ..Now::default()
        };
        let procs = || {
            vec![
                process(1, 0, "Obsidian.exe", 300),
                process(2, 0, "explorer.exe", 300),
            ]
        };
        let make = || look(procs(), &[(app, &[1]), ("explorer.exe.desktop", &[2])]);
        let tight = Memory {
            total: 1000 * MB,
            used: 990 * MB,
            used_percent: 99,
            psi: None,
        };
        let mut run = Run::new("windows");
        run.trial.actable = Some(HashSet::new());
        let (first, second) = (make(), make());
        run.trial.watch(Duration::ZERO, &now, &mut run.store);
        let mut chosen = Vec::new();
        for (at, look) in [
            (16 * MINUTE - Duration::from_secs(30), &first),
            (16 * MINUTE, &second),
        ] {
            run.trial.watch(at, &now, &mut run.store);
            chosen = run
                .trial
                .decide(at, &now, look, Some(tight), &mut run.store, None);
        }
        let keys: Vec<_> = chosen.into_iter().map(|c| c.key).collect();
        assert_eq!(keys, [app]);
        // "Unknown" (None) is the Linux fail-safe: nothing is picked.
        let mut run = Run::new("windows-none");
        run.trial.actable = Some(HashSet::new());
        let mut chosen = Vec::new();
        for (at, mut look) in [
            (16 * MINUTE - Duration::from_secs(30), make()),
            (16 * MINUTE, make()),
        ] {
            look.sockets = None;
            run.trial.watch(at, &now, &mut run.store);
            chosen = run
                .trial
                .decide(at, &now, &look, Some(tight), &mut run.store, None);
        }
        assert!(chosen.is_empty());
    }

    #[test]
    fn nothing_is_picked_when_calm_too_recent_or_sound_is_unknown() {
        let mut run = Run::new("quiet");
        let now = Now {
            windows: windows(&[(1, "idle.desktop")]),
            ..Now::default()
        };
        let mut seen = look(vec![process(1, 0, "idle", 100)], &[("idle.desktop", &[1])]);
        run.pass(10 * MINUTE, &now, &seen, &seen);
        assert!(run.keys().is_empty());
        seen.audio = None;
        run.pass(30 * MINUTE, &now, &seen, &seen);
        assert!(run.keys().is_empty());
        seen.audio = Some(HashSet::new());
        let at = 40 * MINUTE;
        run.trial
            .decide(at, &now, &seen, None, &mut run.store, Some(0));
        assert!(run.keys().is_empty());
    }

    #[test]
    fn a_tab_needs_an_hour_and_mail_is_never_picked_nor_the_browser_whole() {
        let mut run = Run::new("tabs");
        let tab = |id, domain: &str, active| {
            (
                "host".to_string(),
                id,
                domain.to_string(),
                active,
                false,
                false,
            )
        };
        let now = Now {
            front: "google-chrome.desktop".into(),
            windows: windows(&[(1, "google-chrome.desktop")]),
            tabs: vec![
                tab(1, "front.example", true),
                tab(2, "old.example", false),
                tab(3, "mail.google.com", false),
            ],
        };
        let seen = look(
            vec![process(1, 0, "chrome", 600)],
            &[("google-chrome.desktop", &[1])],
        );
        run.pass(59 * MINUTE, &now, &seen, &seen);
        assert!(run.keys().is_empty());
        run.pass(61 * MINUTE, &now, &seen, &seen);
        assert_eq!(run.keys(), ["old.example"]);
        assert_eq!(run.store.picks().unwrap()[0].pick.ram_mb, 200);
    }
}
