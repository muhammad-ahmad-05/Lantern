use crate::config::{self, Agent, Preset, Settings};
use crate::db::{AuditRow, Chat, Db, Msg};
use crate::ollama::{gb, Client, Loaded, ModelInfo, ShowInfo};
use crate::runner::{self, ApprovalReq, Decision, Event, Link, Overflow, RunSpec};
use crate::tools::{self, Perm, ToolEnv};
use crate::{context, db, net, sys, theme, tray, video, web};
use base64::Engine;
use eframe::egui::{self, Align2, Color32, Key, KeyboardShortcut, Modifiers, RichText, ViewportCommand};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Chat,
    Models,
    Agents,
    Tools,
    Settings,
}

pub struct ActiveRun {
    pub chat_id: i64,
    pub cancel: Arc<AtomicBool>,
    pub partial: String,
    pub partial_thinking: String,
    pub status: String,
    pub started: Instant,
}

pub struct PendingApproval {
    pub req: ApprovalReq,
    pub edited: String,
}

pub struct PullState {
    pub name: String,
    pub status: String,
    pub completed: u64,
    pub total: u64,
    pub cancel: Arc<AtomicBool>,
}

pub struct Attachment {
    pub name: String,
    pub text: Option<String>,
    pub image_b64: Option<String>,
}

pub enum Confirm {
    DeleteChat(i64, String),
    DeleteModel(String),
    DeleteAgent(i64, String),
    /// Model name and the warning shown.
    LowRam(String, String),
    /// The user pressed play while video playback is off.
    EnableVideos(db::Media),
}

pub struct LanternApp {
    pub ctx: egui::Context,
    pub db: Db,
    pub db_path: PathBuf,
    pub data_dir: PathBuf,
    pub settings: Settings,
    pub settings_dirty: bool,
    pub tx: Sender<Event>,
    pub rx: Receiver<Event>,
    pub page: Page,

    pub chats: Vec<Chat>,
    pub search: String,
    pub show_archived: bool,
    pub current: Option<Chat>,
    pub messages: Vec<Msg>,
    pub heights: HashMap<i64, f32>,
    /// (estimated tokens used, window size, messages that would be dropped)
    pub estimate: (usize, usize, usize),
    pub input: String,
    pub attachments: Vec<Attachment>,

    pub models: Vec<ModelInfo>,
    pub loaded: Vec<Loaded>,
    pub caps: HashMap<String, ShowInfo>,
    pub caps_pending: HashSet<String>,
    pub ollama_version: Option<String>,
    pub ollama_error: Option<String>,
    pub pull: Option<PullState>,
    pub pull_name: String,
    pub presets: HashMap<String, Preset>,
    pub preset_edit: Option<(String, Preset)>,
    pub agents: Vec<Agent>,
    pub agent_edit: Option<Agent>,
    /// Backups shown on the Tools page; None reloads them.
    pub backups: Option<Vec<tools::Backup>>,
    /// The user chose to load this model despite the low-memory warning.
    pub ram_ok_for: Option<String>,

    pub run: Option<ActiveRun>,
    pub approval: Option<PendingApproval>,
    pub chat_allowed: HashMap<i64, Arc<Mutex<HashSet<String>>>>,
    pub inspect: Arc<Mutex<String>>,
    pub inspector_open: bool,

    pub md: egui_commonmark::CommonMarkCache,
    pub meter: sys::Meter,
    pub hwnd: Arc<AtomicIsize>,
    pub visible: Arc<AtomicBool>,
    pub quit: Arc<AtomicBool>,
    pub quitting: bool,
    pub tray: Option<tray_icon::TrayIcon>,

    pub toast: Option<(String, Instant)>,
    pub error: Option<String>,
    pub rename: Option<(i64, String)>,
    /// Folder being renamed: (old name, text being typed).
    pub rename_folder: Option<(String, String)>,
    /// Only chats with this tag are listed.
    pub tag_filter: Option<String>,
    /// Text typed in a chat's "new folder" / "add tag" menu box.
    pub menu_text: String,
    pub confirm: Option<Confirm>,
    pub edit_msg: Option<(i64, String)>,
    pub audit: Vec<AuditRow>,
    pub new_dir: String,
    pub new_domain: String,
    pub new_blocked: String,
    pub show_system: bool,
    pub focus_input: bool,
    pub focus_search: bool,
    pub was_focused: bool,

    pub tor: Arc<net::TorManager>,
    pub tor_check: Option<Result<String, String>>,
    pub tor_checking: bool,
    /// Images per tool message for the open chat.
    pub media: HashMap<i64, Vec<db::Media>>,
    pub thumbs: HashMap<i64, Option<egui::TextureHandle>>,
    pub viewer: Option<(db::Media, egui::TextureHandle)>,
    /// The video playing in the open chat, if any.
    pub video: Option<VideoView>,
    pub video_volume: f32,
}

pub struct VideoView {
    pub media_id: i64,
    pub player: video::Player,
    pub tex: Option<egui::TextureHandle>,
    /// Where the seek bar is being dragged to.
    pub seek_drag: Option<f64>,
}

pub fn title_from(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("New chat").trim();
    let mut t: String = line.chars().take(48).collect();
    if line.chars().count() > 48 {
        t.push('…');
    }
    t
}

