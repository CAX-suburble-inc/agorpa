//! Store and page screenshots, drawn from the real window with made-up data (never the
//! user's own). Run by hand, with the icon folders pointed at nothing so no installed app's
//! logo gets in: `AGORPA_SHOTS=$PWD/docs/screenshots HOME=/nonexistent XDG_DATA_HOME=/nonexistent
//! XDG_DATA_DIRS=/nonexistent cargo test -p agorpa-window --test shots -- --ignored`, with
//! CARGO_HOME and RUSTUP_HOME set if they are under HOME. Silent: no window opens.

use agorpa_window::bus::{Candidate, Event, Fetched, Process, Rule};
use agorpa_window::{AppWindow, Palette, focus, show};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, PlatformError, Rgb8Pixel};
use std::rc::Rc;

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

const W: u32 = 1280;
const H: u32 = 720;

fn data() -> Fetched {
    let mut f = Fetched {
        version: env!("CARGO_PKG_VERSION").into(),
        total_mb: 3738,
        available_mb: 640,
        level: "full".into(),
        acting: true,
        desktop_helper: true,
        chrome_host: true,
        apps: vec![
            ("org.example.Terminal.desktop".into(), "Terminal".into()),
            ("org.example.Calculator.desktop".into(), "Calculator".into()),
        ],
        ..Fetched::default()
    };
    for (name, n, mb) in [
        ("Music Player", 4, 410),
        ("Text Editor", 6, 380),
        ("Photo Viewer", 3, 330),
        ("Files", 1, 180),
        ("Document Viewer", 2, 170),
    ] {
        f.processes.push(Process {
            name: name.into(),
            processes: n,
            ram_mb: mb,
            swap_mb: 0,
        });
    }
    for (kind, key, name, idle, mb) in [
        ("app", "org.example.Photos.desktop", "Photo Viewer", 62, 330),
        ("app", "org.example.Editor.desktop", "Text Editor", 47, 380),
        ("app", "org.example.Music.desktop", "Music Player", 33, 410),
        ("site", "news.example.com", "news.example.com", 95, 140),
        ("site", "video.example.com", "video.example.com", 71, 210),
    ] {
        f.candidates.push(Candidate {
            kind: kind.into(),
            key: key.into(),
            name: name.into(),
            idle_min: idle,
            mb,
        });
    }
    for (kind, key, name, level) in [
        ("app", "org.example.Music.desktop", "Music Player", "notify"),
        ("app", "org.example.Files.desktop", "Files", "ask"),
        ("app", "org.example.Photos.desktop", "Photo Viewer", "ask"),
        ("site", "news.example.com", "news.example.com", "ask"),
        ("app", "org.example.Editor.desktop", "Text Editor", "never"),
        ("site", "mail.example.com", "mail.example.com", "never"),
    ] {
        f.rules.push(Rule {
            kind: kind.into(),
            key: key.into(),
            name: name.into(),
            level: level.into(),
            shipped: false,
        });
    }
    f.events.push(Event {
        time: 1_800_000_000,
        action: "close".into(),
        kind: "app".into(),
        name: "Files".into(),
        mb: 180,
        outcome: "done".into(),
    });
    f.settings.insert("notice_seconds".into(), 15);
    f
}

#[test]
#[ignore = "writes screenshots; run by hand"]
fn store_screenshots() {
    let dir = std::env::var("AGORPA_SHOTS").expect("set AGORPA_SHOTS to an existing folder");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<Palette>().set_color_scheme(ColorScheme::Dark);
    show::apply(&ui, Some(data()));
    ui.show().unwrap();
    window.set_size(PhysicalSize::new(W, H));

    let shoot = |name: &str| {
        let mut px = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; (W * H) as usize];
        window.draw_if_needed(|r| {
            r.render(&mut px, W as usize);
        });
        let mut ppm = format!("P6\n{W} {H}\n255\n").into_bytes();
        ppm.extend(px.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(format!("{dir}/{name}.ppm"), ppm).unwrap();
    };

    ui.set_tab(0);
    shoot("1-dashboard");
    ui.set_room_note("Asking about 3 (about 1.0 GB), biggest first. Watch for the card.".into());
    shoot("2-make-room");
    ui.set_room_note("".into());
    ui.set_focus_step(1);
    focus::pick(
        &ui,
        "org.example.Terminal.desktop".into(),
        "Terminal".into(),
    );
    shoot("3-focus-preview");
    ui.set_tab(1);
    ui.set_focus_step(0);
    shoot("5-rules");
}
