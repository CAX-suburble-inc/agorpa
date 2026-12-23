//! `agorpad --review`: what the trial would have done, one line per item per day,
//! for the user to mark right or wrong.

use crate::platform::{Paths, launcher_name};
use crate::store::{Action, Error, Kind, Mark, Recorded, Store};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

type Line<'a> = BTreeMap<(String, &'static str, &'a str), Vec<&'a Recorded>>;

fn lines<'a>(store: &Store, picks: &'a [Recorded]) -> Result<Line<'a>, Error> {
    let mut lines = Line::new();
    for r in picks {
        let action = match r.pick.action {
            Action::Sleep => "Would sleep",
            _ => "Would close",
        };
        lines
            .entry((
                store.local_day(r.pick.time)?,
                action,
                r.pick.target.key.as_str(),
            ))
            .or_default()
            .push(r);
    }
    Ok(lines)
}

fn describe(paths: &Paths, action: &str, records: &[&Recorded]) -> String {
    let first = &records[0].pick;
    let name = match first.target.kind {
        Kind::App => launcher_name(paths, &first.target.key),
        Kind::Site | Kind::Service => None,
    }
    .unwrap_or_else(|| first.target.key.clone());
    let ram = records.iter().map(|r| r.pick.ram_mb).max().unwrap_or(0);
    let mut line = format!(
        "{action}  {name:<24} idle {} min, memory {}% used, about {ram} MB",
        first.idle_min, first.used_percent
    );
    if records.len() > 1 {
        line += &format!("   ({} times)", records.len());
    }
    if let Some(tuck) = records.iter().filter_map(|r| r.pick.tuck_mb).max() {
        line += &format!("\n    Tuck away could have moved {tuck} MB out of RAM");
    }
    if let Some(minutes) = records.iter().filter_map(|r| r.returned_min).min() {
        line += &format!("\n    you went back after {minutes} min");
    }
    line
}

