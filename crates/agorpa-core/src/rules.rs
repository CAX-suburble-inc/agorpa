//! What may be picked, in what order, and how often. Pure rules: nothing here acts,
//! and nothing reads the operating system.
//!
//! "Now" is time since any fixed start, from a clock that never goes back, except in
//! `Ladder`, which is saved and so counts seconds since 1970.

use std::collections::VecDeque;
use std::time::Duration;

const MB: u64 = 1024 * 1024;

/// Starting values. The watch-only trial tunes them.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub idle_app: Duration,
    pub idle_tab: Duration,
    pub busy_cpu_percent: f32,
    pub busy_network_per_min: u64,
    pub busy_disk_per_min: u64,
    pub smallest_gain: u64,
    /// How much it costs to bring one back: a tab is a reload, an app a restart.
    pub tab_cost: f64,
    pub app_cost: f64,
    /// A focus counts half as much after this long.
    pub half_life: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            idle_app: Duration::from_secs(15 * 60),
            idle_tab: Duration::from_secs(60 * 60),
            busy_cpu_percent: 2.0,
            busy_network_per_min: 100 * 1024,
            busy_disk_per_min: MB,
            smallest_gain: 20 * MB,
            tab_cost: 1.0,
            app_cost: 3.0,
            half_life: Duration::from_secs(30 * 60),
        }
    }
}

/// How often and how lately something was in front: each focus adds one point, and
/// points fade.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frecency {
    score: f64,
    at: Duration,
}

impl Frecency {
    pub fn value(&self, now: Duration, limits: &Limits) -> f64 {
        let lives = now.saturating_sub(self.at).as_secs_f64() / limits.half_life.as_secs_f64();
        self.score * 0.5f64.powf(lives)
    }

    pub fn focus(&mut self, now: Duration, limits: &Limits) {
        self.score = self.value(now, limits) + 1.0;
        self.at = now;
    }
}

/// An app (by desktop ID) or a Chrome tab (by domain), with what is known about it.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub key: String,
    pub tab: bool,
    /// What acting would give back. Swap is shown but frees no RAM, so it never ranks.
    pub ram: u64,
    pub swap: u64,
    /// Since it was last in front, or since AGORPA first saw it.
    pub idle: Duration,
    /// Frecency.
    pub score: f64,
    pub cpu_percent: f32,
    pub audio: bool,
    pub network_per_min: u64,
    pub disk_per_min: u64,
    /// A terminal with something running in it.
    pub running_command: bool,
    /// Why it may not be touched at all (a browser, a never rule, not on the allow list...).
    pub protected: Option<Skip>,
}

/// Why something is left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// A browser (only its tabs are slept) or an unnamed program.
    Protected,
    /// The user's Never rule, or a site on the built-in never list.
    NeverList,
    /// Not on the list of apps that may be closed.
    NotClosable,
    /// Asked about lately: "Not now" or an ignored card.
    Asked,
    /// More than one window, so a close could lose work in the others.
    ManyWindows,
    UsedRecently,
    Audio,
    Cpu,
    Network,
    Disk,
    RunningCommand,
    TooSmall,
    /// Left out by the safety brakes (three actions in ten minutes, one an hour, paused).
    Brakes,
    /// Fine to act on, but enough memory was already going to be freed.
    NotNeeded,
}

impl Skip {
    pub const ALL: [Skip; 14] = [
        Skip::Protected,
        Skip::NeverList,
        Skip::NotClosable,
        Skip::Asked,
        Skip::ManyWindows,
        Skip::UsedRecently,
        Skip::Audio,
        Skip::Cpu,
        Skip::Network,
        Skip::Disk,
        Skip::RunningCommand,
        Skip::TooSmall,
        Skip::Brakes,
        Skip::NotNeeded,
    ];

    pub fn from_word(word: &str) -> Option<Skip> {
        Skip::ALL.into_iter().find(|s| s.word() == word)
    }

