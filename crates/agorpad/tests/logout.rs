//! Logout is a clean exit: when the session ends, the service stops the same orderly way as on
//! SIGTERM and exits 0, so systemd (`Restart=on-failure`) does not restart it into a dying
//! session. The bus here is a private throwaway `dbus-daemon`; nothing of the user's is touched.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Rig {
    work: PathBuf,
    bus: Child,
    agorpad: Child,
    log: std::sync::mpsc::Receiver<String>,
}

impl Rig {
    fn start(name: &str) -> Rig {
        let work =
            std::env::temp_dir().join(format!("agorpa-logout-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).unwrap();
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/chrome/bus.conf");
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
        let mut agorpad = Command::new(env!("CARGO_BIN_EXE_agorpad"))
            .arg("--service")
            .env("DBUS_SESSION_BUS_ADDRESS", address.trim())
            .env("XDG_DATA_HOME", work.join("data"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, log) = std::sync::mpsc::channel();
        let stderr = agorpad.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        let mut rig = Rig {
            work,
            bus,
            agorpad,
            log,
        };
        rig.wait_for_line("agorpad: ready");
        rig
    }

    fn wait_for_line(&mut self, wanted: &str) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(30);
        let mut seen = Vec::new();
        while Instant::now() < end {
            if let Ok(line) = self.log.recv_timeout(Duration::from_millis(200)) {
                let hit = line.contains(wanted);
                seen.push(line);
                if hit {
                    return seen;
                }
            }
        }
        panic!("never saw {wanted:?}; saw {seen:?}");
    }

    /// The exit status, waiting at most `within`. Panics (and kills) if it does not exit.
    fn exit_within(&mut self, within: Duration) -> i32 {
        let end = Instant::now() + within;
        while Instant::now() < end {
            if let Some(status) = self.agorpad.try_wait().unwrap() {
                return status.code().unwrap_or(-1);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.agorpad.kill();
        panic!("agorpad did not exit within {within:?}");
    }

    fn rest(&self) -> Vec<String> {
        self.log.try_iter().collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.agorpad.kill();
        let _ = self.agorpad.wait();
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

#[test]
fn losing_the_session_bus_is_a_clean_exit() {
    let mut rig = Rig::start("bus");
    rig.bus.kill().unwrap(); // the private bus, as at logout
    let began = Instant::now();
    let code = rig.exit_within(Duration::from_secs(10));
    let log = rig.rest().join("\n");
    assert_eq!(code, 0, "exit status after the bus was lost; log:\n{log}");
    assert!(
        log.contains("agorpad: stopping"),
        "no orderly stop; log:\n{log}"
    );
    assert!(!log.contains("D-Bus"), "error noise at logout; log:\n{log}");
    println!("exited 0 {:?} after the bus went", began.elapsed());
}

#[test]
fn sigterm_is_a_clean_exit() {
    let mut rig = Rig::start("term");
    let id = rig.agorpad.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &id])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(rig.exit_within(Duration::from_secs(10)), 0);
    assert!(rig.rest().join("\n").contains("agorpad: stopping"));
}
