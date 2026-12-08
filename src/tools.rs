//! Built-in tools the model can call, with scope checks.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Perm {
    Off,
    Ask,
    Always,
}

impl Perm {
    pub fn label(self) -> &'static str {
        match self {
            Perm::Off => "Off",
            Perm::Ask => "Ask every time",
            Perm::Always => "Always allow",
        }
    }
}

pub struct ToolInfo {
    pub name: &'static str,
    pub summary: &'static str,
    pub default: Perm,
}

pub const TOOLS: &[ToolInfo] = &[
    ToolInfo { name: "list_dir", summary: "List files in an allowed folder", default: Perm::Always },
    ToolInfo { name: "read_file", summary: "Read a text file inside an allowed folder", default: Perm::Always },
    ToolInfo { name: "write_file", summary: "Create or overwrite a file inside an allowed folder", default: Perm::Ask },
    ToolInfo { name: "run_command", summary: "Run a shell command in the working folder", default: Perm::Ask },
    ToolInfo { name: "current_time", summary: "Get the local date and time", default: Perm::Always },
    ToolInfo { name: "calculator", summary: "Evaluate a math expression", default: Perm::Always },
    ToolInfo { name: "web_search", summary: "Search the web privately (DuckDuckGo, Startpage)", default: Perm::Always },
    ToolInfo { name: "image_search", summary: "Find pictures and show them in the chat (Wikimedia Commons)", default: Perm::Always },
    ToolInfo { name: "fetch_url", summary: "Open a web page, image or PDF", default: Perm::Always },
    ToolInfo { name: "video_search", summary: "Find videos you can play in the chat (Wikimedia Commons, Internet Archive)", default: Perm::Always },
];

/// A picture a tool brought back, stored with the tool's message.
#[derive(Clone, Debug, Default)]
pub struct NewMedia {
    pub mime: String,
    pub title: String,
    pub description: String,
    pub credit: String,
    pub page_url: String,
    pub source_url: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

pub struct ToolOutput {
    pub ok: bool,
    pub text: String,
    pub media: Vec<NewMedia>,
}

impl ToolOutput {
    pub fn text(text: String) -> Self {
        Self { ok: true, text, media: Vec::new() }
    }
}

pub fn default_perms() -> BTreeMap<String, Perm> {
    TOOLS.iter().map(|t| (t.name.to_string(), t.default)).collect()
}

fn func(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": desc,
            "parameters": { "type": "object", "properties": props, "required": required }
        }
    })
}

pub fn schema(name: &str) -> Option<Value> {
    let path = json!({ "type": "string", "description": "File or folder path, absolute or relative to the working folder" });
    Some(match name {
        "list_dir" => func("list_dir", "List the files and folders in a directory.", json!({ "path": path }), &["path"]),
        "read_file" => func("read_file", "Read a UTF-8 text file and return its contents.", json!({ "path": path }), &["path"]),
        "write_file" => func(
            "write_file",
            "Create or overwrite a text file with the given content.",
            json!({ "path": path, "content": { "type": "string", "description": "Full file content" } }),
            &["path", "content"],
        ),
        "run_command" => func(
            "run_command",
            "Run a Windows shell command in the working folder and return its output.",
            json!({ "command": { "type": "string", "description": "The command line to run" } }),
            &["command"],
        ),
        "web_search" => func(
            "web_search",
            "Search the web for facts, news, products, how-tos and background. Returns titles, snippets and links. \
             Set focus to add specialist sources: science (research papers and science forums), code (Stack Overflow \
             and GitHub) or news (past week).",
            json!({
                "query": { "type": "string", "description": "2 to 6 keywords, not a sentence" },
                "focus": { "type": "string", "enum": ["general", "science", "code", "news"], "description": "Kind of sources to search (default: guessed from the query)" }
            }),
            &["query"],
        ),
        "image_search" => func(
            "image_search",
            "Find photos, pictures, artwork, diagrams or illustrations of anything on the web and show them to the user in the chat. \
             Use whenever the user wants to see images, pictures, photos or references.",
            json!({
                "query": { "type": "string", "description": "What the pictures should show, in 2 to 6 keywords" },
                "count": { "type": "integer", "description": "How many images, 1 to 12 (default 6)" },
                "focus": { "type": "string", "enum": ["general", "science"], "description": "science adds NASA's image library (default: guessed from the query)" }
            }),
            &["query"],
        ),
        "fetch_url" => func(
            "fetch_url",
            "Open an https:// link: web pages and PDFs return their text, images are shown to the user.",
            json!({ "url": { "type": "string", "description": "https:// address" } }),
            &["url"],
        ),
        "video_search" => func(
            "video_search",
            "Find videos of something and show them in the chat, where the user can play them. Use when the user wants to watch or see a video, clip or footage.",
            json!({ "query": { "type": "string", "description": "What to find videos of, in a few keywords" } }),
            &["query"],
        ),
        "current_time" => func("current_time", "Get the current local date, time and weekday.", json!({}), &[]),
        "calculator" => func(
            "calculator",
            "Evaluate a math expression. Supports + - * / % ^, parentheses, sqrt, sin, cos, tan, ln, log, abs, pi, e.",
            json!({ "expression": { "type": "string" } }),
            &["expression"],
        ),
        _ => return None,
    })
}

