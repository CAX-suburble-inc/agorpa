//! The Win32 side: a hidden window (class `AgorpaTrayWindow`) that owns the tray icon, the
//! menu, the Stop hotkey and the timer, and the card windows. Everything runs on the main
//! thread; the service link (`link`) runs on its own thread and hands things over by
//! posting a message. A card is a top-most pop-up that never takes focus.

use crate::link::{self, Inbound, Out};
use crate::logic::{self, Answer, Button, Card, Cards, Kind};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// The class installers look for to ask the tray to quit (`WM_CLOSE`).
const TRAY_CLASS: &str = "AgorpaTrayWindow";
const CARD_CLASS: &str = "AgorpaCardWindow";
const WM_TRAY: u32 = WM_APP + 1;
const WM_LINK: u32 = WM_APP + 2;
const TIMER_CARD: usize = 1;
const HOTKEY_ID: i32 = 1;
const ID_OPEN: usize = 1;
const ID_ACTING: usize = 2;
const ID_ROOM: usize = 3;
const ID_QUIT: usize = 4;

static MAIN: AtomicIsize = AtomicIsize::new(0);
static INBOX: Mutex<VecDeque<Inbound>> = Mutex::new(VecDeque::new());

/// Called from the link thread.
fn post(item: Inbound) {
    if let Ok(mut inbox) = INBOX.lock() {
        // A runaway link cannot fill memory.
        if inbox.len() < 200 {
            inbox.push_back(item);
        }
    }
    let hwnd = MAIN.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, WM_LINK, 0, 0) };
    }
}

fn w(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Shown by the panic hook: a plain box, no details. The service keeps running on its own.
pub fn crash_message() {
    let text = w(
        "AGORPA hit a problem and its tray program has stopped. Nothing was closed. Start AGORPA again from the Start menu.",
    );
    let title = w("AGORPA by CAX");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16
}

#[derive(Clone)]
struct Layout {
    width: i32,
    height: i32,
    text: RECT,
    icon: (i32, i32, i32),
    buttons: Vec<(RECT, Button, &'static str)>,
    count: RECT,
    bar: RECT,
}

struct App {
    cards: Cards,
    tx: Option<UnboundedSender<Out>>,
    level: &'static str,
    connected: bool,
    acting: bool,
    status: String,
    note: String,
    hotkey_ok: bool,
    tray_icons: [HICON; 3],
    card_icon: HICON,
    card: HWND,
    layout: Option<Layout>,
    font: HFONT,
    dpi: i32,
    held_now: bool,
    held_checked: Instant,
    taskbar_created: u32,
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App {
        cards: Cards::default(),
        tx: None,
        level: "calm",
        connected: false,
        acting: false,
        status: String::new(),
        note: String::new(),
        hotkey_ok: false,
        tray_icons: [null_mut(); 3],
        card_icon: null_mut(),
        card: null_mut(),
        layout: None,
        font: null_mut(),
        dpi: 96,
        held_now: false,
        held_checked: Instant::now(),
        taskbar_created: 0,
    });
}

/// Never call a Win32 function that can send us a message while inside this.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|app| f(&mut app.borrow_mut()))
}

fn send(out: Out) {
    if let Some(tx) = with(|a| a.tx.clone()) {
        let _ = tx.send(out);
    }
}

fn say(answer: Option<Answer>) {
    if let Some((card, word)) = answer {
        send(Out::Answer(card, word));
    }
}

// What Windows says about being interrupted.

fn notification_state() -> Option<i32> {
    let mut state: i32 = 0;
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    (hr >= 0).then_some(state)
}

