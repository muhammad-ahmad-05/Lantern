use crate::app::{Confirm, LanternApp};
use crate::config::{self, Agent, Preset};
use crate::db::now;
use crate::ollama::gb;
use crate::theme;
use crate::tools::{self, Perm};
use eframe::egui::{self, Margin, RichText};

const PAGE_WIDTH: f32 = 900.0;

fn page(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let side = ((ui.available_width() - PAGE_WIDTH) / 2.0).max(12.0);
        egui::Frame::none()
            .inner_margin(Margin { left: side, right: side, top: 18.0, bottom: 28.0 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui);
            });
    });
}

fn heading(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.label(RichText::new(title).font(theme::semibold(22.0)));
    if !sub.is_empty() {
        ui.label(RichText::new(sub).weak());
    }
    ui.add_space(10.0);
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(theme::semibold(15.0)));
    ui.add_space(4.0);
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .rounding(10.0)
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn ago(ts: i64) -> String {
    let d = (now() - ts).max(0);
    match d {
        0..=59 => format!("{d}s ago"),
        60..=3599 => format!("{}m ago", d / 60),
        3600..=86_399 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86_400),
    }
}

impl LanternApp {
    // ------------------------------------------------------------ Models

    pub fn models_page(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            page(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Models").font(theme::semibold(22.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Refresh").clicked() {
                            self.refresh_ollama();
                            self.meter.refresh();
                        }
                    });
                });
                let s = self.meter.stats;
                ui.label(
                    RichText::new(format!(
                        "Free RAM {} of {}. Ollama is using {}.",
                        gb(s.ram_avail),
                        gb(s.ram_total),
                        if s.ollama_running { gb(s.ollama_bytes) } else { "nothing (not running)".into() }
                    ))
                    .weak(),
                );
                ui.add_space(8.0);
                if let Some(e) = self.ollama_error.clone() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(e).color(theme::DANGER));
                        if ui.button("Start Ollama").clicked() {
                            self.start_ollama();
                        }
                    });
                }

                section(ui, "Download a model");
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - 90.0;
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut self.pull_name)
                                .hint_text("Model name, e.g. qwen3:4b or gemma3:4b")
                                .desired_width(w),
                        );
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (ui.add_enabled(self.pull.is_none(), egui::Button::new("Pull")).clicked() || enter)
                            && self.pull.is_none()
                        {
                            self.start_pull();
                        }
                    });
                    let mut cancel = false;
                    if let Some(p) = &self.pull {
                        let frac = if p.total > 0 { p.completed as f32 / p.total as f32 } else { 0.0 };
                        ui.add_space(4.0);
                        ui.add(egui::ProgressBar::new(frac).text(format!(
                            "{}: {}{}",
                            p.name,
                            p.status,
                            if p.total > 0 { format!("  {} / {}", gb(p.completed), gb(p.total)) } else { String::new() }
                        )));
                        cancel = ui.button("Cancel").clicked();
                    }
                    if cancel {
                        if let Some(p) = &self.pull {
                            p.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Browse names at").small().weak());
                        ui.hyperlink_to(RichText::new("ollama.com/library").small(), "https://ollama.com/library");
                    });
                });

                section(ui, "Installed");
                if self.models.is_empty() {
                    ui.label(RichText::new("No models installed yet.").weak());
                }
                let models = self.models.clone();
                let (_, avail) = crate::sys::memory();
                for m in &models {
                    let loaded = self.loaded.iter().find(|l| l.name == m.name).cloned();
                    let is_default = self.settings.default_model == m.name;
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(crate::ui_chat::short_name(&m.name, 40)).font(theme::semibold(15.0)))
                                .on_hover_text(&m.name);
                            if is_default {
                                ui.label(RichText::new("default").small().color(theme::ACCENT));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button(RichText::new("Delete").color(theme::DANGER)).clicked() {
                                    self.confirm = Some(Confirm::DeleteModel(m.name.clone()));
                                }
                                if ui.button("Preset").on_hover_text("System prompt, temperature, context size, threads…").clicked() {
                                    let p = self.presets.get(&m.name).cloned().unwrap_or_default();
                                    self.preset_edit = Some((m.name.clone(), p));
                                    self.fetch_caps(&m.name);
                                }
                                if loaded.is_some() && ui.button("Unload").on_hover_text("Free its memory now").clicked() {
                                    self.unload_model(&m.name);
                                }
                                if !is_default && ui.button("Make default").clicked() {
                                    self.settings.default_model = m.name.clone();
                                    self.settings_dirty = true;
                                }
                            });
                        });
                        let mut facts = vec![gb(m.size)];
                        if !m.params.is_empty() {
                            facts.push(format!("{} parameters", m.params));
                        }
                        if !m.quant.is_empty() {
                            facts.push(m.quant.clone());
                        }
                        if !m.family.is_empty() {
                            facts.push(m.family.clone());
                        }
                        if let Some(c) = self.caps.get(&m.name) {
                            if c.context_length > 0 {
                                facts.push(format!("up to {} tokens context", c.context_length));
                            }
                            let tags: Vec<&str> = ["tools", "vision", "thinking"].into_iter().filter(|t| c.has(t)).collect();
                            if !tags.is_empty() {
                                facts.push(tags.join(", "));
                            }
                        }
                        ui.label(RichText::new(facts.join("  ·  ")).weak());
                        match &loaded {
                            Some(l) => {
                                let where_ = if l.size_vram == 0 {
                                    "on CPU".to_string()
                                } else if l.size_vram >= l.size {
                                    "on GPU".to_string()
                                } else {
                                    format!("{} on GPU, rest on CPU", gb(l.size_vram))
                                };
                                ui.label(RichText::new(format!("In memory: {} ({where_})", gb(l.size))).color(theme::GOOD));
                            }
                            None if m.size > avail => {
                                ui.label(
                                    RichText::new(format!("Needs about {} but only {} RAM is free right now.", gb(m.size), gb(avail)))
                                        .color(theme::DANGER),
                                );
                            }
                            None => {}
                        }
                    });
                    ui.add_space(6.0);
                }

                self.preset_editor(ui);
            });
        });
    }

    fn preset_editor(&mut self, ui: &mut egui::Ui) {
        let Some((model, mut p)) = self.preset_edit.clone() else { return };
        let caps = self.caps.get(&model).cloned();
        let mut save = false;
        let mut close = false;
        section(ui, &format!("Preset for {model}"));
        card(ui, |ui| {
            ui.label(RichText::new("Used by every chat with this model unless the chat overrides it.").small().weak());
            ui.add_space(6.0);
            ui.label("System prompt");
            ui.add(egui::TextEdit::multiline(&mut p.system_prompt).desired_rows(3).desired_width(f32::INFINITY));
            egui::Grid::new("preset_grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Temperature");
                ui.add(egui::Slider::new(&mut p.temperature, 0.0..=2.0).step_by(0.05));
                ui.end_row();
                ui.label("Top p");
                ui.add(egui::Slider::new(&mut p.top_p, 0.05..=1.0).step_by(0.05));
                ui.end_row();
                ui.label("Context window");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut p.num_ctx).range(0..=262_144).speed(128.0));
                    ui.label(RichText::new("tokens, 0 = app default. Bigger windows need more RAM.").small().weak());
                });
                ui.end_row();
                ui.label("CPU threads");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut p.num_thread).range(0..=64));
                    ui.label(RichText::new("0 = let Ollama decide").small().weak());
                });
                ui.end_row();
                ui.label("GPU layers");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut p.num_gpu).range(-1..=999));
                    ui.label(RichText::new("-1 = automatic, 0 = CPU only").small().weak());
                });
                ui.end_row();
                ui.label("Keep in memory");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut p.keep_alive).hint_text("app default").desired_width(90.0));
                    ui.label(RichText::new("e.g. 2m, 30s, 0 = unload after each reply, -1 = forever").small().weak());
                });
                ui.end_row();
                if caps.as_ref().map(|c| c.has("thinking")).unwrap_or(false) {
                    ui.label("Thinking");
                    egui::ComboBox::from_id_salt("preset_think")
                        .selected_text(match p.think.as_str() {
                            "on" => "On",
                            "off" => "Off (faster)",
                            _ => "Model default",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut p.think, "auto".into(), "Model default (usually on, much slower)");
                            ui.selectable_value(&mut p.think, "on".into(), "On");
                            ui.selectable_value(&mut p.think, "off".into(), "Off (faster)");
                        });
                    ui.end_row();
                }
            });
            if let Some(c) = &caps {
                if !c.parameters.trim().is_empty() {
                    egui::CollapsingHeader::new(RichText::new("Built-in model parameters").small().weak()).show(ui, |ui| {
                        ui.label(RichText::new(c.parameters.trim()).monospace().small());
                    });
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Save").color(egui::Color32::BLACK)).fill(theme::ACCENT)).clicked() {
                    save = true;
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
                if ui.button("Reset to defaults").clicked() {
                    p = Preset::default();
                }
            });
        });
        if save {
            self.save_preset(&model, p);
            self.preset_edit = None;
            self.toast(&format!("Saved preset for {model}"));
        } else if close {
            self.preset_edit = None;
        } else {
            self.preset_edit = Some((model, p));
        }
    }

    // ------------------------------------------------------------ Agents

    pub fn agents_page(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            page(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Agents").font(theme::semibold(22.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("+ New agent").clicked() {
                            self.agent_edit = Some(Agent { model: self.settings.default_model.clone(), ..Default::default() });
                        }
                        if ui.button("+ Researcher").on_hover_text("An agent preset that searches the web and finds images privately").clicked() {
                            self.agent_edit = Some(Agent { model: self.settings.default_model.clone(), ..Agent::researcher() });
                        }
                    });
                });
                ui.label(
                    RichText::new(
                        "An agent is a model with a goal-oriented prompt, a set of tools, a working folder and hard limits. \
                         It keeps calling tools until the task is done or a limit is hit. Every call still follows your permissions.",
                    )
                    .weak(),
                );
                ui.add_space(10.0);
                self.agent_editor(ui);

                if self.agents.is_empty() && self.agent_edit.is_none() {
                    ui.label(RichText::new("No agents yet.").weak());
                }
                let agents = self.agents.clone();
                for a in &agents {
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&a.name).font(theme::semibold(15.0)));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button(RichText::new("Delete").color(theme::DANGER)).clicked() {
                                    self.confirm = Some(Confirm::DeleteAgent(a.id, a.name.clone()));
                                }
                                if ui.button("Edit").clicked() {
                                    self.agent_edit = Some(a.clone());
                                }
                                let start = egui::Button::new(RichText::new("Start task").color(egui::Color32::BLACK)).fill(theme::ACCENT);
                                if ui.add(start).clicked() {
                                    self.new_chat(Some(a.id));
                                }
                            });
                        });
                        let model = if a.model.is_empty() { "default model".to_string() } else { a.model.clone() };
                        let limit = if a.max_minutes == 0 { "no time limit".to_string() } else { format!("{} min", a.max_minutes) };
                        ui.label(RichText::new(format!("{model} · up to {} steps · {limit}", a.max_steps)).weak());
                        let tools: Vec<String> = a
                            .tools
                            .iter()
                            .map(|t| match a.perms.get(t) {
                                Some(p) => format!("{t} ({})", p.label()),
                                None => t.clone(),
                            })
                            .collect();
                        ui.label(RichText::new(format!("Tools: {}", if tools.is_empty() { "none".into() } else { tools.join(", ") })).small().weak());
                        if !a.workdir.is_empty() {
                            ui.label(RichText::new(format!("Working folder: {}", a.workdir)).small().weak());
                        }
                    });
                    ui.add_space(6.0);
                }
            });
        });
    }

    fn agent_editor(&mut self, ui: &mut egui::Ui) {
        let Some(mut a) = self.agent_edit.clone() else { return };
        let mut save = false;
        let mut close = false;
        card(ui, |ui| {
            ui.label(RichText::new(if a.id == 0 { "New agent" } else { "Edit agent" }).font(theme::semibold(15.0)));
            ui.add_space(6.0);
            egui::Grid::new("agent_grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut a.name).desired_width(300.0));
                ui.end_row();
                ui.label("Model");
                egui::ComboBox::from_id_salt("agent_model")
                    .selected_text(if a.model.is_empty() { "App default".to_string() } else { a.model.clone() })
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut a.model, String::new(), "App default");
                        for m in &self.models {
                            let tools = self.caps.get(&m.name).map(|c| if c.has("tools") { "" } else { "  (no tool support)" }).unwrap_or("");
                            ui.selectable_value(&mut a.model, m.name.clone(), format!("{}{tools}", m.name));
                        }
                    });
                ui.end_row();
                ui.label("Max steps");
                ui.add(egui::DragValue::new(&mut a.max_steps).range(1..=200));
                ui.end_row();
                ui.label("Time limit");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut a.max_minutes).range(0..=480).suffix(" min"));
                    ui.label(RichText::new("0 = none").small().weak());
                });
                ui.end_row();
                ui.label("Working folder");
                ui.add(egui::TextEdit::singleline(&mut a.workdir).hint_text("e.g. C:\\Users\\you\\Projects\\notes").desired_width(420.0));
                ui.end_row();
            });
            if !a.workdir.trim().is_empty() && !std::path::Path::new(a.workdir.trim()).is_dir() {
                ui.label(RichText::new("That folder does not exist.").small().color(theme::DANGER));
            }
            ui.label(RichText::new("File tools and commands run inside the working folder, which counts as an allowed folder for this agent.").small().weak());
            ui.add_space(6.0);
            ui.label("System prompt");
            ui.add(egui::TextEdit::multiline(&mut a.system_prompt).desired_rows(4).desired_width(f32::INFINITY));
            ui.add_space(6.0);
            ui.label("Tools this agent may use");
            egui::Grid::new("agent_tools").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                for t in tools::TOOLS {
                    let app = self.settings.perms.get(t.name).copied().unwrap_or(t.default);
                    let mut on = a.tools.iter().any(|x| x == t.name);
                    if ui.checkbox(&mut on, RichText::new(t.name).monospace()).on_hover_text(t.summary).changed() {
                        if on {
                            a.tools.push(t.name.to_string());
                        } else {
                            a.tools.retain(|x| x != t.name);
                            a.perms.remove(t.name);
                        }
                    }
                    if on {
                        let cur = a.perms.get(t.name).copied();
                        let text = match cur {
                            Some(p) => p.label().to_string(),
                            None => format!("App setting ({})", app.label()),
                        };
                        let mut pick = cur;
                        egui::ComboBox::from_id_salt(("agent_perm", t.name)).selected_text(text).width(170.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut pick, None, format!("App setting ({})", app.label()));
                            for p in [Perm::Off, Perm::Ask, Perm::Always] {
                                ui.selectable_value(&mut pick, Some(p), p.label());
                            }
                        });
                        match pick {
                            Some(p) => a.perms.insert(t.name.to_string(), p),
                            None => a.perms.remove(t.name),
                        };
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });
            ui.label(
                RichText::new("A setting here replaces the app-wide one for this agent only. Risky commands and links after reading files still ask.")
                    .small()
                    .weak(),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ok = !a.name.trim().is_empty();
                if ui
                    .add_enabled(ok, egui::Button::new(RichText::new("Save").color(egui::Color32::BLACK)).fill(theme::ACCENT))
                    .clicked()
                {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(10.0);
        if save {
            a.workdir = a.workdir.trim().to_string();
            self.save_agent(&a);
            self.agent_edit = None;
            self.toast(&format!("Saved agent {}", a.name));
        } else if close {
            self.agent_edit = None;
        } else {
            self.agent_edit = Some(a);
        }
    }

    // ------------------------------------------------------------ Tools

    pub fn tools_page(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            page(ui, |ui| {
                heading(
                    ui,
                    "Tools & permissions",
                    "Tools only run when a chat has tools on or uses an agent. Risky commands and unknown web domains always ask, whatever the setting.",
                );
                let mut dirty = false;

                section(ui, "Permissions");
                card(ui, |ui| {
                    egui::Grid::new("perm_grid").num_columns(3).spacing([16.0, 8.0]).striped(true).show(ui, |ui| {
                        for t in tools::TOOLS {
                            let perm = self.settings.perms.entry(t.name.to_string()).or_insert(t.default);
                            ui.label(RichText::new(t.name).monospace());
                            ui.label(RichText::new(t.summary).weak());
                            egui::ComboBox::from_id_salt(("perm", t.name)).selected_text(perm.label()).width(140.0).show_ui(ui, |ui| {
                                for p in [Perm::Off, Perm::Ask, Perm::Always] {
                                    if ui.selectable_value(perm, p, p.label()).changed() {
                                        dirty = true;
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });
                    ui.label(RichText::new("When asked, you can also allow a tool for the rest of one chat.").small().weak());
                });

                section(ui, "Allowed folders");
                card(ui, |ui| {
                    ui.label(RichText::new("File tools can only read and write inside these folders (plus an agent's own working folder). The first one is the default working folder.").small().weak());
                    let mut remove = None;
                    for (i, d) in self.settings.allowed_dirs.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(d).monospace());
                            if !std::path::Path::new(d).is_dir() {
                                ui.label(RichText::new("missing").small().color(theme::DANGER));
                            }
                            if ui.small_button("Remove").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        self.settings.allowed_dirs.remove(i);
                        dirty = true;
                    }
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.new_dir).hint_text("Paste a folder path").desired_width(420.0));
                        if ui.button("Add folder").clicked() {
                            let d = self.new_dir.trim().trim_matches('"').to_string();
                            if std::path::Path::new(&d).is_dir() {
                                self.settings.allowed_dirs.push(d);
                                self.new_dir.clear();
                                dirty = true;
                            } else {
                                self.toast("That folder does not exist.");
                            }
                        }
                    });
                });

                section(ui, "Shell");
                card(ui, |ui| {
                    egui::Grid::new("shell_grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                        ui.label("Shell");
                        egui::ComboBox::from_id_salt("shell")
                            .selected_text(if self.settings.shell == "powershell" { "PowerShell" } else { "Command Prompt (lighter)" })
                            .show_ui(ui, |ui| {
                                dirty |= ui.selectable_value(&mut self.settings.shell, "cmd".into(), "Command Prompt (lighter)").changed();
                                dirty |= ui.selectable_value(&mut self.settings.shell, "powershell".into(), "PowerShell").changed();
                            });
                        ui.end_row();
                        ui.label("Timeout");
                        dirty |= ui.add(egui::DragValue::new(&mut self.settings.cmd_timeout_s).range(1..=3600).suffix(" s")).changed();
                        ui.end_row();
                        ui.label("Max tool output");
                        dirty |= ui
                            .add(egui::DragValue::new(&mut self.settings.max_tool_output).range(1000..=200_000).speed(500.0).suffix(" chars"))
                            .on_hover_text("Longer results are cut so they don't flood the context window.")
                            .changed();
                        ui.end_row();
                    });
                    ui.label(
                        RichText::new("Only commands that just read (dir, type, findstr, git status …) can run without asking. Anything else asks, and commands with redirects, variables or paths outside the allowed folders ask every time.")
                            .small()
                            .weak(),
                    );
                });

                section(ui, "Backups");
                card(ui, |ui| {
                    let dir = config::data_dir().join("backups");
                    ui.label(
                        RichText::new(format!(
                            "Before write_file replaces a file, the old version is copied here. The newest {} are kept.",
                            tools::MAX_BACKUPS
                        ))
                        .small()
                        .weak(),
                    );
                    let backups = self.backups.get_or_insert_with(|| tools::list_backups(&dir));
                    if backups.is_empty() {
                        ui.label(RichText::new("No backups yet.").weak());
                    }
                    let mut restore = None;
                    let mut delete = None;
                    for (i, b) in backups.iter().take(20).enumerate() {
                        ui.horizontal(|ui| {
                            let secs = b.saved.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
                            ui.label(RichText::new(&b.from).monospace()).on_hover_text(format!("{} bytes", b.size));
                            ui.label(RichText::new(ago(secs)).small().weak());
                            if ui.small_button("Restore").on_hover_text("Put this version back. The current file is backed up first.").clicked() {
                                restore = Some(i);
                            }
                            if ui.small_button("Delete").clicked() {
                                delete = Some(i);
                            }
                        });
                    }
                    if backups.len() > 20 {
                        ui.label(RichText::new(format!("and {} older", backups.len() - 20)).small().weak());
                    }
                    let mut reload = false;
                    let mut msg = None;
                    if let Some(i) = restore {
                        msg = Some(match tools::restore_backup(&backups[i]) {
                            Ok(()) => format!("Restored {}", backups[i].from),
                            Err(e) => format!("Could not restore: {e}"),
                        });
                        reload = true;
                    }
                    if let Some(i) = delete {
                        tools::delete_backup(&backups[i]);
                        reload = true;
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Open folder").clicked() {
                            let _ = std::fs::create_dir_all(&dir);
                            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                        }
                        if ui.button("Refresh").clicked() {
                            reload = true;
                        }
                        if ui.button(RichText::new("Delete all backups").color(theme::DANGER)).clicked() {
                            for b in tools::list_backups(&dir) {
                                tools::delete_backup(&b);
                            }
                            reload = true;
                        }
                    });
                    if reload {
                        self.backups = None;
                    }
                    if let Some(m) = msg {
                        self.toast(&m);
                    }
                });

                section(ui, "Direct-mode domains");
                card(ui, |ui| {
                    ui.label(RichText::new("Only used when Browsing behaviour is Direct: fetch_url opens these domains (and subdomains) without asking. In Tor modes the site never learns who you are, so no list is needed.").small().weak());
                    let mut remove = None;
                    ui.horizontal_wrapped(|ui| {
                        for (i, d) in self.settings.fetch_domains.iter().enumerate() {
                            if ui.button(format!("{d}  ×")).on_hover_text("Remove").clicked() {
                                remove = Some(i);
                            }
                        }
                    });
                    if let Some(i) = remove {
                        self.settings.fetch_domains.remove(i);
                        dirty = true;
                    }
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.new_domain).hint_text("example.com").desired_width(240.0));
                        if ui.button("Add domain").clicked() {
                            let d = tools::host_of(&format!("https://{}", self.new_domain.trim().trim_start_matches("https://").trim_start_matches("http://")));
                            if !d.is_empty() && !self.settings.fetch_domains.contains(&d) {
                                self.settings.fetch_domains.push(d);
                                dirty = true;
                            }
                            self.new_domain.clear();
                        }
                    });
                });

                section(ui, "Audit log");
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Every tool call the model made, newest first.").small().weak());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Clear").clicked() {
                                let _ = self.db.clear_audit();
                                self.audit.clear();
                            }
                            if ui.small_button("Refresh").clicked() {
                                self.audit = self.db.audit(200).unwrap_or_default();
                            }
                        });
                    });
                    if self.audit.is_empty() {
                        ui.label(RichText::new("No tool calls yet.").weak());
                    }
                    egui::Grid::new("audit_grid").num_columns(5).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                        for r in &self.audit {
                            ui.label(RichText::new(ago(r.ts)).small().weak());
                            ui.label(RichText::new(&r.tool).monospace().small());
                            let color = if r.ok { theme::GOOD } else { theme::DANGER };
                            ui.label(RichText::new(&r.decision).small().color(color));
                            ui.label(RichText::new(format!("{} chars · chat {}", r.result_len, r.chat_id)).small().weak());
                            let args: String = r.args.chars().take(90).collect();
                            ui.label(RichText::new(args).monospace().small()).on_hover_text(&r.args);
                            ui.end_row();
                        }
                    });
                });

                if dirty {
                    self.settings_dirty = true;
                }
            });
        });
    }

    // ------------------------------------------------------------ Settings

    pub fn settings_page(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            page(ui, |ui| {
                heading(ui, "Settings", "Everything stays on this PC. Lantern talks to Ollama, and to the web only as set under Browsing behaviour.");
                let mut dirty = false;

                section(ui, "Ollama");
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Address");
                        dirty |= ui.add(egui::TextEdit::singleline(&mut self.settings.ollama_url).desired_width(260.0)).changed();
                        if ui.button("Test").clicked() {
                            self.refresh_ollama();
                        }
                        match (&self.ollama_version, &self.ollama_error) {
                            (Some(v), _) => {
                                ui.label(RichText::new(format!("Connected, version {v}")).color(theme::GOOD));
                            }
                            (None, Some(e)) => {
                                ui.label(RichText::new(e).small().color(theme::DANGER));
                            }
                            _ => {}
                        }
                    });
                });

                section(ui, "Browsing behaviour");
                card(ui, |ui| {
                    ui.label(RichText::new("How the AI reaches the internet when it searches, finds images or opens links. Your own browser is not affected.").small().weak());
                    ui.add_space(4.0);
                    let before = self.settings.browsing.clone();
                    for (value, label, help) in [
                        ("off", "Off", "The AI has no internet access at all."),
                        ("tor", "Private (Tor), recommended", "Traffic goes through three Tor relays. Sites and search engines never see your IP address, and your internet provider can't see which sites the AI visits. Each task uses a separate circuit."),
                        ("tor_bridges", "Private (Tor with bridges)", "Like Private, but also hides from your internet provider that you are using Tor. Slower."),
                        ("direct", "Direct (not private)", "Fastest, but every site sees your IP address and your provider sees every site visited."),
                    ] {
                        ui.radio_value(&mut self.settings.browsing, value.to_string(), RichText::new(label).strong());
                        ui.indent(value, |ui| ui.label(RichText::new(help).small().weak()));
                    }
                    if self.settings.browsing == "tor_bridges" {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Bridges");
                            let b = &mut self.settings.bridge_type;
                            let c1 = ui.radio_value(b, "obfs4".into(), "Built-in obfs4").changed();
                            let c2 = ui.radio_value(b, "snowflake".into(), "Built-in Snowflake").changed();
                            let c3 = ui.radio_value(b, "custom".into(), "My own").changed();
                            dirty |= c1 || c2 || c3;
                        });
                        if self.settings.bridge_type == "custom" {
                            ui.label(RichText::new("One bridge line per line, from bridges.torproject.org.").small().weak());
                            dirty |= ui
                                .add(egui::TextEdit::multiline(&mut self.settings.custom_bridges).desired_rows(3).desired_width(f32::INFINITY).code_editor())
                                .changed();
                        }
                    }
                    if self.settings.browsing != before {
                        dirty = true;
                        self.tor_check = None;
                    }
                    let mode = self.browsing_mode();
                    if mode.uses_tor() {
                        ui.add_space(6.0);
                        if crate::net::find_bundle(&self.settings.tor_dir).is_none() {
                            ui.label(RichText::new("Tor was not found. Put the Tor Expert Bundle in a folder named \"tor\" next to lantern.exe.").color(theme::DANGER));
                        }
                        ui.horizontal(|ui| {
                            ui.label("Stop Tor after");
                            dirty |= ui.add(egui::DragValue::new(&mut self.settings.tor_idle_minutes).range(0..=240).suffix(" min")).changed();
                            ui.label(RichText::new("unused (0 = keep running). Tor uses about 100 MB of RAM while running.").small().weak());
                        });
                    }
                    if mode != crate::net::Mode::Off {
                        ui.horizontal(|ui| {
                            ui.label("Images per search");
                            dirty |= ui.add(egui::DragValue::new(&mut self.settings.image_count).range(1..=12)).changed();
                        });
                        dirty |= ui.checkbox(&mut self.settings.new_chat_web, "New chats start with web access on").changed();
                        ui.horizontal(|ui| {
                            ui.label("Safe search");
                            let label = |s: &str| match s {
                                "strict" => "Strict",
                                "off" => "Off (adult results allowed)",
                                _ => "Moderate",
                            };
                            egui::ComboBox::from_id_salt("safe_search").selected_text(label(&self.settings.safe_search)).show_ui(ui, |ui| {
                                for s in ["strict", "moderate", "off"] {
                                    dirty |= ui.selectable_value(&mut self.settings.safe_search, s.to_string(), label(s)).changed();
                                }
                            });
                            ui.label(RichText::new("Applies to web and image searches. When off, searches mentioning children are refused.").small().weak());
                        });
                        ui.add_space(4.0);
                        ui.label("Blocked search terms");
                        ui.label(
                            RichText::new("Searches containing one of these words or phrases are not run, and results that mention them are left out. Matching ignores case and only counts whole words.")
                                .small()
                                .weak(),
                        );
                        let mut remove = None;
                        ui.horizontal_wrapped(|ui| {
                            for (i, t) in self.settings.blocked_terms.iter().enumerate() {
                                if ui.small_button(format!("{t}  ✕")).on_hover_text("Remove").clicked() {
                                    remove = Some(i);
                                }
                            }
                        });
                        if let Some(i) = remove {
                            self.settings.blocked_terms.remove(i);
                            dirty = true;
                        }
                        ui.horizontal(|ui| {
                            let r = ui.add(egui::TextEdit::singleline(&mut self.new_blocked).hint_text("Word or phrase to block").desired_width(260.0));
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if ui.button("Block").clicked() || enter {
                                // Commas let several terms be added at once.
                                for t in self.new_blocked.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
                                    if !self.settings.blocked_terms.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                                        self.settings.blocked_terms.push(t);
                                        dirty = true;
                                    }
                                }
                                self.new_blocked.clear();
                            }
                        });
                        dirty |= ui
                            .checkbox(&mut self.settings.videos, "Play videos the AI finds in the chat (MP4, up to 200 MB)")
                            .on_hover_text(
                                "Videos are downloaded the same way as everything else (through Tor in the private modes) and \
                                 played as they arrive. They are decoded in a sandboxed helper that has no network, cannot see \
                                 your files and cannot start programs. Nothing is saved to disk.",
                            )
                            .changed();
                        ui.horizontal(|ui| {
                            let busy = self.tor_checking;
                            if ui.add_enabled(!busy, egui::Button::new("Check privacy")).on_hover_text("Asks check.torproject.org which address it sees").clicked() {
                                self.check_connection();
                            }
                            if mode.uses_tor() && ui.button("New identity").on_hover_text("Restart Tor so later requests use new relays").clicked() {
                                self.tor.stop();
                                self.toast("Tor restarted; the next request uses new relays.");
                            }
                            if mode.uses_tor() && ui.button("Forget Tor state").on_hover_text("Delete Tor's cached relay list and guard choice").clicked() {
                                self.forget_tor_state();
                            }
                            if busy {
                                ui.spinner();
                                ui.label(RichText::new("Checking (Tor may take a moment to connect)…").small().weak());
                            }
                        });
                        match &self.tor_check {
                            Some(Ok(s)) => {
                                let color = if s.starts_with("Private") { theme::GOOD } else { theme::DANGER };
                                ui.label(RichText::new(s).color(color));
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(e).color(theme::DANGER));
                            }
                            None => {}
                        }
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Searches go to DuckDuckGo's onion service, then Startpage or Wikipedia if it is unavailable. Images \
                             come from Wikimedia Commons. What the AI types into a search is still seen by that site, just not who \
                             sent it. Set web_search to \"Ask every time\" under Tools & \
                             permissions to review each query first.",
                        )
                        .small()
                        .weak(),
                    );
                });

                section(ui, "Defaults for new chats");
                card(ui, |ui| {
                    egui::Grid::new("defaults_grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                        ui.label("Model");
                        egui::ComboBox::from_id_salt("default_model")
                            .selected_text(if self.settings.default_model.is_empty() { "First installed".to_string() } else { self.settings.default_model.clone() })
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                dirty |= ui.selectable_value(&mut self.settings.default_model, String::new(), "First installed").changed();
                                for m in &self.models {
                                    dirty |= ui.selectable_value(&mut self.settings.default_model, m.name.clone(), &m.name).changed();
                                }
                            });
                        ui.end_row();
                        ui.label("Context window");
                        ui.horizontal(|ui| {
                            dirty |= ui.add(egui::DragValue::new(&mut self.settings.num_ctx).range(512..=262_144).speed(128.0).suffix(" tok")).changed();
                            ui.label(RichText::new("4096 keeps RAM use low; raise it for long documents.").small().weak());
                        });
                        ui.end_row();
                        ui.label("Reply reserve");
                        ui.horizontal(|ui| {
                            dirty |= ui.add(egui::DragValue::new(&mut self.settings.reply_reserve).range(128..=32_768).speed(64.0).suffix(" tok")).changed();
                            ui.label(RichText::new("Room kept free in the window for the answer.").small().weak());
                        });
                        ui.end_row();
                        ui.label("When the chat is full");
                        egui::ComboBox::from_id_salt("default_overflow")
                            .selected_text(match self.settings.overflow.as_str() {
                                "summarise" => "Summarise oldest",
                                "block" => "Block and warn",
                                _ => "Trim oldest",
                            })
                            .show_ui(ui, |ui| {
                                dirty |= ui.selectable_value(&mut self.settings.overflow, "trim".into(), "Trim oldest").changed();
                                dirty |= ui.selectable_value(&mut self.settings.overflow, "summarise".into(), "Summarise oldest").changed();
                                dirty |= ui.selectable_value(&mut self.settings.overflow, "block".into(), "Block and warn").changed();
                            });
                        ui.end_row();
                        ui.label("Keep model in memory");
                        ui.horizontal(|ui| {
                            dirty |= ui.add(egui::TextEdit::singleline(&mut self.settings.keep_alive).desired_width(80.0)).changed();
                            ui.label(RichText::new("after the last reply. 0 = unload at once, -1 = forever.").small().weak());
                        });
                        ui.end_row();
                        ui.label("Tool steps per reply");
                        dirty |= ui
                            .add(egui::DragValue::new(&mut self.settings.chat_max_steps).range(1..=50))
                            .on_hover_text("For normal chats with tools on. Agents have their own limit.")
                            .changed();
                        ui.end_row();
                    });
                });

                section(ui, "Window");
                card(ui, |ui| {
                    ui.add_enabled_ui(self.tray.is_some(), |ui| {
                        dirty |= ui
                            .checkbox(&mut self.settings.close_to_tray, "Closing the window keeps Lantern in the tray (agent runs continue)")
                            .changed();
                    });
                    dirty |= ui.checkbox(&mut self.settings.show_on_approval, "Bring the window back when a tool needs approval").changed();
                    dirty |= ui.checkbox(&mut self.settings.unload_on_quit, "Unload models from memory when quitting Lantern").changed();
                    dirty |= ui
                        .checkbox(&mut self.settings.single_model, "Keep only one model in memory (unload others before each reply)")
                        .on_hover_text("Recommended on 16 GB machines: two 4B models at once can push Windows into swapping.")
                        .changed();
                    ui.horizontal(|ui| {
                        ui.label("Theme");
                        let before = self.settings.theme.clone();
                        egui::ComboBox::from_id_salt("theme")
                            .selected_text(match self.settings.theme.as_str() {
                                "dark" => "Dark",
                                "light" => "Light",
                                _ => "Follow Windows",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.settings.theme, "system".into(), "Follow Windows");
                                ui.selectable_value(&mut self.settings.theme, "dark".into(), "Dark");
                                ui.selectable_value(&mut self.settings.theme, "light".into(), "Light");
                            });
                        if before != self.settings.theme {
                            theme::set_preference(ui.ctx(), &self.settings.theme);
                            dirty = true;
                        }
                    });
                });

                section(ui, "Data");
                card(ui, |ui| {
                    let size = std::fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
                    ui.label(format!("Chats, settings and the audit log are stored in {} ({}).", self.db_path.display(), gb(size)));
                    ui.label(RichText::new("Put an empty file named \"portable\" next to lantern.exe to keep data beside the app instead.").small().weak());
                    if ui.button("Open data folder").clicked() {
                        let _ = std::process::Command::new("explorer").arg(&self.data_dir).spawn();
                    }
                });

                section(ui, "About");
                ui.label(RichText::new(format!("Lantern {} · native Rust + egui · no web engine, no server, no telemetry", env!("CARGO_PKG_VERSION"))).weak());

                if dirty {
                    self.settings_dirty = true;
                }
            });
        });
    }
}
