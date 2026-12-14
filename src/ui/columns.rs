//! Column widths shared by every table of the interface.
//!
//! Each column starts with a width fitted to its content (title and values,
//! not only the title) and follows the content while the user has not touched
//! it. Dragging the separator at the right of a column title resizes it; a
//! double click on the separator gives the column back its automatic width.
//! Manual widths are kept in egui's memory under the table's id, so they
//! survive a refresh or a page change of the same table.

use crate::ui::theme;
use egui::{Align, CursorIcon, FontId, Id, Layout, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};

/// Narrowest width a column can be dragged to.
pub const MIN_W: f32 = 32.0;
/// Widest automatic width; the user can still drag a column wider.
pub const MAX_AUTO_W: f32 = 420.0;
/// Rows measured when fitting a column (enough to be representative, cheap to lay out).
const SAMPLE_ROWS: usize = 250;

#[derive(Clone, Default)]
struct State {
    widths: Vec<f32>,
    manual: Vec<bool>,
}

/// Width of `text` drawn with a proportional font of `size` points.
pub fn text_w(ui: &Ui, text: &str, size: f32) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    ui.fonts(|f| {
        f.layout_no_wrap(text.to_owned(), FontId::proportional(size), egui::Color32::WHITE)
            .size()
            .x
    })
}

/// Width of `text` in the font text edits and buttons use.
pub fn body_w(ui: &Ui, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    ui.fonts(|f| f.layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE).size().x)
}

/// Fitted width of a read-only column: the widest of its title and its values
/// (a sample of the first rows), plus `pad`, between `min` and `MAX_AUTO_W`.
pub fn fit<'a>(
    ui: &Ui,
    title: &str,
    title_size: f32,
    cells: impl IntoIterator<Item = &'a str>,
    cell_size: f32,
    pad: f32,
    min: f32,
) -> f32 {
    let mut w = text_w(ui, title, title_size);
    for c in cells.into_iter().take(SAMPLE_ROWS) {
        // Long values are cut anyway; skip laying out huge strings.
        let c = if c.len() > 200 { &c[..c.floor_char_boundary_compat(200)] } else { c };
        w = w.max(text_w(ui, c, cell_size));
    }
    (w + pad).clamp(min, MAX_AUTO_W.max(min))
}

/// `str::floor_char_boundary` is not stable yet.
trait FloorBoundary {
    fn floor_char_boundary_compat(&self, i: usize) -> usize;
}

impl FloorBoundary for str {
    fn floor_char_boundary_compat(&self, mut i: usize) -> usize {
        if i >= self.len() {
            return self.len();
        }
        while !self.is_char_boundary(i) {
            i -= 1;
        }
        i
    }
}

/// Current widths of the table `id`: the automatic widths `auto`, except for
/// the columns the user resized by hand.
pub fn widths(ui: &Ui, id: Id, auto: &[f32]) -> Vec<f32> {
    let mut st: State = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    if st.widths.len() != auto.len() {
        st = State {
            widths: auto.to_vec(),
            manual: vec![false; auto.len()],
        };
    }
    for (i, a) in auto.iter().enumerate() {
        if !st.manual[i] {
            st.widths[i] = *a;
        }
    }
    let w = st.widths.clone();
    ui.data_mut(|d| d.insert_temp(id, st));
    w
}

/// Draggable separators at the right edge of each column title.
/// `left` is the x where the first column starts and `top..bottom` the header's
/// vertical span. Updates `widths` while dragging and stores them for `id`.
/// Returns true while a separator is hovered or dragged, so the header can
/// skip its own click handling.
pub fn resize_handles(ui: &Ui, id: Id, left: f32, top: f32, bottom: f32, widths: &mut [f32]) -> bool {
    let mut busy = false;
    let mut changed: Vec<(usize, Option<f32>)> = Vec::new();
    let mut x = left;
    for i in 0..widths.len() {
        x += widths[i];
        let r = Rect::from_x_y_ranges((x - 4.0)..=(x + 4.0), top..=bottom);
        let resp = ui.interact(r, id.with(("col_sep", i)), Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            busy = true;
            ui.ctx().set_cursor_icon(CursorIcon::ResizeColumn);
            ui.painter().line_segment(
                [Pos2::new(x, top + 1.0), Pos2::new(x, bottom - 1.0)],
                Stroke::new(2.0, theme::ACCENT_BLUE()),
            );
        }
        if resp.double_clicked() {
            changed.push((i, None));
        } else if resp.dragged() {
            let dx = resp.drag_delta().x;
            if dx != 0.0 {
                let nw = (widths[i] + dx).max(MIN_W);
                x += nw - widths[i];
                widths[i] = nw;
                changed.push((i, Some(nw)));
            }
        }
    }
    if !changed.is_empty() {
        ui.data_mut(|d| {
            let st: &mut State = d.get_temp_mut_or_default(id);
            if st.widths.len() != widths.len() {
                st.widths = widths.to_vec();
                st.manual = vec![false; widths.len()];
            }
            for (i, w) in changed {
                match w {
                    Some(w) => {
                        st.widths[i] = w;
                        st.manual[i] = true;
                    }
                    // Back to automatic: the next frame refits it.
                    None => st.manual[i] = false,
                }
            }
        });
        ui.ctx().request_repaint();
    }
    busy
}

