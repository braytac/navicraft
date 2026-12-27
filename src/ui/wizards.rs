//! Import and export wizards, the report of an SQL dump and the "Transferencia de datos" dialog.

use crate::i18n::{n_, tr};
#[allow(unused_imports)]
use crate::tf;
use crate::export::{
    clock_text, final_path, load_profiles, open_external, save_profiles, BinaryText, DateOrder, Encoding, ExportFormat,
    ExportJob, ExportOptions, JsonStyle, LoadedRows, Profile, Profiles, Progress, RecordDelim, Source, TIMESTAMPS,
};
use crate::db::DumpOptions;
use crate::fileio::{FileFormat, FileTable, DELIMITERS};
use crate::transfer::{NameCase, TransferOptions};
use crate::ui::theme;
use egui::{Align, Color32, ComboBox, Layout, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Vec2};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Where the path chosen in a file dialog goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileTarget {
    Prompt,
    Import,
    Export,
    Transfer,
    OpenSql,
    CnxImport,
    CnxExport,
    /// "Exportar objetos a SQL" (views, routines, triggers, events).
    ObjSqlExport,
    /// Report of a finished transfer: only the errors (true) or the whole log.
    TransferReport(bool),
    /// "Extraer SQL" of a backup.
    BackupSql,
    /// "Restaurar desde..." and "Extraer SQL desde...".
    BackupFile(crate::ui::backup_dialog::Mode),
    /// Folder of the backups, in the options.
    BackupDir,
}

pub struct PickRequest {
    pub target: FileTarget,
    pub save: bool,
    /// Asks for a folder instead of a file.
    pub folder: bool,
    pub title: String,
    pub filters: Vec<(String, Vec<String>)>,
    pub file_name: String,
    pub start: String,
}

impl PickRequest {
    pub fn open(target: FileTarget, title: &str, filters: Vec<(&str, &[&str])>, start: &str) -> Self {
        Self {
            target,
            save: false,
            folder: false,
            title: title.into(),
            filters: filters
                .into_iter()
                .map(|(n, e)| (n.to_string(), e.iter().map(|x| x.to_string()).collect()))
                .collect(),
            file_name: String::new(),
            start: start.into(),
        }
    }
    pub fn save(target: FileTarget, title: &str, filters: Vec<(&str, &[&str])>, current: &str) -> Self {
        let mut r = Self::open(target, title, filters, current);
        r.save = true;
        r.file_name = std::path::Path::new(current)
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default();
        r
    }
}

/// Shared progress log of a running job.
pub type Log = Arc<Mutex<Vec<String>>>;

fn log_lines(log: &Log) -> Vec<String> {
    log.lock().map(|l| l.clone()).unwrap_or_default()
}

/// Longest log entry drawn in full: laying out megabytes of text every frame
/// would freeze the window. The saved report keeps the whole entry.
const LOG_LINE_CHARS: usize = 4000;

fn shown_line(l: &str) -> std::borrow::Cow<'_, str> {
    match l.char_indices().nth(LOG_LINE_CHARS) {
        None => l.into(),
        Some((cut, _)) => tf!("{} … [{} bytes más]", &l[..cut], l.len() - cut).into(),
    }
}

fn home_file(name: &str) -> String {
    dirs::home_dir()
        .map(|h| h.join(name).display().to_string())
        .unwrap_or_else(|| name.to_string())
}

pub use crate::export::ERROR_MARK;

/// Errors of a transfer log: (table line "[a] → [b]" or "", error text).
pub fn log_errors(lines: &[String]) -> Vec<(String, String)> {
    let mut table = String::new();
    let mut out = Vec::new();
    for l in lines {
        if l.starts_with('[') {
            table = l.clone();
        } else if let Some(e) = l.strip_prefix(ERROR_MARK) {
            out.push((table.clone(), e.to_string()));
        }
    }
    out
}

/// Text file with the errors (or the whole log) of a transfer.
pub fn transfer_report(lines: &[String], done: &Option<Result<String, String>>, header: &str, only_errors: bool) -> String {
    let mut out = format!("{}\n\n", header);
    if only_errors {
        let errs = log_errors(lines);
        for (i, (t, e)) in errs.iter().enumerate() {
            out.push_str(&format!("#{} {}\n{}\n\n", i + 1, t, e));
        }
        if errs.is_empty() {
            if let Some(Err(e)) = done {
                out.push_str(&format!("{}\n\n", e));
            }
        }
    } else {
        for l in lines {
            out.push_str(l);
            out.push('\n');
        }
        out.push('\n');
    }
    match done {
        Some(Ok(m)) | Some(Err(m)) => out.push_str(m),
        None => {}
    }
    out.push('\n');
    out
}

fn format_filter(f: FileFormat) -> Vec<(&'static str, &'static [&'static str])> {
    match f {
        FileFormat::Txt => vec![(tr("Texto (*.txt)"), &["txt", "tsv"][..]), (tr("Todos"), &["*"][..])],
        FileFormat::Csv => vec![(tr("CSV (*.csv)"), &["csv"][..]), (tr("Todos"), &["*"][..])],
        FileFormat::Xlsx => vec![(tr("Excel (*.xlsx)"), &["xlsx", "xls", "ods"][..]), (tr("Todos"), &["*"][..])],
    }
}

fn wizard_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(theme::ACCENT_BLUE()).size(13.0));
    ui.add_space(8.0);
}

fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).strong().size(12.5));
    ui.add_space(2.0);
}

fn path_row(ui: &mut egui::Ui, label: &str, path: &mut String, hint: &str) -> bool {
    let mut browse = false;
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(path).desired_width(ui.available_width() - 90.0).hint_text(theme::hint(hint)));
        if ui.button(tr("Examinar...")).clicked() {
            browse = true;
        }
    });
    browse
}

fn delimiter_combo(ui: &mut egui::Ui, id: &str, delim: &mut char) {
    let current = DELIMITERS
        .iter()
        .find(|(c, _)| c == delim)
        .map(|(_, l)| tr(l))
        .unwrap_or(tr("Otro"));
    ComboBox::from_id_salt(id).selected_text(current).width(170.0).show_ui(ui, |ui| {
        for (c, l) in DELIMITERS {
            ui.selectable_value(delim, c, tr(l));
        }
    });
}

fn preview_table(ui: &mut egui::Ui, id: &str, headers: &[String], rows: &[Vec<String>], max_rows: usize, height: f32) {
    egui::Frame::none()
        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
        .fill(theme::BG_PANEL())
        .show(ui, |ui| {
            ScrollArea::both().id_salt(id).max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let shown = &rows[..rows.len().min(max_rows)];
                crate::ui::columns::text_table(ui, egui::Id::new((id, "cols")), headers, shown, 11.5, None);
            });
        });
}

/// Bottom bar of a wizard: returns (back, next, finish, cancel).
fn wizard_buttons(
    ui: &mut egui::Ui,
    can_back: bool,
    can_next: bool,
    show_start: bool,
    can_start: bool,
    finished: bool,
) -> (bool, bool, bool, bool) {
    let (mut back, mut next, mut start, mut cancel) = (false, false, false, false);
    ui.separator();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.button(if finished { tr("Cerrar") } else { tr("Cancelar") }).clicked() {
            cancel = true;
        }
        if show_start {
            if ui.add_enabled(can_start, egui::Button::new(RichText::new(tr("Iniciar")).strong())).clicked() {
                start = true;
            }
        } else if ui.add_enabled(can_next, egui::Button::new(tr("Siguiente >"))).clicked() {
            next = true;
        }
        if ui.add_enabled(can_back, egui::Button::new(tr("< Anterior"))).clicked() {
            back = true;
        }
    });
    (back, next, start, cancel)
}

fn run_log(ui: &mut egui::Ui, log: &Log, done: &Option<Result<String, String>>, running: bool, height: f32) {
    egui::Frame::none()
        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
        .fill(theme::BG_PANEL())
        .inner_margin(egui::Margin::same(6.0))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("wizard_log")
                .max_height(height)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for l in log_lines(log) {
                        let mut t = RichText::new(shown_line(&l)).monospace().size(11.0);
                        if l.starts_with(ERROR_MARK) {
                            t = t.color(theme::rgb(190, 40, 40));
                        }
                        ui.label(t);
                    }
                });
        });
    ui.add_space(4.0);
    if running {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tr("Procesando..."));
        });
    } else if let Some(r) = done {
        match r {
            Ok(m) => ui.label(RichText::new(m).color(theme::rgb(30, 130, 60))),
            Err(e) => ui.label(RichText::new(e).color(theme::rgb(190, 40, 40))),
        };
    }
}

// ---------------------------------------------------------------------------
// Import wizard
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    Append,
    Replace,
}

pub enum ImportOut {
    None,
    Close,
    Pick(PickRequest),
    LoadSheets,
    LoadFile,
    LoadColumns,
    Start,
}

pub struct ImportWizard {
    pub conn_id: String,
    pub db: String,
    pub step: usize,
    pub format: FileFormat,
    pub path: String,
    pub delimiter: char,
    pub quote: bool,
    pub header: bool,
    pub sheets: Vec<String>,
    pub sheet: String,
    pub data: Option<FileTable>,
    pub loading: bool,
    pub error: Option<String>,
    pub tables: Vec<String>,
    pub new_table: bool,
    pub target: String,
    pub new_name: String,
    pub target_cols: Vec<String>,
    pub columns_for: String,
    pub mapping: Vec<Option<usize>>,
    pub mode: ImportMode,
    pub empty_null: bool,
    pub log: Log,
    pub running: bool,
    pub done: Option<Result<String, String>>,
}

impl ImportWizard {
    pub fn new(conn_id: &str, db: &str, tables: Vec<String>, table: Option<String>) -> Self {
        let target = table.clone().unwrap_or_else(|| tables.first().cloned().unwrap_or_default());
        Self {
            conn_id: conn_id.into(),
            db: db.into(),
            step: 0,
            format: FileFormat::Csv,
            path: String::new(),
            delimiter: ',',
            quote: true,
            header: true,
            sheets: Vec::new(),
            sheet: String::new(),
            data: None,
            loading: false,
            error: None,
            new_table: tables.is_empty(),
            target,
            new_name: String::new(),
            tables,
            target_cols: Vec::new(),
            columns_for: String::new(),
            mapping: Vec::new(),
            mode: ImportMode::Append,
            empty_null: true,
            log: Arc::new(Mutex::new(Vec::new())),
            running: false,
            done: None,
        }
    }

    pub fn target_table(&self) -> String {
        if self.new_table {
            self.new_name.trim().to_string()
        } else {
            self.target.clone()
        }
    }

