//! Editor tab of a server user or role (General, Avanzado, Miembros, Permisos, Vista previa de SQL).

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::icons;
use crate::ui::app::action_button;
use crate::ui::theme;
use crate::users::{self, Account, AccountDetails, Flavor, ObjPriv};
use egui::{Align, ComboBox, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Vec2};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SubTab {
    General,
    Advanced,
    Members,
    MemberOf,
    ServerPrivs,
    ObjectPrivs,
    Preview,
}

impl SubTab {
    fn label(self) -> &'static str {
        match self {
            Self::General => tr("General"),
            Self::Advanced => tr("Avanzado"),
            Self::Members => tr("Miembros"),
            Self::MemberOf => tr("Miembros de"),
            Self::ServerPrivs => tr("Servidor Permisos"),
            Self::ObjectPrivs => tr("Objeto Permisos"),
            Self::Preview => tr("Vista previa de SQL"),
        }
    }
}

pub enum EditorAction {
    Save,
    Reload,
}

pub struct AccountEditor {
    pub conn_id: String,
    pub conn_name: String,
    pub flavor: Flavor,
    pub roles_supported: bool,
    /// Account being edited (None while creating).
    pub account: Option<Account>,
    pub orig: Option<AccountDetails>,
    pub edit: AccountDetails,
    pub password: String,
    pub confirm: String,
    pub all_accounts: Vec<Account>,
    pub databases: Vec<String>,
    pub sub_tab: SubTab,
    pub obj_sel: Option<usize>,
    pub add_db: String,
    pub add_table: String,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<String>,
    /// Read-only connection: the account can be looked at, not saved.
    pub locked: bool,
}

impl AccountEditor {
    pub fn is_role(&self) -> bool {
        self.edit.is_role
    }

    pub fn title(&self) -> String {
        let kind = if self.is_role() { tr("Rol") } else { tr("Usuario") };
        match &self.orig {
            Some(o) if self.is_role() => tf!("{} ({}) - Rol", o.name, self.conn_name),
            Some(o) => format!("{} ({})", o.label(), self.conn_name),
            None => tf!("Sin título ({}) - {}", self.conn_name, kind),
        }
    }

    pub fn sql(&self) -> Result<Vec<String>, String> {
        if !self.is_role() && self.password != self.confirm {
            return Err(tr("La contraseña y su confirmación no coinciden.").into());
        }
        users::build_sql(self.orig.as_ref(), &self.edit, &self.password, self.flavor, &self.all_accounts)
    }

