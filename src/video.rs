//! Video playback in a sandbox.
//!
//! Lantern downloads the video (through Tor) and pipes the bytes into a copy of
//! itself started with `--video-helper`. That helper runs in an AppContainer
//! (no network, no access to the user's files), inside a job object (cannot
//! start programs, capped memory, killed with Lantern) and decodes with
//! Windows Media Foundation. It plays the sound itself and sends back only
//! small raw pictures. Nothing is written to disk.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const HELPER_ARG: &str = "--video-helper";
/// Largest video Lantern will download.
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// Pictures are scaled down to fit this before they leave the helper.
const MAX_W: u32 = 854;
const MAX_H: u32 = 480;

// ---------------------------------------------------------------- protocol
// Every message is [kind: u8][length: u32 LE][payload].

mod to_helper {
    pub const DATA: u8 = 1;
    pub const END: u8 = 2;
    pub const TOTAL: u8 = 3;
    pub const PLAY: u8 = 4;
    pub const PAUSE: u8 = 5;
    pub const SEEK: u8 = 6;
    pub const VOLUME: u8 = 7;
    pub const FAIL: u8 = 8;
}

mod from_helper {
    pub const FRAME: u8 = 1;
    pub const STATUS: u8 = 2;
    pub const ERROR: u8 = 3;
}

fn write_msg(w: &mut impl Write, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&head)?;
    w.write_all(payload)?;
    w.flush()
}

fn read_msg(r: &mut impl Read, max: usize) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > max {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "message too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok((head[0], buf))
}

fn f64_at(b: &[u8], i: usize) -> f64 {
    b.get(i..i + 8).map(|s| f64::from_le_bytes(s.try_into().unwrap())).unwrap_or(0.0)
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}

/// What the first bytes say the file is. Names and server headers are not trusted.
pub fn sniff(head: &[u8]) -> Option<&'static str> {
    if head.len() >= 4 && head[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Some("video/webm");
    }
    if head.len() >= 8 {
        let atom = &head[4..8];
        if atom == b"ftyp" || atom == b"moov" || atom == b"mdat" || atom == b"wide" || atom == b"free" {
            return Some("video/mp4");
        }
    }
    None
}

// ---------------------------------------------------------------- player (Lantern side)

#[derive(Clone, Default)]
pub struct Status {
    pub duration: f64,
    pub position: f64,
    pub paused: bool,
    pub ended: bool,
    pub waiting: bool,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    /// Set when the download has finished.
    pub complete: bool,
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct Shared {
    status: Status,
    frame: Option<Frame>,
    frame_seq: u64,
}

enum Out {
    Msg(u8, Vec<u8>),
}

/// One playing video. Dropping it stops the download and kills the helper.
pub struct Player {
    shared: Arc<Mutex<Shared>>,
    tx: Sender<Out>,
    stop: Arc<AtomicBool>,
    seen_seq: u64,
    _helper: Helper,
}

/// Where the bytes come from.
pub type Source = Box<dyn FnOnce(&dyn Fn(Option<u64>), &dyn Fn(&[u8]) -> bool) -> Result<(), String> + Send>;

impl Player {
    /// Starts the sandboxed helper and feeds it from `source`, which calls the
    /// first closure with the size (if known) and the second with each chunk
    /// (it returns false when playback was closed).
    pub fn start(source: Source, repaint: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let helper = Helper::spawn()?;
        let shared = Arc::new(Mutex::new(Shared { status: Status { paused: false, ..Default::default() }, frame: None, frame_seq: 0 }));
        let stop = Arc::new(AtomicBool::new(false));
        let repaint = Arc::new(repaint);
        let (tx, rx) = mpsc::channel::<Out>();

        // Writer: the only thread that touches the helper's stdin.
        let mut stdin = helper.stdin.try_clone().map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            for Out::Msg(kind, payload) in rx {
                if write_msg(&mut stdin, kind, &payload).is_err() {
                    break;
                }
            }
        });

