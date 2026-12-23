//! What the window says, kept apart from how it is drawn so it can be tested.

/// "640 MB", or "1.2 GB" from 1000 MB up.
pub fn mb_text(mb: u64) -> String {
    if mb >= 1000 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

/// What a Rest button's row says about the thing it would rest.
pub fn idle_note(kind: &str, idle_min: u32) -> String {
    let what = if kind == "site" { "Tab" } else { "Idle" };
    if idle_min >= 60 {
        format!("{what} {} h {} min", idle_min / 60, idle_min % 60)
    } else {
        format!("{what} {idle_min} min")
    }
}

/// "2 more to rest · 45 min left" for the focus card.
pub fn focus_status(queued: u32, minutes_left: u32) -> String {
    let rest = match queued {
        0 => "Nothing more to rest".to_owned(),
        n => format!("{n} more to rest"),
    };
    match minutes_left {
        0 => rest,
        m if m >= 60 => format!("{rest} · {} h {} min left", m / 60, m % 60),
        m => format!("{rest} · {m} min left"),
    }
}

/// "Will rest 3 things and free about 700 MB." for the preview, from the ticked items' MB.
pub fn focus_preview(ticked: &[u32]) -> String {
    match ticked.len() {
        0 => "Nothing ticked: focus will only keep AGORPA quiet.".to_owned(),
        1 => format!(
            "Will rest 1 thing and free about {}.",
            mb_text(u64::from(ticked[0]))
        ),
        n => format!(
            "Will rest {n} things and free about {}.",
            mb_text(ticked.iter().map(|&m| u64::from(m)).sum())
        ),
    }
}

/// How full memory is, as 0.0 to 1.0.
pub fn fraction(total_mb: u64, available_mb: u64) -> f32 {
    if total_mb == 0 {
        return 0.0;
    }
    (total_mb.saturating_sub(available_mb) as f64 / total_mb as f64) as f32
}

/// The line at the top of the Dashboard.
pub fn banner(off: bool, level: &str, acting: bool) -> String {
    if off {
        return "AGORPA is off. It starts again at your next login, or from the system's service list.".into();
    }
    match (level, acting) {
        ("critical", _) => "Memory is almost full and swap is busy.".into(),
        ("full", _) => "Memory is almost full.".into(),
        (_, false) => "AGORPA is watching. Acting is off, so it will not close anything.".into(),
        _ => "Plenty of room. AGORPA is watching.".into(),
    }
}

pub fn helper_note(connected: bool) -> &'static str {
    if connected {
        ""
    } else {
        "Can't see which window is in front, so AGORPA won't close anything. Add the GNOME helper."
    }
}

pub fn chrome_note(connected: bool) -> &'static str {
    if connected {
        ""
    } else {
        "Tabs are left alone. Add the Chrome helper."
    }
}

/// One line of the log, in plain words.
pub fn activity_text(action: &str, outcome: &str, name: &str, mb: u32) -> String {
    let (done, undone, refused) = match action {
        "stop" => (
            format!("Stopped {name}"),
            format!("Stopped: {name} keeps running"),
            format!("{name} didn't stop. Left it running."),
        ),
        "sleep" => (
            format!("Slept a tab on {name}"),
            format!("Stopped: a tab on {name} stays awake"),
            format!("A tab on {name} didn't go to sleep. Left it alone."),
        ),
        _ => (
            format!("Closed {name}"),
            format!("Stopped: {name} stays open"),
            format!("{name} didn't close (it may have unsaved work). Left it open."),
        ),
    };
    match outcome {
        "done" if mb > 0 => format!("{done} · freed {}", mb_text(u64::from(mb))),
        "done" => done,
        "undone" => undone,
        _ => refused,
    }
}