    fn tabs(&self) -> Vec<SubTab> {
        let mut v = vec![SubTab::General];
        if self.is_role() {
            v.push(SubTab::Members);
            v.push(SubTab::MemberOf);
        } else {
            v.push(SubTab::Advanced);
            if self.roles_supported {
                v.push(SubTab::MemberOf);
            }
        }
        v.extend([SubTab::ServerPrivs, SubTab::ObjectPrivs, SubTab::Preview]);
        v
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, tab_id: usize) -> Option<EditorAction> {
        let mut action = None;
        if self.loading {
            ui.centered_and_justified(|ui| {
                ui.spinner();
            });
            return None;
        }
        let sql = self.sql();
        let dirty = matches!(&sql, Ok(v) if !v.is_empty());
        Frame::none()
            .fill(theme::BG_PANEL())
            .inner_margin(Margin::symmetric(8.0, 5.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if action_button(ui, dirty && !self.saving && !self.locked, 8, tr("Guardar")).clicked() {
                        action = Some(EditorAction::Save);
                    }
                    if self.orig.is_some() {
                        ui.separator();
                        if action_button(ui, !self.saving, 13, tr("Recargar")).clicked() {
                            action = Some(EditorAction::Reload);
                        }
                    }
                    if self.saving {
                        ui.spinner();
                        ui.label(tr("Guardando..."));
                    } else if dirty {
                        ui.label(RichText::new(tr("● cambios sin guardar")).size(11.5).color(theme::rgb(196, 120, 20)));
                    }
                });
            });
        if let Some(e) = &self.error {
            Frame::none()
                .fill(theme::rgb(253, 236, 236))
                .inner_margin(Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(RichText::new(e.as_str()).size(12.0).color(theme::rgb(168, 34, 34)));
                });
        }

        // Notebook tabs.
        let tabs = self.tabs();
        if !tabs.contains(&self.sub_tab) {
            self.sub_tab = SubTab::General;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(6.0);
            for t in &tabs {
                let active = *t == self.sub_tab;
                let font = egui::FontId::proportional(13.0);
                let w = ui.fonts(|f| f.layout_no_wrap(t.label().to_string(), font.clone(), theme::TEXT_PRIMARY()).size().x) + 28.0;
                let h = if active { 30.0 } else { 27.0 };
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
                let r = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - h), rect.max);
                let fill = if active { theme::BG_PANEL() } else if resp.hovered() { theme::rgb(240, 244, 248) } else { theme::rgb(232, 232, 232) };
                ui.painter().rect_filled(r, egui::Rounding { nw: 3.0, ne: 3.0, sw: 0.0, se: 0.0 }, fill);
                ui.painter().rect_stroke(r, egui::Rounding { nw: 3.0, ne: 3.0, sw: 0.0, se: 0.0 }, Stroke::new(1.0, theme::BORDER_INPUT()));
                if active {
                    ui.painter().line_segment(
                        [Pos2::new(r.left() + 1.0, r.bottom()), Pos2::new(r.right() - 1.0, r.bottom())],
                        Stroke::new(2.0, theme::BG_PANEL()),
                    );
                }
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, t.label(), font, theme::TEXT_PRIMARY());
                if resp.clicked() {
                    self.sub_tab = *t;
                }
            }
        });
        let line_y = ui.min_rect().bottom();
        ui.painter().line_segment(
            [Pos2::new(ui.max_rect().left(), line_y), Pos2::new(ui.max_rect().right(), line_y)],
            Stroke::new(1.0, theme::BORDER_INPUT()),
        );
        ui.add_space(6.0);

        match self.sub_tab {
            SubTab::General => self.ui_general(ui),
            SubTab::Advanced => self.ui_advanced(ui),
            SubTab::Members => {
                let me = self.edit.label();
                let items: Vec<(String, bool)> = self
                    .all_accounts
                    .iter()
                    .filter(|a| a.label() != me)
                    .map(|a| (a.label(), a.is_role))
                    .collect();
                check_table(ui, ("members", tab_id), tr("Nombre"), tr("Permitido"), &items, &mut self.edit.members, true);
            }
            SubTab::MemberOf => {
                let me = self.edit.label();
                let items: Vec<(String, bool)> = self
                    .all_accounts
                    .iter()
                    .filter(|a| a.is_role && a.label() != me)
                    .map(|a| (a.label(), true))
                    .collect();
                if items.is_empty() {
                    ui.label(RichText::new(tr("No hay roles en el servidor.")).color(theme::TEXT_MUTED()));
                }
                check_table(ui, ("member_of", tab_id), tr("Nombre"), tr("Permitido"), &items, &mut self.edit.member_of, true);
            }
            SubTab::ServerPrivs => {
                let items: Vec<(String, bool)> =
                    users::server_privs(self.flavor).into_iter().map(|p| (p.to_string(), false)).collect();
                check_table(ui, ("server_privs", tab_id), tr("Privilegio"), tr("Permitir"), &items, &mut self.edit.server_privs, false);
            }
            SubTab::ObjectPrivs => self.ui_object_privs(ui, tab_id),
            SubTab::Preview => {
                let mut text = match &sql {
                    Ok(v) if v.is_empty() => tr("-- Sin cambios").to_string(),
                    Ok(v) => v.iter().map(|s| format!("{s};")).collect::<Vec<_>>().join("\n"),
                    Err(e) => format!("-- {e}"),
                };
                ScrollArea::both().id_salt(("acct_preview", tab_id)).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .interactive(true),
                    );
                });
            }
        }
        action
    }

    fn ui_general(&mut self, ui: &mut egui::Ui) {
        let existing = self.orig.is_some();
        Frame::none().inner_margin(Margin::symmetric(14.0, 6.0)).show(ui, |ui| {
            egui::Grid::new("acct_general").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                if self.is_role() {
                    ui.label(tr("Nombre del rol:"));
                    ui.add_enabled(!existing, egui::TextEdit::singleline(&mut self.edit.name).desired_width(320.0));
                    ui.end_row();
                    if self.flavor == Flavor::MySql {
                        ui.label(tr("Host:"));
                        ui.add_enabled(!existing, egui::TextEdit::singleline(&mut self.edit.host).desired_width(320.0));
                        ui.end_row();
                    }
                    return;
                }
                ui.label(tr("Nombre de usuario:"));
                ui.add(egui::TextEdit::singleline(&mut self.edit.name).desired_width(320.0));
                ui.end_row();
                ui.label(tr("Host:"));
                ui.add(egui::TextEdit::singleline(&mut self.edit.host).desired_width(320.0).hint_text(theme::hint("%")));
                ui.end_row();
                ui.label(tr("Plugin:"));
                let plugins: &[&str] = match self.flavor {
                    Flavor::MariaDb => &["", "mysql_native_password", "ed25519", "unix_socket"],
                    Flavor::MySql => &["", "caching_sha2_password", "mysql_native_password", "sha256_password", "auth_socket"],
                };
                let shown = if self.edit.plugin.is_empty() { tr("(predeterminado)").to_string() } else { self.edit.plugin.clone() };
                ComboBox::from_id_salt("acct_plugin").width(320.0).selected_text(shown).show_ui(ui, |ui| {
                    for p in plugins {
                        let l = if p.is_empty() { tr("(predeterminado)") } else { p };
                        ui.selectable_value(&mut self.edit.plugin, p.to_string(), l);
                    }
                    if !plugins.contains(&self.edit.plugin.as_str()) {
                        let cur = self.edit.plugin.clone();
                        ui.selectable_value(&mut self.edit.plugin, cur.clone(), cur);
                    }
                });
                ui.end_row();
                let hint = if existing { tr("(sin cambios)") } else { "" };
                ui.label(tr("Contraseña:"));
                ui.add(egui::TextEdit::singleline(&mut self.password).password(true).desired_width(320.0).hint_text(theme::hint(hint)));
                ui.end_row();
                ui.label(tr("Confirmar contraseña:"));
                ui.add(egui::TextEdit::singleline(&mut self.confirm).password(true).desired_width(320.0).hint_text(theme::hint(hint)));
                ui.end_row();
            });
            if !self.is_role() && self.password != self.confirm && !self.confirm.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(tr("Las contraseñas no coinciden.")).size(11.5).color(theme::rgb(168, 34, 34)));
            }
        });
    }

    fn ui_advanced(&mut self, ui: &mut egui::Ui) {
        Frame::none().inner_margin(Margin::symmetric(14.0, 6.0)).show(ui, |ui| {
            egui::Grid::new("acct_limits").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                for (label, v) in [
                    (tr("Máximas Consultas por hora:"), &mut self.edit.max_queries),
                    (tr("Máximas actualizaciones por hora:"), &mut self.edit.max_updates),
                    (tr("Máximas conexiones por hora:"), &mut self.edit.max_connections),
                    (tr("Máximas conexiones de usuario:"), &mut self.edit.max_user_connections),
                ] {
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(v).desired_width(170.0));
                    ui.end_row();
                }
            });
            ui.add_space(18.0);
            ui.label(RichText::new("SSL").strong());
            ui.add_space(4.0);
            egui::Grid::new("acct_ssl").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
                ui.label(tr("Tipo SSL:"));
                let label = |t: &str| match t.to_ascii_uppercase().as_str() {
                    "ANY" => "ANY",
                    "X509" => "X509",
                    "SPECIFIED" => "SPECIFIED",
                    _ => "",
                };
                let cur = label(&self.edit.ssl_type).to_string();
                ComboBox::from_id_salt("acct_ssl_type").width(340.0).selected_text(cur).show_ui(ui, |ui| {
                    for t in ["", "ANY", "X509", "SPECIFIED"] {
                        let l = if t.is_empty() { tr("(ninguno)") } else { t };
                        ui.selectable_value(&mut self.edit.ssl_type, t.to_string(), l);
                    }
                });
                ui.end_row();
                let spec = self.edit.ssl_type.eq_ignore_ascii_case("SPECIFIED");
                for (label, v) in [
                    (tr("Cifra:"), &mut self.edit.ssl_cipher),
                    (tr("Emisor:"), &mut self.edit.x509_issuer),
                    (tr("Asunto:"), &mut self.edit.x509_subject),
                ] {
                    ui.add_enabled(spec, egui::Label::new(label));
                    ui.add_enabled(spec, egui::TextEdit::singleline(v).desired_width(340.0));
                    ui.end_row();
                }
            });
        });
    }

    fn ui_object_privs(&mut self, ui: &mut egui::Ui, tab_id: usize) {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(tr("Base de datos:"));
            let shown = if self.add_db.is_empty() { tr("(elegir)").to_string() } else { self.add_db.clone() };
            ComboBox::from_id_salt(("acct_add_db", tab_id)).width(170.0).selected_text(shown).show_ui(ui, |ui| {
                for d in &self.databases {
                    ui.selectable_value(&mut self.add_db, d.clone(), d.as_str());
                }
            });
            ui.label(tr("Tabla:"));
            ui.add(egui::TextEdit::singleline(&mut self.add_table).desired_width(140.0).hint_text(theme::hint(tr("* (todas)"))));
            let can_add = !self.add_db.trim().is_empty();
            if action_button(ui, can_add, 2, tr("Añadir Privilegio")).clicked() {
                let table = self.add_table.trim().trim_matches('*').to_string();
                let pos = self
                    .edit
                    .object_privs
                    .iter()
                    .position(|o| o.db == self.add_db && o.table == table);
                let idx = match pos {
                    Some(i) => i,
                    None => {
                        self.edit.object_privs.push(ObjPriv { db: self.add_db.clone(), table, privs: BTreeSet::new() });
                        self.edit.object_privs.len() - 1
                    }
                };
                self.obj_sel = Some(idx);
            }
            let has_sel = self.obj_sel.is_some_and(|i| i < self.edit.object_privs.len());
            if action_button(ui, has_sel, 3, tr("Eliminar Privilegio")).clicked() {
                if let Some(i) = self.obj_sel.take() {
                    self.edit.object_privs.remove(i);
                }
            }
        });
        ui.add_space(4.0);
        let avail = ui.available_size();
        ui.horizontal_top(|ui| {
            // Objects list.
            Frame::none()
                .fill(theme::BG_PANEL())
                .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(240.0, avail.y - 8.0));
                    ui.set_max_width(240.0);
                    ui.vertical(|ui| {
                        header_row(ui, 240.0, &[tr("Objeto")], &[240.0]);
                        ScrollArea::vertical().id_salt(("acct_objs", tab_id)).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if self.edit.object_privs.is_empty() {
                                ui.add_space(6.0);
                                ui.label(RichText::new(tr("  Sin privilegios por objeto")).size(12.0).color(theme::TEXT_MUTED()));
                            }
                            for (i, o) in self.edit.object_privs.iter().enumerate() {
                                let (r, resp) = ui.allocate_exact_size(Vec2::new(240.0, 22.0), Sense::click());
                                let sel = self.obj_sel == Some(i);
                                if sel {
                                    ui.painter().rect_filled(r, 0.0, theme::SELECTION_BG());
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(r, 0.0, theme::rgb(245, 249, 253));
                                }
                                if o.table.is_empty() {
                                    icons::draw_tree_database_icon(ui.painter(), Pos2::new(r.left() + 12.0, r.center().y), true);
                                } else {
                                    icons::draw_mini_table_icon(ui.painter(), Pos2::new(r.left() + 12.0, r.center().y));
                                }
                                ui.painter().text(
                                    Pos2::new(r.left() + 26.0, r.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    o.label(),
                                    egui::FontId::proportional(12.5),
                                    theme::TEXT_PRIMARY(),
                                );
                                if resp.clicked() {
                                    self.obj_sel = Some(i);
                                }
                            }
                        });
                    });
                });
            ui.add_space(8.0);
            ui.vertical(|ui| {
                let Some(i) = self.obj_sel.filter(|i| *i < self.edit.object_privs.len()) else {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(tr("Selecciona un objeto o añade uno para editar sus privilegios."))
                            .color(theme::TEXT_MUTED()),
                    );
                    return;
                };
                let list = if self.edit.object_privs[i].table.is_empty() {
                    users::db_privs(self.flavor)
                } else {
                    users::table_privs(self.flavor)
                };
                let items: Vec<(String, bool)> = list.into_iter().map(|p| (p.to_string(), false)).collect();
                let o = &mut self.edit.object_privs[i];
                check_table(ui, ("obj_privs", tab_id, i), tr("Privilegio"), tr("Permitir"), &items, &mut o.privs, false);
            });
        });
    }
}

