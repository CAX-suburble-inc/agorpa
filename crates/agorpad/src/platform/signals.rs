//! What the trial reads to tell whether something is idle. Read-only, no admin
//! rights, and no command lines, window titles or network addresses are kept.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub start: u64,
    /// The kernel's short name.
    pub name: String,
    pub ram: u64,
    pub swap: u64,
    /// CPU ticks used by it and by the children it has waited for.
    pub ticks: u64,
    /// Bytes read from and written to disk. Zero for another user's process.
    pub disk: u64,
}

/// An app with at least one window: its processes, and what Tuck away could move
/// out of RAM (only for an app with a cgroup of its own).
#[derive(Clone, Debug, Default)]
pub struct Members {
    pub pids: HashSet<u32>,
    pub anon: Option<u64>,
}

/// Everything read at one moment.
#[derive(Debug, Default)]
pub struct Look {
    pub procs: Vec<Proc>,
    pub apps: HashMap<String, Members>,
    /// Processes playing or recording sound. None if it could not be asked.
    pub audio: Option<HashSet<u32>>,
    /// Bytes per (process, socket). None when not asked.
    pub sockets: Option<HashMap<(u32, u32), u64>>,
}

fn field(status: &str, name: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix(name))?;
    line.strip_prefix(':')?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Every process of every user that holds memory.
pub fn processes(proc: &Path) -> Vec<Proc> {
    let ours = fs::metadata(proc.join("self")).map_or(u32::MAX, |m| m.uid());
    let Ok(entries) = fs::read_dir(proc) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let dir = entry.path();
            let status = fs::read_to_string(dir.join("status")).ok()?;
            // Kernel threads have no VmRSS.
            let ram = field(&status, "VmRSS")? * 1024;
            let stat = fs::read_to_string(dir.join("stat")).ok()?;
            let parsed = super::parse_stat(&stat)?;
            // Fields 14 to 17: utime, stime, cutime, cstime.
            let ticks = stat
                .rsplit_once(')')?
                .1
                .split_whitespace()
                .skip(11)
                .take(4)
                .filter_map(|n| n.parse::<u64>().ok())
                .sum();
            let disk = if entry.metadata().is_ok_and(|m| m.uid() == ours) {
                fs::read_to_string(dir.join("io")).map_or(0, |io| {
                    field(&io, "read_bytes").unwrap_or(0) + field(&io, "write_bytes").unwrap_or(0)
                })
            } else {
                0
            };
            Some(Proc {
                pid,
                ppid: parsed.ppid,
                start: parsed.start_time,
                name: parsed.name,
                ram,
                swap: field(&status, "VmSwap").unwrap_or(0) * 1024,
                ticks,
                disk,
            })
        })
        .collect()
}

/// The cgroup folder of a process, if it is an app's own scope.
fn app_scope(proc: &Path, pid: u32) -> Option<std::path::PathBuf> {
    let text = fs::read_to_string(proc.join(pid.to_string()).join("cgroup")).ok()?;
    let path = text.lines().find_map(|l| l.strip_prefix("0::/"))?;
    let (_, last) = path.rsplit_once('/')?;
    (last.starts_with("app-") && last.ends_with(".scope"))
        .then(|| Path::new("/sys/fs/cgroup").join(path))
}

/// Each app's processes: its window processes, everything they started, and
/// everything in their app scope. `windows` is (process, app).
pub fn members(
    proc: &Path,
    procs: &[Proc],
    windows: &[(u32, String)],
    scopes: bool,
) -> HashMap<String, Members> {
    let mut apps: HashMap<String, Members> = HashMap::new();
    for (pid, app) in windows {
        let members = apps.entry(app.clone()).or_default();
        members.pids.insert(*pid);
        let Some(scope) = app_scope(proc, *pid).filter(|_| scopes) else {
            continue;
        };
        if let Ok(list) = fs::read_to_string(scope.join("cgroup.procs")) {
            members
                .pids
                .extend(list.lines().filter_map(|l| l.parse::<u32>().ok()));
        }
        members.anon = fs::read_to_string(scope.join("memory.stat"))
            .ok()
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("anon ")?.parse().ok())
            })
            .or(members.anon);
    }
    for members in apps.values_mut() {
        loop {
            let more: Vec<u32> = procs
                .iter()
                .filter(|p| members.pids.contains(&p.ppid) && !members.pids.contains(&p.pid))
                .map(|p| p.pid)
                .collect();
            if more.is_empty() {
                break;
            }
            members.pids.extend(more);
        }
    }
    apps
}

