//! User services (`systemd --user`) that AGORPA may offer to stop. Only units the user
//! installed themselves (their unit file is in their own home), never the desktop's, never
//! system services, never AGORPA's own. It only reads; stopping and starting is in `acting`.
//!
//! "Unused" means: it holds real memory, it has done almost no work for a long time, and
//! nothing is connected to it. A program that is working or being talked to is left alone.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Under this much memory a service is not worth asking about.
pub const MIN_MB: u32 = 150;
/// Nothing from it for this long before it is offered.
pub const QUIET: Duration = Duration::from_secs(60 * 60);
/// Less than this share of one core, averaged between two looks, counts as doing nothing.
pub const QUIET_CPU: f64 = 0.02;
const OWN: &str = "agorpad.service";

/// One running service, as the kernel's control group reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub name: String,
    pub mb: u32,
    pub cpu_usec: u64,
    pub pids: Vec<u32>,
}

/// Where this user's services live, and where their unit files are.
#[derive(Clone, Debug)]
pub struct Reader {
    app_slice: PathBuf,
    unit_dirs: Vec<PathBuf>,
}

impl Reader {
    /// For the user running this service. None when we are not inside a user systemd.
    pub fn system() -> Option<Reader> {
        let cgroup = fs::read_to_string("/proc/self/cgroup").ok()?;
        let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
        let upto = path.find("/app.slice")? + "/app.slice".len();
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())?;
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"));
        Some(Reader::at(
            Path::new("/sys/fs/cgroup").join(path[..upto].trim_start_matches('/')),
            vec![config.join("systemd/user"), data.join("systemd/user")],
        ))
    }

    pub fn at(app_slice: PathBuf, unit_dirs: Vec<PathBuf>) -> Reader {
        Reader {
            app_slice,
            unit_dirs,
        }
    }

    /// The user's own unit file exists: not a package's, not a temporary unit's.
    fn is_theirs(&self, name: &str) -> bool {
        name != OWN
            && name.ends_with(".service")
            && !name.contains('/')
            && self.unit_dirs.iter().any(|d| d.join(name).is_file())
    }

    /// One service by name, if it is running and is the user's own.
    pub fn unit(&self, name: &str) -> Option<Unit> {
        if !self.is_theirs(name) {
            return None;
        }
        let dir = self.app_slice.join(name);
        let bytes: u64 = fs::read_to_string(dir.join("memory.current"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let cpu_usec = fs::read_to_string(dir.join("cpu.stat"))
            .ok()?
            .lines()
            .find_map(|l| l.strip_prefix("usage_usec "))?
            .trim()
            .parse()
            .ok()?;
        let pids = fs::read_to_string(dir.join("cgroup.procs"))
            .ok()?
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        Some(Unit {
            name: name.to_owned(),
            mb: (bytes / (1024 * 1024)) as u32,
            cpu_usec,
            pids,
        })
    }

    /// Every running service of the user's own.
    pub fn units(&self) -> Vec<Unit> {
        let Ok(entries) = fs::read_dir(&self.app_slice) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|e| self.unit(e.file_name().to_str()?))
            .collect()
    }

    pub fn running(&self, name: &str) -> bool {
        self.app_slice.join(name).is_dir()
    }
}

/// What is known about one service over time.
#[derive(Debug)]
struct Seen {
    first: Duration,
    /// The last time it was doing something or being talked to.
    active: Duration,
    cpu_usec: u64,
    at: Duration,
}

/// A service worth asking about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    pub unit: String,
    pub mb: u32,
    pub quiet_min: u32,
    pub cpu_usec: u64,
}

#[derive(Debug, Default)]
pub struct Tracker {
    seen: HashMap<String, Seen>,
}

