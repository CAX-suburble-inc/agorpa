//! Test-only stand-in app for the Windows closing tests (never shipped: examples are
//! not part of any package). Opens one window and behaves as the first argument says:
//!   close      closes when asked politely (WM_CLOSE)
//!   save       on WM_CLOSE opens an owned "Save changes?" dialog and disables the window
//!   save-open  the dialog is already open (owner disabled) from the start
//!   tray       on WM_CLOSE hides the window and keeps running (a tray program)
//!   busy       never reads its messages (hung)
//! A second argument `front` brings the window to the front. Prints `READY <window>` once
//! the window exists. Ends by itself after two minutes whatever happens.
#![cfg_attr(not(windows), allow(unused))]

#[cfg(not(windows))]
fn main() {
    eprintln!("the stand-in app runs on Windows only");
}

#[cfg(windows)]
fn main() {
    imp::run()
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU8, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, KEYEVENTF_KEYUP, VK_MENU, keybd_event,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    static MODE: AtomicU8 = AtomicU8::new(0);
    const CLOSE: u8 = 0;
    const SAVE: u8 = 1;
    const TRAY: u8 = 2;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    unsafe fn dialog(owner: HWND) {
        // SAFETY: plain window calls on handles this program made.
        unsafe {
            let class = wide("STATIC");
            let title = wide("Save changes?");
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE | WS_CAPTION,
                60,
                60,
                240,
                90,
                owner,
                null_mut(),
                null_mut(),
                null(),
            );
            EnableWindow(owner, 0);
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: standard window procedure; every call is on the given window.
        unsafe {
            match msg {
                WM_CLOSE => match MODE.load(Ordering::SeqCst) {
                    SAVE => {
                        dialog(hwnd);
                        0
                    }
                    TRAY => {
                        ShowWindow(hwnd, SW_HIDE);
                        0
                    }
                    _ => DefWindowProcW(hwnd, msg, w, l), // destroys the window
                },
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, w, l),
            }
        }
    }

    pub fn run() {
        let args: Vec<String> = std::env::args().collect();
        let mode = args.get(1).map(String::as_str).unwrap_or("close");
        let front = args.get(2).is_some_and(|a| a == "front");
        MODE.store(
            match mode {
                "save" | "save-open" => SAVE,
                "tray" => TRAY,
                _ => CLOSE,
            },
            Ordering::SeqCst,
        );
        // SAFETY: a class, one window, and a message loop on this thread.
        unsafe {
            let class = wide("AgorpaStandIn");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: null_mut(),
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
            let title = wide("AGORPA stand-in");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                20,
                20,
                300,
                200,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            if hwnd.is_null() {
                eprintln!("standin: no window");
                std::process::exit(2);
            }
            // Not activated, so it is in front only when asked to be.
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if front {
                keybd_event(VK_MENU as u8, 0, 0, 0);
                SetForegroundWindow(hwnd);
                keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
            }
            if mode == "save-open" {
                dialog(hwnd);
            }
            println!("READY {}", hwnd as u64);
            use std::io::Write;
            let _ = std::io::stdout().flush();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
            if mode == "busy" {
                // Hung: never reads a message.
                while std::time::Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            // Wake up now and then to check the clock.
            SetTimer(hwnd, 1, 1000, None);
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_TIMER && std::time::Instant::now() > end {
                    return;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
