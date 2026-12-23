//! The trial's days are the user's, not UTC's.

use agorpad::store::{Action, Kind, Pick, Store, Target};
use std::process::{Command, Stdio};

/// The report for one record made at 20:00 UTC, as read in a time zone.
fn report(zone: &str) -> String {
    let data = std::env::temp_dir().join(format!("agorpa-days-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let now = agorpad::engine::now();
    let time = (now / 86_400 - 2) * 86_400 + 20 * 3600;
    let pick = Pick {
        time,
        action: Action::Sleep,
        target: Target {
            kind: Kind::Site,
            key: "example.com".into(),
        },
        idle_min: 61,
        used_percent: 90,
        psi: None,
        ram_mb: 100,
        swap_mb: 0,
        tuck_mb: None,
    };
    let (mut store, _) = Store::open(&data.join("agorpa"), now).unwrap();
    store.record_pick(&pick).unwrap();
    drop(store);
    let done = Command::new(env!("CARGO_BIN_EXE_agorpad"))
        .arg("--review")
        .env("XDG_DATA_HOME", &data)
        .env("TZ", zone)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    std::fs::remove_dir_all(&data).unwrap();
    String::from_utf8(done.stdout).unwrap()
}

/// The line that is a date on its own.
fn day(report: &str) -> &str {
    report
        .lines()
        .find(|l| l.len() == 10 && l.starts_with("20"))
        .unwrap()
}

#[test]
fn a_late_evening_in_utc_is_the_next_day_in_india() {
    let (utc, india) = (report("UTC0"), report("Asia/Kolkata"));
    assert!(day(&india) > day(&utc), "{india}{utc}");
    assert!(utc.contains("Unmarked days: 1."), "{utc}");
}
