//! Every request the AI makes to the internet goes through `Net::fetch`.
//! In Tor mode that means: a bundled tor.exe started on demand, SOCKS5 with
//! remote DNS (no lookups leave the PC), a separate Tor circuit per task, no
//! cookies, no referrer, a common browser identity, HTTPS only, and no
//! fallback to a direct connection if Tor is unavailable.

use eframe::egui;
use std::io::{BufRead, BufReader, Read};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use url::{Host, Url};

/// Tor Browser's user agent, shared by millions of users.
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; rv:128.0) Gecko/20100101 Firefox/128.0";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Off,
    Tor,
    TorBridges,
    Direct,
}

impl Mode {
    pub fn parse(s: &str) -> Self {
        match s {
            "tor" => Mode::Tor,
            "tor_bridges" => Mode::TorBridges,
            "direct" => Mode::Direct,
            _ => Mode::Off,
        }
    }
    pub fn uses_tor(self) -> bool {
        matches!(self, Mode::Tor | Mode::TorBridges)
    }
}

// ---------------------------------------------------------------- Tor process

#[derive(Clone, Debug, PartialEq)]
pub enum TorPhase {
    Stopped,
    Starting(u8),
    Ready,
    Failed(String),
}

#[derive(Clone, PartialEq, Default)]
pub struct TorConfig {
    /// Folder of the Tor Expert Bundle (contains `tor\tor.exe` and `data\geoip`).
    pub bundle: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// Empty = connect to Tor directly.
    pub bridges: Vec<String>,
    /// `ClientTransportPlugin` line for the bridges' transport.
    pub transport: Option<String>,
    /// Stop tor.exe after this long unused. Zero keeps it running.
    pub idle_stop: Duration,
}

struct Inner {
    phase: TorPhase,
    port: u16,
    child: Option<Child>,
    last_used: Instant,
    config: TorConfig,
    generation: u64,
}

pub struct TorManager {
    inner: Mutex<Inner>,
    cond: Condvar,
    ctx: Option<egui::Context>,
}

/// Locates the Tor Expert Bundle: a custom folder, `tor` next to the exe,
/// or `vendor\tor` in the source tree during development.
pub fn find_bundle(custom: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if !custom.trim().is_empty() {
        candidates.push(PathBuf::from(custom.trim()));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("tor"));
            for up in dir.ancestors().take(4) {
                candidates.push(up.join("vendor").join("tor"));
            }
        }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor").join("tor"));
    candidates.into_iter().find(|d| d.join("tor").join("tor.exe").is_file())
}

