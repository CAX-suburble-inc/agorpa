//! Acting for real, end to end on a private bus, with a stand-in for GNOME Shell:
//! an idle app on the allow list gets a card, only a yes leads to a polite close
//! command, and nothing is closed when the answer is no or the process changed.
//! No window and no sound: the "apps" are `sleep` processes and the helper is this
//! test.

#![cfg(feature = "test-hooks")]

use agorpad::store::{Kind, Level, Outcome, Rule, Store, Target};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// On the allow list.
const LISTED: &str = "org.gnome.Nautilus.desktop";
/// Not on it.
const OTHER: &str = "org.example.Sleeper.desktop";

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

/// The arguments of each signal with this member that the monitor heard.
fn signals(heard: &Path, member: &str) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(heard).unwrap_or_default();
    let mut found: Vec<Vec<String>> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("signal ") || line.starts_with("method ") {
            inside = line.ends_with(&format!("member={member}"));
            if inside {
                found.push(Vec::new());
            }
        } else if inside {
            found.last_mut().unwrap().push(line.trim().to_owned());
        }
    }
    found
}

fn number(argument: &str) -> u64 {
    argument.split_whitespace().nth(1).unwrap().parse().unwrap()
}

struct Rig {
    work: PathBuf,
    data: PathBuf,
    heard: PathBuf,
    shell: zbus::Connection,
    // Kept so that they are stopped when the rig is dropped.
    _agorpad: Started,
    _monitor: Started,
    _bus: Started,
}

impl Rig {
    async fn start(name: &str) -> Rig {
        Rig::start_with(name, |_| {}).await
    }

