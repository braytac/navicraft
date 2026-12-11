use egui::{Color32, Margin, Rounding, Shadow, Stroke, Visuals};

pub const BG_WINDOW: Color32 = Color32::from_rgb(243, 243, 243);
pub const BG_TOOLBAR: Color32 = Color32::from_rgb(245, 245, 245);
pub const BG_PANEL: Color32 = Color32::from_rgb(255, 255, 255);
pub const BG_HEADER: Color32 = Color32::from_rgb(247, 247, 247);
pub const BG_DIALOG_INNER: Color32 = Color32::from_rgb(249, 249, 249);
pub const BORDER_LIGHT: Color32 = Color32::from_rgb(212, 212, 212);
pub const BORDER_INPUT: Color32 = Color32::from_rgb(192, 192, 192);
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(37, 130, 208);
pub const SELECTION_BG: Color32 = Color32::from_rgb(220, 235, 250);
pub const SELECTION_BORDER: Color32 = Color32::from_rgb(165, 200, 234);
pub const TOOLBAR_ACTIVE_BG: Color32 = Color32::from_rgb(228, 236, 244);
pub const TOOLBAR_ACTIVE_BORDER: Color32 = Color32::from_rgb(180, 196, 212);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(30, 30, 30);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(115, 115, 115);

pub fn apply_light_desktop_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::light();
    visuals.panel_fill = BG_WINDOW;
    visuals.window_fill = BG_WINDOW;
    visuals.extreme_bg_color = BG_PANEL;
    visuals.faint_bg_color = BG_HEADER;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = SELECTION_BG;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_BLUE);

    visuals.widgets.noninteractive.bg_fill = BG_WINDOW;
    visuals.widgets.noninteractive.weak_bg_fill = BG_HEADER;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_LIGHT);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(248, 248, 248);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(246, 246, 246);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_INPUT);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.rounding = Rounding::same(2.0);

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(236, 242, 249);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(236, 242, 249);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.rounding = Rounding::same(2.0);

    visuals.widgets.active.bg_fill = SELECTION_BG;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.active.rounding = Rounding::same(2.0);

    visuals.window_rounding = Rounding::same(4.0);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(175, 175, 175));
    visuals.window_shadow = Shadow {
        offset: egui::vec2(0.0, 4.0),
        blur: 14.0,
        spread: 0.0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 38),
    };

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.window_margin = Margin::same(10.0);
    ctx.set_style(style);
}
