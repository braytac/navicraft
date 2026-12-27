//! Dialog of the backups: new one, extract as SQL and restore.

use crate::backup::{self, Archive, BackupOptions, Kind, Meta, Profile, Profiles, ReplayOptions};
use crate::export::{clock_text, Progress};
use crate::i18n::tr;
use crate::models::ObjectKind;
use crate::tf;
use crate::ui::app::recorder::mk;
use crate::ui::theme;
use crate::ui::wizards::{open_menu, report_size, run_report, shade};
use egui::{Align, Layout, Pos2, RichText, ScrollArea, Sense, Vec2};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    New,
    Extract,
    Restore,
}

pub enum BackupOut {
    None,
    Close,
    /// Starts the backup or the restore.
    Start,
    /// Asks where to write the SQL.
    PickSql,
}

struct Item {
    name: String,
    /// Rows of a table of the backup.
    rows: Option<u64>,
    on: bool,
}

struct Group {
    kind: Kind,
    open: bool,
    items: Vec<Item>,
}

pub struct BackupDialog {
    pub mode: Mode,
    pub conn_id: String,
    pub server: String,
    pub db: String,
    /// Folder of the backups of this database.
    pub dir: PathBuf,
    /// Backup being read, and what it says about itself.
    pub file: Option<(PathBuf, Meta)>,
    pub comment: String,
    pub backup: BackupOptions,
    pub replay: ReplayOptions,
    /// Back up the database before restoring.
    pub safety: bool,
    pub progress: Arc<Progress>,
    pub running: bool,
    pub done: Option<Result<String, String>>,
    /// File written by the last run.
    pub output: Option<PathBuf>,
    tab: usize,
    groups: Vec<Group>,
    /// Objects not listed yet, or why they could not be.
    pub loading: bool,
    pub error: Option<String>,
    filter: String,
    /// The restore waits for its confirmation.
    asking: bool,
    profiles: Profiles,
    profile_name: String,
}

const TAB_LOG: usize = 3;

fn icon_kind(k: Kind) -> ObjectKind {
    match k {
        Kind::View => ObjectKind::View,
        Kind::Function => ObjectKind::Function,
        Kind::Event => ObjectKind::Event,
        Kind::Table | Kind::Sequence => ObjectKind::Table,
    }
}

impl BackupDialog {
    fn base(mode: Mode, conn_id: &str, server: &str, db: &str, dir: PathBuf) -> Self {
        Self {
            mode,
            conn_id: conn_id.into(),
            server: server.into(),
            db: db.into(),
            profiles: if mode == Mode::New { backup::load_profiles(&dir) } else { Profiles::default() },
            dir,
            file: None,
            comment: String::new(),
            backup: BackupOptions::new(),
            replay: ReplayOptions::default(),
            safety: true,
            progress: Arc::default(),
            running: false,
            done: None,
            output: None,
            tab: 0,
            groups: Vec::new(),
            loading: false,
            error: None,
            filter: String::new(),
            asking: false,
            profile_name: String::new(),
        }
    }

    /// New backup; its objects arrive later through `set_objects`.
    pub fn create(conn_id: &str, server: &str, db: &str, dir: PathBuf) -> Self {
        Self { loading: true, ..Self::base(Mode::New, conn_id, server, db, dir) }
    }

    pub fn read(mode: Mode, conn_id: &str, server: &str, db: &str, dir: PathBuf, path: PathBuf) -> Result<Self, String> {
        let a = Archive::open(&path)?;
        a.check_supported()?;
        let mut d = Self::base(mode, conn_id, server, db, dir);
        d.set_objects(a.objects().into_iter().map(|(k, n, r)| (k, n, (k == Kind::Table).then_some(r))).collect());
        d.comment = a.meta.comment.clone();
        d.file = Some((path, a.meta));
        Ok(d)
    }