impl LanternApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::install(&ctx);

        let data_dir = config::data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let db_path = data_dir.join("lantern.db");
        let db = Db::open(&db_path)
            .unwrap_or_else(|e| panic!("Could not open the database at {}: {e}", db_path.display()));
        let mut settings: Settings = db
            .get_setting("settings")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for (k, v) in tools::default_perms() {
            settings.perms.entry(k).or_insert(v);
        }
        theme::set_preference(&ctx, &settings.theme);
        let presets = db
            .presets()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(m, j)| serde_json::from_str(&j).ok().map(|p| (m, p)))
            .collect();

        let hwnd = Arc::new(AtomicIsize::new(0));
        if let Ok(h) = cc.window_handle() {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                hwnd.store(w.hwnd.get(), Ordering::Relaxed);
            }
        }
        let visible = Arc::new(AtomicBool::new(true));
        let quit = Arc::new(AtomicBool::new(false));
        let tray = tray::create(ctx.clone(), hwnd.clone(), visible.clone(), quit.clone());
        let (tx, rx) = mpsc::channel();

        let mut app = Self {
            ctx,
            db,
            db_path,
            data_dir,
            settings,
            settings_dirty: false,
            tx,
            rx,
            page: Page::Chat,
            chats: Vec::new(),
            search: String::new(),
            show_archived: false,
            current: None,
            messages: Vec::new(),
            heights: HashMap::new(),
            estimate: (0, 0, 0),
            input: String::new(),
            attachments: Vec::new(),
            models: Vec::new(),
            loaded: Vec::new(),
            caps: HashMap::new(),
            caps_pending: HashSet::new(),
            ollama_version: None,
            ollama_error: None,
            pull: None,
            pull_name: String::new(),
            presets,
            preset_edit: None,
            agents: Vec::new(),
            agent_edit: None,
            backups: None,
            ram_ok_for: None,
            run: None,
            approval: None,
            chat_allowed: HashMap::new(),
            inspect: Arc::new(Mutex::new(String::new())),
            inspector_open: false,
            md: egui_commonmark::CommonMarkCache::default(),
            meter: sys::Meter::new(),
            hwnd,
            visible,
            quit,
            quitting: false,
            tray,
            toast: None,
            error: None,
            rename: None,
            rename_folder: None,
            tag_filter: None,
            menu_text: String::new(),
            confirm: None,
            edit_msg: None,
            audit: Vec::new(),
            new_dir: String::new(),
            new_domain: String::new(),
            new_blocked: String::new(),
            show_system: false,
            focus_input: true,
            focus_search: false,
            was_focused: true,
            tor: net::TorManager::new(Some(cc.egui_ctx.clone())),
            tor_check: None,
            tor_checking: false,
            media: HashMap::new(),
            thumbs: HashMap::new(),
            viewer: None,
            video: None,
            video_volume: 0.8,
        };
        app.apply_browsing();
        app.load_agents();
        app.reload_chats();
        if let Some(id) = app.chats.first().map(|c| c.id) {
            app.open_chat(id);
        }
        app.refresh_ollama();
        app
    }

    // ---------- background work ----------

    pub fn link(&self) -> Link {
        Link {
            tx: self.tx.clone(),
            ctx: self.ctx.clone(),
            visible: self.visible.clone(),
            hwnd: self.hwnd.clone(),
        }
    }

    pub fn client(&self) -> Client {
        Client::new(&self.settings.ollama_url)
    }

    pub fn refresh_ollama(&self) {
        let c = self.client();
        let link = self.link();
        std::thread::spawn(move || {
            let v = c.version();
            let ok = v.is_ok();
            link.send(Event::Version(v));
            if ok {
                link.send(Event::Models(c.tags()));
                link.send(Event::Loaded(c.ps()));
            }
        });
    }

    pub fn refresh_ps(&self) {
        let c = self.client();
        let link = self.link();
        std::thread::spawn(move || link.send(Event::Loaded(c.ps())));
    }

    pub fn fetch_caps(&mut self, model: &str) {
        if model.is_empty() || self.caps.contains_key(model) || !self.caps_pending.insert(model.to_string()) {
            return;
        }
        let c = self.client();
        let link = self.link();
        let name = model.to_string();
        std::thread::spawn(move || {
            let r = c.show(&name);
            link.send(Event::Show(name, r));
        });
    }

    pub fn unload_model(&self, name: &str) {
        let c = self.client();
        let link = self.link();
        let name = name.to_string();
        std::thread::spawn(move || {
            if let Err(e) = c.unload(&name) {
                link.send(Event::Toast(e));
                link.send(Event::Loaded(c.ps()));
                return;
            }
            // Ollama answers at once but frees the memory a few seconds later,
            // so wait until the model is really gone before showing it as unloaded.
            let started = std::time::Instant::now();
            loop {
                let ps = c.ps();
                let gone = ps.as_ref().map(|l| !l.iter().any(|m| m.name == name)).unwrap_or(true);
                if gone || started.elapsed() > std::time::Duration::from_secs(20) {
                    link.send(Event::Toast(if gone {
                        format!("Unloaded {name}")
                    } else {
                        format!("{name} is still in memory; it may be busy with a reply")
                    }));
                    link.send(Event::Loaded(ps));
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        });
    }

    pub fn delete_model(&self, name: &str) {
        let c = self.client();
        let link = self.link();
        let name = name.to_string();
        std::thread::spawn(move || {
            match c.delete(&name) {
                Ok(()) => link.send(Event::Toast(format!("Deleted {name}"))),
                Err(e) => link.send(Event::Toast(e)),
            }
            link.send(Event::Models(c.tags()));
        });
    }

    pub fn start_pull(&mut self) {
        let name = self.pull_name.trim().to_string();
        if name.is_empty() || self.pull.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.pull = Some(PullState {
            name: name.clone(),
            status: "starting".into(),
            completed: 0,
            total: 0,
            cancel: cancel.clone(),
        });
        let c = self.client();
        let link = self.link();
        std::thread::spawn(move || {
            let r = c.pull(&name, &cancel, |status, completed, total| {
                link.send(Event::Pull { status: status.to_string(), completed, total });
            });
            link.send(Event::PullDone(r.map(|_| name)));
            link.send(Event::Models(c.tags()));
        });
    }

    pub fn start_ollama(&mut self) {
        let mut cmd = std::process::Command::new("ollama");
        cmd.arg("serve");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_0008); // CREATE_NO_WINDOW | DETACHED_PROCESS
        }
        match cmd.spawn() {
            Ok(_) => {
                self.toast("Starting Ollama…");
                let c = self.client();
                let link = self.link();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        std::thread::sleep(Duration::from_millis(500));
                        if let Ok(v) = c.version() {
                            link.send(Event::Version(Ok(v)));
                            link.send(Event::Models(c.tags()));
                            link.send(Event::Loaded(c.ps()));
                            return;
                        }
                    }
                    link.send(Event::Toast("Ollama did not start within 10 seconds.".into()));
                });
            }
            Err(e) => self.error = Some(format!("Could not start Ollama: {e}")),
        }
    }

    // ---------- events from workers ----------

    fn handle_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Delta { chat_id, content, thinking } => {
                    if let Some(r) = self.run.as_mut().filter(|r| r.chat_id == chat_id) {
                        r.partial.push_str(&content);
                        r.partial_thinking.push_str(&thinking);
                    }
                }
                Event::MessagesChanged { chat_id } => {
                    if let Some(r) = self.run.as_mut().filter(|r| r.chat_id == chat_id) {
                        r.partial.clear();
                        r.partial_thinking.clear();
                    }
                    if self.current.as_ref().map(|c| c.id) == Some(chat_id) {
                        self.reload_messages();
                    }
                    self.reload_chats();
                }
                Event::Approval(req) => {
                    self.approval = Some(PendingApproval { edited: req.args.clone(), req });
                }
                Event::Status { chat_id, text } => match self.run.as_mut().filter(|r| r.chat_id == chat_id) {
                    Some(r) => r.status = text,
                    None => self.toast(&text),
                },
                Event::Context { chat_id, used, total, dropped } => {
                    if self.current.as_ref().map(|c| c.id) == Some(chat_id) {
                        self.estimate = (used, total, dropped);
                    }
                }
                Event::Finished { chat_id, error } => {
                    let status = self.run.take().map(|r| r.status).unwrap_or_default();
                    self.approval = None;
                    if status.starts_with("Stopped") {
                        self.toast(&status);
                    }
                    if let Some(e) = error {
                        self.error = Some(e);
                    }
                    if self.current.as_ref().map(|c| c.id) == Some(chat_id) {
                        self.reload_messages();
                    }
                    self.refresh_ps();
                }
                Event::Version(r) => match r {
                    Ok(v) => {
                        self.ollama_version = Some(v);
                        self.ollama_error = None;
                    }
                    Err(e) => {
                        self.ollama_version = None;
                        self.ollama_error = Some(e);
                    }
                },
                Event::Models(r) => match r {
                    Ok(m) => {
                        self.models = m;
                        let names: Vec<String> = self.models.iter().map(|m| m.name.clone()).collect();
                        for n in names {
                            self.fetch_caps(&n);
                        }
                    }
                    Err(e) => self.ollama_error = Some(e),
                },
                Event::Loaded(r) => {
                    if let Ok(l) = r {
                        self.loaded = l;
                    }
                }
                Event::Show(name, r) => {
                    self.caps_pending.remove(&name);
                    if let Ok(info) = r {
                        self.caps.insert(name, info);
                        self.recompute_estimate();
                    }
                }
                Event::Pull { status, completed, total } => {
                    if let Some(p) = &mut self.pull {
                        p.status = status;
                        if total > 0 {
                            p.completed = completed;
                            p.total = total;
                        }
                    }
                }
                Event::PullDone(r) => {
                    self.pull = None;
                    match r {
                        Ok(name) => {
                            self.toast(&format!("Pulled {name}"));
                            self.pull_name.clear();
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Event::Toast(t) => self.toast(&t),
                Event::TorCheck(r) => {
                    self.tor_checking = false;
                    self.tor_check = Some(r);
                }
            }
        }
    }

    pub fn toast(&mut self, text: &str) {
        self.toast = Some((text.to_string(), Instant::now()));
    }

    // ---------- chats ----------

    pub fn reload_chats(&mut self) {
        self.chats = self.db.list_chats(&self.search, self.show_archived).unwrap_or_default();
    }

    pub fn open_chat(&mut self, id: i64) {
        self.current = self.db.get_chat(id).ok().flatten();
        self.page = Page::Chat;
        self.heights.clear();
        self.thumbs.clear();
        self.viewer = None;
        self.video = None;
        self.edit_msg = None;
        self.show_system = false;
        self.reload_messages();
        if let Some(c) = self.current.clone() {
            let m = self.chat_model(&c);
            self.fetch_caps(&m);
        }
        self.focus_input = true;
    }

    pub fn reload_messages(&mut self) {
        self.media.clear();
        match self.current.as_ref().map(|c| c.id) {
            Some(id) => {
                self.messages = self.db.messages(id).unwrap_or_default();
                for m in self.db.media_for_chat(id).unwrap_or_default() {
                    self.media.entry(m.msg_id).or_default().push(m);
                }
                if let Ok(Some(fresh)) = self.db.get_chat(id) {
                    self.current = Some(fresh);
                }
            }
            None => self.messages.clear(),
        }
        self.recompute_estimate();
    }

    pub fn recompute_estimate(&mut self) {
        let Some(c) = self.current.clone() else {
            self.estimate = (0, 0, 0);
            return;
        };
        let num_ctx = self.chat_num_ctx(&c);
        let tools = tools::schemas(&self.chat_tools(&c), &self.settings.shell);
        let extra = if tools.is_empty() {
            0
        } else {
            context::est_tokens(&serde_json::to_string(&tools).unwrap_or_default())
        };
        let b = context::build(
            &self.chat_system(&c),
            &c.summary,
            &self.messages,
            num_ctx,
            self.settings.reply_reserve as usize,
            extra,
        );
        self.estimate = (b.used, num_ctx, b.dropped.len());
    }

    pub fn new_chat(&mut self, agent_id: Option<i64>) {
        let agent_model = agent_id
            .and_then(|id| self.agents.iter().find(|a| a.id == id))
            .map(|a| a.model.clone())
            .unwrap_or_default();
        let model = if !agent_model.is_empty() {
            agent_model
        } else if !self.settings.default_model.is_empty() {
            self.settings.default_model.clone()
        } else {
            self.models.first().map(|m| m.name.clone()).unwrap_or_default()
        };
        let tools = if self.settings.new_chat_web && self.browsing_mode() != net::Mode::Off { db::TOOLS_WEB } else { 0 };
        let chat = Chat { title: "New chat".into(), model, agent_id, tools, ..Default::default() };
        match self.db.create_chat(&chat) {
            Ok(id) => {
                self.search.clear();
                self.reload_chats();
                self.open_chat(id);
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Saves `self.current` and refreshes everything that depends on it.
    pub fn save_current(&mut self) {
        if let Some(c) = &self.current {
            if let Err(e) = self.db.update_chat(c) {
                self.error = Some(e.to_string());
            }
        }
        self.reload_chats();
        self.recompute_estimate();
    }

    pub fn update_chat(&mut self, id: i64, f: impl FnOnce(&mut Chat)) {
        if let Ok(Some(mut c)) = self.db.get_chat(id) {
            f(&mut c);
            let _ = self.db.update_chat(&c);
            if self.current.as_ref().map(|x| x.id) == Some(id) {
                self.current = Some(c);
            }
        }
        self.reload_chats();
    }

    pub fn rename_folder(&mut self, old: &str, new: &str) {
        let _ = self.db.rename_folder(old, new);
        if let Some(c) = self.current.as_mut().filter(|c| c.folder == old) {
            c.folder = new.trim().to_string();
        }
        self.reload_chats();
    }

    pub fn delete_chat(&mut self, id: i64) {
        if self.run.as_ref().map(|r| r.chat_id) == Some(id) {
            self.stop_run();
        }
        let _ = self.db.delete_chat(id);
        if self.current.as_ref().map(|c| c.id) == Some(id) {
            self.current = None;
            self.messages.clear();
            self.video = None;
        }
        self.reload_chats();
    }

    pub fn chat_agent(&self, c: &Chat) -> Option<&Agent> {
        c.agent_id.and_then(|id| self.agents.iter().find(|a| a.id == id))
    }

    pub fn chat_model(&self, c: &Chat) -> String {
        if !c.model.is_empty() {
            return c.model.clone();
        }
        if let Some(a) = self.chat_agent(c).filter(|a| !a.model.is_empty()) {
            return a.model.clone();
        }
        if !self.settings.default_model.is_empty() {
            return self.settings.default_model.clone();
        }
        self.models.first().map(|m| m.name.clone()).unwrap_or_default()
    }

    pub fn chat_num_ctx(&self, c: &Chat) -> usize {
        if c.num_ctx > 0 {
            return c.num_ctx as usize;
        }
        let p = self.presets.get(&self.chat_model(c)).map(|p| p.num_ctx).unwrap_or(0);
        if p > 0 {
            p as usize
        } else {
            self.settings.num_ctx.max(512) as usize
        }
    }

    pub fn chat_overflow(&self, c: &Chat) -> String {
        if c.overflow.is_empty() {
            self.settings.overflow.clone()
        } else {
            c.overflow.clone()
        }
    }

    pub fn chat_system(&self, c: &Chat) -> String {
        if !c.system_prompt.trim().is_empty() {
            return c.system_prompt.clone();
        }
        if let Some(a) = self.chat_agent(c) {
            return a.system_prompt.clone();
        }
        self.presets.get(&self.chat_model(c)).map(|p| p.system_prompt.clone()).unwrap_or_default()
    }

    /// App-wide permissions with the chat's agent overrides applied.
    pub fn chat_perms(&self, c: &Chat) -> BTreeMap<String, Perm> {
        let mut perms = self.settings.perms.clone();
        if let Some(a) = self.chat_agent(c) {
            perms.extend(a.perms.iter().map(|(k, v)| (k.clone(), *v)));
        }
        perms
    }

    /// Tool names offered to the model in this chat (Off tools are never offered).
    pub fn chat_tools(&self, c: &Chat) -> Vec<String> {
        let web_on = self.browsing_mode() != net::Mode::Off;
        let perms = self.chat_perms(c);
        let enabled = |n: &str| {
            perms.get(n).copied().unwrap_or(Perm::Ask) != Perm::Off && (web_on || !web::is_web_tool(n))
        };
        let names: Vec<String> = if let Some(a) = self.chat_agent(c) {
            a.tools.iter().filter(|t| enabled(t)).cloned().collect()
        } else {
            tools::TOOLS
                .iter()
                .map(|t| t.name)
                .filter(|t| {
                    let flag = if web::is_web_tool(t) { db::TOOLS_WEB } else { db::TOOLS_LOCAL };
                    c.tools & flag != 0 && enabled(t)
                })
                .map(String::from)
                .collect()
        };
        let model = self.chat_model(c);
        if self.caps.get(&model).map(|i| !i.has("tools")).unwrap_or(false) {
            return Vec::new();
        }
        names
    }

    // ---------- running ----------

    pub fn send_message(&mut self) {
        if self.run.is_some() {
            return;
        }
        let text = self.input.trim().to_string();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        if self.current.is_none() {
            self.new_chat(None);
        }
        let Some(chat) = self.current.clone() else { return };
        let mut content = text.clone();
        let mut images = Vec::new();
        let mut first_name = String::new();
        for a in std::mem::take(&mut self.attachments) {
            if first_name.is_empty() {
                first_name = a.name.clone();
            }
            if let Some(t) = a.text {
                content.push_str(&format!("\n\n[Attached file: {}]\n```\n{}\n```", a.name, t));
            }
            if let Some(b) = a.image_b64 {
                images.push(b);
            }
        }
        let msg = Msg {
            chat_id: chat.id,
            role: "user".into(),
            content,
            images: if images.is_empty() { String::new() } else { serde_json::to_string(&images).unwrap_or_default() },
            ..Default::default()
        };
        if let Err(e) = self.db.add_msg(&msg) {
            self.error = Some(e.to_string());
            return;
        }
        if chat.title == "New chat" {
            let title = title_from(if text.is_empty() { &first_name } else { &text });
            self.update_chat(chat.id, |c| c.title = title);
        }
        self.input.clear();
        self.reload_messages();
        self.reload_chats();
        self.start_run();
    }

    pub fn start_run(&mut self) {
        if self.run.is_some() {
            return;
        }
        let Some(chat) = self.current.clone() else { return };
        let model = self.chat_model(&chat);
        if model.is_empty() {
            self.error = Some("No model selected. Pull a model on the Models page first.".into());
            return;
        }
        let preset = self.presets.get(&model).cloned().unwrap_or_default();
        let agent = self.chat_agent(&chat).cloned();
        let num_ctx = self.chat_num_ctx(&chat);
        if let Some(warning) = self.ram_warning(&model, num_ctx) {
            self.confirm = Some(Confirm::LowRam(model, warning));
            return;
        }
        let mut options = json!({ "num_ctx": num_ctx, "temperature": preset.temperature, "top_p": preset.top_p });
        if preset.num_thread > 0 {
            options["num_thread"] = json!(preset.num_thread);
        }
        if preset.num_gpu >= 0 {
            options["num_gpu"] = json!(preset.num_gpu);
        }
        let caps = self.caps.get(&model).cloned();
        let think = match preset.think.as_str() {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        }
        .filter(|_| caps.as_ref().map(|c| c.has("thinking")).unwrap_or(false));
        let tool_names = self.chat_tools(&chat);
        let wants_tools = agent.is_some() || chat.tools != 0;
        if wants_tools && tool_names.is_empty() && caps.as_ref().map(|c| !c.has("tools")).unwrap_or(false) {
            self.toast(&format!("{model} does not support tools, so tools are off for this reply."));
        }
        let env = ToolEnv {
            roots: self
                .settings
                .allowed_dirs
                .iter()
                .filter(|d| !d.trim().is_empty())
                .map(|d| PathBuf::from(d.trim()))
                .collect(),
            workdir: agent
                .as_ref()
                .filter(|a| !a.workdir.trim().is_empty())
                .map(|a| PathBuf::from(a.workdir.trim())),
            shell: self.settings.shell.clone(),
            timeout_s: self.settings.cmd_timeout_s,
            max_output: self.settings.max_tool_output,
            domains: self.settings.fetch_domains.clone(),
            net: self.net(chat.id),
            image_count: self.settings.image_count.clamp(1, 12) as usize,
            backup_dir: Some(config::data_dir().join("backups")),
            safe_search: self.settings.safe_search.clone(),
            blocked_terms: self.settings.blocked_terms.clone(),
        };
        let (max_steps, max_secs) = match &agent {
            Some(a) => (a.max_steps.max(1), a.max_minutes as u64 * 60),
            None if !tool_names.is_empty() => (self.settings.chat_max_steps.max(1), 0),
            None => (1, 0),
        };
        let keep_alive = if preset.keep_alive.trim().is_empty() {
            self.settings.keep_alive.clone()
        } else {
            preset.keep_alive.clone()
        };
        let spec = RunSpec {
            chat_id: chat.id,
            base_url: self.settings.ollama_url.clone(),
            db_path: self.db_path.clone(),
            model,
            options,
            keep_alive,
            think,
            tools: tool_names,
            perms: self.chat_perms(&chat),
            chat_allowed: self.chat_allowed.entry(chat.id).or_default().clone(),
            env,
            max_steps,
            max_secs,
            num_ctx,
            reserve: self.settings.reply_reserve as usize,
            overflow: Overflow::parse(&self.chat_overflow(&chat)),
            system_prompt: self.chat_system(&chat),
            inspect: self.inspect.clone(),
            show_on_approval: self.settings.show_on_approval,
            single_model: self.settings.single_model,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        runner::spawn(spec, cancel.clone(), self.link());
        self.run = Some(ActiveRun {
            chat_id: chat.id,
            cancel,
            partial: String::new(),
            partial_thinking: String::new(),
            status: String::new(),
            started: Instant::now(),
        });
        self.error = None;
    }

    /// A warning when loading `model` would likely leave Windows short of memory.
    fn ram_warning(&self, model: &str, num_ctx: usize) -> Option<String> {
        if self.ram_ok_for.as_deref() == Some(model) || self.loaded.iter().any(|l| l.name == model) {
            return None;
        }
        let size = self.models.iter().find(|m| m.name == model)?.size;
        // Weights plus a rough allowance for the context cache and runtime.
        let need = size + num_ctx as u64 * 100_000 + 300_000_000;
        let (_, avail) = sys::memory();
        let freed: u64 = if self.settings.single_model { self.loaded.iter().map(|l| l.size).sum() } else { 0 };
        let have = avail + freed;
        if avail == 0 || need <= have {
            return None;
        }
        Some(format!(
            "{model} needs about {} of memory, but only about {} is free. Loading it may make Windows slow \
             or swap to disk. Close other apps, pick a smaller model, or lower the context size.",
            gb(need),
            gb(have)
        ))
    }

    pub fn stop_run(&mut self) {
        if let Some(r) = &self.run {
            r.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(p) = self.approval.take() {
            let _ = p.req.reply.send(Decision::Deny);
        }
    }

    /// Drops everything after the last user message and asks again.
    pub fn regenerate(&mut self) {
        if self.run.is_some() {
            return;
        }
        let Some(chat_id) = self.current.as_ref().map(|c| c.id) else { return };
        if let Some(last_user) = self.messages.iter().rev().find(|m| m.role == "user") {
            let _ = self.db.delete_after(chat_id, last_user.id);
            self.reload_messages();
            self.start_run();
        }
    }

    pub fn edit_and_resend(&mut self, id: i64, text: String) {
        if self.run.is_some() {
            return;
        }
        let Some(chat_id) = self.current.as_ref().map(|c| c.id) else { return };
        let _ = self.db.update_msg_content(id, &text);
        let _ = self.db.delete_after(chat_id, id);
        self.edit_msg = None;
        self.reload_messages();
        self.start_run();
    }

    // ---------- presets, agents, settings ----------

    pub fn save_preset(&mut self, model: &str, p: Preset) {
        if let Ok(j) = serde_json::to_string(&p) {
            let _ = self.db.set_preset(model, &j);
        }
        self.presets.insert(model.to_string(), p);
        self.recompute_estimate();
    }

    pub fn load_agents(&mut self) {
        self.agents = self
            .db
            .agents()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, j)| {
                serde_json::from_str::<Agent>(&j).ok().map(|mut a| {
                    a.id = id;
                    a
                })
            })
            .collect();
        self.agents.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    }

    pub fn save_agent(&mut self, a: &Agent) -> i64 {
        let json = serde_json::to_string(a).unwrap_or_default();
        let id = self.db.save_agent(a.id, &a.name, &json).unwrap_or(0);
        self.load_agents();
        self.recompute_estimate();
        id
    }

    pub fn save_settings(&mut self) {
        if let Ok(j) = serde_json::to_string(&self.settings) {
            let _ = self.db.set_setting("settings", &j);
        }
        self.apply_browsing();
        self.recompute_estimate();
    }

    // ---------- private browsing ----------

    pub fn browsing_mode(&self) -> net::Mode {
        net::Mode::parse(&self.settings.browsing)
    }

    /// Pushes the browsing settings to the Tor manager (Tor itself starts on first use).
    pub fn apply_browsing(&mut self) {
        let mode = self.browsing_mode();
        if !mode.uses_tor() {
            self.tor.stop();
            return;
        }
        let bundle = net::find_bundle(&self.settings.tor_dir);
        let (transport, bridges) = match (mode, bundle.as_ref()) {
            (net::Mode::TorBridges, Some(b)) if self.settings.bridge_type == "custom" => {
                let lines: Vec<String> = self
                    .settings
                    .custom_bridges
                    .lines()
                    .map(|l| l.trim().trim_start_matches("Bridge ").to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
                let kind = lines.first().and_then(|l| l.split_whitespace().next()).unwrap_or("obfs4");
                let kind = if kind == "snowflake" { "snowflake" } else { "obfs4" };
                (net::builtin_bridges(b, kind).map(|(t, _)| t), lines)
            }
            (net::Mode::TorBridges, Some(b)) => match net::builtin_bridges(b, &self.settings.bridge_type) {
                Some((t, list)) => (Some(t), list),
                None => (None, Vec::new()),
            },
            _ => (None, Vec::new()),
        };
        self.tor.configure(net::TorConfig {
            bundle,
            data_dir: self.data_dir.join("tor-data"),
            bridges,
            transport,
            idle_stop: Duration::from_secs(self.settings.tor_idle_minutes as u64 * 60),
        });
    }

    /// The network client for one run; every run gets its own Tor circuit.
    /// Downloads and plays a video from a video_search result in the sandboxed player.
    pub fn play_video(&mut self, ctx: &egui::Context, m: &db::Media) {
        self.video = None;
        if !self.settings.videos {
            // Finding videos is like finding images; playing them is opt-in, asked once.
            self.confirm = Some(Confirm::EnableVideos(m.clone()));
            return;
        }
        let Some(net) = self.current.as_ref().and_then(|c| self.net(c.id)) else {
            self.toast("Web access is off, so the video can't be downloaded.");
            return;
        };
        let url = m.source_url.clone();
        let source: video::Source = Box::new(move |total, chunk| net.stream(&url, total, chunk));
        let c = ctx.clone();
        match video::Player::start(source, move || c.request_repaint()) {
            Ok(player) => {
                player.set_volume(self.video_volume as f64);
                self.video = Some(VideoView { media_id: m.id, player, tex: None, seek_drag: None });
            }
            Err(e) => self.toast(&e),
        }
    }

    pub fn net(&self, seed: i64) -> Option<net::Net> {
        let mode = self.browsing_mode();
        (mode != net::Mode::Off).then(|| net::Net { mode, tor: self.tor.clone(), isolation: net::isolation_token(seed) })
    }

    /// Asks check.torproject.org whether our traffic arrives from Tor.
    pub fn check_connection(&mut self) {
        let Some(n) = self.net(0) else {
            self.tor_check = Some(Err("Web access is off.".into()));
            return;
        };
        self.tor_check = None;
        self.tor_checking = true;
        let link = self.link();
        std::thread::spawn(move || {
            let r = n.get_json("https://check.torproject.org/api/ip").map(|v| {
                let ip = v["IP"].as_str().unwrap_or("?");
                if v["IsTor"].as_bool() == Some(true) {
                    format!("Private: websites see a Tor exit relay ({ip}), not your address.")
                } else {
                    format!("NOT private: websites see your address {ip}.")
                }
            });
            link.send(Event::TorCheck(r));
        });
    }

    pub fn forget_tor_state(&mut self) {
        self.tor.stop();
        let _ = std::fs::remove_dir_all(self.data_dir.join("tor-data"));
        self.toast("Tor state cleared. A fresh connection is made next time.");
    }

    // ---------- media ----------

    /// Small texture for an image in the chat, decoded on first view.
    pub fn thumb(&mut self, ctx: &egui::Context, id: i64) -> Option<egui::TextureHandle> {
        if let Some(t) = self.thumbs.get(&id) {
            return t.clone();
        }
        let tex = self
            .db
            .media_bytes(id)
            .ok()
            .and_then(|b| image::load_from_memory(&b).ok())
            .map(|img| {
                let t = img.thumbnail(360, 360).to_rgba8();
                let ci = egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw());
                ctx.load_texture(format!("thumb-{id}"), ci, egui::TextureOptions::LINEAR)
            });
        self.thumbs.insert(id, tex.clone());
        tex
    }

    pub fn open_viewer(&mut self, ctx: &egui::Context, m: db::Media) {
        let tex = self.db.media_bytes(m.id).ok().and_then(|b| image::load_from_memory(&b).ok()).map(|img| {
            let t = img.to_rgba8();
            let ci = egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw());
            ctx.load_texture(format!("full-{}", m.id), ci, egui::TextureOptions::LINEAR)
        });
        match tex {
            Some(t) => self.viewer = Some((m, t)),
            None => self.toast("Could not open the image."),
        }
    }

    pub fn save_media(&mut self, m: &db::Media) {
        let Ok(bytes) = self.db.media_bytes(m.id) else { return };
        let dir = std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Downloads").join("Lantern"))
            .unwrap_or_else(|| self.data_dir.join("downloads"));
        let _ = std::fs::create_dir_all(&dir);
        let ext = if m.mime == "image/png" { "png" } else { "jpg" };
        let safe: String = m
            .title
            .chars()
            .take(60)
            .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
            .collect();
        let path = dir.join(format!("{} ({}).{ext}", safe.trim(), m.id));
        match std::fs::write(&path, bytes) {
            Ok(()) => {
                self.toast(&format!("Saved to {}", path.display()));
                let _ = std::process::Command::new("explorer").arg("/select,").arg(&path).spawn();
            }
            Err(e) => self.error = Some(format!("Could not save: {e}")),
        }
    }

    // ---------- export, attachments ----------

    pub fn export_chat(&mut self, id: i64) {
        let Ok(Some(chat)) = self.db.get_chat(id) else { return };
        let msgs = self.db.messages(id).unwrap_or_default();
        let mut md = format!("# {}\n\n", chat.title);
        for m in &msgs {
            let who = match m.role.as_str() {
                "user" => "You".to_string(),
                "assistant" => if m.model.is_empty() { "Assistant".into() } else { m.model.clone() },
                "tool" => format!("Tool result: {}", m.tool_name),
                r => r.to_string(),
            };
            md.push_str(&format!("### {who}\n\n{}\n\n", m.content));
            if !m.tool_calls.is_empty() {
                md.push_str(&format!("```json\n{}\n```\n\n", m.tool_calls));
            }
        }
        let dir = std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Documents").join("Lantern"))
            .unwrap_or_else(|| self.data_dir.join("exports"));
        let _ = std::fs::create_dir_all(&dir);
        let safe: String = chat
            .title
            .chars()
            .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
            .collect();
        let path = dir.join(format!("{} ({}).md", safe.trim(), id));
        match std::fs::write(&path, md) {
            Ok(()) => {
                self.toast(&format!("Exported to {}", path.display()));
                let _ = std::process::Command::new("explorer").arg("/select,").arg(&path).spawn();
            }
            Err(e) => self.error = Some(format!("Export failed: {e}")),
        }
    }

    pub fn attach_path(&mut self, p: &Path) {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        if ["png", "jpg", "jpeg", "webp", "gif", "bmp"].contains(&ext.as_str()) {
            if size > 10_000_000 {
                self.toast(&format!("{name} is larger than 10 MB."));
                return;
            }
            match std::fs::read(p) {
                Ok(bytes) => {
                    let model = self.current.as_ref().map(|c| self.chat_model(c)).unwrap_or_default();
                    if self.caps.get(&model).map(|c| !c.has("vision")).unwrap_or(false) {
                        self.toast(&format!("{model} cannot see images; pick a vision model to use {name}."));
                    }
                    self.attachments.push(Attachment {
                        name,
                        text: None,
                        image_b64: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
                    });
                }
                Err(e) => self.toast(&format!("Could not read {name}: {e}")),
            }
            return;
        }
        if size > 512_000 {
            self.toast(&format!("{name} is too large to attach as text (over 500 KB)."));
            return;
        }
        match std::fs::read(p).map(String::from_utf8) {
            Ok(Ok(text)) => self.attachments.push(Attachment { name, text: Some(text), image_b64: None }),
            Ok(Err(_)) => self.toast(&format!("{name} is not a text file.")),
            Err(e) => self.toast(&format!("Could not read {name}: {e}")),
        }
    }

    pub fn set_page(&mut self, p: Page) {
        if p == Page::Models && self.page != Page::Models {
            self.refresh_ollama();
            self.meter.refresh();
        }
        if p == Page::Tools {
            self.audit = self.db.audit(200).unwrap_or_default();
        }
        self.page = p;
    }

    // ---------- frame-level handling ----------

    fn handle_close(&mut self, ctx: &egui::Context) {
        if self.quit.load(Ordering::Relaxed) {
            if !self.quitting {
                self.quitting = true;
                self.shutdown();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.settings.close_to_tray && self.tray.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                sys::hide_window(self.hwnd.load(Ordering::Relaxed));
                self.visible.store(false, Ordering::Relaxed);
                sys::trim_memory();
            } else {
                self.shutdown();
            }
        }
    }

    fn shutdown(&mut self) {
        self.stop_run();
        self.tor.stop();
        if self.settings.unload_on_quit {
            let c = self.client();
            for m in &self.loaded {
                let _ = c.unload(&m.name);
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (new, search, esc) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::N)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::K)),
                i.key_pressed(Key::Escape),
            )
        });
        if new {
            self.new_chat(None);
        }
        if search {
            self.page = Page::Chat;
            self.focus_search = true;
        }
        if esc && self.approval.is_none() && self.confirm.is_none() && self.run.is_some() {
            self.stop_run();
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let files = ctx.input(|i| i.raw.dropped_files.clone());
        for f in files {
            if let Some(p) = f.path {
                self.attach_path(&p);
                self.page = Page::Chat;
            }
        }
    }

    // ---------- shared windows ----------

    fn approval_window(&mut self, ctx: &egui::Context) {
        let chat_id = match &self.approval {
            Some(p) => p.req.chat_id,
            None => return,
        };
        let chat_title = self.chats.iter().find(|c| c.id == chat_id).map(|c| c.title.clone());
        let Some(p) = &mut self.approval else { return };
        let mut decision = None;
        egui::Window::new(RichText::new("Approve tool call?").font(theme::semibold(16.0)))
            .collapsible(false)
            .resizable(true)
            .default_width(540.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("The model wants to run");
                    ui.label(RichText::new(&p.req.tool).font(theme::semibold(14.5)).color(theme::ACCENT));
                    if let Some(t) = chat_title.as_deref() {
                        ui.label(RichText::new(format!("in \"{t}\"")).weak());
                    }
                });
                if let Some(r) = &p.req.reason {
                    ui.label(RichText::new(r).color(theme::DANGER));
                }
                ui.add_space(4.0);
                ui.label(RichText::new("Arguments. You can edit them before approving.").small().weak());
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut p.edited)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(6),
                    );
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let approve = egui::Button::new(RichText::new("Approve").color(Color32::BLACK)).fill(theme::ACCENT);
                    if ui.add(approve).clicked() {
                        decision = Some(Decision::Once(p.edited.clone()));
                    }
                    if let Some(key) = &p.req.chat_key {
                        let label = match key.strip_prefix("run_command:") {
                            Some(prog) => format!("Allow every '{prog}' command in this chat"),
                            None => "Allow for this chat".to_string(),
                        };
                        if ui.button(label).clicked() {
                            decision = Some(Decision::ForChat(p.edited.clone()));
                        }
                    }
                    if ui.button("Deny").clicked() {
                        decision = Some(Decision::Deny);
                    }
                });
                ui.label(RichText::new("Ctrl+Enter approves · Esc denies").small().weak());
            });
        let (enter, esc) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter)),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if decision.is_none() && enter {
            decision = Some(Decision::Once(p.edited.clone()));
        }
        if decision.is_none() && esc {
            decision = Some(Decision::Deny);
        }
        if let Some(d) = decision {
            if let Some(p) = self.approval.take() {
                let _ = p.req.reply.send(d);
            }
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let text = match c {
            Confirm::DeleteChat(_, t) => format!("Delete the chat \"{t}\" and all its messages?"),
            Confirm::DeleteModel(m) => format!("Delete {m} from disk? You can pull it again later."),
            Confirm::DeleteAgent(_, n) => format!("Delete the agent \"{n}\"? Chats that use it keep their messages."),
            Confirm::LowRam(_, t) => t.clone(),
            Confirm::EnableVideos(_) => format!(
                "Turn on video playback?\n\nVideos are downloaded {} and played while they arrive, kept in memory only. \
                 They are decoded in a sandboxed helper that has no internet access, cannot see your files and cannot \
                 start programs. You can turn this off again under Settings > Browsing behaviour.",
                if self.browsing_mode().uses_tor() { "through Tor" } else { "directly from the site" }
            ),
        };
        let yes_label = match c {
            Confirm::LowRam(..) => "Load anyway",
            Confirm::EnableVideos(_) => "Turn on and play",
            _ => "Delete",
        };
        let mut answer = None;
        egui::Window::new("Confirm")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(text);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let (fg, fill) = if yes_label == "Delete" { (Color32::WHITE, theme::DANGER) } else { (Color32::BLACK, theme::ACCENT) };
                    if ui.add(egui::Button::new(RichText::new(yes_label).color(fg)).fill(fill)).clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            answer = Some(false);
        }
        if let Some(yes) = answer {
            if let (true, Some(c)) = (yes, self.confirm.take()) {
                match c {
                    Confirm::DeleteChat(id, _) => self.delete_chat(id),
                    Confirm::DeleteModel(m) => self.delete_model(&m),
                    Confirm::DeleteAgent(id, _) => {
                        let _ = self.db.delete_agent(id);
                        self.agent_edit = None;
                        self.load_agents();
                    }
                    Confirm::LowRam(m, _) => {
                        self.ram_ok_for = Some(m);
                        self.start_run();
                    }
                    Confirm::EnableVideos(m) => {
                        self.settings.videos = true;
                        self.save_settings();
                        self.play_video(ctx, &m);
                    }
                }
            }
            self.confirm = None;
        }
    }

    fn viewer_window(&mut self, ctx: &egui::Context) {
        let Some((m, tex)) = self.viewer.clone() else { return };
        let mut open = true;
        let mut save = false;
        let screen = ctx.screen_rect().size();
        egui::Window::new(RichText::new(crate::ui_chat::short_name(&m.title, 60)).font(theme::semibold(15.0)))
            .id(egui::Id::new("image_viewer"))
            .open(&mut open)
            .collapsible(false)
            .default_size([screen.x * 0.7, screen.y * 0.8])
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let link = if m.page_url.is_empty() { m.source_url.clone() } else { m.page_url.clone() };
                ui.horizontal(|ui| {
                    if ui.button("Save to Downloads").clicked() {
                        save = true;
                    }
                    if ui.button("Copy source link").clicked() {
                        ui.ctx().copy_text(link.clone());
                        self.toast("Link copied");
                    }
                    ui.label(
                        RichText::new(format!(
                            "{}x{} · {}",
                            m.width,
                            m.height,
                            if m.credit.is_empty() { "unknown source" } else { &m.credit }
                        ))
                        .small()
                        .weak(),
                    );
                });
                if !m.description.is_empty() {
                    ui.label(RichText::new(&m.description).small());
                }
                ui.label(
                    RichText::new("Opening the source link in a normal browser would show the site your real IP address.")
                        .small()
                        .weak(),
                );
                ui.add_space(6.0);
                let avail = ui.available_size();
                let size = tex.size_vec2();
                let scale = (avail.x / size.x).min(avail.y.max(160.0) / size.y).min(1.0);
                ui.vertical_centered(|ui| {
                    ui.add(egui::Image::new(&tex).fit_to_exact_size(size * scale).rounding(6.0));
                });
            });
        if save {
            self.save_media(&m);
        }
        if !open || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.viewer = None;
        }
    }

    fn inspector_window(&mut self, ctx: &egui::Context) {
        if !self.inspector_open {
            return;
        }
        let text = self.inspect.lock().map(|s| s.clone()).unwrap_or_default();
        let mut open = true;
        egui::Window::new("Last request sent to Ollama")
            .open(&mut open)
            .default_size([640.0, 520.0])
            .show(ctx, |ui| {
                if text.is_empty() {
                    ui.label("Nothing sent yet in this session.");
                    return;
                }
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(text.clone());
                }
                egui::ScrollArea::both().show(ui, |ui| {
                    ui.add(egui::TextEdit::multiline(&mut text.as_str()).code_editor().desired_width(f32::INFINITY));
                });
            });
        self.inspector_open = open;
    }

    fn toast_area(&mut self, ctx: &egui::Context) {
        let Some((text, at)) = &self.toast else { return };
        let left = Duration::from_secs(4).saturating_sub(at.elapsed());
        if left.is_zero() {
            self.toast = None;
            return;
        }
        egui::Area::new(egui::Id::new("toast"))
            .anchor(Align2::RIGHT_BOTTOM, [-16.0, -36.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(12.0, 8.0)).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.label(text.as_str());
                });
            });
        ctx.request_repaint_after(left);
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        self.meter.maybe_refresh();
        let s = self.meter.stats;
        egui::TopBottomPanel::bottom("status")
            .exact_height(26.0)
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(10.0, 3.0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let (dot, text) = match (&self.ollama_version, &self.ollama_error) {
                        (Some(v), _) => (theme::GOOD, format!("Ollama {v}")),
                        (None, Some(_)) => (theme::DANGER, "Ollama not reachable".to_string()),
                        _ => (Color32::GRAY, "Connecting…".to_string()),
                    };
                    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, dot);
                    ui.label(RichText::new(text).small());
                    if self.ollama_version.is_none() && self.ollama_error.is_some() {
                        if ui.small_button("Start Ollama").clicked() {
                            self.start_ollama();
                        }
                        if ui.small_button("Retry").clicked() {
                            self.refresh_ollama();
                        }
                    }
                    ui.separator();
                    if self.loaded.is_empty() {
                        ui.label(RichText::new("No model in memory").small().weak());
                    } else {
                        let l = self
                            .loaded
                            .iter()
                            .map(|m| format!("{} ({})", crate::ui_chat::short_name(&m.name, 30), gb(m.size)))
                            .collect::<Vec<_>>()
                            .join(", ");
                        ui.label(RichText::new(format!("In memory: {l}")).small().weak());
                    }
                    if self.browsing_mode().uses_tor() {
                        ui.separator();
                        let (color, text) = match self.tor.phase() {
                            net::TorPhase::Stopped => (Color32::GRAY, "Tor: starts when needed".to_string()),
                            net::TorPhase::Starting(p) => (theme::ACCENT, format!("Tor: connecting {p}%")),
                            net::TorPhase::Ready => (theme::GOOD, "Tor: connected".to_string()),
                            net::TorPhase::Failed(_) => (theme::DANGER, "Tor: failed".to_string()),
                        };
                        let r = ui.label(RichText::new(text).small().color(color));
                        if let net::TorPhase::Failed(e) = self.tor.phase() {
                            r.on_hover_text(e);
                        }
                    } else if self.browsing_mode() == net::Mode::Direct {
                        ui.separator();
                        ui.label(RichText::new("Web: direct (not private)").small().color(theme::DANGER));
                    }
                    if let Some(r) = &self.run {
                        ui.separator();
                        let label = if r.status.is_empty() { "Generating…".to_string() } else { r.status.clone() };
                        ui.label(RichText::new(format!("{label}  {}s", r.started.elapsed().as_secs())).small().color(theme::ACCENT));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mb = |b: u64| b as f64 / 1_048_576.0;
                        ui.label(
                            RichText::new(format!(
                                "Lantern {:.0} MB, CPU {:.0}% · Ollama {} · Free RAM {} of {}",
                                mb(s.own_bytes),
                                s.own_cpu,
                                if s.ollama_running {
                                    format!("{}, CPU {:.0}%", gb(s.ollama_bytes), s.ollama_cpu)
                                } else {
                                    "not running".into()
                                },
                                gb(s.ram_avail),
                                gb(s.ram_total)
                            ))
                            .small()
                            .weak(),
                        )
                        .on_hover_text("Working-set memory. Updates when you interact with the window; no background polling.");
                    });
                });
            });
    }
}

impl eframe::App for LanternApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events();
        self.handle_close(ctx);
        // Switching to another app is a natural moment to give RAM back to the models.
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if self.was_focused && !focused {
            sys::trim_memory();
        }
        self.was_focused = focused;
        self.handle_shortcuts(ctx);
        self.handle_drops(ctx);

        self.status_bar(ctx);
        self.sidebar(ctx);
        match self.page {
            Page::Chat => self.chat_page(ctx),
            Page::Models => self.models_page(ctx),
            Page::Agents => self.agents_page(ctx),
            Page::Tools => self.tools_page(ctx),
            Page::Settings => self.settings_page(ctx),
        }
        self.approval_window(ctx);
        self.confirm_window(ctx);
        self.inspector_window(ctx);
        self.viewer_window(ctx);
        self.toast_area(ctx);

        if self.settings_dirty {
            self.settings_dirty = false;
            self.save_settings();
        }
        // While a reply streams, the runner requests repaints; while idle, nothing does.
        if self.run.is_some() && self.visible.load(Ordering::Relaxed) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}
