use agorpa_core::memory::GroupMemory;
use agorpa_core::rules::{DEFAULT_NEVER_SITES, site_protected};
use agorpad::engine::{Engine, now};
use agorpad::platform::{Namer, Paths, Scanner};
use agorpad::pressure_report::pressure_report;
use agorpad::review::review;
use agorpad::service;
use agorpad::store::{Kind, Level, Rule, Store, Target, data_dir};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: agorpad [--watch [readings] | --top <count> | --names [--no-rules]
       | --service | --db-info | --name <key> \"<plain name>\"
       | --never [add <domain> | remove <domain>] | --act [on | off]
       | --review | --pressure-report | --trial-delete]
--names shows each process's key.";

fn main() -> ExitCode {
    agorpa_core::crash::install("agorpad", None);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let proc = Path::new("/proc");
    let result = match args[..] {
        [] | ["--version" | "-V"] => writeln!(io::stdout(), "agorpad {}", agorpa_core::VERSION),
        ["--watch"] => watch(proc, u64::MAX),
        ["--watch", n] if n.parse::<u64>().is_ok() => watch(proc, n.parse().unwrap_or(0)),
        ["--top", n] if n.parse::<usize>().is_ok() => top(proc, n.parse().unwrap_or(0)),
        ["--names"] => names(proc, true),
        ["--names", "--no-rules"] => names(proc, false),
        ["--service"] => return exit(service::run(engine(proc))),
        ["--db-info"] => return exit(db_info()),
        ["--name", key, name] => return exit(set_name(key, name)),
        ["--never"] => return exit(never_list()),
        ["--act"] => return exit(act(None)),
        ["--act", "on"] => return exit(act(Some(true))),
        ["--act", "off"] => return exit(act(Some(false))),
        ["--review"] => return exit(review_trial()),
        ["--pressure-report"] => return exit(report_pressure()),
        ["--trial-delete"] => return exit(trial_delete()),
        ["--never", "add", domain] => return exit(never(domain, true)),
        ["--never", "remove", domain] => return exit(never(domain, false)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // The reader went away, e.g. `agorpad --watch | head`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("agorpad: {e}");
            ExitCode::FAILURE
        }
    }
}

fn open_store() -> Result<Store, String> {
    let folder = data_dir().ok_or("no home folder, so no database")?;
    let (store, moved) = Store::open(&folder, now()).map_err(|e| e.to_string())?;
    if let Some(moved) = moved {
        eprintln!(
            "agorpad: the database was unreadable or newer; kept as {} and started fresh",
            moved.display()
        );
    }
    Ok(store)
}

/// A namer that knows the user's names. Without a database it still works.
fn namer_for(store: Option<&Store>) -> Namer {
    let mut namer = Namer::new(Paths::system());
    if let Some(Ok(names)) = store.map(Store::names) {
        namer.set_user_names(names);
    }
    namer
}

fn store_or_say_why() -> Option<Store> {
    open_store()
        .map_err(|why| eprintln!("agorpad: {why}; carrying on without it"))
        .ok()
}

fn exit(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("agorpad: {why}");
            ExitCode::FAILURE
        }
    }
}

fn db_info() -> Result<(), String> {
    let info = open_store()?.info().map_err(|e| e.to_string())?;
    println!("path: {}", info.path.display());
    println!("schema version: {}", info.schema_version);
    for (table, rows) in info.rows {
        println!("{table}: {rows}");
    }
    println!("size: {} bytes", info.bytes);
    Ok(())
}

fn set_name(key: &str, name: &str) -> Result<(), String> {
    open_store()?
        .set_name(key, name)
        .map_err(|e| e.to_string())?;
    println!("saved");
    Ok(())
}

/// The user's own entries on the never-sleep list: (domain, never).
fn own_sites(store: &Store) -> Result<Vec<(String, bool)>, String> {
    let rules = store.rules().map_err(|e| e.to_string())?;
    Ok(rules
        .into_iter()
        .filter(|r| r.target.kind == Kind::Site)
        .map(|r| (r.target.key, r.level == Level::Never))
        .collect())
}

fn never_list() -> Result<(), String> {
    let own = own_sites(&open_store()?)?;
    println!("Tabs on these sites, and under them, are never slept:");
    for site in DEFAULT_NEVER_SITES {
        if site_protected(site, &own) {
            println!("  {site}  (default)");
        }
    }
    for (site, never) in &own {
        if *never && !DEFAULT_NEVER_SITES.contains(&site.as_str()) {
            println!("  {site}  (yours)");
        }
    }
    for (site, _) in own.iter().filter(|(_, never)| !never) {
        println!("  except {site}  (you removed it)");
    }
    Ok(())
}