    /// Default mapping: same name (ignoring case), else same position for new tables.
    pub fn auto_map(&mut self) {
        let headers = self.data.as_ref().map(|d| d.headers.clone()).unwrap_or_default();
        self.mapping = self
            .target_cols
            .iter()
            .enumerate()
            .map(|(i, t)| {
                headers
                    .iter()
                    .position(|h| h.eq_ignore_ascii_case(t))
                    .or(if self.new_table { Some(i) } else { None })
            })
            .collect();
    }

    pub fn show(&mut self, ctx: &egui::Context) -> ImportOut {
        let mut out = ImportOut::None;
        let mut open = true;
        let size = Vec2::new(620.0, 430.0);
        egui::Window::new(tr("Asistente de Importación"))
            .id(egui::Id::new("import_wizard"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let body_h = size.y - 44.0;
                ui.allocate_ui(Vec2::new(size.x, body_h), |ui| {
                    ui.set_min_size(Vec2::new(size.x, body_h));
                    ui.vertical(|ui| self.body(ui, &mut out));
                });
                let finished = self.done.is_some() && !self.running;
                let can_next = !self.loading
                    && match self.step {
                        1 => !self.path.trim().is_empty(),
                        2 => !self.target_table().is_empty() && self.data.is_some(),
                        _ => true,
                    };
                let (back, next, start, cancel) = wizard_buttons(
                    ui,
                    self.step > 0 && !self.running && !finished,
                    can_next,
                    self.step == 4,
                    !self.running && !finished && self.mapping.iter().any(|m| m.is_some()),
                    finished,
                );
                if cancel {
                    out = ImportOut::Close;
                } else if back {
                    self.step -= 1;
                } else if next {
                    match self.step {
                        1 => {
                            self.step = 2;
                            out = ImportOut::LoadFile;
                        }
                        2 => {
                            self.step = 3;
                            if self.new_table {
                                self.target_cols =
                                    self.data.as_ref().map(|d| d.headers.clone()).unwrap_or_default();
                                self.columns_for = String::new();
                                self.auto_map();
                            } else if self.columns_for != self.target {
                                out = ImportOut::LoadColumns;
                            }
                        }
                        _ => self.step += 1,
                    }
                } else if start {
                    out = ImportOut::Start;
                }
            });
        if !open && !self.running {
            out = ImportOut::Close;
        }
        out
    }