        // Reader: pictures and status from the helper.
        let mut stdout = helper.stdout.try_clone().map_err(|e| e.to_string())?;
        let sh = shared.clone();
        let rp = repaint.clone();
        std::thread::spawn(move || {
            let max = (MAX_W * MAX_H * 4 + 64) as usize;
            while let Ok((kind, b)) = read_msg(&mut stdout, max) {
                let mut s = sh.lock().unwrap();
                match kind {
                    from_helper::FRAME => {
                        let (w, h) = (u32_at(&b, 0), u32_at(&b, 4));
                        let px = &b[8.min(b.len())..];
                        if w > 0 && h > 0 && w <= MAX_W && h <= MAX_H && px.len() == (w * h * 4) as usize {
                            let mut rgba = px.to_vec();
                            for p in rgba.chunks_exact_mut(4) {
                                p.swap(0, 2);
                                p[3] = 255;
                            }
                            s.frame = Some(Frame { width: w, height: h, rgba });
                            s.frame_seq += 1;
                        }
                    }
                    from_helper::STATUS => {
                        s.status.duration = f64_at(&b, 0);
                        s.status.position = f64_at(&b, 8);
                        s.status.paused = b.get(16) == Some(&1);
                        s.status.ended = b.get(17) == Some(&1);
                        s.status.waiting = b.get(18) == Some(&1);
                    }
                    from_helper::ERROR => {
                        if s.status.error.is_none() {
                            s.status.error = Some(String::from_utf8_lossy(&b).chars().take(300).collect());
                        }
                    }
                    _ => {}
                }
                drop(s);
                rp();
            }
            let mut s = sh.lock().unwrap();
            if s.status.error.is_none() && !s.status.ended {
                s.status.error = Some("The video player stopped unexpectedly.".into());
            }
            drop(s);
            rp();
        });

        // Downloader.
        let sh = shared.clone();
        let tx2 = tx.clone();
        let st = stop.clone();
        std::thread::spawn(move || {
            let sent = std::cell::Cell::new(0u64);
            let checked = std::cell::Cell::new(false);
            let head = std::cell::RefCell::new(Vec::new());
            let fail = std::cell::RefCell::new(None::<String>);
            let on_total = |t: Option<u64>| {
                sh.lock().unwrap().status.total = t;
                let _ = tx2.send(Out::Msg(to_helper::TOTAL, t.unwrap_or(u64::MAX).to_le_bytes().to_vec()));
            };
            let on_chunk = |c: &[u8]| -> bool {
                if st.load(Ordering::Relaxed) {
                    return false;
                }
                let data = if checked.get() {
                    c.to_vec()
                } else {
                    // Hold the first bytes back until the file type is known.
                    head.borrow_mut().extend_from_slice(c);
                    if head.borrow().len() < 16 {
                        return true;
                    }
                    match sniff(&head.borrow()) {
                        Some("video/mp4") => {}
                        Some(_) => {
                            *fail.borrow_mut() = Some("WebM videos can't be played yet; only MP4 can.".into());
                            return false;
                        }
                        None => {
                            *fail.borrow_mut() = Some("This is not an MP4 video, so it was not played.".into());
                            return false;
                        }
                    }
                    checked.set(true);
                    std::mem::take(&mut *head.borrow_mut())
                };
                let n = sent.get() + data.len() as u64;
                if n > MAX_BYTES {
                    *fail.borrow_mut() = Some(format!("The video is larger than {} MB.", MAX_BYTES / 1_048_576));
                    return false;
                }
                sent.set(n);
                sh.lock().unwrap().status.downloaded = n;
                tx2.send(Out::Msg(to_helper::DATA, data)).is_ok()
            };
            let res = source(&on_total, &on_chunk);
            if st.load(Ordering::Relaxed) {
                return;
            }
            let err = fail.borrow_mut().take().or(res.err());
            let mut s = sh.lock().unwrap();
            match err {
                Some(e) => {
                    s.status.error.get_or_insert(e);
                    let _ = tx2.send(Out::Msg(to_helper::FAIL, Vec::new()));
                }
                None => {
                    if !checked.get() {
                        // Shorter than 16 bytes in total.
                        s.status.error.get_or_insert("The video is empty or broken.".into());
                    }
                    s.status.complete = true;
                    let _ = tx2.send(Out::Msg(to_helper::END, Vec::new()));
                }
            }
        });

        let _ = tx.send(Out::Msg(to_helper::PLAY, Vec::new()));
        Ok(Self { shared, tx, stop, seen_seq: 0, _helper: helper })
    }

    pub fn status(&self) -> Status {
        self.shared.lock().unwrap().status.clone()
    }

    /// The newest picture, if it changed since the last call.
    pub fn take_frame(&mut self) -> Option<Frame> {
        let mut s = self.shared.lock().unwrap();
        if s.frame_seq == self.seen_seq {
            return None;
        }
        self.seen_seq = s.frame_seq;
        s.frame.take()
    }

    pub fn play(&self) {
        let _ = self.tx.send(Out::Msg(to_helper::PLAY, Vec::new()));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Out::Msg(to_helper::PAUSE, Vec::new()));
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(Out::Msg(to_helper::SEEK, secs.max(0.0).to_le_bytes().to_vec()));
    }

    /// 0.0 to 1.0.
    pub fn set_volume(&self, v: f64) {
        let _ = self.tx.send(Out::Msg(to_helper::VOLUME, v.clamp(0.0, 1.0).to_le_bytes().to_vec()));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- sandbox

struct Helper {
    stdin: std::fs::File,
    stdout: std::fs::File,
    #[cfg(windows)]
    job: isize,
    #[cfg(windows)]
    process: isize,
}

#[cfg(windows)]
impl Drop for Helper {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        unsafe {
            TerminateJobObject(self.job as _, 1);
            // Its files are only free to delete once it has really exited.
            WaitForSingleObject(self.process as _, 3000);
            CloseHandle(self.job as _);
            CloseHandle(self.process as _);
        }
        wipe_container_folder();
    }
}