impl Tracker {
    /// Takes one look. `connected` is asked only when something looks unused, and says
    /// which processes have a connection open; if it cannot say, nothing is offered.
    pub fn observe(
        &mut self,
        units: &[Unit],
        at: Duration,
        connected: impl FnOnce() -> Option<HashSet<u32>>,
    ) -> Vec<Picked> {
        self.seen
            .retain(|name, _| units.iter().any(|u| &u.name == name));
        for unit in units {
            let seen = self.seen.entry(unit.name.clone()).or_insert(Seen {
                first: at,
                active: at,
                cpu_usec: unit.cpu_usec,
                at,
            });
            let seconds = (at.saturating_sub(seen.at)).as_secs_f64();
            if seconds > 0.0 {
                let share = unit.cpu_usec.saturating_sub(seen.cpu_usec) as f64 / 1e6 / seconds;
                if share >= QUIET_CPU {
                    seen.active = at;
                }
            }
            seen.cpu_usec = unit.cpu_usec;
            seen.at = at;
        }
        let mut quiet: Vec<&Unit> = units
            .iter()
            .filter(|u| {
                let seen = &self.seen[&u.name];
                u.mb >= MIN_MB && at - seen.active >= QUIET && at - seen.first >= QUIET
            })
            .collect();
        if quiet.is_empty() {
            return Vec::new();
        }
        let Some(connected) = connected() else {
            return Vec::new();
        };
        quiet.retain(|u| {
            let used = u.pids.iter().any(|p| connected.contains(p));
            if used && let Some(seen) = self.seen.get_mut(&u.name) {
                seen.active = at;
            }
            !used
        });
        let mut picked: Vec<Picked> = quiet
            .iter()
            .map(|u| Picked {
                unit: u.name.clone(),
                mb: u.mb,
                quiet_min: ((at - self.seen[&u.name].active).as_secs() / 60) as u32,
                cpu_usec: u.cpu_usec,
            })
            .collect();
        picked.sort_by_key(|p| std::cmp::Reverse(p.mb));
        picked
    }
}