fn never(domain: &str, add: bool) -> Result<(), String> {
    let lower = domain.trim().to_ascii_lowercase();
    // Tabs are reported without "www.", and the database refuses it.
    let domain = lower.strip_prefix("www.").unwrap_or(&lower);
    let mut store = open_store()?;
    let target = Target {
        kind: Kind::Site,
        key: domain.to_owned(),
    };
    let rule = |level| Rule {
        target: target.clone(),
        level,
        yes_count: 0,
        stop_count: 0,
        updated: now(),
        last_stop: None,
    };
    let text = |e: agorpad::store::Error| e.to_string();
    if add {
        store.set_rule(&rule(Level::Never)).map_err(text)?;
        println!("added");
        return Ok(());
    }
    if !site_protected(domain, &own_sites(&store)?) {
        return Err("that domain is not on the list".into());
    }
    store.delete_rule(&target).map_err(text)?;
    // Still covered by a default: remember that this one is an exception.
    if site_protected(domain, &own_sites(&store)?) {
        store.set_rule(&rule(Level::Ask)).map_err(text)?;
    }
    println!("removed");
    Ok(())
}

/// Shows or sets whether AGORPA acts. Off until turned on; the service notices
/// within a scan.
fn act(set: Option<bool>) -> Result<(), String> {
    let mut store = open_store()?;
    if let Some(on) = set {
        let word = if on { "on" } else { "off" };
        store.set_setting("act", word).map_err(|e| e.to_string())?;
    }
    let on = store.setting("act").map_err(|e| e.to_string())?.as_deref() == Some("on");
    println!(
        "acting is {}",
        if on {
            "on: idle apps on the allow list are offered for closing, and nothing closes without a yes or a notice that ran out"
        } else {
            "off: nothing is closed or slept"
        }
    );
    Ok(())
}

fn review_trial() -> Result<(), String> {
    let mut store = open_store()?;
    review(
        &mut store,
        &Paths::system(),
        &mut io::stdin().lock(),
        &mut io::stdout(),
        now(),
    )
    .map_err(|e| e.to_string())
}

fn report_pressure() -> Result<(), String> {
    let store = open_store()?;
    pressure_report(&store, &Paths::system(), &mut io::stdout()).map_err(|e| e.to_string())
}

fn trial_delete() -> Result<(), String> {
    open_store()?.delete_trial().map_err(|e| e.to_string())?;
    println!("the trial records are deleted");
    Ok(())
}

