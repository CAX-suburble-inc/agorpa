//! `agorpad --pressure-report`: for each pressure period, how much memory could have
//! been freed, in three groups, against what was freed. Names and domains only.

use crate::platform::{Paths, launcher_name};
use crate::store::{Error, Kind, Outcome, Skipped, Store};
use agorpa_core::rules::Skip;
use std::collections::BTreeMap;
use std::io::Write;

/// An action is logged a few seconds after a period's last check.
const SLACK: i64 = 60;
const NAMED: usize = 3;

#[derive(Default)]
struct Group {
    mb: u32,
    /// (MB, name, reason), biggest first once sorted.
    items: Vec<(u32, String, String)>,
}

impl Group {
    fn add(&mut self, mb: u32, name: String, reason: &str) {
        self.mb += mb;
        self.items.push((mb, name, reason.to_owned()));
    }

    fn line(&mut self, label: &str, freed: u32) -> String {
        self.items.sort_by(|a, b| b.cmp(a));
        let named: Vec<String> = self
            .items
            .iter()
            .take(NAMED)
            .map(|(mb, name, why)| {
                if why.is_empty() {
                    format!("{name} {mb}")
                } else {
                    format!("{name} {mb} ({why})")
                }
            })
            .collect();
        format!(
            "  {label:<14} {:>5} MB possible, {freed} MB freed   {}",
            self.mb,
            named.join(", ")
        )
    }
}

