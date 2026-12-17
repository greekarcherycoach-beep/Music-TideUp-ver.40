//! Colours taken from the screenshots (Music Library Tide Up + Song Analyzer).
use eframe::egui::{self, Color32, Rounding, Stroke};

pub const BG: Color32 = Color32::from_rgb(0x18, 0x1b, 0x26);
pub const HEADER: Color32 = Color32::from_rgb(0x0f, 0x11, 0x18);
pub const CARD: Color32 = Color32::from_rgb(0x24, 0x28, 0x38);
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x19, 0x22);
pub const PANEL_DARK: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x12);
pub const ROW_ALT: Color32 = Color32::from_rgb(0x1b, 0x20, 0x2d);
pub const ACCENT: Color32 = Color32::from_rgb(0x7c, 0x6c, 0xff);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x3a, 0x33, 0x80);
pub const GREEN: Color32 = Color32::from_rgb(0x22, 0xb1, 0x5a);
pub const DARK_GREEN: Color32 = Color32::from_rgb(0x1e, 0x65, 0x3a);
pub const TEAL: Color32 = Color32::from_rgb(0x19, 0x59, 0x48);
pub const BLUE: Color32 = Color32::from_rgb(0x46, 0x73, 0xa8);
pub const BLUE_DARK: Color32 = Color32::from_rgb(0x1d, 0x24, 0x3a);
pub const TEXT: Color32 = Color32::from_rgb(0xea, 0xea, 0xf2);
pub const MUTED: Color32 = Color32::from_rgb(0xb4, 0xb8, 0xca);
pub const DIM: Color32 = Color32::from_rgb(0x98, 0x9c, 0xb0);
pub const DANGER: Color32 = Color32::from_rgb(0xff, 0x5a, 0x5f);
pub const WARN: Color32 = Color32::from_rgb(0xe6, 0xb2, 0x5a);
pub const OK: Color32 = Color32::from_rgb(0x4f, 0xd1, 0x7f);

pub const BORDER: Color32 = Color32::from_rgb(0x38, 0x3f, 0x5c);
pub const TEXT_SOFT: Color32 = Color32::from_rgb(0xc9, 0xcc, 0xdc);
pub const ORANGE: Color32 = Color32::from_rgb(0xf0, 0x9a, 0x3e);
pub const PINK: Color32 = Color32::from_rgb(0xe4, 0x6a, 0xb0);
pub const CYAN: Color32 = Color32::from_rgb(0x3f, 0xc6, 0xd8);

pub fn apply(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};
    let mut v = egui::Visuals::dark();
    v.override_text_color = None;
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = PANEL_DARK;
    v.faint_bg_color = ROW_ALT;
    v.code_bg_color = PANEL_DARK;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_rounding = Rounding::same(12.0);
    v.menu_rounding = Rounding::same(8.0);
    v.hyperlink_color = CYAN;
    v.selection.bg_fill = ACCENT_DIM;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    let r = Rounding::same(7.0);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = CARD;
    w.noninteractive.weak_bg_fill = CARD;
    w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x2c, 0x31, 0x45));
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.rounding = r;
    w.inactive.bg_fill = Color32::from_rgb(0x30, 0x36, 0x52);
    w.inactive.weak_bg_fill = Color32::from_rgb(0x30, 0x36, 0x52);
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.rounding = r;
    w.hovered.bg_fill = Color32::from_rgb(0x3d, 0x45, 0x68);
    w.hovered.weak_bg_fill = Color32::from_rgb(0x3d, 0x45, 0x68);
    w.hovered.bg_stroke = Stroke::new(1.5, ACCENT);
    w.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.hovered.rounding = r;
    w.active.bg_fill = ACCENT_DIM;
    w.active.weak_bg_fill = ACCENT_DIM;
    w.active.bg_stroke = Stroke::new(1.5, ACCENT);
    w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.active.rounding = r;
    w.open.bg_fill = Color32::from_rgb(0x3d, 0x45, 0x68);
    w.open.weak_bg_fill = Color32::from_rgb(0x3d, 0x45, 0x68);
    w.open.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.open.rounding = r;
    ctx.set_visuals_of(egui::Theme::Dark, v);

    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.text_styles = [
        (TextStyle::Heading, FontId::new(24.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(16.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(16.0, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(15.0, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 7.0);
    style.spacing.interact_size = egui::vec2(40.0, 30.0);
    style.spacing.icon_width = 22.0;
    style.spacing.icon_width_inner = 12.0;
    style.spacing.icon_spacing = 8.0;
    style.spacing.combo_height = 320.0;
    style.spacing.scroll.bar_width = 10.0;
    style.spacing.text_edit_width = 220.0;
    style.spacing.window_margin = egui::Margin::same(16.0);
    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.set_theme(egui::ThemePreference::Dark);
}

/// Primary (violet) button like "Προσθήκη φακέλων".
pub fn primary_btn(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong()).fill(ACCENT).rounding(8.0)
}
/// Green action button like "Εκτέλεση".
pub fn go_btn(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong()).fill(Color32::from_rgb(0x1f, 0x8a, 0x4c)).rounding(8.0)
}
pub fn danger_btn(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong()).fill(Color32::from_rgb(0xb0, 0x36, 0x3e)).rounding(8.0)
}
pub fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(19.0).strong().color(ACCENT));
}
pub fn muted(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).color(TEXT_SOFT).size(14.5));
}