/// Built-in bridges and transport lines shipped in the bundle's `pt_config.json`.
pub fn builtin_bridges(bundle: &Path, kind: &str) -> Option<(String, Vec<String>)> {
    let pt_dir = bundle.join("tor").join("pluggable_transports");
    let text = std::fs::read_to_string(pt_dir.join("pt_config.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let plugin = if kind == "snowflake" { "snowflake" } else { "lyrebird" };
    let line = v["pluggableTransports"][plugin].as_str()?;
    let pt_path = format!("{}\\", pt_dir.display());
    let transport = line.replace("${pt_path}", &pt_path);
    let bridges = v["bridges"][kind]
        .as_array()?
        .iter()
        .filter_map(|b| b.as_str().map(String::from))
        .collect::<Vec<_>>();
    (!bridges.is_empty()).then_some((transport, bridges))
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl TorManager {
    pub fn new(ctx: Option<egui::Context>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                phase: TorPhase::Stopped,
                port: 0,
                child: None,
                last_used: Instant::now(),
                config: TorConfig::default(),
                generation: 0,
            }),
            cond: Condvar::new(),
            ctx,
        })
    }

    pub fn phase(&self) -> TorPhase {
        self.inner.lock().map(|i| i.phase.clone()).unwrap_or(TorPhase::Stopped)
    }

    fn repaint(&self) {
        if let Some(c) = &self.ctx {
            c.request_repaint();
        }
    }

    /// Applies new settings; a running tor.exe restarts on next use if they changed.
    pub fn configure(&self, config: TorConfig) {
        let restart = {
            let mut i = self.inner.lock().unwrap();
            let changed = i.config != config;
            i.config = config;
            changed && i.child.is_some()
        };
        if restart {
            self.stop();
        }
    }

    pub fn stop(&self) {
        let mut i = self.inner.lock().unwrap();
        i.generation += 1;
        if let Some(mut c) = i.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        i.phase = TorPhase::Stopped;
        i.port = 0;
        self.cond.notify_all();
        drop(i);
        self.repaint();
    }

    /// Returns the SOCKS port, starting tor.exe and waiting for it if needed.
    pub fn ensure(self: &Arc<Self>, timeout: Duration) -> Result<u16, String> {
        let deadline = Instant::now() + timeout;
        let mut i = self.inner.lock().unwrap();
        i.last_used = Instant::now();
        if matches!(i.phase, TorPhase::Stopped | TorPhase::Failed(_)) {
            self.spawn(&mut i)?;
        }
        loop {
            match &i.phase {
                TorPhase::Ready => {
                    i.last_used = Instant::now();
                    return Ok(i.port);
                }
                TorPhase::Failed(e) => return Err(format!("Tor could not connect: {e}")),
                TorPhase::Stopped => return Err("Tor was stopped.".into()),
                TorPhase::Starting(_) => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("Timed out connecting to the Tor network. Check your internet connection, or try bridges in Settings.".into());
            }
            i = self.cond.wait_timeout(i, left.min(Duration::from_millis(500))).unwrap().0;
        }
    }

    fn spawn(self: &Arc<Self>, i: &mut Inner) -> Result<(), String> {
        let bundle = i
            .config
            .bundle
            .clone()
            .ok_or("Tor is not installed. Put the Tor Expert Bundle in a folder named 'tor' next to lantern.exe.")?;
        let data = &i.config.data_dir;
        std::fs::create_dir_all(data).map_err(|e| format!("Tor data folder: {e}"))?;
        let mut torrc = vec![
            "SocksPort 127.0.0.1:auto IsolateSOCKSAuth".to_string(),
            "ControlPort 0".into(),
            "ClientOnly 1".into(),
            "AvoidDiskWrites 1".into(),
            "ClientRejectInternalAddresses 1".into(),
            "SafeSocks 1".into(),
            "Log notice stdout".into(),
            format!("DataDirectory {}", quote(&data.display().to_string())),
            format!("GeoIPFile {}", quote(&bundle.join("data").join("geoip").display().to_string())),
            format!("GeoIPv6File {}", quote(&bundle.join("data").join("geoip6").display().to_string())),
            // tor.exe exits by itself if Lantern dies, so it never lingers.
            format!("__OwningControllerProcess {}", std::process::id()),
        ];
        if !i.config.bridges.is_empty() {
            torrc.push("UseBridges 1".into());
            if let Some(t) = &i.config.transport {
                torrc.push(t.clone());
            }
            torrc.extend(i.config.bridges.iter().map(|b| format!("Bridge {b}")));
        }
        let torrc_path = data.join("torrc");
        std::fs::write(&torrc_path, torrc.join("\n") + "\n").map_err(|e| format!("Tor config: {e}"))?;

        let mut cmd = Command::new(bundle.join("tor").join("tor.exe"));
        cmd.arg("-f").arg(&torrc_path).arg("--defaults-torrc").arg(data.join("none"));
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("Could not start tor.exe: {e}"))?;
        let stdout = child.stdout.take().ok_or("No output from tor.exe")?;
        i.child = Some(child);
        i.phase = TorPhase::Starting(0);
        i.port = 0;
        i.generation += 1;
        let generation = i.generation;

        let me = self.clone();
        std::thread::Builder::new()
            .name("lantern-tor".into())
            .spawn(move || me.watch(stdout, generation))
            .map_err(|e| e.to_string())?;
        let me = self.clone();
        std::thread::Builder::new()
            .name("lantern-tor-idle".into())
            .spawn(move || me.idle_watch(generation))
            .map_err(|e| e.to_string())?;
        self.repaint();
        Ok(())
    }

    fn watch(&self, stdout: impl Read, generation: u64) {
        let mut last_error = String::new();
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            let mut i = self.inner.lock().unwrap();
            if i.generation != generation {
                return;
            }
            if let Some(rest) = line.split("Socks listener connection (ready) on ").nth(1) {
                if let Some(p) = rest.trim().rsplit(':').next().and_then(|p| p.parse().ok()) {
                    i.port = p;
                }
            }
            if let Some(rest) = line.split("Bootstrapped ").nth(1) {
                if let Some(pct) = rest.split('%').next().and_then(|p| p.parse::<u8>().ok()) {
                    i.phase = if pct >= 100 && i.port != 0 { TorPhase::Ready } else { TorPhase::Starting(pct) };
                }
            }
            if line.contains("[err]") || line.contains("[warn]") {
                last_error = line.split("] ").nth(1).unwrap_or(&line).to_string();
            }
            self.cond.notify_all();
            drop(i);
            self.repaint();
        }
        let mut i = self.inner.lock().unwrap();
        if i.generation == generation {
            i.child = None;
            i.phase = TorPhase::Failed(if last_error.is_empty() { "tor.exe exited".into() } else { last_error });
            self.cond.notify_all();
            drop(i);
            self.repaint();
        }
    }

    fn idle_watch(&self, generation: u64) {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            let i = self.inner.lock().unwrap();
            if i.generation != generation || i.child.is_none() {
                return;
            }
            // Connecting (slow with bridges) doesn't count as idle.
            if i.phase != TorPhase::Ready {
                drop(i);
                continue;
            }
            let limit = i.config.idle_stop;
            let idle = i.last_used.elapsed();
            drop(i);
            if !limit.is_zero() && idle >= limit {
                self.stop();
                return;
            }
        }
    }

    pub fn touch(&self) {
        if let Ok(mut i) = self.inner.lock() {
            i.last_used = Instant::now();
        }
    }
}

