//! Process memory/CPU stats and window show/hide, using plain Win32 calls.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default)]
pub struct Stats {
    pub own_bytes: u64,
    pub own_cpu: f32,
    pub ollama_bytes: u64,
    pub ollama_cpu: f32,
    pub ollama_running: bool,
    pub ram_total: u64,
    pub ram_avail: u64,
}

pub struct Meter {
    pub stats: Stats,
    last: Option<Instant>,
    prev: Option<(Instant, u64, u64)>,
}

impl Meter {
    pub fn new() -> Self {
        let mut m = Self { stats: Stats::default(), last: None, prev: None };
        m.refresh();
        m
    }

    /// Called from the UI frame. Refreshes at most every 2 s and never wakes
    /// the app on its own, so an idle window costs nothing.
    pub fn maybe_refresh(&mut self) {
        if self.last.map(|t| t.elapsed() >= Duration::from_secs(2)).unwrap_or(true) {
            self.refresh();
        }
    }

    pub fn refresh(&mut self) {
        let (own_bytes, own_t) = imp::own();
        let (ollama_bytes, ollama_t, ollama_running) = imp::ollama();
        let (ram_total, ram_avail) = imp::memory();
        let now = Instant::now();
        let (mut own_cpu, mut ollama_cpu) = (0.0, 0.0);
        if let Some((t, po, pol)) = self.prev {
            let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
            let wall = now.duration_since(t).as_secs_f64() * 1e7 * cpus; // 100 ns units
            if wall > 0.0 {
                own_cpu = (own_t.saturating_sub(po) as f64 / wall * 100.0) as f32;
                ollama_cpu = (ollama_t.saturating_sub(pol) as f64 / wall * 100.0) as f32;
            }
        }
        self.prev = Some((now, own_t, ollama_t));
        self.last = Some(now);
        self.stats = Stats { own_bytes, own_cpu, ollama_bytes, ollama_cpu, ollama_running, ram_total, ram_avail };
    }
}

pub fn memory() -> (u64, u64) {
    imp::memory()
}

pub fn show_window(hwnd: isize) {
    imp::show(hwnd)
}

pub fn hide_window(hwnd: isize) {
    imp::hide(hwnd)
}

/// Hands Lantern's idle pages back to Windows so models can use the RAM.
/// Pages come back on demand when the window is used again.
pub fn trim_memory() {
    imp::trim()
}

#[cfg(windows)]
mod imp {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    fn ft(f: FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
    }

    unsafe fn proc_stats(h: HANDLE) -> (u64, u64) {
        let mut pmc: PROCESS_MEMORY_COUNTERS = zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let mem = if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 { pmc.WorkingSetSize as u64 } else { 0 };
        let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) =
            (zeroed(), zeroed(), zeroed(), zeroed());
        let cpu = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 { ft(k) + ft(u) } else { 0 };
        (mem, cpu)
    }

    pub fn own() -> (u64, u64) {
        unsafe { proc_stats(GetCurrentProcess()) }
    }

    /// Sums Ollama's processes: the server, tray app and its `llama-server` model runners.
    pub fn ollama() -> (u64, u64, bool) {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return (0, 0, false);
            }
            let mut e: PROCESSENTRY32W = zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let (mut mem, mut cpu, mut found) = (0, 0, false);
            if Process32FirstW(snap, &mut e) != 0 {
                loop {
                    let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                    let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_ascii_lowercase();
                    if name.starts_with("ollama") || name.starts_with("llama-server") {
                        found = true;
                        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                        if !h.is_null() {
                            let (m, c) = proc_stats(h);
                            mem += m;
                            cpu += c;
                            CloseHandle(h);
                        }
                    }
                    if Process32NextW(snap, &mut e) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            (mem, cpu, found)
        }
    }

    pub fn memory() -> (u64, u64) {
        unsafe {
            let mut m: MEMORYSTATUSEX = zeroed();
            m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) != 0 {
                (m.ullTotalPhys, m.ullAvailPhys)
            } else {
                (0, 0)
            }
        }
    }

    pub fn show(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        unsafe {
            let h = hwnd as *mut core::ffi::c_void;
            ShowWindow(h, SW_SHOW);
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            SetForegroundWindow(h);
        }
    }

    pub fn hide(hwnd: isize) {
        if hwnd != 0 {
            unsafe {
                ShowWindow(hwnd as *mut core::ffi::c_void, SW_HIDE);
            }
        }
    }

    pub fn trim() {
        unsafe {
            K32EmptyWorkingSet(GetCurrentProcess());
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn own() -> (u64, u64) {
        (0, 0)
    }
    pub fn ollama() -> (u64, u64, bool) {
        (0, 0, false)
    }
    pub fn memory() -> (u64, u64) {
        (0, 0)
    }
    pub fn show(_: isize) {}
    pub fn hide(_: isize) {}
    pub fn trim() {}
}
