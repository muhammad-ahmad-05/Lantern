//! Look and feel: Windows system fonts, a warm amber accent, flat panels.

use eframe::egui::{
    self, epaint::Shadow, Color32, FontData, FontDefinitions, FontFamily, FontId, Rounding, Stroke, TextStyle,
    Theme, ThemePreference, Visuals,
};

pub const ACCENT: Color32 = Color32::from_rgb(230, 158, 70);
pub const DANGER: Color32 = Color32::from_rgb(220, 90, 80);
pub const GOOD: Color32 = Color32::from_rgb(110, 190, 120);

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_visuals_of(Theme::Dark, dark());
    ctx.set_visuals_of(Theme::Light, light());
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, FontFamily::Name("semibold".into()))),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        // No animations: every animation frame is CPU the models could use.
        s.animation_time = 0.0;
    });
}

pub fn set_preference(ctx: &egui::Context, pref: &str) {
    ctx.set_theme(match pref {
        "dark" => ThemePreference::Dark,
        "light" => ThemePreference::Light,
        _ => ThemePreference::System,
    });
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let load = |f: &str| std::fs::read(format!("{dir}\\Fonts\\{f}")).ok();

    let mut proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(b) = load("segoeui.ttf") {
        fonts.font_data.insert("segoe".into(), FontData::from_owned(b));
        proportional.insert(0, "segoe".into());
    }
    let mut semibold = proportional.clone();
    if let Some(b) = load("seguisb.ttf") {
        fonts.font_data.insert("segoe-semibold".into(), FontData::from_owned(b));
        semibold.insert(0, "segoe-semibold".into());
    }
    let mut mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    if let Some(b) = load("CascadiaMono.ttf").or_else(|| load("consola.ttf")) {
        fonts.font_data.insert("mono".into(), FontData::from_owned(b));
        mono.insert(0, "mono".into());
    }
    fonts.families.insert(FontFamily::Proportional, proportional);
    fonts.families.insert(FontFamily::Name("semibold".into()), semibold);
    fonts.families.insert(FontFamily::Monospace, mono);
    ctx.set_fonts(fonts);
}

fn common(v: &mut Visuals) {
    v.window_rounding = Rounding::same(10.0);
    v.menu_rounding = Rounding::same(8.0);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.hyperlink_color = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.selection.bg_fill = Color32::from_rgb(62, 50, 36);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.rounding = Rounding::same(6.0);
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.6));
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
}

fn dark() -> Visuals {
    let mut v = Visuals::dark();
    common(&mut v);
    v.panel_fill = Color32::from_rgb(24, 25, 28);
    v.window_fill = Color32::from_rgb(31, 32, 36);
    v.extreme_bg_color = Color32::from_rgb(17, 18, 20);
    v.faint_bg_color = Color32::from_rgb(35, 36, 41);
    v.code_bg_color = Color32::from_rgb(38, 39, 45);
    v.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(50, 52, 58));
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(46, 48, 54));
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(214, 214, 218));
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(40, 42, 47);
    v.widgets.inactive.bg_fill = Color32::from_rgb(44, 46, 52);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(50, 52, 58);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(58, 60, 66);
    v
}

fn light() -> Visuals {
    let mut v = Visuals::light();
    common(&mut v);
    v.panel_fill = Color32::from_rgb(248, 247, 245);
    v.window_fill = Color32::from_rgb(255, 255, 255);
    v.extreme_bg_color = Color32::from_rgb(255, 255, 255);
    v.faint_bg_color = Color32::from_rgb(238, 236, 232);
    v.code_bg_color = Color32::from_rgb(236, 234, 230);
    v.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(222, 219, 214));
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(226, 223, 218));
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(234, 232, 228);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(226, 223, 218);
    v.selection.bg_fill = Color32::from_rgb(246, 226, 198);
    // The plain accent is too pale to read on the light selection.
    v.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(158, 92, 22));
    v
}