/// Plain header: titles on a header background, separators and resize handles.
/// Returns the header rect.
pub fn header(ui: &mut Ui, id: Id, titles: &[&str], widths: &mut [f32], height: f32, size: f32) -> Rect {
    let total: f32 = widths.iter().sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total.max(ui.available_width()), height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 0.0, theme::BG_HEADER());
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, theme::BORDER_LIGHT()));
    let mut x = rect.left();
    for (i, w) in widths.iter().enumerate() {
        let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*w, height));
        p.with_clip_rect(cell.shrink(1.0)).text(
            Pos2::new(x + 6.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            titles.get(i).copied().unwrap_or(""),
            FontId::proportional(size),
            theme::TEXT_PRIMARY(),
        );
        x += w;
        p.line_segment(
            [Pos2::new(x, rect.top() + 3.0), Pos2::new(x, rect.bottom() - 3.0)],
            Stroke::new(1.0, theme::BORDER_LIGHT()),
        );
    }
    resize_handles(ui, id, rect.left(), rect.top(), rect.bottom(), widths);
    rect
}

/// One row of widgets laid out in the given column widths. `cell` is called
/// once per column with a child ui clipped to that column. Returns the row rect.
pub fn row(
    ui: &mut Ui,
    id: Id,
    widths: &[f32],
    height: f32,
    mut cell: impl FnMut(&mut Ui, usize),
) -> Rect {
    let total: f32 = widths.iter().sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total.max(ui.available_width()), height), Sense::hover());
    let mut x = rect.left();
    for (i, w) in widths.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*w, height));
        x += w;
        if !ui.is_rect_visible(r) {
            continue;
        }
        let inner = r.shrink2(Vec2::new(3.0, 1.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(id.with(i))
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.set_clip_rect(r.intersect(ui.clip_rect()));
        cell(&mut child, i);
    }
    rect
}

/// Read-only table of text with fitted, resizable columns, striped rows and
/// an optional right-click menu per cell (`menu(ui, row, col)`).
pub fn text_table(
    ui: &mut Ui,
    id: Id,
    headers: &[String],
    rows: &[Vec<String>],
    size: f32,
    mut menu: Option<&mut dyn FnMut(&mut Ui, usize, usize)>,
) {
    let auto: Vec<f32> = (0..headers.len())
        .map(|c| {
            fit(
                ui,
                &headers[c],
                size,
                rows.iter().map(|r| r.get(c).map(|s| s.as_str()).unwrap_or("")),
                size,
                16.0,
                MIN_W + 8.0,
            )
        })
        .collect();
    let mut w = widths(ui, id, &auto);
    let titles: Vec<&str> = headers.iter().map(|s| s.as_str()).collect();
    header(ui, id, &titles, &mut w, 22.0, size);
    let row_h = (size + 9.0).max(18.0);
    let total: f32 = w.iter().sum();
    for (ri, r) in rows.iter().enumerate() {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(total.max(ui.available_width()), row_h), Sense::hover());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        if ri % 2 == 1 {
            ui.painter().rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
        }
        let mut x = rect.left();
        for (c, cw) in w.iter().enumerate() {
            let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*cw, row_h));
            x += cw;
            let text = r.get(c).map(|s| s.as_str()).unwrap_or("");
            // Single line: newlines would overflow the row.
            let shown: std::borrow::Cow<str> = if text.contains('\n') {
                text.replace(['\r', '\n'], " ").into()
            } else {
                text.into()
            };
            ui.painter().with_clip_rect(cell.shrink(1.0).intersect(ui.clip_rect())).text(
                Pos2::new(cell.left() + 6.0, cell.center().y),
                egui::Align2::LEFT_CENTER,
                shown,
                FontId::proportional(size),
                theme::TEXT_PRIMARY(),
            );
            if let Some(m) = menu.as_deref_mut() {
                let resp = ui.interact(cell, id.with(("cell", ri, c)), Sense::click());
                resp.context_menu(|ui| m(ui, ri, c));
            }
        }
    }
}