impl Drop for TorManager {
    fn drop(&mut self) {
        if let Ok(mut i) = self.inner.lock() {
            if let Some(mut c) = i.child.take() {
                let _ = c.kill();
            }
        }
    }
}

// ---------------------------------------------------------------- requests

#[derive(Clone)]
pub struct Net {
    pub mode: Mode,
    pub tor: Arc<TorManager>,
    /// Tor gives each distinct SOCKS login its own circuit, so tasks can't be linked.
    pub isolation: String,
}

pub struct Fetched {
    pub url: Url,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

const TRACKING: &[&str] = &[
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "mc_eid", "mc_cid", "igshid",
    "ref_src", "_hsenc", "_hsmi", "si", "spm",
];

/// Removes common tracking parameters (utm_*, fbclid, gclid, …).
pub fn strip_tracking(url: &mut Url) {
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !k.starts_with("utm_") && !TRACKING.contains(&k.as_ref()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
}

fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast()
                || v.is_multicast() || v.octets()[0] == 100 && (v.octets()[1] & 0xC0) == 64
        }
        IpAddr::V6(v) => {
            v.is_loopback() || v.is_unspecified() || v.is_multicast()
                || (v.segments()[0] & 0xfe00) == 0xfc00
                || (v.segments()[0] & 0xffc0) == 0xfe80
                || v.to_ipv4_mapped().map(|m| private_ip(IpAddr::V4(m))).unwrap_or(false)
        }
    }
}

