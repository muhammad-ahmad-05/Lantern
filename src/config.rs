use crate::tools::{self, Perm};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub ollama_url: String,
    pub default_model: String,
    pub close_to_tray: bool,
    pub show_on_approval: bool,
    pub theme: String,
    pub num_ctx: u32,
    pub overflow: String,
    pub reply_reserve: u32,
    pub keep_alive: String,
    pub unload_on_quit: bool,
    /// Unload other models before a reply so only one sits in RAM.
    pub single_model: bool,
    pub chat_max_steps: u32,
    pub perms: BTreeMap<String, Perm>,
    pub allowed_dirs: Vec<String>,
    pub shell: String,
    pub cmd_timeout_s: u64,
    pub max_tool_output: usize,
    /// Domains fetch_url may open without asking. Only used in Direct mode.
    pub fetch_domains: Vec<String>,
    /// "off", "tor", "tor_bridges" or "direct".
    pub browsing: String,
    /// "obfs4", "snowflake" or "custom".
    pub bridge_type: String,
    pub custom_bridges: String,
    /// Stop Tor after this many idle minutes; 0 keeps it running.
    pub tor_idle_minutes: u32,
    /// Folder of the Tor Expert Bundle; empty finds it next to the app.
    pub tor_dir: String,
    /// New chats start with web tools on.
    pub new_chat_web: bool,
    pub image_count: u32,
    /// Let the AI find videos and play them in the chat (sandboxed). Off until the user turns it on.
    pub videos: bool,
    /// "strict", "moderate" or "off" for web and image searches.
    pub safe_search: String,
    /// Searches containing these words or phrases are refused, and results containing them dropped.
    pub blocked_terms: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ollama_url: "http://127.0.0.1:11434".into(),
            default_model: String::new(),
            close_to_tray: true,
            show_on_approval: true,
            theme: "system".into(),
            num_ctx: 4096,
            overflow: "trim".into(),
            reply_reserve: 1024,
            keep_alive: "5m".into(),
            unload_on_quit: false,
            single_model: true,
            chat_max_steps: 8,
            perms: tools::default_perms(),
            allowed_dirs: Vec::new(),
            shell: "cmd".into(),
            cmd_timeout_s: 30,
            max_tool_output: 16_000,
            fetch_domains: Vec::new(),
            browsing: "tor".into(),
            bridge_type: "obfs4".into(),
            custom_bridges: String::new(),
            tor_idle_minutes: 10,
            tor_dir: String::new(),
            new_chat_web: true,
            image_count: 6,
            videos: false,
            safe_search: "moderate".into(),
            blocked_terms: Vec::new(),
        }
    }
}

/// Per-model generation settings. Zero / empty / -1 mean "use the default".
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Preset {
    pub system_prompt: String,
    pub temperature: f32,
    pub top_p: f32,
    pub num_ctx: u32,
    pub num_thread: u32,
    pub num_gpu: i32,
    pub keep_alive: String,
    /// "auto", "on" or "off"
    pub think: String,
}

impl Default for Preset {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            temperature: 0.7,
            top_p: 0.9,
            num_ctx: 0,
            num_thread: 0,
            num_gpu: -1,
            keep_alive: String::new(),
            think: "auto".into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Agent {
    #[serde(skip)]
    pub id: i64,
    pub name: String,
    pub model: String,
    pub system_prompt: String,
    pub tools: Vec<String>,
    /// Replaces the app-wide permission for these tools; missing ones follow the app setting.
    pub perms: BTreeMap<String, Perm>,
    pub max_steps: u32,
    pub max_minutes: u32,
    pub workdir: String,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            id: 0,
            name: "New agent".into(),
            model: String::new(),
            system_prompt: "You are a careful assistant that completes tasks step by step using the \
                available tools. Say briefly what you are about to do, check each result, and stop \
                with a short summary when the task is done."
                .into(),
            tools: vec![
                "list_dir".into(),
                "read_file".into(),
                "current_time".into(),
                "calculator".into(),
            ],
            perms: BTreeMap::new(),
            max_steps: 15,
            max_minutes: 10,
            workdir: String::new(),
        }
    }
}

impl Agent {
    pub fn researcher() -> Self {
        Self {
            name: "Researcher".into(),
            system_prompt: "You are a research assistant with private web access. Search before answering \
                questions about facts you are not sure of, read the most relevant results with fetch_url, \
                and use image_search whenever pictures would help or are asked for. Answer concisely and \
                name your sources."
                .into(),
            tools: vec!["web_search".into(), "image_search".into(), "fetch_url".into(), "current_time".into()],
            max_steps: 8,
            ..Default::default()
        }
    }
}

/// `%APPDATA%\Lantern`, or `<exe dir>\data` when a file named `portable` sits next to the exe.
pub fn data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable").exists() {
                return dir.join("data");
            }
        }
    }
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lantern")
}
