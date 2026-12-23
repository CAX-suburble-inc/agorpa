//! Kills a process in the middle of saving, many times. The database must come
//! through whole every time.

use agorpad::store::{Action, Activity, Kind, Outcome, Store, Target};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

const WRITER: &str = "AGORPA_KILL_WRITER";
const TEST: &str = "killed_while_saving_leaves_the_database_whole";

#[test]
fn killed_while_saving_leaves_the_database_whole() {
    let now = 1_800_000_000;
    let activity = Activity {
        time: now,
        action: Action::Close,
        target: Target {
            kind: Kind::App,
            key: "org.example.KillTest".into(),
        },
        mb_freed: 1,
        outcome: Outcome::Done,
    };
    // This same test, started again below, is the process that gets killed.
    if let Some(folder) = env::var_os(WRITER) {
        let (mut store, _) = Store::open(folder.as_ref(), now).expect("open");
        loop {
            store.log(&activity).expect("save");
            println!("saved");
            io::stdout().flush().expect("flush");
        }
    }

    let folder = env::temp_dir().join(format!("agorpa-kill-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    let mut rows = 0;
    // A journal left behind means the kill landed inside a transaction.
    let journal = folder.join("agorpa.db-journal");
    let mut mid_write = 0;
    for round in 0..100 {
        let mut writer = Command::new(env::current_exe().expect("own path"))
            .args(["--exact", TEST, "--nocapture"])
            .env(WRITER, &folder)
            .stdout(Stdio::piped())
            .spawn()
            .expect("start writer");
        // Kept open until the writer is dead, so its printing never fails first.
        let mut lines = BufReader::new(writer.stdout.take().expect("piped")).lines();
        assert!(
            lines.any(|l| l.is_ok_and(|l| l.ends_with("saved"))),
            "round {round}: the writer saved nothing"
        );
        // A different moment each round, while it keeps saving.
        let wait = Duration::from_micros(100 + (round * 797) % 40_000);
        let began = Instant::now();
        while began.elapsed() < wait {
            thread::yield_now();
        }
        writer.kill().expect("kill");
        writer.wait().expect("reap");
        mid_write += usize::from(fs::metadata(&journal).is_ok_and(|m| m.len() > 0));

        let (store, moved) = Store::open(&folder, now).expect("reopen");
        assert_eq!(moved, None, "round {round}: database was damaged");
        let saved = store.activity().expect("read");
        assert!(saved.len() > rows, "round {round}: saved rows were lost");
        assert!(saved.iter().all(|a| *a == activity), "round {round}");
        rows = saved.len();
    }
    println!("{mid_write} of 100 kills left a journal; {rows} rows, all whole");
    assert!(mid_write > 0, "no kill landed inside a write");
    fs::remove_dir_all(&folder).expect("clean up");
}