    fn body(&mut self, ui: &mut egui::Ui, out: &mut ImportOut) {
        match self.step {
            0 => {
                wizard_title(
                    ui,
                    "Este asistente le permite especificar los detalles sobre cómo importar sus datos. \
                     ¿Qué formato de importación de datos desea?",
                );
                section(ui, tr("Importar Tipo"));
                for f in FileFormat::ALL {
                    if ui.radio_value(&mut self.format, f, f.label()).changed() {
                        self.delimiter = f.default_delimiter();
                        self.path.clear();
                        self.data = None;
                    }
                }
                ui.add_space(10.0);
                ui.label(
                    RichText::new(tf!("Base de datos de destino: {}", self.db))
                        .size(11.5)
                        .color(theme::TEXT_MUTED()),
                );
            }
            1 => {
                wizard_title(ui, tr("Elija el archivo de origen y cómo leerlo."));
                let hint = format!("archivo.{}", self.format.ext());
                if path_row(ui, tr("Archivo:"), &mut self.path, &hint) {
                    *out = ImportOut::Pick(PickRequest::open(
                        FileTarget::Import,
                        tr("Abrir archivo para importar"),
                        format_filter(self.format),
                        &self.path,
                    ));
                }
                ui.add_space(8.0);
                egui::Grid::new("imp_opts").spacing([10.0, 8.0]).show(ui, |ui| {
                    if self.format == FileFormat::Xlsx {
                        ui.label(tr("Hoja:"));
                        ComboBox::from_id_salt("imp_sheet")
                            .selected_text(if self.sheet.is_empty() { tr("(primera)").to_string() } else { self.sheet.clone() })
                            .width(220.0)
                            .show_ui(ui, |ui| {
                                for s in self.sheets.clone() {
                                    ui.selectable_value(&mut self.sheet, s.clone(), s);
                                }
                            });
                        if ui.small_button("↻").on_hover_text(tr("Leer las hojas del libro")).clicked() {
                            *out = ImportOut::LoadSheets;
                        }
                        ui.end_row();
                    } else {
                        ui.label(tr("Delimitador de campo:"));
                        delimiter_combo(ui, "imp_delim", &mut self.delimiter);
                        ui.end_row();
                        ui.label(tr("Calificador de texto:"));
                        ui.checkbox(&mut self.quote, tr("Comillas dobles (\")"));
                        ui.end_row();
                    }
                    ui.label(tr("Encabezado:"));
                    ui.checkbox(&mut self.header, tr("La primera fila contiene los nombres de campo"));
                    ui.end_row();
                    ui.label(tr("Valores vacíos:"));
                    ui.checkbox(&mut self.empty_null, tr("Importar como NULL"));
                    ui.end_row();
                });
                if let Some(e) = &self.error {
                    ui.add_space(6.0);
                    ui.colored_label(theme::rgb(190, 40, 40), e);
                }
            }
            2 => {
                wizard_title(ui, tr("Elija la tabla de destino y revise los datos leídos."));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.new_table, false, tr("Tabla existente:"));
                    ui.add_enabled_ui(!self.new_table && !self.tables.is_empty(), |ui| {
                        ComboBox::from_id_salt("imp_target")
                            .selected_text(self.target.clone())
                            .width(220.0)
                            .show_ui(ui, |ui| {
                                for t in self.tables.clone() {
                                    ui.selectable_value(&mut self.target, t.clone(), t);
                                }
                            });
                    });
                });
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.new_table, true, tr("Nueva tabla:"));
                    ui.add_enabled(
                        self.new_table,
                        egui::TextEdit::singleline(&mut self.new_name).desired_width(220.0).hint_text(theme::hint("nombre")),
                    );
                });
                ui.add_space(6.0);
                if self.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr("Leyendo archivo..."));
                    });
                } else if let Some(e) = &self.error {
                    ui.colored_label(theme::rgb(190, 40, 40), e);
                } else if let Some(d) = &self.data {
                    ui.label(
                        RichText::new(tf!("{} fila(s), {} campo(s). Vista previa:", d.rows.len(), d.headers.len()))
                            .size(11.5)
                            .color(theme::TEXT_MUTED()),
                    );
                    preview_table(ui, "imp_prev", &d.headers, &d.rows, 30, 220.0);
                }
            }
            3 => {
                wizard_title(ui, tr("Relacione los campos de origen con los campos de la tabla de destino."));
                if self.loading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr("Leyendo campos de la tabla..."));
                    });
                    return;
                }
                if let Some(e) = &self.error {
                    ui.colored_label(theme::rgb(190, 40, 40), e);
                }
                let headers = self.data.as_ref().map(|d| d.headers.clone()).unwrap_or_default();
                ScrollArea::vertical().id_salt("imp_map").max_height(250.0).show(ui, |ui| {
                    egui::Grid::new("imp_map_g").striped(true).spacing([20.0, 4.0]).show(ui, |ui| {
                        ui.label(RichText::new(tr("Campo de destino")).strong());
                        ui.label(RichText::new(tr("Campo de origen")).strong());
                        ui.end_row();
                        for (i, t) in self.target_cols.iter().enumerate() {
                            ui.label(t);
                            let cur = self.mapping.get(i).copied().flatten();
                            ComboBox::from_id_salt(("imp_map_c", i))
                                .selected_text(cur.and_then(|c| headers.get(c).cloned()).unwrap_or_else(|| "(omitir)".into()))
                                .width(220.0)
                                .show_ui(ui, |ui| {
                                    if ui.selectable_label(cur.is_none(), tr("(omitir)")).clicked() {
                                        self.mapping[i] = None;
                                    }
                                    for (hi, h) in headers.iter().enumerate() {
                                        if ui.selectable_label(cur == Some(hi), h).clicked() {
                                            self.mapping[i] = Some(hi);
                                        }
                                    }
                                });
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(tr("Modo de importación:"));
                    ui.radio_value(&mut self.mode, ImportMode::Append, tr("Añadir registros"));
                    ui.add_enabled_ui(!self.new_table, |ui| {
                        ui.radio_value(&mut self.mode, ImportMode::Replace, tr("Vaciar la tabla y añadir"));
                    });
                });
            }
            _ => {
                wizard_title(ui, tr("Pulse «Iniciar» para importar los datos."));
                let rows = self.data.as_ref().map(|d| d.rows.len()).unwrap_or(0);
                ui.label(tf!("Archivo: {}\nDestino: {}.{}{}\nRegistros: {}", self.path, self.db, self.target_table(), if self.new_table { tr(" (nueva)") } else { "" }, rows));
                ui.add_space(6.0);
                run_log(ui, &self.log, &self.done, self.running, 210.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Export wizard
// ---------------------------------------------------------------------------

pub enum ExportOut {
    None,
    Close,
    Pick(PickRequest),
    /// Read the column names of a table.
    LoadColumns(String),
    Start,
}

/// One row of the list of tables to export.
pub struct ExportSource {
    pub name: String,
    pub checked: bool,
    pub path: String,
    /// Columns and whether they are exported; `None` = not read yet.
    pub columns: Option<Vec<(String, bool)>>,
    pub all_columns: bool,
}

impl ExportSource {
    fn new(name: &str) -> Self {
        Self { name: name.into(), checked: false, path: String::new(), columns: None, all_columns: true }
    }
}

const STEP_FORMAT: usize = 0;
const STEP_FILES: usize = 1;
const STEP_COLUMNS: usize = 2;
const STEP_OPTIONS: usize = 3;
const STEP_RUN: usize = 4;

pub struct ExportWizard {
    pub conn_id: String,
    pub db: String,
    /// Table (or view) the wizard was opened on; the filter is its own.
    pub table: String,
    pub step: usize,
    pub format: ExportFormat,
    opts: ExportOptions,
    pub sources: Vec<ExportSource>,
    /// Row waiting for the path of the file dialog.
    pick_for: usize,
    /// Row whose columns are shown.
    columns_of: usize,
    pub loading: bool,
    pub error: Option<String>,
    pub advanced: bool,
    first_list: bool,
    where_clause: String,
    order_by: String,
    use_filter: bool,
    pub progress: Arc<Progress>,
    pub running: bool,
    pub done: Option<Result<String, String>>,
    /// Files of the last run.
    written: Vec<std::path::PathBuf>,
    profiles: Profiles,
    profile_name: String,
    /// Rows already loaded (result of a query) instead of a table:
    /// column names and values (None = NULL).
    pub rows: Option<Arc<LoadedRows>>,
}

/// Combo box over a fixed list of values.
fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, items: &[(T, &'static str)]) {
    let current = items.iter().find(|(v, _)| v == value).map(|(_, l)| tr(l)).unwrap_or_default();
    ComboBox::from_id_salt(id).selected_text(current).width(170.0).show_ui(ui, |ui| {
        for (v, l) in items {
            ui.selectable_value(value, *v, tr(l));
        }
    });
}

fn short_edit(ui: &mut egui::Ui, value: &mut String, max: usize) {
    ui.add(egui::TextEdit::singleline(value).desired_width(40.0).char_limit(max));
}

/// Window size of the wizard and the dump report, within small screens.
/// Shade over the main window: nothing behind can be clicked.
pub(crate) fn shade(ctx: &egui::Context, id: &str) {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new(id)).order(egui::Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
        ui.allocate_rect(screen, Sense::click_and_drag());
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(90));
    });
}

pub(crate) fn report_size(ctx: &egui::Context) -> Vec2 {
    let screen = ctx.screen_rect().size();
    Vec2::new((screen.x - 40.0).min(760.0), (screen.y - 80.0).min(520.0))
}

/// Counters, log, progress bar and result of an export or a dump.
pub(crate) fn run_report(
    ui: &mut egui::Ui,
    info: &[(&str, String)],
    p: &Progress,
    running: bool,
    done: &Option<Result<String, String>>,
) {
    egui::Grid::new("run_report").num_columns(2).min_col_width(150.0).spacing([12.0, 5.0]).show(ui, |ui| {
        for (k, v) in info {
            ui.label(*k);
            ui.add(egui::Label::new(v.as_str()).truncate());
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    let height = (ui.available_height() - 66.0).max(60.0);
    run_log(ui, &p.log, &None, false, height);
    let (total, n) = (Progress::get(&p.total), Progress::get(&p.processed));
    let ratio = match done {
        Some(Ok(_)) => 1.0,
        _ if total > 0 => (n as f32 / total as f32).min(1.0),
        _ => 0.0,
    };
    ui.add(egui::ProgressBar::new(ratio).text(format!("{:.0}%", (ratio * 100.0).floor())));
    match done {
        Some(Ok(m)) => {
            ui.add(egui::Label::new(RichText::new(m).color(theme::rgb(30, 130, 60))).truncate());
        }
        Some(Err(e)) => {
            ui.add(egui::Label::new(RichText::new(e).color(theme::rgb(190, 40, 40))).truncate()).on_hover_text(e);
        }
        None => {}
    }
    if running {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// "Abrir...": the file written, or its folder.
pub(crate) fn open_menu(ui: &mut egui::Ui, path: Option<&std::path::Path>, enabled: bool) {
    ui.add_enabled_ui(enabled && path.is_some(), |ui| {
        ui.menu_button(tr("Abrir... ⏷"), |ui| {
            let Some(p) = path else { return };
            if ui.button(tr("Abrir archivo")).clicked() {
                open_external(p);
                ui.close_menu();
            }
            if ui.button(tr("Abrir carpeta contenedora")).clicked() {
                open_external(p.parent().unwrap_or(p));
                ui.close_menu();
            }
        });
    });
}

impl ExportWizard {
    /// Export of the rows of a query result, as shown (with their sort).
    pub fn for_rows(conn_id: &str, db: &str, columns: Vec<String>, rows: Vec<Vec<Option<String>>>) -> Self {
        let mut w = Self::new(conn_id, db, Vec::new(), tr("Resultado de la consulta"), "", "");
        w.sources[0].columns = Some(columns.iter().map(|c| (c.clone(), true)).collect());
        w.rows = Some(Arc::new((columns, rows)));
        w.sources[0].path = w.suggested_path(0);
        w
    }

    pub fn new(conn_id: &str, db: &str, tables: Vec<String>, table: &str, where_clause: &str, order_by: &str) -> Self {
        let mut sources: Vec<ExportSource> = tables.iter().map(|t| ExportSource::new(t)).collect();
        // Views are not in the list of tables.
        let at = sources.iter().position(|s| s.name == table).unwrap_or_else(|| {
            sources.insert(0, ExportSource::new(table));
            0
        });
        sources[at].checked = true;
        let mut w = Self {
            conn_id: conn_id.into(),
            db: db.into(),
            table: table.into(),
            step: STEP_FORMAT,
            format: ExportFormat::Csv,
            opts: ExportOptions::default(),
            sources,
            pick_for: at,
            columns_of: at,
            loading: false,
            error: None,
            advanced: false,
            first_list: true,
            where_clause: where_clause.into(),
            order_by: order_by.into(),
            use_filter: !where_clause.trim().is_empty(),
            progress: Arc::new(Progress::default()),
            running: false,
            done: None,
            written: Vec::new(),
            profiles: load_profiles(),
            profile_name: String::new(),
            rows: None,
        };
        w.sources[at].path = w.suggested_path(at);
        w
    }

    /// Default file of a row: next to the other files chosen, or in the home folder.
    fn suggested_path(&self, i: usize) -> String {
        let base = if self.rows.is_some() {
            tr("resultado_consulta").to_string()
        } else {
            self.sources[i].name.replace(['/', '\\', '.'], "_")
        };
        let name = format!("{base}.{}", self.format.ext());
        let sibling = self
            .sources
            .iter()
            .filter(|s| s.checked)
            .filter_map(|s| std::path::Path::new(s.path.trim()).parent().filter(|p| !p.as_os_str().is_empty()))
            .next();
        match sibling {
            Some(dir) => dir.join(name).display().to_string(),
            None => home_file(&name),
        }
    }

    /// Path chosen in the file dialog.
    pub fn set_picked_path(&mut self, path: String) {
        if let Some(s) = self.sources.get_mut(self.pick_for) {
            s.path = path;
            s.checked = true;
        }
    }

    fn check(&mut self, i: usize, on: bool) {
        if on && self.sources[i].path.trim().is_empty() {
            self.sources[i].path = self.suggested_path(i);
        }
        self.sources[i].checked = on;
    }

    /// The new format's extension replaces the old one in the chosen paths.
    fn format_changed(&mut self, old: ExportFormat) {
        self.opts.field_delim = if self.format == ExportFormat::Txt { '\t' } else { ',' };
        self.fix_encoding();
        for s in &mut self.sources {
            let p = std::path::Path::new(s.path.trim());
            if p.extension().is_some_and(|e| old.exts().iter().any(|x| e.eq_ignore_ascii_case(x))) {
                s.path = p.with_extension(self.format.ext()).display().to_string();
            }
        }
    }

    fn fix_encoding(&mut self) {
        if !self.format.encodings().contains(&self.opts.encoding) {
            self.opts.encoding = Encoding::Utf8;
        }
    }

    pub fn job(&self) -> ExportJob {
        let sources = self
            .sources
            .iter()
            .filter(|s| s.checked)
            .map(|s| {
                let own = s.name == self.table && self.rows.is_none();
                Source {
                    table: if self.rows.is_some() { "consulta".into() } else { s.name.clone() },
                    columns: s
                        .columns
                        .as_ref()
                        .filter(|_| !s.all_columns)
                        .map(|c| c.iter().filter(|(_, on)| *on).map(|(n, _)| n.clone()).collect()),
                    path: final_path(&s.path, self.format, &self.opts),
                    where_clause: if own && self.use_filter { self.where_clause.clone() } else { String::new() },
                    order_by: if own { self.order_by.clone() } else { String::new() },
                }
            })
            .collect();
        ExportJob { sources, format: self.format, opts: self.opts.clone() }
    }

    /// Called when the job is handed to its thread.
    pub fn started(&mut self, job: &ExportJob) {
        self.running = true;
        self.done = None;
        self.written = job.sources.iter().map(|s| s.path.clone()).collect();
        self.progress.start();
    }

    /// What is missing to export, if anything.
    fn problem(&self) -> Option<String> {
        let mut paths = std::collections::HashSet::new();
        let mut any = false;
        for s in self.sources.iter().filter(|s| s.checked) {
            any = true;
            if s.path.trim().is_empty() {
                return Some(tf!("Falta el archivo de destino de {}.", s.name));
            }
            if !paths.insert(final_path(&s.path, self.format, &self.opts)) {
                return Some(tf!("Dos tablas usan el mismo archivo: {}", s.path.trim()));
            }
            if !s.all_columns && s.columns.as_ref().is_some_and(|c| c.iter().all(|(_, on)| !on)) {
                return Some(tf!("No hay columnas elegidas en {}.", s.name));
            }
        }
        (!any).then(|| tr("Elija al menos una tabla.").to_string())
    }

    pub fn show(&mut self, ctx: &egui::Context) -> ExportOut {
        let mut out = ExportOut::None;
        let mut open = true;
        let size = report_size(ctx);
        egui::Window::new(tf!("Asistente de Exportación · {}", self.table))
            .id(egui::Id::new("export_wizard"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let body = Vec2::new(size.x, size.y - 40.0);
                ui.allocate_ui(body, |ui| {
                    ui.set_min_size(body);
                    ui.set_max_size(body);
                    ui.vertical(|ui| self.body(ui, &mut out));
                });
                ui.separator();
                self.buttons(ui, &mut out);
            });
        if self.advanced {
            self.ui_advanced(ctx);
        }
        if !open && !self.running {
            out = ExportOut::Close;
        }
        out
    }

    fn buttons(&mut self, ui: &mut egui::Ui, out: &mut ExportOut) {
        let finished = self.done.is_some() && !self.running;
        let before = self.step;
        ui.horizontal(|ui| {
            self.profile_menus(ui);
            if self.step == STEP_RUN {
                open_menu(ui, self.written.first().map(|p| p.as_path()), finished && self.written[..].iter().any(|p| p.exists()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.running {
                    if ui.button(tr("Cancelar")).clicked() {
                        self.progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                } else if ui.button(if finished { tr("Cerrar") } else { tr("Cancelar") }).clicked() {
                    *out = ExportOut::Close;
                }
                let ready = self.problem().is_none();
                if self.step == STEP_RUN {
                    let start = egui::Button::new(RichText::new(tr("Iniciar")).strong());
                    if crate::ui::app::recorder::mk(ui.add_enabled(!self.running && ready, start), "btn:Iniciar").clicked() {
                        *out = ExportOut::Start;
                    }
                }
                let forward = self.step < STEP_RUN && (self.step == STEP_FORMAT || ready);
                if ui.add_enabled(self.step < STEP_RUN && ready, egui::Button::new(">>")).clicked() {
                    self.step = STEP_RUN;
                }
                if ui.add_enabled(forward, egui::Button::new(tr("Siguiente >"))).clicked() {
                    self.step += 1;
                }
                let back = self.step > 0 && !self.running;
                if ui.add_enabled(back, egui::Button::new(tr("< Anterior"))).clicked() {
                    self.step -= 1;
                }
                if ui.add_enabled(back, egui::Button::new("<<")).clicked() {
                    self.step = STEP_FORMAT;
                }
            });
        });
        if self.step != before {
            // Another run starts with a clean report.
            self.error = None;
            self.done = None;
            self.advanced = false;
            self.progress = Arc::new(Progress::default());
            if self.step == STEP_COLUMNS && !self.sources.get(self.columns_of).is_some_and(|s| s.checked) {
                self.columns_of = self.sources.iter().position(|s| s.checked).unwrap_or(0);
            }
        }
    }

    fn profile_menus(&mut self, ui: &mut egui::Ui) {
        if self.running {
            return;
        }
        ui.menu_button(tr("Guardar Perfil ⏷"), |ui| {
            ui.set_min_width(220.0);
            ui.label(tr("Nombre del perfil:"));
            ui.text_edit_singleline(&mut self.profile_name);
            let name = self.profile_name.trim().to_string();
            if ui.add_enabled(!name.is_empty(), egui::Button::new(tr("Guardar"))).clicked() {
                self.profiles.insert(name, Profile { format: self.format, opts: self.opts.clone() });
                self.error = save_profiles(&self.profiles).err();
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
                        let p = self.profiles[&name].clone();
                        let old = std::mem::replace(&mut self.format, p.format);
                        self.format_changed(old);
                        self.opts = p.opts;
                        self.fix_encoding();
                        self.profile_name = name.clone();
                        ui.close_menu();
                    }
                    if ui.small_button("✕").on_hover_text(tr("Eliminar perfil")).clicked() {
                        self.profiles.remove(&name);
                        self.error = save_profiles(&self.profiles).err();
                        ui.close_menu();
                    }
                });
            }
        });
    }

    fn body(&mut self, ui: &mut egui::Ui, out: &mut ExportOut) {
        match self.step {
            STEP_FORMAT => {
                wizard_title(
                    ui,
                    if self.rows.is_some() {
                        tr("Este asistente le permite exportar el resultado de la consulta. ¿Qué formato de exportación desea?")
                    } else {
                        tr("Este asistente le permite exportar los datos de la tabla. ¿Qué formato de exportación desea?")
                    },
                );
                section(ui, tr("Exportar formato"));
                let old = self.format;
                for f in ExportFormat::ALL {
                    ui.radio_value(&mut self.format, f, f.label());
                    ui.add_space(4.0);
                }
                if self.format != old {
                    self.format_changed(old);
                }
            }
            STEP_FILES => self.ui_files(ui, out),
            STEP_COLUMNS => self.ui_columns(ui, out),
            STEP_OPTIONS => {
                wizard_title(ui, tr("Puede definir algunas opciones adicionales."));
                ScrollArea::vertical().id_salt("exp_opts_scroll").auto_shrink([false, false]).show(ui, |ui| self.ui_options(ui));
            }
            _ => {
                wizard_title(
                    ui,
                    tr("Hemos reunido toda la información que el asistente necesita para exportar los datos. Pulse «Iniciar» para comenzar."),
                );
                let picked: Vec<&ExportSource> = self.sources.iter().filter(|s| s.checked).collect();
                let source = match &picked[..] {
                    [s] => s.name.clone(),
                    l => tf!("{} tablas", l.len()),
                };
                let p = &self.progress;
                let info = [
                    (tr("Tabla de origen:"), source),
                    (tr("Total:"), Progress::get(&p.total).to_string()),
                    (tr("Procesado:"), Progress::get(&p.processed).to_string()),
                    (tr("Errores:"), Progress::get(&p.errors).to_string()),
                    (tr("Hora:"), clock_text(p.elapsed())),
                ];
                if !self.running && self.done.is_none() && !(self.opts.append && self.format.can_append()) {
                    let n = picked.iter().filter(|s| final_path(&s.path, self.format, &self.opts).exists()).count();
                    if n > 0 {
                        let warn = tf!("{} archivo(s) de destino ya existen y se reemplazarán.", n);
                        ui.label(RichText::new(warn).color(theme::RO_TEXT()));
                        ui.add_space(4.0);
                    }
                }
                run_report(ui, &info, p, self.running, &self.done);
            }
        }
        if let Some(e) = &self.error {
            ui.label(RichText::new(e).color(theme::rgb(190, 40, 40)));
        }
    }

    fn ui_files(&mut self, ui: &mut egui::Ui, out: &mut ExportOut) {
        wizard_title(ui, tr("Seleccione el archivo de exportación y defina algunas opciones adicionales."));
        const ROW: f32 = 24.0;
        let name_w = 230.0;
        let height = ui.available_height() - 62.0;
        let mut toggled = None;
        egui::Frame::none().stroke(Stroke::new(1.0, theme::BORDER_LIGHT())).fill(theme::BG_PANEL()).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                ui.set_height(ROW);
                ui.add_space(48.0);
                ui.allocate_ui_with_layout(Vec2::new(name_w, ROW), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_min_width(name_w);
                    ui.label(RichText::new(tr("Fuente")).strong());
                });
                ui.label(RichText::new(tr("Exportar a")).strong());
            });
            let mut area = ScrollArea::vertical().id_salt("exp_tables").max_height(height - ROW).auto_shrink([false, false]);
            if self.first_list {
                // The table the wizard was opened on comes into view.
                self.first_list = false;
                area = area.vertical_scroll_offset((self.pick_for as f32 - 3.0).max(0.0) * ROW);
            }
            area.show_rows(ui, ROW, self.sources.len(), |ui, range| {
                for i in range {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
                    if self.sources[i].checked {
                        ui.painter().rect_filled(rect, 0.0, theme::SELECTION_BG());
                    }
                    let mut row = ui.new_child(
                        egui::UiBuilder::new().id_salt(i).max_rect(rect.shrink2(Vec2::new(6.0, 1.0))).layout(Layout::left_to_right(Align::Center)),
                    );
                    let mut on = self.sources[i].checked;
                    if row.add_enabled(self.rows.is_none(), egui::Checkbox::without_text(&mut on)).changed() {
                        toggled = Some((i, on));
                    }
                    let (icon, _) = row.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    crate::icons::draw_mini_table_icon(row.painter(), icon.center());
                    row.allocate_ui_with_layout(Vec2::new(name_w, ROW - 2.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_min_width(name_w);
                        let r = ui.add(egui::Label::new(self.sources[i].name.as_str()).truncate().sense(Sense::click()));
                        if r.clicked() && self.rows.is_none() {
                            toggled = Some((i, !self.sources[i].checked));
                        }
                    });
                    if self.sources[i].checked {
                        let w = row.available_width() - 40.0;
                        row.add(egui::TextEdit::singleline(&mut self.sources[i].path).desired_width(w));
                        if row.small_button("...").on_hover_text(tr("Examinar...")).clicked() {
                            self.pick_for = i;
                            *out = ExportOut::Pick(PickRequest::save(
                                FileTarget::Export,
                                tr("Guardar exportación como"),
                                vec![(self.format.label(), self.format.exts()), (tr("Todos"), &["*"][..])],
                                &self.sources[i].path,
                            ));
                        }
                    }
                }
            });
        });
        if let Some((i, on)) = toggled {
            self.check(i, on);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.rows.is_none(), |ui| {
                ui.menu_button(tr("Seleccionar todo ⏷"), |ui| {
                    for (label, on) in [(tr("Seleccionar todo"), true), (tr("No seleccionar nada"), false)] {
                        if ui.button(label).clicked() {
                            (0..self.sources.len()).for_each(|i| self.check(i, on));
                            ui.close_menu();
                        }
                    }
                });
            });
            if let Some(p) = self.problem() {
                ui.label(RichText::new(p).color(theme::RO_TEXT()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("Avanzado")).clicked() {
                    self.advanced = !self.advanced;
                }
            });
        });
    }

    /// Encoding and date suffix of the files.
    fn ui_advanced(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut close = false;
        egui::Window::new(tr("Opciones avanzadas"))
            .id(egui::Id::new("export_advanced"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("exp_adv").spacing([12.0, 8.0]).show(ui, |ui| {
                    let encodings = self.format.encodings();
                    if !encodings.is_empty() {
                        ui.label(tr("Codificación:"));
                        let items: Vec<_> = Encoding::ALL.into_iter().filter(|(e, _)| encodings.contains(e)).collect();
                        choice(ui, "exp_enc", &mut self.opts.encoding, &items);
                        ui.end_row();
                    }
                    ui.checkbox(&mut self.opts.add_timestamp, tr("Agregar indicador de tiempo"));
                    ui.add_enabled_ui(self.opts.add_timestamp, |ui| {
                        let items: Vec<(usize, &'static str)> = TIMESTAMPS.iter().enumerate().map(|(i, t)| (i, t.0)).collect();
                        choice(ui, "exp_ts", &mut self.opts.timestamp, &items);
                    });
                    ui.end_row();
                });
                ui.add_space(6.0);
                ui.vertical_centered(|ui| close = ui.button(tr("Aceptar")).clicked());
            });
        self.advanced = open && !close;
    }

    fn ui_columns(&mut self, ui: &mut egui::Ui, out: &mut ExportOut) {
        wizard_title(ui, tr("Puede elegir qué columnas exportar."));
        ui.horizontal(|ui| {
            ui.label(tr("Tabla de origen:"));
            let name = self.sources[self.columns_of].name.clone();
            ComboBox::from_id_salt("exp_cols_of").selected_text(name).width(300.0).show_ui(ui, |ui| {
                for (i, s) in self.sources.iter().enumerate().filter(|(_, s)| s.checked) {
                    ui.selectable_value(&mut self.columns_of, i, &s.name);
                }
            });
        });
        ui.add_space(4.0);
        ui.label(tr("Campos disponibles:"));
        let height = ui.available_height() - 60.0;
        let source = &mut self.sources[self.columns_of];
        if source.columns.is_none() && !self.loading && self.error.is_none() {
            self.loading = true;
            *out = ExportOut::LoadColumns(source.name.clone());
        }
        egui::Frame::none().stroke(Stroke::new(1.0, theme::BORDER_LIGHT())).fill(theme::BG_PANEL()).inner_margin(6.0).show(ui, |ui| {
            ScrollArea::vertical().id_salt("exp_cols").max_height(height).auto_shrink([false, false]).show(ui, |ui| {
                match &mut source.columns {
                    Some(cols) => {
                        ui.add_enabled_ui(!source.all_columns, |ui| {
                            for (name, on) in cols {
                                if source.all_columns {
                                    ui.checkbox(&mut true, name.as_str());
                                } else {
                                    ui.checkbox(on, name.as_str());
                                }
                            }
                        });
                    }
                    None if self.loading => {
                        ui.spinner();
                    }
                    None => {}
                }
            });
        });
        ui.add_space(6.0);
        let problem = self.problem();
        let source = &mut self.sources[self.columns_of];
        ui.horizontal(|ui| {
            for (label, all) in [(tr("Seleccionar todo"), true), (tr("No seleccionar nada"), false)] {
                if ui.add_enabled(!source.all_columns, egui::Button::new(label)).clicked() {
                    source.columns.iter_mut().flatten().for_each(|(_, on)| *on = all);
                }
            }
            ui.checkbox(&mut source.all_columns, tr("Todos los Campos"));
            if let Some(p) = problem {
                ui.label(RichText::new(p).color(theme::RO_TEXT()));
            }
        });
    }

    fn ui_options(&mut self, ui: &mut egui::Ui) {
        let f = self.format;
        let o = &mut self.opts;
        if f.can_append() {
            ui.checkbox(&mut o.append, tr("Anexar")).on_hover_text(tr("Añade los registros al final del archivo si ya existe"));
        }
        if self.rows.is_none() {
            ui.checkbox(&mut o.continue_on_error, tr("Continuar en error"))
                .on_hover_text(tr("Si una tabla falla, sigue con las demás"));
        }
        if !self.where_clause.trim().is_empty() {
            ui.checkbox(&mut self.use_filter, tf!("Solo los del filtro actual ({})", self.where_clause.trim()));
        }
        ui.add_space(8.0);
        section(ui, tr("Formatos de archivo"));
        egui::Grid::new("exp_file_opts").num_columns(2).min_col_width(170.0).spacing([10.0, 8.0]).show(ui, |ui| {
            if f.is_delimited() || matches!(f, ExportFormat::Html | ExportFormat::Xlsx) {
                ui.checkbox(&mut o.header, tr("Incluir títulos en columnas"));
                ui.end_row();
            }
            match f {
                ExportFormat::Txt | ExportFormat::Csv => {
                    ui.label(tr("Delimitador de Registro:"));
                    choice(ui, "exp_rec", &mut o.record_delim, &RecordDelim::ALL);
                    ui.end_row();
                    ui.label(tr("Delimitador de campo:"));
                    delimiter_combo(ui, "exp_delim", &mut o.field_delim);
                    ui.end_row();
                    ui.label(tr("Calificador de texto:"));
                    let items = [(Some('"'), "\""), (Some('\''), "'"), (None, n_("Ninguno"))];
                    choice(ui, "exp_qual", &mut o.qualifier, &items);
                    ui.end_row();
                    ui.label("");
                    ui.add_enabled(o.qualifier.is_some(), egui::Checkbox::new(&mut o.qualify_all, tr("Calificar todos los valores")))
                        .on_hover_text(tr("Destildado: solo los que contienen delimitadores, comillas o saltos de línea"));
                    ui.end_row();
                }
                ExportFormat::Json => {
                    ui.label(tr("Estilo:"));
                    choice(ui, "exp_json", &mut o.json_style, &JsonStyle::ALL);
                    ui.end_row();
                }
                ExportFormat::Xml => {
                    ui.label(tr("Etiqueta raíz:"));
                    ui.add(egui::TextEdit::singleline(&mut o.xml_root).desired_width(170.0));
                    ui.end_row();
                    ui.label(tr("Etiqueta de registro:"));
                    ui.add(egui::TextEdit::singleline(&mut o.xml_record).desired_width(170.0));
                    ui.end_row();
                    ui.checkbox(&mut o.xml_attributes, tr("Campos como atributos"));
                    ui.end_row();
                }
                ExportFormat::Html => {
                    ui.checkbox(&mut o.html_style, tr("Incluir estilos (CSS)"));
                    ui.end_row();
                }
                ExportFormat::Sql => {
                    ui.label(tr("Registros por INSERT:"));
                    ui.add(egui::DragValue::new(&mut o.rows_per_insert).range(1..=1000));
                    ui.end_row();
                    ui.checkbox(&mut o.transaction, tr("Usar transacción (BEGIN / COMMIT)"));
                    ui.end_row();
                    ui.checkbox(&mut o.sql_mode, tr("Fijar SQL_MODE (MySQL / MariaDB)"))
                        .on_hover_text(tr("Conserva los id = 0 y las fechas 0000-00-00, y evita problemas si el destino usa NO_BACKSLASH_ESCAPES."));
                    ui.end_row();
                    if self.rows.is_none() {
                        ui.checkbox(&mut o.utc, tr("Fechas TIMESTAMP en UTC (MySQL / MariaDB)"))
                            .on_hover_text(tr("Evita que la hora se corra si los servidores tienen distinta zona horaria."));
                        ui.end_row();
                    }
                    ui.label(RichText::new(tr("Solo registros; para incluir la estructura use «Archivo de volcado SQL».")).color(theme::TEXT_MUTED()));
                    ui.end_row();
                }
                ExportFormat::Xlsx => {
                    ui.checkbox(&mut o.excel_dates, tr("Fechas como fechas de Excel"));
                    ui.end_row();
                }
            }
        });
        if f == ExportFormat::Sql {
            return;
        }
        ui.add_space(8.0);
        section(ui, tr("Formato de datos"));
        egui::Grid::new("exp_data_opts").num_columns(2).min_col_width(170.0).spacing([10.0, 8.0]).show(ui, |ui| {
            if f.has_data_format() {
                ui.checkbox(&mut o.blank_if_zero, tr("En blanco si es cero"));
                ui.end_row();
                ui.checkbox(&mut o.zero_pad_dates, tr("Fecha de relleno cero")).on_hover_text("01/02/2026 · 1/2/2026");
                ui.end_row();
                ui.label(tr("Fecha de orden:"));
                choice(ui, "exp_order", &mut o.date_order, &DateOrder::ALL);
                ui.end_row();
                ui.label(tr("Fecha delimitador:"));
                short_edit(ui, &mut o.date_delim, 3);
                ui.end_row();
                ui.label(tr("Hora delimitadora:"));
                short_edit(ui, &mut o.time_delim, 3);
                ui.end_row();
                // JSON numbers always use a point.
                if f != ExportFormat::Json {
                    ui.label(tr("Símbolo decimal:"));
                    short_edit(ui, &mut o.decimal, 1);
                    ui.end_row();
                }
            }
            if !matches!(f, ExportFormat::Json | ExportFormat::Xml) {
                ui.label(tr("Valor de NULL:"));
                ui.add(egui::TextEdit::singleline(&mut o.null_text).desired_width(120.0).hint_text(theme::hint(tr("(vacío)"))));
                ui.end_row();
            }
            if self.rows.is_none() {
                ui.label(tr("Codificando Datos Binarios:"));
                choice(ui, "exp_bin", &mut o.binary, &BinaryText::ALL);
                ui.end_row();
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Options of an SQL dump (MySQL/MariaDB)
// ---------------------------------------------------------------------------

/// Asked between the file name and the dump itself.
pub struct DumpOptionsDialog {
    pub conn_id: String,
    pub db: String,
    pub tables: Option<Vec<String>>,
    pub with_data: bool,
    pub path: String,
    pub opts: DumpOptions,
}

impl DumpOptionsDialog {
    /// Draws the window; `Some(true)` = go on, `Some(false)` = cancel.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<bool> {
        let mut answer = None;
        let screen = ctx.screen_rect();
        shade(ctx, "dump_options_shade");
        let mut open = true;
        let width = (screen.width() - 40.0).min(580.0);
        egui::Window::new(tr("Opciones del volcado SQL"))
            .id(egui::Id::new("dump_options"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_width(width);
                wizard_title(ui, tr("Tilde lo que quiera agregar al volcado. Sin nada tildado se genera el volcado normal."));
                ScrollArea::vertical().max_height((screen.height() - 190.0).max(120.0)).show(ui, |ui| self.ui_options(ui));
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(tr("Tildar recomendadas")).clicked() {
                        self.opts.check_recommended();
                    }
                    if ui.button(tr("Destildar todo")).clicked() {
                        self.opts = DumpOptions { rows_per_insert: self.opts.rows_per_insert, ..Default::default() };
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr("Cancelar")).clicked() {
                            answer = Some(false);
                        }
                        if ui.button(RichText::new(tr("Continuar")).strong()).clicked() {
                            answer = Some(true);
                        }
                    });
                });
            });
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            answer = Some(false);
        }
        answer
    }

    fn ui_options(&mut self, ui: &mut egui::Ui) {
        let data = self.with_data;
        let o = &mut self.opts;
        let item = |ui: &mut egui::Ui, enabled: bool, value: &mut bool, label: &str, help: &str| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.checkbox(value, label);
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.add(egui::Label::new(RichText::new(help).size(11.0).color(theme::TEXT_MUTED())).wrap());
                });
            });
            ui.add_space(3.0);
        };
        section(ui, tr("Al importar en el servidor destino"));
        item(ui, true, &mut o.sql_mode, tr("Fijar SQL_MODE (recomendado)"), tr("Conserva los id = 0 y las fechas 0000-00-00, y evita problemas si el destino usa NO_BACKSLASH_ESCAPES."));
        item(ui, true, &mut o.utc, tr("Fechas TIMESTAMP en UTC (recomendado)"), tr("Evita que la hora se corra si los servidores tienen distinta zona horaria."));
        item(ui, data, &mut o.no_unique_checks, tr("Desactivar UNIQUE_CHECKS"), tr("Carga más rápida de tablas grandes. Solo si el destino no tiene ya esos registros."));
        section(ui, tr("Estructura"));
        item(ui, true, &mut o.portable_collations, tr("Colaciones compatibles con otros servidores"), tr("Cambia las colaciones uca1400 y 0900 por utf8mb4_unicode_ci o utf8mb4_bin, que existen en versiones anteriores."));
        item(ui, true, &mut o.keep_tables, tr("No borrar las tablas existentes"), tr("Omite DROP TABLE y usa CREATE TABLE IF NOT EXISTS. Si ya hay registros con la misma clave, la importación da error."));
        section(ui, tr("Registros"));
        item(ui, data, &mut o.snapshot, tr("Lectura consistente (recomendado)"), tr("Todas las tablas InnoDB se leen como estaban en un mismo instante, aunque se modifiquen durante el volcado."));
        item(ui, data, &mut o.multi_rows, tr("Varios registros por INSERT"), tr("Archivo más chico e importación más rápida. Cada INSERT se limita a 1 MB, salvo que un solo registro sea mayor."));
        ui.add_enabled_ui(data && o.multi_rows, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(22.0);
                ui.label(tr("Registros por INSERT:"));
                ui.add(egui::DragValue::new(&mut o.rows_per_insert).range(2..=10_000));
            });
        });
    }
}