/// The new value one step up or down, or None at the end of its range. Each setting
/// has its own step; the service checks the range again.
pub fn step(name: &str, current: u32, direction: i32) -> Option<u32> {
    let up = direction > 0;
    match name {
        "notice_seconds" => {
            let options = [10, 15, 30];
            let at = options.iter().position(|&o| o == current).unwrap_or(1);
            let to = if up { at + 1 } else { at.checked_sub(1)? };
            options.get(to).copied()
        }
        _ => {
            let (low, high, by) = match name {
                "idle_app_min" => (5, 240, 5),
                "idle_tab_min" => (10, 480, 10),
                "act_at_percent" => (60, 95, 5),
                _ => return None,
            };
            let next = if up {
                current.saturating_add(by)
            } else {
                current.checked_sub(by)?
            };
            (low..=high).contains(&next).then_some(next)
        }
    }
}

pub fn setting_text(name: &str, value: u32) -> String {
    match name {
        "notice_seconds" => format!("{value} s"),
        "act_at_percent" => format!("{value}%"),
        _ => format!("{value} min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(mb_text(80), "80 MB");
        assert_eq!(mb_text(2048), "2.0 GB");
        assert_eq!(fraction(4000, 1000), 0.75);
        assert_eq!(fraction(0, 0), 0.0);
        assert_eq!(fraction(100, 500), 0.0);
    }

    #[test]
    fn focus_words_read_plainly() {
        assert_eq!(focus_status(2, 45), "2 more to rest · 45 min left");
        assert_eq!(focus_status(0, 0), "Nothing more to rest");
        assert_eq!(focus_status(1, 135), "1 more to rest · 2 h 15 min left");
        assert!(focus_preview(&[]).starts_with("Nothing ticked"));
        assert!(focus_preview(&[300, 400]).starts_with("Will rest 2 things and free about "));
        assert!(focus_preview(&[300]).starts_with("Will rest 1 thing and"));
    }

    #[test]
    fn idle_notes_read_plainly() {
        assert_eq!(idle_note("app", 12), "Idle 12 min");
        assert_eq!(idle_note("site", 75), "Tab 1 h 15 min");
    }

    #[test]
    fn the_banner_says_what_is_happening_without_alarm() {
        assert!(banner(true, "calm", true).starts_with("AGORPA is off"));
        assert!(banner(false, "calm", true).starts_with("Plenty of room"));
        assert!(banner(false, "calm", false).contains("Acting is off"));
        assert!(banner(false, "full", true).contains("almost full"));
        for text in [
            banner(true, "calm", true),
            banner(false, "critical", true),
            activity_text("close", "refused", "Notes", 0),
        ] {
            for banned in ["kill", "terminate", "boost", "optimize", "junk"] {
                assert!(!text.to_lowercase().contains(banned), "{text}");
            }
        }
    }

    #[test]
    fn the_log_has_no_undo_and_says_what_happened() {
        assert_eq!(
            activity_text("close", "done", "Calculator", 80),
            "Closed Calculator · freed 80 MB"
        );
        assert_eq!(
            activity_text("sleep", "done", "example.com", 0),
            "Slept a tab on example.com"
        );
        assert_eq!(
            activity_text("stop", "done", "n8n", 450),
            "Stopped n8n · freed 450 MB"
        );
        assert!(activity_text("stop", "refused", "n8n", 0).ends_with("Left it running."));
        assert!(activity_text("close", "refused", "Notes", 0).contains("unsaved work"));
        assert!(activity_text("close", "undone", "Notes", 0).starts_with("Stopped"));
    }

    #[test]
    fn settings_step_inside_their_range() {
        assert_eq!(step("idle_app_min", 15, 1), Some(20));
        assert_eq!(step("idle_app_min", 5, -1), None);
        assert_eq!(step("idle_tab_min", 480, 1), None);
        assert_eq!(step("act_at_percent", 85, 1), Some(90));
        assert_eq!(step("act_at_percent", 95, 1), None);
        assert_eq!(step("notice_seconds", 15, 1), Some(30));
        assert_eq!(step("notice_seconds", 30, 1), None);
        assert_eq!(step("notice_seconds", 10, -1), None);
        assert_eq!(step("nonsense", 1, 1), None);
        assert_eq!(setting_text("act_at_percent", 85), "85%");
    }
}