    /// `seed` may put things in the private database before the service starts.
    async fn start_with(name: &str, seed: impl FnOnce(&mut Store)) -> Rig {
        let work =
            std::env::temp_dir().join(format!("agorpa-act-e2e-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let (data, bin) = (work.join("data"), work.join("bin"));
        std::fs::create_dir_all(&bin).unwrap();
        // A stand-in that hears nothing playing: the real sound server is not asked.
        let pactl = bin.join("pactl");
        std::fs::write(&pactl, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&pactl, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Acting is off until turned on, so turn it on in this private database.
        {
            let now = agorpad::engine::now();
            let (mut store, _) = Store::open(&data.join("agorpa"), now).unwrap();
            store.set_setting("act", "on").unwrap();
            seed(&mut store);
        }

        let config: PathBuf =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/chrome/bus.conf");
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
        let bus = Started(bus);

        let heard = work.join("signals");
        let monitor = Started(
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
        let agorpad = Started(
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
        let rig = Rig {
            work,
            data,
            heard,
            shell,
            _agorpad: agorpad,
            _monitor: monitor,
            _bus: bus,
        };
        let end = Instant::now() + Duration::from_secs(30);
        while rig.call("HelperHello", &()).await.is_err() {
            assert!(Instant::now() < end, "agorpad never answered");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        rig
    }

    async fn call<B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType>(
        &self,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::Message> {
        self.shell
            .call_method(
                Some("org.cax.Agorpa1"),
                "/org/cax/Agorpa1",
                Some("org.cax.Agorpa1"),
                method,
                body,
            )
            .await
    }

    fn heard(&self, member: &str) -> Vec<Vec<String>> {
        signals(&self.heard, member)
    }

    fn activity(&self) -> Vec<(Outcome, u32)> {
        let now = agorpad::engine::now();
        match Store::open(&self.data.join("agorpa"), now) {
            Ok((store, _)) => store
                .activity()
                .unwrap_or_default()
                .iter()
                .map(|a| (a.outcome, a.mb_freed))
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

fn sleeper() -> Started {
    Started(Command::new("sleep").arg("60").spawn().unwrap())
}

#[tokio::test]
async fn only_a_yes_closes_and_only_a_listed_app_is_asked() {
    let rig = Rig::start("yes").await;
    let (listed, other) = (sleeper(), sleeper());
    let (pid, other_pid) = (listed.0.id(), other.0.id());
    rig.call(
        "ReportWindows",
        &(vec![(1u64, pid, LISTED), (2u64, other_pid, OTHER)],),
    )
    .await
    .unwrap();
    rig.call("ReportFocus", &(0u64, 0u32, "")).await.unwrap();

    // A card for the listed app, and only for it.
    let ask = wait_for("a card", || rig.heard("ShowAsk").into_iter().next());
    let card = number(&ask[0]) as u32;
    assert!(ask[1].contains("Close it?"), "{ask:?}");
    // Nothing is closed before the answer.
    std::thread::sleep(Duration::from_secs(3));
    assert!(rig.heard("CloseWindow").is_empty());
    assert_eq!(rig.heard("ShowAsk").len(), 1);

    // Yes: the helper is told to close that window, with that process.
    rig.call("CardAnswer", &(card, "close")).await.unwrap();
    let close = wait_for("the close", || rig.heard("CloseWindow").into_iter().next());
    assert_eq!((number(&close[0]), number(&close[1])), (1, pid as u64));
    // It was done politely: the only command is that one window.
    assert_eq!(rig.heard("CloseWindow").len(), 1);

    // The helper reports it closed and the window is gone.
    rig.call("CloseResult", &(1u64, "closed")).await.unwrap();
    rig.call("ReportWindows", &(vec![(2u64, other_pid, OTHER)],))
        .await
        .unwrap();
    let activity = wait_for("the activity", || {
        let found = rig.activity();
        (!found.is_empty()).then_some(found)
    });
    assert_eq!(activity[0].0, Outcome::Done);

    // The other app is not on the allow list: it was never asked about or closed.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(rig.heard("ShowAsk").len(), 1);
    assert_eq!(rig.heard("CloseWindow").len(), 1);
}

#[tokio::test]
async fn the_top_bar_switch_turns_acting_off_and_on() {
    let rig = Rig::start("switch").await;
    // Off from the menu, with no terminal: nothing is asked even about a listed idle app.
    rig.call("SetActing", &(false,)).await.unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let app = sleeper();
    let pid = app.0.id();
    rig.call("ReportWindows", &(vec![(1u64, pid, LISTED)],))
        .await
        .unwrap();
    rig.call("ReportFocus", &(0u64, 0u32, "")).await.unwrap();
    std::thread::sleep(Duration::from_secs(6));
    assert!(rig.heard("ShowAsk").is_empty());
    // The choice is kept in the settings.
    let (store, _) = Store::open(&rig.data.join("agorpa"), agorpad::engine::now()).unwrap();
    assert_eq!(store.setting("act").unwrap().as_deref(), Some("off"));
    drop(store);
    // On again: the same app now gets its card.
    rig.call("SetActing", &(true,)).await.unwrap();
    wait_for("a card", || rig.heard("ShowAsk").into_iter().next());
}

#[tokio::test]
async fn no_answer_and_not_now_close_nothing() {
    let rig = Rig::start("no").await;
    let app = sleeper();
    let pid = app.0.id();
    rig.call("ReportWindows", &(vec![(1u64, pid, LISTED)],))
        .await
        .unwrap();
    rig.call("ReportFocus", &(0u64, 0u32, "")).await.unwrap();
    let ask = wait_for("a card", || rig.heard("ShowAsk").into_iter().next());
    rig.call("CardAnswer", &(number(&ask[0]) as u32, "not-now"))
        .await
        .unwrap();
    // Not asked again, and nothing closed.
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(rig.heard("ShowAsk").len(), 1);
    assert!(rig.heard("CloseWindow").is_empty());
    assert!(rig.activity().is_empty());
}

#[tokio::test]
async fn a_process_that_changed_after_the_card_is_not_closed() {
    let rig = Rig::start("changed").await;
    let app = sleeper();
    let pid = app.0.id();
    rig.call("ReportWindows", &(vec![(1u64, pid, LISTED)],))
        .await
        .unwrap();
    rig.call("ReportFocus", &(0u64, 0u32, "")).await.unwrap();
    let ask = wait_for("a card", || rig.heard("ShowAsk").into_iter().next());
    // The process ends (politely) while the card is open; its ID could be reused.
    drop(app);
    rig.call("CardAnswer", &(number(&ask[0]) as u32, "close"))
        .await
        .unwrap();
    let activity = wait_for("the refusal", || {
        let found = rig.activity();
        (!found.is_empty()).then_some(found)
    });
    assert_eq!(activity, [(Outcome::Refused, 0)]);
    assert!(rig.heard("CloseWindow").is_empty());
}

/// Said yes twice before: a notice with Stop instead of a question.
fn used_to_yes(store: &mut Store) {
    let rule = Rule {
        target: Target {
            kind: Kind::App,
            key: LISTED.into(),
        },
        level: Level::Notify,
        yes_count: 2,
        stop_count: 0,
        updated: agorpad::engine::now(),
        last_stop: None,
    };
    store.set_rule(&rule).unwrap();
}

#[tokio::test]
async fn stop_on_a_notice_closes_nothing_and_a_notice_that_ran_out_does() {
    // Stop: nothing is ever sent to close, and the Stop is written down.
    let rig = Rig::start_with("stop", used_to_yes).await;
    let app = sleeper();
    let pid = app.0.id();
    rig.call("ReportWindows", &(vec![(1u64, pid, LISTED)],))
        .await
        .unwrap();
    rig.call("ReportFocus", &(0u64, 0u32, "")).await.unwrap();
    let notice = wait_for("a notice", || rig.heard("ShowNotice").into_iter().next());
    assert!(rig.heard("ShowAsk").is_empty());
    assert_eq!(number(&notice[2]), 15);
    rig.call("CardAnswer", &(number(&notice[0]) as u32, "stopped"))
        .await
        .unwrap();
    let activity = wait_for("the stop", || {
        let found = rig.activity();
        (!found.is_empty()).then_some(found)
    });
    assert_eq!(activity, [(Outcome::Undone, 0)]);
    std::thread::sleep(Duration::from_secs(3));
    assert!(rig.heard("CloseWindow").is_empty());
    drop(rig);

    // Ran out: the helper says so, and then (after the recheck) the close goes out.
    let rig = Rig::start_with("ran-out", used_to_yes).await;
    rig.call("ReportWindows", &(vec![(1u64, pid, LISTED)],))
        .await
        .unwrap();
    rig.call("ReportFocus", &(0u64, 0u32, "")).await.unwrap();
    let notice = wait_for("a notice", || rig.heard("ShowNotice").into_iter().next());
    rig.call("CardAnswer", &(number(&notice[0]) as u32, "expired"))
        .await
        .unwrap();
    let close = wait_for("the close", || rig.heard("CloseWindow").into_iter().next());
    assert_eq!((number(&close[0]), number(&close[1])), (1, pid as u64));
}

#[tokio::test]
async fn focus_rests_only_the_ticked_item_without_a_card_and_ends_when_the_task_closes() {
    let rig = Rig::start("focus").await;
    let (listed, task, third) = (sleeper(), sleeper(), sleeper());
    let (pid, task_pid, third_pid) = (listed.0.id(), task.0.id(), third.0.id());
    // Focus first, so the scan never gets to ask about the idle app on its own.
    rig.call(
        "ReportWindows",
        &(vec![(1u64, pid, LISTED), (2u64, task_pid, OTHER)],),
    )
    .await
    .unwrap();
    rig.call("ReportFocus", &(2u64, task_pid, OTHER))
        .await
        .unwrap();
    // The scan has not said yet that acting is on; the top-bar switch says it at once.
    rig.call("SetActing", &(true,)).await.unwrap();
    rig.call("StartFocus", &(OTHER, vec![("app", LISTED)], 0u32))
        .await
        .unwrap();

    // The ticked item rests on the user's own yes: a close with no ask card.
    let close = wait_for("the close", || rig.heard("CloseWindow").into_iter().next());
    assert_eq!((number(&close[0]), number(&close[1])), (1, pid as u64));
    assert!(rig.heard("ShowAsk").is_empty(), "focus must not ask");
    let focus: (bool, String, u32, u32, String) = rig
        .call("GetFocus", &())
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert!(focus.0, "{focus:?}");

    // The task's last window goes: focus ends and says what it did.
    rig.call("CloseResult", &(1u64, "closed")).await.unwrap();
    rig.call(
        "ReportWindows",
        &(vec![(3u64, third_pid, "org.example.Third.desktop")],),
    )
    .await
    .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    let ended = loop {
        let focus: (bool, String, u32, u32, String) = rig
            .call("GetFocus", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        if !focus.0 && !focus.4.is_empty() {
            break focus;
        }
        assert!(Instant::now() < end, "focus never ended: {focus:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert!(
        ended.4.contains("the app you were working in closed"),
        "{ended:?}"
    );
}
