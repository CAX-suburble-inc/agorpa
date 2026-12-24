//! Windows only, run on the CI runner (`cargo test --ignored`, see
//! .github/workflows/windows-acting.yml): the REAL `WindowsHelper` and `WinOs` against a
//! purpose-built stand-in program (`examples/standin.rs`). Each test proves one guard,
//! and that no process is ever killed by AGORPA: the stand-in is alive after every
//! refused or unanswered close (only the test itself ends it, at the very end).
#![cfg(windows)]

use agorpad::helper::{Helper, Said};
use agorpad::platform::{WinOs, start_time};
use agorpad::winhelper::{CLOSE_WAIT, Os, RECENT, WinInfo, WindowsHelper};
use std::cell::Cell;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A stand-in program and its window. The test ends it when dropped.
struct Standin {
    child: Child,
    hwnd: u64,
    pid: u32,
}

impl Standin {
    fn start(args: &[&str]) -> Standin {
        // The nearest folder above the test program that holds examples/: where that program
        // sits inside target/debug differs between Cargo versions.
        let path = std::env::current_exe()
            .unwrap()
            .ancestors()
            .map(|dir| dir.join("examples").join("standin.exe"))
            .find(|path| path.exists())
            .expect("build it first: cargo build -p agorpad --example standin");
        let mut child = Command::new(path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("stand-in did not start");
        // The first line must come within 30 s, or the test stops instead of hanging.
        let (tx, rx) = std::sync::mpsc::channel();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(out).read_line(&mut line);
            let _ = tx.send(line);
        });
        let line = rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| {
                let _ = child.kill();
                panic!("the stand-in printed nothing within 30 s")
            });
        let hwnd: u64 = line
            .strip_prefix("READY ")
            .unwrap_or_else(|| panic!("stand-in said {line:?}, not READY"))
            .trim()
            .parse()
            .unwrap();
        let pid = child.id();
        Standin { child, hwnd, pid }
    }

    fn alive(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Standin {
    fn drop(&mut self) {
        // Cleanup of the test's own throwaway child, after every assertion.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The real Windows calls, counting how many close requests were really posted.
struct Counting(Cell<u32>);

impl Os for Counting {
    fn windows(&self) -> Vec<WinInfo> {
        WinOs.windows()
    }
    fn foreground(&self) -> Option<u64> {
        WinOs.foreground()
    }
    fn post_close(&self, id: u64) {
        self.0.set(self.0.get() + 1);
        WinOs.post_close(id);
    }
    fn exists(&self, id: u64) -> bool {
        WinOs.exists(id)
    }
    fn disabled(&self, id: u64) -> bool {
        WinOs.disabled(id)
    }
    // The stand-in is not on the allow list and has no Obsidian version resource; every other
    // program (the real Obsidian) goes through the real checks.
    fn closable(&self, app: &str) -> bool {
        app == "standin.exe.desktop" || WinOs.closable(app)
    }
    fn identity_ok(&self, window: &WinInfo) -> bool {
        window.app == "standin.exe.desktop" || WinOs.identity_ok(window)
    }
}

fn start_of(pid: u32) -> Option<u64> {
    start_time(Path::new(""), pid)
}

struct Rig {
    os: Counting,
    helper: Helper,
    w: WindowsHelper,
    t0: Instant,
}

impl Rig {
    fn new() -> Rig {
        let t0 = Instant::now();
        Rig {
            os: Counting(Cell::new(0)),
            helper: Helper::default(),
            w: WindowsHelper::new(t0),
            t0,
        }
    }
    /// Lists the windows as the service does every few seconds; `at` is a pretend time
    /// after `t0` so the one-minute rule needs no waiting.
    fn tick(&mut self, at: Duration) {
        self.w
            .tick(&self.os, &mut self.helper, self.t0 + at, start_of);
    }
    fn close(&mut self, standin: &Standin, at: Duration) -> Vec<Said> {
        self.close_with(standin.hwnd, standin.pid, at, start_of)
    }
    fn close_with(
        &mut self,
        hwnd: u64,
        pid: u32,
        at: Duration,
        start: impl Fn(u32) -> Option<u64>,
    ) -> Vec<Said> {
        self.w
            .close(&self.os, &mut self.helper, hwnd, pid, self.t0 + at, start);
        self.helper.take_said()
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..60 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("gave up waiting for: {what}");
}

/// Puts another window in front of `behind`. Windows may give a new program the front, and
/// the front-window guard would then answer before the guard a test is about.
fn cover(behind: &Standin) -> Standin {
    let cover = Standin::start(&["close", "front"]);
    wait_until("another window to take the front", || {
        WinOs.foreground() != Some(behind.hwnd)
    });
    cover
}

const LONG_AGO: Duration = Duration::from_secs(300);

fn said(hwnd: u64, word: &str) -> Vec<Said> {
    vec![Said::Close(hwnd, word.into())]
}

#[test]
#[ignore = "needs the Windows runner and the stand-in built"]
fn a_quiet_window_is_closed_politely_after_every_guard_and_exits_by_itself() {
    let mut s = Standin::start(&["close"]);
    let _cover = cover(&s);
    let mut rig = Rig::new();
    rig.tick(Duration::ZERO);
    assert_ne!(
        rig.os.foreground(),
        Some(s.hwnd),
        "the stand-in must not start in front"
    );
    assert!(
        rig.os.windows().iter().any(|w| w.id == s.hwnd),
        "stand-in not listed"
    );
    // Recent: just listed, so protected for a minute.
    assert_eq!(
        rig.close(&s, Duration::from_secs(5)),
        said(s.hwnd, "refused-recent")
    );
    // Reused process number: the same pid with another start time.
    assert_eq!(
        rig.close_with(s.hwnd, s.pid, LONG_AGO, |_| Some(1)),
        said(s.hwnd, "refused-changed")
    );
    // A different pid than acting asked about.
    assert_eq!(
        rig.close_with(s.hwnd, s.pid + 4, LONG_AGO, start_of),
        said(s.hwnd, "refused-changed")
    );
    assert_eq!(
        rig.os.0.get(),
        0,
        "nothing may be posted by a refused close"
    );
    assert!(s.alive() && rig.os.exists(s.hwnd));
    // Everything in order: asked, and the program ends by itself (never killed).
    assert_eq!(rig.close(&s, LONG_AGO), said(s.hwnd, "asked"));
    assert!(LONG_AGO > RECENT);
    wait_until("window gone", || !rig.os.exists(s.hwnd));
    rig.tick(LONG_AGO + Duration::from_secs(2));
    assert_eq!(rig.helper.take_said(), said(s.hwnd, "closed"));
    wait_until("the stand-in to exit by itself", || !s.alive());
    assert!(
        s.child.try_wait().unwrap().unwrap().success(),
        "it did not exit cleanly"
    );
}

#[test]
#[ignore = "needs the Windows runner and the stand-in built"]
fn the_window_in_front_is_refused() {
    let mut s = Standin::start(&["close", "front"]);
    let mut rig = Rig::new();
    wait_until(
        "the stand-in to be in front (the runner must allow it)",
        || rig.os.foreground() == Some(s.hwnd),
    );
    rig.tick(Duration::ZERO);
    assert_eq!(rig.close(&s, LONG_AGO), said(s.hwnd, "refused-focused"));
    assert_eq!(rig.os.0.get(), 0);
    assert!(s.alive() && rig.os.exists(s.hwnd));
}

#[test]
#[ignore = "needs the Windows runner and the stand-in built"]
fn a_window_with_a_save_dialog_open_is_refused() {
    let mut s = Standin::start(&["save-open"]);
    let _cover = cover(&s);
    let mut rig = Rig::new();
    assert_ne!(rig.os.foreground(), Some(s.hwnd));
    rig.tick(Duration::ZERO);
    assert!(
        rig.os.windows().iter().any(|w| w.id == s.hwnd),
        "main window not listed"
    );
    assert!(
        rig.os.disabled(s.hwnd),
        "owner of a modal dialog must read as disabled"
    );
    assert_eq!(rig.close(&s, LONG_AGO), said(s.hwnd, "refused-focused"));
    assert_eq!(rig.os.0.get(), 0);
    assert!(s.alive() && rig.os.exists(s.hwnd));
}

#[test]
#[ignore = "needs the Windows runner and the stand-in built"]
fn a_program_that_answers_with_a_save_dialog_is_left_open_and_alive() {
    let mut s = Standin::start(&["save"]);
    let _cover = cover(&s);
    let mut rig = Rig::new();
    rig.tick(Duration::ZERO);
    assert_eq!(rig.close(&s, LONG_AGO), said(s.hwnd, "asked"));
    wait_until("the save dialog to appear", || rig.os.disabled(s.hwnd));
    rig.tick(LONG_AGO + CLOSE_WAIT + Duration::from_secs(1));
    assert_eq!(rig.helper.take_said(), said(s.hwnd, "still-open"));
    assert!(
        s.alive() && rig.os.exists(s.hwnd),
        "AGORPA must leave it alone"
    );
    // And now it is protected: asking again is refused, not posted again.
    assert_eq!(
        rig.close(&s, LONG_AGO + Duration::from_secs(30)),
        said(s.hwnd, "refused-focused")
    );
    assert_eq!(rig.os.0.get(), 1);
}

#[test]
#[ignore = "needs the Windows runner and the stand-in built"]
fn a_program_that_hides_in_the_tray_is_still_open_and_never_killed() {
    let mut s = Standin::start(&["tray"]);
    let _cover = cover(&s);
    let mut rig = Rig::new();
    rig.tick(Duration::ZERO);
    assert_eq!(rig.close(&s, LONG_AGO), said(s.hwnd, "asked"));
    wait_until("the window to hide", || {
        !rig.os.windows().iter().any(|w| w.id == s.hwnd)
    });
    rig.tick(LONG_AGO + CLOSE_WAIT + Duration::from_secs(1));
    // The window is gone from the list but still exists: not "closed".
    assert_eq!(rig.helper.take_said(), said(s.hwnd, "still-open"));
    assert!(s.alive() && rig.os.exists(s.hwnd));
}

#[test]
#[ignore = "needs the Windows runner and the stand-in built"]
fn a_hung_program_is_asked_once_and_left_alive() {
    let mut s = Standin::start(&["busy"]);
    let _cover = cover(&s);
    let mut rig = Rig::new();
    rig.tick(Duration::ZERO);
    assert_eq!(rig.close(&s, LONG_AGO), said(s.hwnd, "asked"));
    // Asked again while waiting: no second request.
    assert!(rig.close(&s, LONG_AGO + Duration::from_secs(2)).is_empty());
    assert_eq!(rig.os.0.get(), 1, "a hung program must not be asked twice");
    rig.tick(LONG_AGO + CLOSE_WAIT + Duration::from_secs(1));
    assert_eq!(rig.helper.take_said(), said(s.hwnd, "still-open"));
    assert!(
        s.alive() && rig.os.exists(s.hwnd),
        "AGORPA must never kill it"
    );
}

// ---------------------------------------------------------------------------------
// The real Obsidian. Run only by the `obsidian` job of windows-acting.yml, which sets
// AGORPA_OBSIDIAN_EXE, AGORPA_OBSIDIAN_VAULT (a throwaway vault holding note.md that is
// open in the workspace) and AGORPA_OBSIDIAN_PROFILE (a throwaway --user-data-dir).
// ---------------------------------------------------------------------------------

/// The test's own throwaway Obsidian. Ended with its child processes however the test
/// ends: one left running holds the workflow step open until its time limit.
struct Obsidian(Child);

impl Drop for Obsidian {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let pid = self.0.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &pid])
                .status();
            let _ = self.0.wait();
        }
    }
}