    pub fn set_objects(&mut self, list: Vec<(Kind, String, Option<u64>)>) {
        self.loading = false;
        self.groups = Kind::ALL.into_iter().map(|kind| Group { kind, open: kind == Kind::Table, items: Vec::new() }).collect();
        for (kind, name, rows) in list {
            let Some(g) = self.groups.iter_mut().find(|g| g.kind == kind) else { continue };
            // A function and a procedure may share the name.
            if !g.items.iter().rev().take(2).any(|i| i.name == name) {
                g.items.push(Item { name, rows, on: true });
            }
        }
    }

    pub fn selected(&self) -> Vec<(Kind, String)> {
        let of = |g: &Group| g.items.iter().filter(|i| i.on).map(|i| (g.kind, i.name.clone())).collect::<Vec<_>>();
        self.groups.iter().flat_map(of).collect()
    }

    /// A run begins: the report comes to the front.
    pub fn begin(&mut self, output: Option<PathBuf>) {
        self.progress = Arc::default();
        self.progress.start();
        self.running = true;
        self.done = None;
        self.output = output;
        self.tab = TAB_LOG;
        self.asking = false;
    }

    pub fn finish(&mut self, r: Result<String, String>) {
        self.running = false;
        self.done = Some(r);
    }

    fn action_text(&self) -> &'static str {
        match self.mode {
            Mode::New => tr("Copia de seguridad"),
            Mode::Extract => tr("Extraer"),
            Mode::Restore => tr("Restaurar"),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> BackupOut {
        let mut out = BackupOut::None;
        shade(ctx, "backup_shade");
        let mut open = true;
        let size = report_size(ctx);
        let file = self.file.as_ref().and_then(|(p, _)| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        egui::Window::new(match self.mode {
            Mode::New => tf!("Nueva Copia de seguridad «{}»", self.db),
            Mode::Extract => tf!("Extraer SQL «{}»", file),
            Mode::Restore => tf!("Restaurar Copia de seguridad «{}»", file),
        })
        .id(egui::Id::new("backup_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .fixed_size(size)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let tabs = [tr("General"), tr("Selección de objetos"), tr("Avanzado"), tr("Registro de Mensajes")];
                for (i, t) in tabs.into_iter().enumerate() {
                    let r = ui.selectable_label(self.tab == i, t);
                    crate::ui::app::recorder::mark(|| format!("tab:{t}"), r.rect);
                    if r.clicked() {
                        self.tab = i;
                    }
                }
            });
            ui.separator();
            let body = Vec2::new(size.x, size.y - 78.0);
            ui.allocate_ui(body, |ui| {
                ui.set_min_size(body);
                ui.set_max_size(body);
                ui.vertical(|ui| match self.tab {
                    0 => self.ui_general(ui),
                    1 => self.ui_objects(ui),
                    2 => self.ui_advanced(ui),
                    _ => self.ui_log(ui),
                });
            });
            ui.separator();
            ui.horizontal(|ui| self.ui_footer(ui, &mut out));
        });
        if !self.running && (!open || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
            if self.asking && open {
                self.asking = false;
            } else {
                out = BackupOut::Close;
            }
        }
        out
    }