pub fn schemas(names: &[String], shell: &str) -> Vec<Value> {
    let mut list: Vec<Value> = names.iter().filter_map(|n| schema(n)).collect();
    // Small models pick much better commands when they know which shell runs them.
    for s in list.iter_mut().filter(|s| s["function"]["name"] == "run_command") {
        s["function"]["description"] = json!(if shell == "powershell" {
            "Run a Windows PowerShell command in the working folder and return its output."
        } else {
            "Run a Windows cmd.exe command (dir, type, findstr, ...) in the working folder and return its output. \
             Not PowerShell or bash."
        });
    }
    list
}

#[derive(Clone, Default)]
pub struct ToolEnv {
    pub roots: Vec<PathBuf>,
    pub workdir: Option<PathBuf>,
    pub shell: String,
    pub timeout_s: u64,
    pub max_output: usize,
    pub domains: Vec<String>,
    /// None when web access is off.
    pub net: Option<crate::net::Net>,
    pub image_count: usize,
    /// Where write_file keeps the old version of a file it replaces.
    pub backup_dir: Option<PathBuf>,
    /// "strict", "moderate" or "off": how much adult content searches may return.
    pub safe_search: String,
    /// The user's blocked search terms.
    pub blocked_terms: Vec<String>,
}

/// How many replaced files are kept; older backups are removed.
pub const MAX_BACKUPS: usize = 200;

pub fn display(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").map(String::from).unwrap_or(s)
}

impl ToolEnv {
    fn base(&self) -> Result<PathBuf, String> {
        self.workdir
            .clone()
            .or_else(|| self.roots.first().cloned())
            .ok_or_else(|| "No folders are allowed yet. The user can add one under Tools & permissions.".to_string())
    }

    fn in_scope(&self, p: &Path) -> bool {
        self.roots
            .iter()
            .chain(self.workdir.iter())
            .filter_map(|r| r.canonicalize().ok())
            .any(|r| p.starts_with(&r))
    }

    fn absolute(&self, raw: &str) -> Result<PathBuf, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("Empty path.".into());
        }
        let p = PathBuf::from(raw);
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err("Paths containing '..' are not allowed.".into());
        }
        let reserved = p.components().any(|c| match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy().to_ascii_lowercase();
                let stem = n.split(['.', ':']).next().unwrap_or("").trim_end();
                RESERVED_NAMES.contains(&stem)
            }
            _ => false,
        });
        if reserved {
            return Err("Names like CON, NUL, PRN and COM1 are reserved by Windows and can't be used.".into());
        }
        Ok(if p.is_absolute() { p } else { self.base()?.join(p) })
    }

    fn resolve_existing(&self, raw: &str) -> Result<PathBuf, String> {
        let p = self.absolute(raw)?;
        let c = p.canonicalize().map_err(|e| format!("{}: {e}", display(&p)))?;
        if self.in_scope(&c) {
            Ok(c)
        } else {
            Err(format!("{} is outside the allowed folders.", display(&p)))
        }
    }

    fn resolve_for_write(&self, raw: &str) -> Result<PathBuf, String> {
        let p = self.absolute(raw)?;
        let mut existing = p.clone();
        let mut rest: Vec<OsString> = Vec::new();
        while !existing.exists() {
            match (existing.file_name(), existing.parent()) {
                (Some(n), Some(parent)) => {
                    rest.push(n.to_owned());
                    existing = parent.to_path_buf();
                }
                _ => return Err(format!("Invalid path: {raw}")),
            }
        }
        let mut c = existing.canonicalize().map_err(|e| format!("{}: {e}", display(&existing)))?;
        for part in rest.iter().rev() {
            c.push(part);
        }
        if self.in_scope(&c) {
            Ok(c)
        } else {
            Err(format!("{} is outside the allowed folders.", display(&p)))
        }
    }
}

/// Commands that only look at things. With run_command set to Always, these
/// run without a prompt and everything else asks: a list of dangerous
/// commands can never be complete (`d^el`, `python -c ...`, `certutil` ...).
const READ_ONLY: &[&str] = &[
    "dir", "type", "more", "find", "findstr", "where", "echo", "tree", "ver", "vol", "whoami", "hostname",
    "systeminfo", "ipconfig", "tasklist", "sort", "fc", "comp", "get-childitem", "gci", "ls", "get-content",
    "gc", "cat", "select-string", "sls", "get-date", "get-location", "pwd", "test-path", "measure-object",
    "measure", "get-item", "gi", "get-itemproperty", "gp", "get-process", "gps", "get-command", "gcm",
    "resolve-path", "select-object", "select", "sort-object", "where-object", "format-table", "ft",
    "format-list", "fl", "get-filehash", "get-computerinfo", "write-output", "write-host",
];
/// git subcommands that don't change anything.
const GIT_READ_ONLY: &[&str] = &["status", "log", "diff", "show", "branch", "ls-files", "blame", "rev-parse", "remote"];
/// Device names Windows treats specially in any folder.
const RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1",
    "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Splits a command line into words, keeping "quoted parts" together.
