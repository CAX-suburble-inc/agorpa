//! Windows side of the platform layer. Step 2 of WP13: every item the rest of the service
//! needs exists and compiles, and returns nothing yet. Real versions (process scan with
//! private working set, windows, polite close) replace these one at a time, each checked on
//! the Windows runner. Until then a scan finds no programs, so the service acts on nothing.

use agorpa_core::memory::{MemorySnapshot, Process, ProcessId};
use agorpa_core::names::{Named, Source};
use agorpa_core::pressure::Settings;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Folders the Linux side searches for launchers and units. Windows has no such lookup yet.
#[derive(Clone, Debug, Default)]
pub struct Paths {
    pub proc: PathBuf,
    pub dpkg: PathBuf,
    pub root: PathBuf,
    pub home: PathBuf,
    pub desktop: Vec<PathBuf>,
    pub units: Vec<PathBuf>,
    pub transient: PathBuf,
}

impl Paths {
    pub fn system() -> Paths {
        Paths {
            home: std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_default(),
            ..Paths::default()
        }
    }
}

/// App ID -> plain name, filled in by the `Namer` as it learns programs, so cards and
/// reports can say "Obsidian" for `obsidian.exe.desktop`.
fn app_names() -> &'static std::sync::Mutex<HashMap<String, String>> {
    static NAMES: std::sync::OnceLock<std::sync::Mutex<HashMap<String, String>>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(Default::default)
}

/// The plain name of an app by its launcher-style ID: what the program's version
/// resource says if it has run since the service started, else the tidied file name.
pub fn launcher_name(_paths: &Paths, desktop_id: &str) -> Option<String> {
    let exe = desktop_id.strip_suffix(".desktop")?;
    if let Some(name) = app_names().lock().ok()?.get(desktop_id) {
        return Some(name.clone());
    }
    Some(crate::winhelper::friendly_name(None, None, exe))
}

/// `FileDescription`, else `ProductName`, from a program's version resource.
fn version_strings(path: &str) -> (Option<String>, Option<String>) {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    // A network path could hang the scan thread: such programs are simply not read.
    if path.starts_with("\\\\") {
        return (None, None);
    }
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    // SAFETY: Win32 version calls with a buffer sized by the calls themselves (u64 elements,
    // so it is aligned for the u16 reads below); every pointer VerQueryValueW returns is
    // checked to lie inside `data` before it is read.
    unsafe {
        let mut ignored = 0u32;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut ignored);
        if size == 0 || size > 1 << 20 {
            return (None, None);
        }
        let mut data = vec![0u64; (size as usize).div_ceil(8)];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return (None, None);
        }
        let (start, end) = (
            data.as_ptr() as usize,
            data.as_ptr() as usize + size as usize,
        );
        // The value's address and length in bytes, if it lies wholly inside the buffer.
        let query = |sub: &str, unit: usize| -> Option<(*const u8, usize)> {
            let sub: Vec<u16> = sub.encode_utf16().chain(Some(0)).collect();
            let mut at: *mut std::ffi::c_void = std::ptr::null_mut();
            let mut len = 0u32;
            if VerQueryValueW(data.as_ptr().cast(), sub.as_ptr(), &mut at, &mut len) == 0
                || at.is_null()
                || len == 0
            {
                return None;
            }
            let bytes = (len as usize).checked_mul(unit)?;
            let from = at as usize;
            (from >= start && from.checked_add(bytes)? <= end).then_some((at as *const u8, bytes))
        };
        // The first language/code page pair the file lists, as eight hex digits.
        let Some((pair, _)) = query("\\VarFileInfo\\Translation", 1).filter(|(_, l)| *l >= 4)
        else {
            return (None, None);
        };
        let (lang, page) = (
            u16::from_le_bytes([*pair, *pair.add(1)]),
            u16::from_le_bytes([*pair.add(2), *pair.add(3)]),
        );
        let get = |name: &str| -> Option<String> {
            let (at, bytes) = query(
                &format!("\\StringFileInfo\\{lang:04x}{page:04x}\\{name}"),
                2,
            )?;
            // Windows aligns string values to 4 bytes inside the aligned block.
            if at as usize % 2 != 0 {
                return None;
            }
            let chars = std::slice::from_raw_parts(at as *const u16, bytes / 2);
            let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
            Some(String::from_utf16_lossy(&chars[..end]))
        };
        (get("FileDescription"), get("ProductName"))
    }
}