// ---------------------------------------------------------------------------
// Report of an SQL dump
// ---------------------------------------------------------------------------

pub struct DumpRun {
    pub server: String,
    pub db: String,
    pub path: std::path::PathBuf,
    pub progress: Arc<Progress>,
    pub done: Option<Result<String, String>>,
}

impl DumpRun {
    /// Draws the window; true = close it.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let running = self.done.is_none();
        let (mut open, mut close) = (true, false);
        let size = report_size(ctx);
        egui::Window::new(tf!("Archivo de volcado SQL «{}»", self.db))
            .id(egui::Id::new("dump_run"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let body = Vec2::new(size.x, size.y - 40.0);
                ui.allocate_ui(body, |ui| {
                    ui.set_min_size(body);
                    ui.set_max_size(body);
                    let p = &self.progress;
                    let info = [
                        (tr("Servidor:"), self.server.clone()),
                        (tr("Base de datos:"), self.db.clone()),
                        (tr("Volcado a:"), self.path.display().to_string()),
                        (tr("Procesado:"), Progress::get(&p.processed).to_string()),
                        (tr("Errores:"), Progress::get(&p.errors).to_string()),
                        (tr("Transferido:"), Progress::get(&p.written).to_string()),
                        (tr("Hora:"), clock_text(p.elapsed())),
                    ];
                    ui.vertical(|ui| run_report(ui, &info, p, running, &self.done));
                });
                ui.separator();
                ui.horizontal(|ui| {
                    open_menu(ui, Some(&self.path), !running && self.path.exists());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if running {
                            if ui.button(tr("Cancelar")).clicked() {
                                self.progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        } else if ui.button(tr("Cerrar")).clicked() {
                            close = true;
                        }
                    });
                });
            });
        !running && (close || !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)))
    }
}