    /// The words stored and shown, e.g. "12 not closable".
    pub fn word(self) -> &'static str {
        match self {
            Skip::Protected => "protected",
            Skip::NeverList => "never list",
            Skip::NotClosable => "not closable",
            Skip::Asked => "recently asked",
            Skip::ManyWindows => "several windows",
            Skip::UsedRecently => "idle too short",
            Skip::Audio => "playing sound",
            Skip::Cpu => "busy cpu",
            Skip::Network => "busy network",
            Skip::Disk => "busy disk",
            Skip::RunningCommand => "running command",
            Skip::TooSmall => "too small",
            Skip::Brakes => "brakes",
            Skip::NotNeeded => "not needed",
        }
    }

    /// Never allowed, whatever happens: no rule of timing or load changes it.
    pub fn never_allowed(self) -> bool {
        matches!(self, Skip::Protected | Skip::NeverList | Skip::NotClosable)
    }
}

pub fn skip(item: &Item, limits: &Limits) -> Option<Skip> {
    let idle = if item.tab {
        limits.idle_tab
    } else {
        limits.idle_app
    };
    item.protected.or_else(|| {
        [
            (item.idle < idle, Skip::UsedRecently),
            (item.audio, Skip::Audio),
            (item.cpu_percent > limits.busy_cpu_percent, Skip::Cpu),
            (
                item.network_per_min > limits.busy_network_per_min,
                Skip::Network,
            ),
            (item.disk_per_min > limits.busy_disk_per_min, Skip::Disk),
            (item.running_command, Skip::RunningCommand),
            (item.ram < limits.smallest_gain, Skip::TooSmall),
        ]
        .into_iter()
        .find_map(|(yes, why)| yes.then_some(why))
    })
}

/// Memory freed × coldness ÷ cost to bring back.
fn worth(item: &Item, limits: &Limits) -> f64 {
    let cost = if item.tab {
        limits.tab_cost
    } else {
        limits.app_cost
    };
    item.ram as f64 / (1.0 + item.score) / cost
}

/// RAM to free to get under the level where pressure ends. Nothing when already
/// under it: then pressure comes from the trend or the kernel's figure.
pub fn needed(total: u64, used: u64, leave_percent: f64) -> u64 {
    used.saturating_sub((total as f64 * leave_percent / 100.0) as u64)
}

/// The items to act on, best first: the best ones until `need` is met (at least
/// one), without any that turn out to be unnecessary.
pub fn choose(
    items: &[Item],
    need: u64,
    brakes: &Brakes,
    now: Duration,
    limits: &Limits,
) -> Vec<usize> {
    let mut ranked: Vec<usize> = (0..items.len())
        .filter(|&i| skip(&items[i], limits).is_none() && brakes.allows(&items[i].key, now))
        .collect();
    ranked.sort_by(|&a, &b| worth(&items[b], limits).total_cmp(&worth(&items[a], limits)));

    let room = brakes.room(now);
    let mut picked: Vec<usize> = Vec::new();
    let mut freed = 0;
    for i in ranked {
        if picked.len() >= room || (freed >= need && !picked.is_empty()) {
            break;
        }
        // Two tabs of one site are one item: one action an hour.
        if picked.iter().any(|&p| items[p].key == items[i].key) {
            continue;
        }
        freed += items[i].ram;
        picked.push(i);
    }
    for n in (0..picked.len()).rev() {
        let ram = items[picked[n]].ram;
        if picked.len() > 1 && freed - ram >= need {
            freed -= ram;
            picked.remove(n);
        }
    }
    picked
}

const MOST_ACTIONS: usize = 3;
const ACTIONS_WINDOW: Duration = Duration::from_secs(10 * 60);
const ONE_PER_ITEM: Duration = Duration::from_secs(60 * 60);
const MOST_FAILURES: u32 = 3;
const PAUSE: Duration = Duration::from_secs(60 * 60);

/// The safety brakes. These are not tuned.
#[derive(Clone, Debug, Default)]
pub struct Brakes {
    done: VecDeque<(Duration, String)>,
    failures: u32,
    paused_until: Duration,
}

impl Brakes {
    /// How many more actions may happen now.
    pub fn room(&self, now: Duration) -> usize {
        if now < self.paused_until {
            return 0;
        }
        let recent = self
            .done
            .iter()
            .filter(|(at, _)| now.saturating_sub(*at) < ACTIONS_WINDOW)
            .count();
        MOST_ACTIONS.saturating_sub(recent)
    }

    pub fn allows(&self, key: &str, now: Duration) -> bool {
        self.room(now) > 0
            && !self
                .done
                .iter()
                .any(|(at, k)| k == key && now.saturating_sub(*at) < ONE_PER_ITEM)
    }

