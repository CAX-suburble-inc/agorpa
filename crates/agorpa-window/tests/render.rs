//! Draws the window with no screen: the software renderer into memory, at 100% and at
//! 200% scaling. Nothing opens on the desktop and nothing is heard.

use agorpa_window::bus::{Candidate, Event, Fetched, Process, Rule};
use agorpa_window::{AppWindow, show};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::rc::Rc;

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
}

fn sample() -> Fetched {
    let mut f = Fetched {
        version: "0.1.0".into(),
        total_mb: 3738,
        available_mb: 1020,
        level: "calm".into(),
        acting: true,
        desktop_helper: true,
        chrome_host: false,
        ..Fetched::default()
    };
    for (name, mb) in [
        ("Google Chrome", 1200),
        ("Claude Code", 640),
        ("Obsidian", 310),
    ] {
        f.processes.push(Process {
            name: name.into(),
            processes: 7,
            ram_mb: mb,
            swap_mb: 0,
        });
    }
    f.rules.push(Rule {
        kind: "site".into(),
        key: "mail.google.com".into(),
        name: "mail.google.com".into(),
        level: "never".into(),
        shipped: true,
    });
    f.events.push(Event {
        time: 1_800_000_000,
        action: "close".into(),
        kind: "app".into(),
        name: "Nautilus".into(),
        mb: 80,
        outcome: "done".into(),
    });
    f.candidates.push(Candidate {
        kind: "app".into(),
        key: "org.gnome.Nautilus".into(),
        name: "Files".into(),
        idle_min: 47,
        mb: 180,
    });
    f.settings.insert("notice_seconds".into(), 15);
    f
}

/// How many pixels differ from the corner one (the background).
fn drawn(pixels: &[Rgb565Pixel]) -> usize {
    pixels.iter().filter(|p| **p != pixels[0]).count()
}

#[test]
fn every_tab_draws_at_100_and_200_percent_without_panicking() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    show::apply(&ui, Some(sample()));
    ui.show().unwrap();

    for scale in [1.0_f32, 2.0] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        let (w, h) = ((760.0 * scale) as u32, (580.0 * scale) as u32);
        window.set_size(PhysicalSize::new(w, h));
        // The logical size stays 760 x 580 whatever the scale.
        let logical = ui.window().size().to_logical(scale);
        assert_eq!((logical.width, logical.height), (760.0, 580.0));
        // Tabs 0 to 4, then the five first-run steps (tab 5 to 9) drawn over them.
        for tab in 0..10 {
            ui.set_step_kind(if tab >= 5 { tab - 4 } else { 1 });
            ui.set_first_run(if tab >= 5 { tab - 4 } else { 0 });
            ui.set_tab(tab.min(4));
            let mut pixels = vec![Rgb565Pixel(0); (w * h) as usize];
            let mut painted = false;
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, w as usize);
                painted = true;
            });
            assert!(painted, "tab {tab} at {scale}x was not drawn");
            assert!(
                drawn(&pixels) > 500,
                "tab {tab} at {scale}x is blank ({} pixels)",
                drawn(&pixels)
            );
            if let Ok(dir) = std::env::var("AGORPA_SHOTS") {
                let bytes: Vec<u8> = pixels
                    .iter()
                    .flat_map(|p| {
                        let v = p.0;
                        let (r, g, b) = ((v >> 11) & 31, (v >> 5) & 63, v & 31);
                        [
                            (r * 255 / 31) as u8,
                            (g * 255 / 63) as u8,
                            (b * 255 / 31) as u8,
                        ]
                    })
                    .collect();
                let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
                ppm.extend(bytes);
                std::fs::write(format!("{dir}/tab{tab}-{scale}x.ppm"), ppm).unwrap();
            }
        }
    }
}

#[test]
fn a_service_that_is_off_is_said_plainly() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    // Another test in this process may have set the platform first; either is fine.
    let _ = slint::platform::set_platform(Box::new(Headless(window)));
    let ui = AppWindow::new().unwrap();
    show::apply(&ui, None);
    assert!(ui.get_off());
    assert!(ui.get_banner().starts_with("AGORPA is off"));
}

#[test]
fn every_focus_step_draws_and_the_preview_follows_the_ticks() {
    use slint::Model;
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let _ = slint::platform::set_platform(Box::new(Headless(window.clone())));
    let ui = AppWindow::new().unwrap();
    let mut f = sample();
    f.apps = vec![("org.example.Term".into(), "Terminal".into())];
    show::apply(&ui, Some(f.clone()));
    ui.show().unwrap();
    window.set_size(PhysicalSize::new(760, 580));
    ui.set_tab(0);

    let draw = |label: &str| {
        let mut pixels = vec![Rgb565Pixel(0); 760 * 580];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 760);
        });
        assert!(drawn(&pixels) > 500, "{label} is blank");
        if let Ok(dir) = std::env::var("AGORPA_SHOTS") {
            let rgb: Vec<u8> = pixels
                .iter()
                .flat_map(|p| {
                    let v = p.0;
                    [
                        (((v >> 11) & 31) * 255 / 31) as u8,
                        (((v >> 5) & 63) * 255 / 63) as u8,
                        ((v & 31) * 255 / 31) as u8,
                    ]
                })
                .collect();
            let mut ppm = b"P6\n760 580\n255\n".to_vec();
            ppm.extend(rgb);
            std::fs::write(format!("{dir}/focus-{label}.ppm"), ppm).unwrap();
        }
    };
    draw("idle");
    ui.set_focus_step(1);
    draw("pick");
    // The preview is built by the window's own callbacks, so go through them.
    agorpa_window::focus::pick(&ui, "org.example.Term".into(), "Terminal".into());
    assert_eq!(ui.get_focus_step(), 2);
    assert_eq!(ui.get_focus_items().row_count(), 1);
    assert!(
        ui.get_focus_preview().starts_with("Will rest 1 thing"),
        "{}",
        ui.get_focus_preview()
    );
    draw("preview");
    agorpa_window::focus::toggle(&ui, 0);
    assert!(ui.get_focus_preview().starts_with("Nothing ticked"));
    f.focus = (true, "Terminal".into(), 45, 2, String::new());
    ui.set_focus_step(0);
    show::apply(&ui, Some(f));
    assert!(ui.get_focus_on());
    assert_eq!(ui.get_focus_status(), "2 more to rest · 45 min left");
    draw("on");
}
