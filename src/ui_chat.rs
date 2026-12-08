use crate::app::LanternApp;
use crate::context;
use crate::db::{Msg, TOOLS_LOCAL, TOOLS_WEB};
use crate::net::Mode;
use crate::ollama::gb;
use crate::theme;
use eframe::egui::{self, Margin, RichText};
use egui_commonmark::CommonMarkViewer;

enum MsgAction {
    Copy(String),
    Pin(i64, bool),
    Exclude(i64, bool),
    Delete(i64),
    StartEdit(i64, String),
    SaveEdit(i64, String),
    CancelEdit,
    Regenerate,
    OpenImage(crate::db::Media),
    PlayVideo(crate::db::Media),
}

const MAX_WIDTH: f32 = 860.0;

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// An on/off pill: filled with the accent and ticked when on, so the state reads at a glance.
fn toggle_chip(ui: &egui::Ui, on: bool, label: &str) -> egui::Button<'static> {
    let text = if on {
        RichText::new(format!("✔ {label}")).color(egui::Color32::BLACK)
    } else {
        RichText::new(label).color(ui.visuals().weak_text_color())
    };
    egui::Button::new(text)
        .fill(if on { theme::ACCENT } else { ui.visuals().faint_bg_color })
        .rounding(12.0)
}

/// `hf.co/user/Some-Very-Long-Model:Q4_K_M` -> `Some-Very-Long-Model:Q4_K_M`, clipped.
pub fn short_name(name: &str, max: usize) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    if base.chars().count() <= max {
        return base.to_string();
    }
    let mut s: String = base.chars().take(max - 1).collect();
    s.push('…');
    s
}

fn small_btn(ui: &mut egui::Ui, text: &str, hover: &str) -> bool {
    ui.add(egui::Button::new(RichText::new(text).small().weak()).frame(false))
        .on_hover_text(hover)
        .clicked()
}

