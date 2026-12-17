#![allow(non_snake_case)]

use egui::{Color32, Margin, Rounding, Shadow, Stroke, Visuals};
use std::sync::atomic::{AtomicBool, Ordering};

static DARK: AtomicBool = AtomicBool::new(false);

pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

pub fn set_dark(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// Light colour as given; in dark mode light greys/pastels become dark tones and
/// dark greys (text, strokes) become light ones. Saturated colours stay as they are.
pub fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    if !is_dark() {
        return Color32::from_rgb(r, g, b);
    }
    let (ri, gi, bi) = (r as f32, g as f32, b as f32);
    let max = ri.max(gi).max(bi);
    let min = ri.min(gi).min(bi);
    if min >= 196.0 {
        let base = 30.0 + (255.0 - max) * 0.9;
        let f = |c: f32| (base + (c - min) * 2.2).clamp(0.0, 255.0) as u8;
        Color32::from_rgb(f(ri), f(gi), f(bi))
    } else if (max <= 135.0 && max - min < 60.0) || max - min < 24.0 {
        let avg = (ri + gi + bi) / 3.0;
        let l = 255.0 - avg * 0.95;
        let f = |c: f32| (l + (c - avg)).clamp(0.0, 255.0) as u8;
        Color32::from_rgb(f(ri), f(gi), f(bi))
    } else {
        Color32::from_rgb(r, g, b)
    }
}

fn pick(light: (u8, u8, u8), dark: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = if is_dark() { dark } else { light };
    Color32::from_rgb(r, g, b)
}

pub fn BG_WINDOW() -> Color32 {
    pick((243, 243, 243), (40, 42, 46))
}
pub fn BG_TOOLBAR() -> Color32 {
    pick((245, 245, 245), (46, 48, 52))
}
pub fn BG_PANEL() -> Color32 {
    pick((255, 255, 255), (30, 31, 34))
}
pub fn BG_HEADER() -> Color32 {
    pick((247, 247, 247), (50, 52, 56))
}
pub fn BG_DIALOG_INNER() -> Color32 {
    pick((249, 249, 249), (36, 38, 41))
}
pub fn BORDER_LIGHT() -> Color32 {
    pick((212, 212, 212), (66, 69, 74))
}
pub fn BORDER_INPUT() -> Color32 {
    pick((192, 192, 192), (82, 86, 92))
}
pub fn ACCENT_BLUE() -> Color32 {
    pick((37, 130, 208), (58, 140, 214))
}
pub fn SELECTION_BG() -> Color32 {
    pick((220, 235, 250), (38, 72, 108))
}
pub fn SELECTION_BORDER() -> Color32 {
    pick((165, 200, 234), (60, 110, 160))
}
pub fn TOOLBAR_ACTIVE_BG() -> Color32 {
    pick((228, 236, 244), (52, 64, 78))
}
pub fn TOOLBAR_ACTIVE_BORDER() -> Color32 {
    pick((180, 196, 212), (78, 98, 120))
}
pub fn TEXT_PRIMARY() -> Color32 {
    pick((30, 30, 30), (222, 224, 228))
}
/// Placeholder (hint) text of the input boxes: lighter than any real value.
pub fn PLACEHOLDER() -> Color32 {
    pick((168, 168, 168), (112, 116, 122))
}

/// Hint text for `TextEdit::hint_text`. The theme overrides the text colour,
/// which egui also applies to hints, so without this a placeholder looked
/// exactly like a typed value.
pub fn hint(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(PLACEHOLDER())
}

pub fn TEXT_MUTED() -> Color32 {
    pick((115, 115, 115), (150, 154, 160))
}

/// Read-only connections: soft orange tint, banner and badge.
pub fn RO_TINT() -> Color32 {
    pick((255, 240, 222), (66, 50, 30))
}
pub fn RO_BANNER_BG() -> Color32 {
    pick((255, 244, 214), (70, 56, 28))
}
pub fn RO_BORDER() -> Color32 {
    pick((236, 190, 110), (150, 112, 50))
}
pub fn RO_TEXT() -> Color32 {
    pick((150, 88, 10), (240, 190, 110))
}
pub fn RO_ICON() -> Color32 {
    pick((214, 140, 30), (236, 170, 70))
}

/// Applies colours, spacing and text sizes. `font_scale` shrinks/grows the text
/// relative to the UI (used by the "Controles de UI" scaling method).
pub fn apply_desktop_theme(ctx: &egui::Context, font_scale: f32) {
    let dark = is_dark();
    let mut visuals = if dark { Visuals::dark() } else { Visuals::light() };
    visuals.panel_fill = BG_WINDOW();
    visuals.window_fill = BG_WINDOW();
    visuals.extreme_bg_color = BG_PANEL();
    visuals.faint_bg_color = BG_HEADER();
    visuals.override_text_color = Some(TEXT_PRIMARY());
    visuals.selection.bg_fill = SELECTION_BG();
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_BLUE());
    visuals.hyperlink_color = ACCENT_BLUE();

    visuals.widgets.noninteractive.bg_fill = BG_WINDOW();
    visuals.widgets.noninteractive.weak_bg_fill = BG_HEADER();
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_LIGHT());
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY());

    visuals.widgets.inactive.bg_fill = pick((248, 248, 248), (52, 54, 58));
    visuals.widgets.inactive.weak_bg_fill = pick((246, 246, 246), (54, 56, 60));
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_INPUT());
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY());
    visuals.widgets.inactive.rounding = Rounding::same(2.0);

    let hover = pick((236, 242, 249), (56, 68, 82));
    visuals.widgets.hovered.bg_fill = hover;
    visuals.widgets.hovered.weak_bg_fill = hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE());
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY());
    visuals.widgets.hovered.rounding = Rounding::same(2.0);

    visuals.widgets.active.bg_fill = SELECTION_BG();
    visuals.widgets.active.weak_bg_fill = SELECTION_BG();
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE());
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY());
    visuals.widgets.active.rounding = Rounding::same(2.0);

    visuals.widgets.open.bg_fill = SELECTION_BG();
    visuals.widgets.open.weak_bg_fill = SELECTION_BG();
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY());

    visuals.window_rounding = Rounding::same(4.0);
    visuals.window_stroke = Stroke::new(1.0, pick((175, 175, 175), (78, 80, 86)));
    visuals.window_shadow = Shadow {
        offset: egui::vec2(0.0, 4.0),
        blur: 14.0,
        spread: 0.0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, if dark { 110 } else { 38 }),
    };
    visuals.popup_shadow = visuals.window_shadow;

    let mut style = egui::Style {
        visuals,
        ..egui::Style::default()
    };
    let fs = font_scale.clamp(0.3, 3.0);
    for font in style.text_styles.values_mut() {
        font.size *= fs;
    }
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.window_margin = Margin::same(10.0);
    ctx.set_style(style);
}
