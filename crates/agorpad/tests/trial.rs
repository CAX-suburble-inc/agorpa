//! The watch-only trial, end to end on a private bus: memory is treated as full,
//! an idle app is recorded, and agorpad sends nothing that would act on it.
//! No window and no sound.

#![cfg(feature = "test-hooks")]

use agorpad::store::{Recorded, Store};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const APP: &str = "org.example.Sleeper.desktop";

/// Stopped politely, even when the test fails.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
    }
}

fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn picks(data: &Path) -> Vec<Recorded> {
    let now = agorpad::engine::now();
    match Store::open(&data.join("agorpa"), now) {
        Ok((store, _)) => store.picks().unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

#[tokio::test]
async fn under_pressure_it_records_and_sends_nothing() {
    let work = std::env::temp_dir().join(format!("agorpa-trial-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let (data, bin) = (work.join("data"), work.join("bin"));
    std::fs::create_dir_all(&bin).unwrap();
    // A stand-in that hears nothing playing: the real sound server is not asked.
    let pactl = bin.join("pactl");
    std::fs::write(&pactl, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&pactl, std::fs::Permissions::from_mode(0o700)).unwrap();

    let config: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/chrome/bus.conf");
    let mut bus = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--print-address", "--nofork"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(bus.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim().to_string();
    let _bus = Started(bus);

    let heard = work.join("signals");
    let _monitor = Started(
        Command::new("dbus-monitor")
            .args(["--address", &address, "type='signal'"])
            .stdout(std::fs::File::create(&heard).unwrap())
            .spawn()
            .unwrap(),
    );
    let shell = zbus::connection::Builder::address(address.as_str())
        .name("org.gnome.Shell")
        .build()
        .await
        .unwrap();

    let path = std::env::var("PATH").unwrap_or_default();
    let _agorpad = Started(
        Command::new(env!("CARGO_BIN_EXE_agorpad"))
            .arg("--service")
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env("XDG_DATA_HOME", &data)
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("AGORPA_TEST_SHELL_EXE", std::env::current_exe().unwrap())
            .env("AGORPA_TEST_TRIAL", "1")
            .env("AGORPA_TEST_INTERVAL", "1")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .spawn()
            .unwrap(),
    );
    let app = Started(Command::new("sleep").arg("60").spawn().unwrap());
    let pid = app.0.id();

    macro_rules! agorpad {
        ($method:literal, $body:expr) => {
            shell
                .call_method(
                    Some("org.cax.Agorpa1"),
                    "/org/cax/Agorpa1",
                    Some("org.cax.Agorpa1"),
                    $method,
                    &$body,
                )
                .await
        };
    }
    let end = Instant::now() + Duration::from_secs(30);
    while agorpad!("HelperHello", ()).is_err() {
        assert!(Instant::now() < end, "agorpad never answered");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    agorpad!("ReportWindows", (vec![(1u64, pid, APP)],)).unwrap();
    agorpad!("ReportFocus", (0u64, 0u32, "")).unwrap();

    let first = wait_for("a record", || picks(&data).into_iter().next());
    assert_eq!(first.pick.target.key, APP);
    agorpad!("ReportFocus", (1u64, pid, APP)).unwrap();
    wait_for("the return is noted", || picks(&data)[0].returned_min);

    let heard = std::fs::read_to_string(&heard).unwrap();
    assert!(
        heard.contains("member=LevelChanged"),
        "the monitor heard nothing"
    );
    for command in ["CloseWindow", "SleepTab", "ShowNotice", "ShowAsk"] {
        assert!(!heard.contains(command), "{command} was sent");
    }
    std::fs::remove_dir_all(&work).unwrap();
}