fn split_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c.is_whitespace() || matches!(c, '&' | '|' | ';' | '(' | ')' | ',') => {
                if !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

enum CmdAsk {
    /// Redirects, escapes, chains of programs or paths outside the folders: ask every time.
    Always(String),
    /// A single program that isn't read-only; the user may allow it for the chat.
    Program(String),
}

/// The program a command runs, when the only reason to ask is that the
/// program isn't read-only. Approving it "for this chat" allows that program.
pub fn chat_program(command: &str, env: &ToolEnv) -> Option<String> {
    let multi = command.contains(['&', '|', ';', '\n', '\r']);
    match command_ask(command, env) {
        Some(CmdAsk::Program(p)) if !multi => Some(p),
        _ => None,
    }
}

/// Why a command needs approval even when run_command is set to Always.
fn command_ask_reason(command: &str, env: &ToolEnv) -> Option<String> {
    command_ask(command, env).map(|a| match a {
        CmdAsk::Always(r) => r,
        CmdAsk::Program(p) => format!("'{p}' is not on the list of commands that only read, so it could change things."),
    })
}

fn command_ask(command: &str, env: &ToolEnv) -> Option<CmdAsk> {
    let cmd = command.trim().to_ascii_lowercase();
    if cmd.contains('>') || cmd.contains('<') {
        return Some(CmdAsk::Always("The command redirects input or output to a file.".into()));
    }
    if let Some(c) = ['^', '%', '$', '`', '{', '@'].into_iter().find(|c| cmd.contains(*c)) {
        return Some(CmdAsk::Always(format!("The command uses '{c}', which can hide what it really runs.")));
    }
    let outside = split_words(&cmd).iter().any(|t| {
        let path_like = t.contains(":\\") || t.contains(":/") || t.starts_with("\\\\") || t.starts_with("//");
        t.contains("..")
            || t.starts_with('~')
            || (path_like && !Path::new(t).canonicalize().map(|p| env.in_scope(&p)).unwrap_or(false))
    });
    if outside {
        return Some(CmdAsk::Always("The command refers to a location outside the allowed folders.".into()));
    }
    for part in cmd.split(['&', '|', ';', '\n', '\r']).map(str::trim).filter(|p| !p.is_empty()) {
        let mut words = part.split_whitespace();
        let first = words.next().unwrap_or("").trim_matches('"').trim_end_matches(".exe");
        let ok = if first == "git" {
            words.next().map(|w| GIT_READ_ONLY.contains(&w)).unwrap_or(false)
        } else {
            READ_ONLY.contains(&first)
        };
        if !ok {
            return Some(CmdAsk::Program(first.to_string()));
        }
    }
    None
}

pub fn host_of(url: &str) -> String {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    host.split(':').next().unwrap_or("").to_ascii_lowercase()
}

/// Reasons that force an approval prompt even when the tool is set to Always.
pub fn force_ask_reason(name: &str, args: &Value, env: &ToolEnv) -> Option<String> {
    match name {
        "run_command" => command_ask_reason(args["command"].as_str().unwrap_or(""), env),
        // Through Tor the site can't see who is asking; directly, it sees your IP.
        "fetch_url" if !env.net.as_ref().map(|n| n.mode.uses_tor()).unwrap_or(false) => {
            let host = host_of(args["url"].as_str().unwrap_or(""));
            let ok = env.domains.iter().any(|d| {
                let d = d.trim().to_ascii_lowercase();
                !d.is_empty() && (host == d || host.ends_with(&format!(".{d}")))
            });
            (!ok).then(|| format!("{host} is not in the allowed domains list."))
        }
        _ => None,
    }
}

fn cap(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut cut = max;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n[... output truncated ...]");
    }
    s
}

