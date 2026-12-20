//! Editable grid for table data: view rows, edit cells, add / remove rows,
//! and the right-click menu of a cell.

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::db::{Dialect, RowOp};
use crate::models::TableDataPage;
use crate::ui::{columns, theme};
use egui::{Key, Modifiers, Pos2, Rect, ScrollArea, Sense, Stroke, Vec2};
use std::collections::BTreeSet;

pub struct GridRow {
    pub orig: Vec<Option<String>>,
    pub cur: Vec<Option<String>>,
    pub touched: Vec<bool>,
    pub is_new: bool,
    pub removed: bool,
    /// Position the row arrived in (to undo a local sort).
    pub seq: usize,
}

impl GridRow {
    fn is_changed(&self) -> bool {
        self.is_new || self.removed || self.cur != self.orig
    }
}

struct EditState {
    row: usize,
    col: usize,
    text: String,
    focused_once: bool,
}

pub struct DataGrid {
    pub columns: Vec<String>,
    pub readonly: Vec<bool>,
    pub pk_cols: Vec<usize>,
    pub rows: Vec<GridRow>,
    pub total_rows: u64,
    col_widths: Vec<f32>,
    /// Widths fitted to the titles and the loaded values, computed on the first frame.
    auto_widths: Option<Vec<f32>>,
    /// Cursor (active cell): row and column.
    pub sel_row: Option<usize>,
    pub sel_col: Option<usize>,
    /// Start of a Shift range (cell, row or column selection).
    anchor: (usize, usize),
    /// Selected cells as (row, column). Empty means just the cursor.
    selected: BTreeSet<(usize, usize)>,
    /// Bring the cursor into view on the next frame.
    scroll_to_cursor: bool,
    /// Last scroll offsets and viewport sizes, for keyboard scrolling.
    v_offset: f32,
    view_h: f32,
    h_offset: f32,
    view_w: f32,
    /// No widget had the keyboard at the end of the last frame.
    focus_was_free: bool,
    editing: Option<EditState>,
    /// PostgreSQL quoting instead of MySQL.
    /// SQL flavour of the grid's connection (quoting and literals).
    pub pg: Dialect,
    /// Result of a query: read only, sorted here (not by the server),
    /// no table behind it.
    pub local: bool,
    /// Connection in read-only mode: rows can be selected, copied, sorted
    /// and filtered, but not changed.
    pub locked: bool,
    /// Form view: columns shown as a text area (long or multi-line values).
    form_multiline: Option<Vec<bool>>,
}

/// Things the grid asks its owner (the data tab) to do.
pub enum GridAction {
    SetOrder(String),
    AddFilter(String),
    ClearSortAndFilter,
    Refresh,
    Status(String),
}

fn dialect(pg: Dialect) -> Dialect {
    pg
}

fn q(pg: Dialect, ident: &str) -> String {
    dialect(pg).q(ident)
}

fn literal(pg: Dialect, v: &Option<String>) -> String {
    dialect(pg).lit(v.as_deref())
}

/// Random version-4 UUID built from the standard library's randomly seeded hasher.
pub fn generate_uuid() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut parts = [0u64; 2];
    for (i, p) in parts.iter_mut().enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_usize(i);
        h.write_u32(std::process::id());
        *p = h.finish();
    }
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&parts[0].to_le_bytes());
    b[8..].copy_from_slice(&parts[1].to_le_bytes());
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

impl DataGrid {
    pub fn from_page(page: TableDataPage) -> Self {
        let n = page.columns.len();
        let col_widths = vec![100.0; n];
        let rows = page
            .rows
            .into_iter()
            .enumerate()
            .map(|(seq, r)| GridRow {
                cur: r.clone(),
                orig: r,
                touched: vec![false; n],
                is_new: false,
                removed: false,
                seq,
            })
            .collect();
        Self {
            columns: page.columns,
            readonly: page.readonly,
            pk_cols: page.pk_cols,
            rows,
            total_rows: page.total_rows,
            col_widths,
            auto_widths: None,
            sel_row: None,
            sel_col: None,
            anchor: (0, 0),
            selected: BTreeSet::new(),
            scroll_to_cursor: false,
            v_offset: 0.0,
            view_h: 0.0,
            h_offset: 0.0,
            view_w: 0.0,
            focus_was_free: true,
            editing: None,
            pg: Dialect::My,
            local: false,
            locked: false,
            form_multiline: None,
        }
    }

    /// Puts the cursor on a row (first column kept), clamped to the rows there are.
    pub fn go_to_row(&mut self, r: usize) {
        let c = self.sel_col.unwrap_or(0);
        self.set_cursor(r, c, false);
    }