fn mb(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn engine(proc: &Path) -> Engine {
    Engine::new(proc.to_path_buf(), Paths::system(), store_or_say_why())
}

fn watch(proc: &Path, readings: u64) -> io::Result<()> {
    let mut engine = engine(proc);
    let start = Instant::now();
    let mut due = Duration::ZERO;
    let mut out = io::stdout();
    for _ in 0..readings {
        // A fixed schedule, so the time each scan takes does not stretch it.
        thread::sleep(due.saturating_sub(start.elapsed()));
        let report = engine.cycle()?;
        let (snapshot, reading) = (report.snapshot, report.reading);
        due += engine.interval(reading.under_pressure, reading.time_until_full);
        writeln!(
            out,
            "used {:.1}% ({} MB) | available {} MB | swap {}/{} MB | psi {} | {} | full in {}",
            snapshot.used_percent(),
            mb(snapshot.used()),
            mb(snapshot.available),
            mb(snapshot.swap_used),
            mb(snapshot.swap_total),
            snapshot
                .psi_some_avg10
                .map_or("-".into(), |p| format!("{p:.2}")),
            if reading.under_pressure {
                "PRESSURE"
            } else {
                "ok"
            },
            reading
                .time_until_full
                .map_or("-".into(), |t| format!("{} s", t.as_secs())),
        )?;
        if let Some((read, all, took)) = report.detail {
            eprintln!(
                "detail: read {read} of {all} processes in {:.0} ms",
                took.as_secs_f64() * 1000.0
            );
        }
    }
    Ok(())
}

fn top(proc: &Path, count: usize) -> io::Result<()> {
    let mut scanner = Scanner::default();
    let t = Instant::now();
    let mut processes = scanner.scan(proc)?;
    let cheap = ms(t);
    let t = Instant::now();
    // A new scanner has nothing cached, so this reads every process.
    scanner.refresh_detail(proc, &mut processes, Duration::ZERO, &Default::default());
    eprintln!("cheap pass {cheap:.1} ms, detailed pass {:.1} ms", ms(t));

    processes.sort_by_key(|p| std::cmp::Reverse(p.detail.map(|d| d.pss)));
    let mut out = io::stdout();
    let mut namer = namer_for(store_or_say_why().as_ref());
    namer.update(&processes);
    writeln!(out, "RAM and swap in MB")?;
    writeln!(
        out,
        "{:>8}  {:<34} {:<15} {:>8} {:>8} {:>8} {:>9}",
        "PID", "NAME", "PROGRAM", "PSS", "UNIQUE", "SWAP", "SWAP-PSS"
    )?;
    for p in processes.iter().take(count) {
        let Some(d) = p.detail else { break };
        writeln!(
            out,
            "{:>8}  {:<34} {:<15} {:>8} {:>8} {:>8} {:>9}",
            p.id.pid,
            namer.get(p.id).map_or("?", |n| &n.name),
            p.name,
            mb(d.pss),
            mb(d.unique),
            mb(d.swap),
            mb(d.swap_pss),
        )?;
    }
    let all: GroupMemory = processes.iter().collect();
    writeln!(
        out,
        "all {} processes: PSS {} MB, swap-PSS {} MB; {} did not allow a reading",
        all.processes,
        mb(all.detail.pss),
        mb(all.detail.swap_pss),
        all.without_detail,
    )
}

/// Every process grouped by plain name, then what naming cost. Program names only.
fn names(proc: &Path, use_rules: bool) -> io::Result<()> {
    let processes = Scanner::default().scan(proc)?;
    let mut namer = namer_for(store_or_say_why().as_ref());
    namer.use_rules = use_rules;
    let before = resident_kb(proc);
    let t = Instant::now();
    let indexed = namer.load_index();
    let index_ms = ms(t);
    let after_index = resident_kb(proc);
    let t = Instant::now();
    namer.update(&processes);
    let all_ms = ms(t);

    // Parent-chain names are vague, so different programs stay on separate rows.
    let mut groups = BTreeMap::new();
    for p in &processes {
        let (Some(named), Some(program)) = (namer.get(p.id), namer.program(p.id)) else {
            continue;
        };
        let source = format!("{:?}", named.source);
        let (programs, keys) = groups
            .entry((named.name.clone(), source))
            .or_insert_with(|| (BTreeMap::new(), BTreeSet::new()));
        *programs.entry(program.to_string()).or_insert(0) += 1;
        keys.extend(namer.key(p.id));
    }
    let mut out = io::stdout();
    writeln!(out, "| plain name | source | procs | programs | keys |")?;
    writeln!(out, "|---|---|---|---|---|")?;
    let clean = |text: &str| text.replace('|', "/");
    for ((name, source), (programs, keys)) in &groups {
        let count: u32 = programs.values().sum();
        let list: Vec<String> = programs
            .iter()
            .map(|(program, n)| match n {
                1 => clean(program),
                _ => format!("{} x{n}", clean(program)),
            })
            .collect();
        writeln!(
            out,
            "| {} | {source} | {count} | {} | {} |",
            clean(name),
            list.join(", "),
            clean(&keys.iter().cloned().collect::<Vec<_>>().join(", "))
        )?;
    }

    // The slowest single new process, with nothing but the index remembered.
    let mut slowest = 0.0_f64;
    for p in &processes {
        namer.forget(p.id);
        let t = Instant::now();
        namer.update(&processes);
        slowest = slowest.max(ms(t));
    }
    eprintln!(
        "index: {indexed} programs in {index_ms:.0} ms, resident {before} -> {after_index} kB \
         (peak {} kB)\nnames: {} processes in {all_ms:.1} ms; slowest single new process {slowest:.1} ms; \
         resident now {} kB",
        status_kb(proc, "VmHWM:"),
        processes.len(),
        resident_kb(proc),
    );
    Ok(())
}

fn status_kb(proc: &Path, key: &str) -> u64 {
    std::fs::read_to_string(proc.join("self/status"))
        .ok()
        .and_then(|s| {
            let line = s.lines().find_map(|l| l.strip_prefix(key))?;
            line.split_whitespace().next()?.parse().ok()
        })
        .unwrap_or(0)
}

fn resident_kb(proc: &Path) -> u64 {
    status_kb(proc, "VmRSS:")
}
