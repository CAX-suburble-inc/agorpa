//! The AGORPA window. It exits when closed, so day to day it costs nothing.

use agorpa_window::bus::{Client, Fetched};
use agorpa_window::{AppWindow, firstrun, focus, model, show};
use slint::ComponentHandle;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often the window asks while it is open.
const EVERY: Duration = Duration::from_secs(3);

/// The installed launcher's file name: GNOME shows its name and icon for a window with this ID.
const APP_ID: &str = "org.cax.Agorpa";

/// A request to the service, sent from the window's thread to the worker's.
enum Ask {
    Refresh,
    Rule(String, String, String),
    Rest(String, String),
    StartUnit(String),
    StartFocus(String, Vec<(String, String)>, u32),
    EndFocus,
    Start,
    ResetRules,
    ClearActivity,
    Change(String, i32),
}

fn main() -> Result<(), slint::PlatformError> {
    agorpa_core::crash::install("agorpa-window", None);
    if matches!(std::env::args().nth(1).as_deref(), Some("--version" | "-V")) {
        println!("agorpa-window {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let ui = AppWindow::new()?;
    // Needs the platform AppWindow::new() started, and must come before the window shows.
    slint::set_xdg_app_id(APP_ID)?;
    let (send, hear) = mpsc::channel::<Ask>();
    // What the last look said, so a setting can step from its current value.
    let last: Arc<Mutex<Option<Fetched>>> = Arc::default();

    let weak = ui.as_weak();
    let kept = last.clone();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            eprintln!("agorpa-window: could not start");
            return;
        };
        let mut client = runtime.block_on(Client::connect()).ok();
        loop {
            // Anything the user asked is sent first, then the screen is refreshed.
            let ask = hear.recv_timeout(EVERY);
            if client.is_none() {
                client = runtime.block_on(Client::connect()).ok();
            }
            if let (Ok(ask), Some(client)) = (ask, &client) {
                let done = runtime.block_on(async {
                    match ask {
                        Ask::Refresh => Ok(()),
                        Ask::Rule(kind, key, level) => client.set_rule(&kind, &key, &level).await,
                        Ask::Start => {
                            agorpa_window::firstrun::start_service().map_err(zbus::Error::Failure)
                        }
                        Ask::Rest(kind, key) => client.rest(&kind, &key).await,
                        Ask::StartUnit(unit) => client.start_unit(&unit).await,
                        Ask::StartFocus(task, items, minutes) => {
                            client.start_focus(&task, items, minutes).await
                        }
                        Ask::EndFocus => client.end_focus().await,
                        Ask::ResetRules => client.reset_rules().await,
                        Ask::ClearActivity => client.clear_activity().await,
                        Ask::Change(name, direction) => {
                            let current = kept
                                .lock()
                                .ok()
                                .and_then(|k| k.as_ref()?.settings.get(&name).copied());
                            match current.and_then(|c| model::step(&name, c, direction)) {
                                Some(value) => client.set_setting(&name, value).await,
                                None => Ok(()),
                            }
                        }
                    }
                });
                if let Err(e) = done {
                    eprintln!("agorpa-window: {e}");
                }
            }
            let fetched = match &client {
                Some(client) => runtime.block_on(client.fetch()),
                None => None,
            };
            if let Ok(mut k) = kept.lock() {
                k.clone_from(&fetched);
            }
            let weak = weak.clone();
            // The window is gone once this fails, and so is the need for this thread.
            if slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    show::apply(&ui, fetched);
                }
            })
            .is_err()
            {
                break;
            }
        }
    });

    ui.on_set_rule({
        let send = send.clone();
        move |kind, key, level| {
            let _ = send.send(Ask::Rule(kind.into(), key.into(), level.into()));
        }
    });
    ui.on_rest({
        let send = send.clone();
        move |kind, key| {
            let _ = send.send(Ask::Rest(kind.into(), key.into()));
        }
    });
    ui.on_start_unit({
        let send = send.clone();
        move |unit| {
            let _ = send.send(Ask::StartUnit(unit.into()));
        }
    });
    ui.on_focus_open({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_focus_step(1);
            }
        }
    });
    ui.on_focus_pick({
        let weak = ui.as_weak();
        move |key, name| {
            if let Some(ui) = weak.upgrade() {
                focus::pick(&ui, key, name);
            }
        }
    });
    ui.on_focus_toggle({
        let weak = ui.as_weak();
        move |i| {
            if let Some(ui) = weak.upgrade() {
                focus::toggle(&ui, i.max(0) as usize);
            }
        }
    });
    ui.on_focus_start({
        let weak = ui.as_weak();
        let send = send.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let minutes = ui.get_focus_minutes().max(0) as u32;
            let task = ui.get_focus_task_key().into();
            let _ = send.send(Ask::StartFocus(task, focus::ticked(&ui), minutes));
            ui.set_focus_step(0);
        }
    });
    ui.on_focus_cancel({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_focus_step(0);
            }
        }
    });
    ui.on_focus_end(tell_once(&send, || Ask::EndFocus));
    ui.on_make_room({
        let weak = ui.as_weak();
        move || {
            let weak = weak.clone();
            if let Some(ui) = weak.upgrade() {
                ui.set_room_note("Looking…".into());
            }
            // Waits for the next scan to answer, so not on the window's thread or the refresh loop.
            std::thread::spawn(move || {
                let said = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            Client::connect()
                                .await
                                .map_err(|e| e.to_string())?
                                .make_room()
                                .await
                                .map_err(|e| e.to_string())
                        })
                    })
                    .unwrap_or_else(|_| "AGORPA is not running.".into());
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_room_note(said.into());
                    }
                });
            });
        }
    });
    ui.on_start_service({
        let send = send.clone();
        move || {
            let _ = send.send(Ask::Start);
        }
    });
    ui.on_reset_rules(tell_once(&send, || Ask::ResetRules));
    ui.on_clear_activity(tell_once(&send, || Ask::ClearActivity));
    ui.on_change_setting({
        let send = send.clone();
        move |name, direction| {
            let _ = send.send(Ask::Change(name.into(), direction));
        }
    });
    first_run(&ui);
    let _ = send.send(Ask::Refresh);
    ui.run()
}

