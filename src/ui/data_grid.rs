//! Editable grid for table data: view rows, edit cells, add / remove rows,
//! and the right-click menu of a cell.

use crate::db::{Dialect, RowOp};
use crate::models::TableDataPage;
use crate::ui::{columns, theme};
use egui::{Key, Pos2, Rect, ScrollArea, Sense, Stroke, Vec2};

pub struct GridRow {
    pub orig: Vec<Option<String>>,
    pub cur: Vec<Option<String>>,
    pub touched: Vec<bool>,
    pub is_new: bool,
    pub removed: bool,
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
    pub sel_row: Option<usize>,
    pub sel_col: Option<usize>,
    editing: Option<EditState>,
    /// PostgreSQL quoting instead of MySQL.
    pub pg: bool,
}

/// Things the grid asks its owner (the data tab) to do.
pub enum GridAction {
    SetOrder(String),
    AddFilter(String),
    ClearSortAndFilter,
    Refresh,
    Status(String),
}

fn dialect(pg: bool) -> Dialect {
    if pg {
        Dialect::Pg
    } else {
        Dialect::My
    }
}

fn q(pg: bool, ident: &str) -> String {
    dialect(pg).q(ident)
}

fn literal(pg: bool, v: &Option<String>) -> String {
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
            .map(|r| GridRow {
                cur: r.clone(),
                orig: r,
                touched: vec![false; n],
                is_new: false,
                removed: false,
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
            editing: None,
            pg: false,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.rows.iter().any(|r| r.is_changed())
    }

    pub fn add_row(&mut self) {
        let n = self.columns.len();
        self.rows.push(GridRow {
            orig: vec![None; n],
            cur: vec![None; n],
            touched: vec![false; n],
            is_new: true,
            removed: false,
        });
        self.sel_row = Some(self.rows.len() - 1);
        self.sel_col = Some(0);
    }

    /// Marks the selected row for removal (new rows are simply dropped).
    pub fn remove_selected(&mut self) {
        let Some(r) = self.sel_row else { return };
        if r >= self.rows.len() {
            return;
        }
        if self.rows[r].is_new {
            self.rows.remove(r);
            self.sel_row = None;
        } else {
            self.rows[r].removed = !self.rows[r].removed;
        }
    }

    pub fn discard(&mut self) {
        self.rows.retain(|r| !r.is_new);
        for r in &mut self.rows {
            r.removed = false;
            r.cur = r.orig.clone();
            r.touched.iter_mut().for_each(|t| *t = false);
        }
        self.editing = None;
    }

    fn set_cell(&mut self, r: usize, c: usize, val: Option<String>) {
        if self.readonly.get(c).copied().unwrap_or(false) {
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
        match self.sel_row {
            Some(_) => "1 fila seleccionada".to_string(),
            None => String::new(),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id_salt: usize,
        table: &str,
        current_order: &str,
        clipboard: &mut Option<String>,
    ) -> Vec<GridAction> {
        let mut actions = Vec::new();
        let pg = self.pg;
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
                            None => "(Null)",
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

        // Requests collected while drawing, applied afterwards.
        let mut start_edit: Option<(usize, usize)> = None;
        let mut set_req: Option<(usize, usize, Option<String>)> = None;
        let mut remove_req: Option<usize> = None;

        ScrollArea::horizontal()
            .id_salt(("grid_h", id_salt))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = total_w.max(ui.available_width());
                // Header
                let (hdr, _) = ui.allocate_exact_size(Vec2::new(width, hdr_h), Sense::hover());
                ui.painter().rect_filled(hdr, 0.0, theme::BG_HEADER());
                ui.painter().line_segment(
                    [hdr.left_bottom(), hdr.right_bottom()],
                    Stroke::new(1.0, theme::BORDER_LIGHT()),
                );
                let mut x = hdr.left() + num_w;
                for (c, w) in self.col_widths.iter().enumerate() {
                    let cell = Rect::from_min_size(Pos2::new(x, hdr.top()), Vec2::new(*w, hdr_h));
                    let resp = ui.interact(cell, ui.id().with(("hdr", id_salt, c)), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(cell, 0.0, theme::rgb(236, 240, 245));
                    }
                    let name = &self.columns[c];
                    let asc = format!("{} ASC", q(pg, name));
                    let desc = format!("{} DESC", q(pg, name));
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
                        actions.push(GridAction::SetOrder(if current_order == asc {
                            desc.clone()
                        } else {
                            asc.clone()
                        }));
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(200.0);
                        if ui.button("Clasificación Ascendente").clicked() {
                            actions.push(GridAction::SetOrder(asc.clone()));
                            ui.close_menu();
                        }
                        if ui.button("Clasificación Descendente").clicked() {
                            actions.push(GridAction::SetOrder(desc.clone()));
                            ui.close_menu();
                        }
                        if ui.button("Eliminar la Clasificación").clicked() {
                            actions.push(GridAction::SetOrder(String::new()));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Copiar nombre de campo").clicked() {
                            ui.ctx().copy_text(name.clone());
                            ui.close_menu();
                        }
                    });
                    x += w;
                }
                columns::resize_handles(
                    ui,
                    cols_id,
                    hdr.left() + num_w,
                    hdr.top(),
                    hdr.bottom(),
                    &mut self.col_widths,
                );

                ScrollArea::vertical()
                    .id_salt(("grid_v", id_salt))
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, n_rows, |ui, range| {
                        for r in range {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
                            let removed = self.rows[r].removed;
                            let is_new = self.rows[r].is_new;
                            let row_selected = self.sel_row == Some(r);
                            let bg = if removed {
                                theme::rgb(253, 226, 226)
                            } else if is_new {
                                theme::rgb(230, 247, 232)
                            } else if row_selected {
                                theme::SELECTION_BG()
                            } else if r % 2 == 1 {
                                theme::rgb(248, 250, 252)
                            } else {
                                theme::BG_PANEL()
                            };
                            ui.painter().rect_filled(rect, 0.0, bg);

                            // Row number / marker cell
                            let num_rect =
                                Rect::from_min_size(rect.min, Vec2::new(num_w, row_h));
                            ui.painter().rect_filled(num_rect, 0.0, theme::BG_HEADER());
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
                                Sense::click(),
                            );
                            if num_resp.clicked() || num_resp.secondary_clicked() {
                                self.sel_row = Some(r);
                                self.sel_col = None;
                            }
                            num_resp.context_menu(|ui| {
                                ui.set_min_width(220.0);
                                if ui
                                    .button(if removed {
                                        "Restaurar Registro"
                                    } else {
                                        "Eliminar Registro"
                                    })
                                    .clicked()
                                {
                                    remove_req = Some(r);
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Copiar fila (tabulaciones)").clicked() {
                                    ui.ctx().copy_text(self.row_as_tsv(r));
                                    ui.close_menu();
                                }
                                if ui.button("Copiar como sentencia INSERT").clicked() {
                                    ui.ctx().copy_text(self.row_as_insert(r, table));
                                    ui.close_menu();
                                }
                                if ui.button("Copiar como sentencia UPDATE").clicked() {
                                    ui.ctx().copy_text(self.row_as_update(r, table));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Actualizar").clicked() {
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
                                let cell_selected = row_selected && self.sel_col == Some(c);
                                if modified {
                                    ui.painter().rect_filled(
                                        cell,
                                        0.0,
                                        theme::rgb(255, 243, 196),
                                    );
                                }
                                if cell_selected {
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
                                    None => ("(Null)".to_string(), theme::rgb(160, 160, 160)),
                                    Some(s) => {
                                        let first_line: String =
                                            s.lines().next().unwrap_or("").chars().take(300).collect();
                                        let col = if self.readonly[c] {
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
                                    Sense::click(),
                                );
                                if resp.clicked() || resp.secondary_clicked() {
                                    self.sel_row = Some(r);
                                    self.sel_col = Some(c);
                                }
                                if resp.double_clicked() {
                                    start_edit = Some((r, c));
                                }
                                let editable = !self.readonly[c] && !removed;
                                let col_name = self.columns[c].clone();
                                resp.context_menu(|ui| {
                                    ui.set_min_width(250.0);
                                    if ui
                                        .add_enabled(editable, egui::Button::new("Editar valor"))
                                        .clicked()
                                    {
                                        start_edit = Some((r, c));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .add_enabled(
                                            editable,
                                            egui::Button::new("Configurar para Vacío"),
                                        )
                                        .clicked()
                                    {
                                        set_req = Some((r, c, Some(String::new())));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .add_enabled(editable, egui::Button::new("Configurar para NULL"))
                                        .clicked()
                                    {
                                        set_req = Some((r, c, None));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .add_enabled(editable, egui::Button::new("Generar UUID"))
                                        .clicked()
                                    {
                                        set_req = Some((r, c, Some(generate_uuid())));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui
                                        .button(if removed {
                                            "Restaurar Registro"
                                        } else {
                                            "Eliminar Registro"
                                        })
                                        .clicked()
                                    {
                                        remove_req = Some(r);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui
                                        .add(egui::Button::new("Copiar").shortcut_text("Ctrl+C"))
                                        .clicked()
                                    {
                                        let t = value.clone().unwrap_or_else(|| "NULL".into());
                                        ui.ctx().copy_text(t.clone());
                                        *clipboard = Some(t);
                                        ui.close_menu();
                                    }
                                    ui.menu_button("Copiar como", |ui| {
                                        if ui.button("Sentencia INSERT").clicked() {
                                            ui.ctx().copy_text(self.row_as_insert(r, table));
                                            ui.close_menu();
                                        }
                                        if ui.button("Sentencia UPDATE").clicked() {
                                            ui.ctx().copy_text(self.row_as_update(r, table));
                                            ui.close_menu();
                                        }
                                        if ui.button("Valores separados por tabulaciones").clicked() {
                                            ui.ctx().copy_text(self.row_as_tsv(r));
                                            ui.close_menu();
                                        }
                                        if ui.button("Nombre de campo").clicked() {
                                            ui.ctx().copy_text(col_name.clone());
                                            ui.close_menu();
                                        }
                                    });
                                    if ui
                                        .add_enabled(
                                            editable && clipboard.is_some(),
                                            egui::Button::new("Pegar").shortcut_text("Ctrl+V"),
                                        )
                                        .clicked()
                                    {
                                        set_req = Some((r, c, clipboard.clone()));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    ui.menu_button("Clasificar", |ui| {
                                        if ui.button("Clasificación Ascendente").clicked() {
                                            actions.push(GridAction::SetOrder(format!(
                                                "{} ASC",
                                                q(pg, &col_name)
                                            )));
                                            ui.close_menu();
                                        }
                                        if ui.button("Clasificación Descendente").clicked() {
                                            actions.push(GridAction::SetOrder(format!(
                                                "{} DESC",
                                                q(pg, &col_name)
                                            )));
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui
                                            .add_enabled(!current_order.is_empty(), egui::Button::new("Eliminar la Clasificación"))
                                            .clicked()
                                        {
                                            actions.push(GridAction::SetOrder(String::new()));
                                            ui.close_menu();
                                        }
                                    });
                                    ui.menu_button("Filtro", |ui| {
                                        let shown: String = value
                                            .clone()
                                            .unwrap_or_else(|| "NULL".into())
                                            .chars()
                                            .take(30)
                                            .collect();
                                        match &value {
                                            None => {
                                                if ui.button(format!("{col_name} es NULL")).clicked() {
                                                    actions.push(GridAction::AddFilter(format!(
                                                        "{} IS NULL",
                                                        q(pg, &col_name)
                                                    )));
                                                    ui.close_menu();
                                                }
                                                if ui
                                                    .button(format!("{col_name} no es NULL"))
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
                                        .button("Eliminar Toda la Clasificación y los Filtros")
                                        .clicked()
                                    {
                                        actions.push(GridAction::ClearSortAndFilter);
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.add(egui::Button::new("Actualizar").shortcut_text("F5")).clicked() {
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
                                            .margin(Vec2::new(4.0, 2.0)),
                                    );
                                    if !ed.focused_once {
                                        resp.request_focus();
                                        ed.focused_once = true;
                                        self.editing = Some(ed);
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
                    });
            });

        if let Some((r, c, v)) = set_req {
            self.set_cell(r, c, v);
        }
        if let Some(r) = remove_req {
            self.sel_row = Some(r);
            self.remove_selected();
        }
        if let Some((r, c)) = start_edit {
            if !self.readonly[c] && !self.rows[r].removed {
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
                    "Este campo no se puede editar como texto.".to_string(),
                ));
            }
        }
        actions
    }
}

fn dialect_table(pg: bool, table: &str) -> String {
    if pg {
        Dialect::Pg.table("", table)
    } else {
        q(false, table)
    }
}