// ---------------------------------------------------------------------------
// Data transfer dialog
// ---------------------------------------------------------------------------

/// Snapshot of a saved connection for the transfer dialog.
#[derive(Clone)]
pub struct ConnInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub connected: bool,
    pub connecting: bool,
    pub version: String,
    pub databases: Vec<String>,
    /// Opened in "Solo lectura" mode: can be a source, not a target.
    pub read_only: bool,
}

pub enum TransferOut {
    None,
    Close,
    Connect(String),
    LoadTables,
    Pick(PickRequest),
    Start,
    SaveProfile(String),
    LoadProfile(String),
    DeleteProfile(String),
}

pub struct TransferDialog {
    pub step: usize,
    pub src_conn: String,
    pub src_db: String,
    pub to_file: bool,
    pub dst_conn: String,
    pub dst_db: String,
    pub file_path: String,
    pub opts: TransferOptions,
    pub tables: Vec<(String, bool)>,
    pub tables_for: (String, String),
    pub preselect: Vec<String>,
    pub loading: bool,
    pub log: Log,
    pub running: bool,
    pub done: Option<Result<String, String>>,
    pub profile_name: String,
    pub profiles: Vec<String>,
    pub error: Option<String>,
    /// Asks the running transfer to stop.
    pub cancel: Arc<AtomicBool>,
    /// The log shows only the errors.
    pub only_errors: bool,
}

