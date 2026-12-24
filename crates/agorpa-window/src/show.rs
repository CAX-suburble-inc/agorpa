//! Puts what the service said into the window.

use crate::bus::Fetched;
use crate::icons::Icons;
use crate::model::{
    activity_text, banner, chrome_note, focus_status, fraction, helper_note, idle_note, mb_text,
    setting_text,
};
use crate::{ActivityRow, AppWindow, CandidateRow, ChoiceRow, ProcessRow, RuleRow, StoppedRow};
use chrono::{Local, TimeZone};
use slint::{ModelRc, SharedString, VecModel};

thread_local! {
    /// Read once, when the window first has something to show.
    static ICONS: Icons = Icons::load();
}

/// The app's icon and whether there is one. Sites, services and unknown apps have none.
pub fn icon(kind: &str, id_or_name: &str) -> (slint::Image, bool) {
    if kind != "app" {
        return (slint::Image::default(), false);
    }
    match ICONS.with(|i| i.app(id_or_name)) {
        Some(image) => (image, true),
        None => (slint::Image::default(), false),
    }
}

fn list<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

/// "3:41 pm", or the day as well when it was not today.
fn when(time: i64) -> String {
    let Some(at) = Local.timestamp_opt(time, 0).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    if at.date_naive() == today {
        at.format("%-I:%M %P").to_string()
    } else {
        at.format("%a %-I:%M %P").to_string()
    }
}

/// `None` is a service that does not answer.
pub fn apply(ui: &AppWindow, fetched: Option<Fetched>) {
    let Some(f) = fetched else {
        ui.set_off(true);
        ui.set_banner(banner(true, "", false).into());
        ui.set_helper_note("".into());
        ui.set_chrome_note("".into());
        ui.set_processes(list(Vec::new()));
        ui.set_candidates(list(Vec::new()));
        ui.set_could_free_text("".into());
        ui.set_stopped(list(Vec::new()));
        ui.set_focus_on(false);
        return;
    };
    ui.set_off(false);
    ui.set_banner(banner(false, &f.level, f.acting).into());
    ui.set_helper_note(helper_note(f.desktop_helper).into());
    ui.set_chrome_note(chrome_note(f.chrome_host).into());
    // The setup step stays done once the helper has connected, even if Chrome closes.
    if f.chrome_host {
        ui.set_chrome_done(true);
    }
    ui.set_used_fraction(fraction(f.total_mb, f.available_mb));
    ui.set_used_text(mb_text(f.total_mb.saturating_sub(f.available_mb)).into());
    ui.set_free_text(mb_text(f.available_mb).into());
    ui.set_version(f.version.as_str().into());
    ui.set_acting(f.acting);
    let could: u64 = f.candidates.iter().map(|c| u64::from(c.mb)).sum();
    ui.set_could_free_text(
        if could > 0 {
            mb_text(could)
        } else {
            String::new()
        }
        .into(),
    );
    ui.set_focus_apps(list(
        f.apps
            .iter()
            .map(|(key, name)| {
                let (icon, has_icon) = icon("app", key);
                ChoiceRow {
                    key: key.as_str().into(),
                    name: name.as_str().into(),
                    icon,
                    has_icon,
                }
            })
            .collect(),
    ));
    let (on, task, minutes_left, queued, summary) = &f.focus;
    ui.set_focus_on(*on);
    ui.set_focus_task_name(task.as_str().into());
    ui.set_focus_status(focus_status(*queued, *minutes_left).into());
    ui.set_focus_summary(summary.as_str().into());
    ui.set_stopped(list(
        f.stopped
            .iter()
            .map(|(unit, name)| StoppedRow {
                unit: unit.as_str().into(),
                name: name.as_str().into(),
            })
            .collect(),
    ));
    ui.set_candidates(list(
        f.candidates
            .iter()
            .map(|c| {
                let (icon, has_icon) = icon(&c.kind, &c.key);
                CandidateRow {
                    kind: c.kind.as_str().into(),
                    key: c.key.as_str().into(),
                    name: c.name.as_str().into(),
                    note: idle_note(&c.kind, c.idle_min).into(),
                    mb: mb_text(u64::from(c.mb)).into(),
                    mb_value: c.mb as i32,
                    icon,
                    has_icon,
                }
            })
            .collect(),
    ));

    let biggest = f
        .processes
        .iter()
        .map(|p| p.ram_mb)
        .max()
        .unwrap_or(1)
        .max(1);
    ui.set_processes(list(
        f.processes
            .iter()
            .map(|p| {
                let (icon, has_icon) = icon("app", &p.name);
                ProcessRow {
                    icon,
                    has_icon,
                    name: p.name.as_str().into(),
                    detail: match p.processes {
                        1 => SharedString::new(),
                        n => format!("{n} processes").into(),
                    },
                    mb: mb_text(p.ram_mb).into(),
                    fraction: p.ram_mb as f32 / biggest as f32,
                }
            })
            .collect(),
    ));

    ui.set_has_notify(f.rules.iter().any(|r| r.level == "notify"));
    ui.set_has_ask(f.rules.iter().any(|r| r.level == "ask"));
    let mut rules: Vec<_> = f.rules.iter().collect();
    rules.sort_by_key(|r| r.name.to_lowercase());
    ui.set_rules(list(
        rules
            .into_iter()
            .map(|r| {
                let (icon, has_icon) = icon(&r.kind, &r.key);
                RuleRow {
                    kind: r.kind.as_str().into(),
                    key: r.key.as_str().into(),
                    name: r.name.as_str().into(),
                    level: r.level.as_str().into(),
                    shipped: r.shipped,
                    icon,
                    has_icon,
                }
            })
            .collect(),
    ));
    ui.set_activity(list(
        f.events
            .iter()
            .map(|e| {
                let (icon, has_icon) = icon(&e.kind, &e.name);
                ActivityRow {
                    when: when(e.time).into(),
                    text: activity_text(&e.action, &e.outcome, &e.name, e.mb).into(),
                    kind: e.kind.as_str().into(),
                    icon,
                    has_icon,
                }
            })
            .collect(),
    ));
    let setting = |name: &str, fallback: u32| f.settings.get(name).copied().unwrap_or(fallback);
    ui.set_idle_app_text(setting_text("idle_app_min", setting("idle_app_min", 15)).into());
    ui.set_idle_tab_text(setting_text("idle_tab_min", setting("idle_tab_min", 60)).into());
    ui.set_notice_text(setting_text("notice_seconds", setting("notice_seconds", 15)).into());
    ui.set_act_at_text(setting_text("act_at_percent", setting("act_at_percent", 85)).into());
}