impl LanternApp {
    pub fn chat_page(&mut self, ctx: &egui::Context) {
        if self.current.is_some() {
            self.composer(ctx);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(0.0))
            .show(ctx, |ui| {
                if self.current.is_none() {
                    self.empty_state(ui);
                    return;
                }
                self.chat_header(ui);
                ui.separator();
                self.message_list(ui);
            });
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.28);
            ui.label(RichText::new("Lantern").font(theme::semibold(30.0)).color(theme::ACCENT));
            ui.label(RichText::new("A light, private home for your local models.").weak());
            ui.add_space(16.0);
            if ui.add(egui::Button::new(RichText::new("Start a new chat").strong()).min_size(egui::vec2(180.0, 34.0))).clicked() {
                self.new_chat(None);
            }
            ui.add_space(12.0);
            if self.ollama_error.is_some() {
                ui.label(RichText::new("Ollama is not reachable. Start it from the status bar below.").color(theme::DANGER));
            } else if self.models.is_empty() && self.ollama_version.is_some() {
                ui.label("No models yet. Pull one on the Models page.");
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Ctrl+N new chat · Ctrl+K search · Esc stops a reply").small().weak());
        });
    }

    fn chat_header(&mut self, ui: &mut egui::Ui) {
        let Some(mut chat) = self.current.clone() else { return };
        let mut changed = false;
        let (mut open_inspector, mut export, mut clear_summary) = (false, false, false);
        let model = self.chat_model(&chat);
        let caps = self.caps.get(&model).cloned();
        let model_size = self.models.iter().find(|m| m.name == model).map(|m| m.size).unwrap_or(0);
        let is_loaded = self.loaded.iter().any(|l| l.name == model);
        let running = self.run.as_ref().map(|r| r.chat_id) == Some(chat.id);
        let num_ctx = self.chat_num_ctx(&chat);
        let overflow = self.chat_overflow(&chat);
        let fallback_system = {
            let mut c = chat.clone();
            c.system_prompt.clear();
            self.chat_system(&c)
        };

        egui::Frame::none().inner_margin(Margin::symmetric(16.0, 10.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&chat.title).font(theme::semibold(17.0)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.menu_button("More", |ui| {
                        if ui.button("Inspect last request").clicked() {
                            open_inspector = true;
                            ui.close_menu();
                        }
                        if ui.button("Export as Markdown").clicked() {
                            export = true;
                            ui.close_menu();
                        }
                        if !chat.summary.is_empty() && ui.button("Clear summary and restore messages").clicked() {
                            clear_summary = true;
                            ui.close_menu();
                        }
                    });
                    let label = if self.show_system { "Hide system prompt" } else { "System prompt" };
                    if ui.button(label).clicked() {
                        self.show_system = !self.show_system;
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("chat_model")
                    .selected_text(if model.is_empty() { "Choose a model".to_string() } else { short_name(&model, 28) })
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for m in &self.models {
                            let text = format!("{}   {}", m.name, m.params);
                            if ui.selectable_label(model == m.name, text).clicked() {
                                chat.model = m.name.clone();
                                changed = true;
                            }
                        }
                    });

                let agent_name = self.chat_agent(&chat).map(|a| a.name.clone()).unwrap_or_else(|| "No agent".into());
                egui::ComboBox::from_id_salt("chat_agent").selected_text(agent_name).width(150.0).show_ui(ui, |ui| {
                    if ui.selectable_label(chat.agent_id.is_none(), "No agent").clicked() {
                        chat.agent_id = None;
                        changed = true;
                    }
                    for a in &self.agents {
                        if ui.selectable_label(chat.agent_id == Some(a.id), &a.name).clicked() {
                            chat.agent_id = Some(a.id);
                            if !a.model.is_empty() {
                                chat.model = a.model.clone();
                            }
                            changed = true;
                        }
                    }
                });

                if chat.agent_id.is_none() {
                    let local = chat.tools & TOOLS_LOCAL != 0;
                    let r = ui
                        .add(toggle_chip(ui, local, "Local tools"))
                        .on_hover_text("Files, shell commands, time and calculator, subject to your permissions.");
                    if r.clicked() {
                        chat.tools ^= TOOLS_LOCAL;
                        changed = true;
                    }
                    let web_mode = self.browsing_mode();
                    let web = chat.tools & TOOLS_WEB != 0 && web_mode != Mode::Off;
                    let hover = match web_mode {
                        Mode::Off => "Web access is off. Turn it on in Settings > Browsing behaviour.",
                        Mode::Direct => "Search and open links. Direct mode: sites can see your IP address.",
                        _ => "Search, find images and open links privately through Tor.",
                    };
                    let r = ui
                        .add_enabled(web_mode != Mode::Off, toggle_chip(ui, web, if web_mode.uses_tor() { "Web (Tor)" } else { "Web" }))
                        .on_hover_text(hover)
                        .on_disabled_hover_text(hover);
                    if r.clicked() {
                        chat.tools ^= TOOLS_WEB;
                        changed = true;
                    }
                }

                let mut n = num_ctx as u32;
                if ui
                    .add(egui::DragValue::new(&mut n).range(512..=262_144).speed(128.0).prefix("context ").suffix(" tok"))
                    .on_hover_text("num_ctx: the context window for this chat. Larger windows use more RAM.")
                    .changed()
                {
                    chat.num_ctx = n as i64;
                    changed = true;
                }
                egui::ComboBox::from_id_salt("chat_overflow")
                    .selected_text(match overflow.as_str() {
                        "summarise" => "Summarise oldest",
                        "block" => "Block when full",
                        _ => "Trim oldest",
                    })
                    .show_ui(ui, |ui| {
                        for (v, l) in [("trim", "Trim oldest"), ("summarise", "Summarise oldest"), ("block", "Block when full")] {
                            if ui.selectable_label(overflow == v, l).clicked() {
                                chat.overflow = v.to_string();
                                changed = true;
                            }
                        }
                    })
                    .response
                    .on_hover_text("What happens when the chat no longer fits in the context window.");

                if let Some(c) = &caps {
                    let tags: Vec<&str> = ["tools", "vision", "thinking"]
                        .into_iter()
                        .filter(|t| c.has(t))
                        .collect();
                    if !tags.is_empty() {
                        ui.label(RichText::new(tags.join(" · ")).small().weak())
                            .on_hover_text("What this model supports");
                    }
                }
            });
            let (_, avail) = crate::sys::memory();
            if model_size > 0 && !is_loaded && !running && model_size > avail {
                ui.label(
                    RichText::new(format!(
                        "This model needs about {} but only {} RAM is free. Unload other models or close apps first.",
                        gb(model_size),
                        gb(avail)
                    ))
                    .small()
                    .color(theme::DANGER),
                );
            }
            if self.show_system {
                ui.add_space(4.0);
                ui.label(RichText::new("System prompt for this chat (empty uses the agent's or the model preset's)").small().weak());
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut chat.system_prompt)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text(fallback_system.as_str()),
                    )
                    .changed()
                {
                    changed = true;
                }
            }
        });

        if clear_summary {
            chat.summary.clear();
            let _ = self.db.clear_summarized(chat.id);
            changed = true;
        }
        if changed {
            let new_model = self.chat_model(&chat);
            self.current = Some(chat);
            self.save_current();
            self.fetch_caps(&new_model);
            if clear_summary {
                self.reload_messages();
            }
        }
        if open_inspector {
            self.inspector_open = true;
        }
        if export {
            if let Some(id) = self.current.as_ref().map(|c| c.id) {
                self.export_chat(id);
            }
        }
    }

    fn message_list(&mut self, ui: &mut egui::Ui) {
        let Some(chat_id) = self.current.as_ref().map(|c| c.id) else { return };
        let summary = self.current.as_ref().map(|c| c.summary.clone()).unwrap_or_default();
        let msgs = std::mem::take(&mut self.messages);
        let mut actions = Vec::new();
        let running_here = self.run.as_ref().map(|r| r.chat_id) == Some(chat_id);
        let last_assistant = msgs.iter().rposition(|m| m.role == "assistant");
        let side = ((ui.available_width() - MAX_WIDTH) / 2.0).max(18.0);
        let mut dismiss_error = false;

        egui::ScrollArea::vertical()
            .id_salt(("messages", chat_id))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_viewport(ui, |ui, viewport| {
                let origin = ui.min_rect().top();
                egui::Frame::none()
                    .inner_margin(Margin { left: side, right: side, top: 12.0, bottom: 18.0 })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if !summary.is_empty() {
                            egui::CollapsingHeader::new(RichText::new("Summary of earlier messages").weak())
                                .id_salt(("summary", chat_id))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&summary).weak());
                                });
                            ui.add_space(6.0);
                        }
                        if msgs.is_empty() && !running_here {
                            ui.add_space(40.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("Send a message to start.").weak());
                                ui.label(RichText::new("Drop text files or images on the window to attach them.").small().weak());
                            });
                        }
                        for (i, m) in msgs.iter().enumerate() {
                            let y = ui.cursor().top() - origin;
                            // Virtualised list: messages far outside the view are replaced
                            // by empty space of their last measured height.
                            if let Some(h) = self.heights.get(&m.id).copied() {
                                if y + h < viewport.min.y - 400.0 || y > viewport.max.y + 400.0 {
                                    ui.allocate_space(egui::vec2(ui.available_width(), h));
                                    continue;
                                }
                            }
                            let can_regen = Some(i) == last_assistant && self.run.is_none();
                            let r = ui.scope(|ui| self.render_msg(ui, m, can_regen, &mut actions)).response;
                            self.heights.insert(m.id, r.rect.height());
                        }
                        if running_here {
                            self.render_partial(ui);
                        }
                        if let Some(e) = &self.error {
                            ui.add_space(8.0);
                            egui::Frame::none()
                                .stroke(egui::Stroke::new(1.0_f32, theme::DANGER))
                                .rounding(8.0)
                                .inner_margin(Margin::symmetric(12.0, 8.0))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(RichText::new(e.as_str()).color(theme::DANGER));
                                        if ui.small_button("Dismiss").clicked() {
                                            dismiss_error = true;
                                        }
                                    });
                                });
                        }
                    });
            });
        self.messages = msgs;
        if dismiss_error {
            self.error = None;
        }
        for a in actions {
            match a {
                MsgAction::Copy(s) => {
                    ui.ctx().copy_text(s);
                    self.toast("Copied");
                }
                MsgAction::Pin(id, v) => {
                    let _ = self.db.set_msg_pinned(id, v);
                    self.reload_messages();
                }
                MsgAction::Exclude(id, v) => {
                    let _ = self.db.set_msg_excluded(id, v);
                    self.reload_messages();
                }
                MsgAction::Delete(id) => {
                    let _ = self.db.delete_msg(id);
                    self.heights.remove(&id);
                    self.reload_messages();
                }
                MsgAction::StartEdit(id, s) => self.edit_msg = Some((id, s)),
                MsgAction::SaveEdit(id, s) => self.edit_and_resend(id, s),
                MsgAction::CancelEdit => self.edit_msg = None,
                MsgAction::Regenerate => self.regenerate(),
                MsgAction::OpenImage(m) => self.open_viewer(ui.ctx(), m),
                MsgAction::PlayVideo(m) => self.play_video(ui.ctx(), &m),
            }
        }
    }

    /// A video from video_search: its poster with a play button, or the live picture and controls.
    fn video_card(&mut self, ui: &mut egui::Ui, item: &crate::db::Media) -> Option<MsgAction> {
        let ctx = ui.ctx().clone();
        let width = ui.available_width().min(560.0);
        let mut action = None;
        let host = url::Url::parse(&item.source_url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
        let playing = self.video.as_ref().map(|v| v.media_id) == Some(item.id);

        if playing {
            let mut close = false;
            let mut volume = self.video_volume;
            let v = self.video.as_mut().unwrap();
            if let Some(f) = v.player.take_frame() {
                let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba);
                match &mut v.tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => v.tex = Some(ctx.load_texture(format!("video-{}", item.id), img, egui::TextureOptions::LINEAR)),
                }
            }
            let st = v.player.status();
            let size = match &v.tex {
                Some(t) => {
                    let s = t.size_vec2();
                    egui::vec2(width, width * s.y / s.x)
                }
                None => egui::vec2(width, width * 9.0 / 16.0),
            };
            match &v.tex {
                Some(t) => {
                    ui.add(egui::Image::new(t).fit_to_exact_size(size).rounding(6.0));
                }
                None => {
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    ui.painter().rect_filled(rect, 6.0, egui::Color32::BLACK);
                    let text = match &st.error {
                        Some(_) => "Couldn't play".to_string(),
                        None if st.downloaded == 0 => "Connecting…".to_string(),
                        None => format!("Loading… {}", mb(st.downloaded)),
                    };
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(14.0), egui::Color32::GRAY);
                }
            }
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).small().color(theme::DANGER));
            }
            ui.horizontal(|ui| {
                ui.set_width(width);
                let label = if st.paused || st.ended { "Play" } else { "Pause" };
                if ui.add_enabled(st.error.is_none(), egui::Button::new(label)).clicked() {
                    if st.paused || st.ended {
                        v.player.play();
                    } else {
                        v.player.pause();
                    }
                }
                let dur = st.duration.max(0.0);
                let mut pos = v.seek_drag.unwrap_or(st.position).clamp(0.0, dur.max(0.01));
                ui.spacing_mut().slider_width = (width - 300.0).max(80.0);
                let r = ui.add_enabled(dur > 0.0, egui::Slider::new(&mut pos, 0.0..=dur.max(0.01)).show_value(false));
                if r.changed() {
                    v.seek_drag = Some(pos);
                }
                if r.drag_stopped() || (r.clicked() && v.seek_drag.is_some()) {
                    v.player.seek(pos);
                    v.seek_drag = None;
                }
                ui.label(RichText::new(format!("{} / {}", clock(pos), clock(dur))).small().monospace());
                ui.spacing_mut().slider_width = 60.0;
                if ui.add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false)).on_hover_text("Volume").changed() {
                    v.player.set_volume(volume as f64);
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
            let got = match st.total {
                Some(t) => format!("{} of {}", mb(st.downloaded), mb(t)),
                None => mb(st.downloaded),
            };
            let route = match self.browsing_mode() {
                Mode::Direct => "directly",
                _ => "through Tor",
            };
            let done = if st.complete { "downloaded" } else { "downloading" };
            ui.label(RichText::new(format!("{got} {done} {route} from {host} · kept in memory only")).small().weak());
            self.video_volume = volume;
            if close {
                self.video = None;
            }
        } else {
            let poster = if item.width > 0 { self.thumb(&ctx, item.id) } else { None };
            let size = match &poster {
                Some(t) => {
                    let s = t.size_vec2();
                    egui::vec2(width, (width * s.y / s.x).min(width * 0.75))
                }
                None => egui::vec2(width, width * 9.0 / 16.0),
            };
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            match &poster {
                Some(t) => egui::Image::new(t).fit_to_exact_size(size).rounding(6.0).paint_at(ui, rect),
                None => {
                    ui.painter().rect_filled(rect, 6.0, egui::Color32::from_gray(20));
                }
            }
            let p = ui.painter();
            // Play button.
            let c = rect.center();
            let hot = resp.hovered();
            p.circle_filled(c, 28.0, egui::Color32::from_black_alpha(if hot { 210 } else { 160 }));
            let tri = vec![c + egui::vec2(-9.0, -14.0), c + egui::vec2(-9.0, 14.0), c + egui::vec2(15.0, 0.0)];
            p.add(egui::Shape::convex_polygon(tri, if hot { theme::ACCENT } else { egui::Color32::WHITE }, egui::Stroke::NONE));
            let resp = resp.on_hover_text(format!("Play {}\nDownloads {} (up to 200 MB) when you press play.", item.title, if self.browsing_mode().uses_tor() { "through Tor" } else { "from the site" }));
            if resp.clicked() {
                action = Some(MsgAction::PlayVideo(item.clone()));
            }
        }
        ui.add(egui::Label::new(RichText::new(&item.title).strong()).truncate());
        let mut line = host;
        if !item.credit.is_empty() {
            line = format!("{} · {line}", item.credit);
        }
        ui.add(egui::Label::new(RichText::new(line).small().weak()).truncate());
        action
    }

    fn render_msg(&mut self, ui: &mut egui::Ui, m: &Msg, can_regen: bool, actions: &mut Vec<MsgAction>) {
        let visuals = ui.visuals().clone();
        let frame = match m.role.as_str() {
            "user" => egui::Frame::none()
                .fill(visuals.faint_bg_color)
                .rounding(10.0)
                .inner_margin(Margin::symmetric(14.0, 10.0)),
            "tool" => egui::Frame::none()
                .stroke(visuals.widgets.noninteractive.bg_stroke)
                .rounding(8.0)
                .inner_margin(Margin::symmetric(12.0, 6.0)),
            _ => egui::Frame::none().inner_margin(Margin::symmetric(14.0, 6.0)),
        };
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            if m.excluded || m.summarized {
                ui.set_opacity(0.5);
            }
            ui.horizontal(|ui| {
                let who = match m.role.as_str() {
                    "user" => "You".to_string(),
                    "assistant" if !m.model.is_empty() => short_name(&m.model, 40),
                    "assistant" => "Assistant".to_string(),
                    "tool" => format!("Result of {}", m.tool_name),
                    r => r.to_string(),
                };
                ui.label(RichText::new(who).font(theme::semibold(13.0)));
                if m.pinned {
                    ui.label(RichText::new("pinned").small().color(theme::ACCENT));
                }
                if m.excluded {
                    ui.label(RichText::new("excluded from context").small().weak());
                }
                if m.summarized {
                    ui.label(RichText::new("summarised").small().weak());
                }
                if m.role == "assistant" && m.eval_tokens > 0 {
                    let tps = if m.eval_ms > 0 { m.eval_tokens as f64 / (m.eval_ms as f64 / 1000.0) } else { 0.0 };
                    ui.label(
                        RichText::new(format!("{} tokens · {:.1} tok/s · prompt {}", m.eval_tokens, tps, m.prompt_tokens))
                            .small()
                            .weak(),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if small_btn(ui, "Delete", "Delete this message") {
                        actions.push(MsgAction::Delete(m.id));
                    }
                    let (t, h) = if m.excluded {
                        ("Include", "Send this message to the model again")
                    } else {
                        ("Exclude", "Keep the message but stop sending it to the model")
                    };
                    if small_btn(ui, t, h) {
                        actions.push(MsgAction::Exclude(m.id, !m.excluded));
                    }
                    let (t, h) = if m.pinned { ("Unpin", "Allow trimming") } else { ("Pin", "Never trim this message from the context") };
                    if small_btn(ui, t, h) {
                        actions.push(MsgAction::Pin(m.id, !m.pinned));
                    }
                    if small_btn(ui, "Copy", "Copy the text") {
                        actions.push(MsgAction::Copy(m.content.clone()));
                    }
                    if m.role == "user" && self.run.is_none() && small_btn(ui, "Edit", "Edit and resend (later messages are removed)") {
                        actions.push(MsgAction::StartEdit(m.id, m.content.clone()));
                    }
                    if can_regen && small_btn(ui, "Retry", "Generate this reply again") {
                        actions.push(MsgAction::Regenerate);
                    }
                });
            });

            if !m.thinking.trim().is_empty() {
                egui::CollapsingHeader::new(RichText::new("Thinking").small().weak())
                    .id_salt(("think", m.id))
                    .show(ui, |ui| {
                        ui.label(RichText::new(m.thinking.trim()).weak());
                    });
            }

            if m.role == "tool" {
                if let Some(all) = self.media.get(&m.id).cloned() {
                    let ctx = ui.ctx().clone();
                    ui.add_space(4.0);
                    let (videos, items): (Vec<_>, Vec<_>) = all.into_iter().partition(|i| i.mime.starts_with("video/"));
                    for v in &videos {
                        if let Some(a) = self.video_card(ui, v) {
                            actions.push(a);
                        }
                        ui.add_space(8.0);
                    }
                    let cols = ((ui.available_width() + 10.0) / 210.0).floor().max(1.0) as usize;
                    for row in items.chunks(cols) {
                        ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                        for item in row.iter().cloned() {
                            let Some(tex) = self.thumb(&ctx, item.id) else { continue };
                            let size = tex.size_vec2();
                            let scale = (200.0 / size.x).min(150.0 / size.y);
                            ui.vertical(|ui| {
                                ui.set_width(200.0);
                                let img = egui::Image::new(&tex)
                                    .fit_to_exact_size(size * scale)
                                    .rounding(6.0)
                                    .sense(egui::Sense::click());
                                let r = ui.add_sized([200.0, 150.0], img).on_hover_text(format!(
                                    "{}\n{}x{} · {}\nClick to view larger",
                                    item.title, item.width, item.height, item.credit
                                ));
                                if r.clicked() {
                                    actions.push(MsgAction::OpenImage(item.clone()));
                                }
                                ui.add(egui::Label::new(RichText::new(short_name(&item.title, 34)).small().weak()).truncate());
                            });
                        }
                        });
                    }
                }
                egui::CollapsingHeader::new(RichText::new(format!("{} characters", m.content.chars().count())).small().weak())
                    .id_salt(("tool", m.id))
                    .show(ui, |ui| {
                        let shown: String = m.content.chars().take(6000).collect();
                        ui.add(egui::Label::new(RichText::new(shown).monospace()).wrap());
                    });
            } else if let Some((_, text)) = self.edit_msg.as_mut().filter(|(id, _)| *id == m.id) {
                ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY));
                ui.horizontal(|ui| {
                    if ui.button("Save and resend").clicked() {
                        actions.push(MsgAction::SaveEdit(m.id, text.clone()));
                    }
                    if ui.button("Cancel").clicked() {
                        actions.push(MsgAction::CancelEdit);
                    }
                });
            } else if !m.content.is_empty() {
                if m.role == "user" {
                    ui.label(&m.content);
                } else {
                    ui.push_id(("md", m.id), |ui| {
                        // Paragraphs wrap on their own; forcing wrap squeezed table cells to a few letters.
                        CommonMarkViewer::new().show(ui, &mut self.md, &m.content);
                    });
                }
            }

            if !m.tool_calls.is_empty() {
                if let Ok(calls) = serde_json::from_str::<Vec<serde_json::Value>>(&m.tool_calls) {
                    for c in calls {
                        let name = c["function"]["name"].as_str().unwrap_or("?");
                        let args = c["function"]["arguments"].to_string();
                        let args: String = args.chars().take(400).collect();
                        egui::Frame::none()
                            .fill(visuals.code_bg_color)
                            .rounding(6.0)
                            .inner_margin(Margin::symmetric(8.0, 4.0))
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(format!("→ {name} {args}")).monospace().small()).wrap());
                            });
                    }
                }
            }
            if !m.images.is_empty() {
                let n = serde_json::from_str::<Vec<String>>(&m.images).map(|v| v.len()).unwrap_or(0);
                ui.label(RichText::new(format!("{n} image(s) attached")).small().weak());
            }
        });
        ui.add_space(4.0);
    }

    fn render_partial(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.run else { return };
        let model = self.current.as_ref().map(|c| self.chat_model(c)).unwrap_or_default();
        let (thinking, content, status, secs) =
            (r.partial_thinking.clone(), r.partial.clone(), r.status.clone(), r.started.elapsed().as_secs());
        egui::Frame::none().inner_margin(Margin::symmetric(14.0, 6.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(short_name(&model, 40)).font(theme::semibold(13.0)));
                let s = if status.is_empty() {
                    if content.is_empty() && thinking.is_empty() { "reading the prompt…".to_string() } else { "writing…".to_string() }
                } else {
                    status
                };
                ui.label(RichText::new(format!("{s}  {secs}s")).small().color(theme::ACCENT));
            });
            if !thinking.is_empty() {
                egui::CollapsingHeader::new(RichText::new("Thinking").small().weak())
                    .id_salt("think-live")
                    .default_open(content.is_empty())
                    .show(ui, |ui| {
                        ui.label(RichText::new(thinking.trim()).weak());
                    });
            }
            if !content.is_empty() {
                ui.push_id("md-live", |ui| {
                    CommonMarkViewer::new().show(ui, &mut self.md, &content);
                });
            }
        });
    }

    fn composer(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("composer")
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(Margin::symmetric(16.0, 10.0)))
            .show(ctx, |ui| {
                let full = ui.available_width();
                let side = ((full - MAX_WIDTH) / 2.0).max(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(full - 2.0 * side);
                        self.composer_body(ui);
                    });
                });
            });
    }

    fn composer_body(&mut self, ui: &mut egui::Ui) {
        let chat_id = self.current.as_ref().map(|c| c.id);
        let running_here = self.run.is_some() && self.run.as_ref().map(|r| r.chat_id) == chat_id;
        let busy_elsewhere = self.run.is_some() && !running_here;

        // Context meter
        let (used, total, dropped) = self.estimate;
        let used = used + context::est_tokens(&self.input);
        let frac = if total > 0 { used as f32 / total as f32 } else { 0.0 };
        ui.horizontal(|ui| {
            let color = if frac > 0.9 { theme::DANGER } else { theme::ACCENT };
            ui.add(egui::ProgressBar::new(frac.min(1.0)).desired_width(140.0).desired_height(6.0).fill(color));
            let mut text = format!("≈ {} / {} tokens", used, total);
            if dropped > 0 {
                let rule = self.current.as_ref().map(|c| self.chat_overflow(c)).unwrap_or_default();
                let what = match rule.as_str() {
                    "summarise" => "will be summarised",
                    "block" => "do not fit (blocked)",
                    _ => "will be left out",
                };
                text.push_str(&format!(" · {dropped} older messages {what}"));
            }
            ui.label(RichText::new(text).small().weak())
                .on_hover_text("Estimated from text length. The exact count appears under each reply.");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("Enter sends · Shift+Enter new line · drop files to attach").small().weak());
            });
        });

        // Attachments
        if !self.attachments.is_empty() {
            let mut remove = None;
            ui.horizontal_wrapped(|ui| {
                for (i, a) in self.attachments.iter().enumerate() {
                    let kind = if a.image_b64.is_some() { "image" } else { "file" };
                    if ui
                        .button(RichText::new(format!("{kind}: {}  ×", a.name)).small())
                        .on_hover_text("Remove")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                }
            });
            if let Some(i) = remove {
                self.attachments.remove(i);
            }
        }

        // Input
        let id = egui::Id::new("composer_input");
        let mut send = false;
        let focused = ui.ctx().memory(|m| m.has_focus(id));
        if focused && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            send = true;
        }
        ui.horizontal(|ui| {
            let w = ui.available_width() - 88.0;
            let model = self.current.as_ref().map(|c| self.chat_model(c)).unwrap_or_default();
            let hint = if model.is_empty() {
                "Choose a model above to start".to_string()
            } else {
                format!("Message {}", short_name(&model, 40))
            };
            let r = ui.add(
                egui::TextEdit::multiline(&mut self.input)
                    .id(id)
                    .hint_text(hint)
                    .desired_rows(2)
                    .desired_width(w)
                    .margin(Margin::symmetric(10.0, 8.0)),
            );
            if self.focus_input {
                r.request_focus();
                self.focus_input = false;
            }
            ui.vertical(|ui| {
                if running_here {
                    let b = egui::Button::new(RichText::new("Stop").color(egui::Color32::WHITE))
                        .fill(theme::DANGER)
                        .min_size(egui::vec2(76.0, 34.0));
                    if ui.add(b).on_hover_text("Esc").clicked() {
                        self.stop_run();
                    }
                } else {
                    let b = egui::Button::new(RichText::new("Send").color(egui::Color32::BLACK))
                        .fill(theme::ACCENT)
                        .min_size(egui::vec2(76.0, 34.0));
                    let r = ui.add_enabled(!busy_elsewhere, b);
                    let r = if busy_elsewhere { r.on_disabled_hover_text("Another chat is still running.") } else { r };
                    if r.clicked() {
                        send = true;
                    }
                }
            });
        });
        if send && self.run.is_none() {
            self.send_message();
            self.focus_input = true;
        }
    }
}