fn conn_combo(ui: &mut egui::Ui, id: &str, conns: &[ConnInfo], sel: &mut String, width: f32) -> bool {
    let name = conns.iter().find(|c| &c.id == sel).map(|c| c.name.clone()).unwrap_or_default();
    let mut changed = false;
    ComboBox::from_id_salt(id).selected_text(name).width(width).show_ui(ui, |ui| {
        for c in conns {
            let label = if c.connected { c.name.clone() } else { tf!("{} (sin conectar)", c.name) };
            if ui.selectable_label(*sel == c.id, label).clicked() {
                *sel = c.id.clone();
                changed = true;
            }
        }
    });
    changed
}

fn db_combo(ui: &mut egui::Ui, id: &str, conn: Option<&ConnInfo>, sel: &mut String, width: f32, allow_new: bool) -> bool {
    let mut changed = false;
    let dbs = conn.map(|c| c.databases.clone()).unwrap_or_default();
    let text = match conn {
        Some(c) if c.connecting => tr("(conectando...)").to_string(),
        Some(c) if !c.connected => tr("(sin conectar)").to_string(),
        _ => sel.clone(),
    };
    ui.horizontal(|ui| {
        ComboBox::from_id_salt(id).selected_text(text).width(width - if allow_new { 0.0 } else { 0.0 }).show_ui(ui, |ui| {
            for d in &dbs {
                if ui.selectable_label(sel == d, d).clicked() {
                    *sel = d.clone();
                    changed = true;
                }
            }
        });
    });
    if allow_new && conn.map(|c| c.connected).unwrap_or(false) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("o escriba:")).size(11.0).color(theme::TEXT_MUTED()));
            if ui.add(egui::TextEdit::singleline(sel).desired_width(width - 70.0)).changed() {
                changed = true;
            }
        });
    }
    changed
}

fn draw_db_glyph(p: &egui::Painter, c: Pos2, color: Color32) {
    let r = Rect::from_center_size(c, Vec2::new(26.0, 30.0));
    p.rect_filled(r, 6.0, color);
    let top = Rect::from_min_size(r.min, Vec2::new(26.0, 8.0));
    p.rect_filled(top, 5.0, color.gamma_multiply(1.35));
    for dy in [2.0_f32, 8.0] {
        p.line_segment(
            [Pos2::new(r.left() + 2.0, c.y + dy), Pos2::new(r.right() - 2.0, c.y + dy)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 140)),
        );
    }
}

fn info_panel(ui: &mut egui::Ui, id: &str, c: Option<&ConnInfo>, width: f32) {
    egui::Frame::none()
        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
        .fill(theme::rgb(250, 251, 253))
        .inner_margin(egui::Margin::same(8.0))
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.set_min_height(118.0);
            ui.label(RichText::new(tr("Información")).strong().size(12.0));
            egui::Grid::new(id).spacing([10.0, 3.0]).show(ui, |ui| {
                let rows: Vec<(&str, String)> = match c {
                    Some(c) => vec![
                        (tr("Tipo de Conexión"), c.kind.clone()),
                        (tr("Nombre de Conexión"), c.name.clone()),
                        (tr("Host"), c.host.clone()),
                        (tr("Puerto"), c.port.to_string()),
                        (
                            tr("Versión de Servidor"),
                            if c.version.is_empty() { "-".into() } else { c.version.chars().take(34).collect() },
                        ),
                    ],
                    None => vec![(tr("Archivo"), tr("Volcado SQL").into())],
                };
                for (k, v) in rows {
                    ui.label(RichText::new(k).size(11.5).color(theme::TEXT_MUTED()));
                    ui.label(RichText::new(v).size(11.5));
                    ui.end_row();
                }
            });
        });
}

impl TransferDialog {
    pub fn new(src_conn: &str, src_db: &str, dst_conn: &str, dst_db: &str, preselect: Vec<String>, with_data: bool) -> Self {
        let opts = TransferOptions {
            create_records: with_data,
            ..Default::default()
        };
        Self {
            step: 0,
            src_conn: src_conn.into(),
            src_db: src_db.into(),
            to_file: false,
            dst_conn: dst_conn.into(),
            dst_db: dst_db.into(),
            file_path: String::new(),
            opts,
            tables: Vec::new(),
            tables_for: (String::new(), String::new()),
            preselect,
            loading: false,
            log: Arc::new(Mutex::new(Vec::new())),
            running: false,
            done: None,
            profile_name: String::new(),
            profiles: Vec::new(),
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
            only_errors: false,
        }
    }

    pub fn selected_tables(&self) -> Vec<String> {
        self.tables.iter().filter(|(_, s)| *s).map(|(t, _)| t.clone()).collect()
    }

