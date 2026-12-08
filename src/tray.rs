//! System tray icon: open the window or quit while Lantern runs in the background.

use crate::sys;
use eframe::egui;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Draws the app icon: a dark disc with an amber ring and a warm flame.
pub fn icon_rgba(n: u32) -> Vec<u8> {
    let mut px = vec![0u8; (n * n * 4) as usize];
    let half = n as f32 / 2.0;
    for y in 0..n {
        for x in 0..n {
            let dx = (x as f32 + 0.5 - half) / half;
            let dy = (y as f32 + 0.5 - half) / half;
            let r = (dx * dx + dy * dy).sqrt();
            let alpha = ((0.96 - r) * half).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let fx = dx / 0.30;
            let fy = (dy - 0.10) / 0.48;
            let f = (fx * fx + fy * fy).sqrt();
            let (cr, cg, cb) = if f < 1.0 {
                let t = 1.0 - f;
                (255.0, 170.0 + 75.0 * t, 70.0 + 140.0 * t)
            } else if r > 0.80 {
                (230.0, 158.0, 70.0)
            } else {
                (36.0, 34.0, 32.0)
            };
            let i = ((y * n + x) * 4) as usize;
            px[i] = cr as u8;
            px[i + 1] = cg as u8;
            px[i + 2] = cb as u8;
            px[i + 3] = (alpha * 255.0) as u8;
        }
    }
    px
}

pub fn create(
    ctx: egui::Context,
    hwnd: Arc<AtomicIsize>,
    visible: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
) -> Option<TrayIcon> {
    let icon = Icon::from_rgba(icon_rgba(32), 32, 32).ok()?;
    let menu = Menu::new();
    let open = MenuItem::new("Open Lantern", true, None);
    let exit = MenuItem::new("Quit Lantern", true, None);
    menu.append_items(&[&open, &PredefinedMenuItem::separator(), &exit]).ok()?;
    let open_id = open.id().clone();
    let exit_id = exit.id().clone();
    let tray = TrayIconBuilder::new()
        .with_tooltip("Lantern")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()?;

    let show = move || {
        sys::show_window(hwnd.load(Ordering::Relaxed));
        visible.store(true, Ordering::Relaxed);
        ctx.request_repaint();
    };
    let show_from_menu = show.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        if e.id == exit_id {
            quit.store(true, Ordering::Relaxed);
            show_from_menu();
        } else if e.id == open_id {
            show_from_menu();
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            show();
        }
    }));
    Some(tray)
}
