//! What the window and the command line may change: settings, rules and the log. One set
//! of store-backed operations, so the two can never disagree. Every value is checked here,
//! not by the caller.

use crate::store::{Activity, Error, Kind, Level, Rule, Store, Target};
use agorpa_core::rules::{DEFAULT_NEVER_SITES, site_protected};
use std::time::Duration;

/// The four settings the window offers, with what AGORPA starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserSettings {
    /// How long an app must be unused before it may be offered.
    pub idle_app_min: u32,
    pub idle_tab_min: u32,
    /// How long the "closing in" notice waits: 10, 15 or 30.
    pub notice_seconds: u32,
    /// Memory in use, in percent, at which AGORPA starts looking.
    pub act_at_percent: u32,
}

impl Default for UserSettings {
    fn default() -> Self {
        UserSettings {
            idle_app_min: 15,
            idle_tab_min: 60,
            notice_seconds: 15,
            act_at_percent: 85,
        }
    }
}

/// Setting names, as stored.
pub const SETTING_NAMES: [&str; 4] = [
    "idle_app_min",
    "idle_tab_min",
    "notice_seconds",
    "act_at_percent",
];

fn allowed(name: &str, value: u32) -> bool {
    match name {
        "idle_app_min" => (5..=240).contains(&value),
        "idle_tab_min" => (10..=480).contains(&value),
        "notice_seconds" => [10, 15, 30].contains(&value),
        "act_at_percent" => (60..=95).contains(&value),
        _ => false,
    }
}

impl UserSettings {
    /// What is saved; anything missing or out of range is what AGORPA starts with.
    pub fn load(store: &Store) -> UserSettings {
        let mut now = UserSettings::default();
        for name in SETTING_NAMES {
            let saved = store
                .setting(name)
                .ok()
                .flatten()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|v| allowed(name, *v));
            if let Some(value) = saved {
                now.put(name, value);
            }
        }
        now
    }

    fn put(&mut self, name: &str, value: u32) {
        match name {
            "idle_app_min" => self.idle_app_min = value,
            "idle_tab_min" => self.idle_tab_min = value,
            "notice_seconds" => self.notice_seconds = value,
            _ => self.act_at_percent = value,
        }
    }

    pub fn get(&self, name: &str) -> Option<u32> {
        match name {
            "idle_app_min" => Some(self.idle_app_min),
            "idle_tab_min" => Some(self.idle_tab_min),
            "notice_seconds" => Some(self.notice_seconds),
            "act_at_percent" => Some(self.act_at_percent),
            _ => None,
        }
    }

    /// Checks and saves one setting. The service picks it up within about 30 s.
    pub fn save(store: &mut Store, name: &str, value: u32) -> Result<(), Error> {
        if !SETTING_NAMES.contains(&name) {
            return Err(Error::Rejected("setting", "it is not one of the settings"));
        }
        if !allowed(name, value) {
            return Err(Error::Rejected("setting", "that value is out of range"));
        }
        store.set_setting(name, &value.to_string())
    }

    pub fn idle_app(&self) -> Duration {
        Duration::from_secs(u64::from(self.idle_app_min) * 60)
    }

    pub fn idle_tab(&self) -> Duration {
        Duration::from_secs(u64::from(self.idle_tab_min) * 60)
    }

    /// Where pressure ends: ten points under where it starts, as at 85 and 75.
    pub fn leave_percent(&self) -> f64 {
        f64::from(self.act_at_percent) - 10.0
    }
}

/// One line of the Rules screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleRow {
    pub target: Target,
    pub level: Level,
    /// A site that is on the shipped never-sleep list and has not been moved.
    pub shipped: bool,
}

/// Everything learned, plus the shipped never-sleep sites, by kind and name.
pub fn rule_rows(store: &Store, now: i64) -> Result<Vec<RuleRow>, Error> {
    let stored = store.rules()?;
    let mut rows = Vec::new();
    for rule in &stored {
        rows.push(RuleRow {
            level: store.level_for(&rule.target, now)?,
            target: rule.target.clone(),
            shipped: false,
        });
    }
    let own: Vec<(String, bool)> = stored
        .iter()
        .filter(|r| r.target.kind == Kind::Site)
        .map(|r| (r.target.key.clone(), r.level == Level::Never))
        .collect();
    for site in DEFAULT_NEVER_SITES {
        let kept = !stored
            .iter()
            .any(|r| r.target.kind == Kind::Site && r.target.key == site);
        if kept && site_protected(site, &own) {
            rows.push(RuleRow {
                target: Target {
                    kind: Kind::Site,
                    key: site.to_owned(),
                },
                level: Level::Never,
                shipped: true,
            });
        }
    }
    Ok(rows)
}

/// Tabs are reported without "www.", and the database refuses it.
pub fn plain_site(domain: &str) -> String {
    let lower = domain.trim().to_ascii_lowercase();
    lower.strip_prefix("www.").unwrap_or(&lower).to_owned()
}

/// Moves one app or site to a level: Never, Ask first, or Notify then close. The
/// ladder is set to match, so it does not move again by itself until the user answers.
pub fn move_rule(store: &mut Store, target: Target, level: Level, now: i64) -> Result<(), Error> {
    let key = match target.kind {
        Kind::Site => plain_site(&target.key),
        Kind::App | Kind::Service => target.key,
    };
    // A service is always asked about: it never closes after a countdown.
    let level = if target.kind == Kind::Service && level == Level::Notify {
        Level::Ask
    } else {
        level
    };
    store.set_rule(&Rule {
        target: Target {
            kind: target.kind,
            key,
        },
        level,
        yes_count: if level == Level::Notify { 2 } else { 0 },
        stop_count: 0,
        updated: now,
        last_stop: None,
    })
}