    pub fn acted(&mut self, key: &str, now: Duration) {
        self.done
            .retain(|(at, _)| now.saturating_sub(*at) < ONE_PER_ITEM);
        self.done.push_back((now, key.to_owned()));
    }

    /// What must be saved to keep the brakes across a restart: the recent actions,
    /// the failures in a row, and when the pause ends. To be saved and restored,
    /// "now" counts seconds since 1970, as in `Ladder`.
    pub fn parts(&self) -> (Vec<(Duration, String)>, u32, Duration) {
        (
            self.done.iter().cloned().collect(),
            self.failures,
            self.paused_until,
        )
    }

    /// The brakes as `parts` saved them. Actions older than an hour are dropped.
    pub fn restore(
        done: Vec<(Duration, String)>,
        failures: u32,
        paused_until: Duration,
        now: Duration,
    ) -> Brakes {
        let mut done = done;
        done.sort_by_key(|(at, _)| *at);
        done.retain(|(at, _)| now.saturating_sub(*at) < ONE_PER_ITEM);
        Brakes {
            done: done.into(),
            failures,
            paused_until,
        }
    }

    /// An action that failed or was stopped, or one that worked.
    pub fn result(&mut self, worked: bool, now: Duration) {
        self.failures = if worked { 0 } else { self.failures + 1 };
        if self.failures >= MOST_FAILURES {
            self.failures = 0;
            self.paused_until = now + PAUSE;
        }
    }
}

const YESES: u32 = 2;
const DAY: i64 = 24 * 3600;
const STOP_REMEMBERED: i64 = 7 * DAY;
const ANSWERS_FADE: i64 = 30 * DAY;
/// Going back to something this soon after it was closed counts as a stop.
pub const REGRET: Duration = Duration::from_secs(10 * 60);

/// What one app or site has taught: ask first, or notify and then act.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ladder {
    pub yes: u32,
    pub last_stop: Option<i64>,
    pub updated: i64,
}

impl Ladder {
    fn faded(self, now: i64) -> Ladder {
        if now - self.updated > ANSWERS_FADE {
            Ladder::default()
        } else {
            self
        }
    }

    pub fn answered_yes(&mut self, now: i64) {
        *self = self.faded(now);
        self.yes += 1;
        self.updated = now;
    }

    /// A Stop, or a regret: back to asking.
    pub fn stopped(&mut self, now: i64) {
        *self = self.faded(now);
        self.yes = 0;
        self.last_stop = Some(now);
        self.updated = now;
    }

    pub fn notifies(&self, now: i64) -> bool {
        let it = self.faded(now);
        it.yes >= YESES && it.last_stop.is_none_or(|at| now - at >= STOP_REMEMBERED)
    }
}

/// Mail, documents and chat, where unsent text usually is. A domain covers what is
/// under it. The user can remove any of these and add their own.
pub const DEFAULT_NEVER_SITES: [&str; 25] = [
    "mail.google.com",
    "outlook.live.com",
    "outlook.office.com",
    "outlook.office365.com",
    "mail.yahoo.com",
    "mail.proton.me",
    "docs.google.com",
    "drive.google.com",
    "office.com",
    "cloud.microsoft",
    "sharepoint.com",
    "notion.so",
    "notion.com",
    "web.whatsapp.com",
    "slack.com",
    "teams.microsoft.com",
    "teams.live.com",
    "web.telegram.org",
    "discord.com",
    "messenger.com",
    "chat.google.com",
    "claude.ai",
    "chatgpt.com",
    "gemini.google.com",
    "microsoft365.com",
];

