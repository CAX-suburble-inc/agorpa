//! Rules about the desktop helper that need no operating system.

/// How full memory is, for the top-bar icon.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Level {
    #[default]
    Calm,
    Full,
    Critical,
}

/// "Full" starts here and ends lower, so the icon does not flicker.
const FULL_AT: f64 = 80.0;
const FULL_BELOW: f64 = 77.0;

impl Level {
    pub fn next(self, used_percent: f64, under_pressure: bool) -> Level {
        if under_pressure {
            Level::Critical
        } else if used_percent >= FULL_AT || (self != Level::Calm && used_percent >= FULL_BELOW) {
            Level::Full
        } else {
            Level::Calm
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Calm => "calm",
            Level::Full => "full",
            Level::Critical => "critical",
        }
    }
}

/// An app ID as GNOME gives it, or nothing: only a desktop file name is kept, so
/// no other text can ride along. AGORPA's own window counts as nothing, so it is never
/// listed, suggested or focused on.
pub fn desktop_id(sent: &str) -> &str {
    let plain = sent.len() <= 128
        && sent.ends_with(".desktop")
        && sent
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c));
    let own = matches!(sent, "org.cax.Agorpa.desktop" | "agorpa-window.exe.desktop");
    if plain && !own { sent } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_has_a_gap_so_the_icon_does_not_flicker() {
        let calm = Level::Calm;
        assert_eq!(calm.next(79.9, false), Level::Calm);
        assert_eq!(calm.next(80.0, false), Level::Full);
        assert_eq!(Level::Full.next(78.0, false), Level::Full);
        assert_eq!(Level::Full.next(76.9, false), Level::Calm);
        assert_eq!(calm.next(60.0, true), Level::Critical);
        assert_eq!(Level::Critical.next(78.0, false), Level::Full);
    }

    #[test]
    fn only_desktop_file_names_are_app_ids() {
        for id in [
            "org.gnome.gedit.desktop",
            "google-chrome.desktop",
            "firefox_firefox.desktop",
        ] {
            assert_eq!(desktop_id(id), id);
        }
        for text in [
            "",
            "org.cax.Agorpa.desktop",
            "agorpa-window.exe.desktop",
            "window:12",
            "Secret report - gedit",
            "/home/x/secret.desktop",
            "https://a.example/x.desktop",
            "notes.txt",
            &("a".repeat(130) + ".desktop"),
        ] {
            assert_eq!(desktop_id(text), "", "{text}");
        }
    }
}