/// Only public HTTPS addresses (plain HTTP is allowed for .onion, which Tor encrypts end to end).
pub fn check_url(url: &Url) -> Result<(), String> {
    let host = url.host().ok_or("The address has no host.")?;
    let onion = matches!(&host, Host::Domain(d) if d.ends_with(".onion"));
    match url.scheme() {
        "https" => {}
        "http" if onion => {}
        "http" => return Err("Only https:// addresses are allowed (plain http can be read and changed in transit).".into()),
        s => return Err(format!("'{s}:' addresses are not allowed.")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Addresses with login details are not allowed.".into());
    }
    match host {
        Host::Ipv4(ip) if private_ip(IpAddr::V4(ip)) => return Err("Local network addresses are blocked.".into()),
        Host::Ipv6(ip) if private_ip(IpAddr::V6(ip)) => return Err("Local network addresses are blocked.".into()),
        Host::Domain(d) => {
            let d = d.to_ascii_lowercase();
            let local = ["localhost", ".localhost", ".local", ".lan", ".internal", ".home", ".home.arpa", ".corp"];
            if d == "localhost" || local.iter().any(|s| d.ends_with(s)) || !d.contains('.') {
                return Err("Local network addresses are blocked.".into());
            }
        }
        _ => {}
    }
    if let Some(p) = url.port() {
        if p != 443 && p != 80 {
            return Err(format!("Port {p} is not allowed."));
        }
    }
    Ok(())
}

impl Net {
    /// `long` allows downloads that take longer than two minutes (videos).
    fn agent(&self, long: bool) -> Result<ureq::Agent, String> {
        let mut b = ureq::AgentBuilder::new()
            .redirects(0)
            .user_agent(USER_AGENT)
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(45))
            .timeout(Duration::from_secs(if long { 3 * 3600 } else { 120 }));
        match self.mode {
            Mode::Off => return Err("Web access is turned off. Turn it on under Settings > Browsing behaviour.".into()),
            Mode::Direct => {}
            Mode::Tor | Mode::TorBridges => {
                // Bridges are slower to connect, especially the first time.
                let wait = if self.mode == Mode::TorBridges { 300 } else { 120 };
                let port = self.tor.ensure(Duration::from_secs(wait))?;
                let proxy = ureq::Proxy::new(format!("socks5://{}:x@127.0.0.1:{port}", self.isolation))
                    .map_err(|e| e.to_string())?;
                b = b.proxy(proxy);
            }
        }
        Ok(b.build())
    }

    /// GET with manual redirects (each hop is checked), a size cap and no cookies.
    pub fn fetch(&self, raw: &str, max_bytes: usize, accept: &str) -> Result<Fetched, String> {
        let (url, resp) = self.open(raw, accept, false)?;
        let content_type = resp.content_type().to_ascii_lowercase();
        let mut bytes = Vec::new();
        resp.into_reader()
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Download interrupted: {e}"))?;
        if bytes.len() > max_bytes {
            return Err(format!("The file is larger than {} MB.", max_bytes / 1_048_576));
        }
        Ok(Fetched { url, content_type, bytes })
    }

    /// Downloads a video piece by piece: `on_total` gets the size if the server
    /// says it, `on_chunk` each piece and returns false to stop early.
    pub fn stream(&self, raw: &str, on_total: &dyn Fn(Option<u64>), on_chunk: &dyn Fn(&[u8]) -> bool) -> Result<(), String> {
        let (_, resp) = self.open(raw, "video/mp4,video/*;q=0.9,*/*;q=0.5", true)?;
        let ct = resp.content_type().to_ascii_lowercase();
        if !(ct.starts_with("video/") || ct == "application/octet-stream" || ct == "application/mp4") {
            return Err(format!("The link is not a video ({ct})."));
        }
        let total = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok());
        if total.map(|t| t > crate::video::MAX_BYTES).unwrap_or(false) {
            return Err(format!("The video is larger than {} MB.", crate::video::MAX_BYTES / 1_048_576));
        }
        on_total(total);
        let mut r = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = r.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
            if n == 0 {
                return Ok(());
            }
            if self.mode.uses_tor() {
                self.tor.touch();
            }
            if !on_chunk(&buf[..n]) {
                return Ok(());
            }
        }
    }

    /// Opens a GET request, following and checking each redirect.
    fn open(&self, raw: &str, accept: &str, long: bool) -> Result<(Url, ureq::Response), String> {
        let mut url = Url::parse(raw.trim()).map_err(|e| format!("Bad address: {e}"))?;
        strip_tracking(&mut url);
        let agent = self.agent(long)?;
        for _ in 0..6 {
            check_url(&url)?;
            if self.mode.uses_tor() {
                self.tor.touch();
            }
            let resp = match agent
                .get(url.as_str())
                .set("Accept", accept)
                .set("Accept-Language", "en-US,en;q=0.5")
                .set("DNT", "1")
                .call()
            {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => return Err(format!("The site answered with HTTP {code}.")),
                Err(e) => return Err(format!("Request failed: {e}")),
            };
            if (300..400).contains(&resp.status()) {
                let loc = resp.header("Location").ok_or("Redirect without a target.")?.to_string();
                url = url.join(&loc).map_err(|e| format!("Bad redirect: {e}"))?;
                strip_tracking(&mut url);
                continue;
            }
            return Ok((url, resp));
        }
        Err("Too many redirects.".into())
    }

    pub fn get_json(&self, url: &str) -> Result<serde_json::Value, String> {
        let f = self.fetch(url, 4_000_000, "application/json")?;
        serde_json::from_slice(&f.bytes).map_err(|e| format!("Unexpected answer from {}: {e}", f.url.host_str().unwrap_or("?")))
    }
}