/// The process IDs of streams that are not paused, from `pactl list`.
pub fn parse_streams(text: &str) -> HashSet<u32> {
    let mut playing = HashSet::new();
    let mut corked = false;
    for line in text.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("Corked:") {
            corked = value.trim() == "yes";
        } else if let Some(value) = line.strip_prefix("application.process.id = ")
            && !corked
        {
            playing.extend(value.trim_matches('"').parse::<u32>().ok());
        }
    }
    playing
}

/// Runs a command for at most two seconds; `timeout` asks it to stop, politely.
fn ask(program: &str, args: &[&str]) -> Option<String> {
    let done = Command::new("timeout")
        .arg("2")
        .arg(program)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    done.status
        .success()
        .then(|| String::from_utf8_lossy(&done.stdout).into_owned())
}

pub fn audio() -> Option<HashSet<u32>> {
    let mut playing = parse_streams(&ask("pactl", &["list", "sink-inputs"])?);
    playing.extend(parse_streams(&ask("pactl", &["list", "source-outputs"])?));
    Some(playing)
}

/// TCP bytes sent and received, from `ss -tinpHO`. Addresses are never kept.
pub fn parse_sockets(text: &str) -> HashMap<(u32, u32), u64> {
    text.lines()
        .filter_map(|line| {
            let (_, users) = line.split_once("users:((")?;
            let number = |mark| {
                let (_, rest) = users.split_once(mark)?;
                rest.split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse::<u32>()
                    .ok()
            };
            let bytes = line
                .split_whitespace()
                .filter_map(|word| {
                    word.strip_prefix("bytes_acked:")
                        .or_else(|| word.strip_prefix("bytes_received:"))?
                        .parse::<u64>()
                        .ok()
                })
                .sum();
            Some(((number("pid=")?, number("fd=")?), bytes))
        })
        .collect()
}

pub fn sockets() -> Option<HashMap<(u32, u32), u64>> {
    Some(parse_sockets(&ask("ss", &["-tinpHO"])?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_streams_do_not_count() {
        let text = "Sink Input #1\n\tCorked: yes\n\tapplication.process.id = \"11\"\n\
                    Sink Input #2\n\tCorked: no\n\tapplication.process.id = \"22\"\n";
        assert_eq!(parse_streams(text), HashSet::from([22]));
    }

    #[test]
    fn socket_bytes_are_added_per_process_and_socket() {
        let text = "ESTAB 0 0 10.0.0.1:5 10.0.0.2:443 users:((\"x\",pid=7,fd=3)) cubic bytes_sent:9 bytes_acked:10 bytes_received:5\n\
                    ESTAB 0 0 10.0.0.1:6 10.0.0.2:443\n";
        assert_eq!(parse_sockets(text), HashMap::from([((7, 3), 15)]));
    }

    #[test]
    fn this_process_and_its_children_are_one_app() {
        let proc = Path::new("/proc");
        let me = std::process::id();
        let mut child = Command::new("sleep").arg("5").spawn().unwrap();
        let procs = processes(proc);
        let apps = members(proc, &procs, &[(me, "a.desktop".into())], false);
        assert!(apps["a.desktop"].pids.contains(&child.id()));
        assert!(procs.iter().any(|p| p.pid == me && p.ram > 0));
        Command::new("kill")
            .arg(child.id().to_string())
            .status()
            .unwrap();
        child.wait().unwrap();
    }
}
