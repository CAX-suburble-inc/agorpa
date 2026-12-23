//! Everything read from /proc and /sys/fs/cgroup. No command lines, titles or file names.

use agorpa_core::memory::{CgroupMemory, MemorySnapshot, Process, ProcessDetail, ProcessId};
use agorpa_core::pressure::Settings;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::path::Path;
use std::time::Duration;

// shortcut: fixed page size, right on x86_64; read AT_PAGESZ before building for ARM.
const PAGE_SIZE: u64 = 4096;

/// The value of a "Key:   123 kB" line, in bytes.
fn kb_field(text: &str, key: &str) -> Option<u64> {
    let rest = text
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
    rest.split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

pub fn parse_meminfo(text: &str) -> Option<MemorySnapshot> {
    let swap_total = kb_field(text, "SwapTotal")?;
    Some(MemorySnapshot {
        total: kb_field(text, "MemTotal")?,
        available: kb_field(text, "MemAvailable")?,
        swap_total,
        swap_used: swap_total.saturating_sub(kb_field(text, "SwapFree")?),
        psi_some_avg10: None,
    })
}

/// The "some avg10" figure from /proc/pressure/memory.
pub fn parse_psi(text: &str) -> Option<f32> {
    let some = text.lines().find_map(|line| line.strip_prefix("some "))?;
    some.split_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))?
        .parse()
        .ok()
}

/// `proc` is "/proc". Missing or unreadable PSI is not an error.
pub fn read_snapshot(proc: &Path) -> io::Result<MemorySnapshot> {
    let meminfo = fs::read_to_string(proc.join("meminfo"))?;
    let mut snapshot = parse_meminfo(&meminfo)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "meminfo not understood"))?;
    snapshot.psi_some_avg10 = fs::read_to_string(proc.join("pressure/memory"))
        .ok()
        .and_then(|text| parse_psi(&text));
    Ok(snapshot)
}

#[derive(Debug, PartialEq)]
pub struct Stat {
    pub name: String,
    pub state: char,
    pub ppid: u32,
    pub start_time: u64,
}

/// /proc/<pid>/stat. The name may itself hold spaces and parentheses.
pub fn parse_stat(text: &str) -> Option<Stat> {
    let (head, tail) = text.rsplit_once(')')?;
    let (_, name) = head.split_once('(')?;
    let mut fields = tail.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let ppid = fields.next()?.parse().ok()?;
    // Start time is field 22 of the file; the parent was field 4.
    let start_time = fields.nth(17)?.parse().ok()?;
    // A process chooses its own name, so keep control characters off the terminal.
    let name = name
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    Some(Stat {
        name,
        state,
        ppid,
        start_time,
    })
}

/// Resident bytes from /proc/<pid>/statm.
pub fn parse_statm(text: &str) -> Option<u64> {
    let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
    pages.checked_mul(PAGE_SIZE)
}

pub fn parse_smaps_rollup(text: &str) -> Option<ProcessDetail> {
    Some(ProcessDetail {
        pss: kb_field(text, "Pss")?,
        unique: kb_field(text, "Private_Clean")? + kb_field(text, "Private_Dirty")?,
        swap: kb_field(text, "Swap")?,
        swap_pss: kb_field(text, "SwapPss")?,
    })
}

/// (anon, file) bytes from a cgroup's memory.stat.
pub fn parse_memory_stat(text: &str) -> Option<(u64, u64)> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))?
            .parse()
            .ok()
    };
    Some((field("anon")?, field("file")?))
}