pub fn pressure_report(store: &Store, paths: &Paths, out: &mut impl Write) -> Result<(), Error> {
    let mut periods: BTreeMap<i64, Vec<Skipped>> = BTreeMap::new();
    for row in store.skips()? {
        periods.entry(row.period).or_default().push(row);
    }
    if periods.is_empty() {
        writeln!(out, "No pressure periods were recorded yet.")?;
        return Ok(());
    }
    let done: Vec<_> = store
        .activity()?
        .into_iter()
        .filter(|a| a.outcome == Outcome::Done)
        .collect();
    let outside = store.unmanaged_days()?;
    let (mut all_soft, mut all_never, mut all_freed) = (0, 0, 0);
    let mut day = String::new();
    for (start, rows) in &periods {
        let end = rows.iter().map(|r| r.last).max().unwrap_or(*start);
        let date = store.local_day(*start)?;
        if date != day {
            writeln!(out, "\n{date}")?;
            day = date.clone();
        }
        let freed: Vec<_> = done
            .iter()
            .filter(|a| a.time >= *start && a.time <= end + SLACK)
            .collect();
        let freed_mb: u32 = freed.iter().map(|a| a.mb_freed).sum();
        let minutes = (end - start) / 60;
        writeln!(
            out,
            "{}-{} ({}), freed {freed_mb} MB in {} action(s)",
            store.local_time(*start)?,
            store.local_time(end)?,
            if minutes == 0 {
                "under a minute".to_owned()
            } else {
                format!("{minutes} min")
            },
            freed.len()
        )?;

        // Each item counts once: its biggest figure, under the reason that found it most.
        let mut items: BTreeMap<(bool, &str), (u32, &Skipped)> = BTreeMap::new();
        for row in rows {
            let entry = items
                .entry((row.kind == Kind::Site, row.key.as_str()))
                .or_insert((0, row));
            entry.0 = entry.0.max(row.ram_mb);
            if row.seen > entry.1.seen {
                entry.1 = row;
            }
        }
        let (mut soft, mut never) = (Group::default(), Group::default());
        for (mb, row) in items.values() {
            let skip = Skip::from_word(&row.reason);
            // A browser as a whole holds what its tabs hold: counting both would double it.
            if skip == Some(Skip::Protected) {
                continue;
            }
            let name = match row.kind {
                Kind::App => launcher_name(paths, &row.key).unwrap_or_else(|| row.key.clone()),
                Kind::Site | Kind::Service => row.key.clone(),
            };
            let group = if skip.is_some_and(Skip::never_allowed) {
                &mut never
            } else {
                &mut soft
            };
            group.add(*mb, name, &row.reason);
        }
        let mut reach = Group::default();
        for (_, name, ram, swap) in outside.iter().filter(|o| o.0 == date) {
            reach.add(ram + swap, name.clone(), "");
        }
        all_soft += soft.mb;
        all_never += never.mb;
        all_freed += freed_mb;
        writeln!(out, "{}", soft.line("soft-blocked", freed_mb))?;
        writeln!(out, "{}", never.line("never allowed", 0))?;
        writeln!(out, "{}", reach.line("outside reach", 0))?;
    }
    writeln!(
        out,
        "\nAll periods: soft-blocked {all_soft} MB, never allowed {all_never} MB, freed {all_freed} MB.\n\
         Notes: figures are estimates, and each period's biggest figure per item. Tab figures are the\n\
         browser's memory split evenly among its awake tabs; the browser as a whole is left out so that\n\
         memory is not counted twice. Outside reach is the day's biggest programs with no window (RAM\n\
         plus swap), so it is the same for every period that day. Soft-blocked also holds items that were\n\
         allowed but not needed, or held back by the brakes. \"Freed\" can only come from soft-blocked items."
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Action, Activity, Target};

    #[test]
    fn three_groups_per_period_against_what_was_freed() {
        let folder = std::env::temp_dir().join(format!("agorpa-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let now = 1_800_000_000;
        let mut store = Store::open(&folder, now).unwrap().0;
        let rows = [
            (Kind::Site, "example.com", "idle too short", 90),
            (Kind::Site, "bank.example", "never list", 300),
            (Kind::App, "org.example.A.desktop", "not closable", 200),
            (Kind::App, "google-chrome.desktop", "protected", 800),
        ];
        store.keep_skips(now - 100, now - 1000, &rows).unwrap();
        // Later checks: the same tab now only "not needed" once, "idle too short" twice.
        store.keep_skips(now - 40, now - 1000, &rows[..1]).unwrap();
        store
            .keep_skips(
                now - 30,
                now - 1000,
                &[(Kind::Site, "example.com", "not needed", 95)],
            )
            .unwrap();
        store.keep_unmanaged(now, "gnome-shell", 100, 50).unwrap();
        store
            .log(&Activity {
                time: now - 35,
                action: Action::Sleep,
                target: Target {
                    kind: Kind::Site,
                    key: "example.com".into(),
                },
                mb_freed: 67,
                outcome: Outcome::Done,
            })
            .unwrap();
        // Not in any period, and not done: neither counts.
        for (time, outcome) in [(now - 5000, Outcome::Done), (now - 35, Outcome::Refused)] {
            store
                .log(&Activity {
                    time,
                    action: Action::Sleep,
                    target: Target {
                        kind: Kind::Site,
                        key: "example.org".into(),
                    },
                    mb_freed: 500,
                    outcome,
                })
                .unwrap();
        }
        let paths = Paths {
            desktop: Vec::new(),
            ..Paths::system()
        };
        let mut out = Vec::new();
        pressure_report(&store, &paths, &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        for expected in [
            "freed 67 MB in 1 action(s)",
            // 95 is the biggest figure the tab held; its reason is the one found most often.
            "soft-blocked      95 MB possible, 67 MB freed   example.com 95 (idle too short)",
            // Windows has no desktop files: the launcher id is tidied into a name.
            if cfg!(windows) {
                "never allowed    500 MB possible, 0 MB freed   bank.example 300 (never list), Org Example A 200 (not closable)"
            } else {
                "never allowed    500 MB possible, 0 MB freed   bank.example 300 (never list), org.example.A.desktop 200 (not closable)"
            },
            "outside reach    150 MB possible, 0 MB freed   gnome-shell 150",
            "All periods: soft-blocked 95 MB, never allowed 500 MB, freed 67 MB.",
        ] {
            assert!(out.contains(expected), "{expected}\n{out}");
        }
        assert!(!out.contains("google-chrome"), "{out}");
        drop(store); // Windows cannot delete a folder with an open database
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn says_so_when_nothing_was_recorded() {
        let folder = std::env::temp_dir().join(format!("agorpa-report0-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let store = Store::open(&folder, 1_800_000_000).unwrap().0;
        let mut out = Vec::new();
        pressure_report(&store, &Paths::system(), &mut out).unwrap();
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("No pressure periods")
        );
        drop(store);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