/// Physical memory and the page file (Windows' swap). No pressure figure like Linux's PSI.
pub fn read_snapshot(_proc: &Path) -> io::Result<MemorySnapshot> {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: one Win32 call filling a zeroed struct that carries its own size.
    let status: MEMORYSTATUSEX = unsafe {
        let mut status: MEMORYSTATUSEX = zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) == 0 {
            return Err(io::Error::last_os_error());
        }
        status
    };
    // The "page file" figures include physical memory; take it off to get the swap part.
    let swap_total = status.ullTotalPageFile.saturating_sub(status.ullTotalPhys);
    let swap_free = status.ullAvailPageFile.saturating_sub(status.ullAvailPhys);
    Ok(MemorySnapshot {
        total: status.ullTotalPhys,
        available: status.ullAvailPhys,
        swap_total,
        swap_used: swap_total.saturating_sub(swap_free),
        psi_some_avg10: None,
    })
}

/// When a process started (its creation time), the same figure the scan uses as an ID.
pub fn start_time(_proc: &Path, pid: u32) -> Option<u64> {
    use std::mem::zeroed;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: one handle opened, read and closed; FILETIME is plain data.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let (mut created, mut a, mut b, mut c): (FILETIME, FILETIME, FILETIME, FILETIME) =
            (zeroed(), zeroed(), zeroed(), zeroed());
        let ok = GetProcessTimes(handle, &mut created, &mut a, &mut b, &mut c) != 0;
        CloseHandle(handle);
        ok.then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

/// This user's processes in this session with the figures the trial needs: parent,
/// start time, private working set, CPU time in hundredths of a second and bytes of
/// disk reads and writes. No swap figure exists per process, so it is 0.
pub fn processes(_proc: &Path) -> Vec<Proc> {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessIoCounters, GetProcessTimes, IO_COUNTERS, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let quad = |f: &FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    let mut out = Vec::new();
    // SAFETY: as in `scan_processes`: a snapshot and handles closed below, zeroed structs.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let pid = entry.th32ProcessID;
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !handle.is_null() {
                if same_session(pid) {
                    let (mut created, mut exit, mut kernel, mut user): (
                        FILETIME,
                        FILETIME,
                        FILETIME,
                        FILETIME,
                    ) = (zeroed(), zeroed(), zeroed(), zeroed());
                    let mut counters: PROCESS_MEMORY_COUNTERS_EX2 = zeroed();
                    counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
                    let mut io: IO_COUNTERS = zeroed();
                    if GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user) != 0
                        && K32GetProcessMemoryInfo(
                            handle,
                            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(),
                            counters.cb,
                        ) != 0
                    {
                        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                        let disk = if GetProcessIoCounters(handle, &mut io) != 0 {
                            io.ReadTransferCount.saturating_add(io.WriteTransferCount)
                        } else {
                            0
                        };
                        out.push(Proc {
                            pid,
                            ppid: entry.th32ParentProcessID,
                            start: quad(&created),
                            name: String::from_utf16_lossy(&entry.szExeFile[..len]),
                            ram: match counters.PrivateWorkingSetSize {
                                0 => counters.WorkingSetSize,
                                private => private,
                            } as u64,
                            swap: 0,
                            // 100 ns units to hundredths of a second.
                            ticks: (quad(&kernel) + quad(&user)) / 100_000,
                            disk,
                        });
                    }
                }
                CloseHandle(handle);
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    out
}

/// Each app's processes: its window processes and everything they started. A parent
/// number can be stale (Windows reuses them), so a child counts only if it started
/// after its parent did. `windows` is (process, app).
pub fn members(
    _proc: &Path,
    procs: &[Proc],
    windows: &[(u32, String)],
    _scopes: bool,
) -> HashMap<String, Members> {
    let start_of: HashMap<u32, u64> = procs.iter().map(|p| (p.pid, p.start)).collect();
    let mut apps: HashMap<String, Members> = HashMap::new();
    for (pid, app) in windows {
        apps.entry(app.clone()).or_default().pids.insert(*pid);
    }
    for members in apps.values_mut() {
        loop {
            let more: Vec<u32> = procs
                .iter()
                .filter(|p| {
                    members.pids.contains(&p.ppid)
                        && !members.pids.contains(&p.pid)
                        && start_of
                            .get(&p.ppid)
                            .is_some_and(|parent| *parent <= p.start)
                })
                .map(|p| p.pid)
                .collect();
            if more.is_empty() {
                break;
            }
            members.pids.extend(more);
        }
    }
    apps
}

/// The processes with an audio stream that is playing or recording right now, from the
/// Windows audio sessions of the default speaker and microphone. `None` if Windows
/// cannot be asked, which the trial treats as "everything is playing".
pub fn audio() -> Option<HashSet<u32>> {
    wasapi::active_sessions()
}

/// No per-program network traffic figure exists on Windows, so this says "no traffic known":
/// an empty answer, the documented off state of the network guard. It must not be `None`:
/// the trial reads `None` as "could not ask" and then picks nothing at all
/// (see docs/wp13-windows-acting.md).
pub fn sockets() -> Option<HashMap<(u32, u32), u64>> {
    Some(HashMap::new())
}

/// Hand-written calls into the Windows audio session API (`windows-sys` has no COM
/// interfaces). Only reads; every pointer is released.
mod wasapi {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Media::Audio::MMDeviceEnumerator;
    use windows_sys::Win32::System::Com::{
        CLSCTX_ALL, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::core::GUID;

    const IID_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
    const IID_SESSION_MANAGER2: GUID = GUID::from_u128(0x77aa99a0_1bd6_484f_8bc7_2c654c9a9b6f);
    const IID_SESSION_CONTROL2: GUID = GUID::from_u128(0xbfb7ff88_7239_4fc9_8fa2_07c950be9c6d);

    /// The function at slot `index` of a COM object's table.
    unsafe fn slot<F>(object: *mut c_void, index: usize) -> F {
        // SAFETY: caller passes a live COM object and the slot's real signature.
        unsafe {
            let table = *(object as *const *const usize);
            std::mem::transmute_copy(&*table.add(index))
        }
    }

    unsafe fn release(object: *mut c_void) {
        if !object.is_null() {
            // SAFETY: IUnknown::Release is slot 2 of every COM object.
            unsafe { slot::<unsafe extern "system" fn(*mut c_void) -> u32>(object, 2)(object) };
        }
    }

    /// One flow: 0 = playing (speaker), 1 = recording (microphone).
    unsafe fn active(enumerator: *mut c_void, flow: i32, found: &mut HashSet<u32>) -> Option<()> {
        // SAFETY: each call follows the documented vtable layout and signature of the
        // interface named in the comment; every object obtained is released.
        unsafe {
            let (mut device, mut manager, mut sessions) = (null_mut(), null_mut(), null_mut());
            // IMMDeviceEnumerator::GetDefaultAudioEndpoint (slot 4), eConsole = 0.
            let hr = slot::<
                unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32,
            >(enumerator, 4)(enumerator, flow, 0, &mut device);
            // Only "no such device" (no microphone, say) is an answer; any other failure
            // is unknown, which the trial reads as "everything is playing".
            const E_NOTFOUND: i32 = 0x8007_0490_u32 as i32;
            if hr == E_NOTFOUND {
                return Some(());
            }
            if hr < 0 {
                return None;
            }
            // IMMDevice::Activate (slot 3).
            let hr = slot::<
                unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *const c_void,
                    *mut *mut c_void,
                ) -> i32,
            >(device, 3)(
                device,
                &IID_SESSION_MANAGER2,
                CLSCTX_ALL,
                null(),
                &mut manager,
            );
            release(device);
            if hr < 0 {
                return None;
            }
            // IAudioSessionManager2::GetSessionEnumerator (slot 5).
            let hr = slot::<unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32>(
                manager, 5,
            )(manager, &mut sessions);
            release(manager);
            if hr < 0 {
                return None;
            }
            // IAudioSessionEnumerator::GetCount (3), GetSession (4).
            let mut count = 0i32;
            let ok = slot::<unsafe extern "system" fn(*mut c_void, *mut i32) -> i32>(sessions, 3)(
                sessions, &mut count,
            ) >= 0;
            let mut result = ok.then_some(());
            for i in 0..count.max(0) {
                let mut control = null_mut();
                if slot::<unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32>(
                    sessions, 4,
                )(sessions, i, &mut control)
                    < 0
                {
                    result = None;
                    continue;
                }
                let mut control2 = null_mut();
                // IUnknown::QueryInterface (slot 0) for IAudioSessionControl2.
                if slot::<
                    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
                >(control, 0)(control, &IID_SESSION_CONTROL2, &mut control2)
                    >= 0
                {
                    // IAudioSessionControl::GetState (3): 1 = active. Control2::GetProcessId (14).
                    let (mut state, mut pid) = (0i32, 0u32);
                    let a = slot::<unsafe extern "system" fn(*mut c_void, *mut i32) -> i32>(
                        control2, 3,
                    )(control2, &mut state);
                    let b = slot::<unsafe extern "system" fn(*mut c_void, *mut u32) -> i32>(
                        control2, 14,
                    )(control2, &mut pid);
                    if a < 0 || b < 0 {
                        result = None;
                    } else if state == 1 && pid != 0 {
                        found.insert(pid);
                    }
                    release(control2);
                } else {
                    result = None;
                }
                release(control);
            }
            release(sessions);
            result
        }
    }

    pub fn active_sessions() -> Option<HashSet<u32>> {
        // SAFETY: COM is started on this thread for the call and stopped again (unless it
        // was already started in another mode, which is fine to use as it is).
        unsafe {
            let hr = CoInitializeEx(null(), 0); // COINIT_MULTITHREADED
            let started = hr >= 0; // S_OK or S_FALSE both need a CoUninitialize
            let mut enumerator = null_mut();
            let made = CoCreateInstance(
                &MMDeviceEnumerator,
                null_mut(),
                CLSCTX_ALL,
                &IID_ENUMERATOR,
                &mut enumerator,
            ) >= 0
                && !enumerator.is_null();
            let mut found = HashSet::new();
            let answer = if made {
                let a = active(enumerator, 0, &mut found);
                let b = active(enumerator, 1, &mut found);
                release(enumerator);
                a.and(b).map(|_| found)
            } else {
                None
            };
            if started {
                CoUninitialize();
            }
            answer
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub start: u64,
    pub name: String,
    pub ram: u64,
    pub swap: u64,
    pub ticks: u64,
    pub disk: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Members {
    pub pids: HashSet<u32>,
    pub anon: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Look {
    pub procs: Vec<Proc>,
    pub apps: HashMap<String, Members>,
    pub audio: Option<HashSet<u32>>,
    pub sockets: Option<HashMap<(u32, u32), u64>>,
}

/// Lists this user's processes. Windows refuses to open other users' (and protected)
/// processes, which is the same filter the Linux side applies by owner.
#[derive(Default)]
pub struct Scanner;

impl Scanner {
    pub fn forget_identities(&mut self) {}

    pub fn scan(&mut self, _proc: &Path) -> io::Result<Vec<Process>> {
        scan_processes()
    }

    pub fn refresh_detail(
        &mut self,
        _proc: &Path,
        _processes: &mut [Process],
        _now: Duration,
        _settings: &Settings,
    ) -> usize {
        // The private working set is already the figure used; there is no slower pass.
        0
    }
}

/// Whether the process runs in our own Windows session: that leaves out services (session 0)
/// and other users' processes on a shared PC, which `OpenProcess` alone does not.
fn same_session(pid: u32) -> bool {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    static OURS: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let session = |pid: u32| {
        let mut id = 0u32;
        // SAFETY: plain call with a valid out pointer.
        (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
    };
    // SAFETY: no arguments.
    let ours = *OURS.get_or_init(|| session(unsafe { GetCurrentProcessId() }));
    ours.is_some() && session(pid) == ours
}

/// One entry per process this user can open: id (process number and start time), program
/// name and the memory only it holds (private working set; the whole working set if
/// Windows does not fill that in, which over-counts shared pages).
fn scan_processes() -> io::Result<Vec<Process>> {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut processes = Vec::new();
    // SAFETY: plain Win32 calls on a snapshot and process handles that are closed below;
    // every struct is zeroed and given its size before use.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let pid = entry.th32ProcessID;
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !handle.is_null() && !same_session(pid) {
                CloseHandle(handle);
            } else if !handle.is_null() {
                let (mut created, mut x, mut y, mut z): (FILETIME, FILETIME, FILETIME, FILETIME) =
                    (zeroed(), zeroed(), zeroed(), zeroed());
                let mut counters: PROCESS_MEMORY_COUNTERS_EX2 = zeroed();
                counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
                if GetProcessTimes(handle, &mut created, &mut x, &mut y, &mut z) != 0
                    && K32GetProcessMemoryInfo(
                        handle,
                        (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(),
                        counters.cb,
                    ) != 0
                {
                    let rss = match counters.PrivateWorkingSetSize {
                        0 => counters.WorkingSetSize,
                        private => private,
                    } as u64;
                    let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                    processes.push(Process {
                        id: ProcessId {
                            pid,
                            start_time: (u64::from(created.dwHighDateTime) << 32)
                                | u64::from(created.dwLowDateTime),
                        },
                        name: String::from_utf16_lossy(&entry.szExeFile[..len]),
                        rss,
                        detail: None,
                    });
                }
                CloseHandle(handle);
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    Ok(processes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs only on Windows (CI): our own process must show up with real memory.
    /// A real window on a thread with a message loop: it is listed (with this program's
    /// ID, and no title read), a polite close destroys it, and it is gone afterwards.
    #[test]
    fn a_real_window_is_listed_and_closes_politely() {
        use crate::winhelper::Os;
        use std::sync::mpsc;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, GetMessageW, MSG, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title: Vec<u16> = "agorpa test window\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                10,
                10,
                200,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            tx.send(hwnd as u64).unwrap();
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        });
        let id = rx.recv().unwrap();
        assert_ne!(id, 0, "window not created");
        let listed = windows_list_except(0);
        let mine = listed.iter().find(|w| w.id == id);
        let mine = mine.unwrap_or_else(|| panic!("window not listed among {}", listed.len()));
        assert_eq!(mine.pid, std::process::id());
        assert!(mine.app.contains("agorpad"), "{}", mine.app);
        assert!(WinOs.exists(id));
        WinOs.post_close(id);
        for _ in 0..50 {
            if !WinOs.exists(id) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!WinOs.exists(id), "window did not close");
        drop(thread); // the loop ends with the process
    }

    #[test]
    fn processes_have_the_figures_the_trial_needs() {
        let procs = processes(Path::new(""));
        let me = procs.iter().find(|p| p.pid == std::process::id());
        let me = me.expect("own process listed");
        assert!(me.ram > 1 << 20 && me.start > 0 && me.ppid > 0, "{me:?}");
        assert!(me.name.to_lowercase().contains("agorpad"), "{}", me.name);
        // Children are found through their parent, once, and a stranger is not.
        let start = me.start;
        let child = Proc {
            pid: 1,
            ppid: me.pid,
            start: start + 1,
            ..Proc::default()
        };
        let stale = Proc {
            pid: 2,
            ppid: me.pid,
            start: start - 1,
            ..Proc::default()
        };
        let all = [me.clone(), child, stale];
        let apps = members(
            Path::new(""),
            &all,
            &[(me.pid, "x.exe.desktop".into())],
            false,
        );
        let pids = &apps["x.exe.desktop"].pids;
        assert!(
            pids.contains(&1) && !pids.contains(&2) && pids.contains(&me.pid),
            "{pids:?}"
        );
    }

    #[test]
    fn audio_sessions_can_be_asked() {
        // A runner may have no sound device: that is "nobody playing", not "cannot ask".
        let playing = audio().expect("the audio session API could not be asked");
        assert!(!playing.contains(&std::process::id()), "{playing:?}");
    }

    #[test]
    fn names_come_from_the_version_resource() {
        let dir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let (description, _) = version_strings(&format!(r"{dir}\System32\kernel32.dll"));
        assert!(
            description.is_some_and(|d| !d.trim().is_empty()),
            "no FileDescription"
        );
        let procs = scan_processes().unwrap();
        let mut namer = Namer::new(Paths::default());
        assert!(namer.update(&procs) > 0);
        let me = procs
            .iter()
            .find(|p| p.id.pid == std::process::id())
            .unwrap();
        let named = namer.get(me.id).expect("own process named");
        assert!(!named.name.trim().is_empty());
        assert_eq!(
            namer.key(me.id).unwrap(),
            crate::winhelper::app_id_from_exe(&me.name)
        );
        namer.set_user_names(HashMap::from([(namer.key(me.id).unwrap(), "Mine".into())]));
        assert_eq!(namer.get(me.id).unwrap().name, "Mine");
    }

    #[test]
    fn memory_snapshot_is_sane() {
        let m = read_snapshot(Path::new("")).unwrap();
        assert!(
            m.total > 1 << 30 && m.available > 0 && m.available <= m.total,
            "{m:?}"
        );
    }

    #[test]
    fn scan_finds_this_process_with_memory() {
        let found = Scanner::default().scan(Path::new("")).unwrap();
        let me = found.iter().find(|p| p.id.pid == std::process::id());
        let me = me.expect("own process listed");
        assert!(me.rss > 1 << 20, "rss was {} bytes", me.rss);
        assert!(me.id.start_time > 0);
        assert!(
            me.name.to_lowercase().contains("agorpad"),
            "name was {}",
            me.name
        );
    }
}

/// Names programs by their version resource, cached per program file (the path is
/// never logged or kept past the cache key).
pub struct Namer {
    pub use_rules: bool,
    /// pid -> (start time, program file name, its name)
    seen: HashMap<u32, (u64, String, Named)>,
    /// Program path -> (plain name). Looked up once per path.
    by_path: HashMap<String, String>,
    user_names: HashMap<String, String>,
}

impl Namer {
    pub fn new(_paths: Paths) -> Namer {
        Namer {
            use_rules: false,
            seen: HashMap::new(),
            by_path: HashMap::new(),
            user_names: HashMap::new(),
        }
    }

    pub fn load_index(&mut self) -> usize {
        0
    }

    /// Learns every process not seen before; returns how many it learned.
    pub fn update(&mut self, processes: &[Process]) -> usize {
        let alive: HashSet<u32> = processes.iter().map(|p| p.id.pid).collect();
        self.seen.retain(|pid, _| alive.contains(pid));
        let mut learned = 0;
        for p in processes {
            if self
                .seen
                .get(&p.id.pid)
                .is_some_and(|(s, ..)| *s == p.id.start_time)
            {
                continue;
            }
            let exe = p.name.clone();
            if let Some(path) = full_path(p.id.pid) {
                let id = crate::winhelper::app_id_from_exe(&exe);
                let name = self.by_path.entry(path.clone()).or_insert_with(|| {
                    let (description, product) = version_strings(&path);
                    crate::winhelper::friendly_name(
                        description.as_deref(),
                        product.as_deref(),
                        &exe,
                    )
                });
                if let Ok(mut names) = app_names().lock() {
                    names.insert(id, name.clone());
                }
            }
            let named = self.name_of(&exe);
            self.seen.insert(p.id.pid, (p.id.start_time, exe, named));
            learned += 1;
        }
        learned
    }

    fn name_of(&self, exe: &str) -> Named {
        let key = crate::winhelper::app_id_from_exe(exe);
        match self.user_names.get(&key) {
            Some(name) => Named {
                name: name.clone(),
                source: Source::User,
            },
            None => Named {
                name: launcher_name(&Paths::default(), &key).unwrap_or_else(|| exe.to_owned()),
                source: Source::App,
            },
        }
    }

    fn entry(&self, id: ProcessId) -> Option<&(u64, String, Named)> {
        self.seen.get(&id.pid).filter(|e| e.0 == id.start_time)
    }

    pub fn get(&self, id: ProcessId) -> Option<&Named> {
        self.entry(id).map(|e| &e.2)
    }

    pub fn program(&self, id: ProcessId) -> Option<&str> {
        self.entry(id).map(|e| e.1.as_str())
    }

    pub fn set_user_names(&mut self, names: HashMap<String, String>) {
        self.user_names = names;
        let exes: Vec<(u32, String)> = self.seen.iter().map(|(p, e)| (*p, e.1.clone())).collect();
        for (pid, exe) in exes {
            let named = self.name_of(&exe);
            if let Some(e) = self.seen.get_mut(&pid) {
                e.2 = named;
            }
        }
    }

    /// What a user-given name for this program is saved under.
    pub fn key(&self, id: ProcessId) -> Option<String> {
        self.entry(id)
            .map(|e| crate::winhelper::app_id_from_exe(&e.1))
    }

    pub fn forget(&mut self, id: ProcessId) {
        self.seen.remove(&id.pid);
    }
}

/// The real Windows calls behind `winhelper::Os`.
pub struct WinOs;

impl crate::winhelper::Os for WinOs {
    fn windows(&self) -> Vec<crate::winhelper::WinInfo> {
        windows_list()
    }

    fn foreground(&self) -> Option<u64> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GA_ROOTOWNER, GetAncestor, GetForegroundWindow,
        };
        // SAFETY: no arguments; returns a handle or null.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return None;
        }
        // A dialog in front belongs to its main window, which then counts as in front.
        // SAFETY: a stale handle just gives null.
        let root = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) };
        Some(if root.is_null() { hwnd } else { root } as u64)
    }

    fn disabled(&self, id: u64) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        // SAFETY: a stale handle just gives 0, which also means "leave it alone".
        unsafe { IsWindowEnabled(id as _) == 0 }
    }

    fn identity_ok(&self, window: &crate::winhelper::WinInfo) -> bool {
        // Read afresh at the moment of a close (rare), so no cache can go stale.
        full_path(window.pid).is_some_and(|path| {
            let (description, product) = version_strings(&path);
            crate::winhelper::identity_ok(&window.app, description.as_deref(), product.as_deref())
        })
    }

    fn post_close(&self, id: u64) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        // SAFETY: posting a message to a handle that may be stale is harmless; Windows checks it.
        unsafe { PostMessageW(id as _, WM_CLOSE, 0, 0) };
    }

    fn exists(&self, id: u64) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
        // SAFETY: as above.
        unsafe { IsWindow(id as _) != 0 }
    }
}