/// `scope` is the cgroup's directory under /sys/fs/cgroup.
pub fn read_cgroup(scope: &Path) -> Option<CgroupMemory> {
    let number = |name: &str| -> Option<u64> {
        fs::read_to_string(scope.join(name))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    let (anon, file) = parse_memory_stat(&fs::read_to_string(scope.join("memory.stat")).ok()?)?;
    Some(CgroupMemory {
        current: number("memory.current")?,
        anon,
        file,
        swap: number("memory.swap.current"),
    })
}

struct Cached {
    detail: Option<ProcessDetail>,
    rss: u64,
    at: Duration,
}

/// What does not change from one pass to the next.
struct Identity {
    start_time: u64,
    name: String,
}

/// Resident bytes, with one read: this runs for every process every 2 s, and
/// `read_to_string` would add three system calls each time.
fn read_rss(dir: &Path) -> Option<u64> {
    let mut buffer = [0; 128];
    let length = fs::File::open(dir.join("statm"))
        .ok()?
        .read(&mut buffer)
        .ok()?;
    parse_statm(std::str::from_utf8(&buffer[..length]).ok()?)
}

/// Lists this user's processes and remembers what it has already read about them.
#[derive(Default)]
pub struct Scanner {
    /// Keyed on PID and /proc inode, so a reused PID is a new entry. None: not this user's.
    seen: HashMap<(u32, u64), Option<Identity>>,
    cache: HashMap<ProcessId, Cached>,
}

/// Owner, start time and name of a process not seen before.
fn identify(entry: &fs::DirEntry, me: u32) -> io::Result<Option<Identity>> {
    if entry.metadata()?.uid() != me {
        return Ok(None);
    }
    let stat = read_stat(&entry.path())?;
    Ok(Some(Identity {
        start_time: stat.start_time,
        name: stat.name,
    }))
}

/// When a process started, to tell it from a later one with the same ID.
pub fn start_time(proc: &Path, pid: u32) -> Option<u64> {
    read_stat(&proc.join(pid.to_string()))
        .ok()
        .map(|s| s.start_time)
}

pub(super) fn read_stat(dir: &Path) -> io::Result<Stat> {
    parse_stat(&String::from_utf8_lossy(&fs::read(dir.join("stat"))?))
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

impl Scanner {
    /// Makes the next scan read owner, start time and name again. A process can change
    /// its owner or name without a new /proc entry, so call this now and then.
    pub fn forget_identities(&mut self) {
        self.seen.clear();
    }

    /// The cheap pass: statm, plus stat for processes not seen before. Detail comes
    /// from what was read earlier.
    pub fn scan(&mut self, proc: &Path) -> io::Result<Vec<Process>> {
        let me = fs::metadata(proc.join("self"))?.uid();
        let mut processes = Vec::new();
        let mut seen = HashMap::with_capacity(self.seen.len());
        for entry in fs::read_dir(proc)? {
            // A process can exit at any point, so every failure here just skips it.
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
                continue;
            };
            let key = (pid, entry.ino());
            let identity = match self.seen.remove(&key) {
                Some(known) => known,
                None => match identify(&entry, me) {
                    Ok(identity) => identity,
                    Err(_) => continue,
                },
            };
            if let Some(identity) = &identity {
                let dir = entry.path();
                let Some(rss) = read_rss(&dir) else {
                    continue;
                };
                // Zombies have no resident memory and are skipped (S5).
                let zombie = rss == 0
                    && read_stat(&dir).map_or(true, |stat| matches!(stat.state, 'Z' | 'X'));
                if !zombie {
                    let id = ProcessId {
                        pid,
                        start_time: identity.start_time,
                    };
                    processes.push(Process {
                        id,
                        name: identity.name.clone(),
                        rss,
                        detail: self.cache.get(&id).and_then(|c| c.detail),
                    });
                }
            }
            seen.insert(key, identity);
        }
        self.seen = seen;
        let alive: HashSet<_> = processes.iter().map(|p| p.id).collect();
        self.cache.retain(|id, _| alive.contains(id));
        Ok(processes)
    }

    /// The detailed pass: smaps_rollup for processes never read, changed or too old.
    /// Returns how many were read.
    pub fn refresh_detail(
        &mut self,
        proc: &Path,
        processes: &mut [Process],
        now: Duration,
        settings: &Settings,
    ) -> usize {
        let mut read = 0;
        for p in processes {
            let fresh = self
                .cache
                .get(&p.id)
                .is_some_and(|c| !settings.detail_is_stale(c.rss, p.rss, now.saturating_sub(c.at)));
            if fresh {
                continue;
            }
            read += 1;
            // Some processes refuse (permission); they stay without detail.
            p.detail = fs::read_to_string(proc.join(format!("{}/smaps_rollup", p.id.pid)))
                .ok()
                .and_then(|text| parse_smaps_rollup(&text));
            self.cache.insert(
                p.id,
                Cached {
                    detail: p.detail,
                    rss: p.rss,
                    at: now,
                },
            );
        }
        read
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = include_str!("../../samples/meminfo");
    const PSI: &str = include_str!("../../samples/pressure_memory");
    const STAT: &str = include_str!("../../samples/stat");
    const STATM: &str = include_str!("../../samples/statm");
    const ROLLUP: &str = include_str!("../../samples/smaps_rollup");
    const MEMORY_STAT: &str = include_str!("../../samples/cgroup/memory.stat");
    const MALFORMED: &str = include_str!("../../samples/malformed");

    /// A throwaway folder laid out like /proc.
    fn fake_proc(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("agorpa-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn meminfo_with_and_without_psi() {
        let with = fake_proc("psi", &[("meminfo", MEMINFO), ("pressure/memory", PSI)]);
        let snapshot = read_snapshot(&with).unwrap();
        assert_eq!(snapshot.total, 3_828_668 * 1024);
        assert_eq!(snapshot.available, 805_832 * 1024);
        assert_eq!(snapshot.swap_total, 6_094_296 * 1024);
        assert_eq!(snapshot.swap_used, (6_094_296 - 3_219_824) * 1024);
        assert_eq!(snapshot.psi_some_avg10, Some(5.65));

        let without = fake_proc("no-psi", &[("meminfo", MEMINFO)]);
        assert_eq!(read_snapshot(&without).unwrap().psi_some_avg10, None);
        fs::remove_dir_all(with).unwrap();
        fs::remove_dir_all(without).unwrap();
    }

    #[test]
    fn process_files() {
        let stat = parse_stat(STAT).unwrap();
        assert_eq!(stat.name, "odd ) name (x");
        assert_eq!((stat.state, stat.ppid, stat.start_time), ('S', 1, 987_654));
        assert_eq!(parse_statm(STATM), Some(456 * 4096));
        assert_eq!(
            parse_smaps_rollup(ROLLUP),
            Some(ProcessDetail {
                pss: 261 * 1024,
                unique: (32 + 104) * 1024,
                swap: 0,
                swap_pss: 0,
            })
        );
        let swapped = ROLLUP
            .replace("\nSwap:                  0", "\nSwap:                  8")
            .replace("\nSwapPss:               0", "\nSwapPss:               6");
        let detail = parse_smaps_rollup(&swapped).unwrap();
        assert_eq!((detail.swap, detail.swap_pss), (8 * 1024, 6 * 1024));
    }

    #[test]
    fn cgroup_files() {
        assert_eq!(
            parse_memory_stat(MEMORY_STAT),
            Some((86_614_016, 408_412_160))
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/cgroup");
        assert_eq!(
            read_cgroup(&dir),
            Some(CgroupMemory {
                current: 522_162_176,
                anon: 86_614_016,
                file: 408_412_160,
                swap: Some(247_787_520),
            })
        );
    }

    #[test]
    fn malformed_files_give_nothing_instead_of_crashing() {
        for text in [MALFORMED, "", ") (", "1 (a) S"] {
            assert!(parse_meminfo(text).is_none());
            assert!(parse_psi(text).is_none());
            assert!(parse_stat(text).is_none());
            assert!(parse_statm(text).is_none());
            assert!(parse_smaps_rollup(text).is_none());
            assert!(parse_memory_stat(text).is_none());
        }
        let bad = fake_proc("bad", &[("meminfo", MALFORMED)]);
        assert!(read_snapshot(&bad).is_err());
        fs::remove_dir_all(bad).unwrap();
    }

    #[test]
    fn scan_skips_zombies_and_rereads_only_changed_processes() {
        let zombie = STAT.replace(") S ", ") Z ");
        let no_memory = "0 0 0 0 0 0 0";
        let root = fake_proc(
            "scan",
            &[
                ("self/stat", STAT),
                ("10/stat", STAT),
                ("10/statm", STATM),
                ("10/smaps_rollup", ROLLUP),
                ("11/stat", &zombie),
                ("11/statm", no_memory),
                // No smaps_rollup: stands for a process that refuses.
                ("12/stat", STAT),
                ("12/statm", STATM),
            ],
        );
        let settings = Settings::default();
        let mut scanner = Scanner::default();
        let at = Duration::from_secs;

        let mut processes = scanner.scan(&root).unwrap();
        processes.sort_by_key(|p| p.id.pid);
        assert_eq!(
            processes.iter().map(|p| p.id.pid).collect::<Vec<_>>(),
            [10, 12]
        );
        assert_eq!(
            scanner.refresh_detail(&root, &mut processes, at(0), &settings),
            2
        );
        assert!(processes[0].detail.is_some() && processes[1].detail.is_none());

        // Unchanged: nothing is read again, and the next cheap pass keeps the figures.
        let mut processes = scanner.scan(&root).unwrap();
        assert_eq!(
            scanner.refresh_detail(&root, &mut processes, at(30), &settings),
            0
        );
        assert!(processes.iter().any(|p| p.detail.is_some()));

        // Process 10 grows by about 8 MB.
        fs::write(root.join("10/statm"), "5000 2500 0 0 0 0 0").unwrap();
        let mut processes = scanner.scan(&root).unwrap();
        assert_eq!(
            scanner.refresh_detail(&root, &mut processes, at(60), &settings),
            1
        );

        // A new name is picked up only when identities are read again.
        fs::write(
            root.join("10/stat"),
            STAT.replace("odd ) name (x", "renamed"),
        )
        .unwrap();
        let name = |scanner: &mut Scanner| {
            let processes = scanner.scan(&root).unwrap();
            processes.into_iter().find(|p| p.id.pid == 10).unwrap().name
        };
        assert_eq!(name(&mut scanner), "odd ) name (x");
        scanner.forget_identities();
        assert_eq!(name(&mut scanner), "renamed");

        // A known process that turns into a zombie drops out.
        fs::write(root.join("10/stat"), &zombie).unwrap();
        fs::write(root.join("10/statm"), no_memory).unwrap();
        assert!(scanner.scan(&root).unwrap().iter().all(|p| p.id.pid != 10));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "reads this machine's own cgroup; run by hand"]
    fn live_own_cgroup() {
        let own = fs::read_to_string("/proc/self/cgroup").unwrap();
        let path = own.trim().strip_prefix("0::/").unwrap();
        let memory = read_cgroup(&Path::new("/sys/fs/cgroup").join(path)).unwrap();
        println!("{memory:?}");
        assert!(memory.current > 0);
    }
}