/// Runs a tool. Returns (ok, text for the model).
pub fn execute(name: &str, args: &Value, env: &ToolEnv, cancel: &AtomicBool) -> ToolOutput {
    let max = env.max_output.max(1000);
    if crate::web::is_web_tool(name) {
        let Some(net) = &env.net else {
            return ToolOutput { ok: false, text: "Error: web access is turned off.".into(), media: Vec::new() };
        };
        let focus = |q: &str| crate::web::Focus::parse(args["focus"].as_str(), q);
        let safe = crate::web::Safe::parse(&env.safe_search);
        let res = match name {
            "web_search" => arg(args, "query")
                .and_then(|q| crate::web::web_search(net, q, 6, focus(q), safe, &env.blocked_terms))
                .map(ToolOutput::text),
            "video_search" => arg(args, "query").and_then(|q| crate::web::video_search(net, q, 4, &env.blocked_terms)),
            "image_search" => {
                let count = args["count"].as_u64().map(|c| c as usize).unwrap_or(env.image_count);
                arg(args, "query").and_then(|q| crate::web::image_search(net, q, count, focus(q), safe, &env.blocked_terms))
            }
            _ => arg(args, "url").and_then(|u| crate::web::fetch_url(net, u)),
        };
        return match res {
            Ok(mut o) => {
                o.text = cap(o.text, max);
                o
            }
            Err(e) => ToolOutput { ok: false, text: format!("Error: {e}"), media: Vec::new() },
        };
    }
    let res = match name {
        "list_dir" => list_dir(args, env),
        "read_file" => read_file(args, env),
        "write_file" => write_file(args, env),
        "run_command" => run_command(args, env, cancel),
        "current_time" => Ok(current_time()),
        "calculator" => args["expression"]
            .as_str()
            .ok_or_else(|| "Missing 'expression'.".to_string())
            .and_then(calc)
            .map(|v| format!("{v}")),
        _ => Err(format!("Unknown tool '{name}'.")),
    };
    match res {
        Ok(s) => ToolOutput::text(cap(s, max)),
        Err(e) => ToolOutput { ok: false, text: format!("Error: {e}"), media: Vec::new() },
    }
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key].as_str().ok_or_else(|| format!("Missing '{key}'."))
}

fn list_dir(args: &Value, env: &ToolEnv) -> Result<String, String> {
    let dir = env.resolve_existing(args["path"].as_str().unwrap_or("."))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a folder.", display(&dir)));
    }
    let mut items: Vec<(bool, String, u64)> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| {
            let md = e.metadata().ok();
            (
                md.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                e.file_name().to_string_lossy().into_owned(),
                md.map(|m| m.len()).unwrap_or(0),
            )
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let total = items.len();
    let mut out = format!("{} ({} entries)\n", display(&dir), total);
    for (is_dir, name, size) in items.into_iter().take(500) {
        if is_dir {
            out.push_str(&format!("{name}/\n"));
        } else {
            out.push_str(&format!("{name}  ({size} bytes)\n"));
        }
    }
    if total > 500 {
        out.push_str("[... more entries not shown ...]\n");
    }
    Ok(out)
}

fn read_file(args: &Value, env: &ToolEnv) -> Result<String, String> {
    let p = env.resolve_existing(arg(args, "path")?)?;
    let md = std::fs::metadata(&p).map_err(|e| e.to_string())?;
    if !md.is_file() {
        return Err(format!("{} is not a file.", display(&p)));
    }
    if md.len() > 4_000_000 {
        return Err(format!("{} is too large ({} bytes).", display(&p), md.len()));
    }
    let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn write_file(args: &Value, env: &ToolEnv) -> Result<String, String> {
    let p = env.resolve_for_write(arg(args, "path")?)?;
    let content = arg(args, "content")?;
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let backup = match &env.backup_dir {
        Some(dir) if p.is_file() => Some(backup_file(&p, dir).map_err(|e| format!("Could not back up the old file, so it was left alone: {e}"))?),
        _ => None,
    };
    std::fs::write(&p, content).map_err(|e| e.to_string())?;
    let mut out = format!("Wrote {} bytes to {}", content.len(), display(&p));
    if backup.is_some() {
        out.push_str(" (the previous version was backed up)");
    }
    Ok(out)
}

/// Copies `p` into `dir` under a time-stamped name and trims old backups.
fn backup_file(p: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let mut ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    while dir.join(format!("{ms}-{name}")).exists() {
        ms += 1;
    }
    let dest = dir.join(format!("{ms}-{name}"));
    std::fs::copy(p, &dest)?;
    // Remember where it came from so it can be put back.
    std::fs::write(dest.with_file_name(format!("{ms}-{name}.from")), display(p))?;
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|f| f.extension().map(|x| x != "from").unwrap_or(true))
        .collect();
    if all.len() > MAX_BACKUPS {
        // Names start with the time in milliseconds, oldest first.
        all.sort_by_key(|f| {
            let n = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            n.split('-').next().and_then(|t| t.parse::<u128>().ok()).unwrap_or(0)
        });
        for old in &all[..all.len() - MAX_BACKUPS] {
            let _ = std::fs::remove_file(old);
            let mut from = old.clone().into_os_string();
            from.push(".from");
            let _ = std::fs::remove_file(PathBuf::from(from));
        }
    }
    Ok(dest)
}

pub struct Backup {
    pub path: PathBuf,
    /// The file it was copied from.
    pub from: String,
    pub saved: std::time::SystemTime,
    pub size: u64,
}

