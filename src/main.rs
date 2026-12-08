#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod context;
mod db;
mod net;
mod ollama;
mod runner;
mod sys;
mod theme;
mod tools;
mod tray;
mod ui_chat;
mod ui_pages;
mod ui_sidebar;
mod video;
mod web;

use eframe::egui;

fn main() -> eframe::Result<()> {
    // The same exe doubles as the sandboxed video decoder.
    match std::env::args().nth(1).as_deref() {
        Some(video::HELPER_ARG) => video::helper_main(),
        Some(video::PROBE_ARG) => video::probe_main(&std::env::args().nth(2).unwrap_or_default()),
        _ => {}
    }
    let icon = tray::icon_rgba(64);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Lantern")
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([720.0, 480.0])
            .with_icon(egui::IconData { rgba: icon, width: 64, height: 64 }),
        renderer: eframe::Renderer::Glow,
        vsync: true,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        ..Default::default()
    };
    eframe::run_native(
        "Lantern",
        options,
        Box::new(|cc| Ok(Box::new(app::LanternApp::new(cc)))),
    )
}