fn header_row(ui: &mut egui::Ui, total_w: f32, headers: &[&str], widths: &[f32]) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(total_w.max(ui.available_width()), 24.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 0.0, theme::BG_HEADER());
    p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, theme::BORDER_LIGHT()));
    let mut x = r.left();
    for (h, w) in headers.iter().zip(widths) {
        p.text(Pos2::new(x + 6.0, r.center().y), egui::Align2::LEFT_CENTER, *h, egui::FontId::proportional(12.5), theme::TEXT_PRIMARY());
        x += w;
        p.line_segment([Pos2::new(x, r.top() + 3.0), Pos2::new(x, r.bottom() - 3.0)], Stroke::new(1.0, theme::BORDER_LIGHT()));
    }
}

/// Two-column grid "name | checkbox". Keys are stored in `set`; privileges are shown in title case.
fn check_table(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    h1: &str,
    h2: &str,
    items: &[(String, bool)],
    set: &mut BTreeSet<String>,
    accounts: bool,
) {
    let w1 = 250.0;
    let w2 = 90.0;
    let gutter = 22.0;
    ui.horizontal(|ui| {
        ui.add_space(gutter);
        ui.vertical(|ui| header_row(ui, w1 + w2, &[h1, h2], &[w1, w2]));
    });
    ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (key, is_role) in items {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(gutter + w1 + w2, 24.0), Sense::click());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(r, 0.0, theme::rgb(245, 249, 253));
            }
            p.rect_stroke(
                Rect::from_min_size(r.min, Vec2::new(gutter - 4.0, 24.0)),
                0.0,
                Stroke::new(1.0, theme::BORDER_LIGHT()),
            );
            let mut tx = r.left() + gutter + 6.0;
            if accounts {
                let c = Pos2::new(tx + 7.0, r.center().y);
                if *is_role {
                    icons::draw_role_icon(p, c);
                } else {
                    icons::draw_user_icon(p, c);
                }
                tx += 20.0;
            }
            let text = if accounts { key.clone() } else { users::priv_title(key) };
            p.text(Pos2::new(tx, r.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), theme::TEXT_PRIMARY());
            let on = set.contains(key);
            let bx = Rect::from_center_size(Pos2::new(r.left() + gutter + w1 + 18.0, r.center().y), Vec2::new(16.0, 16.0));
            p.rect_filled(bx, 2.0, theme::BG_PANEL());
            p.rect_stroke(bx, 2.0, Stroke::new(1.0, theme::BORDER_INPUT()));
            if on {
                p.line_segment([Pos2::new(bx.left() + 3.5, bx.center().y), Pos2::new(bx.center().x - 1.0, bx.bottom() - 3.5)], Stroke::new(2.0, theme::TEXT_PRIMARY()));
                p.line_segment([Pos2::new(bx.center().x - 1.0, bx.bottom() - 3.5), Pos2::new(bx.right() - 3.0, bx.top() + 3.0)], Stroke::new(2.0, theme::TEXT_PRIMARY()));
            }
            if resp.clicked() {
                if on {
                    set.remove(key);
                } else {
                    set.insert(key.clone());
                }
            }
        }
        if !accounts {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(gutter);
                if ui.small_button(tr("Marcar todo")).clicked() {
                    set.extend(items.iter().map(|(k, _)| k.clone()));
                }
                if ui.small_button(tr("Desmarcar todo")).clicked() {
                    for (k, _) in items {
                        set.remove(k);
                    }
                }
            });
        }
        let _ = Layout::left_to_right(Align::Center);
    });
}