/// Windows gives the sandbox its own folder, where graphics drivers leave shader
/// caches. Nothing from the video is stored there, but nothing should stay at all.
#[cfg(windows)]
fn wipe_container_folder() {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else { return };
    let ac = std::path::Path::new(&base).join("Packages").join(CONTAINER.to_lowercase()).join("AC");
    let Ok(entries) = std::fs::read_dir(&ac) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            // Keep the standard subfolders Windows created, but empty them.
            if let Ok(inner) = std::fs::read_dir(&p) {
                for f in inner.flatten() {
                    let fp = f.path();
                    let _ = if fp.is_dir() { std::fs::remove_dir_all(&fp) } else { std::fs::remove_file(&fp) };
                }
            }
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// The exe to start as the helper: Lantern itself (tests run from target\…\deps).
fn helper_exe() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.starts_with("lantern-") {
        if let Some(p) = exe.parent().and_then(|d| d.parent()).map(|d| d.join("lantern.exe")) {
            return Ok(p);
        }
    }
    Ok(exe)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
const CONTAINER: &str = "Lantern.VideoDecoder";

/// The AppContainer's identity, creating the profile the first time.
#[cfg(windows)]
unsafe fn container_sid() -> Result<windows_sys::Win32::Security::PSID, String> {
    use windows_sys::Win32::Security::Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName};
    let name = wide(CONTAINER);
    let display = wide("Lantern video decoder");
    let mut sid = std::ptr::null_mut();
    let hr = CreateAppContainerProfile(name.as_ptr(), display.as_ptr(), display.as_ptr(), std::ptr::null(), 0, &mut sid);
    if hr >= 0 {
        return Ok(sid);
    }
    let hr = DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid);
    if hr >= 0 {
        Ok(sid)
    } else {
        Err(format!("Could not set up the video sandbox (0x{:08x}).", hr as u32))
    }
}

/// Lets the sandbox read and run Lantern's exe, and nothing else of the user's.
#[cfg(windows)]
unsafe fn grant_exe(exe: &std::path::Path, sid: windows_sys::Win32::Security::PSID) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, GENERIC_EXECUTE, GENERIC_READ};
    use windows_sys::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS, SE_FILE_OBJECT,
        TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, NO_INHERITANCE};
    let path = wide(&exe.to_string_lossy());
    let mut old: *mut ACL = std::ptr::null_mut();
    let mut sd = std::ptr::null_mut();
    if GetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), &mut old, std::ptr::null_mut(), &mut sd)
        != ERROR_SUCCESS
    {
        return Err("Could not read the app's file permissions.".into());
    }
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_READ | GENERIC_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid as *mut u16,
        },
    };
    let mut new: *mut ACL = std::ptr::null_mut();
    let r = SetEntriesInAclW(1, &ea, old, &mut new);
    let ok = r == ERROR_SUCCESS
        && SetNamedSecurityInfoW(path.as_ptr() as *mut u16, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), new, std::ptr::null())
            == ERROR_SUCCESS;
    if !new.is_null() {
        LocalFree(new as _);
    }
    LocalFree(sd as _);
    if ok {
        Ok(())
    } else {
        Err("Could not let the video sandbox start.".into())
    }
}

#[cfg(windows)]
impl Helper {
    fn spawn() -> Result<Self, String> {
        Self::spawn_with(HELPER_ARG, "")
    }