    pub fn show(&mut self, ctx: &egui::Context, conns: &[ConnInfo]) -> TransferOut {
        let mut out = TransferOut::None;
        let mut open = true;
        // 66 px more than before for the source -> target band.
        let size = Vec2::new(660.0, 536.0);
        egui::Window::new(tr("Transferencia de datos"))
            .id(egui::Id::new("transfer_dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                // Source and target stay in sight on every step, up to «Iniciar».
                self.ui_route(ui, conns);
                ui.separator();
                let body_h = size.y - 44.0 - 66.0;
                ui.allocate_ui(Vec2::new(size.x, body_h), |ui| {
                    ui.set_min_size(Vec2::new(size.x, body_h));
                    ui.vertical(|ui| match self.step {
                        0 => self.ui_general(ui, conns, &mut out),
                        1 => self.ui_options(ui, conns),
                        2 => self.ui_tables(ui),
                        _ => self.ui_run(ui, &mut out),
                    });
                });
                ui.separator();
                let finished = self.done.is_some() && !self.running;
                ui.horizontal(|ui| {
                    if self.step == 0 {
                        ui.menu_button(tr("Guardar Perfil ⏷"), |ui| {
                            ui.set_min_width(220.0);
                            ui.label(tr("Nombre del perfil:"));
                            ui.text_edit_singleline(&mut self.profile_name);
                            if ui
                                .add_enabled(!self.profile_name.trim().is_empty(), egui::Button::new(tr("Guardar")))
                                .clicked()
                            {
                                out = TransferOut::SaveProfile(self.profile_name.trim().to_string());
                                ui.close_menu();
                            }
                        });
                        ui.menu_button(tr("Cargar Perfil ⏷"), |ui| {
                            ui.set_min_width(220.0);
                            if self.profiles.is_empty() {
                                ui.label(RichText::new(tr("No hay perfiles guardados")).color(theme::TEXT_MUTED()));
                            }
                            for p in self.profiles.clone() {
                                ui.horizontal(|ui| {
                                    if ui.button(&p).clicked() {
                                        out = TransferOut::LoadProfile(p.clone());
                                        ui.close_menu();
                                    }
                                    if ui.small_button("✕").on_hover_text(tr("Eliminar perfil")).clicked() {
                                        out = TransferOut::DeleteProfile(p.clone());
                                        ui.close_menu();
                                    }
                                });
                            }
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        match self.step {
                            0 => {
                                if ui.button(tr("Cancelar")).clicked() {
                                    out = TransferOut::Close;
                                }
                                let ready = self.ready(conns);
                                if crate::ui::app::recorder::mk(ui.add_enabled(ready, egui::Button::new(RichText::new(tr("Siguiente")).strong())), "btn:Siguiente").clicked() {
                                    self.step = 2;
                                    if self.tables_for != (self.src_conn.clone(), self.src_db.clone()) {
                                        out = TransferOut::LoadTables;
                                    }
                                }
                                if ui.button(tr("Opciones")).clicked() {
                                    self.step = 1;
                                }
                            }
                            1 => {
                                if ui.button(RichText::new(tr("Aceptar")).strong()).clicked() {
                                    self.step = 0;
                                }
                            }
                            2 => {
                                if ui.button(tr("Cancelar")).clicked() {
                                    out = TransferOut::Close;
                                }
                                let any = self.tables.iter().any(|(_, s)| *s);
                                if crate::ui::app::recorder::mk(ui.add_enabled(any && !self.loading, egui::Button::new(RichText::new(tr("Siguiente")).strong())), "btn:Siguiente").clicked() {
                                    self.step = 3;
                                }
                                if ui.button(tr("< Anterior")).clicked() {
                                    self.step = 0;
                                }
                            }
                            _ => {
                                let stopping = self.running && self.cancel.load(std::sync::atomic::Ordering::Relaxed);
                                let label = if finished {
                                    tr("Cerrar")
                                } else if stopping {
                                    tr("Cancelando...")
                                } else {
                                    tr("Cancelar")
                                };
                                if crate::ui::app::recorder::mk(ui.add_enabled(!stopping, egui::Button::new(label)), "btn:Cerrar").clicked() {
                                    if self.running {
                                        // Stops after the batch being written.
                                        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                    } else {
                                        out = TransferOut::Close;
                                    }
                                }
                                if crate::ui::app::recorder::mk(
                                    ui.add_enabled(!self.running && !finished, egui::Button::new(RichText::new(tr("Iniciar")).strong())),
                                    "btn:Iniciar",
                                )
                                .clicked()
                                {
                                    out = TransferOut::Start;
                                }
                                if ui.add_enabled(!self.running && !finished, egui::Button::new(tr("< Anterior"))).clicked() {
                                    self.step = 2;
                                }
                            }
                        }
                    });
                });
            });
        if !open && !self.running {
            out = TransferOut::Close;
        }
        out
    }

    /// "source -> target" band under the title bar: connection and database
    /// names on top, server type, host and port below.
    fn ui_route(&self, ui: &mut egui::Ui, conns: &[ConnInfo]) {
        let src = conns.iter().find(|c| c.id == self.src_conn);
        let dst = conns.iter().find(|c| c.id == self.dst_conn);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 58.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 4.0, theme::BG_HEADER());
        let name_font = egui::FontId::proportional(13.0);
        let host_font = egui::FontId::proportional(11.0);
        let half = rect.width() / 2.0;
        let place = |x: f32, glyph: Color32, title: String, sub: String| {
            let c = Pos2::new(x + 24.0, rect.center().y);
            draw_db_glyph(p, c, glyph);
            let clip = Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(x + half - 34.0, rect.bottom()));
            let pc = p.with_clip_rect(clip);
            let tx = c.x + 22.0;
            pc.text(Pos2::new(tx, c.y - 8.0), egui::Align2::LEFT_CENTER, title, name_font.clone(), theme::TEXT_PRIMARY());
            pc.text(Pos2::new(tx, c.y + 10.0), egui::Align2::LEFT_CENTER, sub, host_font.clone(), theme::TEXT_MUTED());
        };
        let db = |d: &str| if d.trim().is_empty() { tr("(sin base de datos)").to_string() } else { d.trim().to_string() };
        let server = |label: &str, c: Option<&ConnInfo>| {
            c.map(|c| {
                let k = if c.kind.is_empty() { String::new() } else { format!("{} · ", c.kind) };
                format!("{label}: {k}{}:{}", c.host, c.port)
            })
            .unwrap_or_else(|| format!("{label}: -"))
        };
        place(
            rect.left() + 6.0,
            theme::rgb(46, 160, 90),
            format!("{} / {}", src.map(|c| c.name.as_str()).unwrap_or("-"), db(&self.src_db)),
            server(tr("Origen"), src),
        );
        let (dst_title, dst_sub) = if self.to_file {
            let f = std::path::Path::new(&self.file_path)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_else(|| tr("Archivo SQL").into());
            (f, tf!("Destino: archivo {}", self.file_path))
        } else {
            (
                format!("{} / {}", dst.map(|c| c.name.as_str()).unwrap_or("-"), db(&self.dst_db)),
                server(tr("Destino"), dst),
            )
        };
        place(rect.center().x + 22.0, theme::rgb(52, 120, 200), dst_title, dst_sub);
        // Arrow between the two
        let ax = rect.center().x;
        let y = rect.center().y;
        let col = theme::TEXT_MUTED();
        p.line_segment([Pos2::new(ax - 16.0, y), Pos2::new(ax + 8.0, y)], Stroke::new(2.0, col));
        p.add(egui::Shape::convex_polygon(
            vec![Pos2::new(ax + 14.0, y), Pos2::new(ax + 6.0, y - 5.0), Pos2::new(ax + 6.0, y + 5.0)],
            col,
            Stroke::NONE,
        ));
    }

    fn ready(&self, conns: &[ConnInfo]) -> bool {
        let src_ok = conns.iter().any(|c| c.id == self.src_conn && c.connected) && !self.src_db.is_empty();
        let dst_ok = if self.to_file {
            !self.file_path.trim().is_empty()
        } else {
            conns.iter().any(|c| c.id == self.dst_conn && c.connected && !c.read_only) && !self.dst_db.trim().is_empty()
        };
        src_ok && dst_ok && !(self.src_conn == self.dst_conn && self.src_db == self.dst_db && !self.to_file)
    }

    fn ui_general(&mut self, ui: &mut egui::Ui, conns: &[ConnInfo], out: &mut TransferOut) {
        let src = conns.iter().find(|c| c.id == self.src_conn).cloned();
        let dst = conns.iter().find(|c| c.id == self.dst_conn).cloned();

        let col_w = (ui.available_width() - 50.0) / 2.0;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(col_w);
                ui.label(RichText::new(tr("Fuente")).strong());
                ui.add_space(22.0);
                egui::Grid::new("tr_src").spacing([8.0, 6.0]).show(ui, |ui| {
                    ui.label(tr("Conexión:"));
                    if conn_combo(ui, "tr_src_conn", conns, &mut self.src_conn, col_w - 100.0) {
                        self.src_db.clear();
                        if !conns.iter().any(|c| c.id == self.src_conn && c.connected) {
                            *out = TransferOut::Connect(self.src_conn.clone());
                        }
                    }
                    ui.end_row();
                    ui.label(tr("Base de datos:"));
                    db_combo(ui, "tr_src_db", src.as_ref(), &mut self.src_db, col_w - 100.0, false);
                    ui.end_row();
                });
                ui.add_space(8.0);
                info_panel(ui, "tr_src_info", src.as_ref(), col_w);
            });
            ui.vertical(|ui| {
                ui.add_space(70.0);
                if ui
                    .add_enabled(!self.to_file && !self.running, egui::Button::new(RichText::new("⬌").size(16.0)))
                    .on_hover_text(tr("Intercambiar fuente y destino"))
                    .clicked()
                {
                    std::mem::swap(&mut self.src_conn, &mut self.dst_conn);
                    std::mem::swap(&mut self.src_db, &mut self.dst_db);
                }
            });
            ui.vertical(|ui| {
                ui.set_width(col_w);
                ui.label(RichText::new(tr("Destino")).strong());
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.to_file, false, tr("Conexión"));
                    ui.radio_value(&mut self.to_file, true, tr("Archivo"));
                });
                egui::Grid::new("tr_dst").spacing([8.0, 6.0]).show(ui, |ui| {
                    if self.to_file {
                        ui.label(tr("Archivo:"));
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut self.file_path).desired_width(col_w - 180.0));
                            if ui.button(tr("Examinar...")).clicked() {
                                let current = if self.file_path.is_empty() {
                                    dirs::home_dir()
                                        .map(|h| h.join(format!("{}.sql", self.src_db)).display().to_string())
                                        .unwrap_or_default()
                                } else {
                                    self.file_path.clone()
                                };
                                *out = TransferOut::Pick(PickRequest::save(
                                    FileTarget::Transfer,
                                    tr("Guardar volcado SQL"),
                                    vec![(tr("SQL (*.sql)"), &["sql"][..])],
                                    &current,
                                ));
                            }
                        });
                        ui.end_row();
                    } else {
                        ui.label(tr("Conexión:"));
                        if conn_combo(ui, "tr_dst_conn", conns, &mut self.dst_conn, col_w - 100.0) {
                            self.dst_db.clear();
                            if !conns.iter().any(|c| c.id == self.dst_conn && c.connected) {
                                *out = TransferOut::Connect(self.dst_conn.clone());
                            }
                        }
                        ui.end_row();
                        ui.label(tr("Base de datos:"));
                        ui.vertical(|ui| {
                            db_combo(ui, "tr_dst_db", dst.as_ref(), &mut self.dst_db, col_w - 100.0, true);
                        });
                        ui.end_row();
                    }
                });
                ui.add_space(4.0);
                info_panel(ui, "tr_dst_info", if self.to_file { None } else { dst.as_ref() }, col_w);
            });
        });
        if self.src_conn == self.dst_conn && self.src_db == self.dst_db && !self.to_file && !self.src_db.is_empty() {
            ui.colored_label(theme::rgb(190, 110, 20), tr("La fuente y el destino son la misma base de datos."));
        }
        if !self.to_file && conns.iter().any(|c| c.id == self.dst_conn && c.read_only) {
            ui.colored_label(theme::RO_TEXT(), tr("La conexión de destino está en modo Solo lectura: no se puede escribir en ella."));
        }
        if let Some(e) = &self.error {
            ui.colored_label(theme::rgb(190, 40, 40), e);
        }
    }

    fn ui_options(&mut self, ui: &mut egui::Ui, conns: &[ConnInfo]) {
        let o = &mut self.opts;
        let kind_of = |id: &str| conns.iter().find(|c| c.id == id).map(|c| c.kind.clone()).unwrap_or_default();
        let src_my = !kind_of(&self.src_conn).contains("Postgre");
        let dst_my = !kind_of(&self.dst_conn).contains("Postgre");
        let my_to_my = src_my && dst_my;
        let same_engine = src_my == dst_my;
        ScrollArea::vertical().id_salt("tr_opts").auto_shrink([false, false]).show(ui, |ui| {
            ui.columns(2, |cols| {
                let ui = &mut cols[0];
                section(ui, tr("Opciones de Tabla"));
                ui.checkbox(&mut o.create_tables, tr("Crear Tablas"));
                ui.add_enabled_ui(o.create_tables, |ui| {
                    ui.indent("tbl_opts", |ui| {
                        ui.checkbox(&mut o.include_indexes, tr("Incluir índices"));
                        ui.checkbox(&mut o.include_foreign_keys, tr("Incluir restricciones de clave foránea"));
                        ui.add_enabled_ui(same_engine, |ui| {
                            ui.checkbox(&mut o.include_checks, tr("Incluir comprobaciones"))
                                .on_disabled_hover_text(tr("Solo entre servidores del mismo motor."));
                        });
                        ui.add_enabled_ui(my_to_my, |ui| {
                            ui.checkbox(&mut o.include_engine, tr("Incluir motor / tipo de tabla"));
                            ui.checkbox(&mut o.include_charset, tr("Incluir conjunto de caracteres")).on_hover_text(
                                "Destildado: las tablas y sus campos usan el conjunto de caracteres \
                                 y la collation por defecto de la base de datos de destino.",
                            );
                        });
                        ui.checkbox(&mut o.include_auto_increment, tr("Incluir incremento automático"));
                        ui.add_enabled_ui(my_to_my, |ui| {
                            ui.checkbox(&mut o.include_other_options, tr("Incluir otras opciones de tabla"))
                                .on_hover_text(tr("ROW_FORMAT, KEY_BLOCK_SIZE, STATS_..., CHECKSUM, etc."));
                        });
                        ui.add_enabled_ui(same_engine, |ui| {
                            ui.checkbox(&mut o.include_triggers, tr("Incluir triggers"))
                                .on_disabled_hover_text(tr("Solo entre servidores del mismo motor."));
                        });
                        ui.checkbox(&mut o.include_defaults, tr("Incluir valores por defecto"));
                    });
                });
                let mut convert = o.name_case != NameCase::Keep;
                if ui.checkbox(&mut convert, tr("Convertir nombre de objeto a")).changed() {
                    o.name_case = if convert { NameCase::Lower } else { NameCase::Keep };
                }
                ui.add_enabled_ui(convert, |ui| {
                    ui.indent("name_case", |ui| {
                        ui.radio_value(&mut o.name_case, NameCase::Lower, tr("Minúscula"));
                        ui.radio_value(&mut o.name_case, NameCase::Upper, tr("Mayúsculas"));
                    });
                });

                let ui = &mut cols[1];
                section(ui, tr("Opciones de Registro"));
                ui.checkbox(&mut o.create_records, tr("Crear Registros"));
                ui.add_enabled_ui(o.create_records, |ui| {
                    ui.indent("rec_opts", |ui| {
                        ui.checkbox(&mut o.lock_target, tr("Bloquear tablas de destino"));
                        ui.add_enabled_ui(!o.single_transaction, |ui| {
                            ui.checkbox(&mut o.use_transaction, tr("Usar Transacción"))
                                .on_hover_text(tr("Una transacción por lote de registros."));
                        });
                        ui.checkbox(&mut o.complete_inserts, tr("Utilizar comandos de inserción completos"));
                        ui.checkbox(&mut o.extended_inserts, tr("Utilizar comandos de inserción prolongados"));
                        ui.add_enabled_ui(o.extended_inserts, |ui| {
                            ui.indent("ext_opts", |ui| {
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut o.limit_statement_size, tr("Tamaño máximo de la sentencia:"));
                                    ui.add_enabled(
                                        o.limit_statement_size,
                                        egui::DragValue::new(&mut o.max_statement_kb).range(16..=16384),
                                    );
                                    ui.label("KB");
                                });
                                ui.horizontal(|ui| {
                                    ui.label(tr("Registros por sentencia:"));
                                    ui.add(egui::DragValue::new(&mut o.rows_per_insert).range(1..=5000));
                                });
                            });
                        });
                        ui.add_enabled_ui(dst_my, |ui| {
                            ui.checkbox(&mut o.delayed_inserts, tr("Utilizar comandos de inserción retrasados"))
                                .on_hover_text(tr("INSERT DELAYED (si el motor de la tabla no lo admite, se usa INSERT)."))
                                .on_disabled_hover_text(tr("Solo MySQL / MariaDB."));
                        });
                        if ui.checkbox(&mut o.insert_ignore, tr("Utilice el ignorar en sentencias de inserción"))
                            .on_hover_text(if dst_my { "INSERT IGNORE" } else { "ON CONFLICT DO NOTHING" })
                            .changed()
                            && o.insert_ignore
                        {
                            o.insert_replace = false;
                        }
                        if ui.checkbox(&mut o.insert_replace, tr("Utilice el reemplazo en sentencias de inserción"))
                            .on_hover_text(if dst_my { "REPLACE INTO" } else { tr("ON CONFLICT (clave primaria) DO UPDATE") })
                            .changed()
                            && o.insert_replace
                        {
                            o.insert_ignore = false;
                        }
                        ui.checkbox(&mut o.hex_blob, tr("Utilizar formato hexadecimal de BLOB")).on_hover_text(
                            "Destildado: los datos binarios que son texto legible se escriben como texto; \
                             el resto, en hexadecimal.",
                        );
                    });
                });

                section(ui, tr("Otras opciones"));
                ui.checkbox(&mut o.continue_on_error, tr("Continuar en error"));
                ui.checkbox(&mut o.lock_source, tr("Bloquear tablas de origen"));
                ui.checkbox(&mut o.create_target_db, tr("Crear Base de datos de destino / esquema si no existe"));
                ui.add_enabled_ui(my_to_my, |ui| {
                    ui.checkbox(&mut o.use_show_create, tr("Utilice DDL para SHOW CREATE TABLE"));
                    ui.add_enabled_ui(o.create_tables && o.include_triggers, |ui| {
                        ui.checkbox(&mut o.include_definer, tr("Incluir definidor"))
                            .on_hover_text(tr("DEFINER de los triggers copiados."));
                    });
                });
                ui.add_enabled_ui(o.create_records, |ui| {
                    ui.checkbox(&mut o.single_transaction, tr("Utilizar transacción única")).on_hover_text(
                        "Todos los registros en una sola transacción: si la transferencia se detiene, \
                         no queda ningún registro copiado.",
                    );
                });
                ui.checkbox(&mut o.drop_target_first, tr("Eliminar objetos de destino antes de crear"));
                ui.add_enabled_ui(o.create_records && !o.drop_target_first, |ui| {
                    ui.checkbox(&mut o.empty_target, tr("Vaciar tablas de destino antes de crear registros"));
                });
            });
        });
    }

    fn ui_tables(&mut self, ui: &mut egui::Ui) {
        wizard_title(ui, tr("Seleccione las tablas que desea transferir."));
        if self.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Leyendo tablas..."));
            });
            return;
        }
        if let Some(e) = &self.error {
            ui.colored_label(theme::rgb(190, 40, 40), e);
        }
        ui.horizontal(|ui| {
            if ui.button(tr("Seleccionar todo")).clicked() {
                self.tables.iter_mut().for_each(|t| t.1 = true);
            }
            if ui.button(tr("Deseleccionar todo")).clicked() {
                self.tables.iter_mut().for_each(|t| t.1 = false);
            }
            let n = self.tables.iter().filter(|t| t.1).count();
            ui.label(RichText::new(tf!("{} de {} seleccionada(s)", n, self.tables.len())).color(theme::TEXT_MUTED()));
        });
        egui::Frame::none()
            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
            .fill(theme::BG_PANEL())
            .inner_margin(egui::Margin::same(6.0))
            .show(ui, |ui| {
                ScrollArea::vertical().id_salt("tr_tables").auto_shrink([false, false]).show(ui, |ui| {
                    for (t, sel) in self.tables.iter_mut() {
                        ui.checkbox(sel, t.as_str());
                    }
                });
            });
    }

    fn ui_run(&mut self, ui: &mut egui::Ui, out: &mut TransferOut) {
        wizard_title(ui, tr("Pulse «Iniciar» para comenzar la transferencia."));
        let n = self.tables.iter().filter(|t| t.1).count();
        let what = match (self.opts.create_tables, self.opts.create_records) {
            (true, true) => tr("estructura y datos"),
            (true, false) => tr("solo estructura"),
            (false, true) => tr("solo datos"),
            _ => "nada",
        };
        ui.label(tf!("{} tabla(s) · {}", n, what));
        ui.add_space(4.0);
        let lines = log_lines(&self.log);
        let errors = log_errors(&lines);
        let finished = self.done.is_some() && !self.running;
        if self.only_errors && !errors.is_empty() {
            self.ui_errors(ui, &errors, 270.0);
        } else {
            run_log(ui, &self.log, &self.done, self.running, if finished { 270.0 } else { 300.0 });
        }
        if finished {
            if self.only_errors {
                ui.add_space(4.0);
                if let Some(r) = &self.done {
                    let (m, c) = match r {
                        Ok(m) => (m, theme::rgb(30, 130, 60)),
                        Err(e) => (e, theme::rgb(190, 40, 40)),
                    };
                    ui.label(RichText::new(m).color(c));
                }
            }
            self.ui_report_bar(ui, &errors, out);
        }
    }

    /// The errors of the transfer, one per table, with the failed SQL.
    fn ui_errors(&self, ui: &mut egui::Ui, errors: &[(String, String)], height: f32) {
        egui::Frame::none()
            .stroke(Stroke::new(1.0, theme::rgb(220, 150, 150)))
            .fill(theme::BG_PANEL())
            .inner_margin(egui::Margin::same(6.0))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("transfer_errors")
                    .max_height(height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, (t, e)) in errors.iter().enumerate() {
                            ui.label(RichText::new(format!("#{}  {t}", i + 1)).strong().size(11.5));
                            ui.label(RichText::new(shown_line(e)).monospace().size(11.0).color(theme::rgb(190, 40, 40)));
                            ui.add_space(6.0);
                        }
                    });
            });
    }

    /// Under a finished transfer: how many errors, switch between the log and
    /// the errors, and save either one to a text file.
    fn ui_report_bar(&mut self, ui: &mut egui::Ui, errors: &[(String, String)], out: &mut TransferOut) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let failed = errors.len() + usize::from(errors.is_empty() && matches!(self.done, Some(Err(_))));
            if failed > 0 {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                let c = rect.center();
                ui.painter().circle_filled(c, 7.5, theme::rgb(208, 48, 48));
                ui.painter().text(c, egui::Align2::CENTER_CENTER, "!", egui::FontId::proportional(11.0), Color32::WHITE);
                ui.label(
                    RichText::new(if failed == 1 { tr("1 error").to_string() } else { tf!("{} errores", failed) })
                        .strong()
                        .color(theme::rgb(190, 40, 40)),
                );
                if !errors.is_empty() {
                    let text = if self.only_errors { tr("Ver registro completo") } else { tr("Ver solo errores") };
                    if ui.button(text).clicked() {
                        self.only_errors = !self.only_errors;
                    }
                }
                if ui.button(tr("Exportar errores...")).on_hover_text(tr("Guarda los errores en un archivo de texto")).clicked() {
                    *out = TransferOut::Pick(PickRequest::save(
                        FileTarget::TransferReport(true),
                        tr("Exportar errores"),
                        vec![(tr("Texto (*.txt)"), &["txt"][..]), (tr("Todos"), &["*"][..])],
                        &home_file(tr("errores_transferencia.txt")),
                    ));
                }
            } else {
                ui.label(RichText::new(tr("Sin errores")).color(theme::rgb(30, 130, 60)));
            }
            if ui.button(tr("Guardar registro...")).on_hover_text(tr("Guarda todo el registro en un archivo de texto")).clicked() {
                *out = TransferOut::Pick(PickRequest::save(
                    FileTarget::TransferReport(false),
                    tr("Guardar registro"),
                    vec![(tr("Texto (*.txt)"), &["txt"][..]), (tr("Todos"), &["*"][..])],
                    &home_file(tr("registro_transferencia.txt")),
                ));
            }
        });
    }
}
