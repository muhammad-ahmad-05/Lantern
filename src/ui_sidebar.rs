use crate::app::{Confirm, LanternApp, Page};
use crate::db::Chat;
use crate::theme;
use eframe::egui::{self, RichText};
use std::collections::{BTreeMap, BTreeSet};

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

impl LanternApp {
    pub fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(250.0)
            .width_range(200.0..=380.0)
            .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(10.0, 12.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
                    let p = ui.painter();
                    p.circle_filled(r.center(), 10.0, egui::Color32::from_rgb(36, 34, 32));
                    p.circle_stroke(r.center(), 9.0, egui::Stroke::new(1.5_f32, theme::ACCENT));
                    p.circle_filled(r.center() + egui::vec2(0.0, 1.0), 4.0, egui::Color32::from_rgb(255, 214, 150));
                    ui.label(RichText::new("Lantern").font(theme::semibold(18.0)));
                });
                ui.add_space(10.0);

                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                    for (p, label) in [
                        (Page::Chat, "Chats"),
                        (Page::Models, "Models"),
                        (Page::Agents, "Agents"),
                        (Page::Tools, "Tools & permissions"),
                        (Page::Settings, "Settings"),
                    ] {
                        let on = self.page == p;
                        let text = if on { RichText::new(label).strong() } else { RichText::new(label) };
                        if ui.selectable_label(on, text).clicked() {
                            self.set_page(p);
                        }
                    }
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                let w = ui.available_width();
                if ui
                    .add_sized([w, 30.0], egui::Button::new(RichText::new("+  New chat").strong()))
                    .on_hover_text("Ctrl+N")
                    .clicked()
                {
                    self.new_chat(None);
                }
                ui.add_space(4.0);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .id(egui::Id::new("chat_search"))
                        .hint_text("Search chats   Ctrl+K")
                        .desired_width(w),
                );
                if self.focus_search {
                    search.request_focus();
                    self.focus_search = false;
                }
                if search.changed() {
                    self.reload_chats();
                }
                if ui.checkbox(&mut self.show_archived, "Show archived").changed() {
                    self.reload_chats();
                }
                ui.add_space(4.0);

                let all_tags: BTreeSet<String> = self.chats.iter().flat_map(|c| c.tag_list()).collect();
                if self.tag_filter.as_ref().map(|t| !all_tags.contains(t)).unwrap_or(false) {
                    self.tag_filter = None;
                }
                if !all_tags.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        for t in &all_tags {
                            let on = self.tag_filter.as_deref() == Some(t.as_str());
                            let chip = egui::Button::new(RichText::new(format!("#{t}")).small().color(if on {
                                egui::Color32::BLACK
                            } else {
                                ui.visuals().text_color()
                            }))
                            .fill(if on { theme::ACCENT } else { ui.visuals().faint_bg_color })
                            .rounding(10.0);
                            if ui.add(chip).on_hover_text(if on { "Show all chats" } else { "Only chats with this tag" }).clicked() {
                                self.tag_filter = if on { None } else { Some(t.clone()) };
                            }
                        }
                    });
                    ui.add_space(4.0);
                }

                let shown: Vec<Chat> = self
                    .chats
                    .iter()
                    .filter(|c| self.tag_filter.as_ref().map(|t| c.tag_list().contains(t)).unwrap_or(true))
                    .cloned()
                    .collect();
                let mut folders: BTreeMap<String, Vec<Chat>> = BTreeMap::new();
                let mut loose = Vec::new();
                for c in shown.iter().cloned() {
                    if c.folder.is_empty() {
                        loose.push(c);
                    } else {
                        folders.entry(c.folder.clone()).or_default().push(c);
                    }
                }
                let folder_names: Vec<String> = self.chats.iter().map(|c| c.folder.clone()).filter(|f| !f.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
                let tag_names: Vec<String> = all_tags.into_iter().collect();
                let filtering = !self.search.is_empty() || self.tag_filter.is_some();
                let current_folder = self.current.as_ref().map(|c| c.folder.clone()).unwrap_or_default();
                let max_chars = ((w / 7.4) as usize).max(12);

                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if shown.is_empty() {
                        ui.label(RichText::new(if filtering { "No matches." } else { "No chats yet." }).weak());
                    }
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                        for (folder, list) in &folders {
                            if self.rename_folder.as_ref().map(|r| &r.0) == Some(folder) {
                                let id = egui::Id::new(("rename_folder", folder));
                                let mut finished = false;
                                if let Some((_, text)) = &mut self.rename_folder {
                                    let r = ui.add(egui::TextEdit::singleline(text).id(id));
                                    if !r.has_focus() && !r.lost_focus() {
                                        r.request_focus();
                                    }
                                    finished = r.lost_focus();
                                }
                                if finished {
                                    if let Some((old, new)) = self.rename_folder.take() {
                                        if !new.trim().is_empty() {
                                            self.rename_folder(&old, &new);
                                        }
                                    }
                                }
                                continue;
                            }
                            let open = filtering || *folder == current_folder;
                            let header = egui::CollapsingHeader::new(RichText::new(format!("{folder}  ·  {}", list.len())).strong())
                                .id_salt(("folder", folder))
                                .default_open(open)
                                .open(filtering.then_some(true))
                                .show(ui, |ui| {
                                    for c in list {
                                        self.chat_row(ui, c, &folder_names, &tag_names, max_chars.saturating_sub(2));
                                    }
                                });
                            header.header_response.context_menu(|ui| {
                                if ui.button("Rename folder").clicked() {
                                    self.rename_folder = Some((folder.clone(), folder.clone()));
                                    ui.close_menu();
                                }
                                if ui.button("Remove folder").on_hover_text("Its chats are kept and move out of the folder").clicked() {
                                    self.rename_folder(folder, "");
                                    ui.close_menu();
                                }
                            });
                        }
                        if !folders.is_empty() && !loose.is_empty() {
                            ui.add_space(4.0);
                        }
                        for c in &loose {
                            self.chat_row(ui, c, &folder_names, &tag_names, max_chars);
                        }
                    });
                });
            });
    }

    fn chat_row(&mut self, ui: &mut egui::Ui, c: &Chat, folders: &[String], tags: &[String], max_chars: usize) {
        let id = c.id;
        let rename_id = egui::Id::new(("rename", id));
        if self.rename.as_ref().map(|r| r.0) == Some(id) {
            let mut finished = false;
            if let Some((_, text)) = &mut self.rename {
                let r = ui.add(egui::TextEdit::singleline(text).id(rename_id));
                finished = r.lost_focus();
            }
            if finished {
                if let Some((id, text)) = self.rename.take() {
                    let t = text.trim().to_string();
                    if !t.is_empty() {
                        self.update_chat(id, |c| c.title = t);
                    }
                }
            }
            return;
        }
        let running = self.run.as_ref().map(|r| r.chat_id) == Some(id);
        let current = self.current.as_ref().map(|c| c.id) == Some(id);
        let chat_tags = c.tag_list();
        let tag_text: String = chat_tags.iter().map(|t| format!(" #{t}")).collect();
        let room = max_chars.saturating_sub(tag_text.chars().count().min(max_chars / 2)).max(8);

        let mut job = egui::text::LayoutJob::default();
        let body = egui::TextStyle::Body.resolve(ui.style());
        let color = if running { theme::ACCENT } else { ui.visuals().text_color() };
        let title = format!("{}{}", if c.pinned { "• " } else { "" }, clip(&c.title, room));
        job.append(&title, 0.0, egui::TextFormat::simple(body.clone(), color));
        if !tag_text.is_empty() {
            let small = egui::FontId::new(body.size * 0.8, body.family.clone());
            job.append(&clip(&tag_text, max_chars.saturating_sub(title.chars().count()).max(4)), 0.0, egui::TextFormat::simple(small, ui.visuals().weak_text_color()));
        }
        let mut hover = c.title.clone();
        if !c.folder.is_empty() {
            hover.push_str(&format!("\nFolder: {}", c.folder));
        }
        if !chat_tags.is_empty() {
            hover.push_str(&format!("\nTags:{tag_text}"));
        }
        let resp = ui.selectable_label(current, job).on_hover_text(hover);
        if resp.clicked() {
            self.open_chat(id);
        }
        resp.context_menu(|ui| {
            if ui.button("Rename").clicked() {
                self.rename = Some((id, c.title.clone()));
                ui.ctx().memory_mut(|m| m.request_focus(rename_id));
                ui.close_menu();
            }
            if ui.button(if c.pinned { "Unpin" } else { "Pin to top" }).clicked() {
                let pinned = c.pinned;
                self.update_chat(id, |c| c.pinned = !pinned);
                ui.close_menu();
            }
            ui.menu_button("Move to folder", |ui| {
                for f in folders {
                    let here = *f == c.folder;
                    if ui.add_enabled(!here, egui::Button::new(if here { format!("✓ {f}") } else { f.clone() })).clicked() {
                        let f = f.clone();
                        self.update_chat(id, |c| c.folder = f);
                        ui.close_menu();
                    }
                }
                if !c.folder.is_empty() && ui.button("Take out of folder").clicked() {
                    self.update_chat(id, |c| c.folder.clear());
                    ui.close_menu();
                }
                if !folders.is_empty() {
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.menu_text).hint_text("New folder").desired_width(130.0));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Move").clicked() || enter) && !self.menu_text.trim().is_empty() {
                        let f = std::mem::take(&mut self.menu_text).trim().to_string();
                        self.update_chat(id, |c| c.folder = f);
                        ui.close_menu();
                    }
                });
            });
            ui.menu_button("Tags", |ui| {
                for t in tags {
                    let mut on = chat_tags.contains(t);
                    if ui.checkbox(&mut on, format!("#{t}")).changed() {
                        let mut list = chat_tags.clone();
                        if on {
                            list.push(t.clone());
                        } else {
                            list.retain(|x| x != t);
                        }
                        let joined = list.join(",");
                        self.update_chat(id, |c| c.tags = joined);
                    }
                }
                if !tags.is_empty() {
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.menu_text).hint_text("New tag").desired_width(130.0));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Add").clicked() || enter) && !self.menu_text.trim().is_empty() {
                        let joined = format!("{},{}", c.tags, std::mem::take(&mut self.menu_text));
                        self.update_chat(id, |c| c.tags = joined);
                    }
                });
            });
            if ui.button(if c.archived { "Unarchive" } else { "Archive" }).clicked() {
                let archived = c.archived;
                self.update_chat(id, |c| c.archived = !archived);
                ui.close_menu();
            }
            if ui.button("Export as Markdown").clicked() {
                self.export_chat(id);
                ui.close_menu();
            }
            ui.separator();
            if ui.button(RichText::new("Delete…").color(theme::DANGER)).clicked() {
                self.confirm = Some(Confirm::DeleteChat(id, c.title.clone()));
                ui.close_menu();
            }
        });
    }
}