    fn ui_footer(&mut self, ui: &mut egui::Ui, out: &mut BackupOut) {
        let n = self.groups.iter().map(|g| g.items.iter().filter(|i| i.on).count()).sum::<usize>();
        if self.asking {
            let text = tf!("Se van a restaurar {} objeto(s) en `{}` de «{}». No se puede deshacer.", n, self.db, self.server);
            ui.add(egui::Label::new(RichText::new(&text).color(theme::rgb(190, 40, 40)).strong()).truncate()).on_hover_text(&text);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("No")).clicked() {
                    self.asking = false;
                }
                if mk(ui.button(RichText::new(tr("Sí, restaurar")).strong()), "btn:Sí, restaurar").clicked() {
                    *out = BackupOut::Start;
                }
            });
            return;
        }
        match self.mode {
            Mode::New => ui.add_enabled_ui(!self.running && !self.loading, |ui| self.profile_menus(ui)).inner,
            Mode::Extract => {
                let ready = !self.running && matches!(self.done, Some(Ok(_)));
                open_menu(ui, self.output.as_deref(), ready);
            }
            Mode::Restore => {}
        }
        if let Some(e) = &self.error {
            ui.add(egui::Label::new(RichText::new(e).color(theme::rgb(190, 40, 40))).truncate()).on_hover_text(e);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.running {
                if ui.button(tr("Cancelar")).clicked() {
                    self.progress.cancel.store(true, Ordering::Relaxed);
                }
                return;
            }
            if ui.button(tr("Cerrar")).clicked() {
                *out = BackupOut::Close;
            }
            let o = &self.replay;
            let nothing = self.mode != Mode::New && !o.create_tables && !o.records && self.selected().iter().all(|(k, _)| *k == Kind::Table);
            let go = ui.add_enabled(n > 0 && !nothing, egui::Button::new(RichText::new(self.action_text()).strong()));
            crate::ui::app::recorder::mark(|| "backup:go".into(), go.rect);
            if go.clicked() {
                match self.mode {
                    Mode::New => *out = BackupOut::Start,
                    Mode::Extract => *out = BackupOut::PickSql,
                    Mode::Restore => self.asking = true,
                }
            }
        });
    }

    fn ui_general(&mut self, ui: &mut egui::Ui) {
        let row = |ui: &mut egui::Ui, k: &str, v: &str| {
            ui.label(k);
            ui.add(egui::Label::new(v).truncate());
            ui.end_row();
        };
        egui::Grid::new("backup_general").num_columns(2).min_col_width(150.0).spacing([12.0, 5.0]).show(ui, |ui| {
            if self.mode != Mode::Extract {
                row(ui, tr("Servidor:"), &self.server);
                row(ui, tr("Base de datos:"), &self.db);
            }
        });
        if let Some((path, m)) = &self.file {
            if self.mode == Mode::Restore {
                ui.add_space(8.0);
            }
            ui.label(RichText::new(tr("Información del Archivo de Copia de seguridad")).strong());
            ui.add_space(4.0);
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            egui::Grid::new("backup_file").num_columns(2).min_col_width(150.0).spacing([12.0, 5.0]).show(ui, |ui| {
                row(ui, tr("Archivo:"), &path.display().to_string());
                row(ui, tr("Tamaño:"), &backup::size_text(size));
                row(ui, tr("Creado con:"), if m.generator.is_empty() { "Navicat" } else { &m.generator });
                row(ui, tr("Hora de inicio:"), &backup::time_text(&m.start_time));
                row(ui, tr("Hora de finalización:"), &backup::time_text(&m.end_time));
                row(ui, tr("Tipo de Base de datos:"), &m.database_type);
                row(ui, tr("Base de datos:"), &m.schema);
            });
        }
        if self.mode == Mode::Restore {
            ui.add_space(6.0);
            ui.add_enabled(!self.running, egui::Checkbox::new(&mut self.safety, tf!("Antes, hacer una copia de seguridad de `{}` como está ahora (recomendado)", self.db)));
        }
        ui.add_space(6.0);
        ui.label(tr("Comentario:"));
        let note = if self.mode == Mode::New { 24.0 } else { 0.0 };
        let height = (ui.available_height() - note - 4.0).max(40.0);
        ScrollArea::vertical().id_salt("backup_comment").max_height(height).show(ui, |ui| {
            let editable = self.mode == Mode::New && !self.running;
            ui.add_sized([ui.available_width(), height], egui::TextEdit::multiline(&mut self.comment).interactive(editable));
        });
        if self.mode == Mode::New {
            ui.label(RichText::new(tr("Nota: las consultas guardadas y los usuarios no están incluidos.")).size(11.5).color(theme::TEXT_MUTED()));
        }
    }

    fn ui_objects(&mut self, ui: &mut egui::Ui) {
        if self.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Leyendo los objetos..."));
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.label(match self.mode {
                Mode::New => tr("Elija los objetos que quiere copiar."),
                Mode::Extract => tr("Elija los objetos que quiere extraer."),
                Mode::Restore => tr("Elija los objetos que quiere restaurar."),
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(200.0).hint_text(theme::hint(tr("Búsqueda"))));
            });
        });
        ui.add_space(4.0);
        let filter = self.filter.trim().to_lowercase();
        let shown = |i: &Item| filter.is_empty() || i.name.to_lowercase().contains(&filter);
        // Flat list of rows, so thousands of tables cost nothing to draw.
        let mut rows: Vec<(usize, Option<usize>)> = Vec::new();
        for (g, group) in self.groups.iter().enumerate() {
            rows.push((g, None));
            if group.open || !filter.is_empty() {
                rows.extend(group.items.iter().enumerate().filter(|(_, i)| shown(i)).map(|(i, _)| (g, Some(i))));
            }
        }
        let enabled = !self.running;
        let height = ui.available_height() - 34.0;
        egui::Frame::none().stroke(egui::Stroke::new(1.0, theme::BORDER_LIGHT())).inner_margin(egui::Margin::same(4.0)).show(ui, |ui| {
            ScrollArea::vertical().id_salt("backup_objects").max_height(height - 10.0).auto_shrink([false, false]).show_rows(ui, 20.0, rows.len(), |ui, range| {
                for (g, item) in &rows[range] {
                    let group = &mut self.groups[*g];
                    ui.horizontal(|ui| {
                        ui.set_height(20.0);
                        let icon = |ui: &mut egui::Ui, kind| {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
                            crate::icons::draw_category_icon(ui.painter(), icon_kind(kind), r.center());
                        };
                        match item {
                            None => {
                                let (r, resp) = ui.allocate_exact_size(Vec2::new(14.0, 18.0), Sense::click());
                                let (c, open) = (r.center(), group.open);
                                let pts = if open {
                                    [(-3.5, -2.0), (3.5, -2.0), (0.0, 2.5)]
                                } else {
                                    [(-2.0, -3.5), (2.5, 0.0), (-2.0, 3.5)]
                                };
                                let pts = pts.iter().map(|(x, y)| Pos2::new(c.x + x, c.y + y)).collect();
                                ui.painter().add(egui::Shape::convex_polygon(pts, theme::TEXT_MUTED(), egui::Stroke::NONE));
                                let on = group.items.iter().filter(|i| i.on).count();
                                let mut all = on > 0 && on == group.items.len();
                                let check = egui::Checkbox::without_text(&mut all).indeterminate(on > 0 && on < group.items.len());
                                if ui.add_enabled(enabled && !group.items.is_empty(), check).clicked() {
                                    group.items.iter_mut().for_each(|i| i.on = all);
                                }
                                icon(ui, group.kind);
                                let text = RichText::new(format!("{} ({on}/{})", group.kind.plural(), group.items.len()));
                                let text = if group.items.is_empty() { text.color(theme::TEXT_MUTED()) } else { text };
                                let label = ui.add(egui::Label::new(text).selectable(false).sense(Sense::click()));
                                if resp.clicked() || label.clicked() {
                                    group.open = !open;
                                }
                            }
                            Some(i) => {
                                ui.add_space(24.0);
                                let kind = group.kind;
                                let it = &mut group.items[*i];
                                ui.add_enabled(enabled, egui::Checkbox::without_text(&mut it.on));
                                icon(ui, kind);
                                let text = match it.rows {
                                    Some(r) => tf!("{} ({} Filas)", it.name, r),
                                    None => it.name.clone(),
                                };
                                if ui.add(egui::Label::new(text).selectable(false).truncate().sense(Sense::click())).clicked() && enabled {
                                    it.on = !it.on;
                                }
                            }
                        }
                    });
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // Only what the search shows.
            for (label, on) in [(tr("Seleccionar todo"), true), (tr("No seleccionar nada"), false)] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    self.groups.iter_mut().flat_map(|g| g.items.iter_mut()).filter(|i| shown(i)).for_each(|i| i.on = on);
                }
            }
        });
    }

    fn ui_advanced(&mut self, ui: &mut egui::Ui) {
        let enabled = !self.running;
        ui.add_enabled_ui(enabled, |ui| {
            ScrollArea::vertical().id_salt("backup_advanced").auto_shrink([false, false]).show(ui, |ui| match self.mode {
                Mode::New => self.ui_backup_options(ui),
                _ => self.ui_replay_options(ui),
            });
        });
    }

    fn ui_backup_options(&mut self, ui: &mut egui::Ui) {
        let o = &mut self.backup;
        let help = |ui: &mut egui::Ui, text: &str| {
            ui.horizontal(|ui| {
                ui.add_space(22.0);
                ui.label(RichText::new(text).size(11.0).color(theme::TEXT_MUTED()));
            });
            ui.add_space(4.0);
        };
        if ui.checkbox(&mut o.lock, tr("Bloquear Todas las Tablas")).clicked() && o.lock {
            o.single = false;
        }
        help(ui, tr("Nadie puede escribir en las tablas mientras se copian. Sirve para cualquier motor, también MyISAM."));
        if ui.checkbox(&mut o.single, tr("Utilizar transacción única (recomendado)")).clicked() && o.single {
            o.lock = false;
        }
        help(ui, tr("Las tablas InnoDB se copian como estaban en un mismo instante, sin bloquear a nadie."));
        ui.checkbox(&mut o.custom_name, tr("Usar el nombre del archivo especificado"));
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            ui.add_enabled(o.custom_name, egui::TextEdit::singleline(&mut o.name).desired_width(ui.available_width() - 10.0));
        });
        help(ui, tr("%Y Año, %m Mes, %d Día, %H Hora, %M Minuto, %S Segundo"));
        ui.add_space(6.0);
        ui.label(RichText::new(tf!("Se guarda en {}", self.dir.display())).size(11.5).color(theme::TEXT_MUTED()));
    }

    fn ui_replay_options(&mut self, ui: &mut egui::Ui) {
        let o = &mut self.replay;
        let sub = |ui: &mut egui::Ui, on: bool, v: &mut bool, text: &str| {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.add_enabled(on, egui::Checkbox::new(v, text));
            });
        };
        ui.checkbox(&mut o.continue_on_error, tr("Continuar en error"));
        ui.checkbox(&mut o.create_tables, tr("Crear Tablas"));
        sub(ui, o.create_tables, &mut o.triggers, tr("Crear Trigger"));
        sub(ui, o.create_tables, &mut o.overwrite_tables, tr("Sobrescribir tablas existentes"));
        ui.checkbox(&mut o.records, tr("Crear Registros"));
        sub(ui, o.records, &mut o.lock, tr("Bloquear tablas para escribir"));
        sub(ui, o.records, &mut o.transaction, tr("Usar Transacción"));
        sub(ui, o.records, &mut o.empty, tr("Vaciar Tabla"));
        sub(ui, o.records, &mut o.extended, tr("Utilizar comandos de inserción prolongados"));
        ui.checkbox(&mut o.overwrite_views, tr("Sobrescribir las vistas existentes"));
        ui.checkbox(&mut o.overwrite_functions, tr("Sobrescribir las funciones existentes"));
        ui.checkbox(&mut o.overwrite_sequences, tr("Sobrescribir secuencias existentes"));
        ui.checkbox(&mut o.overwrite_events, tr("Sobrescribir eventos existentes"));
        ui.checkbox(&mut o.strip_definer, tr("Quitar DEFINER (los objetos quedan a nombre de quien los crea)"));
    }

    fn ui_log(&mut self, ui: &mut egui::Ui) {
        let p = &self.progress;
        let started = self.running || self.done.is_some();
        let n = |c| if started { Progress::get(c).to_string() } else { "-".into() };
        let mut info = vec![
            (tr("Objetos:"), n(&p.objects)),
            (tr("Objetos procesados:"), n(&p.objects_done)),
            (tr("Registros procesados:"), n(&p.processed)),
            (tr("Errores:"), n(&p.errors)),
            (tr("Hora:"), if started { clock_text(p.elapsed()) } else { "-".into() }),
        ];
        if let Some(f) = &self.output {
            info.push((tr("Archivo:"), f.display().to_string()));
        }
        run_report(ui, &info, p, self.running, &self.done);
    }

    fn profile_menus(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(tr("Guardar Perfil ⏷"), |ui| {
            ui.set_min_width(220.0);
            ui.label(tr("Nombre del perfil:"));
            ui.text_edit_singleline(&mut self.profile_name);
            let name = self.profile_name.trim().to_string();
            if ui.add_enabled(!name.is_empty(), egui::Button::new(tr("Guardar"))).clicked() {
                let whole = |g: &&Group| !g.items.iter().all(|i| i.on);
                let names = |g: &Group| (g.kind, g.items.iter().filter(|i| i.on).map(|i| i.name.clone()).collect());
                let partial = self.groups.iter().filter(whole).map(names).collect();
                self.profiles.insert(name, Profile { comment: self.comment.clone(), opts: self.backup.clone(), partial });
                self.error = backup::save_profiles(&self.dir, &self.profiles).err();
                ui.close_menu();
            }
        });
        ui.menu_button(tr("Cargar Perfil ⏷"), |ui| {
            ui.set_min_width(220.0);
            if self.profiles.is_empty() {
                ui.label(RichText::new(tr("No hay perfiles guardados")).color(theme::TEXT_MUTED()));
            }
            for name in self.profiles.keys().cloned().collect::<Vec<_>>() {
                ui.horizontal(|ui| {
                    if ui.button(&name).clicked() {
                        self.load_profile(&name);
                        ui.close_menu();
                    }
                    if ui.small_button("✕").on_hover_text(tr("Eliminar perfil")).clicked() {
                        self.profiles.remove(&name);
                        self.error = backup::save_profiles(&self.dir, &self.profiles).err();
                        ui.close_menu();
                    }
                });
            }
        });
    }

    fn load_profile(&mut self, name: &str) {
        let Some(p) = self.profiles.get(name).cloned() else { return };
        for g in &mut self.groups {
            let chosen = p.partial.iter().find(|(k, _)| *k == g.kind).map(|(_, n)| n);
            g.items.iter_mut().for_each(|i| i.on = chosen.is_none_or(|n| n.contains(&i.name)));
        }
        self.comment = p.comment;
        self.backup = p.opts;
        self.profile_name = name.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_keeps_whole_kinds_open() {
        let mut d = BackupDialog::create("c", "s", "d", std::env::temp_dir().join("navicraft_no_such_dir"));
        let list = |t: &[&str]| t.iter().map(|n| (Kind::Table, n.to_string(), None)).chain([(Kind::View, "v".into(), None)]).collect::<Vec<_>>();
        d.set_objects(list(&["a", "b"]));
        assert_eq!(d.selected().len(), 3);
        d.profiles.insert("p".into(), Profile { partial: vec![(Kind::Table, vec!["a".into()])], ..Default::default() });
        // A table created later is not in the profile; the views are whole.
        d.set_objects(list(&["a", "b", "nueva"]));
        d.load_profile("p");
        assert_eq!(d.selected(), [(Kind::Table, "a".to_string()), (Kind::View, "v".to_string())]);
    }
}