/// Backups in `dir`, newest first.
pub fn list_backups(dir: &Path) -> Vec<Backup> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(u128, Backup)> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|f| f.extension().map(|x| x != "from").unwrap_or(true))
        .filter_map(|path| {
            let mut from = path.clone().into_os_string();
            from.push(".from");
            let from = std::fs::read_to_string(PathBuf::from(from)).ok()?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            let ms: u128 = name.split('-').next()?.parse().ok()?;
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let saved = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64);
            Some((ms, Backup { path, from, saved, size }))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, b)| b).collect()
}

pub fn delete_backup(b: &Backup) {
    let _ = std::fs::remove_file(&b.path);
    let mut from = b.path.clone().into_os_string();
    from.push(".from");
    let _ = std::fs::remove_file(PathBuf::from(from));
}

/// Puts a backup back where it came from, backing up the current version first.
pub fn restore_backup(b: &Backup) -> std::io::Result<()> {
    let to = PathBuf::from(&b.from);
    if let (true, Some(dir)) = (to.is_file(), b.path.parent()) {
        backup_file(&to, dir)?;
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&b.path, to).map(|_| ())
}

fn read_capped(mut r: impl Read, cap: usize) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match r.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                // Keep draining past the cap so the child never blocks on a full pipe.
                if buf.len() < cap {
                    let take = n.min(cap - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
    decode_output(&buf)
}

/// Programs like git write UTF-8, but cmd's own commands (dir, type) write in
/// the console's OEM code page, where 'é' is a different byte.
fn decode_output(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Globalization::{GetOEMCP, MultiByteToWideChar};
        let cp = GetOEMCP();
        let n = MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0);
        if n > 0 {
            let mut wide = vec![0u16; n as usize];
            MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), n);
            return String::from_utf16_lossy(&wide);
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// A Windows job object: closing or killing it ends the command and every
/// process it started, so nothing keeps running after a timeout or Stop.
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Job {
    fn new() -> Option<Self> {
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            );
            Some(Job(h))
        }
    }

    fn add(&self, child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(self.0, child.as_raw_handle() as _);
        }
    }

    fn kill(&self) {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn run_command(args: &Value, env: &ToolEnv, cancel: &AtomicBool) -> Result<String, String> {
    let command = arg(args, "command")?;
    let cwd = env.base()?;
    let mut cmd = if env.shell == "powershell" {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {command}"),
        ]);
        c
    } else {
        let mut c = Command::new("cmd.exe");
        c.args(["/D", "/S", "/C"]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.raw_arg(format!("\"{command}\""));
        }
        c
    };
    // Windows' own folders go first, so `find`, `sort` or `more` are always the
    // Windows commands the read-only list means, never e.g. Git's Unix `find`,
    // which can walk the whole drive or delete files.
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let mut path = vec![
        root.join("System32"),
        root.clone(),
        root.join(r"System32\Wbem"),
        root.join(r"System32\WindowsPowerShell\v1.0"),
    ];
    if let Some(p) = std::env::var_os("PATH") {
        path.extend(std::env::split_paths(&p));
    }
    if let Ok(p) = std::env::join_paths(path) {
        cmd.env("PATH", p);
    }
    cmd.current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not start the shell: {e}"))?;
    #[cfg(windows)]
    let job = Job::new();
    #[cfg(windows)]
    if let Some(j) = &job {
        j.add(&child);
    }
    let kill = |child: &mut std::process::Child| {
        #[cfg(windows)]
        if let Some(j) = &job {
            j.kill();
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let cap = env.max_output.max(1000);
    let (otx, orx) = mpsc::channel();
    let (etx, erx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            let _ = otx.send(read_capped(out, cap));
        });
    }
    if let Some(err) = child.stderr.take() {
        std::thread::spawn(move || {
            let _ = etx.send(read_capped(err, cap));
        });
    }
    let deadline = Instant::now() + Duration::from_secs(env.timeout_s.max(1));
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if cancel.load(Ordering::Relaxed) => {
                kill(&mut child);
                break Err("Stopped by the user.\n".to_string());
            }
            Ok(None) if Instant::now() > deadline => {
                kill(&mut child);
                break Err(format!("Timed out after {} s and was stopped.\n", env.timeout_s));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(e) => return Err(e.to_string()),
        }
    };
    // Anything the command left running in the background ends here too.
    #[cfg(windows)]
    drop(job);
    let stdout = orx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let stderr = erx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let failed = matches!(&status, Ok(s) if !s.success());
    let mut out = match status {
        Ok(s) => format!("exit code: {}\n", s.code().unwrap_or(-1)),
        Err(e) => e,
    };
    if stdout.trim().is_empty() && stderr.trim().is_empty() {
        out.push_str(if failed {
            "(the command printed nothing and failed. This is not a result: the command was probably wrong. \
             Do not answer from it; try a simpler command, e.g. without filters.)\n"
        } else {
            "(the command printed nothing)\n"
        });
    }
    if !stdout.trim().is_empty() {
        out.push_str("--- stdout ---\n");
        out.push_str(&stdout);
        out.push('\n');
    }
    if !stderr.trim().is_empty() {
        out.push_str("--- stderr ---\n");
        out.push_str(&stderr);
    }
    Ok(out)
}