    /// Form view: the record under the cursor, one field per line; long
    /// texts in a text area with its own scroll.
    pub fn show_form(&mut self, ui: &mut egui::Ui, id_salt: usize) {
        let (nr, nc) = (self.rows.len(), self.columns.len());
        if nr == 0 || nc == 0 {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(tr("No hay registros en esta página.")).color(theme::TEXT_MUTED()));
            return;
        }
        let r = match self.sel_row {
            Some(r) if r < nr => r,
            _ => {
                self.go_to_row(0);
                0
            }
        };
        if self.form_multiline.is_none() {
            let ml = (0..nc)
                .map(|c| {
                    self.rows.iter().any(|row| {
                        row.orig[c].as_deref().is_some_and(|v| v.contains('\n') || v.chars().count() > 120)
                    })
                })
                .collect();
            self.form_multiline = Some(ml);
        }
        let multiline = self.form_multiline.clone().unwrap_or_default();
        let label_w = self
            .columns
            .iter()
            .map(|c| columns::text_w(ui, c, 12.5))
            .fold(60.0_f32, f32::max)
            .min(320.0)
            + 16.0;
        let removed = self.rows[r].removed;
        let mut set_req: Option<(usize, Option<String>)> = None;
        ScrollArea::vertical()
            .id_salt(("form_view", id_salt))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.0);
                for c in 0..nc {
                    let value = self.rows[r].cur[c].clone();
                    let editable = !self.locked && !self.readonly[c] && !removed;
                    // Read-only connection: the value can still be selected and copied.
                    let view_only = self.locked && !removed;
                    let modified = !self.rows[r].is_new && self.rows[r].cur[c] != self.rows[r].orig[c];
                    ui.horizontal_top(|ui| {
                        ui.add_space(6.0);
                        let (lr, _) = ui.allocate_exact_size(Vec2::new(label_w, 24.0), Sense::hover());
                        ui.painter().with_clip_rect(lr).text(
                            Pos2::new(lr.left(), lr.center().y),
                            egui::Align2::LEFT_CENTER,
                            &self.columns[c],
                            egui::FontId::proportional(12.5),
                            if self.pk_cols.contains(&c) { theme::ACCENT_BLUE() } else { theme::TEXT_PRIMARY() },
                        );
                        let w = (ui.available_width() - 12.0).max(120.0);
                        let mut text = value.clone().unwrap_or_default();
                        let hint = if value.is_none() { tr("(Null)") } else { "" };
                        let resp = if multiline[c] {
                            ScrollArea::vertical()
                                .id_salt(("form_area", id_salt, c))
                                .max_height(130.0)
                                .min_scrolled_height(90.0)
                                .show(ui, |ui| {
                                    if view_only {
                                        return ui.add(
                                            egui::TextEdit::multiline(&mut text.as_str())
                                                .id(egui::Id::new(("form_field", id_salt, c)))
                                                .desired_width(w - 16.0)
                                                .desired_rows(5)
                                                .hint_text(theme::hint(hint)),
                                        );
                                    }
                                    ui.add_enabled(
                                        editable,
                                        egui::TextEdit::multiline(&mut text)
                                            .id(egui::Id::new(("form_field", id_salt, c)))
                                            .desired_width(w - 16.0)
                                            .desired_rows(5)
                                            .hint_text(theme::hint(hint)),
                                    )
                                })
                                .inner
                        } else if view_only {
                            ui.add(
                                egui::TextEdit::singleline(&mut text.as_str())
                                    .id(egui::Id::new(("form_field", id_salt, c)))
                                    .desired_width(w)
                                    .hint_text(theme::hint(hint)),
                            )
                        } else {
                            ui.add_enabled(
                                editable,
                                egui::TextEdit::singleline(&mut text)
                                    .id(egui::Id::new(("form_field", id_salt, c)))
                                    .desired_width(w)
                                    .hint_text(theme::hint(hint)),
                            )
                        };
                        if modified {
                            ui.painter().rect_stroke(resp.rect.expand(1.0), 2.0, Stroke::new(1.0, theme::rgb(214, 160, 30)));
                        }
                        if resp.changed() {
                            set_req = Some((c, Some(text)));
                        }
                        resp.context_menu(|ui| {
                            ui.set_min_width(200.0);
                            if ui.add_enabled(editable, egui::Button::new(tr("Configurar para Vacío"))).clicked() {
                                set_req = Some((c, Some(String::new())));
                                ui.close_menu();
                            }
                            if ui.add_enabled(editable, egui::Button::new(tr("Configurar para NULL"))).clicked() {
                                set_req = Some((c, None));
                                ui.close_menu();
                            }
                            if ui.add_enabled(editable, egui::Button::new(tr("Generar UUID"))).clicked() {
                                set_req = Some((c, Some(generate_uuid())));
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button(tr("Copiar valor")).clicked() {
                                ui.ctx().copy_text(value.clone().unwrap_or_default());
                                ui.close_menu();
                            }
                            if ui.button(tr("Copiar nombre de campo")).clicked() {
                                ui.ctx().copy_text(self.columns[c].clone());
                                ui.close_menu();
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
                if removed {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(tr("Registro marcado para eliminar: aplica (✓) o descarta (✕) los cambios."))
                            .color(theme::rgb(168, 34, 34)),
                    );
                }
            });
        if let Some((c, v)) = set_req {
            self.set_cell(r, c, v);
        }
    }

    /// Read-only grid for the rows of a query.
    pub fn from_result(columns: Vec<String>, rows: Vec<Vec<Option<String>>>, pg: Dialect) -> Self {
        let n = columns.len();
        let total_rows = rows.len() as u64;
        let mut g = Self::from_page(TableDataPage {
            columns,
            rows,
            pk_cols: Vec::new(),
            readonly: vec![true; n],
            total_rows,
        });
        g.pg = pg;
        g.local = true;
        g
    }

    /// Sort key of a column in the order text: its quoted name, or (local
    /// grids, whose names may repeat) its position.
    fn order_key(&self, c: usize) -> String {
        if self.local {
            format!("#{c}")
        } else {
            q(self.pg, &self.columns[c])
        }
    }

    /// Sorts the rows here: `order` is "#col ASC" / "#col DESC" as the grid
    /// asks for it, or empty for the order they arrived in.
    pub fn sort_local(&mut self, order: &str) {
        let parsed = order
            .strip_prefix('#')
            .and_then(|r| r.split_once(' '))
            .and_then(|(c, dir)| Some((c.parse::<usize>().ok()?, dir.eq_ignore_ascii_case("DESC"))));
        match parsed {
            Some((c, desc)) if c < self.columns.len() => {
                self.rows.sort_by(|a, b| {
                    let o = compare_values(&a.cur[c], &b.cur[c]);
                    let o = if desc { o.reverse() } else { o };
                    o.then(a.seq.cmp(&b.seq))
                });
            }
            _ => self.rows.sort_by_key(|r| r.seq),
        }
        self.editing = None;
        self.clear_selection();
    }

    /// Rows as shown (current order), for exporting.
    pub fn shown_rows(&self) -> Vec<Vec<Option<String>>> {
        self.rows.iter().filter(|r| !r.removed).map(|r| r.cur.clone()).collect()
    }

    pub fn is_dirty(&self) -> bool {
        self.rows.iter().any(|r| r.is_changed())
    }

    pub fn add_row(&mut self) {
        if self.locked {
            return;
        }
        let n = self.columns.len();
        self.rows.push(GridRow {
            orig: vec![None; n],
            cur: vec![None; n],
            touched: vec![false; n],
            is_new: true,
            removed: false,
            seq: self.rows.len(),
        });
        self.set_cursor(self.rows.len() - 1, 0, false);
    }

    /// Marks the selected rows for removal, or restores them (new rows are simply dropped).
    pub fn remove_selected(&mut self) {
        let rows = self.selected_rows();
        self.remove_rows(&rows);
    }

    fn remove_rows(&mut self, rows: &[usize]) {
        if self.locked {
            return;
        }
        let rows: Vec<usize> = rows.iter().copied().filter(|r| *r < self.rows.len()).collect();
        if rows.is_empty() {
            return;
        }
        // Restore when all are already marked, otherwise mark them all.
        let restore = rows.iter().all(|r| self.rows[*r].removed || self.rows[*r].is_new);
        let mut dropped = false;
        for &r in rows.iter().rev() {
            if self.rows[r].is_new {
                self.rows.remove(r);
                dropped = true;
            } else {
                self.rows[r].removed = !restore;
            }
        }
        if dropped {
            self.clear_selection();
        }
    }

    fn clear_selection(&mut self) {
        self.sel_row = None;
        self.sel_col = None;
        self.selected.clear();
        self.anchor = (0, 0);
    }

    /// Rows with a selected cell (or the cursor's row), ascending.
    fn selected_rows(&self) -> Vec<usize> {
        let mut rows: BTreeSet<usize> = self.selected.iter().map(|(r, _)| *r).collect();
        if let Some(r) = self.sel_row {
            rows.insert(r);
        }
        rows.into_iter().collect()
    }

    fn is_selected(&self, r: usize, c: usize) -> bool {
        self.selected.contains(&(r, c)) || (self.sel_row == Some(r) && self.sel_col == Some(c))
    }

    fn row_fully_selected(&self, r: usize) -> bool {
        let n = self.columns.len();
        n > 0 && self.selected.range((r, 0)..=(r, n - 1)).count() == n
    }

    fn cells_between(a: (usize, usize), b: (usize, usize)) -> impl Iterator<Item = (usize, usize)> {
        let (r0, r1) = (a.0.min(b.0), a.0.max(b.0));
        let (c0, c1) = (a.1.min(b.1), a.1.max(b.1));
        (r0..=r1).flat_map(move |r| (c0..=c1).map(move |c| (r, c)))
    }

    /// Moves the cursor to (r, c). With `extend` the selection becomes the
    /// rectangle from the anchor to it (Shift); otherwise just that cell.
    fn set_cursor(&mut self, r: usize, c: usize, extend: bool) {
        if self.rows.is_empty() || self.columns.is_empty() {
            return;
        }
        let r = r.min(self.rows.len() - 1);
        let c = c.min(self.columns.len() - 1);
        if extend {
            self.selected = Self::cells_between(self.anchor, (r, c)).collect();
        } else {
            self.anchor = (r, c);
            self.selected = BTreeSet::from([(r, c)]);
        }
        self.sel_row = Some(r);
        self.sel_col = Some(c);
        self.scroll_to_cursor = true;
    }

    /// Click on a cell: plain selects it, Shift the range from the anchor,
    /// Ctrl adds or removes it.
    fn click_cell(&mut self, r: usize, c: usize, mods: Modifiers) {
        if mods.shift {
            let range: Vec<_> = Self::cells_between(self.anchor, (r, c)).collect();
            if !mods.command {
                self.selected.clear();
            }
            self.selected.extend(range);
        } else if mods.command {
            if !self.selected.remove(&(r, c)) {
                self.selected.insert((r, c));
            }
            self.anchor = (r, c);
        } else {
            self.anchor = (r, c);
            self.selected = BTreeSet::from([(r, c)]);
        }
        self.sel_row = Some(r);
        self.sel_col = Some(c);
    }

    /// Click on a row number: the whole row; Shift a range of rows, Ctrl adds / removes it.
    fn click_row(&mut self, r: usize, mods: Modifiers) {
        let n = self.columns.len();
        if n == 0 {
            return;
        }
        let rows: Vec<usize> = if mods.shift {
            (self.anchor.0.min(r)..=self.anchor.0.max(r)).collect()
        } else {
            vec![r]
        };
        if mods.command && !mods.shift && self.row_fully_selected(r) {
            for c in 0..n {
                self.selected.remove(&(r, c));
            }
        } else {
            if !mods.command {
                self.selected.clear();
            }
            for rr in rows {
                self.selected.extend((0..n).map(|c| (rr, c)));
            }
        }
        if !mods.shift {
            self.anchor = (r, 0);
        }
        self.sel_row = Some(r);
        self.sel_col = Some(self.sel_col.unwrap_or(0).min(n - 1));
    }

    /// Ctrl / Shift + click on a column title: the whole column(s).
    fn click_column(&mut self, c: usize, mods: Modifiers) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let cols: Vec<usize> = if mods.shift {
            (self.anchor.1.min(c)..=self.anchor.1.max(c)).collect()
        } else {
            vec![c]
        };
        let full = (0..n).all(|r| self.selected.contains(&(r, c)));
        if mods.command && !mods.shift && full {
            for r in 0..n {
                self.selected.remove(&(r, c));
            }
        } else {
            if !mods.command {
                self.selected.clear();
            }
            for cc in cols {
                self.selected.extend((0..n).map(|r| (r, cc)));
            }
        }
        if !mods.shift {
            self.anchor = (0, c);
        }
        self.sel_col = Some(c);
        self.sel_row = Some(self.sel_row.unwrap_or(0).min(n - 1));
    }

    fn select_all(&mut self) {
        let (nr, nc) = (self.rows.len(), self.columns.len());
        if nr == 0 || nc == 0 {
            return;
        }
        self.selected = Self::cells_between((0, 0), (nr - 1, nc - 1)).collect();
        if self.sel_row.is_none() {
            self.sel_row = Some(0);
            self.sel_col = Some(0);
        }
    }

    /// Text of the selected cells: the cells of a row separated by a space,
    /// one line per row. Just the cursor's cell when nothing else is selected.
    fn selection_text(&self) -> Option<String> {
        let cells: Vec<(usize, usize)> = if self.selected.is_empty() {
            vec![(self.sel_row?, self.sel_col?)]
        } else {
            self.selected.iter().copied().collect()
        };
        let mut lines: Vec<String> = Vec::new();
        let mut cur_row = usize::MAX;
        for (r, c) in cells {
            let Some(v) = self.rows.get(r).and_then(|row| row.cur.get(c)) else { continue };
            let v = v.clone().unwrap_or_else(|| "NULL".to_string());
            if r == cur_row {
                if let Some(l) = lines.last_mut() {
                    l.push(' ');
                    l.push_str(&v);
                }
            } else {
                lines.push(v);
                cur_row = r;
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    pub fn discard(&mut self) {
        self.rows.retain(|r| !r.is_new);
        for r in &mut self.rows {
            r.removed = false;
            r.cur = r.orig.clone();
            r.touched.iter_mut().for_each(|t| *t = false);
        }
        self.editing = None;
        self.clear_selection();
    }

    fn set_cell(&mut self, r: usize, c: usize, val: Option<String>) {
        if self.locked || self.readonly.get(c).copied().unwrap_or(false) {
            return;
        }
        if let Some(row) = self.rows.get_mut(r) {
            if row.removed {
                return;
            }
            row.cur[c] = val;
            row.touched[c] = true;
        }
    }

    fn key_for(&self, row: &GridRow) -> Vec<(String, Option<String>)> {
        let cols: Vec<usize> = if self.pk_cols.is_empty() {
            (0..self.columns.len())
                .filter(|i| !self.readonly[*i])
                .collect()
        } else {
            self.pk_cols.clone()
        };
        cols.into_iter()
            .map(|i| (self.columns[i].clone(), row.orig[i].clone()))
            .collect()
    }

    pub fn pending_ops(&self) -> Vec<RowOp> {
        let mut ops = Vec::new();
        for row in &self.rows {
            if row.is_new {
                if row.removed {
                    continue;
                }
                let vals = (0..self.columns.len())
                    .filter(|i| row.touched[*i])
                    .map(|i| (self.columns[i].clone(), row.cur[i].clone()))
                    .collect();
                ops.push(RowOp::Insert(vals));
            } else if row.removed {
                ops.push(RowOp::Remove {
                    key: self.key_for(row),
                });
            } else if row.cur != row.orig {
                let set = (0..self.columns.len())
                    .filter(|i| row.cur[*i] != row.orig[*i])
                    .map(|i| (self.columns[i].clone(), row.cur[i].clone()))
                    .collect();
                ops.push(RowOp::Update {
                    set,
                    key: self.key_for(row),
                });
            }
        }
        ops
    }

    fn row_as_insert(&self, r: usize, table: &str) -> String {
        let pg = self.pg;
        let row = &self.rows[r];
        let cols: Vec<String> = self.columns.iter().map(|c| q(pg, c)).collect();
        let vals: Vec<String> = row.cur.iter().map(|v| literal(pg, v)).collect();
        format!(
            "INSERT INTO {} ({}) VALUES ({});",
            dialect_table(pg, table),
            cols.join(", "),
            vals.join(", ")
        )
    }

    fn row_as_update(&self, r: usize, table: &str) -> String {
        let pg = self.pg;
        let row = &self.rows[r];
        let sets: Vec<String> = self
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{} = {}", q(pg, c), literal(pg, &row.cur[i])))
            .collect();
        let wh: Vec<String> = self
            .key_for(row)
            .iter()
            .map(|(c, v)| match v {
                None => format!("{} IS NULL", q(pg, c)),
                Some(_) => format!("{} = {}", q(pg, c), literal(pg, v)),
            })
            .collect();
        format!(
            "UPDATE {} SET {} WHERE {};",
            dialect_table(pg, table),
            sets.join(", "),
            wh.join(" AND ")
        )
    }

    fn row_as_tsv(&self, r: usize) -> String {
        self.rows[r]
            .cur
            .iter()
            .map(|v| v.clone().unwrap_or_else(|| "NULL".to_string()))
            .collect::<Vec<_>>()
            .join("\t")
    }

    pub fn selection_label(&self) -> String {
        if self.selected.len() > 1 {
            let rows = self.selected_rows();
            if rows.iter().all(|r| self.row_fully_selected(*r)) {
                return match rows.len() {
                    1 => tr("1 fila seleccionada").to_string(),
                    n => tf!("{} filas seleccionadas", n),
                };
            }
            return tf!("{} celdas seleccionadas", self.selected.len());
        }
        match self.sel_row {
            Some(_) => tr("1 fila seleccionada").to_string(),
            None => String::new(),
        }
    }

    /// Keyboard of the grid when it has it (no text field focused, not editing):
    /// arrows, Shift+arrows, Ctrl+arrows, Home / End, Ctrl+Home / Ctrl+End,
    /// page keys, Tab / Shift+Tab, F2 or Enter to edit, Escape, Ctrl+A,
    /// Ctrl+C and Ctrl+V. Returns the cell to start editing.
    fn handle_keys(&mut self, ui: &egui::Ui, row_pitch: f32, clipboard: &mut Option<String>) -> Option<(usize, usize)> {
        let (nr, nc) = (self.rows.len(), self.columns.len());
        if nr == 0 || nc == 0 {
            return None;
        }
        let (mods, keys, copy, paste) = ui.input(|i| {
            let keys: Vec<Key> = [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::ArrowLeft,
                Key::ArrowRight,
                Key::Home,
                Key::End,
                Key::PageUp,
                Key::PageDown,
                Key::Tab,
                Key::F2,
                Key::Enter,
                Key::Escape,
                Key::A,
            ]
            .into_iter()
            .filter(|k| i.key_pressed(*k))
            .collect();
            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
            let paste = i.events.iter().find_map(|e| match e {
                egui::Event::Paste(t) => Some(t.clone()),
                _ => None,
            });
            (i.modifiers, keys, copy, paste)
        });
        let ctrl = mods.command;
        let shift = mods.shift;
        let (r, c) = match (self.sel_row, self.sel_col) {
            (Some(r), Some(c)) => (r.min(nr - 1), c.min(nc - 1)),
            (Some(r), None) => (r.min(nr - 1), 0),
            _ => {
                // First key on a grid without a cursor: start at the first cell.
                if keys.iter().any(|k| !matches!(k, Key::Escape | Key::A)) {
                    self.set_cursor(0, 0, false);
                }
                return None;
            }
        };
        let page = ((self.view_h / row_pitch).floor() as usize).max(1);
        let mut edit = None;
        for key in keys {
            match key {
                Key::ArrowUp => self.set_cursor(if ctrl { 0 } else { r.saturating_sub(1) }, c, shift),
                Key::ArrowDown => self.set_cursor(if ctrl { nr - 1 } else { r + 1 }, c, shift),
                Key::ArrowLeft => self.set_cursor(r, if ctrl { 0 } else { c.saturating_sub(1) }, shift),
                Key::ArrowRight => self.set_cursor(r, if ctrl { nc - 1 } else { c + 1 }, shift),
                Key::Home if ctrl => self.set_cursor(0, 0, shift),
                Key::End if ctrl => self.set_cursor(nr - 1, nc - 1, shift),
                Key::Home => self.set_cursor(r, 0, shift),
                Key::End => self.set_cursor(r, nc - 1, shift),
                Key::PageUp => self.set_cursor(r.saturating_sub(page), c, shift),
                Key::PageDown => self.set_cursor(r + page, c, shift),
                Key::Tab => {
                    let (r2, c2) = step_cell(r, c, nr, nc, !shift);
                    self.set_cursor(r2, c2, false);
                }
                Key::F2 | Key::Enter if !ctrl => edit = Some((r, c)),
                Key::Escape => self.set_cursor(r, c, false),
                Key::A if ctrl => self.select_all(),
                _ => {}
            }
        }
        if copy {
            if let Some(t) = self.selection_text() {
                ui.ctx().copy_text(t.clone());
                *clipboard = Some(t);
            }
        }
        if let Some(t) = paste {
            // A single value pasted into the cursor's cell.
            let t = t.trim_end_matches(['\r', '\n']).to_string();
            self.set_cell(r, c, Some(t));
        }
        edit
    }

    /// Scroll offsets that bring the cursor's cell into view.
    fn cursor_scroll(&self, row_pitch: f32, num_w: f32) -> (Option<f32>, Option<f32>) {
        let (Some(r), Some(c)) = (self.sel_row, self.sel_col) else {
            return (None, None);
        };
        let top = r as f32 * row_pitch;
        let v = if top < self.v_offset {
            Some(top)
        } else if self.view_h > 0.0 && top + row_pitch > self.v_offset + self.view_h {
            Some(top + row_pitch - self.view_h)
        } else {
            None
        };
        let left = num_w + self.col_widths[..c.min(self.col_widths.len())].iter().sum::<f32>();
        let right = left + self.col_widths.get(c).copied().unwrap_or(0.0);
        let h = if left - num_w < self.h_offset {
            Some(left - num_w)
        } else if self.view_w > 0.0 && right > self.h_offset + self.view_w {
            Some(right - self.view_w)
        } else {
            None
        };
        (v, h)
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id_salt: usize,
        table: &str,
        current_order: &str,
        clipboard: &mut Option<String>,
        keyboard: bool,
    ) -> Vec<GridAction> {
        let mut actions = Vec::new();
        let pg = self.pg;
        let locked = self.locked;
        let row_h = 22.0;
        let hdr_h = 24.0;
        let num_w = 44.0;
        let font = egui::FontId::proportional(12.0);
        if self.auto_widths.is_none() {
            let auto: Vec<f32> = (0..self.columns.len())
                .map(|c| {
                    // Room for the key marker and the sort arrow next to the title.
                    let extra = if self.pk_cols.contains(&c) { 12.0 } else { 0.0 } + 16.0;
                    let title = columns::text_w(ui, &self.columns[c], 12.0) + extra;
                    let cells = columns::fit(
                        ui,
                        "",
                        12.0,
                        self.rows.iter().map(|r| match &r.orig[c] {
                            None => tr("(Null)"),
                            Some(s) => s.lines().next().unwrap_or(""),
                        }),
                        12.0,
                        14.0,
                        columns::MIN_W + 12.0,
                    );
                    cells.max((title + 12.0).min(columns::MAX_AUTO_W))
                })
                .collect();
            self.auto_widths = Some(auto);
        }
        let cols_id = egui::Id::new(("data_grid_cols", table.to_string(), self.columns.clone()));
        self.col_widths = columns::widths(ui, cols_id, self.auto_widths.as_deref().unwrap_or(&[]));
        let total_w: f32 = num_w + self.col_widths.iter().sum::<f32>();
        let n_rows = self.rows.len();
        let row_pitch = row_h + ui.spacing().item_spacing.y;
        // Cells must not take the keyboard focus (egui would move it around
        // with the arrows and Tab): the grid handles those keys itself.
        let cell_sense = Sense { click: true, drag: false, focusable: false };

        // Requests collected while drawing, applied afterwards.
        let mut start_edit: Option<(usize, usize)> = None;
        let mut set_req: Option<(usize, usize, Option<String>)> = None;
        let mut remove_req: Option<usize> = None;
        // After an edit closed with Tab / arrows: where the cursor goes.
        let mut move_req: Option<(usize, usize)> = None;
        let mut copy_req = false;

        if keyboard && self.editing.is_none() {
            let focused = ui.ctx().memory(|m| m.focused());
            let tab = ui.input(|i| i.key_pressed(Key::Tab));
            if tab && self.focus_was_free && focused.is_some() && self.sel_row.is_some() {
                // egui gave Tab to the first focusable widget: keep it in the grid.
                ui.ctx().memory_mut(|m| m.stop_text_input());
            }
            // Only when nothing had the keyboard last frame either: the Enter
            // that closes the WHERE box must not also open a cell editor.
            if self.focus_was_free && ui.ctx().memory(|m| m.focused()).is_none() {
                start_edit = self.handle_keys(ui, row_pitch, clipboard);
            }
        }
        let (v_scroll, h_scroll) = if std::mem::take(&mut self.scroll_to_cursor) {
            self.cursor_scroll(row_pitch, num_w)
        } else {
            (None, None)
        };

        let mut h_area = ScrollArea::horizontal()
            .id_salt(("grid_h", id_salt))
            .auto_shrink([false, false]);
        if let Some(x) = h_scroll {
            h_area = h_area.horizontal_scroll_offset(x.max(0.0));
        }
        let h_out = h_area.show(ui, |ui| {
                let width = total_w.max(ui.available_width());
                // Header
                let (hdr, _) = ui.allocate_exact_size(Vec2::new(width, hdr_h), Sense::hover());
                ui.painter().rect_filled(hdr, 0.0, theme::BG_HEADER());
                ui.painter().line_segment(
                    [hdr.left_bottom(), hdr.right_bottom()],
                    Stroke::new(1.0, theme::BORDER_LIGHT()),
                );
                let mut x = hdr.left() + num_w;
                let mut col_click: Option<(usize, Modifiers)> = None;
                for (c, w) in self.col_widths.iter().enumerate() {
                    let cell = Rect::from_min_size(Pos2::new(x, hdr.top()), Vec2::new(*w, hdr_h));
                    let resp = ui.interact(cell, ui.id().with(("hdr", id_salt, c)), cell_sense);
                    if resp.hovered() {
                        ui.painter().rect_filled(cell, 0.0, theme::rgb(236, 240, 245));
                    }
                    let name = &self.columns[c];
                    let key = self.order_key(c);
                    let asc = format!("{key} ASC");
                    let desc = format!("{key} DESC");
                    let label = name.clone();
                    let mut tx = cell.left() + 6.0;
                    if self.pk_cols.contains(&c) {
                        // Primary key marker
                        let kc = Pos2::new(cell.left() + 9.0, cell.center().y);
                        ui.painter().circle_stroke(kc, 3.0, Stroke::new(1.5, theme::rgb(214, 160, 30)));
                        ui.painter().line_segment(
                            [Pos2::new(kc.x + 3.0, kc.y), Pos2::new(kc.x + 8.0, kc.y)],
                            Stroke::new(1.5, theme::rgb(214, 160, 30)),
                        );
                        tx += 12.0;
                    }
                    if current_order == asc || current_order == desc {
                        let tc = Pos2::new(cell.right() - 10.0, cell.center().y);
                        let pts = if current_order == asc {
                            vec![
                                Pos2::new(tc.x - 4.0, tc.y + 2.5),
                                Pos2::new(tc.x + 4.0, tc.y + 2.5),
                                Pos2::new(tc.x, tc.y - 3.0),
                            ]
                        } else {
                            vec![
                                Pos2::new(tc.x - 4.0, tc.y - 2.5),
                                Pos2::new(tc.x + 4.0, tc.y - 2.5),
                                Pos2::new(tc.x, tc.y + 3.0),
                            ]
                        };
                        ui.painter().add(egui::Shape::convex_polygon(pts, theme::ACCENT_BLUE(), Stroke::NONE));
                    }
                    ui.painter().with_clip_rect(cell.shrink(1.0)).text(
                        Pos2::new(tx, cell.center().y),
                        egui::Align2::LEFT_CENTER,
                        label,
                        font.clone(),
                        theme::TEXT_PRIMARY(),
                    );
                    ui.painter().line_segment(
                        [
                            Pos2::new(cell.right(), cell.top() + 3.0),
                            Pos2::new(cell.right(), cell.bottom() - 3.0),
                        ],
                        Stroke::new(1.0, theme::BORDER_LIGHT()),
                    );
                    if resp.clicked() {
                        let mods = ui.input(|i| i.modifiers);
                        if mods.command || mods.shift {
                            // Ctrl / Shift + click selects the column instead of sorting.
                            col_click = Some((c, mods));
                        } else {
                            actions.push(GridAction::SetOrder(if current_order == asc {
                                desc.clone()
                            } else {
                                asc.clone()
                            }));
                        }
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(200.0);
                        if ui.button(tr("Clasificación Ascendente")).clicked() {
                            actions.push(GridAction::SetOrder(asc.clone()));
                            ui.close_menu();
                        }
                        if ui.button(tr("Clasificación Descendente")).clicked() {
                            actions.push(GridAction::SetOrder(desc.clone()));
                            ui.close_menu();
                        }
                        if ui.button(tr("Eliminar la Clasificación")).clicked() {
                            actions.push(GridAction::SetOrder(String::new()));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button(tr("Copiar nombre de campo")).clicked() {
                            ui.ctx().copy_text(name.clone());
                            ui.close_menu();
                        }
                    });
                    x += w;
                }
                if let Some((c, mods)) = col_click {
                    self.click_column(c, mods);
                }
                columns::resize_handles(
                    ui,
                    cols_id,
                    hdr.left() + num_w,
                    hdr.top(),
                    hdr.bottom(),
                    &mut self.col_widths,
                );

                let mut v_area = ScrollArea::vertical()
                    .id_salt(("grid_v", id_salt))
                    .auto_shrink([false, false]);
                if let Some(y) = v_scroll {
                    v_area = v_area.vertical_scroll_offset(y.max(0.0));
                }
                v_area.show_rows(ui, row_h, n_rows, |ui, range| {
                        for r in range {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
                            let removed = self.rows[r].removed;
                            let is_new = self.rows[r].is_new;
                            let row_selected = self.sel_row == Some(r);
                            let row_full = self.row_fully_selected(r);
                            let bg = if removed {
                                theme::rgb(253, 226, 226)
                            } else if is_new {
                                theme::rgb(230, 247, 232)
                            } else if r % 2 == 1 {
                                theme::rgb(248, 250, 252)
                            } else {
                                theme::BG_PANEL()
                            };
                            ui.painter().rect_filled(rect, 0.0, bg);

                            // Row number / marker cell
                            let num_rect =
                                Rect::from_min_size(rect.min, Vec2::new(num_w, row_h));
                            ui.painter().rect_filled(
                                num_rect,
                                0.0,
                                if row_full { theme::SELECTION_BG() } else { theme::BG_HEADER() },
                            );
                            if row_selected {
                                let tc = Pos2::new(num_rect.right() - 9.0, num_rect.center().y);
                                ui.painter().add(egui::Shape::convex_polygon(
                                    vec![
                                        Pos2::new(tc.x - 3.0, tc.y - 4.5),
                                        Pos2::new(tc.x + 3.5, tc.y),
                                        Pos2::new(tc.x - 3.0, tc.y + 4.5),
                                    ],
                                    theme::TEXT_MUTED(),
                                    Stroke::NONE,
                                ));
                            } else {
                                let marker = if is_new { "*".to_string() } else { (r + 1).to_string() };
                                ui.painter().text(
                                    Pos2::new(num_rect.right() - 6.0, num_rect.center().y),
                                    egui::Align2::RIGHT_CENTER,
                                    marker,
                                    egui::FontId::proportional(11.0),
                                    theme::TEXT_MUTED(),
                                );
                            }
                            let num_resp = ui.interact(
                                num_rect,
                                ui.id().with(("rownum", id_salt, r)),
                                cell_sense,
                            );
                            if num_resp.clicked() {
                                self.click_row(r, ui.input(|i| i.modifiers));
                            } else if num_resp.secondary_clicked() && !row_full {
                                self.click_row(r, Modifiers::NONE);
                            }
                            let local = self.local;
                            num_resp.context_menu(|ui| {
                                ui.set_min_width(220.0);
                                if !local {
                                    if ui
                                        .add_enabled(
                                            !locked,
                                            egui::Button::new(if removed {
                                                tr("Restaurar Registro")
                                            } else {
                                                tr("Eliminar Registro")
                                            }),
                                        )
                                        .on_disabled_hover_text(tr("Deshabilitado en modo Solo lectura"))
                                        .clicked()
                                    {
                                        remove_req = Some(r);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                }
                                if ui.add(egui::Button::new(tr("Copiar")).shortcut_text("Ctrl+C")).clicked() {
                                    copy_req = true;
                                    ui.close_menu();
                                }
                                if ui.button(tr("Copiar fila (tabulaciones)")).clicked() {
                                    ui.ctx().copy_text(self.row_as_tsv(r));
                                    ui.close_menu();
                                }
                                if local {
                                    return;
                                }
                                if ui.button(tr("Copiar como sentencia INSERT")).clicked() {
                                    ui.ctx().copy_text(self.row_as_insert(r, table));
                                    ui.close_menu();
                                }
                                if ui.button(tr("Copiar como sentencia UPDATE")).clicked() {
                                    ui.ctx().copy_text(self.row_as_update(r, table));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button(tr("Actualizar")).clicked() {
                                    actions.push(GridAction::Refresh);
                                    ui.close_menu();
                                }
                            });

                            let mut x = rect.left() + num_w;
                            for c in 0..self.columns.len() {
                                let w = self.col_widths[c];
                                let cell = Rect::from_min_size(
                                    Pos2::new(x, rect.top()),
                                    Vec2::new(w, row_h),
                                );
                                x += w;
                                let modified = {
                                    let row = &self.rows[r];
                                    !row.is_new && row.cur[c] != row.orig[c]
                                };
                                let cursor_cell = row_selected && self.sel_col == Some(c);
                                if modified {
                                    ui.painter().rect_filled(
                                        cell,
                                        0.0,
                                        theme::rgb(255, 243, 196),
                                    );
                                }
                                if self.is_selected(r, c) && !removed {
                                    ui.painter().rect_filled(cell, 0.0, theme::SELECTION_BG());
                                }
                                if cursor_cell {
                                    ui.painter().rect_stroke(
                                        cell.shrink(0.5),
                                        0.0,
                                        Stroke::new(1.5, theme::ACCENT_BLUE()),
                                    );
                                }
                                ui.painter().line_segment(
                                    [cell.right_top(), cell.right_bottom()],
                                    Stroke::new(1.0, theme::rgb(232, 232, 232)),
                                );

                                let is_editing = self
                                    .editing
                                    .as_ref()
                                    .map(|e| e.row == r && e.col == c)
                                    .unwrap_or(false);
                                if is_editing {
                                    continue;
                                }

                                let value = self.rows[r].cur[c].clone();
                                let (text, color) = match &value {
                                    None => (tr("(Null)").to_string(), theme::rgb(160, 160, 160)),
                                    Some(s) => {
                                        let first_line: String =
                                            s.lines().next().unwrap_or("").chars().take(300).collect();
                                        let col = if self.readonly[c] && !self.local {
                                            theme::TEXT_MUTED()
                                        } else {
                                            theme::TEXT_PRIMARY()
                                        };
                                        (first_line, col)
                                    }
                                };
                                ui.painter().with_clip_rect(cell.shrink(1.0)).text(
                                    Pos2::new(cell.left() + 5.0, cell.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    text,
                                    font.clone(),
                                    color,
                                );

                                let resp = ui.interact(
                                    cell,
                                    ui.id().with(("cell", id_salt, r, c)),
                                    cell_sense,
                                );
                                if resp.clicked() {
                                    self.click_cell(r, c, ui.input(|i| i.modifiers));
                                } else if resp.secondary_clicked() {
                                    // A right click inside the selection keeps it (to copy it).
                                    if self.is_selected(r, c) {
                                        self.sel_row = Some(r);
                                        self.sel_col = Some(c);
                                    } else {
                                        self.click_cell(r, c, Modifiers::NONE);
                                    }
                                }
                                if resp.double_clicked() {
                                    start_edit = Some((r, c));
                                }
                                let editable = !self.locked && !self.readonly[c] && !removed;
                                let col_name = self.columns[c].clone();
                                let col_key = self.order_key(c);
                                if self.local {
                                    resp.context_menu(|ui| {
                                        ui.set_min_width(250.0);
                                        if ui.add(egui::Button::new(tr("Copiar")).shortcut_text("Ctrl+C")).clicked() {
                                            copy_req = true;
                                            ui.close_menu();
                                        }
                                        ui.menu_button(tr("Copiar como"), |ui| {
                                            if ui.button(tr("Valores separados por tabulaciones")).clicked() {
                                                ui.ctx().copy_text(self.row_as_tsv(r));
                                                ui.close_menu();
                                            }
                                            if ui.button(tr("Nombre de campo")).clicked() {
                                                ui.ctx().copy_text(col_name.clone());
                                                ui.close_menu();
                                            }
                                        });
                                        ui.separator();
                                        ui.menu_button(tr("Clasificar"), |ui| {
                                            if ui.button(tr("Clasificación Ascendente")).clicked() {
                                                actions.push(GridAction::SetOrder(format!("{col_key} ASC")));
                                                ui.close_menu();
                                            }
                                            if ui.button(tr("Clasificación Descendente")).clicked() {
                                                actions.push(GridAction::SetOrder(format!("{col_key} DESC")));
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui
                                                .add_enabled(!current_order.is_empty(), egui::Button::new(tr("Eliminar la Clasificación")))
                                                .clicked()
                                            {
                                                actions.push(GridAction::SetOrder(String::new()));
                                                ui.close_menu();
                                            }
                                        });
                                    });
                                    continue;
                                }
                                resp.context_menu(|ui| {
                                    ui.set_min_width(250.0);
                                    if ui
                                        .add_enabled(editable, egui::Button::new(tr("Editar valor")))
                                        .clicked()
                                    {
                                        start_edit = Some((r, c));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .add_enabled(
                                            editable,
                                            egui::Button::new(tr("Configurar para Vacío")),
                                        )
                                        .clicked()
                                    {
                                        set_req = Some((r, c, Some(String::new())));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .add_enabled(editable, egui::Button::new(tr("Configurar para NULL")))
                                        .clicked()
                                    {
                                        set_req = Some((r, c, None));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .add_enabled(editable, egui::Button::new(tr("Generar UUID")))
                                        .clicked()
                                    {
                                        set_req = Some((r, c, Some(generate_uuid())));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui
                                        .add_enabled(
                                            !locked,
                                            egui::Button::new(if removed {
                                                tr("Restaurar Registro")
                                            } else {
                                                tr("Eliminar Registro")
                                            }),
                                        )
                                        .on_disabled_hover_text(tr("Deshabilitado en modo Solo lectura"))
                                        .clicked()
                                    {
                                        remove_req = Some(r);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui
                                        .add(egui::Button::new(tr("Copiar")).shortcut_text("Ctrl+C"))
                                        .clicked()
                                    {
                                        // The whole selection (cells separated by a space).
                                        copy_req = true;
                                        ui.close_menu();
                                    }
                                    ui.menu_button(tr("Copiar como"), |ui| {
                                        if ui.button(tr("Sentencia INSERT")).clicked() {
                                            ui.ctx().copy_text(self.row_as_insert(r, table));
                                            ui.close_menu();
                                        }
                                        if ui.button(tr("Sentencia UPDATE")).clicked() {
                                            ui.ctx().copy_text(self.row_as_update(r, table));
                                            ui.close_menu();
                                        }
                                        if ui.button(tr("Valores separados por tabulaciones")).clicked() {
                                            ui.ctx().copy_text(self.row_as_tsv(r));
                                            ui.close_menu();
                                        }
                                        if ui.button(tr("Nombre de campo")).clicked() {
                                            ui.ctx().copy_text(col_name.clone());
                                            ui.close_menu();
                                        }
                                    });
                                    if ui
                                        .add_enabled(
                                            editable && clipboard.is_some(),
                                            egui::Button::new(tr("Pegar")).shortcut_text("Ctrl+V"),
                                        )
                                        .clicked()
                                    {
                                        set_req = Some((r, c, clipboard.clone()));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    ui.menu_button(tr("Clasificar"), |ui| {
                                        if ui.button(tr("Clasificación Ascendente")).clicked() {
                                            actions.push(GridAction::SetOrder(format!(
                                                "{} ASC",
                                                q(pg, &col_name)
                                            )));
                                            ui.close_menu();
                                        }
                                        if ui.button(tr("Clasificación Descendente")).clicked() {
                                            actions.push(GridAction::SetOrder(format!(
                                                "{} DESC",
                                                q(pg, &col_name)
                                            )));
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui
                                            .add_enabled(!current_order.is_empty(), egui::Button::new(tr("Eliminar la Clasificación")))
                                            .clicked()
                                        {
                                            actions.push(GridAction::SetOrder(String::new()));
                                            ui.close_menu();
                                        }
                                    });
                                    ui.menu_button(tr("Filtro"), |ui| {
                                        let shown: String = value
                                            .clone()
                                            .unwrap_or_else(|| "NULL".into())
                                            .chars()
                                            .take(30)
                                            .collect();
                                        match &value {
                                            None => {
                                                if ui.button(tf!("{} es NULL", col_name)).clicked() {
                                                    actions.push(GridAction::AddFilter(format!(
                                                        "{} IS NULL",
                                                        q(pg, &col_name)
                                                    )));
                                                    ui.close_menu();
                                                }
                                                if ui
                                                    .button(tf!("{} no es NULL", col_name))
                                                    .clicked()
                                                {
                                                    actions.push(GridAction::AddFilter(format!(
                                                        "{} IS NOT NULL",
                                                        q(pg, &col_name)
                                                    )));
                                                    ui.close_menu();
                                                }
                                            }
                                            Some(_) => {
                                                if ui.button(format!("{col_name} = {shown}")).clicked() {
                                                    actions.push(GridAction::AddFilter(format!(
                                                        "{} = {}",
                                                        q(pg, &col_name),
                                                        literal(pg, &value)
                                                    )));
                                                    ui.close_menu();
                                                }
                                                if ui.button(format!("{col_name} <> {shown}")).clicked() {
                                                    actions.push(GridAction::AddFilter(format!(
                                                        "{} <> {}",
                                                        q(pg, &col_name),
                                                        literal(pg, &value)
                                                    )));
                                                    ui.close_menu();
                                                }
                                            }
                                        }
                                    });
                                    if ui
                                        .button(tr("Eliminar Toda la Clasificación y los Filtros"))
                                        .clicked()
                                    {
                                        actions.push(GridAction::ClearSortAndFilter);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.add(egui::Button::new(tr("Actualizar")).shortcut_text("F5")).clicked() {
                                        actions.push(GridAction::Refresh);
                                        ui.close_menu();
                                    }
                                });
                            }

                            // Inline editor for the cell being edited in this row.
                            if let Some(mut ed) = self.editing.take() {
                                if ed.row == r {
                                    let mut cx = rect.left() + num_w;
                                    for w in &self.col_widths[..ed.col] {
                                        cx += w;
                                    }
                                    let cell = Rect::from_min_size(
                                        Pos2::new(cx, rect.top()),
                                        Vec2::new(self.col_widths[ed.col].max(120.0), row_h),
                                    );
                                    let resp = ui.put(
                                        cell,
                                        egui::TextEdit::singleline(&mut ed.text)
                                            .id(ui.id().with(("editor", id_salt)))
                                            .margin(Vec2::new(4.0, 2.0))
                                            // Tab stays here: it ends the edit and moves to the next cell.
                                            .lock_focus(true),
                                    );
                                    let nav = if resp.has_focus() && ed.focused_once {
                                        ui.input(|i| {
                                            let (nr, nc) = (self.rows.len(), self.columns.len());
                                            if i.key_pressed(Key::Tab) {
                                                Some(step_cell(ed.row, ed.col, nr, nc, !i.modifiers.shift))
                                            } else if i.key_pressed(Key::ArrowUp) {
                                                Some((ed.row.saturating_sub(1), ed.col))
                                            } else if i.key_pressed(Key::ArrowDown) {
                                                Some(((ed.row + 1).min(nr - 1), ed.col))
                                            } else {
                                                None
                                            }
                                        })
                                    } else {
                                        None
                                    };
                                    if !ed.focused_once {
                                        resp.request_focus();
                                        ed.focused_once = true;
                                        self.editing = Some(ed);
                                    } else if let Some(to) = nav {
                                        // Tab / Shift+Tab / ↑ / ↓: keep the value and move.
                                        let new_val = Some(ed.text.clone());
                                        if self.rows[ed.row].cur[ed.col] != new_val {
                                            set_req = Some((ed.row, ed.col, new_val));
                                        }
                                        ui.memory_mut(|m| m.surrender_focus(resp.id));
                                        move_req = Some(to);
                                    } else if resp.lost_focus() {
                                        let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
                                        if !cancelled {
                                            let new_val = Some(ed.text.clone());
                                            if self.rows[ed.row].cur[ed.col] != new_val {
                                                set_req = Some((ed.row, ed.col, new_val));
                                            }
                                        }
                                    } else {
                                        self.editing = Some(ed);
                                    }
                                } else {
                                    self.editing = Some(ed);
                                }
                            }
                        }
                    })
            });
        let v_out = h_out.inner;
        self.v_offset = v_out.state.offset.y;
        self.view_h = v_out.inner_rect.height();
        self.h_offset = h_out.state.offset.x;
        self.view_w = h_out.inner_rect.width();

        if let Some((r, c, v)) = set_req {
            self.set_cell(r, c, v);
        }
        if let Some((r, c)) = move_req {
            self.set_cursor(r, c, false);
        }
        if copy_req {
            if let Some(t) = self.selection_text() {
                ui.ctx().copy_text(t.clone());
                *clipboard = Some(t);
            }
        }
        if let Some(r) = remove_req {
            // On a row of the selection it applies to all selected rows.
            let rows = self.selected_rows();
            if rows.contains(&r) {
                self.remove_rows(&rows);
            } else {
                self.remove_rows(&[r]);
            }
        }
        if let Some((r, c)) = start_edit.filter(|_| !self.local && !self.locked) {
            if !self.readonly[c] && !self.rows[r].removed {
                if !self.is_selected(r, c) {
                    self.set_cursor(r, c, false);
                }
                self.sel_row = Some(r);
                self.sel_col = Some(c);
                self.editing = Some(EditState {
                    row: r,
                    col: c,
                    text: self.rows[r].cur[c].clone().unwrap_or_default(),
                    focused_once: false,
                });
            } else {
                actions.push(GridAction::Status(
                    tr("Este campo no se puede editar como texto.").to_string(),
                ));
            }
        }
        self.focus_was_free = ui.ctx().memory(|m| m.focused()).is_none();
        actions
    }
}

/// Order of two cell values: NULL first, numbers by value, the rest as text
/// (ignoring case first).
fn compare_values(a: &Option<String>, b: &Option<String>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => match (x.trim().parse::<f64>(), y.trim().parse::<f64>()) {
            (Ok(p), Ok(q)) => p.partial_cmp(&q).unwrap_or(Ordering::Equal),
            _ => x.to_lowercase().cmp(&y.to_lowercase()).then_with(|| x.cmp(y)),
        },
    }
}

/// Next (or previous) cell in reading order, wrapping to the next / previous row.
fn step_cell(r: usize, c: usize, nr: usize, nc: usize, forward: bool) -> (usize, usize) {
    if forward {
        if c + 1 < nc {
            (r, c + 1)
        } else if r + 1 < nr {
            (r + 1, 0)
        } else {
            (r, c)
        }
    } else if c > 0 {
        (r, c - 1)
    } else if r > 0 {
        (r - 1, nc - 1)
    } else {
        (r, c)
    }
}

fn dialect_table(pg: Dialect, table: &str) -> String {
    match pg {
        Dialect::My => q(pg, table),
        _ => pg.table("", table),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> DataGrid {
        let v = |s: &str| Some(s.to_string());
        DataGrid::from_page(TableDataPage {
            columns: vec!["id".into(), "name".into(), "city".into()],
            readonly: vec![false; 3],
            pk_cols: vec![0],
            rows: vec![
                vec![v("1"), v("ana"), v("Lima")],
                vec![v("2"), v("bob"), None],
                vec![v("3"), v("eva"), v("Quito")],
            ],
            total_rows: 3,
        })
    }

    #[test]
    fn copy_selected_cells_space_separated() {
        let mut g = grid();
        g.set_cursor(0, 1, false);
        g.set_cursor(1, 2, true); // Shift: rectangle (0,1)..(1,2)
        assert_eq!(g.selection_text().unwrap(), "ana Lima\nbob NULL");
        let ctrl = Modifiers { command: true, ..Default::default() };
        g.click_cell(0, 1, Modifiers::NONE);
        g.click_cell(2, 0, ctrl);
        assert_eq!(g.selection_text().unwrap(), "ana\n3");
    }

    #[test]
    fn row_and_column_selection() {
        let mut g = grid();
        g.click_row(1, Modifiers::NONE);
        assert_eq!(g.selection_text().unwrap(), "2 bob NULL");
        assert_eq!(g.selection_label(), "1 fila seleccionada");
        g.click_row(2, Modifiers { shift: true, ..Default::default() });
        assert_eq!(g.selected_rows(), vec![1, 2]);
        g.click_column(1, Modifiers { command: true, ..Default::default() });
        g.click_column(1, Modifiers { command: true, ..Default::default() });
        assert!(!g.selected.iter().any(|(_, c)| *c == 1));
    }

    #[test]
    fn tab_wraps_between_rows() {
        assert_eq!(step_cell(0, 2, 3, 3, true), (1, 0));
        assert_eq!(step_cell(1, 0, 3, 3, false), (0, 2));
        assert_eq!(step_cell(2, 2, 3, 3, true), (2, 2));
    }

    #[test]
    fn remove_and_restore_selected_rows() {
        let mut g = grid();
        g.click_row(0, Modifiers::NONE);
        g.click_row(2, Modifiers { command: true, ..Default::default() });
        g.remove_selected();
        assert!(g.rows[0].removed && !g.rows[1].removed && g.rows[2].removed);
        g.remove_selected();
        assert!(!g.rows[0].removed && !g.rows[2].removed);
    }
}