fn tell_once(send: &mpsc::Sender<Ask>, make: fn() -> Ask) -> impl Fn() + 'static {
    let send = send.clone();
    move || {
        let _ = send.send(make());
    }
}

/// Runs `work` off the window's thread, then shows its answer in the step's note.
/// `done` runs when the work succeeded, so the button can say so.
fn then_note(
    ui: &AppWindow,
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
    done: fn(&AppWindow),
) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = work();
        let ok = result.is_ok();
        let note = result.unwrap_or_else(|e| e);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_step_note(note.into());
                if ok {
                    done(&ui);
                }
            }
        });
    });
}

fn first_run(ui: &AppWindow) {
    let steps = firstrun::steps(cfg!(windows));
    let show_step = move |ui: &AppWindow, number: usize| {
        ui.set_step_kind(steps[number - 1] as i32);
        ui.set_first_run(number as i32);
    };
    ui.set_on_windows(cfg!(windows));
    ui.set_step_total(steps.len() as i32);
    if firstrun::needed() {
        show_step(ui, 1);
    }
    ui.on_first_skip({
        let weak = ui.as_weak();
        move || {
            firstrun::finish();
            if let Some(ui) = weak.upgrade() {
                ui.set_first_run(0);
            }
        }
    });
    ui.on_first_next({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let next = ui.get_first_run() as usize + 1;
            ui.set_step_note("".into());
            if next > steps.len() {
                // "AGORPA is watching" has to be true when Done is pressed.
                std::thread::spawn(|| {
                    let _ = firstrun::start_service();
                });
                firstrun::finish();
                ui.set_first_run(0);
                return;
            }
            show_step(&ui, next);
            if steps[next - 1] == firstrun::Step::Login {
                let weak = ui.as_weak();
                std::thread::spawn(move || {
                    let on = firstrun::login_enabled();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_login_on(on);
                        }
                    });
                });
            }
        }
    });
    ui.on_add_helper({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                then_note(&ui, firstrun::install_helper, |ui| ui.set_helper_done(true));
            }
        }
    });
    ui.on_add_chrome({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                // The service has to run to see the helper connect.
                then_note(
                    &ui,
                    || {
                        let _ = firstrun::start_service();
                        firstrun::open_chrome_step()
                    },
                    |_| {},
                );
            }
        }
    });
    ui.on_set_login({
        let weak = ui.as_weak();
        move |on| {
            let Some(ui) = weak.upgrade() else { return };
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let done = firstrun::set_login(on);
                let now = firstrun::login_enabled();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_login_on(now);
                        ui.set_step_note(done.err().unwrap_or_default().into());
                    }
                });
            });
        }
    });
}