fn covers(entry: &str, domain: &str) -> bool {
    domain
        .strip_suffix(entry)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// `user` holds the user's own entries: (domain, never). The closest entry decides,
/// and the user's beats the default's. A tab without a domain is never picked.
pub fn site_protected(domain: &str, user: &[(String, bool)]) -> bool {
    if domain.is_empty() {
        return true;
    }
    let defaults = DEFAULT_NEVER_SITES
        .iter()
        .map(|&entry| (entry, false, true));
    let theirs = user
        .iter()
        .map(|(entry, never)| (entry.as_str(), true, *never));
    defaults
        .chain(theirs)
        .filter(|(entry, ..)| covers(entry, domain))
        .max_by_key(|(entry, is_users, _)| (entry.len(), *is_users))
        .is_some_and(|(.., never)| never)
}

/// Apps AGORPA may close, and only these. An entry is added once a closing test with
/// unsaved work has passed for that app. Never a terminal or a browser. The two entries
/// are the file manager and the notes app the WP7 trial picked and the user marked
/// right every time. A chat app (Telegram) was left out of v1 on 2026-12-21: it may
/// hide in the tray instead of quitting, and that could not be tested without a login.
pub const CLOSABLE_APPS: [&str; 2] = ["md.obsidian.Obsidian", "org.gnome.Nautilus"];

/// The Windows allow list: program file names (Windows app IDs are the lower-case file
/// name + `.desktop`). One entry, the Windows twin of the notes app. It stays only while
/// `.github/workflows/windows-acting.yml` passes with the real Obsidian; if that job
/// cannot be made reliable, this list must be emptied (see `docs/wp13-windows-acting.md`).
/// `explorer.exe`, browsers, terminals and shells are in `app_protected` and never here.
pub const CLOSABLE_WINDOWS_APPS: [&str; 1] = ["obsidian.exe"];

/// True if `app` (a desktop file ID) is on the allow list. Some IDs carry an
/// install-specific part (`<id>._<hex>.desktop`), so after the entry only nothing,
/// `.desktop` or `._<part>.desktop` is accepted. Windows IDs (`<program>.exe.desktop`)
/// are checked against the Windows list, and only with exactly `.desktop` after it.
pub fn app_closable(app: &str) -> bool {
    if app.ends_with(".exe.desktop") {
        return !app_protected(app)
            && CLOSABLE_WINDOWS_APPS
                .iter()
                .any(|entry| app.strip_prefix(entry) == Some(".desktop"));
    }
    !app_protected(app)
        && CLOSABLE_APPS.iter().any(|entry| {
            app.strip_prefix(entry).is_some_and(|rest| {
                rest.is_empty()
                    || rest == ".desktop"
                    || (rest.starts_with("._") && rest.ends_with(".desktop"))
            })
        })
}

/// Browsers are never closed whole: only their tabs are slept.
pub fn app_protected(app: &str) -> bool {
    const BROWSERS: [&str; 15] = [
        "google-chrome",
        "chromium",
        "chrome-",
        "microsoft-edge",
        "brave-browser",
        "brave_brave",
        // Windows IDs are the program file name + `.desktop`: browsers, the shell and terminals.
        "chrome.exe",
        "msedge.exe",
        "firefox.exe",
        "brave.exe",
        "explorer.exe",
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "windowsterminal.exe",
    ];
    app.is_empty() || BROWSERS.iter().any(|b| app.starts_with(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_browsers_and_shell_are_protected() {
        for id in [
            "chrome.exe.desktop",
            "msedge.exe.desktop",
            "explorer.exe.desktop",
            "cmd.exe.desktop",
        ] {
            assert!(app_protected(id), "{id}");
        }
        assert!(!app_protected("obsidian.exe.desktop"));
    }

    const MINUTE: Duration = Duration::from_secs(60);
    /// How to spoil an item, and why it is then left alone.
    type Spoil = (fn(&mut Item), Skip);

    fn app(key: &str, megabytes: u64) -> Item {
        Item {
            key: key.into(),
            ram: megabytes * MB,
            idle: 90 * MINUTE,
            ..Item::default()
        }
    }

    fn pick(items: &[Item], need_mb: u64) -> Vec<&str> {
        choose(
            items,
            need_mb * MB,
            &Brakes::default(),
            Duration::ZERO,
            &Limits::default(),
        )
        .into_iter()
        .map(|i| items[i].key.as_str())
        .collect()
    }

    #[test]
    fn every_skip_has_its_own_word_that_reads_back() {
        let mut words: Vec<_> = Skip::ALL.iter().map(|s| s.word()).collect();
        words.sort();
        words.dedup();
        assert_eq!(words.len(), Skip::ALL.len());
        for skip in Skip::ALL {
            assert_eq!(Skip::from_word(skip.word()), Some(skip));
        }
        assert_eq!(Skip::from_word("nonsense"), None);
        assert!(Skip::NotClosable.never_allowed() && !Skip::UsedRecently.never_allowed());
    }

    #[test]
    fn busy_recent_small_or_protected_things_are_left_alone() {
        let limits = Limits::default();
        assert_eq!(skip(&app("a", 100), &limits), None);
        let change: [Spoil; 8] = [
            (|i| i.protected = Some(Skip::Protected), Skip::Protected),
            (|i| i.idle = 14 * MINUTE, Skip::UsedRecently),
            (|i| i.audio = true, Skip::Audio),
            (|i| i.cpu_percent = 2.1, Skip::Cpu),
            (|i| i.network_per_min = 101 * 1024, Skip::Network),
            (|i| i.disk_per_min = 2 * MB, Skip::Disk),
            (|i| i.running_command = true, Skip::RunningCommand),
            (|i| i.ram = 19 * MB, Skip::TooSmall),
        ];
        for (make, why) in change {
            let mut item = app("a", 100);
            make(&mut item);
            assert_eq!(skip(&item, &limits), Some(why));
        }
        // A tab needs an hour.
        let mut tab = app("example.com", 100);
        (tab.tab, tab.idle) = (true, 59 * MINUTE);
        assert_eq!(skip(&tab, &limits), Some(Skip::UsedRecently));
    }

    #[test]
    fn cheap_cold_and_big_come_first_and_only_as_many_as_needed() {
        let mut tab = app("tab.example", 100);
        tab.tab = true;
        let big = app("big", 240);
        let mut warm = app("warm", 240);
        warm.score = 3.0;
        let items = [warm, big, tab];
        // Worth: tab 100, big 80, warm 20.
        assert_eq!(pick(&items, 50), ["tab.example"]);
        assert_eq!(pick(&items, 150), ["big"]);
        assert_eq!(pick(&items, 300), ["tab.example", "big"]);
        assert_eq!(pick(&items, 5000), ["tab.example", "big", "warm"]);
        // Under pressure with nothing to get back under: the single best.
        assert_eq!(pick(&items, 0), ["tab.example"]);
    }

    #[test]
    fn the_brakes_hold() {
        let mut brakes = Brakes::default();
        let at = |minutes: u32| MINUTE * minutes;
        for key in ["a", "b", "c"] {
            assert!(brakes.allows(key, at(0)));
            brakes.acted(key, at(0));
        }
        assert_eq!(brakes.room(at(9)), 0);
        assert!(brakes.allows("d", at(10)));
        assert!(!brakes.allows("a", at(59)) && brakes.allows("a", at(60)));
        for _ in 0..2 {
            brakes.result(false, at(70));
        }
        brakes.result(true, at(70));
        assert_eq!(brakes.room(at(70)), 3);
        for _ in 0..3 {
            brakes.result(false, at(80));
        }
        assert_eq!((brakes.room(at(139)), brakes.room(at(140))), (0, 3));
        // And choose obeys them.
        let items = [app("a", 100), app("b", 100), app("c", 100), app("d", 100)];
        let mut full = Brakes::default();
        full.acted("a", at(0));
        full.acted("x", at(0));
        let got = choose(&items, 1000 * MB, &full, at(1), &Limits::default());
        assert_eq!(got.len(), 1);
        assert_ne!(got[0], 0);
    }

    #[test]
    fn the_ladder_needs_two_yeses_and_forgets() {
        let mut ladder = Ladder::default();
        ladder.answered_yes(0);
        assert!(!ladder.notifies(1));
        ladder.answered_yes(1);
        assert!(ladder.notifies(2));
        ladder.stopped(10);
        ladder.answered_yes(11);
        ladder.answered_yes(12);
        assert!(!ladder.notifies(10 + STOP_REMEMBERED - 1));
        assert!(ladder.notifies(10 + STOP_REMEMBERED));
        assert!(!ladder.notifies(12 + ANSWERS_FADE + 1));
        ladder.answered_yes(12 + ANSWERS_FADE + 1);
        assert_eq!((ladder.yes, ladder.last_stop), (1, None));
    }

    #[test]
    fn points_halve_every_half_hour() {
        let limits = Limits::default();
        let mut used = Frecency::default();
        used.focus(Duration::ZERO, &limits);
        used.focus(30 * MINUTE, &limits);
        assert!((used.value(30 * MINUTE, &limits) - 1.5).abs() < 1e-9);
        assert!((used.value(60 * MINUTE, &limits) - 0.75).abs() < 1e-9);
    }

    #[test]
    fn the_never_list_can_be_added_to_and_taken_from() {
        let none = [];
        assert!(site_protected("mail.google.com", &none));
        assert!(site_protected("acme.sharepoint.com", &none));
        assert!(!site_protected("notsharepoint.com", &none));
        assert!(!site_protected("google.com", &none));
        assert!(site_protected("", &none));
        let user = [
            ("mybank.example".into(), true),
            ("claude.ai".into(), false),
            ("open.sharepoint.com".into(), false),
        ];
        assert!(site_protected("login.mybank.example", &user));
        assert!(!site_protected("claude.ai", &user));
        assert!(!site_protected("open.sharepoint.com", &user));
        assert!(site_protected("acme.sharepoint.com", &user));
    }

    #[test]
    fn only_listed_apps_may_be_closed() {
        for app in [
            "md.obsidian.Obsidian.desktop",
            "org.gnome.Nautilus.desktop",
            "org.gnome.Nautilus",
            "org.gnome.Nautilus._ab12.desktop",
        ] {
            assert!(app_closable(app), "{app}");
        }
        for app in [
            "",
            "org.gnome.Calculator.desktop",
            "org.gnome.NautilusX.desktop",
            "org.gnome.Nautilus.evil",
            "org.gnome.Nautilus._x",
            "org.telegram.desktop.desktop",
            "org.telegram.desktop._554af9ab95c7061d82f86926bfbf4d86.desktop",
            "org.gnome.Nautilus._ab12.desktop.sh",
            "google-chrome.desktop",
            "com.anthropic.Claude.desktop",
        ] {
            assert!(!app_closable(app), "{app}");
        }
        assert!(CLOSABLE_APPS.iter().all(|a| !app_protected(a)));
    }

    #[test]
    fn only_the_listed_windows_program_is_closable() {
        assert!(app_closable("obsidian.exe.desktop"));
        for app in [
            "obsidian.exe",
            "obsidian.exe.exe.desktop.sh",
            "obsidian.exe._ab.desktop",
            "xobsidian.exe.desktop",
            "notepad.exe.desktop",
            "explorer.exe.desktop",
            "chrome.exe.desktop",
            "cmd.exe.desktop",
            "windowsterminal.exe.desktop",
            "agorpa-tray.exe.desktop",
            "org.gnome.Nautilus.exe.desktop",
        ] {
            assert!(!app_closable(app), "{app}");
        }
        assert!(CLOSABLE_WINDOWS_APPS.iter().all(|a| !app_protected(a)));
        // Nothing on the Windows list is a browser, the shell or a terminal.
        for entry in CLOSABLE_WINDOWS_APPS {
            for bad in [
                "chrome",
                "msedge",
                "firefox",
                "brave",
                "explorer",
                "cmd",
                "powershell",
                "pwsh",
                "terminal",
            ] {
                assert!(!entry.contains(bad), "{entry}");
            }
        }
    }

    #[test]
    fn saved_brakes_come_back_the_same() {
        let at = |seconds: u64| Duration::from_secs(1_800_000_000 + seconds);
        let mut brakes = Brakes::default();
        brakes.acted("a", at(0));
        brakes.acted("b", at(60));
        for _ in 0..3 {
            brakes.result(false, at(100));
        }
        let (done, failures, paused) = brakes.parts();
        let back = Brakes::restore(done.clone(), failures, paused, at(120));
        for t in [120, 3_000, 3_700, 3_800] {
            assert_eq!(back.room(at(t)), brakes.room(at(t)), "{t}");
            assert_eq!(back.allows("a", at(t)), brakes.allows("a", at(t)), "{t}");
        }
        // Over an hour later only the pause (which has also ended) is gone.
        let late = Brakes::restore(done, failures, paused, at(7_300));
        assert!(late.parts().0.is_empty());
        assert_eq!(late.room(at(7_300)), 3);
    }

    #[test]
    fn browsers_are_never_picked_whole() {
        for app in [
            "google-chrome.desktop",
            "chromium_chromium.desktop",
            "chrome-abc-Default.desktop",
            "",
        ] {
            assert!(app_protected(app), "{app}");
        }
        assert!(!app_protected("org.gnome.Nautilus.desktop"));
    }

    #[test]
    fn only_what_is_over_the_leave_level_is_needed() {
        assert_eq!(needed(1000, 900, 75.0), 150);
        assert_eq!(needed(1000, 700, 75.0), 0);
    }
}