    fn spawn_with(arg: &str, extra: &str) -> Result<Self, String> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, TRUE};
        use windows_sys::Win32::Security::{SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES};
        use windows_sys::Win32::System::JobObjects::*;
        use windows_sys::Win32::System::Pipes::CreatePipe;
        use windows_sys::Win32::System::Threading::*;

        let exe = helper_exe()?;
        unsafe {
            let sid = container_sid()?;
            grant_exe(&exe, sid)?;

            let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: TRUE };
            let (mut in_r, mut in_w, mut out_r, mut out_w): (HANDLE, HANDLE, HANDLE, HANDLE) =
                (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            if CreatePipe(&mut in_r, &mut in_w, &sa, 1 << 20) == 0 || CreatePipe(&mut out_r, &mut out_w, &sa, 1 << 20) == 0 {
                return Err("Could not create pipes for the video player.".into());
            }
            SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);

            // Only the two pipe ends are inherited, and no capabilities: no network.
            let caps = SECURITY_CAPABILITIES { AppContainerSid: sid, Capabilities: std::ptr::null_mut(), CapabilityCount: 0, Reserved: 0 };
            let handles = [in_r, out_w];
            // Tests can compare with an unsandboxed helper to tell sandbox problems from decoder ones.
            let sandbox = !(cfg!(test) && std::env::var_os("LANTERN_VIDEO_NO_SANDBOX").is_some());
            let mut size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 2, 0, &mut size);
            let mut buf = vec![0u8; size];
            let list = buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
            if InitializeProcThreadAttributeList(list, 2, 0, &mut size) == 0
                || sandbox
                    && UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize, &caps as *const _ as _, std::mem::size_of::<SECURITY_CAPABILITIES>(), std::ptr::null_mut(), std::ptr::null())
                        == 0
                || UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, handles.as_ptr() as _, std::mem::size_of_val(&handles), std::ptr::null_mut(), std::ptr::null())
                    == 0
            {
                return Err("Could not configure the video sandbox.".into());
            }

            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = in_r;
            si.StartupInfo.hStdOutput = out_w;
            si.StartupInfo.hStdError = std::ptr::null_mut();
            si.lpAttributeList = list;
            let mut cmd = wide(&format!("\"{}\" {arg} \"{extra}\"", exe.display()));
            let app = wide(&exe.to_string_lossy());
            let cwd = wide(&std::env::var("SystemRoot").map(|r| format!("{r}\\System32")).unwrap_or_else(|_| "C:\\Windows\\System32".into()));
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let created = CreateProcessW(
                app.as_ptr(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                TRUE,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_SUSPENDED,
                std::ptr::null(),
                cwd.as_ptr(),
                &si.StartupInfo,
                &mut pi,
            );
            DeleteProcThreadAttributeList(list);
            CloseHandle(in_r);
            CloseHandle(out_w);
            if created == 0 {
                CloseHandle(in_w);
                CloseHandle(out_r);
                return Err(format!("Could not start the video player ({}).", std::io::Error::last_os_error()));
            }

            // One process, limited memory, no clipboard or desktop, gone when Lantern goes.
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            info.BasicLimitInformation.ActiveProcessLimit = 1;
            info.ProcessMemoryLimit = 768 * 1024 * 1024;
            let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                    | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                    | JOB_OBJECT_UILIMIT_EXITWINDOWS
                    | JOB_OBJECT_UILIMIT_GLOBALATOMS
                    | JOB_OBJECT_UILIMIT_HANDLES
                    | JOB_OBJECT_UILIMIT_READCLIPBOARD
                    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
            };
            let limited = !job.is_null()
                && SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info) as u32) != 0
                && SetInformationJobObject(job, JobObjectBasicUIRestrictions, &ui as *const _ as _, std::mem::size_of_val(&ui) as u32) != 0
                && AssignProcessToJobObject(job, pi.hProcess) != 0;
            if !limited {
                TerminateProcess(pi.hProcess, 1);
                for h in [pi.hProcess, pi.hThread, in_w, out_r, job] {
                    if !h.is_null() {
                        CloseHandle(h);
                    }
                }
                return Err("Could not limit the video player, so it was not started.".into());
            }
            ResumeThread(pi.hThread);
            CloseHandle(pi.hThread);
            Ok(Self {
                stdin: std::fs::File::from_raw_handle(in_w as _),
                stdout: std::fs::File::from_raw_handle(out_r as _),
                job: job as isize,
                process: pi.hProcess as isize,
            })
        }
    }
}

#[cfg(not(windows))]
impl Helper {
    fn spawn() -> Result<Self, String> {
        Err("Video playback needs Windows.".into())
    }
}

// ---------------------------------------------------------------- helper (inside the sandbox)

/// Starts a sandboxed process that only reports what it was able to do (for tests).
pub const PROBE_ARG: &str = "--sandbox-probe";

/// Tries to read `path`, reach the internet and start a program, and prints the outcome.
pub fn probe_main(path: &str) -> ! {
    let file = match std::fs::read(path) {
        Ok(_) => "file: READ",
        Err(_) => "file: blocked",
    };
    let addr: std::net::SocketAddr = "1.1.1.1:443".parse().unwrap();
    let network = match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
        Ok(_) => "network: CONNECTED",
        Err(_) => "network: blocked",
    };
    let program = match std::process::Command::new("C:\\Windows\\System32\\cmd.exe").args(["/C", "exit"]).spawn() {
        Ok(mut c) => {
            let _ = c.kill();
            "program: STARTED"
        }
        Err(_) => "program: blocked",
    };
    println!("{file}\n{network}\n{program}");
    std::process::exit(0)
}

/// Entry point of the sandboxed decoder. Never returns.
pub fn helper_main() -> ! {
    #[cfg(windows)]
    let code = match decoder::run() {
        Ok(()) => 0,
        Err(e) => {
            let mut out = std::io::stdout().lock();
            let _ = write_msg(&mut out, from_helper::ERROR, e.as_bytes());
            1
        }
    };
    #[cfg(not(windows))]
    let code = 1;
    std::process::exit(code)
}