/// Types text into whatever has the keyboard focus, as key presses.
fn type_text(text: &str) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput,
    };
    for unit in text.encode_utf16() {
        for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0,
                        wScan: unit,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            // SAFETY: one well-formed INPUT, with its size.
            let sent = unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) };
            assert_eq!(sent, 1, "SendInput failed");
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn bring_to_front(hwnd: u64) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, VK_MENU, keybd_event};
    use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    // SAFETY: plain calls; the Alt press lets a background program take the front.
    unsafe {
        keybd_event(VK_MENU as u8, 0, 0, 0);
        SetForegroundWindow(hwnd as _);
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

#[test]
#[ignore = "needs the real Obsidian, see windows-acting.yml"]
fn the_real_obsidian_keeps_its_text_and_closes_only_through_the_guards() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let (exe, vault, profile) = (
        var("AGORPA_OBSIDIAN_EXE"),
        var("AGORPA_OBSIDIAN_VAULT"),
        var("AGORPA_OBSIDIAN_PROFILE"),
    );
    let note = Path::new(&vault).join("note.md");
    let on_disk = |marker: &str| std::fs::read_to_string(&note).is_ok_and(|t| t.contains(marker));
    let id = format!("{}", std::process::id());
    let a = format!("AGORPAKEEPA{id}");

    let child = Command::new(&exe)
        .arg(format!("--user-data-dir={profile}"))
        // Not inherited: a program that keeps the test's output pipe open would make the
        // workflow's `| Tee-Object` wait for it forever, even after the test has finished.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("Obsidian did not start");
    let mut obsidian = Obsidian(child);
    println!("STEP Obsidian started");
    let mut rig = Rig::new();
    let mut found = None;
    for _ in 0..300 {
        rig.tick(Duration::ZERO);
        found = rig
            .os
            .windows()
            .into_iter()
            .find(|w| w.app == "obsidian.exe.desktop");
        if found.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let Some(window) = found else {
        panic!("no Obsidian window appeared within a minute");
    };
    let (hwnd, pid) = (window.id, window.pid);
    println!("STEP Obsidian window found");
    // The editor needs a moment after the window shows.
    std::thread::sleep(Duration::from_secs(8));
    bring_to_front(hwnd);
    wait_until("Obsidian in front", || rig.os.foreground() == Some(hwnd));
    println!("STEP Obsidian in front, typing marker A");
    type_text(&a);
    let mut saved = false;
    for _ in 0..80 {
        if on_disk(&a) {
            saved = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !saved {
        panic!(
            "typed text never reached note.md: the test could not drive Obsidian's editor, so it proves nothing"
        );
    }
    // Guard 1: Obsidian is in front now.
    println!("STEP marker A saved, trying the guards");
    rig.tick(Duration::ZERO);
    assert_eq!(
        rig.close_with(hwnd, pid, LONG_AGO, start_of),
        said(hwnd, "refused-focused")
    );
    assert_eq!(
        rig.close_with(hwnd, pid, Duration::from_secs(1), start_of)
            .len(),
        1
    );
    assert_eq!(rig.os.0.get(), 0);
    // Guard 2: a reused process number.
    assert_eq!(
        rig.close_with(hwnd, pid, LONG_AGO, |_| Some(7)),
        said(hwnd, "refused-changed")
    );
    assert!(
        obsidian.0.try_wait().unwrap().is_none(),
        "Obsidian died during the refusals"
    );
    // Unsaved work at the moment of the close. Obsidian saves about 2 s after typing, so
    // the whole sequence (type, put another window in front, list, close) must take well
    // under that. The stand-in is started first so only the switch is left to do.
    // The test FAILS unless the marker was provably not on disk when the close was posted.
    let front = Standin::start(&["close", "front"]);
    println!("STEP stand-in for the unsaved-work check started");
    let in_front = |rig: &Rig, who: u64| {
        for _ in 0..150 {
            if rig.os.foreground() == Some(who) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    };
    let mut b = String::new();
    let mut result = Vec::new();
    for attempt in 1..=10 {
        b = format!("AGORPAKEEPB{attempt}x{id}");
        bring_to_front(hwnd);
        assert!(in_front(&rig, hwnd), "Obsidian did not come to the front");
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        type_text(&b);
        bring_to_front(front.hwnd);
        let switched = in_front(&rig, front.hwnd);
        rig.tick(Duration::ZERO);
        let pending = !on_disk(&b);
        let took = started.elapsed();
        println!("attempt {attempt}: switched {switched}, took {took:?}, pending {pending}");
        if switched && pending {
            result = rig.close_with(hwnd, pid, LONG_AGO, start_of);
            break;
        }
        // Too slow: the text was saved before the close. Wait for it, then try again.
        wait_until("the late marker to reach the disk", || on_disk(&b));
    }
    if result.is_empty() {
        panic!(
            "in 10 attempts the typed text was always already saved (or the switch failed) before the close could be posted, so the unsaved-work guard was not tested"
        );
    }
    assert_eq!(result, said(hwnd, "asked"), "{result:?}");
    let mut outcome = Vec::new();
    for second in 1..=14 {
        std::thread::sleep(Duration::from_secs(1));
        rig.tick(LONG_AGO + Duration::from_secs(second));
        outcome.extend(rig.helper.take_said());
        if outcome
            .iter()
            .any(|s| matches!(s, Said::Close(w, _) if *w == hwnd))
        {
            break;
        }
    }
    assert_eq!(
        outcome,
        said(hwnd, "closed"),
        "Obsidian did not close on a polite request"
    );
    wait_until("Obsidian to exit by itself", || {
        obsidian.0.try_wait().unwrap().is_some()
    });
    assert!(on_disk(&a), "text typed earlier is gone");
    assert!(on_disk(&b), "text typed just before the close was lost");
    drop(front);
}