/// Just before stopping: is it still quiet? `before` is its CPU time when it was picked,
/// `elapsed` the seconds since. Anything uncertain says no.
pub fn still_quiet(
    unit: &Unit,
    before: u64,
    elapsed: Duration,
    connected: Option<&HashSet<u32>>,
) -> bool {
    let seconds = elapsed.as_secs_f64().max(1.0);
    let share = unit.cpu_usec.saturating_sub(before) as f64 / 1e6 / seconds;
    share < QUIET_CPU && connected.is_some_and(|c| !unit.pids.iter().any(|p| c.contains(p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        root: PathBuf,
    }

    impl Fake {
        fn new(name: &str) -> Fake {
            let root =
                std::env::temp_dir().join(format!("agorpa-svc-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("slice")).unwrap();
            fs::create_dir_all(root.join("units")).unwrap();
            Fake { root }
        }

        fn reader(&self) -> Reader {
            Reader::at(self.root.join("slice"), vec![self.root.join("units")])
        }

        /// A running service; `own` puts its unit file in the user's folder.
        fn service(&self, name: &str, mb: u64, cpu_usec: u64, pids: &[u32], own: bool) {
            let dir = self.root.join("slice").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("memory.current"),
                format!("{}\n", mb * 1024 * 1024),
            )
            .unwrap();
            fs::write(
                dir.join("cpu.stat"),
                format!("usage_usec {cpu_usec}\nuser_usec 1\n"),
            )
            .unwrap();
            let procs: Vec<String> = pids.iter().map(|p| format!("{p}\n")).collect();
            fs::write(dir.join("cgroup.procs"), procs.concat()).unwrap();
            if own {
                fs::write(self.root.join("units").join(name), "[Service]\n").unwrap();
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    const HOUR: u64 = 3600;

    #[test]
    fn only_the_users_own_services_are_seen_never_the_desktops_or_ours() {
        let f = Fake::new("own");
        f.service("n8n.service", 450, 5_000_000, &[10, 11], true);
        f.service("gvfs-daemon.service", 90, 1, &[12], false);
        f.service("agorpad.service", 30, 1, &[13], true);
        f.service("tool@one.service", 200, 1, &[14], false);
        let units = f.reader().units();
        assert_eq!(units.len(), 1);
        assert_eq!(
            units[0],
            Unit {
                name: "n8n.service".into(),
                mb: 450,
                cpu_usec: 5_000_000,
                pids: vec![10, 11]
            }
        );
        assert!(f.reader().running("n8n.service"));
        assert!(f.reader().unit("gvfs-daemon.service").is_none());
        assert!(f.reader().unit("../etc.service").is_none());
    }

    fn unit(mb: u32, cpu_usec: u64, pid: u32) -> Unit {
        Unit {
            name: "n8n.service".into(),
            mb,
            cpu_usec,
            pids: vec![pid],
        }
    }

    #[test]
    fn it_is_offered_only_after_a_quiet_hour_of_being_watched() {
        let mut t = Tracker::default();
        let none = || Some(HashSet::new());
        let mut at = 0;
        let mut offers = Vec::new();
        // Every half minute, using almost nothing.
        while at <= 2 * HOUR {
            let cpu = at * 1_000; // 0.1 % of a core
            let picks = t.observe(&[unit(450, cpu, 7)], Duration::from_secs(at), none);
            if !picks.is_empty() {
                offers.push(at);
            }
            at += 30;
        }
        assert_eq!(offers[0], HOUR, "not before it was seen quiet for an hour");
        let picks = t.observe(
            &[unit(450, 7_300_000, 7)],
            Duration::from_secs(2 * HOUR + 30),
            none,
        );
        assert_eq!(picks[0].mb, 450);
        assert!(picks[0].quiet_min >= 60);
    }

    #[test]
    fn work_a_connection_a_small_size_or_not_knowing_all_stop_the_offer() {
        let quiet_for = |make: &dyn Fn(&mut Tracker, u64) -> Vec<Picked>| {
            let mut t = Tracker::default();
            let mut last = Vec::new();
            for step in 0..=(HOUR / 30 + 2) {
                last = make(&mut t, step * 30);
            }
            last
        };
        // Baseline: it is offered.
        let base = |t: &mut Tracker, at| {
            t.observe(&[unit(450, at * 1_000, 7)], Duration::from_secs(at), || {
                Some(HashSet::new())
            })
        };
        assert_eq!(quiet_for(&base).len(), 1);
        // Working: 10 % of a core.
        let busy = |t: &mut Tracker, at| {
            t.observe(
                &[unit(450, at * 100_000, 7)],
                Duration::from_secs(at),
                || Some(HashSet::new()),
            )
        };
        assert!(quiet_for(&busy).is_empty());
        // Someone is connected to it.
        let used = |t: &mut Tracker, at| {
            t.observe(&[unit(450, at * 1_000, 7)], Duration::from_secs(at), || {
                Some(HashSet::from([7]))
            })
        };
        assert!(quiet_for(&used).is_empty());
        // Connections cannot be listed: nothing is offered.
        let unknown = |t: &mut Tracker, at| {
            t.observe(&[unit(450, at * 1_000, 7)], Duration::from_secs(at), || {
                None
            })
        };
        assert!(quiet_for(&unknown).is_empty());
        // Small.
        let small = |t: &mut Tracker, at| {
            t.observe(&[unit(100, at * 1_000, 7)], Duration::from_secs(at), || {
                Some(HashSet::new())
            })
        };
        assert!(quiet_for(&small).is_empty());
    }

    #[test]
    fn the_last_look_before_stopping_refuses_on_any_doubt() {
        let u = unit(450, 10_000_000, 7);
        let none = HashSet::new();
        let busy = HashSet::from([7]);
        let hour = Duration::from_secs(HOUR);
        assert!(still_quiet(&u, 9_000_000, hour, Some(&none)));
        assert!(!still_quiet(&u, 0, Duration::from_secs(60), Some(&none)));
        assert!(!still_quiet(&u, 9_000_000, hour, Some(&busy)));
        assert!(!still_quiet(&u, 9_000_000, hour, None));
    }

    /// Reads this computer's real user services (read-only). Run by hand:
    /// `cargo test -p agorpad --lib real_user_services -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the real session; read-only"]
    fn real_user_services_are_readable() {
        let reader = Reader::system().expect("inside a user systemd");
        for u in reader.units() {
            println!(
                "{} {} MB cpu {} s pids {}",
                u.name,
                u.mb,
                u.cpu_usec / 1_000_000,
                u.pids.len()
            );
        }
    }
}