fn dark_theme() -> bool {
    let (key, name) = (
        w("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w("AppsUseLightTheme"),
    );
    let (mut data, mut size) = (1u32, 4u32);
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && data == 0
}

// Icons: the brand icon, tinted for the level.

fn make_icon(png_bytes: &[u8], tint: Option<[u32; 3]>) -> HICON {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let Ok(mut reader) = decoder.read_info() else {
        return null_mut();
    };
    let Some(size) = reader.output_buffer_size() else {
        return null_mut();
    };
    let mut buf = vec![0; size];
    let Ok(frame) = reader.next_frame(&mut buf) else {
        return null_mut();
    };
    if frame.color_type != png::ColorType::Rgba {
        return null_mut();
    }
    let mut bgra = Vec::with_capacity(frame.buffer_size());
    for px in buf[..frame.buffer_size()].as_chunks::<4>().0 {
        let mix = |c: u8, i: usize| match tint {
            Some(t) if px[3] > 0 => ((u32::from(c) * 45 + t[i] * 55) / 100) as u8,
            _ => c,
        };
        bgra.extend([mix(px[2], 2), mix(px[1], 1), mix(px[0], 0), px[3]]);
    }
    let (width, height) = (frame.width as i32, frame.height as i32);
    unsafe {
        let color = CreateBitmap(width, height, 1, 32, bgra.as_ptr().cast());
        let mask = CreateBitmap(width, height, 1, 1, null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        DeleteObject(mask);
        icon
    }
}

fn load_icons() {
    let small = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let png_bytes: &[u8] = match small {
        ..=16 => include_bytes!("../../../brand/agorpa/agorpa-icon-16.png"),
        17..=24 => include_bytes!("../../../brand/agorpa/agorpa-icon-24.png"),
        25..=32 => include_bytes!("../../../brand/agorpa/agorpa-icon-32.png"),
        _ => include_bytes!("../../../brand/agorpa/agorpa-icon-48.png"),
    };
    let tints = [None, Some([240, 160, 0]), Some([215, 50, 45])];
    let icons = tints.map(|t| make_icon(png_bytes, t));
    let card = make_icon(
        include_bytes!("../../../brand/agorpa/agorpa-icon-48.png"),
        None,
    );
    with(|a| {
        a.tray_icons = icons;
        a.card_icon = card;
    });
}

fn level_index(level: &str) -> usize {
    match level {
        "full" => 1,
        "critical" => 2,
        _ => 0,
    }
}

// The tray icon.

fn tray_icon(hwnd: HWND, command: u32) {
    let (icon, tip) = with(|a| {
        let tip = if a.connected && !a.status.is_empty() {
            a.status.clone()
        } else {
            "AGORPA is starting".into()
        };
        (
            a.tray_icons[level_index(a.level)],
            format!("AGORPA - {tip}"),
        )
    });
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = icon;
    for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *slot = unit;
    }
    unsafe { Shell_NotifyIconW(command, &data) };
}

fn show_menu(hwnd: HWND) {
    send(Out::Refresh);
    let (connected, acting, status, note, hotkey_ok) = with(|a| {
        (
            a.connected,
            a.acting,
            a.status.clone(),
            a.note.clone(),
            a.hotkey_ok,
        )
    });
    let item = |menu: HMENU, flags: u32, id: usize, text: &str| unsafe {
        AppendMenuW(menu, MF_STRING | flags, id, w(text).as_ptr());
    };
    unsafe {
        let menu = CreatePopupMenu();
        let head = if connected {
            status.as_str()
        } else {
            "AGORPA is starting"
        };
        item(menu, MF_GRAYED, 0, head);
        if !note.is_empty() {
            item(menu, MF_GRAYED, 0, &note);
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let off = if connected { 0 } else { MF_GRAYED };
        let checked = if acting { MF_CHECKED } else { 0 };
        item(menu, off | checked, ID_ACTING, "Acting: ask me, then close");
        item(menu, off, ID_ROOM, "Make room now");
        item(menu, 0, ID_OPEN, "Open AGORPA");
        let hint = if hotkey_ok {
            "Stop shortcut: Ctrl+Alt+Shift+S"
        } else {
            "Stop shortcut unavailable (another program uses it)"
        };
        item(menu, MF_GRAYED, 0, hint);
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        item(menu, 0, ID_QUIT, "Quit AGORPA");
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        // Needed so the menu closes when the user clicks elsewhere.
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            at.x,
            at.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

fn open_window() {
    if let Ok(ours) = std::env::current_exe() {
        let _ = std::process::Command::new(ours.with_file_name("agorpa-window.exe")).spawn();
    }
}

fn toggle_acting() {
    let (on, answer) = with(|a| {
        a.acting = !a.acting;
        // Off means off now: a card still on screen is withdrawn.
        let answer = if a.acting { None } else { a.cards.withdraw() };
        (a.acting, answer)
    });
    send(Out::SetActing(on));
    if answer.is_some() {
        close_card();
        say(answer);
    }
}

fn stop_hotkey() {
    let answer = with(|a| {
        a.acting = false;
        a.cards.stop_hotkey()
    });
    send(Out::SetActing(false));
    if answer.is_some() {
        close_card();
        say(answer);
    }
}

fn quit(hwnd: HWND) {
    quit_within(hwnd, Duration::from_secs(3));
}

/// Sign-out or shutdown: an open card is answered "postponed" (nothing is closed), the service
/// is asked to quit within 2 s, the icon goes, and the program ends with status 0.
fn end_session(hwnd: HWND) {
    let answer = with(|a| a.cards.withdraw());
    say(answer);
    quit_within(hwnd, Duration::from_secs(2));
    std::process::exit(0);
}

fn quit_within(hwnd: HWND, wait_for: Duration) {
    // The service is asked to stop too, and given a moment to say it has. A card answer sent
    // just before this goes first: both use the same ordered channel.
    if let Some(tx) = with(|a| a.tx.clone()) {
        let (done, wait) = std::sync::mpsc::channel();
        if tx.send(Out::Quit(done)).is_ok() {
            let _ = wait.recv_timeout(wait_for);
        }
    }
    close_card();
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &data);
        UnregisterHotKey(hwnd, HOTKEY_ID);
        DestroyWindow(hwnd);
    }
}

// Cards.

fn handle_card(card: Card) {
    let held = logic::held(notification_state());
    let answer = with(|a| {
        a.held_now = held;
        a.held_checked = Instant::now();
        a.cards.offer(card, held, Instant::now())
    });
    match answer {
        Some(_) => say(answer),
        None => open_card(),
    }
}

fn open_card() {
    let hwnd_main = MAIN.load(Ordering::Relaxed) as HWND;
    let Some((card, dpi)) = with(|a| a.cards.current().cloned().map(|c| (c, a.dpi))) else {
        return;
    };
    let s = |n: i32| n * dpi / 96;
    unsafe {
        let font = CreateFontW(
            -s(15),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            w("Segoe UI").as_ptr(),
        );
        let (width, pad, icon) = (s(400), s(14), s(32));
        let text_x = pad + icon + pad;
        let text_w = width - text_x - pad;
        let mut measure = RECT {
            left: 0,
            top: 0,
            right: text_w,
            bottom: 0,
        };
        let screen = GetDC(null_mut());
        let old = SelectObject(screen, font);
        DrawTextW(
            screen,
            w(&card.text).as_ptr(),
            -1,
            &mut measure,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        SelectObject(screen, old);
        ReleaseDC(null_mut(), screen);
        let text_h = measure.bottom.max(icon);
        let text = RECT {
            left: text_x,
            top: pad,
            right: text_x + text_w,
            bottom: pad + text_h,
        };
        let row = pad + text_h + pad;
        let (button_h, gap) = (s(30), s(8));
        let none = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let (buttons, count, bar, height) = match card.kind {
            Kind::Ask { yes } => {
                let each = (width - 2 * pad - 2 * gap) / 3;
                let at = |i: i32| RECT {
                    left: pad + i * (each + gap),
                    top: row,
                    right: pad + i * (each + gap) + each,
                    bottom: row + button_h,
                };
                (
                    vec![
                        (at(0), Button::Yes, yes),
                        (at(1), Button::NotNow, "Not now"),
                        (at(2), Button::Never, "Never close this"),
                    ],
                    none,
                    none,
                    row + button_h + pad,
                )
            }
            Kind::Notice { .. } => {
                let stop_w = s(90);
                let stop = RECT {
                    left: width - pad - stop_w,
                    top: row,
                    right: width - pad,
                    bottom: row + button_h,
                };
                let count = RECT {
                    left: text_x,
                    top: row,
                    right: stop.left - gap,
                    bottom: row + button_h,
                };
                let bar_top = row + button_h + pad;
                let bar = RECT {
                    left: pad,
                    top: bar_top,
                    right: width - pad,
                    bottom: bar_top + s(4),
                };
                (
                    vec![(stop, Button::Stop, "Stop")],
                    count,
                    bar,
                    bar.bottom + pad,
                )
            }
        };
        let mut area: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0);
        let (x, y) = (area.right - width - s(16), area.bottom - height - s(16));
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w(CARD_CLASS).as_ptr(),
            w("AGORPA").as_ptr(),
            WS_POPUP,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            DeleteObject(font);
            // Nothing could be shown, so nothing may close.
            let answer = with(|a| a.cards.withdraw());
            say(answer);
            return;
        }
        with(|a| {
            a.card = hwnd;
            a.font = font;
            a.layout = Some(Layout {
                width,
                height,
                text,
                icon: (pad, pad, icon),
                buttons,
                count,
                bar,
            });
        });
        // Shown without being activated: it never takes the keyboard or the front window.
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        if !hwnd_main.is_null() {
            SetTimer(hwnd_main, TIMER_CARD, 100, None);
        }
    }
}

fn close_card() {
    let (hwnd, font) = with(|a| {
        a.layout = None;
        (
            std::mem::replace(&mut a.card, null_mut()),
            std::mem::replace(&mut a.font, null_mut()),
        )
    });
    let hwnd_main = MAIN.load(Ordering::Relaxed) as HWND;
    unsafe {
        if !hwnd_main.is_null() {
            KillTimer(hwnd_main, TIMER_CARD);
        }
        if !hwnd.is_null() {
            DestroyWindow(hwnd);
        }
        if !font.is_null() {
            DeleteObject(font);
        }
    }
}

/// Every 100 ms while a card is up: the countdown, the end of the wait, and a hold starting.
fn card_tick() {
    let now = Instant::now();
    let checking = with(|a| {
        matches!(
            a.cards.current().map(|c| &c.kind),
            Some(Kind::Notice { .. })
        ) && a.held_checked.elapsed() > Duration::from_secs(1)
    });
    let held = if checking {
        logic::held(notification_state())
    } else {
        false
    };
    let (answer, card) = with(|a| {
        if checking {
            a.held_now = held;
            a.held_checked = now;
        }
        (a.cards.tick(now, a.held_now), a.card)
    });
    if answer.is_some() {
        close_card();
        say(answer);
    } else if !card.is_null() {
        unsafe { InvalidateRect(card, null(), 0) };
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let Some((layout, card, countdown, font, icon)) = with(|a| {
            Some((
                a.layout.clone()?,
                a.cards.current()?.clone(),
                a.cards.countdown(Instant::now()),
                a.font,
                a.card_icon,
            ))
        }) else {
            EndPaint(hwnd, &ps);
            return;
        };
        let dark = dark_theme();
        let (bg, fg, edge, button, accent) = if dark {
            (
                rgb(32, 32, 36),
                rgb(240, 240, 240),
                rgb(80, 80, 90),
                rgb(58, 58, 66),
                rgb(56, 120, 220),
            )
        } else {
            (
                rgb(250, 250, 252),
                rgb(25, 25, 30),
                rgb(200, 200, 208),
                rgb(232, 232, 238),
                rgb(0, 95, 184),
            )
        };
        // Drawn off screen and copied once, so the countdown does not flicker.
        let memory = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, layout.width, layout.height);
        let old_bitmap = SelectObject(memory, bitmap);
        let old_font = SelectObject(memory, font);
        let whole = RECT {
            left: 0,
            top: 0,
            right: layout.width,
            bottom: layout.height,
        };
        let fill = |rect: &RECT, colour: u32| {
            let brush = CreateSolidBrush(colour);
            FillRect(memory, rect, brush);
            DeleteObject(brush);
        };
        let frame = |rect: &RECT, colour: u32| {
            let brush = CreateSolidBrush(colour);
            FrameRect(memory, rect, brush);
            DeleteObject(brush);
        };
        fill(&whole, bg);
        frame(&whole, edge);
        SetBkMode(memory, TRANSPARENT as i32);
        SetTextColor(memory, fg);
        let (x, y, size) = layout.icon;
        DrawIconEx(memory, x, y, icon, size, size, 0, null_mut(), DI_NORMAL);
        let mut text = layout.text;
        DrawTextW(
            memory,
            w(&card.text).as_ptr(),
            -1,
            &mut text,
            DT_WORDBREAK | DT_NOPREFIX,
        );
        for (rect, which, label) in &layout.buttons {
            let primary = matches!(which, Button::Yes | Button::Stop);
            fill(rect, if primary { accent } else { button });
            frame(rect, if primary { accent } else { edge });
            SetTextColor(memory, if primary { rgb(255, 255, 255) } else { fg });
            let mut at = *rect;
            DrawTextW(
                memory,
                w(label).as_ptr(),
                -1,
                &mut at,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        if let Some((seconds, fraction)) = countdown {
            SetTextColor(memory, fg);
            let mut at = layout.count;
            DrawTextW(
                memory,
                w(&format!("{seconds} s")).as_ptr(),
                -1,
                &mut at,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            let mut bar = layout.bar;
            bar.right = bar.left + ((bar.right - bar.left) as f32 * fraction) as i32;
            fill(&bar, accent);
        }
        BitBlt(dc, 0, 0, layout.width, layout.height, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old_font);
        SelectObject(memory, old_bitmap);
        DeleteObject(bitmap);
        DeleteDC(memory);
        EndPaint(hwnd, &ps);
    }
}

fn click(x: i32, y: i32) {
    let answer = with(|a| {
        let at = POINT { x, y };
        let hit = a
            .layout
            .as_ref()?
            .buttons
            .iter()
            .find(|(rect, _, _)| unsafe { PtInRect(rect, at) } != 0)
            .map(|(_, which, _)| *which)?;
        a.cards.press(hit)
    });
    if answer.is_some() {
        close_card();
        say(answer);
    }
}

unsafe extern "system" fn card_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_ERASEBKGND => 1,
            // A click on the card must not make it the active window.
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_LBUTTONUP => {
                click(i32::from(lp as i16), i32::from((lp >> 16) as i16));
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

// The hidden main window.

fn drain_inbox(hwnd: HWND) {
    loop {
        let item = INBOX.lock().ok().and_then(|mut inbox| inbox.pop_front());
        let Some(item) = item else { return };
        match item {
            Inbound::Card(card) => handle_card(card),
            Inbound::Connected(on) => {
                with(|a| a.connected = on);
                tray_icon(hwnd, NIM_MODIFY);
            }
            Inbound::Status {
                level,
                text,
                acting,
            } => {
                with(|a| {
                    a.level = level;
                    a.status = text;
                    a.connected = true;
                    if let Some(on) = acting {
                        a.acting = on;
                    }
                });
                tray_icon(hwnd, NIM_MODIFY);
            }
            Inbound::Note(note) => with(|a| a.note = note),
        }
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TRAY => {
                match (lp & 0xffff) as u32 {
                    WM_LBUTTONUP | WM_RBUTTONUP => show_menu(hwnd),
                    WM_LBUTTONDBLCLK => open_window(),
                    _ => {}
                }
                0
            }
            WM_COMMAND => {
                match wp & 0xffff {
                    ID_OPEN => open_window(),
                    ID_ACTING => toggle_acting(),
                    ID_ROOM => {
                        with(|a| a.note = "Looking...".into());
                        send(Out::MakeRoom);
                    }
                    ID_QUIT => quit(hwnd),
                    _ => {}
                }
                0
            }
            WM_LINK => {
                drain_inbox(hwnd);
                0
            }
            WM_TIMER if wp == TIMER_CARD => {
                card_tick();
                0
            }
            WM_HOTKEY => {
                stop_hotkey();
                0
            }
            // Sign-out or shutdown: never block it (TRUE), then tidy up when it is certain.
            WM_QUERYENDSESSION => 1,
            WM_ENDSESSION => {
                if wp != 0 {
                    end_session(hwnd);
                }
                0
            }
            // The installer asks the tray to quit this way.
            WM_CLOSE => {
                quit(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ if msg == with(|a| a.taskbar_created) && msg != 0 => {
                // Explorer restarted: the icon is gone and must be added again.
                tray_icon(hwnd, NIM_ADD);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn register_class(name: &str, proc: WNDPROC) -> bool {
    unsafe {
        let class_name = w(name);
        let mut class: WNDCLASSEXW = std::mem::zeroed();
        class.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        class.lpfnWndProc = proc;
        class.hInstance = GetModuleHandleW(null());
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        class.lpszClassName = class_name.as_ptr();
        RegisterClassExW(&class) != 0
    }
}

/// The hidden window. A normal (not message-only) top-level window, so `FindWindow` finds it.
fn create_main_window() -> HWND {
    if !register_class(TRAY_CLASS, Some(main_proc)) || !register_class(CARD_CLASS, Some(card_proc))
    {
        return null_mut();
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w(TRAY_CLASS).as_ptr(),
            w("AGORPA").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    MAIN.store(hwnd as isize, Ordering::Relaxed);
    hwnd
}

fn register_hotkey(hwnd: HWND) -> bool {
    // Ctrl+Alt+Shift+S
    unsafe {
        RegisterHotKey(
            hwnd,
            HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            0x53,
        ) != 0
    }
}

fn start_up() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let dpi = unsafe { GetDpiForSystem() } as i32;
    let created = unsafe { RegisterWindowMessageW(w("TaskbarCreated").as_ptr()) };
    with(|a| {
        a.dpi = dpi.max(96);
        a.taskbar_created = created;
    });
    load_icons();
}

pub fn run() -> i32 {
    if std::env::args().any(|a| a == "--selftest-endsession") {
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        return match selftest_endsession() {
            Ok(()) => 1, // WM_ENDSESSION must have ended the process with 0 before this
            Err(why) => {
                eprintln!("agorpa-tray selftest-endsession FAILED: {why}");
                1
            }
        };
    }
    if std::env::args().any(|a| a == "--selftest") {
        // Only for a person at a console; CI redirects the output instead.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        return match selftest() {
            Ok(()) => {
                println!("agorpa-tray selftest: OK");
                0
            }
            Err(why) => {
                eprintln!("agorpa-tray selftest FAILED: {why}");
                1
            }
        };
    }
    // One tray per user session.
    let _single = unsafe {
        let mutex = CreateMutexW(null(), 0, w("Local\\AgorpaTray").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return 0;
        }
        mutex
    };
    start_up();
    let hwnd = create_main_window();
    if hwnd.is_null() {
        return 1;
    }
    let hotkey = register_hotkey(hwnd);
    with(|a| a.hotkey_ok = hotkey);
    tray_icon(hwnd, NIM_ADD);
    let tx = link::start(post);
    with(|a| a.tx = Some(tx));
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

/// Run by CI on Windows (no service needed): a card must not take focus, the hold rules
/// must hold, the hotkey must register, and `WM_CLOSE` on the tray window must end it.
fn selftest() -> Result<(), String> {
    start_up();
    let hwnd = create_main_window();
    if hwnd.is_null() {
        return Err("the tray window could not be created".into());
    }

    // 1. A card is a top-most tool window that never activates.
    let shown = with(|a| {
        a.cards.offer(
            Card::notice(1, "AGORPA self-test", 30),
            false,
            Instant::now(),
        )
    });
    if shown.is_some() {
        return Err("the first card was refused".into());
    }
    open_card();
    let card = with(|a| a.card);
    if card.is_null() {
        return Err("the card window was not created".into());
    }
    let wanted = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    let style = unsafe { GetWindowLongW(card, GWL_EXSTYLE) } as u32;
    if style & wanted != wanted {
        return Err(format!(
            "card extended style is {style:#x}, missing {:#x}",
            wanted & !style
        ));
    }
    if unsafe { IsWindowVisible(card) } == 0 {
        return Err("the card is not visible".into());
    }
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(400) {
        pump();
        if unsafe { GetForegroundWindow() } == card || unsafe { GetActiveWindow() } == card {
            return Err("the card took the focus".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // A second card is busy, not shown.
    if with(|a| a.cards.offer(Card::ask(2, "x", ""), false, Instant::now())) != Some((2, "busy")) {
        return Err("a second card was not answered busy".into());
    }
    if with(|a| a.cards.press(Button::Stop)) != Some((1, "stopped")) {
        return Err("Stop did not answer stopped".into());
    }
    close_card();
    if !with(|a| a.card).is_null() {
        return Err("the card was not closed".into());
    }

    // 2. The hold rules, and the real query must at least answer without crashing.
    for state in [2, 3, 4, 6] {
        if !logic::held(Some(state)) {
            return Err(format!("state {state} should hold a card"));
        }
    }
    if logic::held(Some(5)) || logic::held(None) {
        return Err("an ordinary state must not hold a card".into());
    }
    println!("notification state here: {:?}", notification_state());

    // 3. The Stop hotkey registers and unregisters.
    if !register_hotkey(hwnd) {
        return Err("Ctrl+Alt+Shift+S could not be registered".into());
    }
    if unsafe { UnregisterHotKey(hwnd, HOTKEY_ID) } == 0 {
        return Err("the hotkey could not be unregistered".into());
    }

    // 4. The installer's way in: find the class, post WM_CLOSE, the tray ends by itself.
    let found = unsafe { FindWindowW(w(TRAY_CLASS).as_ptr(), null()) };
    if found != hwnd {
        return Err("FindWindow did not find AgorpaTrayWindow".into());
    }
    unsafe { PostMessageW(found, WM_CLOSE, 0, 0) };
    let started = Instant::now();
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
            if started.elapsed() > Duration::from_secs(10) {
                return Err("WM_CLOSE did not end the tray".into());
            }
        }
    }
    Ok(())
}

/// Sign-out, as far as a runner can show it: the messages Windows sends are sent by hand. Asking
/// must say yes, a cancelled sign-out (wParam 0) must change nothing, and a real one with a card
/// open must end the program with status 0 (the process exits inside the last call).
fn selftest_endsession() -> Result<(), String> {
    start_up();
    let hwnd = create_main_window();
    if hwnd.is_null() {
        return Err("the tray window could not be created".into());
    }
    if with(|a| {
        a.cards
            .offer(Card::ask(1, "x", "Close it"), false, Instant::now())
    })
    .is_some()
    {
        return Err("the card was refused".into());
    }
    open_card();
    if unsafe { SendMessageW(hwnd, WM_QUERYENDSESSION, 0, 0) } != 1 {
        return Err("WM_QUERYENDSESSION did not answer TRUE".into());
    }
    unsafe { SendMessageW(hwnd, WM_ENDSESSION, 0, 0) };
    if unsafe { IsWindow(hwnd) } == 0 || with(|a| a.card).is_null() {
        return Err("a cancelled sign-out closed something".into());
    }
    println!("selftest-endsession: query and cancel ok, ending the session now");
    unsafe { SendMessageW(hwnd, WM_ENDSESSION, 1, 0) };
    Err("the program was still running after WM_ENDSESSION".into())
}

/// Handles the messages waiting, without blocking.
fn pump() {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
    }
}