/// Bytes received so far, shared between the stdin reader and Media Foundation.
struct Buffer {
    bytes: Vec<u8>,
    total: Option<u64>,
    done: bool,
}

struct Incoming {
    buf: Mutex<Buffer>,
    cv: Condvar,
}

impl Incoming {
    /// Copies bytes at `pos`, waiting until the whole range has arrived (like a
    /// file read: Media Foundation takes a short read as the end of the file).
    /// Returns fewer bytes only at the real end of the data.
    fn read_at(&self, pos: u64, out: &mut [u8]) -> usize {
        let mut b = self.buf.lock().unwrap();
        loop {
            let end = b.total.unwrap_or(u64::MAX);
            let want_to = (pos + out.len() as u64).min(end);
            let have = b.bytes.len() as u64;
            if have >= want_to || b.done {
                if pos >= have {
                    return 0;
                }
                let n = (have.min(want_to) - pos) as usize;
                out[..n].copy_from_slice(&b.bytes[pos as usize..pos as usize + n]);
                return n;
            }
            b = self.cv.wait(b).unwrap();
        }
    }
}

enum Cmd {
    Play,
    Pause,
    Seek(f64),
    Volume(f64),
}

#[cfg(windows)]
mod decoder {
    use super::*;
    use std::collections::HashMap;
    use windows::core::{implement, IUnknown, Interface, Result as WinResult, BSTR, HRESULT};
    use windows::Win32::Foundation::{BOOL, E_NOTIMPL, RECT};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

    struct SendBox<T>(T);
    unsafe impl<T> Send for SendBox<T> {}
    impl<T> SendBox<T> {
        // A method call makes closures move the whole box, not just the field inside.
        fn into_inner(self) -> T {
            self.0
        }
    }

    #[implement(IMFByteStream)]
    struct Stream {
        inc: Arc<Incoming>,
        pos: Arc<Mutex<u64>>,
        done_reads: Arc<Mutex<HashMap<usize, u32>>>,
    }

    impl Stream {
        /// Claims `cb` bytes at the current position and moves past them.
        fn reserve(&self, cb: u32) -> u64 {
            let mut p = self.pos.lock().unwrap();
            let start = *p;
            *p += cb as u64;
            start
        }

        /// A short read (end of data) moves the position back to where the data ended.
        fn settle(&self, start: u64, cb: u32, n: usize) {
            let mut p = self.pos.lock().unwrap();
            if n < cb as usize && *p == start + cb as u64 {
                *p = start + n as u64;
            }
        }
    }

    impl IMFByteStream_Impl for Stream_Impl {
        fn GetCapabilities(&self) -> WinResult<u32> {
            Ok(MFBYTESTREAM_IS_READABLE | MFBYTESTREAM_IS_SEEKABLE)
        }
        fn GetLength(&self) -> WinResult<u64> {
            let b = self.inc.buf.lock().unwrap();
            Ok(match (b.total, b.done) {
                (_, true) => b.bytes.len() as u64,
                (Some(t), _) => t,
                _ => u64::MAX,
            })
        }
        fn SetLength(&self, _: u64) -> WinResult<()> {
            Err(E_NOTIMPL.into())
        }
        fn GetCurrentPosition(&self) -> WinResult<u64> {
            Ok(*self.pos.lock().unwrap())
        }
        fn SetCurrentPosition(&self, p: u64) -> WinResult<()> {
            *self.pos.lock().unwrap() = p;
            Ok(())
        }
        fn IsEndOfStream(&self) -> WinResult<BOOL> {
            let pos = *self.pos.lock().unwrap();
            let b = self.inc.buf.lock().unwrap();
            let end = match (b.total, b.done) {
                (_, true) => pos >= b.bytes.len() as u64,
                (Some(t), _) => pos >= t,
                _ => false,
            };
            Ok(end.into())
        }
        fn Read(&self, pb: *mut u8, cb: u32, pcbread: *mut u32) -> WinResult<()> {
            let start = self.reserve(cb);
            let out = unsafe { std::slice::from_raw_parts_mut(pb, cb as usize) };
            let n = self.inc.read_at(start, out);
            self.settle(start, cb, n);
            unsafe { *pcbread = n as u32 };
            Ok(())
        }
        fn BeginRead(&self, pb: *mut u8, cb: u32, cb_obj: Option<&IMFAsyncCallback>, state: Option<&IUnknown>) -> WinResult<()> {
            let callback = cb_obj.ok_or(windows::Win32::Foundation::E_POINTER)?;
            let result = unsafe { MFCreateAsyncResult(None, callback, state)? };
            // The position is taken now, in call order, even though the bytes may arrive later.
            let start = self.reserve(cb);
            let job = SendBox((result, pb as usize));
            let (inc, pos, done) = (self.inc.clone(), self.pos.clone(), self.done_reads.clone());
            // Reads can wait for the download, so they never block Media Foundation's own threads.
            std::thread::spawn(move || {
                let (result, pb) = job.into_inner();
                let out = unsafe { std::slice::from_raw_parts_mut(pb as *mut u8, cb as usize) };
                let n = inc.read_at(start, out);
                let mut p = pos.lock().unwrap();
                if n < cb as usize && *p == start + cb as u64 {
                    *p = start + n as u64;
                }
                drop(p);
                done.lock().unwrap().insert(result.as_raw() as usize, n as u32);
                unsafe {
                    let _ = result.SetStatus(HRESULT(0));
                    let _ = MFInvokeCallback(&result);
                }
            });
            Ok(())
        }
        fn EndRead(&self, presult: Option<&IMFAsyncResult>) -> WinResult<u32> {
            let r = presult.ok_or(windows::Win32::Foundation::E_POINTER)?;
            unsafe { r.GetStatus()? };
            Ok(self.done_reads.lock().unwrap().remove(&(r.as_raw() as usize)).unwrap_or(0))
        }
        fn Write(&self, _: *const u8, _: u32) -> WinResult<u32> {
            Err(E_NOTIMPL.into())
        }
        fn BeginWrite(&self, _: *const u8, _: u32, _: Option<&IMFAsyncCallback>, _: Option<&IUnknown>) -> WinResult<()> {
            Err(E_NOTIMPL.into())
        }
        fn EndWrite(&self, _: Option<&IMFAsyncResult>) -> WinResult<u32> {
            Err(E_NOTIMPL.into())
        }
        fn Seek(&self, origin: MFBYTESTREAM_SEEK_ORIGIN, offset: i64, _: u32) -> WinResult<u64> {
            let mut p = self.pos.lock().unwrap();
            let base = if origin == msoCurrent { *p as i64 } else { 0 };
            *p = (base + offset).max(0) as u64;
            Ok(*p)
        }
        fn Flush(&self) -> WinResult<()> {
            Ok(())
        }
        fn Close(&self) -> WinResult<()> {
            Ok(())
        }
    }