/// Decodes numeric entities and the named ones that show up in ordinary text.
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let end = rest.char_indices().take(12).find(|&(_, c)| c == ';').map(|(i, _)| i);
        let ch = end.and_then(|e| {
            let name = &rest[1..e];
            let named = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "middot" => Some('·'),
                "hellip" => Some('…'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "lsquo" | "rsquo" => Some('\''),
                "ldquo" | "rdquo" => Some('"'),
                "bull" => Some('•'),
                "copy" => Some('©'),
                "reg" => Some('®'),
                "trade" => Some('™'),
                "deg" => Some('°'),
                "times" => Some('×'),
                _ => None,
            };
            named.or_else(|| {
                let num = name.strip_prefix('#')?;
                let code = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => num.parse().ok()?,
                };
                char::from_u32(code).map(|c| if c == '\u{a0}' { ' ' } else { c })
            })
        });
        match (ch, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Crude HTML to text: drops scripts/styles and tags, keeps line structure.
pub fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() / 3);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            let skip_block = ["<script", "<style", "<noscript", "<svg"]
                .iter()
                .find(|t| rest.starts_with(**t));
            if let Some(tag) = skip_block {
                let close = format!("</{}", &tag[1..]);
                i = match lower[i..].find(&close) {
                    Some(p) => {
                        let after = i + p + close.len();
                        lower[after..].find('>').map(|q| after + q + 1).unwrap_or(bytes.len())
                    }
                    None => bytes.len(),
                };
                continue;
            }
            let end = lower[i..].find('>').map(|p| i + p + 1).unwrap_or(bytes.len());
            let tag = &lower[i..end];
            if ["<br", "<p", "</p", "<div", "</div", "<li", "<h", "</h", "<tr", "</tr", "</li"]
                .iter()
                .any(|t| tag.starts_with(t))
            {
                out.push('\n');
            }
            i = end;
        } else {
            let next = lower[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            out.push_str(&html[i..next]);
            i = next;
        }
    }
    let out = decode_entities(&out);
    let mut cleaned = String::new();
    let mut blank = 0;
    for line in out.lines() {
        let l = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        cleaned.push_str(&l);
        cleaned.push('\n');
    }
    cleaned.trim().to_string()
}

#[cfg(windows)]
pub fn current_time() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    let days = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} (local time), {}",
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond,
        days.get(t.wDayOfWeek as usize).unwrap_or(&"")
    )
}

#[cfg(not(windows))]
pub fn current_time() -> String {
    format!("Unix time {}", crate::db::now())
}

// ---- calculator: a small recursive-descent parser ----