/// The full path of a process's program, if it can be opened.
pub fn exe_path(pid: u32) -> Option<PathBuf> {
    full_path(pid).map(PathBuf::from)
}

/// The program file name of a process, if it can be opened.
fn exe_name(pid: u32) -> Option<String> {
    full_path(pid).map(|p| p.rsplit('\\').next().unwrap_or_default().to_owned())
}

fn full_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    // SAFETY: a handle opened, used with a buffer whose size is passed, and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(handle);
        let path = String::from_utf16_lossy(buf.get(..len as usize)?);
        ok.then_some(path)
    }
}

fn class_name(hwnd: windows_sys::Win32::Foundation::HWND) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buf = [0u16; 256];
    // SAFETY: the buffer length is passed.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// The process behind a window. A Store app's window belongs to ApplicationFrameHost; the
/// app itself is the process of a child window.
fn real_pid(hwnd: windows_sys::Win32::Foundation::HWND, frame_pid: u32) -> u32 {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetWindowThreadProcessId};
    use windows_sys::core::BOOL;
    if class_name(hwnd) != "ApplicationFrameWindow" {
        return frame_pid;
    }
    struct Find {
        frame: u32,
        found: u32,
    }
    unsafe extern "system" fn each(child: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is the `Find` below, alive for the whole enumeration.
        let find = unsafe { &mut *(lparam as *mut Find) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(child, &mut pid) };
        if pid != 0 && pid != find.frame {
            find.found = pid;
            return 0;
        }
        1
    }
    let mut find = Find {
        frame: frame_pid,
        found: 0,
    };
    // SAFETY: the callback only touches `find`, which outlives the call.
    unsafe { EnumChildWindows(hwnd, Some(each), &mut find as *mut Find as LPARAM) };
    if find.found != 0 { find.found } else { 0 }
}