    #[implement(IMFMediaEngineNotify)]
    struct Notify {
        tx: Mutex<Sender<(u32, usize, u32)>>,
    }

    impl IMFMediaEngineNotify_Impl for Notify_Impl {
        fn EventNotify(&self, event: u32, p1: usize, p2: u32) -> WinResult<()> {
            let _ = self.tx.lock().unwrap().send((event, p1, p2));
            Ok(())
        }
    }

    fn describe(code: usize, hr: u32) -> String {
        let what = match code {
            1 => "playback was stopped",
            2 => "the download failed",
            3 => "the video could not be decoded",
            4 => "this video format is not supported on this PC",
            _ => "the video could not be played",
        };
        format!("Couldn't play this video: {what} (0x{hr:08x}).")
    }

    pub fn run() -> Result<(), String> {
        let inc = Arc::new(Incoming { buf: Mutex::new(Buffer { bytes: Vec::new(), total: None, done: false }), cv: Condvar::new() });
        let (cmd_tx, cmd_rx): (Sender<Cmd>, Receiver<Cmd>) = mpsc::channel();

        // stdin: video bytes and controls from Lantern.
        let inc2 = inc.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let finish = |inc: &Incoming| {
                inc.buf.lock().unwrap().done = true;
                inc.cv.notify_all();
            };
            while let Ok((kind, b)) = read_msg(&mut stdin, 4 << 20) {
                match kind {
                    to_helper::DATA => {
                        let mut buf = inc2.buf.lock().unwrap();
                        if buf.bytes.len() as u64 + b.len() as u64 > MAX_BYTES {
                            drop(buf);
                            finish(&inc2);
                            continue;
                        }
                        buf.bytes.extend_from_slice(&b);
                        drop(buf);
                        inc2.cv.notify_all();
                    }
                    to_helper::TOTAL => {
                        let t = b.get(..8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).unwrap_or(u64::MAX);
                        inc2.buf.lock().unwrap().total = (t != u64::MAX && t <= MAX_BYTES).then_some(t);
                    }
                    to_helper::END | to_helper::FAIL => finish(&inc2),
                    to_helper::PLAY => drop(cmd_tx.send(Cmd::Play)),
                    to_helper::PAUSE => drop(cmd_tx.send(Cmd::Pause)),
                    to_helper::SEEK => drop(cmd_tx.send(Cmd::Seek(f64_at(&b, 0)))),
                    to_helper::VOLUME => drop(cmd_tx.send(Cmd::Volume(f64_at(&b, 0)))),
                    _ => {}
                }
            }
            // Lantern closed the pipe: it no longer wants this video.
            std::process::exit(0);
        });

        unsafe { decode(inc, cmd_rx) }.map_err(|e| format!("Couldn't play this video ({e})."))
    }

    unsafe fn decode(inc: Arc<Incoming>, cmds: Receiver<Cmd>) -> WinResult<()> {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        let (ev_tx, ev_rx) = mpsc::channel();
        let notify: IMFMediaEngineNotify = Notify { tx: Mutex::new(ev_tx) }.into();
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.unwrap();
        attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
        attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
        let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let engine = factory.CreateInstance(0, &attrs)?;
        let ex: IMFMediaEngineEx = engine.cast()?;
        let stream: IMFByteStream =
            Stream { inc: inc.clone(), pos: Arc::new(Mutex::new(0)), done_reads: Arc::new(Mutex::new(HashMap::new())) }.into();
        // The name only hints at the container; the content decides.
        // Lantern only sends MP4-family files (checked before the first byte arrives here).
        ex.SetSourceFromByteStream(&stream, &BSTR::from("video.mp4"))?;

        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let mut out = std::io::stdout().lock();
        let mut bitmap: Option<(IWICBitmap, u32, u32)> = None;
        let mut last_pts = -1i64;
        let mut size = (0u32, 0u32);
        let mut want_play = false;
        let mut waiting = false;
        let mut last_status = Instant::now() - Duration::from_secs(1);

        loop {
            while let Ok((event, p1, p2)) = ev_rx.try_recv() {
                let e = MF_MEDIA_ENGINE_EVENT(event as i32);
                if e == MF_MEDIA_ENGINE_EVENT_ERROR {
                    let _ = write_msg(&mut out, from_helper::ERROR, describe(p1, p2).as_bytes());
                    return Ok(());
                } else if e == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA {
                    let (mut w, mut h) = (0u32, 0u32);
                    let _ = engine.GetNativeVideoSize(Some(&mut w), Some(&mut h));
                    if w > 0 && h > 0 {
                        let scale = (MAX_W as f64 / w as f64).min(MAX_H as f64 / h as f64).min(1.0);
                        size = (((w as f64 * scale) as u32).max(2) & !1, ((h as f64 * scale) as u32).max(2) & !1);
                    }
                } else if e == MF_MEDIA_ENGINE_EVENT_WAITING {
                    waiting = true;
                } else if e == MF_MEDIA_ENGINE_EVENT_PLAYING || e == MF_MEDIA_ENGINE_EVENT_CANPLAY {
                    waiting = false;
                }
            }
            while let Ok(c) = cmds.try_recv() {
                match c {
                    Cmd::Play => {
                        want_play = true;
                        if engine.IsEnded().as_bool() {
                            let _ = engine.SetCurrentTime(0.0);
                        }
                        let _ = engine.Play();
                    }
                    Cmd::Pause => {
                        want_play = false;
                        let _ = engine.Pause();
                    }
                    Cmd::Seek(t) => {
                        let _ = engine.SetCurrentTime(t);
                    }
                    Cmd::Volume(v) => {
                        let _ = engine.SetVolume(v);
                    }
                }
            }
            let _ = want_play;

            if size.0 > 0 {
                if let Ok(pts) = engine.OnVideoStreamTick() {
                    if pts != last_pts && pts >= 0 {
                        last_pts = pts;
                        if bitmap.as_ref().map(|b| (b.1, b.2) != size).unwrap_or(true) {
                            let bm = wic.CreateBitmap(size.0, size.1, &GUID_WICPixelFormat32bppBGRA, WICBitmapCacheOnLoad)?;
                            bitmap = Some((bm, size.0, size.1));
                        }
                        let (bm, w, h) = bitmap.as_ref().unwrap();
                        let dst = RECT { left: 0, top: 0, right: *w as i32, bottom: *h as i32 };
                        if engine.TransferVideoFrame(bm, None, &dst, None).is_ok() {
                            let rect = WICRect { X: 0, Y: 0, Width: *w as i32, Height: *h as i32 };
                            let lock = bm.Lock(&rect, WICBitmapLockRead.0 as u32)?;
                            let stride = lock.GetStride()? as usize;
                            let mut len = 0u32;
                            let mut ptr = std::ptr::null_mut();
                            lock.GetDataPointer(&mut len, &mut ptr)?;
                            let data = std::slice::from_raw_parts(ptr, len as usize);
                            let mut msg = Vec::with_capacity(8 + (*w * *h * 4) as usize);
                            msg.extend_from_slice(&w.to_le_bytes());
                            msg.extend_from_slice(&h.to_le_bytes());
                            for row in 0..*h as usize {
                                let start = row * stride;
                                msg.extend_from_slice(&data[start..start + *w as usize * 4]);
                            }
                            drop(lock);
                            if write_msg(&mut out, from_helper::FRAME, &msg).is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
            }

            if last_status.elapsed() >= Duration::from_millis(250) {
                last_status = Instant::now();
                let mut s = Vec::with_capacity(19);
                let d = engine.GetDuration();
                s.extend_from_slice(&(if d.is_finite() { d } else { 0.0 }).to_le_bytes());
                s.extend_from_slice(&engine.GetCurrentTime().to_le_bytes());
                s.push(engine.IsPaused().as_bool() as u8);
                s.push(engine.IsEnded().as_bool() as u8);
                s.push(waiting as u8);
                if write_msg(&mut out, from_helper::STATUS, &s).is_err() {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_types_are_sniffed() {
        assert_eq!(sniff(&[0x1A, 0x45, 0xDF, 0xA3, 1, 2, 3, 4]), Some("video/webm"));
        assert_eq!(sniff(b"\0\0\0\x20ftypisom\0\0\0\0"), Some("video/mp4"));
        assert_eq!(sniff(b"\0\0\0\x08wide\0\0\0\0"), Some("video/mp4"));
        assert_eq!(sniff(b"MZ\x90\0\x03\0\0\0\x04\0\0\0"), None);
        assert_eq!(sniff(b"<html><body>"), None);
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    fn play_file(path: &str, secs: u64) -> (Status, usize, (u32, u32)) {
        let bytes = std::fs::read(path).expect("test clip");
        let src: Source = Box::new(move |total, chunk| {
            total(Some(bytes.len() as u64));
            for c in bytes.chunks(64 * 1024) {
                if !chunk(c) {
                    break;
                }
                // Arrive gradually, like a download.
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        });
        let mut p = Player::start(src, || {}).expect("helper starts");
        p.set_volume(0.0);
        let t = Instant::now();
        let mut frames = 0;
        let mut size = (0, 0);
        while t.elapsed() < Duration::from_secs(secs) {
            if let Some(f) = p.take_frame() {
                frames += 1;
                size = (f.width, f.height);
            }
            if p.status().error.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        (p.status(), frames, size)
    }

    /// Set LANTERN_TEST_VIDEOS to a folder holding clip1.webm and clip2.mov.
    #[test]
    #[ignore]
    fn sandboxed_helper_plays_mp4() {
        let dir = std::env::var("LANTERN_TEST_VIDEOS").expect("LANTERN_TEST_VIDEOS");
        let (st, frames, size) = play_file(&format!("{dir}\\clip2.mov"), 6);
        eprintln!("mov: {frames} frames, {size:?}, pos {:.1}/{:.1}s", st.position, st.duration);
        assert!(st.error.is_none(), "{:?}", st.error);
        assert!(frames > 60 && size.0 > 0, "only {frames} frames");
        assert!(st.position > 2.0 && st.duration > 50.0);

        let (st, frames, _) = play_file(&format!("{dir}\\clip1.webm"), 2);
        assert_eq!(frames, 0);
        assert!(st.error.unwrap_or_default().contains("WebM"));
    }

    #[test]
    #[ignore]
    fn non_video_is_refused() {
        let src: Source = Box::new(|total, chunk| {
            total(Some(64));
            chunk(b"MZ\x90\0\x03\0\0\0\x04\0\0\0\xff\xff\0\0this is a program, not a video");
            Ok(())
        });
        let p = Player::start(src, || {}).expect("helper starts");
        std::thread::sleep(Duration::from_millis(500));
        let e = p.status().error.unwrap_or_default();
        assert!(e.contains("not an MP4"), "{e}");
    }

    /// After a video closes, the sandbox's own folder holds no files.
    #[test]
    #[ignore]
    fn closing_a_video_leaves_no_files() {
        let dir = std::env::var("LANTERN_TEST_VIDEOS").expect("LANTERN_TEST_VIDEOS");
        let _ = play_file(&format!("{dir}\\clip2.mov"), 3);
        let ac = std::path::Path::new(&std::env::var_os("LOCALAPPDATA").unwrap()).join("Packages").join(CONTAINER.to_lowercase()).join("AC");
        let mut files = Vec::new();
        let mut stack = vec![ac];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    stack.push(e.path());
                } else {
                    files.push(e.path());
                }
            }
        }
        assert!(files.is_empty(), "left behind: {files:?}");
    }

    /// A process started exactly like the decoder tries to break out.
    #[test]
    #[ignore]
    fn sandbox_blocks_files_network_and_programs() {
        let secret = std::env::temp_dir().join(format!("lantern-sandbox-secret-{}.txt", std::process::id()));
        std::fs::write(&secret, "private").unwrap();
        let mut h = Helper::spawn_with(PROBE_ARG, &secret.to_string_lossy()).expect("probe starts");
        let mut out = String::new();
        h.stdout.read_to_string(&mut out).unwrap();
        let _ = std::fs::remove_file(&secret);
        eprintln!("{out}");
        assert!(out.contains("file: blocked"), "{out}");
        assert!(out.contains("network: blocked"), "{out}");
        assert!(out.contains("program: blocked"), "{out}");
    }
}