pub fn review(
    store: &mut Store,
    paths: &Paths,
    input: &mut impl BufRead,
    out: &mut impl Write,
    now: i64,
) -> Result<(), Error> {
    let picks = store.picks()?;
    let unmarked: Vec<Recorded> = picks.iter().filter(|r| r.mark.is_none()).cloned().collect();
    let days = unmarked
        .iter()
        .map(|r| store.local_day(r.pick.time))
        .collect::<Result<BTreeSet<_>, _>>()?;
    match unmarked.first() {
        Some(oldest) => {
            let left = store.trial_days_left(oldest.pick.time, now)?;
            writeln!(
                out,
                "Unmarked days: {}. Days left before the oldest is deleted: {left}.",
                days.len()
            )?;
        }
        None => writeln!(out, "Nothing left to mark.")?,
    }
    let unmanaged = store.unmanaged(5)?;
    if !unmanaged.is_empty() {
        let list: Vec<String> = unmanaged
            .iter()
            .map(|(name, ram, swap)| format!("{name} {ram}+{swap}"))
            .collect();
        writeln!(
            out,
            "Biggest memory users AGORPA doesn't manage (MB in RAM + in swap): {}",
            list.join(", ")
        )?;
    }
    // Items left alone under pressure, by day: how many items, not how many checks.
    let mut by_day: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (day, reason, items, _) in store.skip_counts()? {
        by_day
            .entry(day)
            .or_default()
            .push(format!("{items} {reason}"));
    }
    for (day, reasons) in by_day.iter().rev() {
        writeln!(out, "{day} skipped: {}", reasons.join(", "))?;
    }
    if let Some(usage) = store.setting("trial_usage")? {
        writeln!(out, "AGORPA's own service used {usage}.")?;
    }

    let mut day = String::new();
    for ((date, action, _), records) in lines(store, &unmarked)? {
        if date != day {
            writeln!(out, "\n{date}")?;
            day = date;
        }
        writeln!(out, "{}", describe(paths, action, &records))?;
        let regretted = records.iter().any(|r| r.returned_min.is_some());
        let choices = if regretted {
            "[w]rong (Enter), [r]ight, [s]kip, [q]uit: "
        } else {
            "[r]ight, [w]rong, [s]kip (Enter), [q]uit: "
        };
        write!(out, "{choices}")?;
        out.flush()?;
        let mut answer = String::new();
        if input.read_line(&mut answer)? == 0 {
            writeln!(out)?;
            break;
        }
        let mark = match answer.trim() {
            "r" => Mark::Right,
            "w" => Mark::Wrong,
            "" if regretted => Mark::Wrong,
            "q" => break,
            _ => continue,
        };
        let rows: Vec<i64> = records.iter().map(|r| r.row).collect();
        store.mark(&rows, mark)?;
    }

    let marked: Vec<Recorded> = store
        .picks()?
        .into_iter()
        .filter(|r| r.mark.is_some())
        .collect();
    let all = lines(store, &marked)?;
    let right = all
        .values()
        .filter(|records| records[0].mark == Some(Mark::Right))
        .count();
    if !all.is_empty() {
        writeln!(
            out,
            "\nMarked {} lines, {right} right ({}%). The goal is 90% of at least 20.",
            all.len(),
            right * 100 / all.len()
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Pick, Target};

    const DAY: i64 = 24 * 3600;

    #[test]
    fn repeats_are_one_line_and_a_return_defaults_to_wrong() {
        let folder = std::env::temp_dir().join(format!("agorpa-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let now = 20 * DAY;
        let mut store = Store::open(&folder, now).unwrap().0;
        let pick = |time, action, kind, key: &str| Pick {
            time,
            action,
            target: Target {
                kind,
                key: key.into(),
            },
            idle_min: 32,
            used_percent: 87,
            psi: None,
            ram_mb: 80,
            swap_mb: 0,
            tuck_mb: None,
        };
        let close = pick(
            now - 2 * DAY,
            Action::Close,
            Kind::App,
            "org.example.A.desktop",
        );
        store.record_pick(&close).unwrap();
        store.record_pick(&close).unwrap();
        let sleep = pick(now - 100, Action::Sleep, Kind::Site, "example.com");
        let row = store.record_pick(&sleep).unwrap();
        store.returned(row, "example.com", 4).unwrap();
        store.keep_unmanaged(now, "gnome-shell", 91, 86).unwrap();
        store.keep_unmanaged(now, "gnome-shell", 50, 10).unwrap();
        // Two checks of one tab count once; a second reason is a second line item.
        let rows = [
            (Kind::Site, "example.com", "idle too short", 40),
            (Kind::App, "org.example.A.desktop", "not closable", 0),
            (Kind::Site, "example.org", "idle too short", 10),
        ];
        store.keep_skips(now, now - 50, &rows).unwrap();
        store.keep_skips(now, now - 50, &rows[..1]).unwrap();

        let mut out = Vec::new();
        let paths = Paths {
            desktop: Vec::new(),
            ..Paths::system()
        };
        review(&mut store, &paths, &mut &b"r\n\n"[..], &mut out, now).unwrap();
        let out = String::from_utf8(out).unwrap();
        for expected in [
            "Unmarked days: 2. Days left before the oldest is deleted: 5.",
            "gnome-shell 91+86",
            "skipped: 2 idle too short, 1 not closable",
            if cfg!(windows) {
                "Org Example A"
            } else {
                "org.example.A.desktop"
            },
            "(2 times)",
            "Would sleep  example.com",
            "you went back after 4 min",
            "Marked 2 lines, 1 right (50%)",
        ] {
            assert!(out.contains(expected), "{expected}\n{out}");
        }
        let marks: Vec<_> = store.picks().unwrap().iter().map(|r| r.mark).collect();
        assert_eq!(
            marks,
            [Some(Mark::Right), Some(Mark::Right), Some(Mark::Wrong)]
        );
        store.delete_trial().unwrap();
        assert!(store.picks().unwrap().is_empty() && store.unmanaged(5).unwrap().is_empty());
        assert!(store.skip_counts().unwrap().is_empty());
        drop(store);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