/// Back to the starting point: nothing learned, the shipped never-sleep sites again.
pub fn reset_rules(store: &mut Store) -> Result<(), Error> {
    store.clear_rules()
}

/// The log, newest first, at most this many lines.
pub fn recent_activity(store: &Store, most: usize) -> Result<Vec<Activity>, Error> {
    let mut all = store.activity()?;
    all.truncate(most);
    Ok(all)
}

/// Services AGORPA stopped that are not running now, newest stop first. Only these may be
/// started again from the window, so the window cannot start anything else.
pub fn stopped_services(
    store: &Store,
    running: impl Fn(&str) -> bool,
) -> Result<Vec<String>, Error> {
    let mut seen = std::collections::HashSet::new();
    let mut stopped = Vec::new();
    for a in store.activity()? {
        if a.target.kind != Kind::Service || a.action != crate::store::Action::Stop {
            continue;
        }
        // Newest first: the latest word on each service wins.
        if seen.insert(a.target.key.clone())
            && a.outcome == crate::store::Outcome::Done
            && !running(&a.target.key)
        {
            stopped.push(a.target.key);
        }
    }
    Ok(stopped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway folder, removed afterwards. Tests never touch a real database.
    struct Folder(std::path::PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn store(name: &str) -> (Folder, Store) {
        let path =
            std::env::temp_dir().join(format!("agorpa-manage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let (store, _) = Store::open(&path, 1_800_000_000).unwrap();
        (Folder(path), store)
    }

    fn site(key: &str) -> Target {
        Target {
            kind: Kind::Site,
            key: key.into(),
        }
    }

    #[test]
    fn settings_start_at_the_defaults_and_refuse_nonsense() {
        let (_dir, mut store) = store("settings");
        assert_eq!(UserSettings::load(&store), UserSettings::default());
        UserSettings::save(&mut store, "notice_seconds", 30).unwrap();
        UserSettings::save(&mut store, "act_at_percent", 80).unwrap();
        let now = UserSettings::load(&store);
        assert_eq!((now.notice_seconds, now.act_at_percent), (30, 80));
        assert_eq!(now.leave_percent(), 70.0);
        for (name, value) in [
            ("notice_seconds", 20),
            ("act_at_percent", 99),
            ("idle_app_min", 0),
            ("idle_tab_min", 5000),
            ("act", 1),
            ("Bad Key", 1),
        ] {
            assert!(
                UserSettings::save(&mut store, name, value).is_err(),
                "{name}"
            );
        }
        // A bad value that reached the database by other means is not believed.
        store.set_setting("idle_app_min", "9999").unwrap();
        assert_eq!(UserSettings::load(&store).idle_app_min, 15);
    }

    #[test]
    fn shipped_never_sites_show_until_moved() {
        let (_dir, mut store) = store("shipped");
        let now = 1_800_000_000;
        let shipped = |rows: &[RuleRow]| {
            rows.iter()
                .filter(|r| r.shipped)
                .map(|r| r.target.key.clone())
                .collect::<Vec<_>>()
        };
        let rows = rule_rows(&store, now).unwrap();
        let first = shipped(&rows);
        assert!(!first.is_empty() && rows.iter().all(|r| r.level == Level::Never));
        move_rule(&mut store, site(&first[0]), Level::Ask, now).unwrap();
        let rows = rule_rows(&store, now).unwrap();
        assert!(!shipped(&rows).contains(&first[0]));
        let moved = rows.iter().find(|r| r.target.key == first[0]).unwrap();
        assert_eq!(moved.level, Level::Ask);
        reset_rules(&mut store).unwrap();
        assert_eq!(shipped(&rule_rows(&store, now).unwrap()), first);
    }

    #[test]
    fn moving_a_rule_sets_its_level_and_cleans_the_site_name() {
        let (_dir, mut store) = store("moving");
        let now = 1_800_000_000;
        move_rule(&mut store, site("WWW.Example.com"), Level::Notify, now).unwrap();
        let rows = rule_rows(&store, now).unwrap();
        let row = rows.iter().find(|r| r.target.key == "example.com").unwrap();
        assert_eq!(row.level, Level::Notify);
        move_rule(&mut store, site("example.com"), Level::Never, now).unwrap();
        assert_eq!(
            store.level_for(&site("example.com"), now).unwrap(),
            Level::Never
        );
        // The database's own checks still apply: no web addresses.
        assert!(move_rule(&mut store, site("https://example.com/a"), Level::Never, now).is_err());
    }

    #[test]
    fn only_services_stopped_by_agorpa_and_not_running_can_be_started() {
        use crate::store::{Action, Activity, Outcome};
        let (_dir, mut store) = store("stopped");
        let log = |time, key: &str, action, outcome| Activity {
            time,
            action,
            target: Target {
                kind: Kind::Service,
                key: key.into(),
            },
            mb_freed: 100,
            outcome,
        };
        let now = 1_800_000_000;
        for a in [
            log(now - 50, "a.service", Action::Stop, Outcome::Done),
            log(now - 40, "b.service", Action::Stop, Outcome::Done),
            log(now - 30, "c.service", Action::Stop, Outcome::Refused),
            // Stopped, then started by hand: running now, so not listed.
            log(now - 20, "d.service", Action::Stop, Outcome::Done),
        ] {
            store.log(&a).unwrap();
        }
        let none_running = stopped_services(&store, |_| false).unwrap();
        assert_eq!(none_running, ["d.service", "b.service", "a.service"]);
        let d_running = stopped_services(&store, |k| k == "d.service").unwrap();
        assert_eq!(d_running, ["b.service", "a.service"]);
    }
}