fn windows_list() -> Vec<crate::winhelper::WinInfo> {
    windows_list_except(std::process::id())
}

fn windows_list_except(me: u32) -> Vec<crate::winhelper::WinInfo> {
    use crate::winhelper::{WinInfo, app_id_from_exe};
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
        GetWindowThreadProcessId, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::BOOL;

    unsafe extern "system" fn each(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is the Vec below, alive for the whole enumeration.
        unsafe { (*(lparam as *mut Vec<HWND>)).push(hwnd) };
        1
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `all`.
    unsafe { EnumWindows(Some(each), &mut all as *mut Vec<HWND> as LPARAM) };

    let mut out = Vec::new();
    for hwnd in all {
        // SAFETY: plain queries on a handle that may have gone; each returns a value or fails.
        let ordinary = unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&mut cloaked as *mut u32).cast(),
                4,
            );
            IsWindowVisible(hwnd) != 0
                && GetWindow(hwnd, GW_OWNER).is_null()
                && (ex & WS_EX_TOOLWINDOW == 0 || ex & WS_EX_APPWINDOW != 0)
                && cloaked == 0
                // Only whether there is a title (never what it says): untitled windows are plumbing.
                && GetWindowTextLengthW(hwnd) > 0
        };
        if !ordinary
            || matches!(
                class_name(hwnd).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            )
        {
            continue;
        }
        let mut frame_pid = 0;
        // SAFETY: out-pointer to a local.
        unsafe { GetWindowThreadProcessId(hwnd, &mut frame_pid) };
        let pid = real_pid(hwnd, frame_pid);
        if pid == 0 || pid == me {
            continue;
        }
        let Some(exe) = exe_name(pid) else { continue };
        out.push(WinInfo {
            id: hwnd as u64,
            pid,
            app: app_id_from_exe(&exe),
        });
    }
    out
}
