//! AGORPA's Windows tray program: the stand-in for the GNOME top-bar helper. It shows the
//! cards (never taking focus), the Acting switch, Make room now and the Stop hotkey, and it
//! keeps the service running. Raw Win32 only, so it stays small.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod link;
#[cfg(any(windows, test))]
mod logic;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    agorpa_core::crash::install("agorpa-tray", Some(win::crash_message));
    std::process::exit(win::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("agorpa-tray is for Windows");
    std::process::exit(1);
}