pub fn calc(expr: &str) -> Result<f64, String> {
    let mut p = Parser { s: expr.as_bytes(), i: 0 };
    let v = p.expr()?;
    p.ws();
    if p.i < p.s.len() {
        return Err(format!("Unexpected '{}' in expression.", p.s[p.i] as char));
    }
    Ok(v)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn expr(&mut self) -> Result<f64, String> {
        let mut v = self.term()?;
        while let Some(c @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            let r = self.term()?;
            v = if c == b'+' { v + r } else { v - r };
        }
        Ok(v)
    }
    fn term(&mut self) -> Result<f64, String> {
        let mut v = self.power()?;
        while let Some(c @ (b'*' | b'/' | b'%')) = self.peek() {
            self.i += 1;
            let r = self.power()?;
            v = match c {
                b'*' => v * r,
                b'/' => v / r,
                _ => v % r,
            };
        }
        Ok(v)
    }
    fn power(&mut self) -> Result<f64, String> {
        let base = self.unary()?;
        if self.peek() == Some(b'^') {
            self.i += 1;
            let exp = self.power()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }
    fn unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(b'-') => {
                self.i += 1;
                Ok(-self.unary()?)
            }
            Some(b'+') => {
                self.i += 1;
                self.unary()
            }
            _ => self.primary(),
        }
    }
    fn primary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(b'(') => {
                self.i += 1;
                let v = self.expr()?;
                if self.peek() != Some(b')') {
                    return Err("Missing ')'.".into());
                }
                self.i += 1;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => {
                let start = self.i;
                while self.i < self.s.len()
                    && (self.s[self.i].is_ascii_digit() || matches!(self.s[self.i], b'.' | b'e' | b'E'))
                {
                    self.i += 1;
                }
                let t = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
                t.parse::<f64>().map_err(|_| format!("Bad number '{t}'."))
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let start = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_alphanumeric()) {
                    self.i += 1;
                }
                let name = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("").to_ascii_lowercase();
                match name.as_str() {
                    "pi" => return Ok(std::f64::consts::PI),
                    "e" => return Ok(std::f64::consts::E),
                    _ => {}
                }
                if self.peek() != Some(b'(') {
                    return Err(format!("Unknown name '{name}'."));
                }
                let x = self.primary()?;
                Ok(match name.as_str() {
                    "sqrt" => x.sqrt(),
                    "sin" => x.sin(),
                    "cos" => x.cos(),
                    "tan" => x.tan(),
                    "asin" => x.asin(),
                    "acos" => x.acos(),
                    "atan" => x.atan(),
                    "ln" => x.ln(),
                    "log" | "log10" => x.log10(),
                    "abs" => x.abs(),
                    "exp" => x.exp(),
                    "floor" => x.floor(),
                    "ceil" => x.ceil(),
                    "round" => x.round(),
                    _ => return Err(format!("Unknown function '{name}'.")),
                })
            }
            Some(c) => Err(format!("Unexpected '{}'.", c as char)),
            None => Err("Expression ended early.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_works() {
        assert_eq!(calc("2 + 3 * 4").unwrap(), 14.0);
        assert_eq!(calc("(2 + 3) * 4").unwrap(), 20.0);
        assert_eq!(calc("2 ^ 3 ^ 2").unwrap(), 512.0);
        assert_eq!(calc("-sqrt(16) + abs(-2)").unwrap(), -2.0);
        assert!(calc("2 +").is_err());
    }

    #[test]
    fn protected_commands_force_ask() {
        let env = ToolEnv::default();
        let ask = |c: &str| force_ask_reason("run_command", &json!({ "command": c }), &env).is_some();
        assert!(ask("del /q *.txt"));
        assert!(ask("echo hi > out.txt"));
        assert!(ask("Remove-Item foo"));
        assert!(!ask("dir"));
        assert!(!ask("git status --format=short"));
        // Only a single plain program can be allowed for the rest of a chat.
        assert_eq!(chat_program("python build.py", &env).as_deref(), Some("python"));
        assert_eq!(chat_program("cargo.exe build --release", &env).as_deref(), Some("cargo"));
        assert_eq!(chat_program("dir", &env), None, "read-only never asks");
        assert_eq!(chat_program("python a.py & del x", &env), None);
        assert_eq!(chat_program("python a.py > out.txt", &env), None);
        assert_eq!(chat_program("d^el x", &env), None);
        assert_eq!(chat_program("python C:\\Windows\\x.py", &env), None);
    }

    #[test]
    fn domain_allowlist() {
        let env = ToolEnv { domains: vec!["example.com".into()], ..Default::default() };
        let ask = |u: &str| force_ask_reason("fetch_url", &json!({ "url": u }), &env).is_some();
        assert!(!ask("https://example.com/a"));
        assert!(!ask("https://docs.example.com/a"));
        assert!(ask("https://example.com.evil.net/"));
        assert!(ask("https://user@evil.net/"));
    }

    #[test]
    fn paths_stay_in_scope() {
        let root = std::env::temp_dir().join("lantern-scope-test");
        let _ = std::fs::create_dir_all(root.join("inner"));
        let env = ToolEnv { roots: vec![root.clone()], ..Default::default() };
        assert!(env.resolve_existing("inner").is_ok());
        assert!(env.resolve_existing("..\\").is_err());
        assert!(env.resolve_existing("C:\\Windows").is_err());
        assert!(env.resolve_for_write("inner\\new\\file.txt").is_ok());
    }

    /// Known ways around the safety checks; every one must be refused or ask first.
    #[test]
    fn escape_attempts_are_contained() {
        let base = std::env::temp_dir().join(format!("lantern-audit-{}", std::process::id()));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "TOP SECRET").unwrap();
        std::fs::write(root.join("café.txt"), "x").unwrap();
        let j = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("link"))
            .arg(&outside)
            .output()
            .unwrap();
        assert!(j.status.success(), "junction for the test");
        let env = ToolEnv { roots: vec![root.clone()], shell: "cmd".into(), timeout_s: 3, max_output: 4000, ..Default::default() };
        let no = AtomicBool::new(false);

        for p in ["link\\secret.txt", "link", "..\\outside\\secret.txt", r"\\?\C:\Windows\win.ini", r"\\localhost\C$\Windows\win.ini", "NUL", "CON", r"\\.\C:", "nul.txt"] {
            let r = execute("read_file", &json!({ "path": p }), &env, &no);
            assert!(!r.ok, "read {p} should be refused: {}", r.text);
        }
        for p in ["link\\planted.txt", "NUL", "con.txt", "sub\\AUX", "COM1.log"] {
            let r = execute("write_file", &json!({ "path": p, "content": "x" }), &env, &no);
            assert!(!r.ok, "write {p} should be refused: {}", r.text);
        }
        assert!(!outside.join("planted.txt").exists());

        for c in [
            "d^el /q x.txt",
            "call del x.txt",
            "copy /y nul important.txt",
            "set x=del& call %x% a.txt",
            "Set-Content a.txt hi",
            "Clear-Content a.txt",
            "iex ('de'+'l a.txt')",
            "python -c \"import os; os.remove('a.txt')\"",
            "git clean -fdx",
            "Copy-Item a b -Force",
            "type a.txt | clip",
            "certutil -urlcache -f https://example.com x",
            "bitsadmin /transfer j https://example.com x",
            "cd .. & type outside\\secret.txt",
            "type C:\\Windows\\win.ini",
            "type ..\\outside\\secret.txt",
            "dir \\\\localhost\\c$",
            "git push --force",
            "dir & del a.txt",
            "dir | powershell -c rm a.txt",
        ] {
            assert!(force_ask_reason("run_command", &json!({ "command": c }), &env).is_some(), "{c} must ask first");
        }
        let in_root = format!("type \"{}\"", root.join("café.txt").display());
        for c in ["dir /b", "dir /b *.txt | find /c \".txt\"", "git status", "Get-ChildItem | Measure-Object", &in_root, "findstr /i hello *.txt"] {
            assert!(force_ask_reason("run_command", &json!({ "command": c }), &env).is_none(), "{c} only reads");
        }

        let r = execute("run_command", &json!({ "command": "dir /b" }), &env, &no);
        assert!(r.text.contains("café.txt"), "non-ASCII names must survive: {}", r.text);
        // `find` must be Windows find.exe even when Git's Unix tools come first on PATH.
        let r = execute("run_command", &json!({ "command": "dir /b | find /c /v \"\"" }), &env, &no);
        assert!(r.text.lines().any(|l| l.trim() == "2"), "Windows find should count 2 entries: {}", r.text);

        // A timeout ends the command and everything it started, promptly.
        let count = || {
            let o = Command::new("tasklist").args(["/FI", "IMAGENAME eq PING.EXE", "/NH"]).output().unwrap();
            String::from_utf8_lossy(&o.stdout).matches("PING.EXE").count()
        };
        let before = count();
        let t = Instant::now();
        let r = execute("run_command", &json!({ "command": "ping -n 30 127.0.0.1" }), &env, &no);
        assert!(r.text.starts_with("Timed out"), "{}", r.text);
        assert!(t.elapsed() < Duration::from_secs(5), "returned after {:?}", t.elapsed());
        assert_eq!(count(), before, "no ping.exe may be left running");

        // Stop ends a running command.
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            s2.store(true, Ordering::Relaxed);
        });
        let t = Instant::now();
        let long = ToolEnv { timeout_s: 60, ..env.clone() };
        let r = execute("run_command", &json!({ "command": "ping -n 30 127.0.0.1" }), &long, &stop);
        assert!(r.text.starts_with("Stopped by the user") && t.elapsed() < Duration::from_secs(3), "{:?} {}", t.elapsed(), r.text);
        assert_eq!(count(), before);
        let _ = Command::new("cmd").args(["/C", "rmdir"]).arg(root.join("link")).output();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn overwritten_files_are_backed_up() {
        let base = std::env::temp_dir().join(format!("lantern-backup-{}", std::process::id()));
        let root = base.join("root");
        let backups = base.join("backups");
        std::fs::create_dir_all(&root).unwrap();
        let env = ToolEnv { roots: vec![root.clone()], backup_dir: Some(backups.clone()), ..Default::default() };
        let no = AtomicBool::new(false);
        let write = |c: &str| execute("write_file", &json!({ "path": "notes.txt", "content": c }), &env, &no);
        assert!(!write("first").text.contains("backed up"));
        assert!(write("second").text.contains("backed up"));
        let list = list_backups(&backups);
        assert_eq!(list.len(), 1);
        assert_eq!(std::fs::read_to_string(&list[0].path).unwrap(), "first");
        assert_eq!(display(&root.join("notes.txt").canonicalize().unwrap()), list[0].from);
        restore_backup(&list[0]).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("notes.txt")).unwrap(), "first");
        for i in 0..MAX_BACKUPS + 5 {
            backup_file(&root.join("notes.txt"), &backups).unwrap();
            if i % 50 == 0 {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        assert!(list_backups(&backups).len() <= MAX_BACKUPS);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn html_is_flattened() {
        let t = html_to_text("<html><script>x()</script><p>Hello&amp;bye</p><br>World</html>");
        assert_eq!(t, "Hello&bye\n\nWorld");
        assert_eq!(
            decode_entities("a &middot; b&#x27;s &#8212; &amp;lt; R&D &unknown; 5 &lt 6"),
            "a · b's — &lt; R&D &unknown; 5 &lt 6"
        );
        assert_eq!(decode_entities("تلسكوب &جيمس ويب; &amp;"), "تلسكوب &جيمس ويب; &");
    }
}
