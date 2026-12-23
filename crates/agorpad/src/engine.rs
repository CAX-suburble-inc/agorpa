//! One scan of everything: memory, processes, names. `--watch` and the service
//! both run this, so they cannot disagree.

use crate::hooks;
use crate::manage::UserSettings;
use crate::platform::{Namer, Paths, Scanner, read_snapshot};
use crate::store::Store;
use agorpa_core::memory::{MemorySnapshot, Process};
use agorpa_core::pressure::{Monitor, Reading};
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// Seconds since 1970.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// All processes that share a plain name.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub processes: u32,
    /// PSS; resident size for a process not yet read in detail.
    pub ram: u64,
    pub swap: u64,
}

fn group(processes: &[Process], name: impl Fn(&Process) -> Option<String>) -> Vec<Group> {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for process in processes {
        let Some(name) = name(process) else { continue };
        let group = groups.entry(name.clone()).or_insert(Group {
            name,
            processes: 0,
            ram: 0,
            swap: 0,
        });
        group.processes += 1;
        group.ram += process.detail.map_or(process.rss, |d| d.pss);
        group.swap += process.detail.map_or(0, |d| d.swap_pss);
    }
    let mut groups: Vec<Group> = groups.into_values().collect();
    groups.sort_by_key(|g| std::cmp::Reverse(g.ram));
    groups
}

/// Memory moves a little all the time; this much is worth telling about.
const NOTABLE: u64 = 10 * 1024 * 1024;

/// Has the list changed enough to announce? Names, counts, or a group's memory.
pub fn changed(told: &[Group], current: &[Group]) -> bool {
    told.len() != current.len()
        || current.iter().any(|new| {
            told.iter()
                .find(|old| old.name == new.name)
                .is_none_or(|old| {
                    old.processes != new.processes
                        || old.ram.abs_diff(new.ram) >= NOTABLE
                        || old.swap.abs_diff(new.swap) >= NOTABLE
                })
        })
}

pub struct Report {
    pub snapshot: MemorySnapshot,
    pub reading: Reading,
    pub groups: Vec<Group>,
    /// The user's own processes, with what has been read about each.
    pub processes: Vec<Process>,
    /// Their plain names, by process ID.
    pub names: HashMap<u32, String>,
    /// Set when detail figures were due: how many processes were read, of how many,
    /// and how long it took.
    pub detail: Option<(usize, usize, Duration)>,
}

pub struct Engine {
    proc: PathBuf,
    monitor: Monitor,
    scanner: Scanner,
    namer: Namer,
    store: Option<Store>,
    start: Instant,
    detailed_at: Option<Duration>,
    user: UserSettings,
}

impl Engine {
    pub fn new(proc: PathBuf, paths: Paths, store: Option<Store>) -> Engine {
        Engine {
            proc,
            monitor: Monitor::default(),
            scanner: Scanner::default(),
            namer: Namer::new(paths),
            store,
            start: Instant::now(),
            detailed_at: None,
            user: UserSettings::default(),
        }
    }

    /// What the user chose in Settings, as of the last half minute.
    pub fn user(&self) -> UserSettings {
        self.user
    }

    pub fn proc(&self) -> &std::path::Path {
        &self.proc
    }

    pub fn store_mut(&mut self) -> Option<&mut Store> {
        self.store.as_mut()
    }

    pub fn interval(&self, under_pressure: bool, time_until_full: Option<Duration>) -> Duration {
        self.monitor
            .settings
            .interval(under_pressure, time_until_full)
    }

    pub fn cycle(&mut self) -> io::Result<Report> {
        let at = self.start.elapsed();
        let snapshot = read_snapshot(&self.proc)?;
        let reading = self.monitor.update(at, &snapshot);

        let every = self.monitor.settings.detail_every;
        let due = self.detailed_at.is_none_or(|then| at - then >= every);
        if due {
            self.scanner.forget_identities();
            if let Some(store) = &self.store {
                match store.names() {
                    Ok(names) => self.namer.set_user_names(names),
                    Err(e) => eprintln!("agorpad: names: {e}"),
                }
                // Settings are read as often as names: a change lands within half a minute.
                self.user = UserSettings::load(store);
                self.monitor.settings.enter_used_percent = f64::from(self.user.act_at_percent);
                self.monitor.settings.leave_used_percent = self.user.leave_percent();
            }
        }
        if let Some(store) = &mut self.store
            && let Err(e) = store.cleanup_if_due(now())
        {
            eprintln!("agorpad: cleanup: {e}");
        }
        let mut processes = self.scanner.scan(&self.proc)?;
        // Only new processes cost anything here.
        self.namer.update(&processes);
        let detail = due.then(|| {
            self.detailed_at = Some(at);
            hooks::hang_if_asked("scan");
            let began = Instant::now();
            let read =
                self.scanner
                    .refresh_detail(&self.proc, &mut processes, at, &self.monitor.settings);
            (read, processes.len(), began.elapsed())
        });
        let groups = group(&processes, |p| Some(self.namer.get(p.id)?.name.clone()));
        let names = processes
            .iter()
            .filter_map(|p| Some((p.id.pid, self.namer.get(p.id)?.name.clone())))
            .collect();
        Ok(Report {
            snapshot,
            reading,
            groups,
            processes,
            names,
            detail,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agorpa_core::memory::{ProcessDetail, ProcessId};

    const MB: u64 = 1024 * 1024;

    fn process(pid: u32, rss: u64, pss: Option<u64>) -> Process {
        Process {
            id: ProcessId { pid, start_time: 1 },
            name: "x".into(),
            rss,
            detail: pss.map(|pss| ProcessDetail {
                pss,
                unique: 0,
                swap: 0,
                swap_pss: MB,
            }),
        }
    }

    #[test]
    fn groups_by_name_biggest_first() {
        let processes = [
            process(1, 9 * MB, Some(5 * MB)),
            process(2, 7 * MB, None),
            process(3, 90 * MB, Some(80 * MB)),
        ];
        let groups = group(&processes, |p| {
            Some(if p.id.pid == 3 { "Big" } else { "Small" }.into())
        });
        assert_eq!(groups[0].name, "Big");
        assert_eq!(
            groups[1],
            Group {
                name: "Small".into(),
                processes: 2,
                ram: 12 * MB,
                swap: MB,
            }
        );
    }

    #[test]
    fn only_real_changes_are_announced() {
        let one = |name: &str, processes, ram| Group {
            name: name.into(),
            processes,
            ram,
            swap: 0,
        };
        let told = [one("a", 1, 100 * MB), one("b", 2, 50 * MB)];
        // Order and small movements do not count.
        assert!(!changed(
            &told,
            &[one("b", 2, 52 * MB), one("a", 1, 95 * MB)]
        ));
        assert!(changed(
            &told,
            &[one("a", 1, 110 * MB), one("b", 2, 50 * MB)]
        ));
        assert!(changed(
            &told,
            &[one("a", 2, 100 * MB), one("b", 2, 50 * MB)]
        ));
        assert!(changed(
            &told,
            &[one("a", 1, 100 * MB), one("c", 2, 50 * MB)]
        ));
        assert!(changed(&told, &told[..1]));
    }
}