/// A fresh isolation token: different tasks get different Tor circuits.
pub fn isolation_token(seed: i64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("lantern{seed}x{nanos:x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(u: &str) -> bool {
        check_url(&Url::parse(u).unwrap()).is_ok()
    }

    #[test]
    fn only_public_https() {
        assert!(ok("https://commons.wikimedia.org/wiki/Main_Page"));
        assert!(ok("http://abcdefghijklmnop.onion/"));
        assert!(!ok("http://example.com/"));
        assert!(!ok("file:///C:/Windows/win.ini"));
        assert!(!ok("https://localhost/"));
        assert!(!ok("https://127.0.0.1/"));
        assert!(!ok("https://192.168.1.1/"));
        assert!(!ok("https://[::1]/"));
        assert!(!ok("https://router.lan/"));
        assert!(!ok("https://intranet/"));
        assert!(!ok("https://example.com:8080/"));
        assert!(!ok("https://user:pw@example.com/"));
    }

    #[test]
    fn tracking_is_stripped() {
        let mut u = Url::parse("https://a.org/p?id=7&utm_source=x&fbclid=y&gclid=z").unwrap();
        strip_tracking(&mut u);
        assert_eq!(u.as_str(), "https://a.org/p?id=7");
        let mut u = Url::parse("https://a.org/p?utm_medium=x").unwrap();
        strip_tracking(&mut u);
        assert_eq!(u.as_str(), "https://a.org/p");
    }

    #[test]
    fn bundle_has_builtin_bridges() {
        let b = find_bundle("").expect("vendor/tor bundle");
        let (transport, bridges) = builtin_bridges(&b, "obfs4").unwrap();
        assert!(transport.starts_with("ClientTransportPlugin") && transport.contains("lyrebird.exe"));
        assert!(bridges[0].starts_with("obfs4 "));
        assert!(builtin_bridges(&b, "snowflake").is_some());
    }

    #[test]
    #[ignore]
    fn traffic_really_goes_through_tor() {
        let tor = TorManager::new(None);
        let dir = std::env::temp_dir().join("lantern-tor-test");
        tor.configure(TorConfig {
            bundle: find_bundle(""),
            data_dir: dir,
            idle_stop: Duration::from_secs(60),
            ..Default::default()
        });
        let net = Net { mode: Mode::Tor, tor: tor.clone(), isolation: isolation_token(1) };
        let t = Instant::now();
        let v = net.get_json("https://check.torproject.org/api/ip").unwrap();
        println!("{v} after {:?}", t.elapsed());
        assert_eq!(v["IsTor"], serde_json::json!(true));
        tor.stop();
    }

    #[test]
    #[ignore]
    fn bridges_mode_connects() {
        let bundle = find_bundle("").unwrap();
        let (transport, bridges) = builtin_bridges(&bundle, "obfs4").unwrap();
        let tor = TorManager::new(None);
        tor.configure(TorConfig {
            bundle: Some(bundle),
            data_dir: std::env::temp_dir().join("lantern-tor-bridge-test"),
            bridges,
            transport: Some(transport),
            idle_stop: Duration::from_secs(60),
        });
        let net = Net { mode: Mode::TorBridges, tor: tor.clone(), isolation: isolation_token(2) };
        let t = Instant::now();
        let v = net.get_json("https://check.torproject.org/api/ip").unwrap();
        println!("via obfs4 bridges: {v} after {:?}", t.elapsed());
        assert_eq!(v["IsTor"], serde_json::json!(true));
        tor.stop();
    }
}
