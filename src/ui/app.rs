use crate::db::{self, ActiveConnection};
use crate::icons;
use crate::i18n::{n_, tr};
use crate::tf;
use crate::models::{
    self, ConnectionConfig, DatabaseObjects, DbEngine, ObjectKind, QueryResult, ServerKind,
    TableDataPage, TableDesignData, TableSummary,
};
use crate::settings::{self, AppSettings, SCALE_METHODS};
use crate::ui::connection_dialog::{ConnectionDialog, DialogOutcome};
use crate::ui::data_grid::{DataGrid, GridAction};
use crate::ui::design_editor::{ColAction, DesignEdit};
use crate::ui::{columns, theme};
use crate::ui::sql_complete::{self, SchemaCache, SqlAutocomplete};
use crate::ui::user_editor::{AccountEditor, EditorAction, SubTab as AcctTab};
use crate::users::{self, Account, AccountDetails, AccountList, Flavor};
use crate::db::{Backend as Pool, Dialect};
use crate::transfer;
use crate::ui::wizards::{
    ConnInfo, DumpOptionsDialog, DumpRun, ExportOut, ExportWizard, FileTarget, ImportMode, ImportOut, ImportWizard, PickRequest,
    TransferDialog, TransferOut,
};
use crate::ui::backup_dialog::{BackupDialog, BackupOut, Mode as BackupMode};
use egui::{
    Align, Color32, ComboBox, Frame, Key, Layout, Margin, Modifiers, Pos2, Rect, RichText,
    Rounding, ScrollArea, Sense, Stroke, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

#[path = "demo.rs"]
mod demo;
#[path = "recorder.rs"]
pub(crate) mod recorder;

enum BackgroundEvent {
    Connected {
        conn_id: String,
        result: Result<(ActiveConnection, Vec<String>), String>,
    },
    ObjectsLoaded {
        conn_id: String,
        db: String,
        result: Result<DatabaseObjects, String>,
    },
    TableDataLoaded {
        tab_id: usize,
        result: Result<TableDataPage, String>,
    },
    TableDesignLoaded {
        tab_id: usize,
        result: Result<TableDesignData, String>,
    },
    QueryExecuted {
        tab_id: usize,
        result: QueryResult,
    },
    ActionFinished {
        refresh_db: Option<(String, String)>,
        result: Result<String, String>,
    },
    /// Generic result of a background task: a closure applied on the UI thread.
    Apply(Box<dyn FnOnce(&mut NavicraftApp, &egui::Context) + Send>),
}

/// What to refresh after a background SQL job.
#[derive(Clone)]
enum AfterJob {
    Nothing,
    Objects(String, String),
    Databases(String),
    /// A database was dropped: its tabs close and the list reloads.
    DroppedDb(String, String),
    DataTab(usize),
    Accounts(String),
}

enum ConfirmAction {
    Sql {
        conn_id: String,
        db: Option<String>,
        stmts: Vec<String>,
        ok_msg: String,
        after: AfterJob,
    },
    /// Several tables at once (MySQL needs them ordered by foreign keys).
    DropTables { conn_id: String, db: String, tables: Vec<String>, ok_msg: String },
    RemoveConnection(String),
    RemoveQuery { conn_id: String, db: String, name: String },
    RemoveBackup { conn_id: String, db: String, name: String, path: PathBuf },
}

struct ConfirmModal {
    title: String,
    message: String,
    action: ConfirmAction,
}

enum PromptKind {
    SaveQuery { tab_id: usize },
    RenameQuery { conn_id: String, db: String, name: String },
    /// Saves a stored query as a .sql script (value = file path).
    ExportQuery { conn_id: String, db: String, name: String },
    RenameBackup { conn_id: String, db: String, path: PathBuf },
    RenameTable { conn_id: String, db: String, table: String },
    DuplicateTable { conn_id: String, db: String, table: String },
    NewDatabase { conn_id: String },
    EditDatabase { conn_id: String, db: String },
    RunSqlFile { conn_id: String, db: Option<String> },
    DumpSql { conn_id: String, db: String, tables: Option<Vec<String>> },
}

struct PromptModal {
    title: String,
    kind: PromptKind,
    value: String,
    charset: String,
    collation: String,
    flag: bool,
}

/// Right-click actions on the connection tree.
enum TreeAction {
    ToggleConn(String),
    SelectConn(String),
    ToggleDb(String, String),
    SelectDb(String, String),
    SelectCat(String, String, ObjectKind),
    ToggleCat(String, String, ObjectKind),
    SelectItem(String, String, ObjectKind, String, bool),
    Obj(String, String, ObjAction),
    Connect(String),
    /// Opens the connection in read-only mode (Shift+double click).
    ConnectReadOnly(String),
    /// Switches an open connection to read-only (true) or read/write (false).
    SetReadOnly(String, bool),
    Disconnect(String),
    Reconnect(String),
    EditConn(usize),
    NewConn,
    RemoveConn(String),
    DuplicateConn(usize),
    NewDb(String),
    NewQuery(String, Option<String>),
    RunSqlFile(String, Option<String>),
    RefreshDbs(String),
    OpenDb(String, String),
    /// Opens the database in the left (0) or right (1) panel of the double panel.
    OpenDbInPane(String, String, u8),
    CloseDb(String, String),
    EditDb(String, String),
    DropDb(String, String),
    DumpDb(String, String),
    RefreshDb(String, String),
    Paste(String, String, bool),
}

/// Right-click / toolbar actions on tables of the objects list.
enum ObjAction {
    /// Double panel: copy the selected tables into the database of the other
    /// panel (with their rows when true).
    CopyToOtherPane(String, bool),
    NewObject(&'static str),
    EditObject(&'static str, String),
    /// "Exportar a SQL": a category (all its objects) or one object; neither = everything.
    ExportObjectsSql(Option<ObjectKind>, Option<String>),
    /// Opens the designer of the table a trigger belongs to, on "Triggers".
    DesignTriggerTable(String),
    DropObject(&'static str, String),
    RunRoutine(&'static str, String),
    OpenQuery(String),
    NewQuery,
    RenameQuery(String),
    DropQuery(String),
    /// Saves a stored query as a SQL script file.
    ExportQuerySql(String),
    NewBackup,
    RestoreBackup(String),
    ExtractBackup(String),
    /// Restore or extract a file from anywhere.
    BackupFrom(BackupMode),
    RenameBackup(String),
    DropBackup(String),
    OpenBackupDir,
    Open(String),
    Design(String),
    NewTable,
    Drop(String),
    Truncate(String),
    Empty(String),
    Duplicate(String),
    Import,
    Export(String),
    Dump(String),
    Maintain(String, &'static str),
    CopyName(String),
    Rename(String),
    Refresh,
    /// "Copiar" tables for a later paste.
    CopyTables(Vec<String>),
    /// "Pegar": with_data = structure and data.
    Paste(bool),
    /// Users / roles: new (true = role), edit, drop, privileges, refresh (by label).
    NewAccount(bool),
    EditAccount(String),
    DropAccount(String),
    AccountPrivs(String),
    RefreshAccounts,
}

struct ConnectedState {
    conn: Arc<ActiveConnection>,
    databases: Vec<String>,
    objects_by_db: HashMap<String, DatabaseObjects>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DesignSubTab {
    Columns,
    Indexes,
    ForeignKeys,
    Checks,
    Triggers,
    Options,
    Comment,
    Preview,
    Ddl,
}

enum WorkspaceTab {
    Objects,
    TableData {
        id: usize,
        conn_id: String,
        db: String,
        table: String,
        where_clause: String,
        order_by: String,
        show_filter: bool,
        page: u64,
        page_size: u64,
        /// Off: every row at once, no paging ("Limitar registros").
        limited: bool,
        /// Text of the records-per-page box while the gear's settings are
        /// shown in the bottom bar (None: the paging controls are shown).
        limit_edit: Option<String>,
        loading: bool,
        saving: bool,
        grid: Option<DataGrid>,
        error: Option<String>,
        /// Record to show once the page loads (form view): Some(true) the
        /// last one, Some(false) the first one.
        goto_last: Option<bool>,
    },
    TableDesign {
        id: usize,
        conn_id: String,
        db: String,
        /// Empty while designing a new table.
        table: String,
        sub_tab: DesignSubTab,
        loading: bool,
        saving: bool,
        design: Option<TableDesignData>,
        edit: Option<DesignEdit>,
        error: Option<String>,
    },
    SqlQuery {
        id: usize,
        title: String,
        conn_id: Option<String>,
        db: Option<String>,
        sql: String,
        running: bool,
        result: Option<QueryResult>,
        saved_name: Option<String>,
        /// Suggestion list of the editor.
        ac: SqlAutocomplete,
        /// Rows of the last result, in the grid of the table view.
        grid: Option<DataGrid>,
        /// Sort chosen by clicking a column title (done here, forgotten on the next run).
        order: String,
    },
    /// SQL editor of a view / function / procedure / event.
    ObjectEditor {
        id: usize,
        conn_id: String,
        db: String,
        kind: &'static str,
        orig_name: Option<String>,
        orig_ddl: String,
        text: String,
        loading: bool,
        saving: bool,
        error: Option<String>,
    },
    /// Editor of a server user or role.
    Account {
        id: usize,
        ed: Box<AccountEditor>,
    },
}

impl WorkspaceTab {
    fn key_id(&self) -> usize {
        match self {
            Self::Objects => 0,
            Self::TableData { id, .. }
            | Self::TableDesign { id, .. }
            | Self::SqlQuery { id, .. }
            | Self::ObjectEditor { id, .. }
            | Self::Account { id, .. } => *id,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Objects => tr("Objetos").to_string(),
            Self::TableData { table, db, .. } => format!("{table} @{db}"),
            Self::TableDesign { table, .. } if table.is_empty() => tr("Sin título (Tabla)").to_string(),
            Self::TableDesign { table, .. } => tf!("{} (Diseño)", table),
            Self::SqlQuery { title, .. } => title.clone(),
            Self::ObjectEditor { kind, orig_name, .. } => match orig_name {
                Some(n) => format!("{n} ({})", object_kind_label(kind)),
                None => tf!("Sin título ({})", object_kind_label(kind)),
            },
            Self::Account { ed, .. } => ed.title(),
        }
    }
}

/// Columns of the objects list (Ver → Clasificar / Elegir Columnas).
const OBJ_COLUMNS: [&str; 7] = [
    n_("Nombre"),
    n_("Valor de Auto Increment"),
    n_("Fecha Modificada"),
    n_("Longitud de Datos"),
    n_("Tipo de Tabla"),
    n_("Filas"),
    n_("Comentario"),
];

/// Herramientas → Opciones; `snapshot` restores the settings on "Cancelar".
struct OptionsDialog {
    snapshot: AppSettings,
    /// Slider value while it is being dragged.
    pct_edit: u32,
}

/// One object of "Exportar objetos a SQL".
struct ObjSqlItem {
    /// VIEW, FUNCTION, PROCEDURE, TRIGGER or EVENT.
    kind: &'static str,
    name: String,
    detail: String,
    on: bool,
}

/// "Exportar a SQL" of views, functions, procedures, triggers and events.
struct ObjSqlExportDialog {
    conn_id: String,
    db: String,
    pg: bool,
    items: Vec<ObjSqlItem>,
    search: String,
    path: String,
    opts: db::ObjScriptOptions,
    running: bool,
    error: Option<String>,
}

/// Tree category of an object kind of the SQL export.
fn obj_sql_group(kind: &str) -> ObjectKind {
    match kind {
        "VIEW" => ObjectKind::View,
        "TRIGGER" => ObjectKind::Trigger,
        "EVENT" => ObjectKind::Event,
        _ => ObjectKind::Function,
    }
}

/// Archivo → Exportar Conexiones: which connections go to the file.
struct ExportCnxDialog {
    selected: Vec<bool>,
    search: String,
    path: String,
    with_passwords: bool,
}

#[derive(Clone, Copy)]
enum TextCmd {
    Copy,
    Paste,
    SelectAll,
}

/// Tables copied with "Copiar", waiting for "Pegar".
#[derive(Clone)]
struct TableClip {
    conn_id: String,
    db: String,
    tables: Vec<String>,
}

/// One side of the double panel (F3). The side being used lives in the
/// fields of `NavicraftApp` (`selected_conn_id`, `selected_db`...), so every
/// list and action works on it unchanged; the other side waits here and the
/// two are swapped to draw it or when it becomes the active one.
#[derive(Clone)]
struct PaneState {
    conn_id: Option<String>,
    db: Option<String>,
    object: Option<String>,
    multi_sel: Vec<String>,
    multi_sel_ctx: Option<(String, String)>,
    sel_anchor: Option<String>,
    kind: ObjectKind,
    search: String,
    show_search: bool,
    focus_search: bool,
    sort: (usize, bool),
    show_roles: bool,
    tree_level: u8,
    side: u8,
    /// Tab shown on this side (its `key_id`; 0 is "Objetos").
    tab: usize,
}

pub struct NavicraftApp {
    connections: Vec<ConnectionConfig>,
    active: HashMap<String, ConnectedState>,
    /// SQL editor autocompletion: words the server accepts (by connection)
    /// and tables/columns scanned (by connection and database).
    sql_keywords: HashMap<String, Vec<String>>,
    sql_schema: HashMap<(String, String), SchemaCache>,
    expanded_conns: HashSet<String>,
    connecting_conns: HashSet<String>,
    selected_conn_id: Option<String>,
    selected_db: Option<String>,
    selected_object: Option<String>,
    /// Tables selected together with Ctrl/Shift+click, for (connection, database).
    multi_sel: Vec<String>,
    multi_sel_ctx: Option<(String, String)>,
    /// Last table clicked without Shift: start of a Shift+click range.
    sel_anchor: Option<String>,

    active_kind: ObjectKind,
    tabs: Vec<WorkspaceTab>,
    active_tab_idx: usize,
    next_tab_id: usize,
    query_counter: usize,

    sidebar_search: String,
    object_search: String,
    show_object_search: bool,
    /// Ctrl+F: give the "Filtrar objetos" box the keyboard on the next frame.
    focus_object_search: bool,
    /// Letters typed over the table list to jump to a table (not a filter).
    type_ahead: String,
    /// When `type_ahead` last changed (egui time), to forget it after a pause.
    type_ahead_at: f64,
    /// Whether `type_ahead` matches no table.
    type_ahead_miss: bool,
    /// Double panel (F3): two object lists side by side.
    dual_pane: bool,
    /// The panel not being used (see `PaneState`).
    other_pane: Option<PaneState>,
    /// Side of the panel held in the fields: 0 left, 1 right.
    pane_side: u8,
    /// The list being drawn may take the keyboard (false for the idle panel).
    pane_keys: bool,
    /// Double panel: side (0 left, 1 right) each workspace tab belongs to, by
    /// `key_id`. "Objetos" (0) is on both sides; a tab opened while a side is
    /// the active one is claimed by it.
    tab_side: HashMap<usize, u8>,
    sort_desc: bool,
    show_sidebar: bool,
    show_inspector: bool,
    grid_compact_view: bool,
    /// Table data shown one record at a time (Vista formulario) instead of the grid.
    table_form_view: bool,

    status_message: String,
    status_is_error: bool,

    connection_dialog: Option<ConnectionDialog>,
    editing_conn_index: Option<usize>,
    import_wizard: Option<ImportWizard>,
    export_wizard: Option<ExportWizard>,
    dump_options: Option<DumpOptionsDialog>,
    dump_run: Option<DumpRun>,
    backup_dialog: Option<BackupDialog>,
    transfer_dialog: Option<TransferDialog>,
    table_clip: Option<TableClip>,
    /// Sort of the objects list: (column, descending).
    obj_sort: (usize, bool),
    file_dialog_open: bool,
    confirm: Option<ConfirmModal>,
    prompt: Option<PromptModal>,
    clipboard: Option<String>,
    tree_action: Option<TreeAction>,
    expanded_dbs: HashSet<(String, String)>,
    expanded_cats: HashSet<(String, String, ObjectKind)>,
    /// Depth of the last tree click: 0 connection, 1 database, 2 category, 3 item.
    tree_level: u8,
    server_logos: Option<icons::ServerLogos>,
    show_about: bool,

    bg_tx: mpsc::Sender<BackgroundEvent>,
    bg_rx: Receiver<BackgroundEvent>,

    screenshot_path: Option<PathBuf>,
    screenshot_frames: u32,
    screenshot_requested: bool,
    screenshot_saved: bool,
    settings: AppSettings,
    applied_settings: Option<AppSettings>,
    options_dialog: Option<OptionsDialog>,
    export_cnx: Option<ExportCnxDialog>,
    obj_sql_export: Option<ObjSqlExportDialog>,
    show_columns_dialog: bool,
    edit_text_target: Option<egui::Id>,
    pending_text_cmd: Option<(egui::Id, TextCmd)>,
    menu_was_open: bool,
    accounts: HashMap<String, AccountList>,
    accounts_loading: HashSet<String>,
    accounts_error: Option<String>,
    /// Users list shows roles instead of users.
    show_roles: bool,
    /// Open connections in "Solo lectura" mode (for this session only).
    read_only: HashSet<String>,
    /// When each connection with keep-alive was last pinged (egui time).
    last_ping: HashMap<String, f64>,
    /// Ayuda → Atajos de teclado.
    show_shortcuts: bool,
    /// Double panel: side whose connection the tree last scrolled to; when
    /// the active panel changes the tree brings its connection to the top.
    tree_reveal_side: Option<u8>,
    /// "Conexión automática" already done at start.
    auto_connected: bool,
    /// `--demo <escena>` driver (README pictures).
    demo: Option<demo::Demo>,
    /// `--record <story>` driver (animated pictures).
    recorder: Option<recorder::Recorder>,
}

impl NavicraftApp {
    pub fn new(screenshot_path: Option<PathBuf>) -> Self {
        let (bg_tx, bg_rx) = mpsc::channel();
        let connections = models::load_connections();
        let selected_conn_id = connections.first().map(|c| c.id.clone());

        let mut app = Self {
            connections,
            active: HashMap::new(),
            sql_keywords: HashMap::new(),
            sql_schema: HashMap::new(),
            expanded_conns: HashSet::new(),
            connecting_conns: HashSet::new(),
            selected_conn_id,
            selected_db: None,
            selected_object: None,
            multi_sel: Vec::new(),
            multi_sel_ctx: None,
            sel_anchor: None,

            active_kind: ObjectKind::Table,
            tabs: vec![WorkspaceTab::Objects],
            active_tab_idx: 0,
            next_tab_id: 1,
            query_counter: 1,

            sidebar_search: String::new(),
            object_search: String::new(),
            show_object_search: false,
            focus_object_search: false,
            type_ahead: String::new(),
            type_ahead_at: 0.0,
            type_ahead_miss: false,
            dual_pane: false,
            other_pane: None,
            pane_side: 0,
            pane_keys: true,
            tab_side: HashMap::new(),
            sort_desc: false,
            show_sidebar: true,
            show_inspector: false,
            grid_compact_view: false,
            table_form_view: false,

            status_message: String::new(),
            status_is_error: false,

            connection_dialog: None,
            editing_conn_index: None,
            import_wizard: None,
            export_wizard: None,
            dump_options: None,
            dump_run: None,
            backup_dialog: None,
            transfer_dialog: None,
            table_clip: None,
            obj_sort: (0, false),
            file_dialog_open: false,
            confirm: None,
            prompt: None,
            clipboard: None,
            tree_action: None,
            expanded_dbs: HashSet::new(),
            expanded_cats: HashSet::new(),
            tree_level: 0,
            server_logos: None,
            show_about: false,

            bg_tx,
            bg_rx,

            screenshot_path,
            screenshot_frames: 0,
            screenshot_requested: false,
            screenshot_saved: false,
            settings: {
                let mut st = settings::load();
                // `--theme dark|light` overrides the saved theme for this run.
                let args: Vec<String> = std::env::args().collect();
                if let Some(pos) = args.iter().position(|a| a == "--theme") {
                    match args.get(pos + 1).map(|s| s.as_str()) {
                        Some("dark") | Some("oscuro") => st.dark = true,
                        Some("light") | Some("claro") => st.dark = false,
                        _ => {}
                    }
                }
                // `--lang es|en` overrides the language for this run.
                if let Some(pos) = args.iter().position(|a| a == "--lang") {
                    if let Some(l) = args.get(pos + 1).and_then(|c| crate::i18n::Lang::from_code(c)) {
                        st.language = l.code().to_string();
                    }
                }
                crate::i18n::set_lang(crate::i18n::resolve(&st.language));
                st
            },
            applied_settings: None,
            options_dialog: None,
            export_cnx: None,
            obj_sql_export: None,
            show_columns_dialog: false,
            edit_text_target: None,
            pending_text_cmd: None,
            menu_was_open: false,
            accounts: HashMap::new(),
            accounts_loading: HashSet::new(),
            accounts_error: None,
            show_roles: false,
            read_only: HashSet::new(),
            last_ping: HashMap::new(),
            show_shortcuts: false,
            tree_reveal_side: None,
            auto_connected: false,
            demo: demo::Demo::from_args(),
            recorder: recorder::Recorder::from_args(),
        };
        // `--show-options` opens Herramientas → Opciones at start (used for previews).
        if std::env::args().any(|a| a == "--show-options") {
            app.options_dialog = Some(OptionsDialog {
                snapshot: app.settings.clone(),
                pct_edit: app.settings.scale_pct.clamp(SCALE_MIN, SCALE_MAX),
            });
        }
        app
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status_message = msg.into();
        self.status_is_error = is_error;
    }

    /// Whether a connection is open in "Solo lectura" mode.
    fn is_ro(&self, conn_id: &str) -> bool {
        self.read_only.contains(conn_id)
    }

    /// Switches an open connection between read-only and read/write, in
    /// place: tabs, queries and grids stay as they are (the check happens
    /// each time something is about to be written).
    fn set_read_only(&mut self, conn_id: &str, on: bool) {
        let name = self.conn_name(conn_id);
        if on {
            self.read_only.insert(conn_id.to_string());
            self.set_status(tf!("Conexión «{}» en modo Solo lectura.", name), false);
        } else if self.read_only.remove(conn_id) {
            self.set_status(tf!("Conexión «{}» cambiada a Lectura/Escritura.", name), false);
        }
    }

    /// Last line of defence: refuses (with a message) any write on a
    /// read-only connection. True when refused.
    fn deny_ro(&mut self, conn_id: &str) -> bool {
        if !self.is_ro(conn_id) {
            return false;
        }
        let name = self.conn_name(conn_id);
        self.set_status(tf!("Operación no permitida: la conexión «{}» está en modo Solo lectura.", name), true);
        true
    }

    /// Connection of a workspace tab (None for "Objetos" and queries without one).
    fn tab_conn(&self, tab_id: usize) -> Option<String> {
        match self.tabs.iter().find(|t| t.key_id() == tab_id)? {
            WorkspaceTab::TableData { conn_id, .. }
            | WorkspaceTab::TableDesign { conn_id, .. }
            | WorkspaceTab::ObjectEditor { conn_id, .. } => Some(conn_id.clone()),
            WorkspaceTab::SqlQuery { conn_id, .. } => conn_id.clone(),
            WorkspaceTab::Account { ed, .. } => Some(ed.conn_id.clone()),
            WorkspaceTab::Objects => None,
        }
    }

    /// Tooltip of a tab: the connection (and database) it belongs to, so the
    /// user knows where a tab points before activating it.
    fn tab_hover_text(&self, idx: usize) -> Option<String> {
        let (cid, db) = match self.tabs.get(idx)? {
            WorkspaceTab::TableData { conn_id, db, .. }
            | WorkspaceTab::TableDesign { conn_id, db, .. }
            | WorkspaceTab::ObjectEditor { conn_id, db, .. } => (conn_id.clone(), Some(db.clone())),
            WorkspaceTab::SqlQuery { conn_id, db, .. } => (conn_id.clone()?, db.clone()),
            WorkspaceTab::Account { ed, .. } => (ed.conn_id.clone(), None),
            WorkspaceTab::Objects => return None,
        };
        let name = self.conn_name(&cid);
        let mut text = tf!("Conexión: {}", name);
        if let Some(db) = db.filter(|d| !d.is_empty()) {
            text.push('\n');
            text.push_str(&tf!("Base de datos: {}", db));
        }
        if self.is_ro(&cid) {
            text.push_str(&format!("\n{}", tr("Solo lectura")));
        }
        Some(text)
    }

    /// Orange "Solo lectura" bar shown over the objects list and the tabs of
    /// a read-only connection, with the button that switches it to read/write.
    fn ui_ro_banner(&mut self, ui: &mut egui::Ui, conn_id: &str) {
        let mut switch = false;
        Frame::none()
            .fill(theme::RO_BANNER_BG())
            .stroke(Stroke::new(1.0, theme::RO_BORDER()))
            .inner_margin(Margin::symmetric(8.0, 4.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(14.0, 16.0), Sense::hover());
                    draw_lock(ui.painter(), r.center(), 1.0, theme::RO_ICON());
                    ui.label(RichText::new(tr("(Solo lectura)")).size(12.0).strong().color(theme::RO_TEXT()));
                    ui.label(
                        RichText::new(tr("Modo Solo lectura activo"))
                            .size(11.5)
                            .color(theme::RO_TEXT()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new(tr("Cambiar a Lectura/Escritura")).size(11.5).color(theme::RO_TEXT()))
                                    .fill(theme::RO_TINT())
                                    .stroke(Stroke::new(1.0, theme::RO_BORDER())),
                            )
                            .on_hover_text(tr("Permite escribir en esta conexión sin reconectar; lo que tienes abierto se conserva"))
                            .clicked()
                        {
                            switch = true;
                        }
                    });
                });
            });
        if switch {
            self.set_read_only(conn_id, false);
        }
    }

    /// New connection in "Automático" mode: the server is identified when connecting.
    fn open_new_connection_dialog(&mut self) {
        self.editing_conn_index = None;
        let cfg = ConnectionConfig {
            engine: DbEngine::Auto,
            port: 0,
            username: String::new(),
            ..ConnectionConfig::default()
        };
        self.connection_dialog = Some(ConnectionDialog::new(cfg, false));
    }

    fn open_edit_connection_dialog(&mut self, idx: usize) {
        if let Some(cfg) = self.connections.get(idx).cloned() {
            self.editing_conn_index = Some(idx);
            self.connection_dialog = Some(ConnectionDialog::new(cfg, true));
        }
    }

    fn start_connect(&mut self, ctx: &egui::Context, conn_id: &str) {
        if self.connecting_conns.contains(conn_id) {
            return;
        }
        let Some(cfg) = self.connections.iter().find(|c| c.id == conn_id).cloned() else {
            return;
        };
        self.connecting_conns.insert(conn_id.to_string());
        self.expanded_conns.insert(conn_id.to_string());
        self.set_status(tf!("Conectando a {}...", cfg.display_name()), false);

        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        let id = conn_id.to_string();
        std::thread::spawn(move || {
            let result = db::connect_and_list_databases(&cfg);
            let _ = tx.send(BackgroundEvent::Connected {
                conn_id: id,
                result,
            });
            ctx_clone.request_repaint();
        });
    }

    fn disconnect_conn(&mut self, conn_id: &str) {
        self.active.remove(conn_id);
        self.read_only.remove(conn_id);
        self.last_ping.remove(conn_id);
        self.expanded_conns.remove(conn_id);
        if self.selected_conn_id.as_deref() == Some(conn_id) {
            self.selected_db = None;
            self.selected_object = None;
        }
        self.set_status(tr("Conexión cerrada."), false);
    }

    /// Closes the connection and every tab that works on it (queries, data,
    /// designs, editors, accounts), in both panels of the double panel.
    fn close_conn(&mut self, conn_id: &str) {
        self.disconnect_conn(conn_id);
        self.close_tabs_of(conn_id, None);
        if let Some(p) = self.other_pane.as_mut().filter(|p| p.conn_id.as_deref() == Some(conn_id)) {
            p.db = None;
            p.object = None;
            p.multi_sel.clear();
        }
    }

    /// Closes the tabs of connection `conn_id` (only those of database `db`
    /// when given). The panel in use goes back to a tab of its own.
    fn close_tabs_of(&mut self, conn_id: &str, db: Option<&str>) {
        let hit = |t: &WorkspaceTab| -> bool {
            let (c, d): (Option<&str>, Option<&str>) = match t {
                WorkspaceTab::TableData { conn_id, db, .. }
                | WorkspaceTab::TableDesign { conn_id, db, .. }
                | WorkspaceTab::ObjectEditor { conn_id, db, .. } => (Some(conn_id), Some(db)),
                WorkspaceTab::SqlQuery { conn_id, db, .. } => (conn_id.as_deref(), db.as_deref()),
                WorkspaceTab::Account { ed, .. } => (Some(ed.conn_id.as_str()), None),
                WorkspaceTab::Objects => (None, None),
            };
            c == Some(conn_id) && db.map_or(true, |want| d == Some(want))
        };
        let idxs: Vec<usize> = (1..self.tabs.len()).filter(|&i| hit(&self.tabs[i])).collect();
        for i in idxs.into_iter().rev() {
            self.remove_tab(i);
        }
    }

    fn start_load_objects(&mut self, ctx: &egui::Context, conn_id: &str, db_name: &str) {
        let Some(pool) = self.active.get(conn_id).map(|s| s.conn.pool.clone()) else {
            return;
        };
        self.set_status(tf!("Cargando objetos de `{}`...", db_name), false);
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        let cid = conn_id.to_string();
        let dbn = db_name.to_string();
        std::thread::spawn(move || {
            let result = db::fetch_database_objects(&pool, &dbn);
            let _ = tx.send(BackgroundEvent::ObjectsLoaded {
                conn_id: cid,
                db: dbn,
                result,
            });
            ctx_clone.request_repaint();
        });
    }

    fn open_new_query_tab(&mut self, initial_sql: Option<String>) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let title = tf!("Consulta {}", self.query_counter);
        self.query_counter += 1;
        let sql = initial_sql.unwrap_or_else(|| {
            let d = self
                .selected_conn_id
                .as_deref()
                .map(|c| self.dialect_of(c))
                .unwrap_or(Dialect::My);
            if let (Some(db), Some(obj)) = (&self.selected_db, &self.selected_object) {
                d.select_first(&d.table(db, obj), 100)
            } else {
                "SELECT version() AS version, now() AS fecha;".to_string()
            }
        });
        self.tabs.push(WorkspaceTab::SqlQuery {
            id,
            title,
            conn_id: self.selected_conn_id.clone(),
            db: self.selected_db.clone(),
            sql,
            running: false,
            result: None,
            saved_name: None,
            ac: SqlAutocomplete::default(),
            grid: None,
            order: String::new(),
        });
        self.active_tab_idx = self.tabs.len() - 1;
    }

    fn open_table_data_tab(&mut self, ctx: &egui::Context, conn_id: &str, db: &str, table: &str) {
        if let Some(idx) = self.tabs.iter().position(|t| {
            matches!(
                t,
                WorkspaceTab::TableData {
                    conn_id: c,
                    db: d,
                    table: tbl,
                    ..
                } if c == conn_id && d == db && tbl == table
            )
        }) {
            self.active_tab_idx = idx;
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(WorkspaceTab::TableData {
            id,
            conn_id: conn_id.to_string(),
            db: db.to_string(),
            table: table.to_string(),
            where_clause: String::new(),
            order_by: String::new(),
            show_filter: false,
            page: 0,
            page_size: self.settings.records_per_page.max(1),
            limited: self.settings.limit_records,
            limit_edit: None,
            loading: true,
            saving: false,
            grid: None,
            error: None,
            goto_last: None,
        });
        self.active_tab_idx = self.tabs.len() - 1;
        self.fetch_table_data_for_tab(ctx, id);
    }

    fn fetch_table_data_for_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        let Some(WorkspaceTab::TableData {
            conn_id,
            db,
            table,
            where_clause,
            order_by,
            page,
            page_size,
            limited,
            loading,
            error,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let Some(pool) = self.active.get(conn_id).map(|s| s.conn.pool.clone()) else {
            *loading = false;
            *error = Some(tr("Conexión no activa.").to_string());
            return;
        };
        *loading = true;
        *error = None;
        let db_s = db.clone();
        let tbl_s = table.clone();
        let wc = where_clause.clone();
        let ob = order_by.clone();
        // 0: no limit, every row.
        let (limit, offset) = if *limited { (*page_size, *page * *page_size) } else { (0, 0) };
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let result = db::fetch_table_rows(&pool, &db_s, &tbl_s, &wc, &ob, limit, offset);
            let _ = tx.send(BackgroundEvent::TableDataLoaded { tab_id, result });
            ctx_clone.request_repaint();
        });
    }

    fn open_table_design_tab(&mut self, ctx: &egui::Context, conn_id: &str, db: &str, table: &str) {
        if let Some(idx) = self.tabs.iter().position(|t| {
            matches!(
                t,
                WorkspaceTab::TableDesign {
                    conn_id: c,
                    db: d,
                    table: tbl,
                    ..
                } if c == conn_id && d == db && tbl == table
            )
        }) {
            self.active_tab_idx = idx;
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(WorkspaceTab::TableDesign {
            id,
            conn_id: conn_id.to_string(),
            db: db.to_string(),
            table: table.to_string(),
            sub_tab: DesignSubTab::Columns,
            loading: true,
            saving: false,
            design: None,
            edit: None,
            error: None,
        });
        self.active_tab_idx = self.tabs.len() - 1;
        self.fetch_design_for_tab(ctx, id);
    }

    fn open_new_table_design(&mut self, conn_id: &str, db: &str) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut edit = DesignEdit::new_table();
        if self.dialect_of(conn_id) == Dialect::Pg {
            edit.pg = true;
            edit.engine.clear();
            if let Some(c) = edit.cols.first_mut() {
                c.col_type = "integer".into();
            }
        }
        self.tabs.push(WorkspaceTab::TableDesign {
            id,
            conn_id: conn_id.to_string(),
            db: db.to_string(),
            table: String::new(),
            sub_tab: DesignSubTab::Columns,
            loading: false,
            saving: false,
            design: None,
            edit: Some(edit),
            error: None,
        });
        self.active_tab_idx = self.tabs.len() - 1;
    }

    fn fetch_design_for_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        let Some(WorkspaceTab::TableDesign {
            conn_id,
            db,
            table,
            loading,
            error,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let Some(pool) = self.active.get(conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            *loading = false;
            *error = Some(tr("Conexión no activa.").to_string());
            return;
        };
        *loading = true;
        *error = None;
        let db_s = db.clone();
        let tbl_s = table.clone();
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let result = db::fetch_table_design(&pool, &db_s, &tbl_s);
            let _ = tx.send(BackgroundEvent::TableDesignLoaded { tab_id, result });
            ctx_clone.request_repaint();
        });
    }

    /// Runs `work` on a background thread, then `then` on the UI thread with its result.
    fn spawn_task<R, W, T>(&self, ctx: &egui::Context, work: W, then: T)
    where
        R: Send + 'static,
        W: FnOnce() -> R + Send + 'static,
        T: FnOnce(&mut NavicraftApp, &egui::Context, R) + Send + 'static,
    {
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let r = work();
            let _ = tx.send(BackgroundEvent::Apply(Box::new(move |app, ctx| then(app, ctx, r))));
            ctx_clone.request_repaint();
        });
    }

    fn pool_of(&self, conn_id: &str) -> Option<Pool> {
        self.active.get(conn_id).map(|s| s.conn.pool.clone())
    }

    fn dialect_of(&self, conn_id: &str) -> Dialect {
        match self.active.get(conn_id) {
            Some(s) => s.conn.pool.dialect(),
            None => {
                if self.connections.iter().any(|c| c.id == conn_id && c.is_postgres()) {
                    Dialect::Pg
                } else {
                    Dialect::My
                }
            }
        }
    }

    /// Ids of the open tabs that belong to PostgreSQL connections.
    fn pg_tab_ids(&self) -> Vec<usize> {
        self.tabs
            .iter()
            .filter_map(|t| match t {
                WorkspaceTab::TableData { id, conn_id, .. } | WorkspaceTab::TableDesign { id, conn_id, .. } => {
                    (self.dialect_of(conn_id) == Dialect::Pg).then_some(*id)
                }
                _ => None,
            })
            .collect()
    }

    fn conn_infos(&self) -> Vec<ConnInfo> {
        self.connections
            .iter()
            .map(|c| {
                let st = self.active.get(&c.id);
                ConnInfo {
                    id: c.id.clone(),
                    name: c.display_name().to_string(),
                    kind: if c.is_postgres() {
                        tr("PostgreSQL").into()
                    } else {
                        c.server_kind.label().to_string()
                    },
                    host: c.host.clone(),
                    port: c.port,
                    connected: st.is_some(),
                    connecting: self.connecting_conns.contains(&c.id),
                    version: st.map(|s| s.conn.server_version.clone()).unwrap_or_default(),
                    databases: st.map(|s| s.databases.clone()).unwrap_or_default(),
                    read_only: self.read_only.contains(&c.id),
                }
            })
            .collect()
    }

    fn open_import_wizard(&mut self, conn_id: &str, db: &str, table: Option<String>) {
        if self.deny_ro(conn_id) {
            return;
        }
        let tables = self.table_names(conn_id, db);
        self.import_wizard = Some(ImportWizard::new(conn_id, db, tables, table));
    }

    /// Tables of a database, as already loaded in the tree.
    fn table_names(&self, conn_id: &str, db: &str) -> Vec<String> {
        self.active
            .get(conn_id)
            .and_then(|s| s.objects_by_db.get(db))
            .map(|o| o.tables.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default()
    }

    /// Server data for the header of a dump.
    fn dump_source(connections: &[ConnectionConfig], active: &HashMap<String, ConnectedState>, conn_id: &str) -> db::DumpSource {
        let c = connections.iter().find(|c| c.id == conn_id);
        db::DumpSource {
            server: c.map(|c| c.display_name().to_string()).unwrap_or_default(),
            host: c.map(|c| format!("{}:{}", c.host, c.port)).unwrap_or_default(),
            version: active.get(conn_id).map(|s| s.conn.server_version.clone()).unwrap_or_default(),
        }
    }

    /// Opens the system file dialog on a helper thread; the path goes to `req.target`.
    fn pick_file(&mut self, ctx: &egui::Context, req: PickRequest) {
        if self.file_dialog_open {
            return;
        }
        self.file_dialog_open = true;
        let target = req.target;
        self.spawn_task(
            ctx,
            move || {
                let mut d = rfd::FileDialog::new().set_title(req.title.as_str());
                for (name, exts) in &req.filters {
                    let e: Vec<&str> = exts.iter().map(|x| x.as_str()).collect();
                    d = d.add_filter(name.as_str(), &e);
                }
                let start = std::path::Path::new(&req.start);
                let dir = if start.is_dir() {
                    Some(start.to_path_buf())
                } else {
                    start.parent().filter(|p| p.is_dir()).map(|p| p.to_path_buf())
                };
                if let Some(dir) = dir.or_else(dirs::home_dir) {
                    d = d.set_directory(dir);
                }
                if req.folder {
                    d.pick_folder()
                } else if req.save {
                    if !req.file_name.is_empty() {
                        d = d.set_file_name(req.file_name.as_str());
                    }
                    d.save_file()
                } else {
                    d.pick_file()
                }
            },
            move |app, ctx, picked| {
                app.file_dialog_open = false;
                let Some(path) = picked else { return };
                let text = path.display().to_string();
                match target {
                    FileTarget::Prompt => {
                        if let Some(p) = app.prompt.as_mut() {
                            p.value = text;
                        }
                    }
                    FileTarget::Import => {
                        if let Some(w) = app.import_wizard.as_mut() {
                            if let Some(f) = crate::fileio::FileFormat::from_path(&text) {
                                if f != w.format {
                                    w.format = f;
                                    w.delimiter = f.default_delimiter();
                                }
                            }
                            w.path = text;
                            w.data = None;
                            w.error = None;
                            w.sheets.clear();
                            w.sheet.clear();
                        }
                        app.load_import_sheets(ctx);
                    }
                    FileTarget::Export => {
                        if let Some(w) = app.export_wizard.as_mut() {
                            w.set_picked_path(text);
                        }
                    }
                    FileTarget::Transfer => {
                        if let Some(t) = app.transfer_dialog.as_mut() {
                            t.file_path = text;
                        }
                    }
                    FileTarget::TransferReport(only_errors) => app.save_transfer_report(&text, only_errors),
                    FileTarget::OpenSql => app.open_sql_file(&text),
                    FileTarget::BackupDir => app.settings.backup_dir = text,
                    FileTarget::BackupFile(mode) => app.open_backup(mode, path),
                    FileTarget::BackupSql => {
                        let sql = text.to_ascii_lowercase().ends_with(".sql");
                        app.start_backup_job(ctx, Some(if sql { path } else { PathBuf::from(format!("{text}.sql")) }));
                    }
                    FileTarget::CnxImport => app.import_cnx_file(&text),
                    FileTarget::ObjSqlExport => {
                        if let Some(d) = app.obj_sql_export.as_mut() {
                            d.path = if text.to_ascii_lowercase().ends_with(".sql") { text } else { format!("{text}.sql") };
                        }
                    }
                    FileTarget::CnxExport => {
                        if let Some(d) = app.export_cnx.as_mut() {
                            d.path = if text.to_ascii_lowercase().ends_with(".ncx") {
                                text
                            } else {
                                format!("{text}.ncx")
                            };
                        }
                    }
                }
            },
        );
    }

    fn load_import_sheets(&mut self, ctx: &egui::Context) {
        let Some(w) = self.import_wizard.as_ref() else { return };
        if w.format != crate::fileio::FileFormat::Xlsx || w.path.trim().is_empty() {
            return;
        }
        let path = std::path::PathBuf::from(w.path.trim());
        self.spawn_task(
            ctx,
            move || crate::fileio::sheet_names(&path),
            |app, _ctx, res| {
                if let Some(w) = app.import_wizard.as_mut() {
                    match res {
                        Ok(s) => {
                            if w.sheet.is_empty() || !s.contains(&w.sheet) {
                                w.sheet = s.first().cloned().unwrap_or_default();
                            }
                            w.sheets = s;
                            w.error = None;
                        }
                        Err(e) => w.error = Some(e),
                    }
                }
            },
        );
    }

    /// "Pegar" of copied tables on a database.
    fn paste_tables(&mut self, ctx: &egui::Context, conn_id: &str, db_name: &str, with_data: bool) {
        let Some(clip) = self.table_clip.clone() else {
            self.set_status(tr("No hay tablas copiadas."), true);
            return;
        };
        if self.deny_ro(conn_id) {
            return;
        }
        if clip.conn_id != conn_id {
            // Between connections: open the data transfer dialog.
            let mut dlg = TransferDialog::new(&clip.conn_id, &clip.db, conn_id, db_name, clip.tables.clone(), with_data);
            dlg.profiles = transfer_profile_names();
            self.transfer_dialog = Some(dlg);
            self.load_transfer_tables(ctx);
            return;
        }
        let Some(pool) = self.pool_of(conn_id) else {
            self.set_status(tr("La conexión no está abierta."), true);
            return;
        };
        let (src_db, dst_db) = (clip.db.clone(), db_name.to_string());
        let tables = clip.tables.clone();
        let cid = conn_id.to_string();
        let dst_name = db_name.to_string();
        self.set_status(tr("Pegando tablas..."), false);
        self.spawn_task(
            ctx,
            move || {
                let existing = db::base_tables(&pool, &dst_db)?;
                let mut taken = existing.clone();
                let mut pairs = Vec::new();
                for t in &tables {
                    let target = transfer::free_name(t, &taken);
                    taken.push(target.clone());
                    pairs.push(transfer::TablePair { source: t.clone(), target });
                }
                if !pool.is_pg() {
                    transfer::copy_same_mysql(&pool, &src_db, &dst_db, &pairs, with_data)
                } else {
                    let job = transfer::TransferJob {
                        src: pool.clone(),
                        src_db: src_db.clone(),
                        dst: pool.clone(),
                        dst_db: dst_db.clone(),
                        tables: pairs,
                        opts: transfer::TransferOptions {
                            create_records: with_data,
                            // Free names: nothing of the target is replaced.
                            drop_target_first: false,
                            ..Default::default()
                        },
                        cancel: Default::default(),
                    };
                    transfer::run(&job, &|_| {})
                }
            },
            move |app, ctx, res: Result<String, String>| match res {
                Ok(m) => {
                    app.set_status(m, false);
                    app.refresh_target_db(ctx, &cid, &dst_name);
                }
                Err(e) => app.set_status(e, true),
            },
        );
    }

    /// After copying into a database: reload its object list (and the database list).
    fn refresh_target_db(&mut self, ctx: &egui::Context, conn_id: &str, db_name: &str) {
        let known = self
            .active
            .get(conn_id)
            .map(|s| s.databases.iter().any(|d| d == db_name))
            .unwrap_or(false);
        if !known {
            self.reload_databases(ctx, conn_id);
        }
        let open = self
            .active
            .get(conn_id)
            .map(|s| s.objects_by_db.contains_key(db_name))
            .unwrap_or(false);
        if open {
            self.start_load_objects(ctx, conn_id, db_name);
        }
    }

    fn load_transfer_tables(&mut self, ctx: &egui::Context) {
        let Some(t) = self.transfer_dialog.as_mut() else { return };
        let Some(pool) = self.active.get(&t.src_conn).map(|s| s.conn.pool.clone()) else { return };
        let (cid, dbn) = (t.src_conn.clone(), t.src_db.clone());
        t.loading = true;
        t.error = None;
        self.spawn_task(
            ctx,
            move || db::base_tables(&pool, &dbn),
            move |app, _ctx, res| {
                if let Some(t) = app.transfer_dialog.as_mut() {
                    t.loading = false;
                    match res {
                        Ok(list) => {
                            let pre = t.preselect.clone();
                            t.tables = list
                                .into_iter()
                                .map(|n| {
                                    let sel = pre.is_empty() || pre.contains(&n);
                                    (n, sel)
                                })
                                .collect();
                            t.tables_for = (cid, t.src_db.clone());
                        }
                        Err(e) => t.error = Some(e),
                    }
                }
            },
        );
    }

    /// Import/export wizards and data transfer dialog.
    fn ui_wizards(&mut self, ctx: &egui::Context) {
        if let Some(w) = self.import_wizard.as_mut() {
            match w.show(ctx) {
                ImportOut::None => {}
                ImportOut::Close => self.import_wizard = None,
                ImportOut::Pick(r) => self.pick_file(ctx, r),
                ImportOut::LoadSheets => self.load_import_sheets(ctx),
                ImportOut::LoadFile => {
                    let path = std::path::PathBuf::from(w.path.trim());
                    let fmt = w.format;
                    let opt = crate::fileio::ReadOptions {
                        delimiter: w.delimiter,
                        quote: w.quote,
                        header: w.header,
                        sheet: w.sheet.clone(),
                    };
                    w.loading = true;
                    w.error = None;
                    w.data = None;
                    self.spawn_task(
                        ctx,
                        move || crate::fileio::read_file(&path, fmt, &opt),
                        |app, _ctx, res| {
                            if let Some(w) = app.import_wizard.as_mut() {
                                w.loading = false;
                                match res {
                                    Ok(d) => {
                                        if w.new_name.is_empty() {
                                            w.new_name = std::path::Path::new(&w.path)
                                                .file_stem()
                                                .map(|s| s.to_string_lossy().to_string())
                                                .unwrap_or_default();
                                        }
                                        w.data = Some(d);
                                        w.columns_for.clear();
                                    }
                                    Err(e) => w.error = Some(e),
                                }
                            }
                        },
                    );
                }
                ImportOut::LoadColumns => {
                    let (cid, dbn, table) = (w.conn_id.clone(), w.db.clone(), w.target.clone());
                    let Some(pool) = self.pool_of(&cid) else { return };
                    if let Some(w) = self.import_wizard.as_mut() {
                        w.loading = true;
                        w.error = None;
                    }
                    self.spawn_task(
                        ctx,
                        move || db::fetch_table_design(&pool, &dbn, &table).map(|d| (table, d)),
                        |app, _ctx, res| {
                            if let Some(w) = app.import_wizard.as_mut() {
                                w.loading = false;
                                match res {
                                    Ok((t, d)) => {
                                        w.target_cols = d.columns.iter().map(|c| c.name.clone()).collect();
                                        w.columns_for = t;
                                        w.auto_map();
                                    }
                                    Err(e) => w.error = Some(e),
                                }
                            }
                        },
                    );
                }
                ImportOut::Start => {
                    let Some(pool) = self.active.get(&w.conn_id).map(|s| s.conn.pool.clone()) else {
                        w.done = Some(Err(tr("La conexión no está abierta.").into()));
                        return;
                    };
                    if self.read_only.contains(&w.conn_id) {
                        w.done = Some(Err(tr("La conexión está en modo Solo lectura.").into()));
                        return;
                    }
                    let job = transfer::ImportJob {
                        table: w.target_table(),
                        new_table: w.new_table,
                        target_cols: w.target_cols.clone(),
                        mapping: w.mapping.clone(),
                        rows: w.data.as_ref().map(|d| d.rows.clone()).unwrap_or_default(),
                        replace: w.mode == ImportMode::Replace && !w.new_table,
                        empty_null: w.empty_null,
                    };
                    w.running = true;
                    w.done = None;
                    let log = w.log.clone();
                    let (cid, dbn) = (w.conn_id.clone(), w.db.clone());
                    let dbn2 = dbn.clone();
                    let repaint = ctx.clone();
                    self.spawn_task(
                        ctx,
                        move || {
                            transfer::import_rows(&pool, &dbn2, &job, &|m| {
                                if let Ok(mut l) = log.lock() {
                                    l.push(m);
                                }
                                repaint.request_repaint();
                            })
                        },
                        move |app, ctx, res| {
                            if let Some(w) = app.import_wizard.as_mut() {
                                w.running = false;
                                w.done = Some(res.clone());
                            }
                            match res {
                                Ok(m) => {
                                    app.set_status(m, false);
                                    app.start_load_objects(ctx, &cid, &dbn);
                                }
                                Err(e) => app.set_status(e, true),
                            }
                        },
                    );
                }
            }
        }

        if let Some(w) = self.export_wizard.as_mut() {
            match w.show(ctx) {
                ExportOut::None => {}
                ExportOut::Close => self.export_wizard = None,
                ExportOut::Pick(r) => self.pick_file(ctx, r),
                ExportOut::LoadColumns(table) => {
                    let (cid, dbn) = (w.conn_id.clone(), w.db.clone());
                    let Some(pool) = self.active.get(&cid).map(|s| s.conn.pool.clone()) else {
                        w.loading = false;
                        w.error = Some(tr("La conexión no está abierta.").into());
                        return;
                    };
                    self.spawn_task(
                        ctx,
                        move || (db::table_column_names(&pool, &dbn, &table), table),
                        |app, _ctx, (res, table)| {
                            let Some(w) = app.export_wizard.as_mut() else { return };
                            w.loading = false;
                            match res {
                                Ok(cols) => {
                                    if let Some(s) = w.sources.iter_mut().find(|s| s.name == table) {
                                        s.columns = Some(cols.into_iter().map(|c| (c, true)).collect());
                                    }
                                }
                                Err(e) => w.error = Some(e),
                            }
                        },
                    );
                }
                ExportOut::Start => {
                    // A query result is already in memory: it needs no connection.
                    let pool = self.active.get(&w.conn_id).map(|s| s.conn.pool.clone());
                    if pool.is_none() && w.rows.is_none() {
                        w.done = Some(Err(tr("La conexión no está abierta.").into()));
                        return;
                    }
                    let job = w.job();
                    w.started(&job);
                    let (progress, dbn, rows) = (w.progress.clone(), w.db.clone(), w.rows.clone());
                    self.spawn_task(
                        ctx,
                        move || {
                            let r = match (rows, pool) {
                                (Some(data), p) => {
                                    let d = p.map(|p| p.dialect()).unwrap_or(Dialect::My);
                                    crate::export::export_loaded(d, &data, &job, &progress)
                                }
                                (None, Some(p)) => crate::export::export_tables(&p, &dbn, &job, &progress),
                                (None, None) => Err(tr("La conexión no está abierta.").into()),
                            };
                            progress.stop();
                            r
                        },
                        |app, _ctx, res| {
                            if let Some(w) = app.export_wizard.as_mut() {
                                w.running = false;
                                w.done = Some(res.clone());
                            }
                            match res {
                                Ok(m) => app.set_status(m, false),
                                Err(e) => app.set_status(e, true),
                            }
                        },
                    );
                }
            }
        }
        if let Some(go) = self.dump_options.as_mut().and_then(|d| d.show(ctx)) {
            if let Some(d) = self.dump_options.take().filter(|_| go) {
                if self.settings.dump != d.opts {
                    self.settings.dump = d.opts.clone();
                    let _ = settings::save(&self.settings);
                }
                self.start_dump(ctx, d);
            }
        }
        if self.dump_run.as_mut().is_some_and(|d| d.show(ctx)) {
            self.dump_run = None;
        }
        match self.backup_dialog.as_mut().map(|d| d.show(ctx)) {
            Some(BackupOut::Close) => self.backup_dialog = None,
            Some(BackupOut::Start) => self.start_backup_job(ctx, None),
            Some(BackupOut::PickSql) => {
                if let Some((p, _)) = self.backup_dialog.as_ref().and_then(|d| d.file.as_ref()) {
                    let name = p.with_extension("sql").file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let start = default_file_path(&name);
                    self.pick_file(
                        ctx,
                        PickRequest::save(FileTarget::BackupSql, tr("Extraer SQL"), vec![(tr("SQL (*.sql)"), &["sql"][..])], &start),
                    );
                }
            }
            _ => {}
        }

        let infos = self.conn_infos();
        let Some(t) = self.transfer_dialog.as_mut() else { return };
        match t.show(ctx, &infos) {
            TransferOut::None => {}
            TransferOut::Close => self.transfer_dialog = None,
            TransferOut::Connect(id) => self.start_connect(ctx, &id),
            TransferOut::LoadTables => self.load_transfer_tables(ctx),
            TransferOut::Pick(r) => self.pick_file(ctx, r),
            TransferOut::SaveProfile(name) => {
                let r = save_transfer_profile(&name, t);
                t.profiles = transfer_profile_names();
                match r {
                    Ok(()) => self.set_status(tf!("Perfil «{}» guardado.", name), false),
                    Err(e) => self.set_status(e, true),
                }
            }
            TransferOut::LoadProfile(name) => match load_transfer_profile(&name, t) {
                Ok(()) => {
                    let ids = [t.src_conn.clone(), t.dst_conn.clone()];
                    self.set_status(tf!("Perfil «{}» cargado.", name), false);
                    for id in ids {
                        if !self.active.contains_key(&id) && !id.is_empty() {
                            self.start_connect(ctx, &id);
                        }
                    }
                }
                Err(e) => self.set_status(e, true),
            },
            TransferOut::DeleteProfile(name) => {
                delete_transfer_profile(&name);
                t.profiles = transfer_profile_names();
            }
            TransferOut::Start => {
                let Some(src) = self.active.get(&t.src_conn).map(|s| s.conn.pool.clone()) else {
                    t.done = Some(Err(tr("La conexión de origen no está abierta.").into()));
                    return;
                };
                let tables = t.selected_tables();
                t.running = true;
                t.done = None;
                t.only_errors = false;
                t.cancel.store(false, std::sync::atomic::Ordering::Relaxed);
                let cancel = t.cancel.clone();
                let log = t.log.clone();
                let repaint = ctx.clone();
                let push = move |m: String| {
                    if let Ok(mut l) = log.lock() {
                        // "N registro(s) copiados" replaces the line before it
                        // of the same table instead of piling up.
                        let suffix = tr("  {} registro(s) copiados").rsplit("{}").next().unwrap_or_default();
                        let progress = |x: &str| x.starts_with("  ") && x.ends_with(suffix);
                        match l.last_mut() {
                            Some(last) if progress(last) && progress(&m) => *last = m,
                            _ => l.push(m),
                        }
                    }
                    repaint.request_repaint();
                };
                if t.to_file {
                    let (src_db, path, with_data) = (t.src_db.clone(), t.file_path.clone(), t.opts.create_records);
                    let progress = crate::export::Progress::with_log(t.log.clone());
                    let source = Self::dump_source(&self.connections, &self.active, &t.src_conn);
                    self.spawn_task(
                        ctx,
                        move || {
                            push(tf!("Volcando {} tabla(s)...", tables.len()));
                            let r = db::dump_sql(&src, &src_db, Some(&tables), with_data, std::path::Path::new(&path), &source, &Default::default(), &progress);
                            if let Ok(m) = &r {
                                push(m.clone());
                            }
                            r
                        },
                        |app, ctx, res| app.finish_transfer(ctx, res, None),
                    );
                } else {
                    let Some(dst) = self.active.get(&t.dst_conn).map(|s| s.conn.pool.clone()) else {
                        t.running = false;
                        t.done = Some(Err(tr("La conexión de destino no está abierta.").into()));
                        return;
                    };
                    if self.read_only.contains(&t.dst_conn) {
                        t.running = false;
                        t.done = Some(Err(tr("La conexión de destino está en modo Solo lectura.").into()));
                        return;
                    }
                    let (sd, dd) = (src.dialect(), dst.dialect());
                    let case = t.opts.name_case;
                    let job = transfer::TransferJob {
                        src,
                        src_db: t.src_db.clone(),
                        dst,
                        dst_db: t.dst_db.trim().to_string(),
                        tables: tables
                            .iter()
                            .map(|n| transfer::TablePair {
                                source: n.clone(),
                                target: transfer::target_table_name(sd, dd, n, case),
                            })
                            .collect(),
                        opts: t.opts.clone(),
                        cancel,
                    };
                    let refresh = Some((t.dst_conn.clone(), t.dst_db.trim().to_string()));
                    self.spawn_task(
                        ctx,
                        move || transfer::run(&job, &push),
                        move |app, ctx, res| app.finish_transfer(ctx, res, refresh),
                    );
                }
            }
        }
    }

    /// Writes the errors (or the whole log) of the transfer dialog to `path`.
    fn save_transfer_report(&mut self, path: &str, only_errors: bool) {
        let Some(t) = self.transfer_dialog.as_ref() else { return };
        let name = |id: &str| {
            self.connections
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.display_name().to_string())
                .unwrap_or_default()
        };
        let target = if t.to_file {
            t.file_path.clone()
        } else {
            format!("{} / {}", name(&t.dst_conn), t.dst_db.trim())
        };
        let header = tf!("Navicraft · Transferencia de datos\nOrigen: {} / {}\nDestino: {}\n{}", name(&t.src_conn), t.src_db, target, if only_errors { tr("Errores") } else { tr("Registro completo") });
        let lines = t.log.lock().map(|l| l.clone()).unwrap_or_default();
        let text = crate::ui::wizards::transfer_report(&lines, &t.done, &header, only_errors);
        match std::fs::write(path, text) {
            Ok(()) => self.set_status(tf!("Guardado en {}", path), false),
            Err(e) => self.set_status(tf!("No se pudo guardar {}: {}", path, e), true),
        }
    }

    fn finish_transfer(&mut self, ctx: &egui::Context, res: Result<String, String>, refresh: Option<(String, String)>) {
        if let Some(t) = self.transfer_dialog.as_mut() {
            t.running = false;
            t.done = Some(res.clone());
        }
        match res {
            Ok(m) => {
                self.set_status(m, false);
                if let Some((cid, d)) = refresh {
                    self.refresh_target_db(ctx, &cid, &d);
                }
            }
            Err(e) => self.set_status(e, true),
        }
    }

    fn after_job(&mut self, ctx: &egui::Context, after: AfterJob) {
        match after {
            AfterJob::Nothing => {}
            AfterJob::Objects(cid, db) => self.start_load_objects(ctx, &cid, &db),
            AfterJob::Databases(cid) => self.reload_databases(ctx, &cid),
            AfterJob::DroppedDb(cid, db) => {
                self.close_tabs_of(&cid, Some(&db));
                self.reload_databases(ctx, &cid);
            }
            AfterJob::DataTab(tab_id) => self.fetch_table_data_for_tab(ctx, tab_id),
            AfterJob::Accounts(cid) => self.load_accounts(ctx, &cid),
        }
    }

    /// Runs SQL statements in the background, reports the result and refreshes.
    fn run_sql_job(
        &mut self,
        ctx: &egui::Context,
        conn_id: &str,
        db: Option<String>,
        stmts: Vec<String>,
        ok_msg: String,
        after: AfterJob,
    ) {
        if self.deny_ro(conn_id) {
            return;
        }
        let Some(pool) = self.pool_of(conn_id) else {
            self.set_status(tr("La conexión no está abierta."), true);
            return;
        };
        self.set_status(tr("Ejecutando..."), false);
        self.spawn_task(
            ctx,
            move || db::run_statements(&pool, db.as_deref(), &stmts),
            move |app, ctx, res| match res {
                Ok(()) => {
                    app.set_status(ok_msg, false);
                    app.after_job(ctx, after);
                }
                Err(e) => app.set_status(e, true),
            },
        );
    }

    fn drop_tables_job(&mut self, ctx: &egui::Context, conn_id: &str, db: String, tables: Vec<String>, ok_msg: String) {
        if self.deny_ro(conn_id) {
            return;
        }
        let Some(pool) = self.pool_of(conn_id) else {
            self.set_status(tr("La conexión no está abierta."), true);
            return;
        };
        self.set_status(tr("Ejecutando..."), false);
        let after = AfterJob::Objects(conn_id.to_string(), db.clone());
        self.spawn_task(
            ctx,
            move || db::drop_tables(&pool, &db, &tables),
            move |app, ctx, res| match res {
                Ok(()) => {
                    app.set_status(ok_msg, false);
                    app.after_job(ctx, after);
                }
                Err(e) => app.set_status(e, true),
            },
        );
    }

    fn reload_databases(&mut self, ctx: &egui::Context, conn_id: &str) {
        let Some(pool) = self.pool_of(conn_id) else {
            return;
        };
        let filter = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.filter_databases.clone())
            .unwrap_or_default();
        let cid = conn_id.to_string();
        self.spawn_task(
            ctx,
            move || db::list_databases(&pool, &filter),
            move |app, _ctx, res| match res {
                Ok(list) => {
                    if let Some(state) = app.active.get_mut(&cid) {
                        state.objects_by_db.retain(|k, _| list.contains(k));
                        state.databases = list;
                    }
                    if app.selected_conn_id.as_deref() == Some(cid.as_str()) {
                        let still = app
                            .selected_db
                            .as_ref()
                            .map(|d| {
                                app.active
                                    .get(&cid)
                                    .map(|s| s.databases.contains(d))
                                    .unwrap_or(false)
                            })
                            .unwrap_or(true);
                        if !still {
                            app.selected_db = None;
                            app.selected_object = None;
                        }
                    }
                    app.set_status(tr("Lista de bases de datos actualizada."), false);
                }
                Err(e) => app.set_status(e, true),
            },
        );
    }

    fn select_database(&mut self, ctx: &egui::Context, conn_id: &str, db_name: &str, force: bool) {
        self.selected_conn_id = Some(conn_id.to_string());
        self.selected_db = Some(db_name.to_string());
        self.selected_object = None;
        self.active_tab_idx = 0;
        let need_load = self
            .active
            .get(conn_id)
            .map(|s| !s.objects_by_db.contains_key(db_name))
            .unwrap_or(false);
        if need_load || force {
            self.start_load_objects(ctx, conn_id, db_name);
        }
    }

    fn save_data_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        if self.tab_conn(tab_id).is_some_and(|c| self.deny_ro(&c)) {
            return;
        }
        let Some(WorkspaceTab::TableData {
            conn_id,
            db,
            table,
            grid: Some(grid),
            saving,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        if !grid.is_dirty() {
            return;
        }
        let ops = grid.pending_ops();
        let Some(pool) = self.active.get(conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            return;
        };
        *saving = true;
        let (db_s, tbl_s) = (db.clone(), table.clone());
        self.spawn_task(
            ctx,
            move || db::apply_row_changes(&pool, &db_s, &tbl_s, ops),
            move |app, ctx, res| {
                if let Some(WorkspaceTab::TableData { saving, .. }) =
                    app.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                {
                    *saving = false;
                }
                match res {
                    Ok(msg) => {
                        app.set_status(msg, false);
                        app.fetch_table_data_for_tab(ctx, tab_id);
                    }
                    Err(e) => app.set_status(e, true),
                }
            },
        );
    }

    fn save_design_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        if self.tab_conn(tab_id).is_some_and(|c| self.deny_ro(&c)) {
            return;
        }
        let Some(WorkspaceTab::TableDesign {
            conn_id,
            db,
            edit: Some(edit),
            saving,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let plan: Vec<(String, Option<String>)> =
            edit.plan(db).into_iter().map(|st| (st.sql, st.restore)).collect();
        if plan.is_empty() {
            self.set_status(tr("No hay cambios que guardar."), false);
            return;
        }
        let Some(pool) = self.active.get(conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            self.set_status(tr("La conexión no está abierta."), true);
            return;
        };
        *saving = true;
        let new_name = edit.table_name.trim().to_string();
        let (cid, db_s) = (conn_id.clone(), db.clone());
        let db_run = db_s.clone();
        self.spawn_task(
            ctx,
            move || db::run_design_plan(&pool, &db_run, &plan),
            move |app, ctx, res| {
                if let Some(WorkspaceTab::TableDesign { saving, table, .. }) =
                    app.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                {
                    *saving = false;
                    if res.is_ok() {
                        *table = new_name.clone();
                    }
                }
                match res {
                    Ok(()) => {
                        app.set_status(tf!("Tabla `{}` guardada.", new_name), false);
                        app.fetch_design_for_tab(ctx, tab_id);
                        app.start_load_objects(ctx, &cid, &db_s);
                    }
                    Err(e) => app.set_status(e, true),
                }
            },
        );
    }

    fn handle_tree_action(&mut self, ctx: &egui::Context, action: TreeAction) {
        let writes_on = match &action {
            TreeAction::NewDb(id)
            | TreeAction::EditDb(id, _)
            | TreeAction::DropDb(id, _)
            | TreeAction::RunSqlFile(id, _)
            | TreeAction::Paste(id, _, _) => Some(id.clone()),
            TreeAction::Obj(id, _, a) if obj_action_writes(a) => Some(id.clone()),
            _ => None,
        };
        if writes_on.is_some_and(|id| self.deny_ro(&id)) {
            return;
        }
        match action {
            TreeAction::ToggleConn(id) => {
                self.selected_conn_id = Some(id.clone());
                self.selected_db = None;
                self.selected_object = None;
                self.tree_level = 0;
                if self.active.contains_key(&id) {
                    if !self.expanded_conns.remove(&id) {
                        self.expanded_conns.insert(id);
                    }
                } else {
                    self.start_connect(ctx, &id);
                }
            }
            TreeAction::SelectConn(id) => {
                self.selected_conn_id = Some(id);
                self.selected_db = None;
                self.selected_object = None;
                self.tree_level = 0;
            }
            TreeAction::ToggleDb(id, d) => {
                let open = self
                    .active
                    .get(&id)
                    .map(|s| s.objects_by_db.contains_key(&d))
                    .unwrap_or(false);
                let key = (id.clone(), d.clone());
                if !open {
                    self.expanded_dbs.insert(key);
                } else if !self.expanded_dbs.remove(&key) {
                    self.expanded_dbs.insert(key);
                }
                self.select_database(ctx, &id, &d, false);
                self.tree_level = 1;
            }
            TreeAction::SelectDb(id, d) => {
                self.selected_conn_id = Some(id);
                self.selected_db = Some(d);
                self.selected_object = None;
                self.active_tab_idx = 0;
                self.tree_level = 1;
            }
            TreeAction::SelectCat(id, d, k) => {
                if self.active_kind != k {
                    self.obj_sort = (0, false);
                }
                self.select_database(ctx, &id, &d, false);
                self.active_kind = k;
                self.tree_level = 2;
            }
            TreeAction::ToggleCat(id, d, k) => {
                let key = (id.clone(), d.clone(), k);
                if !self.expanded_cats.remove(&key) {
                    self.expanded_cats.insert(key);
                }
                self.select_database(ctx, &id, &d, false);
                self.active_kind = k;
                self.tree_level = 2;
            }
            TreeAction::SelectItem(id, d, k, name, secondary) => {
                let same_place = self.active_kind == k
                    && self.selected_conn_id.as_deref() == Some(id.as_str())
                    && self.selected_db.as_deref() == Some(d.as_str());
                self.select_database(ctx, &id, &d, false);
                self.active_kind = k;
                self.tree_level = 3;
                if k == ObjectKind::Table {
                    let order: Vec<String> = self
                        .current_db_objects()
                        .map(|o| o.tables.iter().map(|t| t.name.clone()).collect())
                        .unwrap_or_default();
                    let mods = if same_place { ctx.input(|i| i.modifiers) } else { egui::Modifiers::NONE };
                    self.click_table(&name, &order, mods, secondary);
                } else {
                    self.selected_object = Some(name);
                }
            }
            TreeAction::Obj(id, d, a) => {
                self.selected_conn_id = Some(id);
                self.selected_db = Some(d);
                self.handle_obj_action(ctx, a);
            }
            TreeAction::Connect(id) => {
                if !self.active.contains_key(&id) {
                    self.read_only.remove(&id);
                }
                self.start_connect(ctx, &id);
            }
            TreeAction::ConnectReadOnly(id) => {
                if self.active.contains_key(&id) {
                    self.set_read_only(&id, true);
                } else if !self.connecting_conns.contains(&id) {
                    self.read_only.insert(id.clone());
                    self.selected_conn_id = Some(id.clone());
                    self.tree_level = 0;
                    self.start_connect(ctx, &id);
                }
            }
            TreeAction::SetReadOnly(id, on) => self.set_read_only(&id, on),
            TreeAction::Disconnect(id) => self.close_conn(&id),
            TreeAction::Reconnect(id) => {
                // Reconnecting keeps the mode.
                let ro = self.is_ro(&id);
                self.disconnect_conn(&id);
                if ro {
                    self.read_only.insert(id.clone());
                }
                self.start_connect(ctx, &id);
            }
            TreeAction::EditConn(idx) => self.open_edit_connection_dialog(idx),
            TreeAction::NewConn => self.open_new_connection_dialog(),
            TreeAction::RemoveConn(id) => {
                let name = self
                    .connections
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.display_name().to_string())
                    .unwrap_or_default();
                self.confirm = Some(ConfirmModal {
                    title: tr("Eliminar conexión").into(),
                    message: tf!("¿Seguro que deseas eliminar la conexión «{}»?", name),
                    action: ConfirmAction::RemoveConnection(id),
                });
            }
            TreeAction::DuplicateConn(idx) => {
                if let Some(mut cfg) = self.connections.get(idx).cloned() {
                    cfg.id = models::generate_id();
                    cfg.name = tf!("{} (copia)", cfg.display_name());
                    self.connections.insert(idx + 1, cfg);
                    match models::save_connections(&self.connections) {
                        Ok(()) => self.set_status(tr("Conexión duplicada."), false),
                        Err(e) => self.set_status(e, true),
                    }
                }
            }
            TreeAction::NewDb(id) => {
                let d = self.dialect_of(&id);
                self.prompt = Some(PromptModal {
                    title: tr("Nueva Base de datos").into(),
                    kind: PromptKind::NewDatabase { conn_id: id },
                    value: String::new(),
                    charset: match d {
                        Dialect::Pg => "UTF8".into(),
                        Dialect::Ms => String::new(),
                        Dialect::My => "utf8mb4".into(),
                    },
                    collation: String::new(),
                    flag: false,
                });
            }
            TreeAction::NewQuery(id, db) => {
                self.selected_conn_id = Some(id);
                self.selected_db = db;
                self.selected_object = None;
                self.open_new_query_tab(None);
            }
            TreeAction::RunSqlFile(id, db) => {
                self.prompt = Some(PromptModal {
                    title: tr("Ejecutar Archivo SQL").into(),
                    kind: PromptKind::RunSqlFile { conn_id: id, db },
                    value: String::new(),
                    charset: String::new(),
                    collation: String::new(),
                    flag: false,
                });
            }
            TreeAction::RefreshDbs(id) => self.reload_databases(ctx, &id),
            TreeAction::OpenDb(id, d) => {
                self.expanded_conns.insert(id.clone());
                self.expanded_dbs.insert((id.clone(), d.clone()));
                self.select_database(ctx, &id, &d, false);
            }
            TreeAction::OpenDbInPane(id, d, side) => {
                if !self.dual_pane {
                    self.toggle_dual_pane();
                }
                if self.pane_side != side {
                    self.swap_pane();
                }
                self.expanded_conns.insert(id.clone());
                self.expanded_dbs.insert((id.clone(), d.clone()));
                self.select_database(ctx, &id, &d, false);
                self.tree_level = 1;
            }
            TreeAction::CloseDb(id, d) => {
                self.expanded_dbs.remove(&(id.clone(), d.clone()));
                if let Some(state) = self.active.get_mut(&id) {
                    state.objects_by_db.remove(&d);
                }
                if self.selected_conn_id.as_deref() == Some(id.as_str())
                    && self.selected_db.as_deref() == Some(d.as_str())
                {
                    self.selected_db = None;
                    self.selected_object = None;
                }
                if let Some(p) = self.other_pane.as_mut().filter(|p| {
                    p.conn_id.as_deref() == Some(id.as_str()) && p.db.as_deref() == Some(d.as_str())
                }) {
                    p.db = None;
                    p.object = None;
                    p.multi_sel.clear();
                }
                self.close_tabs_of(&id, Some(&d));
                self.set_status(tf!("Base de datos `{}` cerrada.", d), false);
            }
            TreeAction::EditDb(id, d) => {
                let Some(pool) = self.pool_of(&id) else { return };
                let d2 = d.clone();
                self.spawn_task(
                    ctx,
                    move || db::database_charset(&pool, &d2),
                    move |app, _ctx, res| match res {
                        Ok((cs, col)) => {
                            // SQL Server has no charset: the field keeps the original
                            // collation, to tell whether it was changed.
                            let cs = if app.dialect_of(&id) == Dialect::Ms { col.clone() } else { cs };
                            app.prompt = Some(PromptModal {
                                title: tf!("Editar Base de Datos «{}»", d),
                                value: d.clone(),
                                kind: PromptKind::EditDatabase { conn_id: id, db: d },
                                charset: cs,
                                collation: col,
                                flag: false,
                            });
                        }
                        Err(e) => app.set_status(e, true),
                    },
                );
            }
            TreeAction::DropDb(id, d) => {
                if let Some(p) = self.pool_of(&id) {
                    db::forget_db(&p, &d);
                }
                self.confirm = Some(ConfirmModal {
                    title: tr("Eliminar Base de datos").into(),
                    message: tf!("¿Seguro que deseas eliminar la base de datos `{}` y TODO su contenido?\nEsta acción no se puede deshacer.", d),
                    action: ConfirmAction::Sql {
                        conn_id: id.clone(),
                        db: None,
                        stmts: vec![format!("DROP DATABASE {}", self.dialect_of(&id).q(&d))],
                        ok_msg: tf!("Base de datos `{}` eliminada.", d),
                        after: AfterJob::DroppedDb(id, d.clone()),
                    },
                });
            }
            TreeAction::DumpDb(id, d) => {
                self.prompt = Some(PromptModal {
                    title: tf!("Archivo de volcado SQL «{}»", d),
                    value: default_file_path(&format!("{d}.sql")),
                    kind: PromptKind::DumpSql {
                        conn_id: id,
                        db: d,
                        tables: None,
                    },
                    charset: String::new(),
                    collation: String::new(),
                    flag: true,
                });
            }
            TreeAction::RefreshDb(id, d) => self.select_database(ctx, &id, &d, true),
            TreeAction::Paste(id, d, with_data) => self.paste_tables(ctx, &id, &d, with_data),
        }
    }

    /// The side being used, as stored for later.
    fn current_pane(&self) -> PaneState {
        PaneState {
            conn_id: self.selected_conn_id.clone(),
            db: self.selected_db.clone(),
            object: self.selected_object.clone(),
            multi_sel: self.multi_sel.clone(),
            multi_sel_ctx: self.multi_sel_ctx.clone(),
            sel_anchor: self.sel_anchor.clone(),
            kind: self.active_kind,
            search: self.object_search.clone(),
            show_search: self.show_object_search,
            focus_search: false,
            sort: self.obj_sort,
            show_roles: self.show_roles,
            tree_level: self.tree_level,
            side: self.pane_side,
            tab: 0,
        }
    }

    /// Side a workspace tab belongs to (the active side while it has none yet).
    fn side_of_tab(&self, idx: usize) -> u8 {
        let key = self.tabs.get(idx).map_or(0, |t| t.key_id());
        self.tab_side.get(&key).copied().unwrap_or(self.pane_side)
    }

    /// Whether tab `idx` is shown in the panel in use: always outside the
    /// double panel; "Objetos" belongs to both sides.
    fn tab_on_this_side(&self, idx: usize) -> bool {
        !self.dual_pane || idx == 0 || self.side_of_tab(idx) == self.pane_side
    }

    /// Double panel: tabs opened since the last frame go to the side that
    /// was active when they opened, and a tab of the other side made the
    /// active one (opened again from here) moves to this side.
    fn claim_tabs(&mut self) {
        if !self.dual_pane {
            return;
        }
        let side = self.pane_side;
        let live: HashSet<usize> = self.tabs.iter().map(|t| t.key_id()).collect();
        self.tab_side.retain(|k, _| live.contains(k));
        for t in &self.tabs {
            let k = t.key_id();
            if k != 0 {
                self.tab_side.entry(k).or_insert(side);
            }
        }
        self.active_tab_idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
        let k = self.tabs[self.active_tab_idx].key_id();
        if k != 0 {
            self.tab_side.insert(k, side);
        }
    }

    /// Removes tab `idx` (never "Objetos"); the panel in use then shows its
    /// previous tab, or "Objetos" when it has none left.
    fn remove_tab(&mut self, idx: usize) {
        if idx == 0 || idx >= self.tabs.len() {
            return;
        }
        let active_key = self.tabs[self.active_tab_idx.min(self.tabs.len() - 1)].key_id();
        let removed = self.tabs.remove(idx);
        self.tab_side.remove(&removed.key_id());
        if active_key != removed.key_id() {
            self.active_tab_idx = self.tabs.iter().position(|t| t.key_id() == active_key).unwrap_or(0);
            return;
        }
        let mut j = idx.min(self.tabs.len() - 1);
        while j > 0 && !self.tab_on_this_side(j) {
            j -= 1;
        }
        if j == 0 && self.dual_pane {
            // No earlier tab here: the next one of this side, if any.
            j = (idx..self.tabs.len()).find(|&i| self.tab_on_this_side(i)).unwrap_or(0);
        }
        self.active_tab_idx = j;
    }

    /// Exchanges the side in the fields with the one waiting in `other_pane`.
    fn swap_pane(&mut self) {
        if self.other_pane.is_none() {
            return;
        }
        self.claim_tabs();
        let cur_tab = self.tabs.get(self.active_tab_idx).map_or(0, |t| t.key_id());
        let Some(p) = self.other_pane.as_mut() else { return };
        let next_tab = std::mem::replace(&mut p.tab, cur_tab);
        std::mem::swap(&mut self.selected_conn_id, &mut p.conn_id);
        std::mem::swap(&mut self.selected_db, &mut p.db);
        std::mem::swap(&mut self.selected_object, &mut p.object);
        std::mem::swap(&mut self.multi_sel, &mut p.multi_sel);
        std::mem::swap(&mut self.multi_sel_ctx, &mut p.multi_sel_ctx);
        std::mem::swap(&mut self.sel_anchor, &mut p.sel_anchor);
        std::mem::swap(&mut self.active_kind, &mut p.kind);
        std::mem::swap(&mut self.object_search, &mut p.search);
        std::mem::swap(&mut self.show_object_search, &mut p.show_search);
        std::mem::swap(&mut self.focus_object_search, &mut p.focus_search);
        std::mem::swap(&mut self.obj_sort, &mut p.sort);
        std::mem::swap(&mut self.show_roles, &mut p.show_roles);
        std::mem::swap(&mut self.tree_level, &mut p.tree_level);
        std::mem::swap(&mut self.pane_side, &mut p.side);
        let side = self.pane_side;
        self.active_tab_idx = self
            .tabs
            .iter()
            .position(|t| t.key_id() == next_tab && (next_tab == 0 || self.tab_side.get(&next_tab) == Some(&side)))
            .unwrap_or(0);
        self.type_ahead.clear();
    }

    /// F3 / Ver → Panel doble / toolbar: shows or hides the second panel.
    /// The new panel starts on the same database, like a file manager does;
    /// a panel used before comes back as it was.
    fn toggle_dual_pane(&mut self) {
        self.dual_pane = !self.dual_pane;
        if self.dual_pane {
            if self.other_pane.as_ref().map_or(true, |p| p.conn_id.is_none()) {
                let mut p = self.current_pane();
                p.side = 1 - self.pane_side;
                p.object = None;
                p.multi_sel.clear();
                p.sel_anchor = None;
                self.other_pane = Some(p);
            }
            // Every open tab stays with the panel in use, on the tab it
            // shows; the new panel starts on "Objetos".
            self.tab_side.clear();
            if let Some(p) = self.other_pane.as_mut() {
                p.tab = 0;
            }
            self.claim_tabs();
            self.set_status(tr("Panel doble: cada panel tiene sus pestañas y lo que abras va al panel activo (clic en un panel o F6 para cambiar; F3 cierra el otro)."), false);
        } else {
            self.set_status(tr("Panel doble desactivado."), false);
        }
        self.type_ahead.clear();
    }

    /// F6: the other panel becomes the active one.
    fn switch_pane(&mut self) {
        if self.dual_pane && self.other_pane.is_some() {
            self.swap_pane();
        }
    }

    /// Name of the connection `id` as shown in the tree.
    fn conn_name(&self, id: &str) -> String {
        self.connections
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.display_name().to_string())
            .unwrap_or_default()
    }

    /// The workspace: tab bar and the tab in use, or, in double panel mode,
    /// two halves side by side, each with its own tabs ("Objetos" on both).
    /// Whatever is opened goes to the panel in use; the other one keeps
    /// showing what it had.
    fn ui_workspace(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if !self.dual_pane || self.other_pane.is_none() {
            self.pane_keys = true;
            self.ui_tab_bar(ui);
            self.ui_tab_body(ui, ctx);
            return;
        }
        self.claim_tabs();
        let full = ui.available_rect_before_wrap();
        let gap = 5.0;
        let half = ((full.width() - gap) / 2.0).floor();
        let rects = [
            Rect::from_min_size(full.min, Vec2::new(half, full.height())),
            Rect::from_min_max(Pos2::new(full.left() + half + gap, full.top()), full.max),
        ];
        // A press on the idle panel makes it the active one, before drawing.
        let press = ui.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None });
        if let Some(p) = press {
            let idle = rects[(1 - self.pane_side) as usize];
            if idle.contains(p) && ui.ctx().layer_id_at(p) == Some(ui.layer_id()) {
                self.swap_pane();
            }
        }
        let active_side = self.pane_side;
        for side in [0u8, 1u8] {
            let rect = rects[side as usize];
            let is_active = side == active_side;
            if !is_active {
                self.swap_pane();
            }
            self.pane_keys = is_active;
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min))
                    .id_salt(("workspace_pane", side)),
            );
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            self.ui_tab_bar(&mut child);
            self.ui_tab_body(&mut child, ctx);
            if !is_active {
                self.swap_pane();
            }
        }
        self.pane_keys = true;
        // Frame of each panel, the active one in the accent colour.
        let p = ui.painter();
        for side in [0u8, 1u8] {
            let r = rects[side as usize].shrink(0.5);
            if side == self.pane_side {
                p.rect_stroke(r, 0.0, Stroke::new(1.5, theme::ACCENT_BLUE()));
            } else {
                p.rect_stroke(r, 0.0, Stroke::new(1.0, theme::BORDER_LIGHT()));
            }
        }
        ui.allocate_rect(full, Sense::hover());
    }

    /// Title of a panel of the double panel: which connection and database it
    /// shows, highlighted on the active panel.
    fn ui_pane_title(&mut self, ui: &mut egui::Ui, active: bool) {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
        let p = ui.painter();
        let bg = if active { theme::SELECTION_BG() } else { theme::BG_HEADER() };
        p.rect_filled(rect, 0.0, bg);
        p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, theme::BORDER_LIGHT()));
        let side = if self.pane_side == 0 { tr("Izquierdo") } else { tr("Derecho") };
        let place = match (&self.selected_conn_id, &self.selected_db) {
            (Some(c), Some(d)) => format!("{}  /  {d}", self.conn_name(c)),
            (Some(c), None) => tf!("{}  /  (elige una base de datos en el árbol)", self.conn_name(c)),
            _ => tr("(elige una base de datos en el árbol)").to_string(),
        };
        draw_db_icon(p, Pos2::new(rect.left() + 14.0, rect.center().y), self.selected_db.is_some());
        let color = if active { theme::TEXT_PRIMARY() } else { theme::TEXT_MUTED() };
        let placed = p.with_clip_rect(rect.shrink(1.0)).text(
            Pos2::new(rect.left() + 28.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            &place,
            egui::FontId::proportional(12.5),
            color,
        );
        if self.selected_conn_id.as_deref().is_some_and(|c| self.is_ro(c)) {
            let x = placed.right() + 14.0;
            draw_lock(p, Pos2::new(x, rect.center().y - 0.5), 0.85, theme::RO_ICON());
            p.with_clip_rect(rect.shrink(1.0)).text(
                Pos2::new(x + 8.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                tr("(Solo lectura)"),
                egui::FontId::proportional(12.0),
                theme::RO_TEXT(),
            );
        }
        let tag = if active { tf!("{} · activo", side) } else { side.to_string() };
        p.text(
            Pos2::new(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            tag,
            egui::FontId::proportional(11.0),
            if active { theme::ACCENT_BLUE() } else { theme::TEXT_MUTED() },
        );
        resp.on_hover_text(tr("Clic en el panel para usarlo · F6 cambia de panel · F3 cierra el panel doble"));
    }

    fn sel_ctx_key(&self) -> (String, String) {
        (
            self.selected_conn_id.clone().unwrap_or_default(),
            self.selected_db.clone().unwrap_or_default(),
        )
    }

    /// Selected tables: the Ctrl/Shift+click selection when it still holds the
    /// current object, otherwise just the current object.
    fn selected_tables(&self) -> Vec<String> {
        let Some(cur) = &self.selected_object else {
            return Vec::new();
        };
        if self.multi_sel_ctx.as_ref() == Some(&self.sel_ctx_key()) && self.multi_sel.contains(cur) {
            self.multi_sel.clone()
        } else {
            vec![cur.clone()]
        }
    }

    /// Click on a table of a list shown in `order`: a plain click selects only
    /// it, Ctrl+click adds or removes it, Shift+click selects the range from
    /// the last clicked table. A right click keeps the selection it falls in.
    fn click_table(&mut self, name: &str, order: &[String], mods: egui::Modifiers, secondary: bool) {
        let key = self.sel_ctx_key();
        if self.multi_sel_ctx.as_ref() != Some(&key) || !self.selected_object.as_ref().is_some_and(|c| self.multi_sel.contains(c)) {
            self.multi_sel = self.selected_object.iter().cloned().collect();
            self.multi_sel_ctx = Some(key);
        }
        let name_s = name.to_string();
        if secondary {
            if !self.multi_sel.contains(&name_s) {
                self.multi_sel = vec![name_s.clone()];
                self.sel_anchor = Some(name_s.clone());
            }
            self.selected_object = Some(name_s);
            return;
        }
        if mods.shift {
            let anchor = self.sel_anchor.clone().or_else(|| self.selected_object.clone());
            let a = anchor.and_then(|a| order.iter().position(|n| *n == a));
            if let (Some(a), Some(b)) = (a, order.iter().position(|n| n == name)) {
                let range = order[a.min(b)..=a.max(b)].to_vec();
                if mods.command {
                    for n in range {
                        if !self.multi_sel.contains(&n) {
                            self.multi_sel.push(n);
                        }
                    }
                } else {
                    self.multi_sel = range;
                }
                self.selected_object = Some(name_s);
                return;
            }
        }
        if mods.command {
            if let Some(i) = self.multi_sel.iter().position(|n| *n == name_s) {
                self.multi_sel.remove(i);
                self.selected_object = self.multi_sel.last().cloned();
            } else {
                self.multi_sel.push(name_s.clone());
                self.selected_object = Some(name_s.clone());
            }
            self.sel_anchor = Some(name_s);
            return;
        }
        self.multi_sel = vec![name_s.clone()];
        self.sel_anchor = Some(name_s.clone());
        self.selected_object = Some(name_s);
    }

    /// Selects every table of the current database (Ctrl+A).
    fn select_all_tables(&mut self) {
        let names: Vec<String> = self
            .current_db_objects()
            .map(|o| o.tables.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default();
        if names.is_empty() {
            return;
        }
        self.multi_sel_ctx = Some(self.sel_ctx_key());
        self.selected_object = names.first().cloned();
        self.sel_anchor = names.first().cloned();
        self.multi_sel = names;
    }

    fn handle_obj_action(&mut self, ctx: &egui::Context, action: ObjAction) {
        if obj_action_writes(&action) {
            let target = if matches!(action, ObjAction::NewAccount(_) | ObjAction::DropAccount(_)) {
                self.accounts_conn()
            } else {
                self.selected_conn_id.clone()
            };
            if target.is_some_and(|c| self.deny_ro(&c)) {
                return;
            }
        }
        let action = match action {
            ObjAction::NewAccount(_)
            | ObjAction::EditAccount(_)
            | ObjAction::DropAccount(_)
            | ObjAction::AccountPrivs(_)
            | ObjAction::RefreshAccounts => {
                self.handle_account_action(ctx, action);
                return;
            }
            other => other,
        };
        let (Some(cid), Some(dbn)) = (self.selected_conn_id.clone(), self.selected_db.clone()) else {
            return;
        };
        let dialect = self.dialect_of(&cid);
        let pg = dialect == Dialect::Pg;
        let fq = |t: &str| dialect.table(&dbn, t);
        match action {
            ObjAction::NewAccount(_)
            | ObjAction::EditAccount(_)
            | ObjAction::DropAccount(_)
            | ObjAction::AccountPrivs(_)
            | ObjAction::RefreshAccounts => {}
            ObjAction::CopyTables(list) => {
                // "Copiar" on one table of a multiple selection copies them all.
                let sel = self.selected_tables();
                let list = if list.len() == 1 && sel.len() > 1 && sel.contains(&list[0]) { sel } else { list };
                let list = if list.is_empty() {
                    self.current_db_objects()
                        .map(|o| o.tables.iter().map(|t| t.name.clone()).collect())
                        .unwrap_or_default()
                } else {
                    list
                };
                let n = list.len();
                self.table_clip = Some(TableClip {
                    conn_id: cid.clone(),
                    db: dbn.clone(),
                    tables: list,
                });
                self.set_status(
                    tf!("{} tabla(s) copiada(s). Usa «Pegar» sobre otra base de datos.", n),
                    false,
                );
            }
            ObjAction::Paste(with_data) => self.paste_tables(ctx, &cid, &dbn, with_data),
            ObjAction::CopyToOtherPane(t, with_data) => {
                let Some((ocid, odb)) = self
                    .other_pane
                    .as_ref()
                    .and_then(|p| Some((p.conn_id.clone()?, p.db.clone()?)))
                else {
                    self.set_status(tr("El otro panel no tiene una base de datos abierta."), true);
                    return;
                };
                if ocid == cid && odb == dbn {
                    self.set_status(tr("Los dos paneles muestran la misma base de datos."), true);
                    return;
                }
                if self.deny_ro(&ocid) {
                    return;
                }
                let sel = self.selected_tables();
                let list = if sel.contains(&t) { sel } else { vec![t] };
                self.table_clip = Some(TableClip {
                    conn_id: cid.clone(),
                    db: dbn.clone(),
                    tables: list,
                });
                self.paste_tables(ctx, &ocid, &odb, with_data);
            }
            ObjAction::Open(t) => {
                self.selected_object = Some(t.clone());
                self.open_table_data_tab(ctx, &cid, &dbn, &t);
            }
            ObjAction::Design(t) => {
                self.selected_object = Some(t.clone());
                self.open_table_design_tab(ctx, &cid, &dbn, &t);
            }
            ObjAction::NewTable => self.open_new_table_design(&cid, &dbn),
            ObjAction::Drop(t) => {
                // "Eliminar" on one table of a multiple selection drops them all.
                let sel = self.selected_tables();
                let list = if sel.len() > 1 && sel.contains(&t) { sel } else { vec![t] };
                let n = list.len();
                let (title, message, ok_msg) = if n == 1 {
                    let t = &list[0];
                    (
                        tr("Eliminar Tabla").to_string(),
                        tf!("¿Seguro que deseas eliminar `{}`.`{}`?", dbn, t),
                        tf!("Se eliminó `{}`.", t),
                    )
                } else {
                    const SHOWN: usize = 15;
                    let mut names: Vec<String> = list.iter().take(SHOWN).map(|t| format!("`{t}`")).collect();
                    if n > SHOWN {
                        names.push(tf!("y {} más", n - SHOWN));
                    }
                    (
                        tr("Eliminar Tablas").to_string(),
                        tf!("¿Seguro que deseas eliminar estas {} tablas de `{}`?\n\n{}", n, dbn, names.join(", ")),
                        tf!("Se eliminaron {} tablas.", n),
                    )
                };
                // One DROP TABLE for all, ordered by their foreign keys (db::drop_tables).
                self.confirm = Some(ConfirmModal {
                    title,
                    message,
                    action: ConfirmAction::DropTables {
                        conn_id: cid.clone(),
                        db: dbn.clone(),
                        tables: list,
                        ok_msg,
                    },
                });
            }
            ObjAction::Truncate(t) => {
                self.confirm = Some(ConfirmModal {
                    title: tr("Vaciar Tabla").into(),
                    message: tf!("¿Vaciar `{}`? Se borran todas las filas y se reinicia el auto incremento.", t),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![if pg {
                            format!("TRUNCATE TABLE {} RESTART IDENTITY", fq(&t))
                        } else {
                            format!("TRUNCATE TABLE {}", fq(&t))
                        }],
                        ok_msg: tf!("Tabla `{}` vaciada.", t),
                        after: AfterJob::Objects(cid.clone(), dbn.clone()),
                    },
                });
            }
            ObjAction::Empty(t) => {
                self.confirm = Some(ConfirmModal {
                    title: tr("Borrar contenido de la tabla").into(),
                    message: tf!("¿Borrar todas las filas de `{}`? (el auto incremento se conserva)", t),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![format!("DELETE FROM {}", fq(&t))],
                        ok_msg: tf!("Contenido de `{}` borrado.", t),
                        after: AfterJob::Objects(cid.clone(), dbn.clone()),
                    },
                });
            }
            ObjAction::Duplicate(t) => {
                self.prompt = Some(PromptModal {
                    title: tf!("Duplicar Tabla «{}»", t),
                    value: format!("{t}_copy1"),
                    kind: PromptKind::DuplicateTable {
                        conn_id: cid,
                        db: dbn,
                        table: t,
                    },
                    charset: String::new(),
                    collation: String::new(),
                    flag: true,
                });
            }
            ObjAction::Import => {
                let target = if self.active_kind == ObjectKind::Table {
                    self.selected_object.clone()
                } else {
                    None
                };
                self.open_import_wizard(&cid, &dbn, target);
            }
            ObjAction::Export(t) => {
                let tables = self.table_names(&cid, &dbn);
                self.export_wizard = Some(ExportWizard::new(&cid, &dbn, tables, &t, "", ""));
            }
            ObjAction::Dump(t) => {
                self.prompt = Some(PromptModal {
                    title: tf!("Archivo de volcado SQL «{}»", t),
                    value: default_file_path(&format!("{t}.sql")),
                    kind: PromptKind::DumpSql {
                        conn_id: cid,
                        db: dbn,
                        tables: Some(vec![t]),
                    },
                    charset: String::new(),
                    collation: String::new(),
                    flag: true,
                });
            }
            ObjAction::Maintain(t, op) => {
                let sql = if dialect == Dialect::Ms {
                    match op {
                        "REINDEX" => format!("ALTER INDEX ALL ON {} REBUILD;", fq(&t)),
                        "CHECK" => format!("DBCC CHECKTABLE ({});", dialect.lit(Some(&dialect.table("", &t)))),
                        _ => format!("UPDATE STATISTICS {} WITH FULLSCAN;", fq(&t)),
                    }
                } else if pg {
                    match op {
                        "VACUUM" => format!("VACUUM (ANALYZE) {};", fq(&t)),
                        "REINDEX" => format!("REINDEX TABLE {};", fq(&t)),
                        _ => format!("ANALYZE {};", fq(&t)),
                    }
                } else {
                    format!("{op} TABLE {};", fq(&t))
                };
                self.open_new_query_tab(Some(sql));
                if let Some(tab) = self.tabs.last() {
                    let id = tab.key_id();
                    self.run_query_tab(ctx, id);
                }
            }
            ObjAction::CopyName(t) => {
                ctx.copy_text(t.clone());
                self.clipboard = Some(t);
                self.set_status(tr("Nombre copiado al portapapeles."), false);
            }
            ObjAction::Rename(t) => {
                self.prompt = Some(PromptModal {
                    title: tf!("Renombrar «{}»", t),
                    value: t.clone(),
                    kind: PromptKind::RenameTable {
                        conn_id: cid,
                        db: dbn,
                        table: t,
                    },
                    charset: String::new(),
                    collation: String::new(),
                    flag: false,
                });
            }
            ObjAction::Refresh => self.start_load_objects(ctx, &cid, &dbn),
            ObjAction::NewObject(k) => self.open_object_editor(ctx, &cid, &dbn, k, None),
            ObjAction::EditObject(k, n) => {
                self.selected_object = Some(n.clone());
                self.open_object_editor(ctx, &cid, &dbn, k, Some(n));
            }
            ObjAction::ExportObjectsSql(k, n) => self.open_obj_sql_export(k, n),
            ObjAction::DesignTriggerTable(n) => {
                let table = self
                    .current_db_objects()
                    .and_then(|o| o.triggers.iter().find(|t| t.name == n))
                    .map(|t| t.table.clone());
                if let Some(t) = table {
                    self.open_table_design_tab(ctx, &cid, &dbn, &t);
                    if let Some(WorkspaceTab::TableDesign { sub_tab, .. }) = self.tabs.get_mut(self.active_tab_idx) {
                        *sub_tab = DesignSubTab::Triggers;
                    }
                }
            }
            ObjAction::DropObject(k, n) => {
                let what = object_kind_label(k);
                self.confirm = Some(ConfirmModal {
                    title: tf!("Eliminar {}", what),
                    message: tf!("¿Seguro que deseas eliminar {} `{}`.`{}`?", what.to_lowercase(), dbn, n),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![format!("DROP {k} {}", fq(&n))],
                        ok_msg: tf!("{} `{}` eliminada.", what, n),
                        after: AfterJob::Objects(cid.clone(), dbn.clone()),
                    },
                });
            }
            ObjAction::RunRoutine(k, n) => {
                let sql = if k == "PROCEDURE" {
                    format!("CALL {}(/* parámetros */);", fq(&n))
                } else {
                    format!("SELECT {}(/* parámetros */) AS resultado;", fq(&n))
                };
                self.open_new_query_tab(Some(sql));
                self.set_status(tr("Completa los parámetros y pulsa Ejecutar."), false);
            }
            ObjAction::OpenQuery(n) => self.open_saved_query(&n),
            ObjAction::NewBackup => self.new_backup(ctx, &cid, &dbn),
            ObjAction::RestoreBackup(n) => {
                if let Some(p) = self.backup_path(&cid, &dbn, &n) {
                    self.open_backup(BackupMode::Restore, p);
                }
            }
            ObjAction::ExtractBackup(n) => {
                if let Some(p) = self.backup_path(&cid, &dbn, &n) {
                    self.open_backup(BackupMode::Extract, p);
                }
            }
            ObjAction::BackupFrom(mode) => {
                let start = self.backup_dir(&cid, &dbn).join("x").display().to_string();
                let exts = &[crate::backup::EXT, crate::backup::NAVICAT_EXT][..];
                self.pick_file(
                    ctx,
                    PickRequest::open(
                        FileTarget::BackupFile(mode),
                        tr("Elegir copia de seguridad"),
                        vec![(tr("Copias de seguridad (*.ncbk, *.nb3)"), exts), (tr("Todos"), &["*"][..])],
                        &start,
                    ),
                );
            }
            ObjAction::RenameBackup(n) => {
                let Some(path) = self.backup_path(&cid, &dbn, &n) else { return };
                self.prompt = Some(PromptModal {
                    title: tf!("Renombrar copia de seguridad «{}»", n),
                    value: n,
                    kind: PromptKind::RenameBackup { conn_id: cid, db: dbn, path },
                    charset: String::new(),
                    collation: String::new(),
                    flag: false,
                });
            }
            ObjAction::DropBackup(n) => {
                let Some(path) = self.backup_path(&cid, &dbn, &n) else { return };
                self.confirm = Some(ConfirmModal {
                    title: tr("Eliminar Copia de seguridad").into(),
                    message: tf!("¿Eliminar la copia de seguridad «{}»? El archivo se borra del disco y no se puede recuperar.", n),
                    action: ConfirmAction::RemoveBackup { conn_id: cid, db: dbn, name: n, path },
                });
            }
            ObjAction::OpenBackupDir => {
                let dir = self.backup_dir(&cid, &dbn);
                if dir.is_dir() {
                    crate::export::open_external(&dir);
                } else {
                    self.set_status(tr("Todavía no hay copias de seguridad de esta base de datos."), true);
                }
            }
            ObjAction::NewQuery => {
                self.selected_object = None;
                self.open_new_query_tab(Some(String::new()));
            }
            ObjAction::RenameQuery(n) => {
                self.prompt = Some(PromptModal {
                    title: tf!("Renombrar consulta «{}»", n),
                    value: n.clone(),
                    kind: PromptKind::RenameQuery { conn_id: cid, db: dbn, name: n },
                    charset: String::new(),
                    collation: String::new(),
                    flag: false,
                });
            }
            ObjAction::ExportQuerySql(n) => {
                let file: String = n
                    .chars()
                    .map(|c| if c.is_alphanumeric() || "-_ .".contains(c) { c } else { '_' })
                    .collect();
                self.prompt = Some(PromptModal {
                    title: tf!("Exportar consulta «{}» a SQL", n),
                    value: default_file_path(&format!("{}.sql", file.trim())),
                    kind: PromptKind::ExportQuery { conn_id: cid.clone(), db: dbn, name: n },
                    charset: String::new(),
                    collation: String::new(),
                    // "USE db;" at the start: only meaningful on MySQL / MariaDB.
                    flag: self.dialect_of(&cid) == Dialect::My,
                });
            }
            ObjAction::DropQuery(n) => {
                self.confirm = Some(ConfirmModal {
                    title: tr("Eliminar Consulta").into(),
                    message: tf!("¿Eliminar la consulta guardada «{}»?", n),
                    action: ConfirmAction::RemoveQuery { conn_id: cid, db: dbn, name: n },
                });
            }
        }
    }

    /// Scans, for the query editor's autocompletion, the tables of a database
    /// and (once per connection) the SQL words the server accepts.
    fn start_sql_scan(&mut self, ctx: &egui::Context, cid: &str, dbn: &str) {
        let Some(pool) = self.active.get(cid).map(|s| s.conn.pool.clone()) else {
            return;
        };
        let key = (cid.to_string(), dbn.to_string());
        self.sql_schema.insert(
            key.clone(),
            SchemaCache { loading: !dbn.is_empty(), ..Default::default() },
        );
        if !dbn.is_empty() {
            let (tx, ctx2, p) = (self.bg_tx.clone(), ctx.clone(), pool.clone());
            std::thread::spawn(move || {
                let res = db::completion_tables(&p, &key.1);
                let _ = tx.send(BackgroundEvent::Apply(Box::new(move |app, _| {
                    if let Some(c) = app.sql_schema.get_mut(&key) {
                        c.loading = false;
                        match res {
                            Ok(t) => c.tables = t,
                            Err(e) => app.set_status(tf!("Autocompletado: no se pudieron leer las tablas: {}", e), true),
                        }
                    }
                })));
                ctx2.request_repaint();
            });
        }
        if !self.sql_keywords.contains_key(cid) {
            let pg = pool.is_pg();
            // Built-in words until the server answers.
            self.sql_keywords.insert(cid.to_string(), sql_complete::build_keywords(Vec::new(), pg));
            let (tx, ctx2, cid) = (self.bg_tx.clone(), ctx.clone(), cid.to_string());
            std::thread::spawn(move || {
                let words = db::sql_keywords(&pool);
                let _ = tx.send(BackgroundEvent::Apply(Box::new(move |app, _| {
                    if app.active.contains_key(&cid) {
                        app.sql_keywords.insert(cid, sql_complete::build_keywords(words, pg));
                    }
                })));
                ctx2.request_repaint();
            });
        }
    }

    /// Loads the columns of a table for the query editor's autocompletion.
    fn start_column_scan(&mut self, ctx: &egui::Context, cid: &str, dbn: &str, table: &str) {
        let Some(pool) = self.active.get(cid).map(|s| s.conn.pool.clone()) else {
            return;
        };
        let key = (cid.to_string(), dbn.to_string());
        let Some(cache) = self.sql_schema.get_mut(&key) else {
            return;
        };
        let tkey = table.to_lowercase();
        if cache.columns.contains_key(&tkey) {
            return;
        }
        cache.columns.insert(tkey.clone(), None);
        let (tx, ctx2, table) = (self.bg_tx.clone(), ctx.clone(), table.to_string());
        std::thread::spawn(move || {
            let cols = db::completion_columns(&pool, &key.1, &table).unwrap_or_default();
            let _ = tx.send(BackgroundEvent::Apply(Box::new(move |app, _| {
                if let Some(c) = app.sql_schema.get_mut(&key) {
                    c.columns.insert(tkey, Some(cols));
                }
            })));
            ctx2.request_repaint();
        });
    }

    fn run_query_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        let Some(WorkspaceTab::SqlQuery {
            conn_id,
            db,
            sql,
            running,
            result,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let Some(cid) = conn_id.clone().or_else(|| self.selected_conn_id.clone()) else {
            *result = Some(QueryResult {
                columns: Vec::new(),
                rows: Vec::new(),
                affected_rows: 0,
                elapsed_ms: 0,
                message: tr("Selecciona y conecta una base de datos primero.").to_string(),
                is_error: true,
            });
            return;
        };
        let Some(pool) = self.active.get(&cid).map(|s| s.conn.pool.clone()) else {
            *result = Some(QueryResult {
                columns: Vec::new(),
                rows: Vec::new(),
                affected_rows: 0,
                elapsed_ms: 0,
                message: tr("La conexión seleccionada no está conectada.").to_string(),
                is_error: true,
            });
            return;
        };
        let read_only = self.read_only.contains(&cid);
        if read_only {
            if let Some(what) = crate::readonly::first_write(sql, pool.dialect()) {
                *result = Some(QueryResult {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    affected_rows: 0,
                    elapsed_ms: 0,
                    message: format!("{}\n{}", tr(RO_DENIED), tf!("Sentencia rechazada: {}", what)),
                    is_error: true,
                });
                *conn_id = Some(cid);
                return;
            }
        }
        *conn_id = Some(cid);
        *running = true;
        let sql_text = sql.clone();
        let db_opt = db.clone();
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let res = db::execute_sql_ro(&pool, db_opt.as_deref(), &sql_text, read_only);
            let _ = tx.send(BackgroundEvent::QueryExecuted {
                tab_id,
                result: res,
            });
            ctx_clone.request_repaint();
        });
    }

    fn process_bg_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.bg_rx.try_recv() {
            match ev {
                BackgroundEvent::Connected { conn_id, result } => {
                    self.connecting_conns.remove(&conn_id);
                    match result {
                        Ok((conn, databases)) => {
                            let ver = conn.server_version.clone();
                            let detected = conn.detected;
                            let kind = match models::ServerKind::from_version(&ver) {
                                models::ServerKind::Unknown => detected.map_or(models::ServerKind::Unknown, |d| d.0),
                                k => k,
                            };
                            self.sql_keywords.remove(&conn_id);
                            self.sql_schema.retain(|(c, _), _| c != &conn_id);
                            for t in self.tabs.iter_mut() {
                                if let WorkspaceTab::SqlQuery { ac, conn_id: Some(c), .. } = t {
                                    if c == &conn_id {
                                        ac.scanned = None;
                                    }
                                }
                            }
                            self.active.insert(
                                conn_id.clone(),
                                ConnectedState {
                                    conn: Arc::new(conn),
                                    databases,
                                    objects_by_db: HashMap::new(),
                                },
                            );
                            self.selected_conn_id = Some(conn_id.clone());
                            self.selected_db = None;
                            self.selected_object = None;
                            self.tree_level = 0;
                            self.expanded_conns.insert(conn_id.clone());
                            if self.is_ro(&conn_id) {
                                self.set_status(tf!("Conectado ({}) · Solo lectura", ver), false);
                            } else {
                                self.set_status(tf!("Conectado ({})", ver), false);
                            }
                            let mut changed = false;
                            if let Some(c) = self.connections.iter_mut().find(|c| c.id == conn_id) {
                                if kind != models::ServerKind::Unknown && c.server_kind != kind {
                                    c.server_kind = kind;
                                    changed = true;
                                }
                                // "Automático" keeps its mode and remembers the server (and the port found).
                                if c.engine == models::DbEngine::Auto {
                                    if let Some((_, port)) = detected {
                                        if c.port != port {
                                            c.port = port;
                                            changed = true;
                                        }
                                    }
                                } else {
                                    if kind == models::ServerKind::Postgres && c.engine != models::DbEngine::Postgres {
                                        c.engine = models::DbEngine::Postgres;
                                        changed = true;
                                    }
                                    if kind == models::ServerKind::SqlServer && c.engine != models::DbEngine::SqlServer {
                                        c.engine = models::DbEngine::SqlServer;
                                        changed = true;
                                    }
                                }
                            }
                            if changed {
                                let _ = models::save_connections(&self.connections);
                            }
                        }
                        Err(err) => {
                            self.read_only.remove(&conn_id);
                            self.set_status(err, true);
                        }
                    }
                }
                BackgroundEvent::ObjectsLoaded {
                    conn_id,
                    db,
                    result,
                } => match result {
                    Ok(mut objs) => {
                        objs.queries = models::list_saved_queries(&conn_id, &db);
                        if self.dialect_of(&conn_id) == Dialect::My {
                            objs.backups = crate::backup::list(&self.backup_dir(&conn_id, &db));
                        }
                        let count = objs.tables.len();
                        if let Some(state) = self.active.get_mut(&conn_id) {
                            state.objects_by_db.insert(db.clone(), objs);
                        }
                        self.set_status(tf!("`{}` cargado ({} tablas)", db, count), false);
                    }
                    Err(err) => self.set_status(err, true),
                },
                BackgroundEvent::TableDataLoaded { tab_id, result } => {
                    let tab_dialect = self.tab_conn(tab_id).map(|c| self.dialect_of(&c)).unwrap_or(Dialect::My);
                    if let Some(WorkspaceTab::TableData {
                        loading,
                        grid,
                        error,
                        goto_last,
                        ..
                    }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                    {
                        *loading = false;
                        match result {
                            Ok(page) => {
                                let mut g = DataGrid::from_page(page);
                                g.pg = tab_dialect;
                                // Form view moving across pages: first or last record of the new page.
                                if let Some(last) = goto_last.take() {
                                    if !g.rows.is_empty() {
                                        g.go_to_row(if last { g.rows.len() - 1 } else { 0 });
                                    }
                                }
                                *grid = Some(g);
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                }
                BackgroundEvent::TableDesignLoaded { tab_id, result } => {
                    let pg_tabs: Vec<usize> = self.pg_tab_ids();
                    if let Some(WorkspaceTab::TableDesign {
                        loading,
                        design,
                        edit,
                        table,
                        error,
                        ..
                    }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                    {
                        *loading = false;
                        match result {
                            Ok(d) => {
                                let mut e = DesignEdit::from_design(table, &d);
                                e.pg = pg_tabs.contains(&tab_id);
                                *edit = Some(e);
                                *design = Some(d);
                            }
                            Err(e) => *error = Some(e),
                        }
                    }
                }
                BackgroundEvent::QueryExecuted { tab_id, mut result } => {
                    let msg = result.message.clone();
                    let is_err = result.is_error;
                    let pg = self
                        .tabs
                        .iter()
                        .find(|t| t.key_id() == tab_id)
                        .and_then(|t| match t {
                            WorkspaceTab::SqlQuery { conn_id: Some(c), .. } => self.active.get(c),
                            _ => None,
                        })
                        .map(|st| st.conn.pool.dialect())
                        .unwrap_or(Dialect::My);
                    if let Some(WorkspaceTab::SqlQuery {
                        running,
                        result: slot,
                        grid,
                        order,
                        ..
                    }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                    {
                        *running = false;
                        // A new run starts with the query's own ORDER BY.
                        order.clear();
                        *grid = (!result.columns.is_empty()).then(|| {
                            DataGrid::from_result(result.columns.clone(), std::mem::take(&mut result.rows), pg)
                        });
                        *slot = Some(result);
                    }
                    self.set_status(msg, is_err);
                }
                BackgroundEvent::ActionFinished { refresh_db, result } => match result {
                    Ok(msg) => {
                        self.set_status(msg, false);
                        if let Some((cid, db)) = refresh_db {
                            self.start_load_objects(ctx, &cid, &db);
                        }
                    }
                    Err(e) => self.set_status(e, true),
                },
                BackgroundEvent::Apply(f) => f(self, ctx),
            }
        }
    }

    fn current_db_objects(&self) -> Option<&DatabaseObjects> {
        let cid = self.selected_conn_id.as_deref()?;
        let db = self.selected_db.as_deref()?;
        self.active.get(cid)?.objects_by_db.get(db)
    }

    fn current_object_count(&self) -> usize {
        if self.active_kind == ObjectKind::User {
            return self.visible_accounts().len();
        }
        let Some(objs) = self.current_db_objects() else {
            return 0;
        };
        match self.active_kind {
            ObjectKind::Table => objs.tables.len(),
            ObjectKind::View => objs.views.len(),
            ObjectKind::Function => objs.routines.len(),
            ObjectKind::Event => objs.events.len(),
            ObjectKind::Trigger => objs.triggers.len(),
            ObjectKind::User => objs.users.len(),
            ObjectKind::Query => objs.queries.len(),
            ObjectKind::Backup => objs.backups.len(),
            _ => objs.tables.len(),
        }
    }

    fn ui_menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        Frame::none()
            .fill(theme::BG_TOOLBAR())
            .inner_margin(Margin::symmetric(6.0, 2.0))
            .show(ui, |ui| {
                egui::menu::bar(ui, |ui| {
                    ui.menu_button(tr("Archivo"), |ui| {
                        self.menu_was_open = true;
                        ui.set_min_width(250.0);
                        ui.menu_button(tr("Nueva conexión"), |ui| {
                            self.menu_was_open = true;
                            if menu_item(ui, true, tr("Automático (detectar)..."), "") {
                                self.open_new_connection_dialog();
                            }
                            ui.separator();
                            for (label, engine, kind, port) in [
                                (tr("MySQL..."), DbEngine::MySql, ServerKind::MySql, 3306u16),
                                (tr("MariaDB..."), DbEngine::MySql, ServerKind::MariaDb, 3306),
                                (tr("PostgreSQL..."), DbEngine::Postgres, ServerKind::Postgres, 5432),
                                (tr("SQL Server..."), DbEngine::SqlServer, ServerKind::SqlServer, 1433),
                            ] {
                                if menu_item(ui, true, label, "") {
                                    let cfg = ConnectionConfig {
                                        engine,
                                        server_kind: kind,
                                        port,
                                        username: match engine {
                                            DbEngine::Postgres => "postgres".into(),
                                            DbEngine::SqlServer => "sa".into(),
                                            DbEngine::MySql => "root".into(),
                                            DbEngine::Auto => String::new(),
                                        },
                                        ..ConnectionConfig::default()
                                    };
                                    self.editing_conn_index = None;
                                    self.connection_dialog = Some(ConnectionDialog::new(cfg, false));
                                }
                            }
                        });
                        let has_db = self.selected_conn_id.is_some() && self.selected_db.is_some();
                        ui.menu_button(tr("Nuevo"), |ui| {
                            self.menu_was_open = true;
                            if menu_item(ui, !self.active.is_empty(), tr("Consulta"), "Ctrl+Q") {
                                self.open_new_query_tab(None);
                            }
                            ui.separator();
                            if menu_item(ui, has_db, tr("Tabla"), "Ctrl+N") {
                                self.handle_obj_action(ctx, ObjAction::NewTable);
                            }
                            if menu_item(ui, has_db, tr("Vista"), "") {
                                self.handle_obj_action(ctx, ObjAction::NewObject("VIEW"));
                            }
                            if menu_item(ui, has_db, tr("Función"), "") {
                                self.handle_obj_action(ctx, ObjAction::NewObject("FUNCTION"));
                            }
                            if menu_item(ui, has_db, tr("Procedimiento"), "") {
                                self.handle_obj_action(ctx, ObjAction::NewObject("PROCEDURE"));
                            }
                            if menu_item(ui, has_db, tr("Evento"), "") {
                                self.handle_obj_action(ctx, ObjAction::NewObject("EVENT"));
                            }
                        });
                        ui.separator();
                        ui.menu_button(tr("Abrir archivo externo"), |ui| {
                            self.menu_was_open = true;
                            if menu_item(ui, true, tr("Consulta (archivo SQL)..."), "") {
                                let start = self.settings.recent_files.first().cloned().unwrap_or_default();
                                self.pick_file(
                                    ctx,
                                    PickRequest::open(
                                        FileTarget::OpenSql,
                                        tr("Abrir archivo SQL"),
                                        vec![(tr("Archivos SQL"), &["sql", "txt"][..]), (tr("Todos"), &["*"][..])],
                                        &start,
                                    ),
                                );
                            }
                        });
                        ui.menu_button(tr("Abrir Reciente"), |ui| {
                            self.menu_was_open = true;
                            ui.set_min_width(220.0);
                            if self.settings.recent_files.is_empty() {
                                ui.add_enabled(false, egui::Button::new(tr("(Sin archivos recientes)")));
                            } else {
                                let list = self.settings.recent_files.clone();
                                let mut open: Option<String> = None;
                                for p in &list {
                                    let name = std::path::Path::new(p)
                                        .file_name()
                                        .map(|f| f.to_string_lossy().to_string())
                                        .unwrap_or_else(|| p.clone());
                                    if ui.button(name).on_hover_text(p.as_str()).clicked() {
                                        open = Some(p.clone());
                                        ui.close_menu();
                                    }
                                }
                                ui.separator();
                                if menu_item(ui, true, tr("Borrar lista"), "") {
                                    self.settings.recent_files.clear();
                                    let _ = settings::save(&self.settings);
                                }
                                if let Some(p) = open {
                                    self.open_sql_file(&p);
                                }
                            }
                        });
                        ui.separator();
                        if menu_item(ui, true, tr("Importar Conexiones..."), "") {
                            self.pick_file(
                                ctx,
                                PickRequest::open(
                                    FileTarget::CnxImport,
                                    tr("Importar Conexiones"),
                                    vec![(tr("Conexiones (*.ncx)"), &["ncx"][..])],
                                    "",
                                ),
                            );
                        }
                        if menu_item(ui, !self.connections.is_empty(), tr("Exportar Conexiones..."), "") {
                            let sel_id = self.selected_conn_id.clone();
                            self.export_cnx = Some(ExportCnxDialog {
                                selected: self
                                    .connections
                                    .iter()
                                    .map(|c| sel_id.as_deref().map_or(true, |s| s == c.id))
                                    .collect(),
                                search: String::new(),
                                path: dirs::home_dir()
                                    .map(|h| h.join(tr("conexiones.ncx")).display().to_string())
                                    .unwrap_or_else(|| tr("conexiones.ncx").into()),
                                with_passwords: false,
                            });
                        }
                        ui.separator();
                        ui.add_enabled(false, egui::Button::new(tr("Administrar Cloud...")))
                            .on_disabled_hover_text(tr("No disponible en esta versión"));
                        ui.separator();
                        if menu_item(ui, !self.active.is_empty(), tr("Cerrar conexión activa"), "Ctrl+Shift+T") {
                            self.close_active_connection();
                        }
                        if menu_item(ui, self.tabs.len() > 1, tr("Cerrar todo"), "Ctrl+Shift+W") {
                            self.close_all_tabs();
                        }
                        if menu_item(ui, self.active_tab_idx > 0, tr("Cerrar pestaña"), "Ctrl+W") {
                            self.close_active_tab();
                        }
                        if menu_item(ui, true, tr("Salir"), "") {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                    ui.menu_button(tr("Editar"), |ui| {
                        self.menu_was_open = true;
                        ui.set_min_width(200.0);
                        let text = self.edit_text_target;
                        let sel_obj = self.selected_object.clone().filter(|_| self.active_tab_idx == 0);
                        let can_copy = text.is_some() || sel_obj.is_some();
                        let can_paste = text.is_some() || (self.table_clip.is_some() && self.selected_db.is_some());
                        if menu_item(ui, can_copy, tr("Copiar"), "Ctrl+C") {
                            if let Some(id) = text {
                                self.pending_text_cmd = Some((id, TextCmd::Copy));
                            } else if let Some(name) = sel_obj {
                                ctx.copy_text(if self.active_kind == ObjectKind::Table {
                                    self.selected_tables().join("\n")
                                } else {
                                    name.clone()
                                });
                                if self.active_kind == ObjectKind::Table {
                                    self.handle_obj_action(ctx, ObjAction::CopyTables(vec![name]));
                                }
                            }
                        }
                        if menu_item(ui, can_paste, tr("Pegar"), "Ctrl+V") {
                            if let Some(id) = text {
                                self.pending_text_cmd = Some((id, TextCmd::Paste));
                            } else {
                                self.handle_obj_action(ctx, ObjAction::Paste(true));
                            }
                        }
                        ui.separator();
                        if menu_item(ui, text.is_some(), tr("Seleccionar todo"), "Ctrl+A") {
                            if let Some(id) = text {
                                self.pending_text_cmd = Some((id, TextCmd::SelectAll));
                            }
                        }
                        ui.separator();
                        let has_sel = self.selected_conn_id.is_some();
                        if menu_item(ui, has_sel, tr("Propiedades de Conexión..."), "") {
                            if let Some(cid) = self.selected_conn_id.clone() {
                                if let Some(idx) = self.connections.iter().position(|c| c.id == cid) {
                                    self.open_edit_connection_dialog(idx);
                                }
                            }
                        }
                    });
                    ui.menu_button(tr("Ver"), |ui| {
                        self.menu_was_open = true;
                        ui.set_min_width(250.0);
                        ui.menu_button(tr("Panel de navegación"), |ui| {
                            self.menu_was_open = true;
                            ui.checkbox(&mut self.show_sidebar, tr("Mostrar panel de navegación"));
                        });
                        ui.menu_button(tr("Panel de información"), |ui| {
                            self.menu_was_open = true;
                            ui.checkbox(&mut self.show_inspector, tr("Mostrar panel de información"));
                        });
                        let mut dual = self.dual_pane;
                        let dual_on = !self.active.is_empty() || dual;
                        if ui
                            .add_enabled(dual_on, egui::Checkbox::new(&mut dual, tr("Panel doble          F3")))
                            .on_hover_text(tr("Dos listas de objetos lado a lado, cada una con su base de datos"))
                            .changed()
                        {
                            self.toggle_dual_pane();
                        }
                        ui.separator();
                        let mut detail = !self.grid_compact_view;
                        if ui.checkbox(&mut detail, tr("Detalle")).changed() {
                            self.grid_compact_view = !detail;
                        }
                        let mut er = false;
                        ui.add_enabled(false, egui::Checkbox::new(&mut er, tr("Diagrama ER")))
                            .on_disabled_hover_text(tr("No disponible en esta versión"));
                        ui.separator();
                        if ui
                            .checkbox(&mut self.settings.show_hidden, tr("Mostrar elementos ocultos"))
                            .on_hover_text(tr("Muestra las bases de datos del sistema (information_schema, mysql, sys...)"))
                            .changed()
                        {
                            let _ = settings::save(&self.settings);
                        }
                        ui.menu_button(tr("Clasificar"), |ui| {
                            self.menu_was_open = true;
                            ui.set_min_width(200.0);
                            for (i, name) in OBJ_COLUMNS.iter().enumerate() {
                                let mark = if self.obj_sort.0 == i { "✔  " } else { "     " };
                                if menu_item(ui, true, &format!("{mark}{}", tr(name)), "") {
                                    self.obj_sort.0 = i;
                                }
                            }
                            ui.separator();
                            let asc = if !self.obj_sort.1 { "✔  " } else { "     " };
                            let desc = if self.obj_sort.1 { "✔  " } else { "     " };
                            if menu_item(ui, true, &tf!("{}Ascendente", asc), "") {
                                self.obj_sort.1 = false;
                            }
                            if menu_item(ui, true, &tf!("{}Descendente", desc), "") {
                                self.obj_sort.1 = true;
                            }
                        });
                        if menu_item(ui, true, tr("Elegir Columnas..."), "") {
                            self.show_columns_dialog = true;
                        }
                        ui.separator();
                        let mut dock = true;
                        ui.add_enabled(false, egui::Checkbox::new(&mut dock, tr("Acoplar lista de objetos")))
                            .on_disabled_hover_text(tr("La lista de objetos siempre está acoplada"));
                    });
                    ui.menu_button(tr("Favoritos"), |ui| {
                        if self.connections.is_empty() {
                            ui.label(tr("Sin conexiones guardadas"));
                        } else {
                            let list: Vec<(String, String)> = self
                                .connections
                                .iter()
                                .map(|c| (c.id.clone(), c.display_name().to_string()))
                                .collect();
                            for (id, name) in list {
                                if ui.button(name).clicked() {
                                    self.selected_conn_id = Some(id.clone());
                                    self.start_connect(ctx, &id);
                                    ui.close_menu();
                                }
                            }
                        }
                    });
                    ui.menu_button(tr("Herramientas"), |ui| {
                        if ui.button(tr("Actualizar objetos")).clicked() {
                            if let (Some(cid), Some(db)) =
                                (self.selected_conn_id.clone(), self.selected_db.clone())
                            {
                                self.start_load_objects(ctx, &cid, &db);
                            }
                            ui.close_menu();
                        }
                        if ui.button(tr("Archivo de volcado SQL...")).clicked() {
                            if let (Some(cid), Some(db)) =
                                (self.selected_conn_id.clone(), self.selected_db.clone())
                            {
                                self.tree_action = Some(TreeAction::DumpDb(cid, db));
                            }
                            ui.close_menu();
                        }
                        if ui.button(tr("Ejecutar Archivo SQL...")).clicked() {
                            if let Some(cid) = self.selected_conn_id.clone() {
                                self.tree_action =
                                    Some(TreeAction::RunSqlFile(cid, self.selected_db.clone()));
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button(tr("Transferencia de datos...")).clicked() {
                            let cid = self.selected_conn_id.clone().unwrap_or_default();
                            let db = self.selected_db.clone().unwrap_or_default();
                            let mut dlg = TransferDialog::new(&cid, &db, &cid, "", Vec::new(), true);
                            dlg.profiles = transfer_profile_names();
                            self.transfer_dialog = Some(dlg);
                            ui.close_menu();
                        }
                        ui.separator();
                        if menu_item(ui, true, tr("Opciones..."), "") {
                            self.options_dialog = Some(OptionsDialog {
                                snapshot: self.settings.clone(),
                                pct_edit: self.settings.scale_pct.clamp(SCALE_MIN, SCALE_MAX),
                            });
                        }
                    });
                    ui.menu_button(tr("Ventanas"), |ui| {
                        if ui.button(tr("Ir a Objetos")).clicked() {
                            self.active_tab_idx = 0;
                            ui.close_menu();
                        }
                        if ui.button(tr("Cerrar pestaña actual")).clicked() && self.active_tab_idx > 0 {
                            self.remove_tab(self.active_tab_idx);
                            ui.close_menu();
                        }
                    });
                    ui.menu_button(tr("Ayuda"), |ui| {
                        if menu_item(ui, true, tr("Atajos de teclado y ratón"), "F1") {
                            self.show_shortcuts = true;
                        }
                        ui.separator();
                        if ui.button(tr("Acerca de navicraft")).clicked() {
                            self.show_about = true;
                            ui.close_menu();
                        }
                    });
                });
            });
    }

    fn ui_toolbar(&mut self, ui: &mut egui::Ui) {
        Frame::none()
            .fill(theme::BG_TOOLBAR())
            .inner_margin(Margin::symmetric(8.0, 5.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    // Conexión button
                    if self
                        .toolbar_icon_button(ui, tr("Conexión"), false, true, |p, c| {
                            icons::draw_connection_toolbar_icon(p, c);
                        })
                        .clicked()
                    {
                        self.open_new_connection_dialog();
                    }

                    // Until a connection is open only "Conexión" (and the theme) can do anything.
                    let any_open = !self.active.is_empty();
                    let need_conn = tr("Abre una conexión para usar esta función.");

                    // Nueva Consulta button
                    let resp = self.toolbar_icon_button(ui, tr("Nueva Consulta"), false, any_open, |p, c| {
                        icons::draw_new_query_toolbar_icon(p, c);
                    });
                    let resp = if any_open { resp } else { resp.on_hover_text(need_conn) };
                    if any_open && resp.clicked() {
                        self.open_new_query_tab(None);
                    }

                    ui.add_space(2.0);
                    let sep_rect = ui.allocate_space(Vec2::new(6.0, 44.0)).1;
                    ui.painter().line_segment(
                        [
                            Pos2::new(sep_rect.center().x, sep_rect.top() + 4.0),
                            Pos2::new(sep_rect.center().x, sep_rect.bottom() - 4.0),
                        ],
                        Stroke::new(1.0, theme::BORDER_LIGHT()),
                    );

                    let sel_d = self.selected_conn_id.as_deref().map(|c| self.dialect_of(c));
                    let no_events = sel_d.is_some_and(|d| d.has_schemas());
                    for kind in ObjectKind::TOOLBAR_ITEMS {
                        let available = any_open && kind_available(kind) && !(no_events && kind == ObjectKind::Event);
                        let selected = available && self.active_kind == kind;
                        let resp = self.toolbar_icon_button(ui, kind.label(), selected, available, |p, c| {
                            icons::draw_object_toolbar_icon(p, kind, c);
                        });
                        let resp = if available {
                            resp
                        } else if !kind_available(kind) {
                            resp.on_hover_text(tr("Disponible próximamente"))
                        } else if !any_open {
                            resp.on_hover_text(need_conn)
                        } else if sel_d == Some(Dialect::Ms) {
                            resp.on_hover_text(tr("SQL Server no tiene eventos programados (usa trabajos del Agente SQL Server)."))
                        } else {
                            resp.on_hover_text(tr("PostgreSQL no tiene eventos programados"))
                        };
                        if kind == ObjectKind::User && available {
                            // Small arrow: the button opens a menu "Usuario / Rol".
                            let r = resp.rect;
                            let a = Pos2::new(r.right() - 9.0, r.top() + 17.0);
                            ui.painter().add(egui::Shape::convex_polygon(
                                vec![Pos2::new(a.x - 3.5, a.y - 2.0), Pos2::new(a.x + 3.5, a.y - 2.0), Pos2::new(a.x, a.y + 2.5)],
                                theme::TEXT_MUTED(),
                                Stroke::NONE,
                            ));
                            let pid = ui.make_persistent_id("user_kind_popup");
                            if resp.clicked() {
                                ui.memory_mut(|m| m.toggle_popup(pid));
                            }
                            let mut pick: Option<bool> = None;
                            egui::popup::popup_below_widget(
                                ui,
                                pid,
                                &resp,
                                egui::popup::PopupCloseBehavior::CloseOnClick,
                                |ui| {
                                    ui.set_min_width(140.0);
                                    if recorder::mk(ui.button(tr("Usuario")), "menu:Usuario").clicked() {
                                        pick = Some(false);
                                    }
                                    if ui.button(tr("Rol")).clicked() {
                                        pick = Some(true);
                                    }
                                },
                            );
                            if let Some(roles) = pick {
                                if self.active_kind != kind || self.show_roles != roles {
                                    self.selected_object = None;
                                    self.obj_sort = (0, false);
                                }
                                self.show_roles = roles;
                                self.active_kind = kind;
                                self.active_tab_idx = 0;
                            }
                            continue;
                        }
                        if available && resp.clicked() {
                            // PostgreSQL and SQL Server have no backups of their own here: the dump.
                            let dump = Some((self.selected_conn_id.clone(), self.selected_db.clone()))
                                .and_then(|(c, d)| Some((c?, d?)))
                                .filter(|(c, _)| kind == ObjectKind::Backup && self.dialect_of(c) != Dialect::My);
                            if let Some((cid, db)) = dump {
                                self.tree_action = Some(TreeAction::DumpDb(cid, db));
                            } else {
                                if self.active_kind != kind {
                                    self.obj_sort = (0, false);
                                }
                                self.active_kind = kind;
                                self.selected_object = None;
                                self.active_tab_idx = 0;
                            }
                        }
                    }

                    ui.add_space(2.0);
                    let sep_rect = ui.allocate_space(Vec2::new(6.0, 44.0)).1;
                    ui.painter().line_segment(
                        [
                            Pos2::new(sep_rect.center().x, sep_rect.top() + 4.0),
                            Pos2::new(sep_rect.center().x, sep_rect.bottom() - 4.0),
                        ],
                        Stroke::new(1.0, theme::BORDER_LIGHT()),
                    );
                    let dual = self.dual_pane;
                    // Stays usable while the double panel is on, so it can always be closed.
                    let dual_on = any_open || dual;
                    let resp = self.toolbar_icon_button(ui, tr("Panel doble"), dual, dual_on, |p, c| {
                        icons::draw_dual_pane_toolbar_icon(p, c);
                    });
                    let resp = resp.on_hover_text(if dual_on {
                        tr("Dos paneles lado a lado, cada uno con sus pestañas (F3)")
                    } else {
                        need_conn
                    });
                    if dual_on && resp.clicked() {
                        self.toggle_dual_pane();
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Light / dark theme, applied at once and saved.
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(34.0, 34.0), Sense::click());
                        let dark = self.settings.dark;
                        icons::draw_theme_toggle_icon(ui.painter(), rect.center(), dark, resp.hovered(), theme::BG_TOOLBAR());
                        let resp = resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(if dark { tr("Cambiar a tema claro") } else { tr("Cambiar a tema oscuro") });
                        if resp.clicked() {
                            self.settings.dark = !dark;
                            if let Some(d) = self.options_dialog.as_mut() {
                                d.snapshot.dark = self.settings.dark;
                            }
                            if let Err(e) = settings::save(&self.settings) {
                                self.set_status(e, true);
                            }
                        }
                    });
                });
            });
    }

    fn toolbar_icon_button<F>(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        selected: bool,
        enabled: bool,
        draw_icon: F,
    ) -> egui::Response
    where
        F: FnOnce(&egui::Painter, Pos2),
    {
        let width = (label.chars().count() as f32 * 6.6 + 18.0).max(54.0);
        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 48.0), sense);
        recorder::mark(|| format!("tool:{label}"), rect);

        if !enabled {
            let icon_center = Pos2::new(rect.center().x, rect.top() + 17.0);
            // Draw the icon faded so it reads as "muted".
            let mut faded = ui.painter().clone();
            faded.set_opacity(0.3);
            draw_icon(&faded, icon_center);
            ui.painter().text(
                Pos2::new(rect.center().x, rect.bottom() - 8.5),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(11.5),
                theme::rgb(168, 168, 168),
            );
            return resp;
        }

        if selected {
            ui.painter().rect_filled(rect, 3.0, theme::TOOLBAR_ACTIVE_BG());
            ui.painter().rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0, theme::TOOLBAR_ACTIVE_BORDER()),
            );
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, 3.0, theme::rgb(236, 240, 244));
        }

        let icon_center = Pos2::new(rect.center().x, rect.top() + 17.0);
        draw_icon(ui.painter(), icon_center);

        ui.painter().text(
            Pos2::new(rect.center().x, rect.bottom() - 8.5),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.5),
            theme::TEXT_PRIMARY(),
        );
        resp
    }

    fn ui_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.server_logos.is_none() {
            self.server_logos = Some(icons::ServerLogos::new(ctx));
        }
        let avail_h = ui.available_height();
        let search_h = 28.0;
        let tree_h = (avail_h - search_h - 4.0).max(80.0);
        let mut act: Option<TreeAction> = None;

        // Double panel: when the active panel changes, unfold its connection,
        // database and category, and scroll so the connection is the first
        // row of the tree.
        let dual = self.dual_pane && self.other_pane.is_some();
        let mut reveal = false;
        if dual {
            if self.tree_reveal_side != Some(self.pane_side) {
                self.tree_reveal_side = Some(self.pane_side);
                reveal = self.selected_conn_id.is_some();
            }
        } else {
            self.tree_reveal_side = None;
        }
        if reveal {
            let cid = self.selected_conn_id.clone().unwrap_or_default();
            if self.active.contains_key(&cid) {
                self.expanded_conns.insert(cid.clone());
                if let Some(db) = self.selected_db.clone() {
                    let loaded = self.active.get(&cid).is_some_and(|s| s.objects_by_db.contains_key(&db));
                    if loaded {
                        self.expanded_dbs.insert((cid.clone(), db.clone()));
                        if self.selected_object.is_some() {
                            self.expanded_cats.insert((cid, db, self.active_kind));
                        }
                    }
                }
            }
        }

        ScrollArea::vertical()
            .id_salt("sidebar_tree_scroll")
            .max_height(tree_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;

                let filter = self.sidebar_search.trim().to_ascii_lowercase();
                let conn_list = self.connections.clone();

                let can_paste = self.table_clip.is_some();
                let tree_sel: HashSet<String> = self.selected_tables().into_iter().collect();
                let show_hidden = self.settings.show_hidden;
                for (idx, cfg) in conn_list.iter().enumerate() {
                    let id = cfg.id.clone();
                    let conn_d = self.dialect_of(&id);
                    let conn_pg = conn_d == Dialect::Pg;
                    let is_connected = self.active.contains_key(&id);
                    let is_connecting = self.connecting_conns.contains(&id);
                    let is_expanded = is_connected && self.expanded_conns.contains(&id);

                    let dbs: Vec<String> = self
                        .active
                        .get(&id)
                        .map(|s| {
                            s.databases
                                .iter()
                                .filter(|d| filter.is_empty() || d.to_ascii_lowercase().contains(&filter))
                                .filter(|d| show_hidden || !is_system_db(d))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    let name_matches = filter.is_empty()
                        || cfg.display_name().to_ascii_lowercase().contains(&filter);
                    if !name_matches && dbs.is_empty() {
                        continue;
                    }

                    let selected = self.selected_conn_id.as_deref() == Some(id.as_str()) && self.tree_level == 0;
                    let label = if is_connecting {
                        tf!("{} (conectando...)", cfg.display_name())
                    } else {
                        cfg.display_name().to_string()
                    };
                    let kind = if cfg.is_sqlserver() {
                        models::ServerKind::SqlServer
                    } else if cfg.is_postgres() {
                        models::ServerKind::Postgres
                    } else {
                        cfg.server_kind
                    };
                    let logos = self.server_logos.as_ref();
                    let ro = self.read_only.contains(&id);
                    let (resp, arrow) = tree_row_ro(ui, 0, true, is_expanded, selected, &label, ro, |p, c| {
                        icons::draw_server_icon(p, c, is_connected, kind, logos);
                    });
                    if reveal && selected_conn_is(&self.selected_conn_id, &id) {
                        ui.scroll_to_rect(resp.rect, Some(Align::TOP));
                    }
                    let resp = resp.on_hover_text(format!(
                        "{} · {}:{}{}",
                        kind.label(),
                        cfg.host,
                        cfg.port,
                        if ro { format!(" · {}", tr("Solo lectura")) } else { String::new() }
                    ));
                    let shift = ui.input(|i| i.modifiers.shift);
                    if resp.double_clicked() && shift && !is_connected {
                        act = Some(TreeAction::ConnectReadOnly(id.clone()));
                    } else if arrow || resp.double_clicked() {
                        act = Some(TreeAction::ToggleConn(id.clone()));
                    } else if resp.clicked() || resp.secondary_clicked() {
                        act = Some(TreeAction::SelectConn(id.clone()));
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(260.0);
                        if is_connected {
                            if menu_item(ui, true, tr("Cerrar Conexión"), "Ctrl+Shift+T") {
                                act = Some(TreeAction::Disconnect(id.clone()));
                            }
                            if ro {
                                if menu_item(ui, true, tr("Cambiar a Lectura/Escritura"), "") {
                                    act = Some(TreeAction::SetReadOnly(id.clone(), false));
                                }
                            } else if lock_menu_item(ui, true, tr("Cambiar a Solo lectura"), "") {
                                act = Some(TreeAction::SetReadOnly(id.clone(), true));
                            }
                        } else {
                            if menu_item(ui, !is_connecting, tr("Abrir Conexión"), "") {
                                act = Some(TreeAction::Connect(id.clone()));
                            }
                            if lock_menu_item(ui, !is_connecting, tr("Abrir (Solo lectura)"), tr("Shift+doble clic")) {
                                act = Some(TreeAction::ConnectReadOnly(id.clone()));
                            }
                        }
                        ui.separator();
                        if menu_item(ui, true, tr("Editar Conexión"), "") {
                            act = Some(TreeAction::EditConn(idx));
                        }
                        if menu_item(ui, true, tr("Nueva conexión"), "") {
                            act = Some(TreeAction::NewConn);
                        }
                        if menu_item(ui, true, tr("Eliminar conexión"), "Del") {
                            act = Some(TreeAction::RemoveConn(id.clone()));
                        }
                        if menu_item(ui, true, tr("Duplicar conexión"), "") {
                            act = Some(TreeAction::DuplicateConn(idx));
                        }
                        ui.separator();
                        if menu_item_w(ui, is_connected, ro, tr("Nueva Base de datos"), "") {
                            act = Some(TreeAction::NewDb(id.clone()));
                        }
                        if menu_item(ui, is_connected, tr("Nueva Consulta"), "Ctrl+Q") {
                            act = Some(TreeAction::NewQuery(id.clone(), None));
                        }
                        ui.separator();
                        if menu_item_w(ui, is_connected, ro, tr("Ejecutar Archivo SQL..."), "") {
                            act = Some(TreeAction::RunSqlFile(id.clone(), None));
                        }
                        if menu_item(ui, is_connected, tr("Recargar (reconectar)"), "") {
                            act = Some(TreeAction::Reconnect(id.clone()));
                        }
                        ui.separator();
                        if menu_item(ui, is_connected, tr("Actualizar"), "F5") {
                            act = Some(TreeAction::RefreshDbs(id.clone()));
                        }
                    });

                    if !is_expanded {
                        continue;
                    }
                    for d in dbs {
                        let objs = self.active.get(&id).and_then(|s| s.objects_by_db.get(&d));
                        let open = objs.is_some();
                        let db_expanded = open && self.expanded_dbs.contains(&(id.clone(), d.clone()));
                        let same_db = self.selected_conn_id.as_deref() == Some(id.as_str())
                            && self.selected_db.as_deref() == Some(d.as_str());
                        let (resp, arrow) = tree_row(ui, 1, true, db_expanded, same_db && (self.tree_level == 1 || dual), &d, |p, c| {
                            draw_db_icon(p, c, open);
                        });
                        if arrow || resp.double_clicked() {
                            act = Some(TreeAction::ToggleDb(id.clone(), d.clone()));
                        } else if resp.clicked() || (resp.secondary_clicked() && !dual) {
                            // Double panel: a right click only opens the menu, so
                            // "Abrir en panel …" doesn't replace the active panel first.
                            act = Some(TreeAction::SelectDb(id.clone(), d.clone()));
                        }
                        resp.context_menu(|ui| {
                            ui.set_min_width(250.0);
                            if open {
                                if menu_item(ui, true, tr("Cerrar Base de datos"), "") {
                                    act = Some(TreeAction::CloseDb(id.clone(), d.clone()));
                                }
                            } else if menu_item(ui, true, tr("Abrir Base de datos"), "Enter") {
                                act = Some(TreeAction::OpenDb(id.clone(), d.clone()));
                            }
                            if menu_item(ui, true, tr("Abrir en panel izquierdo"), "") {
                                act = Some(TreeAction::OpenDbInPane(id.clone(), d.clone(), 0));
                            }
                            if menu_item(ui, true, tr("Abrir en panel derecho"), "") {
                                act = Some(TreeAction::OpenDbInPane(id.clone(), d.clone(), 1));
                            }
                            ui.separator();
                            if menu_item_w(ui, true, ro, tr("Editar Base de Datos"), "") {
                                act = Some(TreeAction::EditDb(id.clone(), d.clone()));
                            }
                            if menu_item_w(ui, true, ro, tr("Nueva Base de datos"), "") {
                                act = Some(TreeAction::NewDb(id.clone()));
                            }
                            if menu_item_w(ui, true, ro, tr("Eliminar Base de datos"), "Del") {
                                act = Some(TreeAction::DropDb(id.clone(), d.clone()));
                            }
                            ui.separator();
                            if menu_item_w(ui, true, ro, tr("Nueva Tabla"), "") {
                                act = Some(TreeAction::Obj(id.clone(), d.clone(), ObjAction::NewTable));
                            }
                            if menu_item_w(ui, true, ro, tr("Nueva Vista"), "") {
                                act = Some(TreeAction::Obj(id.clone(), d.clone(), ObjAction::NewObject("VIEW")));
                            }
                            if menu_item(ui, true, tr("Nueva Consulta"), "Ctrl+Q") {
                                act = Some(TreeAction::NewQuery(id.clone(), Some(d.clone())));
                            }
                            ui.separator();
                            if menu_item_w(ui, can_paste, ro, tr("Pegar solo estructura"), "") {
                                act = Some(TreeAction::Paste(id.clone(), d.clone(), false));
                            }
                            if menu_item_w(ui, can_paste, ro, tr("Pegar estructura y datos"), "") {
                                act = Some(TreeAction::Paste(id.clone(), d.clone(), true));
                            }
                            ui.separator();
                            if menu_item_w(ui, true, ro, tr("Ejecutar Archivo SQL..."), "") {
                                act = Some(TreeAction::RunSqlFile(id.clone(), Some(d.clone())));
                            }
                            if menu_item(ui, true, tr("Archivo de volcado SQL..."), "") {
                                act = Some(TreeAction::DumpDb(id.clone(), d.clone()));
                            }
                            if menu_item(ui, open, tr("Exportar vistas, funciones y triggers a SQL..."), "") {
                                act = Some(TreeAction::Obj(id.clone(), d.clone(), ObjAction::ExportObjectsSql(None, None)));
                            }
                            ui.separator();
                            if menu_item(ui, true, tr("Actualizar"), "F5") {
                                act = Some(TreeAction::RefreshDb(id.clone(), d.clone()));
                            }
                        });

                        let Some(objs) = objs else { continue };
                        if !db_expanded {
                            continue;
                        }
                        for cat in TREE_CATEGORIES {
                            if (conn_pg && matches!(cat, ObjectKind::Event | ObjectKind::Trigger))
                                || (conn_d == Dialect::Ms && cat == ObjectKind::Event)
                            {
                                continue;
                            }
                            let key = (id.clone(), d.clone(), cat);
                            let cat_expanded = self.expanded_cats.contains(&key);
                            let cat_sel = same_db && self.active_kind == cat && self.tree_level == 2;
                            let (resp, arrow) = tree_row(ui, 2, true, cat_expanded, cat_sel, cat.plural_label(), |p, c| {
                                icons::draw_category_icon(p, cat, c);
                            });
                            if arrow || resp.double_clicked() {
                                act = Some(TreeAction::ToggleCat(id.clone(), d.clone(), cat));
                            } else if resp.clicked() || resp.secondary_clicked() {
                                act = Some(TreeAction::SelectCat(id.clone(), d.clone(), cat));
                            }
                            resp.context_menu(|ui| {
                                if let Some(a) = object_menu(ui, cat, None, "", can_paste, conn_d, ro) {
                                    act = Some(TreeAction::Obj(id.clone(), d.clone(), a));
                                }
                            });
                            if !cat_expanded {
                                continue;
                            }
                            for (name, sub) in category_items(objs, cat) {
                                let item_sel = same_db
                                    && self.active_kind == cat
                                    // Double panel: the table of the active panel
                                    // stays highlighted, wherever it was chosen.
                                    && (self.tree_level == 3 || dual)
                                    && (self.selected_object.as_deref() == Some(name.as_str())
                                        || (cat == ObjectKind::Table && tree_sel.contains(&name)));
                                let (resp, _) = tree_row(ui, 3, false, false, item_sel, &name, |p, c| {
                                    if sub == "PROCEDURE" {
                                        icons::draw_procedure_icon(p, c);
                                    } else {
                                        icons::draw_category_icon(p, cat, c);
                                    }
                                });
                                if resp.double_clicked() {
                                    act = Some(TreeAction::Obj(id.clone(), d.clone(), default_action(cat, &name, sub)));
                                } else if resp.clicked() || resp.secondary_clicked() {
                                    act = Some(TreeAction::SelectItem(
                                        id.clone(),
                                        d.clone(),
                                        cat,
                                        name.clone(),
                                        resp.secondary_clicked(),
                                    ));
                                }
                                resp.context_menu(|ui| {
                                    if let Some(a) = object_menu(ui, cat, Some(&name), sub, can_paste, conn_d, ro) {
                                        act = Some(TreeAction::Obj(id.clone(), d.clone(), a));
                                    }
                                });
                            }
                        }
                    }
                }

                // Empty space under the tree: right-click for a new connection.
                let rest_h = ui.available_height().max(40.0);
                let (_, rest_resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), rest_h), Sense::click());
                rest_resp.context_menu(|ui| {
                    if menu_item(ui, true, tr("Nueva conexión"), "") {
                        act = Some(TreeAction::NewConn);
                    }
                });
            });
        if let Some(a) = act {
            self.tree_action = Some(a);
        }

        // Bottom sidebar search box matching picture-1.png
        Frame::none()
            .fill(theme::BG_HEADER())
            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
            .inner_margin(Margin::symmetric(6.0, 3.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (s_rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                    let sc = Pos2::new(s_rect.center().x - 1.0, s_rect.center().y - 1.0);
                    ui.painter().circle_stroke(sc, 3.8, Stroke::new(1.2, theme::TEXT_MUTED()));
                    ui.painter().line_segment(
                        [Pos2::new(sc.x + 2.7, sc.y + 2.7), Pos2::new(sc.x + 5.5, sc.y + 5.5)],
                        Stroke::new(1.3, theme::TEXT_MUTED()),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.sidebar_search)
                            .desired_width(ui.available_width() - 22.0)
                            .hint_text(theme::hint(tr("Búsqueda"))),
                    );
                });
            });
    }

    fn ui_central_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.ui_workspace(ui, ctx);
    }

    /// Tab bar of the panel in use (in double panel mode, only its tabs).
    fn ui_tab_bar(&mut self, ui: &mut egui::Ui) {
        let mut close_tab_idx: Option<usize> = None;
        let mut close_others: Option<usize> = None;
        Frame::none()
            .fill(theme::BG_HEADER())
            .inner_margin(Margin::symmetric(4.0, 0.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for idx in 0..self.tabs.len() {
                        if !self.tab_on_this_side(idx) {
                            continue;
                        }
                        let active = idx == self.active_tab_idx;
                        let title = self.tabs[idx].label();
                        let hover = self.tab_hover_text(idx);
                        let bg = if active {
                            theme::BG_PANEL()
                        } else {
                            theme::rgb(236, 236, 236)
                        };
                        Frame::none()
                            .fill(bg)
                            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
                            .rounding(Rounding {
                                nw: 3.0,
                                ne: 3.0,
                                sw: 0.0,
                                se: 0.0,
                            })
                            .inner_margin(Margin::symmetric(10.0, 4.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let text_resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(title).size(12.0).color(theme::TEXT_PRIMARY()),
                                        )
                                        .selectable(false)
                                        .sense(Sense::click()),
                                    );
                                    // A tab is a button, not text: normal arrow pointer.
                                    let text_resp = text_resp.on_hover_cursor(egui::CursorIcon::Default);
                                    recorder::mark(|| format!("tab:{}", self.tabs[idx].label()), text_resp.rect);
                                    let text_resp = match &hover {
                                        Some(h) => text_resp.on_hover_text(h.as_str()),
                                        None => text_resp,
                                    };
                                    if text_resp.clicked() {
                                        self.active_tab_idx = idx;
                                    }
                                    if text_resp.middle_clicked() && idx > 0 {
                                        close_tab_idx = Some(idx);
                                    }
                                    text_resp.context_menu(|ui| {
                                        ui.set_min_width(200.0);
                                        if menu_item(ui, idx > 0, tr("Cerrar"), "Ctrl+W") {
                                            close_tab_idx = Some(idx);
                                        }
                                        if menu_item(ui, true, tr("Cerrar otras pestañas"), "") {
                                            close_others = Some(idx);
                                        }
                                        if menu_item(ui, true, tr("Cerrar todas las pestañas"), "") {
                                            close_others = Some(0);
                                        }
                                    });
                                    if idx > 0
                                        && ui
                                            .small_button(RichText::new("×").size(11.5))
                                            .clicked()
                                    {
                                        close_tab_idx = Some(idx);
                                    }
                                });
                            });
                    }
                });
            });

        if let Some(keep) = close_others {
            let keep_id = self.tabs[keep].key_id();
            // In double panel mode the other panel keeps its tabs.
            let others: HashSet<usize> = (0..self.tabs.len())
                .filter(|&i| !self.tab_on_this_side(i))
                .map(|i| self.tabs[i].key_id())
                .collect();
            self.tabs.retain(|t| {
                matches!(t, WorkspaceTab::Objects) || t.key_id() == keep_id || others.contains(&t.key_id())
            });
            self.active_tab_idx = self.tabs.iter().position(|t| t.key_id() == keep_id).unwrap_or(0);
        }
        if let Some(idx) = close_tab_idx {
            self.remove_tab(idx);
        }
    }

    /// The tab in use of the panel being drawn.
    fn ui_tab_body(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        Frame::none()
            .fill(theme::BG_PANEL())
            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
            .show(ui, |ui| {
                let idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
                match idx {
                    0 => {
                        if self.dual_pane && self.other_pane.is_some() {
                            self.ui_pane_title(ui, self.pane_keys);
                        }
                        self.ui_objects_tab(ui, ctx);
                    }
                    _ => {
                        let tab_id = self.tabs[idx].key_id();
                        if let Some(c) = self.tab_conn(tab_id).filter(|c| self.is_ro(c)) {
                            self.ui_ro_banner(ui, &c);
                        }
                        if matches!(self.tabs[idx], WorkspaceTab::TableData { .. }) {
                            self.ui_table_data_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::TableDesign { .. }) {
                            self.ui_table_design_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::SqlQuery { .. }) {
                            self.ui_sql_query_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::ObjectEditor { .. }) {
                            self.ui_object_editor_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::Account { .. }) {
                            self.ui_account_tab(ui, ctx, tab_id);
                        }
                    }
                }
            });
    }

    fn ui_objects_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ro_conn = if self.active_kind == ObjectKind::User {
            self.accounts_conn()
        } else {
            self.selected_conn_id.clone()
        }
        .filter(|c| self.active.contains_key(c) && self.is_ro(c));
        if let Some(c) = &ro_conn {
            self.ui_ro_banner(ui, c);
        }
        let ro = ro_conn.is_some();
        let has_db = self.current_db_objects().is_some();
        let kind = self.active_kind;
        let sel = self.selected_object.clone();
        let has_sel = has_db && sel.is_some();
        let sel_sub: &'static str = if kind == ObjectKind::Function {
            sel.as_ref()
                .and_then(|n| {
                    self.current_db_objects()
                        .and_then(|o| o.routines.iter().find(|r| &r.name == n))
                        .map(|r| routine_kind(&r.routine_type))
                })
                .unwrap_or("FUNCTION")
        } else {
            ""
        };
        let mut action: Option<ObjAction> = None;
        let s = || sel.clone().unwrap_or_default();

        // Action bar (picture-1 style), specific to each kind of object
        Frame::none()
            .fill(theme::BG_PANEL())
            .inner_margin(Margin::symmetric(8.0, 5.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    match kind {
                        ObjectKind::Table => {
                            if action_button(ui, has_sel, 0, tr("Abrir Tabla")).clicked() {
                                action = Some(ObjAction::Open(s()));
                            }
                            if action_button(ui, has_sel, 1, tr("Diseñar Tabla")).clicked() {
                                action = Some(ObjAction::Design(s()));
                            }
                            if action_button_w(ui, has_db, ro, 2, tr("Nueva Tabla")).clicked() {
                                action = Some(ObjAction::NewTable);
                            }
                            if action_button_w(ui, has_sel, ro, 3, tr("Eliminar Tabla")).clicked() {
                                action = Some(ObjAction::Drop(s()));
                            }
                            if action_button_w(ui, has_db, ro, 4, tr("Asistente de Importación")).clicked() {
                                action = Some(ObjAction::Import);
                            }
                            if action_button(ui, has_sel, 5, tr("Asistente de Exportación")).clicked() {
                                action = Some(ObjAction::Export(s()));
                            }
                        }
                        ObjectKind::View => {
                            if action_button(ui, has_sel, 0, tr("Abrir Vista")).clicked() {
                                action = Some(ObjAction::Open(s()));
                            }
                            if action_button(ui, has_sel, 1, tr("Diseñar Vista")).clicked() {
                                action = Some(ObjAction::EditObject("VIEW", s()));
                            }
                            if action_button_w(ui, has_db, ro, 2, tr("Nueva Vista")).clicked() {
                                action = Some(ObjAction::NewObject("VIEW"));
                            }
                            if action_button_w(ui, has_sel, ro, 3, tr("Eliminar Vista")).clicked() {
                                action = Some(ObjAction::DropObject("VIEW", s()));
                            }
                            if action_button(ui, has_sel, 5, tr("Asistente de Exportación")).clicked() {
                                action = Some(ObjAction::Export(s()));
                            }
                            if action_button(ui, has_db, 5, tr("Exportar a SQL")).clicked() {
                                action = Some(ObjAction::ExportObjectsSql(Some(ObjectKind::View), sel.clone()));
                            }
                        }
                        ObjectKind::Function => {
                            if action_button(ui, has_sel, 1, tr("Diseñar Función")).clicked() {
                                action = Some(ObjAction::EditObject(sel_sub, s()));
                            }
                            if action_button_w(ui, has_db, ro, 2, tr("Nueva Función")).clicked() {
                                action = Some(ObjAction::NewObject("FUNCTION"));
                            }
                            if action_button_w(ui, has_db, ro, 2, tr("Nuevo Procedimiento")).clicked() {
                                action = Some(ObjAction::NewObject("PROCEDURE"));
                            }
                            if action_button_w(ui, has_sel, ro, 3, tr("Eliminar Función")).clicked() {
                                action = Some(ObjAction::DropObject(sel_sub, s()));
                            }
                            if action_button(ui, has_sel, 14, tr("Ejecutar Función")).clicked() {
                                action = Some(ObjAction::RunRoutine(sel_sub, s()));
                            }
                            if action_button(ui, has_db, 5, tr("Exportar a SQL")).clicked() {
                                action = Some(ObjAction::ExportObjectsSql(Some(ObjectKind::Function), sel.clone()));
                            }
                        }
                        ObjectKind::Event => {
                            if action_button(ui, has_sel, 1, tr("Diseñar Evento")).clicked() {
                                action = Some(ObjAction::EditObject("EVENT", s()));
                            }
                            if action_button_w(ui, has_db, ro, 2, tr("Nuevo Evento")).clicked() {
                                action = Some(ObjAction::NewObject("EVENT"));
                            }
                            if action_button_w(ui, has_sel, ro, 3, tr("Eliminar Evento")).clicked() {
                                action = Some(ObjAction::DropObject("EVENT", s()));
                            }
                        }
                        ObjectKind::Trigger => {
                            if action_button(ui, has_sel, 1, tr("Ver / Editar Trigger")).clicked() {
                                action = Some(ObjAction::EditObject("TRIGGER", s()));
                            }
                            if action_button_w(ui, has_db, ro, 2, tr("Nuevo Trigger")).clicked() {
                                action = Some(ObjAction::NewObject("TRIGGER"));
                            }
                            if action_button_w(ui, has_sel, ro, 3, tr("Eliminar Trigger")).clicked() {
                                action = Some(ObjAction::DropObject("TRIGGER", s()));
                            }
                            if action_button(ui, has_sel, 0, tr("Diseñar Tabla")).clicked() {
                                action = Some(ObjAction::DesignTriggerTable(s()));
                            }
                            if action_button(ui, has_db, 5, tr("Exportar a SQL")).clicked() {
                                action = Some(ObjAction::ExportObjectsSql(Some(ObjectKind::Trigger), sel.clone()));
                            }
                        }
                        ObjectKind::Query => {
                            if action_button(ui, has_sel, 0, tr("Abrir Consulta")).clicked() {
                                action = Some(ObjAction::OpenQuery(s()));
                            }
                            if action_button(ui, true, 2, tr("Nueva Consulta")).clicked() {
                                action = Some(ObjAction::NewQuery);
                            }
                            if action_button(ui, has_sel, 1, tr("Renombrar Consulta")).clicked() {
                                action = Some(ObjAction::RenameQuery(s()));
                            }
                            if action_button(ui, has_sel, 3, tr("Eliminar Consulta")).clicked() {
                                action = Some(ObjAction::DropQuery(s()));
                            }
                            if action_button(ui, has_sel, 5, tr("Exportar a SQL")).clicked() {
                                action = Some(ObjAction::ExportQuerySql(s()));
                            }
                        }
                        ObjectKind::Backup => {
                            let my = has_db && self.selected_conn_id.as_deref().is_some_and(|c| self.dialect_of(c) == Dialect::My);
                            if action_button_w(ui, my && has_sel, ro, 0, tr("Restaurar Copia de seguridad")).clicked() {
                                action = Some(ObjAction::RestoreBackup(s()));
                            }
                            if action_button(ui, my, 2, tr("Nueva Copia de seguridad")).clicked() {
                                action = Some(ObjAction::NewBackup);
                            }
                            if action_button(ui, my && has_sel, 3, tr("Eliminar Copia de seguridad")).clicked() {
                                action = Some(ObjAction::DropBackup(s()));
                            }
                            if action_button(ui, my && has_sel, 5, tr("Extraer SQL")).clicked() {
                                action = Some(ObjAction::ExtractBackup(s()));
                            }
                        }
                        ObjectKind::User => {
                            let ok = self.accounts_conn().is_some();
                            let roles_ok = self
                                .accounts_conn()
                                .and_then(|c| self.accounts.get(&c))
                                .is_some_and(|l| l.roles_supported);
                            let sel_acc = sel.clone().filter(|_| ok);
                            let has = sel_acc.is_some();
                            if !self.show_roles {
                                if action_button(ui, has, 1, tr("Editar Usuario")).clicked() {
                                    action = Some(ObjAction::EditAccount(s()));
                                }
                                if action_button_w(ui, ok, ro, 2, tr("Nuevo Usuario")).clicked() {
                                    action = Some(ObjAction::NewAccount(false));
                                }
                                if action_button_w(ui, has, ro, 3, tr("Eliminar Usuario")).clicked() {
                                    action = Some(ObjAction::DropAccount(s()));
                                }
                            } else {
                                if action_button(ui, has, 1, tr("Editar Rol")).clicked() {
                                    action = Some(ObjAction::EditAccount(s()));
                                }
                                if action_button_w(ui, ok && roles_ok, ro, 2, tr("Nuevo Rol")).clicked() {
                                    action = Some(ObjAction::NewAccount(true));
                                }
                                if action_button_w(ui, has, ro, 3, tr("Eliminar Rol")).clicked() {
                                    action = Some(ObjAction::DropAccount(s()));
                                }
                            }
                            if action_button(ui, has, 10, tr("Gestión de privilegios")).clicked() {
                                action = Some(ObjAction::AccountPrivs(s()));
                            }
                            ui.separator();
                            let mut roles = self.show_roles;
                            if ui.selectable_label(!roles, tr("Usuarios")).clicked() {
                                roles = false;
                            }
                            if ui.add_enabled(roles_ok || !ok, egui::SelectableLabel::new(roles, tr("Roles"))).clicked() {
                                roles = true;
                            }
                            if roles != self.show_roles {
                                self.show_roles = roles;
                                self.selected_object = None;
                            }
                        }
                        _ => {}
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (search_rect, search_resp) =
                            ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::click());
                        if search_resp.hovered() || self.show_object_search {
                            ui.painter().rect_filled(search_rect, 2.0, theme::SELECTION_BG());
                        }
                        let sc = Pos2::new(search_rect.center().x - 1.5, search_rect.center().y - 1.5);
                        ui.painter()
                            .circle_stroke(sc, 4.5, Stroke::new(1.5, theme::ACCENT_BLUE()));
                        ui.painter().line_segment(
                            [Pos2::new(sc.x + 3.2, sc.y + 3.2), Pos2::new(sc.x + 6.5, sc.y + 6.5)],
                            Stroke::new(1.6, theme::ACCENT_BLUE()),
                        );
                        if search_resp.clicked() {
                            self.show_object_search = !self.show_object_search;
                        }
                        if self.show_object_search {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.object_search)
                                    .id(egui::Id::new(("object_search_box", self.pane_side)))
                                    .desired_width(150.0)
                                    .hint_text(theme::hint(tr("Filtrar objetos... (Ctrl+F)"))),
                            );
                            if std::mem::take(&mut self.focus_object_search) {
                                resp.request_focus();
                                // Select what was typed before, so typing replaces it.
                                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
                                    let n = self.object_search.chars().count();
                                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                        egui::text::CCursor::new(0),
                                        egui::text::CCursor::new(n),
                                    )));
                                    st.store(ui.ctx(), resp.id);
                                }
                            }
                        }
                    });
                });
            });

        ui.separator();

        if kind == ObjectKind::User && self.accounts_conn().is_none() {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                let msg = if self.pg_selected() {
                    tr("La gestión de usuarios y roles está disponible para MySQL y MariaDB.")
                } else {
                    tr("Abre una conexión (doble clic en el árbol) para ver sus usuarios y roles.")
                };
                ui.label(RichText::new(msg).color(theme::TEXT_MUTED()));
            });
        }
        if !has_db && kind != ObjectKind::User {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    RichText::new(tr("Abre una base de datos (doble clic en el árbol) para ver sus objetos."))
                        .color(theme::TEXT_MUTED()),
                );
            });
        }

        match kind {
            ObjectKind::Table => {
                if let Some(a) = self.ui_table_objects_grid(ui) {
                    action = Some(a);
                }
            }
            ObjectKind::User => {
                if let Some(a) = self.ui_users_grid(ui, ctx) {
                    action = Some(a);
                }
            }
            _ => {
                if let Some(a) = self.ui_generic_objects(ui, kind) {
                    action = Some(a);
                }
            }
        }

        if let Some(a) = action {
            self.handle_obj_action(ctx, a);
        }
    }

    /// List of views, functions/procedures, events or saved queries.
    fn ui_generic_objects(&mut self, ui: &mut egui::Ui, kind: ObjectKind) -> Option<ObjAction> {
        let mut action: Option<ObjAction> = None;
        let filter = self.object_search.trim().to_ascii_lowercase();
        let (headers, rows): (Vec<&str>, Vec<(String, &'static str, Vec<String>)>) = {
            let Some(o) = self.current_db_objects() else {
                return None;
            };
            match kind {
                ObjectKind::View => (
                    vec![tr("Nombre"), tr("Comentario")],
                    o.views
                        .iter()
                        .map(|v| (v.name.clone(), "", vec![v.name.clone(), v.comment.clone()]))
                        .collect(),
                ),
                ObjectKind::Function => (
                    vec![tr("Nombre"), tr("Tipo"), tr("Retorno"), tr("Definidor"), tr("Modificado"), tr("Comentario")],
                    o.routines
                        .iter()
                        .map(|r| {
                            let k = routine_kind(&r.routine_type);
                            (
                                r.name.clone(),
                                k,
                                vec![
                                    r.name.clone(),
                                    object_kind_label(k).to_string(),
                                    r.data_type.clone(),
                                    r.definer.clone(),
                                    r.last_altered.clone(),
                                    r.comment.clone(),
                                ],
                            )
                        })
                        .collect(),
                ),
                ObjectKind::Event => (
                    vec![tr("Nombre"), tr("Estado"), tr("Tipo"), tr("Ejecución"), tr("Comentario")],
                    o.events
                        .iter()
                        .map(|e| {
                            (
                                e.name.clone(),
                                "",
                                vec![
                                    e.name.clone(),
                                    e.status.clone(),
                                    e.event_type.clone(),
                                    e.execute_at.clone(),
                                    e.comment.clone(),
                                ],
                            )
                        })
                        .collect(),
                ),
                ObjectKind::Trigger => (
                    vec![tr("Nombre"), tr("Tabla"), tr("Momento"), tr("Evento"), tr("Orden"), tr("Definidor"), tr("Creado")],
                    o.triggers
                        .iter()
                        .map(|t| {
                            (
                                t.name.clone(),
                                "",
                                vec![
                                    t.name.clone(),
                                    t.table.clone(),
                                    t.timing.clone(),
                                    t.event.clone(),
                                    t.order.to_string(),
                                    t.definer.clone(),
                                    t.created.clone(),
                                ],
                            )
                        })
                        .collect(),
                ),
                ObjectKind::Query => (
                    vec![tr("Nombre"), tr("Fecha Modificada (UTC)"), tr("Tamaño")],
                    o.queries
                        .iter()
                        .map(|q| {
                            (
                                q.name.clone(),
                                "",
                                vec![q.name.clone(), q.modified.clone(), tf!("{} bytes", q.size)],
                            )
                        })
                        .collect(),
                ),
                ObjectKind::Backup => (
                    vec![tr("Nombre"), tr("Fecha Modificada"), tr("Tamaño del Archivo"), tr("Comentario")],
                    o.backups
                        .iter()
                        .map(|b| {
                            (
                                b.name.clone(),
                                "",
                                vec![b.name.clone(), b.modified.clone(), crate::backup::size_text(b.size), b.comment.clone()],
                            )
                        })
                        .collect(),
                ),
                _ => return None,
            }
        };
        let mut rows: Vec<_> = rows
            .into_iter()
            .filter(|(n, _, _)| filter.is_empty() || n.to_ascii_lowercase().contains(&filter))
            .collect();
        let (sort_col, sort_desc) = self.obj_sort;
        let sort_col = if sort_col < headers.len() { sort_col } else { 0 };
        // "46 KB" and "1.2 MB" do not sort as text.
        let sizes: HashMap<&str, u64> = match (kind, sort_col) {
            (ObjectKind::Backup, 2) => {
                self.current_db_objects().map(|o| o.backups.iter().map(|b| (b.name.as_str(), b.size)).collect()).unwrap_or_default()
            }
            _ => HashMap::new(),
        };
        rows.sort_by(|a, b| {
            let o = match (sizes.get(a.0.as_str()), sizes.get(b.0.as_str())) {
                (Some(x), Some(y)) => x.cmp(y),
                _ => compare_cells(&a.2[sort_col], &b.2[sort_col]),
            };
            if sort_desc {
                o.reverse()
            } else {
                o
            }
        });
        let cells: Vec<Vec<String>> = rows.iter().map(|r| r.2.clone()).collect();
        let auto = fitted_widths(ui, &headers, &cells, 24.0);
        let cols_id = egui::Id::new(("generic_objects_cols", kind as u8, self.pane_side));
        let mut widths = columns::widths(ui, cols_id, &auto);
        let total_w: f32 = widths.iter().sum();
        let can_paste = self.table_clip.is_some();
        let ro = self.selected_conn_id.as_deref().is_some_and(|c| self.is_ro(c));
        let pg = self
            .selected_conn_id
            .as_deref()
            .map(|c| self.dialect_of(c))
            .unwrap_or(Dialect::My);
        let mut new_sort = self.obj_sort;

        let hdr_slot = header_slot(ui);
        let scroll = ScrollArea::both()
            .id_salt(("generic_objects", kind as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let row_h = if self.grid_compact_view { 19.0 } else { 22.0 };
                for (name, sub, cells) in &rows {
                    let selected = self.selected_object.as_deref() == Some(name.as_str());
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(total_w.max(ui.available_width()), row_h),
                        Sense::click(),
                    );
                    recorder::mark(|| format!("obj:{name}"), rect);
                    if selected {
                        ui.painter().rect_filled(rect, 0.0, theme::SELECTION_BG());
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 0.0, theme::rgb(245, 249, 253));
                    }
                    let ic = Pos2::new(rect.left() + 12.0, rect.center().y);
                    if *sub == "PROCEDURE" {
                        icons::draw_procedure_icon(ui.painter(), ic);
                    } else {
                        icons::draw_category_icon(ui.painter(), kind, ic);
                    }
                    let mut cx = rect.left();
                    for (i, w) in widths.iter().enumerate() {
                        let pad = if i == 0 { 24.0 } else { 6.0 };
                        let cell = Rect::from_min_size(Pos2::new(cx, rect.top()), Vec2::new(*w, row_h));
                        ui.painter().with_clip_rect(cell.shrink(1.0)).text(
                            Pos2::new(cx + pad, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            cells[i].as_str(),
                            egui::FontId::proportional(12.0),
                            theme::TEXT_PRIMARY(),
                        );
                        cx += w;
                    }
                    if resp.clicked() || resp.secondary_clicked() {
                        self.selected_object = Some(name.clone());
                    }
                    if resp.double_clicked() {
                        action = Some(default_action(kind, name, sub));
                    }
                    resp.context_menu(|ui| {
                        if let Some(a) = object_menu(ui, kind, Some(name), sub, can_paste, pg, ro) {
                            action = Some(a);
                        }
                    });
                }

                let rest_h = ui.available_height().max(60.0);
                let (_, rest_resp) = ui.allocate_exact_size(
                    Vec2::new(total_w.max(ui.available_width()), rest_h),
                    Sense::click(),
                );
                if rest_resp.clicked() {
                    self.selected_object = None;
                }
                rest_resp.context_menu(|ui| {
                    if let Some(a) = object_menu(ui, kind, None, "", can_paste, pg, ro) {
                        action = Some(a);
                    }
                });
            });
        sticky_header(ui, hdr_slot, scroll.state.offset.x, total_w, cols_id, &mut widths, &headers, (sort_col, sort_desc), &mut new_sort);
        self.obj_sort = new_sort;
        action
    }

    fn ui_table_objects_grid(&mut self, ui: &mut egui::Ui) -> Option<ObjAction> {
        let mut action: Option<ObjAction> = None;
        let has_db = self.selected_db.is_some();
        let is_view = self.active_kind == ObjectKind::View;
        let filter = self.object_search.trim().to_ascii_lowercase();
        let mut items: Vec<TableSummary> = self
            .current_db_objects()
            .map(|o| {
                if is_view {
                    o.views.clone()
                } else {
                    o.tables.clone()
                }
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|t| filter.is_empty() || t.name.to_ascii_lowercase().contains(&filter))
            .collect();

        let (sort_col, sort_desc) = self.obj_sort;
        let sort_col = sort_col.min(6);
        items.sort_by(|a, b| {
            let o = match sort_col {
                1 => a.auto_increment.cmp(&b.auto_increment),
                2 => a.update_time.cmp(&b.update_time),
                3 => a.data_length_bytes.cmp(&b.data_length_bytes),
                4 => a.engine.to_lowercase().cmp(&b.engine.to_lowercase()),
                5 => a.rows.cmp(&b.rows),
                6 => a.comment.to_lowercase().cmp(&b.comment.to_lowercase()),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            if sort_desc {
                o.reverse()
            } else {
                o
            }
        });
        let can_paste = self.table_clip.is_some();
        let ro = self.selected_conn_id.as_deref().is_some_and(|c| self.is_ro(c));
        let pg = self
            .selected_conn_id
            .as_deref()
            .map(|c| self.dialect_of(c))
            .unwrap_or(Dialect::My);
        let mut new_sort = self.obj_sort;

        let all_headers = [
            tr("Nombre"),
            tr("Valor de Auto Increm"),
            tr("Fecha Modificada"),
            tr("Longitud de Datos"),
            tr("Tipo de Tabla"),
            tr("Filas"),
            tr("Comentario"),
        ];
        let vis: Vec<usize> = (0..7).filter(|&i| i == 0 || self.settings.visible_cols[i]).collect();
        let headers: Vec<&str> = vis.iter().map(|&i| all_headers[i]).collect();
        let cell_rows: Vec<Vec<String>> = items
            .iter()
            .map(|t| {
                let all = [
                    t.name.clone(),
                    t.auto_increment.map(|v| v.to_string()).unwrap_or_default(),
                    t.update_time.clone(),
                    t.formatted_data_length(),
                    t.engine.clone(),
                    t.rows.to_string(),
                    t.comment.clone(),
                ];
                vis.iter().map(|&i| all[i].clone()).collect()
            })
            .collect();
        let auto = fitted_widths(ui, &headers, &cell_rows, 24.0);
        let cols_id = egui::Id::new(("objects_table_cols", vis.clone(), self.pane_side));
        let mut col_widths = columns::widths(ui, cols_id, &auto);
        let disp_sort = vis.iter().position(|&i| i == sort_col).unwrap_or(usize::MAX);
        let mut disp_new_sort = (disp_sort, sort_desc);
        let order: Vec<String> = items.iter().map(|t| t.name.clone()).collect();
        let (scroll_to, open) = self.table_list_keys(ui, &order);
        if let Some(t) = open {
            action = Some(ObjAction::Open(t));
        }
        let list_rect = ui.available_rect_before_wrap();
        let total_w: f32 = col_widths.iter().sum();
        // Double panel: database of the other side, target of "Al otro panel".
        let other_db: Option<String> = if self.dual_pane && !is_view {
            self.other_pane.as_ref().and_then(|p| p.db.clone())
        } else {
            None
        };
        let other_ro = self
            .other_pane
            .as_ref()
            .and_then(|p| p.conn_id.as_deref())
            .is_some_and(|c| self.is_ro(c));
        // The titles stay above the rows while they scroll (sorting and
        // resizing columns work wherever the list is).
        let hdr_slot = header_slot(ui);

        let scroll = ScrollArea::both()
            .id_salt("objects_table_grid")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let row_h = if self.grid_compact_view { 19.0 } else { 22.0 };
                let sel_set: HashSet<String> = self.selected_tables().into_iter().collect();
                for item in &items {
                    let selected = sel_set.contains(&item.name);
                    let focused = self.selected_object.as_deref() == Some(&item.name);
                    let (row_rect, row_resp) = ui.allocate_exact_size(
                        Vec2::new(total_w.max(ui.available_width()), row_h),
                        Sense::click(),
                    );
                    if scroll_to.as_deref() == Some(item.name.as_str()) {
                        ui.scroll_to_rect(row_rect, None);
                    }
                    recorder::mark(|| format!("obj:{}", item.name), row_rect);
                    if let Some(d) = self.demo.as_mut() {
                        if item.name == demo::DEMO_CONTEXT_ROW {
                            d.target_pos = Some(Pos2::new(row_rect.left() + 70.0, row_rect.center().y));
                        }
                    }
                    if selected {
                        ui.painter().rect_filled(row_rect, 0.0, theme::SELECTION_BG());
                    }
                    if focused {
                        ui.painter().rect_stroke(
                            Rect::from_min_size(row_rect.min, Vec2::new(col_widths[0], row_h)),
                            0.0,
                            Stroke::new(1.0, theme::SELECTION_BORDER()),
                        );
                    } else if !selected && row_resp.hovered() {
                        ui.painter()
                            .rect_filled(row_rect, 0.0, theme::rgb(245, 249, 253));
                    }

                    let mut cx = row_rect.left();
                    icons::draw_mini_table_icon(
                        ui.painter(),
                        Pos2::new(cx + 12.0, row_rect.center().y),
                    );
                    let ai = item
                        .auto_increment
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    let data_len = item.formatted_data_length();
                    let rows_str = item.rows.to_string();
                    let vals = [
                        item.name.as_str(),
                        ai.as_str(),
                        item.update_time.as_str(),
                        data_len.as_str(),
                        item.engine.as_str(),
                        rows_str.as_str(),
                        item.comment.as_str(),
                    ];

                    for (i, w) in col_widths.iter().enumerate() {
                        let pad = if i == 0 { 24.0 } else { 6.0 };
                        let cell = Rect::from_min_size(Pos2::new(cx, row_rect.top()), Vec2::new(*w, row_h));
                        ui.painter().with_clip_rect(cell.shrink(1.0).intersect(ui.clip_rect())).text(
                            Pos2::new(cx + pad, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            vals[vis[i]],
                            egui::FontId::proportional(12.0),
                            theme::TEXT_PRIMARY(),
                        );
                        cx += w;
                    }

                    if row_resp.clicked() || row_resp.secondary_clicked() {
                        let mods = ui.input(|i| i.modifiers);
                        self.click_table(&item.name, &order, mods, row_resp.secondary_clicked());
                    }
                    if row_resp.double_clicked() {
                        action = Some(ObjAction::Open(item.name.clone()));
                    }
                    let t = item.name.clone();
                    row_resp.context_menu(|ui| {
                        if let Some(a) = object_menu(ui, ObjectKind::Table, Some(&t), "", can_paste, pg, ro) {
                            action = Some(a);
                        }
                        if let Some(other) = &other_db {
                            ui.separator();
                            ui.label(RichText::new(tf!("Al otro panel ({})", other)).size(11.0).color(theme::TEXT_MUTED()));
                            if menu_item_w(ui, true, other_ro, tr("Copiar estructura y datos"), "") {
                                action = Some(ObjAction::CopyToOtherPane(t.clone(), true));
                            }
                            if menu_item_w(ui, true, other_ro, tr("Copiar solo estructura"), "") {
                                action = Some(ObjAction::CopyToOtherPane(t.clone(), false));
                            }
                        }
                    });
                }

                // Empty area below the list
                let rest_h = ui.available_height().max(60.0);
                let (_, rest_resp) = ui.allocate_exact_size(
                    Vec2::new(total_w.max(ui.available_width()), rest_h),
                    Sense::click(),
                );
                if rest_resp.clicked() {
                    self.selected_object = None;
                }
                rest_resp.context_menu(|ui| {
                    if has_db {
                        if let Some(a) = object_menu(ui, ObjectKind::Table, None, "", can_paste, pg, ro) {
                            action = Some(a);
                        }
                    }
                });
            });
        sticky_header(
            ui,
            hdr_slot,
            scroll.state.offset.x,
            total_w,
            cols_id,
            &mut col_widths,
            &headers,
            (disp_sort, sort_desc),
            &mut disp_new_sort,
        );
        if disp_new_sort != (disp_sort, sort_desc) {
            if let Some(&orig) = vis.get(disp_new_sort.0) {
                new_sort = (orig, disp_new_sort.1);
            }
        }
        self.obj_sort = new_sort;
        self.draw_type_ahead(ui, list_rect);
        action
    }

    /// Keyboard over the table list when nothing else has it: arrows / Home /
    /// End / page keys move the selection (Shift extends it), Enter opens the
    /// table, and typing jumps to the first table whose name starts with (or
    /// else contains) the letters typed so far, without filtering the list.
    /// Escape, a mouse click or a pause of a few seconds forget the letters;
    /// the selection stays where it is. Returns (table to scroll to, table to open).
    fn table_list_keys(&mut self, ui: &egui::Ui, order: &[String]) -> (Option<String>, Option<String>) {
        const FORGET_AFTER: f64 = 5.0;
        if !self.pane_keys {
            return (None, None);
        }
        let now = ui.input(|i| i.time);
        if !self.type_ahead.is_empty()
            && (now - self.type_ahead_at > FORGET_AFTER || ui.input(|i| i.pointer.any_pressed()))
        {
            self.type_ahead.clear();
        }
        if order.is_empty() || self.modal_open() || ui.ctx().wants_keyboard_input() {
            return (None, None);
        }
        struct Keys {
            typed: String,
            back: bool,
            esc: bool,
            step: Option<isize>,
            home: bool,
            end: bool,
            enter: bool,
            shift: bool,
        }
        let k = ui.input(|i| {
            let plain = !i.modifiers.command && !i.modifiers.alt;
            let typed = if plain {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect()
            } else {
                String::new()
            };
            let page = 15;
            let step = if i.key_pressed(Key::ArrowUp) {
                Some(-1)
            } else if i.key_pressed(Key::ArrowDown) {
                Some(1)
            } else if i.key_pressed(Key::PageUp) {
                Some(-page)
            } else if i.key_pressed(Key::PageDown) {
                Some(page)
            } else {
                None
            };
            Keys {
                typed,
                back: i.key_pressed(Key::Backspace),
                esc: i.key_pressed(Key::Escape),
                step: step.filter(|_| plain),
                home: plain && i.key_pressed(Key::Home),
                end: plain && i.key_pressed(Key::End),
                enter: plain && i.key_pressed(Key::Enter),
                shift: i.modifiers.shift,
            }
        });
        if k.esc {
            self.type_ahead.clear();
        }

        // Type-ahead: jump, don't filter.
        let mut search = false;
        if !k.typed.is_empty() {
            self.type_ahead.push_str(&k.typed);
            search = true;
        } else if k.back && !self.type_ahead.is_empty() {
            self.type_ahead.pop();
            search = !self.type_ahead.is_empty();
        }
        if search {
            self.type_ahead_at = now;
            let pat = self.type_ahead.to_lowercase();
            let hit = order
                .iter()
                .find(|n| n.to_lowercase().starts_with(&pat))
                .or_else(|| order.iter().find(|n| n.to_lowercase().contains(&pat)))
                .cloned();
            self.type_ahead_miss = hit.is_none();
            if let Some(name) = hit {
                self.click_table(&name, order, egui::Modifiers::NONE, false);
                return (Some(name), None);
            }
            return (None, None);
        }

        let cur = self.selected_object.as_ref().and_then(|c| order.iter().position(|n| n == c));
        let last = order.len() - 1;
        let target = if let Some(step) = k.step {
            Some(match cur {
                Some(c) => (c as isize + step).clamp(0, last as isize) as usize,
                None if step < 0 => last,
                None => 0,
            })
        } else if k.home {
            Some(0)
        } else if k.end {
            Some(last)
        } else {
            None
        };
        if let Some(t) = target {
            self.type_ahead.clear();
            let name = order[t].clone();
            let mods = egui::Modifiers { shift: k.shift, ..Default::default() };
            self.click_table(&name, order, mods, false);
            return (Some(name), None);
        }
        if k.enter {
            return (None, self.selected_object.clone().filter(|c| order.contains(c)));
        }
        (None, None)
    }

    /// The letters typed over a list, in a small box at its bottom-right corner.
    fn draw_type_ahead(&self, ui: &egui::Ui, area: Rect) {
        if self.type_ahead.is_empty() {
            return;
        }
        let ctx = ui.ctx();
        let left = 5.0 - (ctx.input(|i| i.time) - self.type_ahead_at);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.05)));
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("type_ahead")));
        let color = if self.type_ahead_miss { theme::rgb(190, 40, 40) } else { theme::TEXT_PRIMARY() };
        let galley = painter.layout_no_wrap(
            tf!("Ir a: {}", self.type_ahead),
            egui::FontId::proportional(12.5),
            color,
        );
        let size = galley.size() + Vec2::new(16.0, 8.0);
        let rect = Rect::from_min_size(area.right_bottom() - size - Vec2::new(14.0, 10.0), size);
        painter.rect(rect, 4.0, theme::BG_PANEL(), Stroke::new(1.0, theme::ACCENT_BLUE()));
        painter.galley(rect.min + Vec2::new(8.0, 4.0), galley, color);
    }

    /// Connection whose users are shown: the selected one, if open and MySQL/MariaDB.
    fn accounts_conn(&self) -> Option<String> {
        let cid = self.selected_conn_id.clone()?;
        (self.active.contains_key(&cid) && self.dialect_of(&cid) == Dialect::My).then_some(cid)
    }

    /// The selected connection is open and is not MySQL / MariaDB.
    fn pg_selected(&self) -> bool {
        self.selected_conn_id
            .as_deref()
            .is_some_and(|c| self.active.contains_key(c) && self.dialect_of(c) != Dialect::My)
    }

    fn visible_accounts(&self) -> Vec<Account> {
        let Some(cid) = self.accounts_conn() else { return Vec::new() };
        let filter = self.object_search.trim().to_ascii_lowercase();
        self.accounts
            .get(&cid)
            .map(|l| {
                l.accounts
                    .iter()
                    .filter(|a| a.is_role == self.show_roles)
                    .filter(|a| filter.is_empty() || a.label().to_ascii_lowercase().contains(&filter))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn load_accounts(&mut self, ctx: &egui::Context, conn_id: &str) {
        let Some(pool) = self.pool_of(conn_id) else { return };
        if !matches!(pool, db::Backend::My(_)) || !self.accounts_loading.insert(conn_id.to_string()) {
            return;
        }
        let cid = conn_id.to_string();
        self.spawn_task(
            ctx,
            move || users::list_accounts(&pool),
            move |app, _ctx, res| {
                app.accounts_loading.remove(&cid);
                match res {
                    Ok(list) => {
                        app.accounts_error = None;
                        // Keep open editors' account lists current.
                        for t in app.tabs.iter_mut() {
                            if let WorkspaceTab::Account { ed, .. } = t {
                                if ed.conn_id == cid {
                                    ed.all_accounts = list.accounts.clone();
                                }
                            }
                        }
                        app.accounts.insert(cid, list);
                    }
                    Err(e) => {
                        app.accounts.insert(cid, AccountList::default());
                        app.accounts_error = Some(e);
                    }
                }
            },
        );
    }

    fn find_account(&self, conn_id: &str, label: &str) -> Option<Account> {
        self.accounts
            .get(conn_id)?
            .accounts
            .iter()
            .find(|a| a.label() == label && a.is_role == self.show_roles)
            .or_else(|| self.accounts.get(conn_id)?.accounts.iter().find(|a| a.label() == label))
            .cloned()
    }

    fn handle_account_action(&mut self, ctx: &egui::Context, action: ObjAction) {
        let Some(cid) = self.accounts_conn() else {
            self.set_status(tr("Abre una conexión MySQL / MariaDB."), true);
            return;
        };
        match action {
            ObjAction::RefreshAccounts => self.load_accounts(ctx, &cid),
            ObjAction::NewAccount(role) => self.open_account_editor(ctx, &cid, None, role, AcctTab::General),
            ObjAction::EditAccount(l) | ObjAction::AccountPrivs(l) if self.find_account(&cid, &l).is_none() => {
                self.set_status(tf!("No se encontró la cuenta {}.", l), true);
            }
            ObjAction::EditAccount(l) => {
                let acc = self.find_account(&cid, &l);
                let role = acc.as_ref().is_some_and(|a| a.is_role);
                self.open_account_editor(ctx, &cid, acc, role, AcctTab::General);
            }
            ObjAction::AccountPrivs(l) => {
                let acc = self.find_account(&cid, &l);
                let role = acc.as_ref().is_some_and(|a| a.is_role);
                self.open_account_editor(ctx, &cid, acc, role, AcctTab::ServerPrivs);
            }
            ObjAction::DropAccount(l) => {
                let Some(acc) = self.find_account(&cid, &l) else { return };
                let what = if acc.is_role { tr("el rol") } else { tr("el usuario") };
                self.confirm = Some(ConfirmModal {
                    title: if acc.is_role { tr("Eliminar Rol").into() } else { tr("Eliminar Usuario").into() },
                    message: tf!("¿Seguro que quieres eliminar {} «{}»? Esta acción no se puede deshacer.", what, acc.label()),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![users::drop_sql(&acc)],
                        ok_msg: tf!("Cuenta {} eliminada.", acc.label()),
                        after: AfterJob::Accounts(cid),
                    },
                });
                self.selected_object = None;
            }
            _ => {}
        }
    }

    fn open_account_editor(
        &mut self,
        ctx: &egui::Context,
        conn_id: &str,
        acc: Option<Account>,
        role: bool,
        start: AcctTab,
    ) {
        // Focus an editor already open for the same account.
        if let Some(a) = &acc {
            if let Some(pos) = self.tabs.iter().position(|t| {
                matches!(t, WorkspaceTab::Account { ed, .. } if ed.conn_id == conn_id && ed.account.as_ref() == Some(a))
            }) {
                self.active_tab_idx = pos;
                if let WorkspaceTab::Account { ed, .. } = &mut self.tabs[pos] {
                    ed.sub_tab = start;
                }
                return;
            }
        }
        let list = self.accounts.get(conn_id).cloned().unwrap_or_default();
        let flavor = list.flavor.unwrap_or_else(|| {
            let mariadb = self
                .connections
                .iter()
                .find(|c| c.id == conn_id)
                .is_some_and(|c| c.server_kind == ServerKind::MariaDb);
            if mariadb { Flavor::MariaDb } else { Flavor::MySql }
        });
        let conn_name = self
            .connections
            .iter()
            .find(|c| c.id == conn_id)
            .map(|c| c.display_name().to_string())
            .unwrap_or_default();
        let databases = self.active.get(conn_id).map(|s| s.databases.clone()).unwrap_or_default();
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let edit = if role { AccountDetails::new_role(flavor) } else { AccountDetails::new_user() };
        let loading = acc.is_some();
        let ed = AccountEditor {
            conn_id: conn_id.to_string(),
            conn_name,
            flavor,
            roles_supported: list.roles_supported,
            account: acc,
            orig: None,
            edit,
            password: String::new(),
            confirm: String::new(),
            all_accounts: list.accounts,
            databases,
            sub_tab: start,
            obj_sel: None,
            add_db: String::new(),
            add_table: String::new(),
            loading,
            saving: false,
            locked: false,
            error: None,
        };
        self.tabs.push(WorkspaceTab::Account { id, ed: Box::new(ed) });
        self.active_tab_idx = self.tabs.len() - 1;
        if loading {
            self.reload_account_tab(ctx, id);
        }
    }

    fn account_editor(&mut self, tab_id: usize) -> Option<&mut AccountEditor> {
        self.tabs.iter_mut().find_map(|t| match t {
            WorkspaceTab::Account { id, ed } if *id == tab_id => Some(ed.as_mut()),
            _ => None,
        })
    }

    /// (Re)reads the details of the account of an editor tab.
    fn reload_account_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        let Some(ed) = self.account_editor(tab_id) else { return };
        let Some(acc) = ed.account.clone() else { return };
        let (cid, flavor) = (ed.conn_id.clone(), ed.flavor);
        ed.loading = true;
        ed.error = None;
        let Some(pool) = self.pool_of(&cid) else {
            if let Some(ed) = self.account_editor(tab_id) {
                ed.loading = false;
                ed.error = Some(tr("La conexión no está abierta.").into());
            }
            return;
        };
        self.spawn_task(
            ctx,
            move || users::fetch_details(&pool, &acc, flavor),
            move |app, _ctx, res| {
                if let Some(ed) = app.account_editor(tab_id) {
                    ed.loading = false;
                    match res {
                        Ok(d) => {
                            ed.edit = d.clone();
                            ed.orig = Some(d);
                            ed.password.clear();
                            ed.confirm.clear();
                            ed.obj_sel = None;
                        }
                        Err(e) => ed.error = Some(e),
                    }
                }
            },
        );
    }

    fn save_account_tab(&mut self, ctx: &egui::Context, tab_id: usize) {
        if self.tab_conn(tab_id).is_some_and(|c| self.deny_ro(&c)) {
            return;
        }
        let Some(ed) = self.account_editor(tab_id) else { return };
        if ed.saving || ed.loading {
            return;
        }
        let stmts = match ed.sql() {
            Ok(v) if v.is_empty() => return,
            Ok(v) => v,
            Err(e) => {
                ed.error = Some(e);
                return;
            }
        };
        ed.saving = true;
        ed.error = None;
        let cid = ed.conn_id.clone();
        let new_acc = Account {
            name: ed.edit.name.clone(),
            host: ed.edit.host.clone(),
            is_role: ed.edit.is_role,
            plugin: ed.edit.plugin.clone(),
            locked: ed.account.as_ref().is_some_and(|a| a.locked),
        };
        let Some(pool) = self.pool_of(&cid) else {
            if let Some(ed) = self.account_editor(tab_id) {
                ed.saving = false;
                ed.error = Some(tr("La conexión no está abierta.").into());
            }
            return;
        };
        self.spawn_task(
            ctx,
            move || db::run_statements(&pool, None, &stmts),
            move |app, ctx, res| {
                let label = new_acc.label();
                if let Some(ed) = app.account_editor(tab_id) {
                    ed.saving = false;
                    match res {
                        Ok(()) => {
                            ed.account = Some(new_acc);
                            app.set_status(tf!("Cuenta {} guardada.", label), false);
                            app.reload_account_tab(ctx, tab_id);
                            app.load_accounts(ctx, &cid);
                        }
                        Err(e) => {
                            ed.error = Some(e.clone());
                            app.set_status(e, true);
                        }
                    }
                }
            },
        );
    }

    fn ui_account_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let ro = self.tab_conn(tab_id).is_some_and(|c| self.is_ro(&c));
        let Some(ed) = self.account_editor(tab_id) else { return };
        ed.locked = ro;
        match ed.ui(ui, tab_id) {
            Some(EditorAction::Save) => self.save_account_tab(ctx, tab_id),
            Some(EditorAction::Reload) => self.reload_account_tab(ctx, tab_id),
            None => {}
        }
    }

    /// Users or roles of the selected connection, with right-click actions.
    fn ui_users_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> Option<ObjAction> {
        let cid = self.accounts_conn()?;
        if !self.accounts.contains_key(&cid) {
            self.load_accounts(ctx, &cid);
        }
        if self.accounts_loading.contains(&cid) && !self.accounts.contains_key(&cid) {
            ui.add_space(12.0);
            ui.spinner();
            return None;
        }
        if let Some(e) = &self.accounts_error {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(e.as_str()).color(theme::rgb(168, 34, 34)));
            });
        }
        let mut action = None;
        let items = self.visible_accounts();
        let roles = self.show_roles;
        let headers: Vec<&str> = if roles {
            vec![tr("Nombre")]
        } else {
            vec![tr("Nombre"), tr("Usuario"), tr("Host"), tr("Plugin"), tr("Bloqueada")]
        };
        let account_cells = |a: &Account| -> Vec<String> {
            let label = a.label();
            if roles {
                vec![label]
            } else {
                vec![
                    label,
                    a.name.clone(),
                    a.host.clone(),
                    a.plugin.clone(),
                    if a.locked { tr("Sí").into() } else { tr("No").into() },
                ]
            }
        };
        let cell_rows: Vec<Vec<String>> = items.iter().map(|a| account_cells(a)).collect();
        let auto = fitted_widths(ui, &headers, &cell_rows, 26.0);
        let cols_id = egui::Id::new(("accounts_cols", roles, self.pane_side));
        let mut widths = columns::widths(ui, cols_id, &auto);
        let total_w: f32 = widths.iter().sum();
        let hdr_slot = header_slot(ui);
        let scroll = ScrollArea::both()
            .id_salt("accounts_grid")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let row_h = if self.grid_compact_view { 19.0 } else { 22.0 };
                for a in &items {
                    let label = a.label();
                    let selected = self.selected_object.as_deref() == Some(label.as_str());
                    let (r, resp) =
                        ui.allocate_exact_size(Vec2::new(total_w.max(ui.available_width()), row_h), Sense::click());
                    recorder::mark(|| format!("acct:{label}"), r);
                    if selected {
                        ui.painter().rect_filled(r, 0.0, theme::SELECTION_BG());
                    } else if resp.hovered() {
                        ui.painter().rect_filled(r, 0.0, theme::rgb(245, 249, 253));
                    }
                    let ic = Pos2::new(r.left() + 12.0, r.center().y);
                    if a.is_role {
                        icons::draw_role_icon(ui.painter(), ic);
                    } else {
                        icons::draw_user_icon(ui.painter(), ic);
                    }
                    let vals = account_cells(a);
                    let mut x = r.left();
                    for (i, w) in widths.iter().enumerate() {
                        let pad = if i == 0 { 26.0 } else { 6.0 };
                        let cell = Rect::from_min_size(Pos2::new(x, r.top()), Vec2::new(*w, row_h));
                        ui.painter().with_clip_rect(cell.shrink(1.0).intersect(ui.clip_rect())).text(
                            Pos2::new(x + pad, r.center().y),
                            egui::Align2::LEFT_CENTER,
                            &vals[i],
                            egui::FontId::proportional(12.0),
                            theme::TEXT_PRIMARY(),
                        );
                        x += w;
                    }
                    if resp.clicked() || resp.secondary_clicked() {
                        self.selected_object = Some(label.clone());
                    }
                    if resp.double_clicked() {
                        action = Some(ObjAction::EditAccount(label.clone()));
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(200.0);
                        let (e, n, d) = if roles {
                            (tr("Editar Rol"), tr("Nuevo Rol"), tr("Eliminar Rol"))
                        } else {
                            (tr("Editar Usuario"), tr("Nuevo Usuario"), tr("Eliminar Usuario"))
                        };
                        if menu_item(ui, true, e, "") {
                            action = Some(ObjAction::EditAccount(label.clone()));
                        }
                        if menu_item(ui, true, n, "") {
                            action = Some(ObjAction::NewAccount(roles));
                        }
                        if menu_item(ui, true, d, tr("Supr")) {
                            action = Some(ObjAction::DropAccount(label.clone()));
                        }
                        ui.separator();
                        if menu_item(ui, true, tr("Gestión de privilegios"), "") {
                            action = Some(ObjAction::AccountPrivs(label.clone()));
                        }
                        if menu_item(ui, true, tr("Copiar nombre"), "") {
                            ui.ctx().copy_text(label.clone());
                        }
                        ui.separator();
                        if menu_item(ui, true, tr("Actualizar"), "F5") {
                            action = Some(ObjAction::RefreshAccounts);
                        }
                    });
                }
                let rest_h = ui.available_height().max(60.0);
                let (_, rest) = ui.allocate_exact_size(Vec2::new(total_w.max(ui.available_width()), rest_h), Sense::click());
                if rest.clicked() {
                    self.selected_object = None;
                }
                rest.context_menu(|ui| {
                    ui.set_min_width(180.0);
                    let n = if roles { tr("Nuevo Rol") } else { tr("Nuevo Usuario") };
                    if menu_item(ui, true, n, "") {
                        action = Some(ObjAction::NewAccount(roles));
                    }
                    if menu_item(ui, true, tr("Actualizar"), "F5") {
                        action = Some(ObjAction::RefreshAccounts);
                    }
                });
            });
        let mut dummy = (usize::MAX, false);
        sticky_header(ui, hdr_slot, scroll.state.offset.x, total_w, cols_id, &mut widths, &headers, (usize::MAX, false), &mut dummy);
        action
    }

    fn ui_simple_object_grid(&self, ui: &mut egui::Ui, headers: &[&str], rows: &[Vec<String>]) {
        ScrollArea::both()
            .id_salt("simple_objects_grid")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let headers: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
                let id = egui::Id::new(("simple_obj_cols", headers.clone()));
                columns::text_table(ui, id, &headers, rows, 12.0, None);
            });
    }

    fn ui_table_data_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let mut reload = false;
        let mut save = false;
        let mut export: Option<(String, String, String, String, String)> = None;
        let mut import: Option<(String, String, String)> = None;
        let mut status: Option<(String, bool)> = None;
        let mut clipboard = self.clipboard.take();
        let keyboard = !self.modal_open() && self.pane_keys;
        let form_view = self.table_form_view;
        let ro = self.tab_conn(tab_id).is_some_and(|c| self.is_ro(&c));
        let mut where_w = self.settings.filter_where_w;
        let mut save_where_w = false;
        // (limit on, records per page) chosen with the gear: the new default.
        let mut new_limit: Option<(bool, u64)> = None;

        if let Some(WorkspaceTab::TableData {
            conn_id,
            db,
            table,
            where_clause,
            order_by,
            show_filter,
            page,
            page_size,
            limited,
            limit_edit,
            loading,
            saving,
            grid,
            error,
            goto_last,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            if let Some(g) = grid.as_mut() {
                g.locked = ro;
            }
            let dirty = grid.as_ref().map(|g| g.is_dirty()).unwrap_or(false);
            let mut want_reload = false;
            let mut want_goto: Option<bool> = None;
            let page_before = *page;
            let limit_before = (*limited, *page_size);

            // Toolbar (picture-7 style)
            Frame::none()
                .fill(theme::BG_PANEL())
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let active = !where_clause.trim().is_empty() || !order_by.trim().is_empty();
                        let mut b = action_button(ui, true, 6, tr("Filtrar y ordenar"));
                        if active && !*show_filter {
                            // A filter or order is applied while the bar is hidden.
                            ui.painter().rect_stroke(b.rect, 2.0, Stroke::new(1.0, theme::ACCENT_BLUE()));
                            b = b.on_hover_text(tr("Hay un filtro u orden aplicado"));
                        }
                        if b.clicked() {
                            *show_filter = !*show_filter;
                        }
                        ui.separator();
                        if action_button_w(ui, true, ro, 4, tr("Importar")).clicked() {
                            import = Some((conn_id.clone(), db.clone(), table.clone()));
                        }
                        if action_button(ui, true, 5, tr("Exportar")).clicked() {
                            export = Some((
                                conn_id.clone(),
                                db.clone(),
                                table.clone(),
                                where_clause.clone(),
                                order_by.clone(),
                            ));
                        }
                    });
                });

            if *show_filter {
                Frame::none()
                    .fill(theme::BG_HEADER())
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("WHERE").size(12.0).strong());
                            // Room left for the handle, ORDER BY (shrunk to its
                            // narrowest) and the buttons.
                            let max_w = (ui.available_width() - 340.0).max(120.0);
                            // The saved width is kept as chosen: a narrower window
                            // only shows less of it, until it is wide again.
                            let shown_w = where_w.clamp(120.0, max_w);
                            let r1 = ui.add(
                                egui::TextEdit::singleline(where_clause)
                                    .desired_width(shown_w)
                                    .hint_text(theme::hint(tr("ej. id > 10 AND nombre LIKE 'a%'"))),
                            );
                            // Drag handle between WHERE and ORDER BY: widens or
                            // narrows the WHERE box.
                            let (hr, hresp) = ui.allocate_exact_size(Vec2::new(8.0, r1.rect.height()), Sense::click_and_drag());
                            let hot = hresp.hovered() || hresp.dragged();
                            if hot {
                                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                            }
                            let hc = if hot { theme::ACCENT_BLUE() } else { theme::rgb(150, 150, 150) };
                            for dx in [-1.5_f32, 1.5] {
                                ui.painter().line_segment(
                                    [Pos2::new(hr.center().x + dx, hr.top() + 3.0), Pos2::new(hr.center().x + dx, hr.bottom() - 3.0)],
                                    Stroke::new(1.0, hc),
                                );
                            }
                            if hresp.dragged() || hresp.drag_stopped() {
                                // The handle follows the pointer: the box ends where it is.
                                if let Some(p) = hresp.interact_pointer_pos() {
                                    where_w = (p.x - r1.rect.left() - hr.width() / 2.0 - ui.spacing().item_spacing.x).clamp(120.0, max_w);
                                }
                            }
                            if hresp.drag_stopped() {
                                save_where_w = true;
                            }
                            if hresp.double_clicked() {
                                where_w = 300.0;
                                save_where_w = true;
                            }
                            let _ = hresp.on_hover_text(tr("Arrastra para cambiar el ancho del filtro (doble clic: ancho por defecto)"));
                            ui.label(RichText::new("ORDER BY").size(12.0).strong());
                            let r2 = ui.add(
                                egui::TextEdit::singleline(order_by)
                                    // Gives way to a wide WHERE, down to 100.
                                    .desired_width((ui.available_width() - 150.0).clamp(100.0, 180.0))
                                    .hint_text(theme::hint(tr("ej. `id` DESC"))),
                            );
                            let enter = ui.input(|i| i.key_pressed(Key::Enter));
                            if (r1.lost_focus() || r2.lost_focus()) && enter {
                                *page = 0;
                                want_reload = true;
                            }
                            if ui.button(tr("Aplicar")).clicked() {
                                *page = 0;
                                want_reload = true;
                            }
                            if ui.button(tr("Quitar")).clicked() {
                                where_clause.clear();
                                order_by.clear();
                                *show_filter = false;
                                *page = 0;
                                want_reload = true;
                            }
                        });
                    });
            }
            ui.separator();

            // Grid body, leaving room for the bottom bar.
            let body_h = (ui.available_height() - 34.0).max(60.0);
            let body_w = ui.available_width();
            ui.allocate_ui(Vec2::new(body_w, body_h), |ui| {
                ui.set_min_size(Vec2::new(body_w, body_h));
                if let Some(err) = error.as_ref() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(err.as_str()).color(theme::rgb(168, 34, 34)));
                } else if let Some(g) = grid.as_mut().filter(|_| form_view) {
                    g.show_form(ui, tab_id);
                } else if let Some(g) = grid.as_mut() {
                    for act in g.show(ui, tab_id, table, order_by, &mut clipboard, keyboard) {
                        match act {
                            GridAction::SetOrder(o) => {
                                *order_by = o;
                                *page = 0;
                                want_reload = true;
                            }
                            GridAction::AddFilter(f) => {
                                *where_clause = if where_clause.trim().is_empty() {
                                    f
                                } else {
                                    format!("({}) AND {f}", where_clause.trim())
                                };
                                *show_filter = true;
                                *page = 0;
                                want_reload = true;
                            }
                            GridAction::ClearSortAndFilter => {
                                where_clause.clear();
                                order_by.clear();
                                *page = 0;
                                want_reload = true;
                            }
                            GridAction::Refresh => want_reload = true,
                            GridAction::Status(m) => status = Some((m, false)),
                        }
                    }
                } else if *loading {
                    ui.centered_and_justified(|ui| {
                        ui.spinner();
                    });
                }
            });

            // Bottom bar: + − ✓ ✕ ⟳ and paging
            Frame::none()
                .fill(theme::BG_HEADER())
                .inner_margin(Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let has_grid = grid.is_some();
                        let has_sel = grid.as_ref().and_then(|g| g.sel_row).is_some();
                        let ro_tip = |t: &str| if ro { format!("{t} · {}", tr(RO_TIP)) } else { t.to_string() };
                        if recorder::mk(small_icon_button(ui, 0, has_grid && !ro, &ro_tip(tr("Añadir registro"))), "btn:grid-add").clicked() {
                            if let Some(g) = grid.as_mut() {
                                g.add_row();
                            }
                        }
                        if small_icon_button(ui, 1, has_sel && !ro, &ro_tip(tr("Eliminar registro"))).clicked() {
                            if let Some(g) = grid.as_mut() {
                                g.remove_selected();
                            }
                        }
                        if small_icon_button(ui, 2, dirty && !*saving && !ro, &ro_tip(tr("Aplicar cambios (Ctrl+S)"))).clicked() {
                            save = true;
                        }
                        if small_icon_button(ui, 3, dirty, tr("Descartar cambios")).clicked() {
                            if let Some(g) = grid.as_mut() {
                                g.discard();
                            }
                        }
                        if small_icon_button(ui, 4, true, tr("Actualizar (F5)")).clicked() {
                            want_reload = true;
                        }
                        ui.add_space(8.0);
                        let info = if *saving {
                            tr("Guardando cambios...").to_string()
                        } else if *loading {
                            tr("Cargando...").to_string()
                        } else if dirty {
                            tr("Cambios sin guardar").to_string()
                        } else {
                            grid.as_ref().map(|g| g.selection_label()).unwrap_or_default()
                        };
                        ui.label(RichText::new(info).size(12.0));

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            // Gear: shows / hides the "Limitar registros" settings
                            // in place of the paging controls.
                            let gear = small_icon_button(ui, 9, true, tr("Configuración del límite de registros"));
                            if limit_edit.is_some() {
                                ui.painter().rect_stroke(gear.rect, 3.0, Stroke::new(1.0, theme::ACCENT_BLUE()));
                            }
                            // A valid number of records per page in the box, other than the current one.
                            let typed_n = |buf: &str, cur: u64| buf.parse::<u64>().ok().filter(|n| *n > 0 && *n != cur);
                            if gear.clicked() {
                                // Closing applies a number typed but not confirmed yet.
                                if let Some(n) = limit_edit.as_deref().and_then(|b| typed_n(b, *page_size)) {
                                    *page_size = n.min(1_000_000_000);
                                    *page = 0;
                                    want_reload = true;
                                    new_limit = Some((*limited, *page_size));
                                }
                                *limit_edit = match limit_edit {
                                    Some(_) => None,
                                    None => Some(page_size.to_string()),
                                };
                            }
                            if let Some(buf) = limit_edit.as_mut() {
                                ui.label(RichText::new(tr("Registros por página")).size(12.0));
                                let te = ui.add_enabled(
                                    *limited,
                                    egui::TextEdit::singleline(buf).desired_width(56.0).horizontal_align(Align::Max),
                                );
                                buf.retain(|ch| ch.is_ascii_digit());
                                let mut on = *limited;
                                let cb = ui.checkbox(&mut on, tr("Limitar registros"));
                                let typed = if te.lost_focus() { typed_n(buf, *page_size) } else { None };
                                if te.lost_focus() && typed.is_none() {
                                    // Empty, 0 or unchanged: back to the current value.
                                    *buf = page_size.to_string();
                                }
                                if cb.changed() || typed.is_some() {
                                    if let Some(n) = typed_n(buf, *page_size) {
                                        *page_size = n.min(1_000_000_000);
                                    }
                                    *buf = page_size.to_string();
                                    *limited = on;
                                    *page = 0;
                                    want_reload = true;
                                    new_limit = Some((*limited, *page_size));
                                }
                                return;
                            }
                            let total = grid.as_ref().map(|g| g.total_rows).unwrap_or(0);
                            // Unlimited: one page with every row.
                            let per_page = if *limited { (*page_size).max(1) } else { total.max(1) };
                            let total_pages = total.div_ceil(per_page).max(1);
                            let last = total_pages - 1;
                            if form_view {
                                // One record at a time: the arrows move between records,
                                // loading the next / previous page at its edges.
                                let rows_len = grid.as_ref().map(|g| g.rows.len()).unwrap_or(0);
                                let cur = grid.as_ref().and_then(|g| g.sel_row).unwrap_or(0).min(rows_len.saturating_sub(1));
                                let abs = *page * per_page + cur as u64;
                                let at_first = abs == 0;
                                let at_last = rows_len == 0 || (cur + 1 >= rows_len && *page >= last);
                                if small_icon_button(ui, 8, !at_last, tr("Último registro")).clicked() {
                                    if *page == last {
                                        if let Some(g) = grid.as_mut() {
                                            g.go_to_row(rows_len - 1);
                                        }
                                    } else {
                                        *page = last;
                                        want_goto = Some(true);
                                        want_reload = true;
                                    }
                                }
                                if small_icon_button(ui, 7, !at_last, tr("Registro siguiente")).clicked() {
                                    if cur + 1 < rows_len {
                                        if let Some(g) = grid.as_mut() {
                                            g.go_to_row(cur + 1);
                                        }
                                    } else {
                                        *page += 1;
                                        want_goto = Some(false);
                                        want_reload = true;
                                    }
                                }
                                if small_icon_button(ui, 6, !at_first, tr("Registro anterior")).clicked() {
                                    if cur > 0 {
                                        if let Some(g) = grid.as_mut() {
                                            g.go_to_row(cur - 1);
                                        }
                                    } else {
                                        *page = page.saturating_sub(1);
                                        want_goto = Some(true);
                                        want_reload = true;
                                    }
                                }
                                if small_icon_button(ui, 5, !at_first, tr("Primer registro")).clicked() {
                                    if *page == 0 {
                                        if let Some(g) = grid.as_mut() {
                                            g.go_to_row(0);
                                        }
                                    } else {
                                        *page = 0;
                                        want_goto = Some(false);
                                        want_reload = true;
                                    }
                                }
                                ui.add_space(10.0);
                                let text = if rows_len == 0 {
                                    tr("Sin registros").to_string()
                                } else {
                                    tf!("Registro {} de {}", abs + 1, total)
                                };
                                ui.label(RichText::new(text).size(12.0).color(theme::TEXT_MUTED()));
                                return;
                            }
                            let rows_len = grid.as_ref().map(|g| g.rows.len()).unwrap_or(0);
                            if !*limited {
                                ui.add_space(6.0);
                                let text = match grid.as_ref().and_then(|g| g.sel_row) {
                                    Some(r) => tf!("Registro {} de {}", r + 1, rows_len),
                                    None => tf!("{} registros (sin límite)", rows_len),
                                };
                                ui.label(RichText::new(text).size(12.0).color(theme::TEXT_MUTED()));
                                return;
                            }
                            if small_icon_button(ui, 8, *page < last, tr("Última página")).clicked() {
                                *page = last;
                                want_reload = true;
                            }
                            if small_icon_button(ui, 7, *page < last, tr("Página siguiente")).clicked() {
                                *page += 1;
                                want_reload = true;
                            }
                            let mut shown = *page + 1;
                            let dv = ui.add(
                                egui::DragValue::new(&mut shown)
                                    .range(1..=total_pages)
                                    .speed(0.2),
                            );
                            if dv.changed() && shown >= 1 {
                                *page = shown - 1;
                                want_reload = true;
                            }
                            if small_icon_button(ui, 6, *page > 0, tr("Página anterior")).clicked() {
                                *page = page.saturating_sub(1);
                                want_reload = true;
                            }
                            if small_icon_button(ui, 5, *page > 0, tr("Primera página")).clicked() {
                                *page = 0;
                                want_reload = true;
                            }
                            ui.add_space(10.0);
                            let text = match grid.as_ref().and_then(|g| g.sel_row) {
                                Some(r) => tf!("Registro {} de {} en la página {}", r + 1, rows_len, *page + 1),
                                None => tf!("{} registros en la página {} · {} en total", rows_len, *page + 1, total),
                            };
                            ui.label(RichText::new(text).size(12.0).color(theme::TEXT_MUTED()));
                        });
                    });
                });

            if want_reload {
                if dirty {
                    status = Some((
                        tr("Hay cambios sin guardar: aplícalos (✓) o descártalos (✕) antes de recargar.").into(),
                        true,
                    ));
                    // The page (and the limit) don't change while there are pending edits.
                    *page = page_before;
                    (*limited, *page_size) = limit_before;
                    if let Some(buf) = limit_edit.as_mut() {
                        *buf = page_size.to_string();
                    }
                    new_limit = None;
                } else {
                    reload = true;
                    *goto_last = want_goto;
                }
            }
        }

        self.clipboard = clipboard;
        self.settings.filter_where_w = where_w;
        if let Some((on, n)) = new_limit {
            self.settings.limit_records = on;
            self.settings.records_per_page = n;
            save_where_w = true;
        }
        if save_where_w {
            let _ = settings::save(&self.settings);
        }
        if let Some((m, e)) = status {
            self.set_status(m, e);
        }
        if save {
            self.save_data_tab(ctx, tab_id);
        }
        if reload {
            self.fetch_table_data_for_tab(ctx, tab_id);
        }
        if let Some((cid, db, tbl, w, o)) = export {
            let tables = self.table_names(&cid, &db);
            self.export_wizard = Some(ExportWizard::new(&cid, &db, tables, &tbl, &w, &o));
        }
        if let Some((cid, db, tbl)) = import {
            self.open_import_wizard(&cid, &db, Some(tbl));
        }
    }

    fn ui_table_design_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        // SQL Server: the designer shows the structure and its DDL; changes go through a query.
        let ms_view = self.tab_conn(tab_id).is_some_and(|c| self.dialect_of(&c) == Dialect::Ms);
        let ro = ms_view || self.tab_conn(tab_id).is_some_and(|c| self.is_ro(&c));
        if ms_view {
            ui.label(
                RichText::new(tr("SQL Server: el diseño se muestra en modo lectura; modifica la tabla con ALTER TABLE en una consulta."))
                    .small()
                    .color(theme::TEXT_MUTED()),
            );
        }
        let mut save = false;
        let mut reload = false;
        let mut want_cols: Option<(String, String)> = None;
        // Databases and tables known for the foreign key menus.
        let tab_conn = self.tabs.iter().find(|t| t.key_id() == tab_id).and_then(|t| match t {
            WorkspaceTab::TableDesign { conn_id, .. } => Some(conn_id.clone()),
            _ => None,
        });
        let (fk_dbs, fk_tables): (Vec<String>, HashMap<String, Vec<String>>) = tab_conn
            .as_deref()
            .and_then(|c| self.active.get(c))
            .map(|s| {
                (
                    s.databases.clone(),
                    s.objects_by_db
                        .iter()
                        .map(|(d, o)| (d.clone(), o.tables.iter().map(|t| t.name.clone()).collect()))
                        .collect(),
                )
            })
            .unwrap_or_default();
        if let Some(WorkspaceTab::TableDesign {
            db,
            sub_tab,
            loading,
            saving,
            design,
            edit,
            error,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            if *loading {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
                return;
            }
            if let Some(err) = error.as_ref() {
                ui.add_space(6.0);
                ui.label(RichText::new(err.as_str()).color(theme::rgb(168, 34, 34)));
            }
            let Some(ed) = edit.as_mut() else {
                return;
            };
            ed.locked = ro;
            let sql = ed.sql(db);
            let has_sel = ed.sel.is_some() && !ro;

            Frame::none()
                .fill(theme::BG_PANEL())
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if action_button_w(ui, sql.is_some() && !*saving, ro, 8, tr("Guardar")).clicked() {
                            save = true;
                        }
                        ui.separator();
                        if action_button_w(ui, true, ro, 2, tr("Añadir Campo")).clicked() {
                            ed.apply(ColAction::Add);
                            *sub_tab = DesignSubTab::Columns;
                        }
                        if action_button_w(ui, true, ro, 9, tr("Insertar Campo")).clicked() {
                            ed.apply(ColAction::Insert);
                            *sub_tab = DesignSubTab::Columns;
                        }
                        if action_button(ui, has_sel, 3, tr("Eliminar Campo")).clicked() {
                            ed.apply(ColAction::Remove);
                        }
                        if action_button(ui, has_sel, 10, tr("Clave Primaria")).clicked() {
                            ed.apply(ColAction::TogglePk);
                        }
                        if action_button(ui, has_sel, 11, tr("Subir")).clicked() {
                            ed.apply(ColAction::Up);
                        }
                        if action_button(ui, has_sel, 12, tr("Bajar")).clicked() {
                            ed.apply(ColAction::Down);
                        }
                        ui.separator();
                        if action_button(ui, sql.is_some() && !ed.is_new(), 13, tr("Descartar cambios")).clicked() {
                            reload = true;
                        }
                    });
                });

            Frame::none()
                .fill(theme::BG_HEADER())
                .inner_margin(Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tr("Nombre de tabla:"));
                        if ro {
                            ui.add(egui::TextEdit::singleline(&mut ed.table_name.as_str()).desired_width(200.0));
                        } else {
                            ui.add(
                                egui::TextEdit::singleline(&mut ed.table_name)
                                    .desired_width(200.0)
                                    .hint_text(theme::hint("nombre_de_tabla")),
                            );
                        }
                        if !ed.pg && !ms_view {
                            ui.label(tr("Motor:"));
                            ui.add_enabled_ui(!ro, |ui| {
                                ComboBox::from_id_salt(("design_engine", tab_id))
                                    .selected_text(ed.engine.clone())
                                    .width(110.0)
                                    .show_ui(ui, |ui| {
                                        for e in ["InnoDB", "MyISAM", "Aria", "MEMORY", "CSV", "ARCHIVE"] {
                                            ui.selectable_value(&mut ed.engine, e.to_string(), e);
                                        }
                                    });
                            });
                        }
                        if ro {
                            ui.label(RichText::new(tr("Inspección: la estructura no se puede modificar en modo Solo lectura")).size(11.5).color(theme::RO_TEXT()));
                        }
                        if *saving {
                            ui.spinner();
                            ui.label(tr("Guardando..."));
                        } else if sql.is_some() {
                            ui.label(
                                RichText::new(tr("● cambios sin guardar"))
                                    .size(11.5)
                                    .color(theme::rgb(196, 120, 20)),
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        recorder::mk(ui.selectable_value(sub_tab, DesignSubTab::Columns, tr("Campos")), "subtab:Campos");
                        recorder::mk(ui.selectable_value(sub_tab, DesignSubTab::Indexes, tr("Índices")), "subtab:Índices");
                        if !ed.pg {
                            let n = |label: &str, k: usize| if k == 0 { label.to_string() } else { format!("{label} ({k})") };
                            recorder::mk(ui.selectable_value(sub_tab, DesignSubTab::ForeignKeys, n(tr("Claves foráneas"), ed.fks.len())), "subtab:Claves foráneas");
                            ui.selectable_value(sub_tab, DesignSubTab::Checks, n(tr("Comprobaciones"), ed.checks.len()));
                            ui.selectable_value(sub_tab, DesignSubTab::Triggers, n(tr("Triggers"), ed.trigs.len()));
                            ui.selectable_value(sub_tab, DesignSubTab::Options, tr("Opciones"));
                            ui.selectable_value(sub_tab, DesignSubTab::Comment, tr("Comentario"));
                        }
                        ui.selectable_value(sub_tab, DesignSubTab::Preview, tr("Vista previa SQL"));
                        if design.is_some() {
                            recorder::mk(ui.selectable_value(sub_tab, DesignSubTab::Ddl, tr("DDL actual")), "subtab:DDL actual");
                        }
                    });
                });
            ui.separator();

            match *sub_tab {
                DesignSubTab::Columns => ed.show_columns(ui),
                DesignSubTab::Indexes => ed.show_indexes(ui),
                DesignSubTab::ForeignKeys => ed.show_foreign_keys(ui, db, &fk_dbs, &fk_tables),
                DesignSubTab::Checks => ed.show_checks(ui),
                DesignSubTab::Triggers => ed.show_triggers(ui),
                DesignSubTab::Options => ed.show_options(ui),
                DesignSubTab::Comment => ed.show_comment(ui),
                DesignSubTab::Preview => {
                    let mut text = sql.unwrap_or_else(|| tr("-- Sin cambios").to_string());
                    ScrollArea::both().id_salt(("design_preview", tab_id)).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                }
                DesignSubTab::Ddl => {
                    let mut text = design.as_ref().map(|d| d.create_ddl.clone()).unwrap_or_default();
                    ScrollArea::both().id_salt(("design_ddl", tab_id)).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                }
            }
        }
        if let Some(WorkspaceTab::TableDesign { edit: Some(ed), .. }) =
            self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            want_cols = ed.ref_cols_wanted.take();
        }
        if let (Some((rdb, rtable)), Some(pool)) = (want_cols, tab_conn.as_deref().and_then(|c| self.pool_of(c))) {
            self.spawn_task(
                ctx,
                {
                    let (rdb, rtable) = (rdb.clone(), rtable.clone());
                    move || db::table_column_names(&pool, &rdb, &rtable)
                },
                move |app, _ctx, res| {
                    if let Some(WorkspaceTab::TableDesign { edit: Some(ed), .. }) =
                        app.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                    {
                        ed.ref_cols.insert((rdb, rtable), res.unwrap_or_default());
                    }
                },
            );
        }
        if save {
            self.save_design_tab(ctx, tab_id);
        }
        if reload {
            self.fetch_design_for_tab(ctx, tab_id);
        }
    }

    fn ui_sql_query_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let mut should_run = false;
        let mut editor_h = self.settings.query_editor_h;
        let mut save_editor_h = false;
        let mut save_query: Option<bool> = None;
        let mut need_load: Option<(String, sql_complete::Need)> = None;
        let mut export_req: Option<(String, String, Vec<String>, Vec<Vec<Option<String>>>)> = None;
        let mut switch_rw: Option<String> = None;
        let mut clipboard = self.clipboard.take();
        let keyboard = !self.modal_open() && self.pane_keys;
        let pane_keys = self.pane_keys;

        // Autocompletion: scan the tables as soon as the editor shows a
        // database, and again each time its connection or database changes.
        let scan = self.tabs.iter_mut().find(|t| t.key_id() == tab_id).and_then(|t| match t {
            WorkspaceTab::SqlQuery { conn_id: Some(c), db, ac, .. } => {
                let key = (c.clone(), db.clone().unwrap_or_default());
                (ac.scanned.as_ref() != Some(&key)).then(|| {
                    ac.scanned = Some(key.clone());
                    key
                })
            }
            _ => None,
        });
        if let Some((c, d)) = scan {
            self.start_sql_scan(ctx, &c, &d);
        }

        let conn_options: Vec<(String, String)> = self
            .active
            .keys()
            .filter_map(|id| {
                self.connections.iter().find(|c| &c.id == id).map(|c| {
                    let name = if self.is_ro(id) {
                        format!("{} ({})", c.display_name(), tr("Solo lectura"))
                    } else {
                        c.display_name().to_string()
                    };
                    (id.clone(), name)
                })
            })
            .collect();

        let active_dbs: HashMap<String, Vec<String>> = self
            .active
            .iter()
            .map(|(k, v)| (k.clone(), v.databases.clone()))
            .collect();

        if let Some(WorkspaceTab::SqlQuery {
            conn_id,
            db,
            sql,
            running,
            result,
            ac,
            grid,
            order,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            Frame::none()
                .fill(theme::BG_HEADER())
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if recorder::mk(
                            ui.add_enabled(
                                !*running,
                                egui::Button::new(if *running {
                                    tr("Ejecutando...")
                                } else {
                                    tr("▶ Ejecutar (Ctrl+R)")
                                })
                                .fill(theme::ACCENT_BLUE()),
                            ),
                            "btn:Ejecutar",
                        )
                        .clicked()
                        {
                            should_run = true;
                        }
                        if ui.button(tr("Limpiar")).clicked() {
                            sql.clear();
                            *result = None;
                            *grid = None;
                        }
                        if ui.button(tr("Guardar")).on_hover_text(tr("Guardar consulta (Ctrl+S)")).clicked() {
                            save_query = Some(false);
                        }
                        if ui.button(tr("Guardar como...")).clicked() {
                            save_query = Some(true);
                        }

                        ui.separator();
                        ui.label(tr("Conexión:"));
                        let current_conn_label = conn_id
                            .as_deref()
                            .and_then(|id| conn_options.iter().find(|(cid, _)| cid == id))
                            .map(|(_, n)| n.as_str())
                            .unwrap_or(tr("(seleccionar)"));
                        ComboBox::from_id_salt(("query_conn", tab_id))
                            .selected_text(current_conn_label)
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                for (cid, cname) in &conn_options {
                                    if ui
                                        .selectable_label(conn_id.as_deref() == Some(cid), cname)
                                        .clicked()
                                    {
                                        *conn_id = Some(cid.clone());
                                        *db = active_dbs
                                            .get(cid)
                                            .and_then(|list| list.first().cloned());
                                    }
                                }
                            });

                        ui.label(tr("Base de datos:"));
                        let dbs = conn_id
                            .as_deref()
                            .and_then(|id| active_dbs.get(id))
                            .cloned()
                            .unwrap_or_default();
                        let current_db_label = db.as_deref().unwrap_or(tr("(ninguna)"));
                        ComboBox::from_id_salt(("query_db", tab_id))
                            .selected_text(current_db_label)
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                for d in &dbs {
                                    if ui
                                        .selectable_label(db.as_deref() == Some(d), d)
                                        .clicked()
                                    {
                                        *db = Some(d.clone());
                                    }
                                }
                            });
                    });
                });

            if pane_keys
                && ui.input(|i| {
                    i.modifiers.matches_logically(Modifiers::CTRL)
                        && (i.key_pressed(Key::Enter) || i.key_pressed(Key::R))
                })
                && !*running
            {
                should_run = true;
            }

            ui.separator();
            // Editor above, results below: the bar between them is dragged to
            // share the height (double click restores the default).
            let max_h = (ui.available_height() - 90.0).max(80.0);
            editor_h = editor_h.clamp(60.0, max_h);
            ScrollArea::vertical()
                .id_salt(("sql_editor_scroll", tab_id))
                .max_height(editor_h)
                .min_scrolled_height(editor_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let cid = conn_id.clone().unwrap_or_default();
                    let cur_db = db.clone().unwrap_or_default();
                    let dialect = self
                        .active
                        .get(&cid)
                        .map(|st| st.conn.pool.dialect())
                        .unwrap_or(Dialect::My);
                    let src = sql_complete::Sources {
                        keywords: self.sql_keywords.get(&cid).map(|v| v.as_slice()).unwrap_or(&[]),
                        db: &cur_db,
                        databases: active_dbs.get(&cid).map(|v| v.as_slice()).unwrap_or(&[]),
                        schemas: self
                            .sql_schema
                            .iter()
                            .filter(|((c, _), _)| *c == cid)
                            .map(|((_, d), sc)| (d.to_lowercase(), sc))
                            .collect(),
                        dialect,
                    };
                    let (editor, need) = sql_complete::sql_editor(
                        ui,
                        egui::Id::new(("sql_editor", tab_id)),
                        sql,
                        Vec2::new(ui.available_width(), editor_h - 4.0),
                        ac,
                        &src,
                    );
                    recorder::mark(|| "sql:editor".into(), editor.rect);
                    if let Some(n) = need.filter(|_| !cid.is_empty()) {
                        need_load = Some((cid.clone(), n));
                    }
                    editor.context_menu(|ui| {
                        ui.set_min_width(200.0);
                        if menu_item(ui, !*running, tr("Ejecutar"), "Ctrl+R") {
                            should_run = true;
                        }
                        if menu_item(ui, true, tr("Copiar todo"), "") {
                            ui.ctx().copy_text(sql.clone());
                        }
                        if menu_item(ui, true, tr("Limpiar"), "") {
                            sql.clear();
                        }
                    });
                });

            let (bar, bar_resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::click_and_drag());
            let hot = bar_resp.hovered() || bar_resp.dragged();
            if hot {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            let line_color = if hot { theme::ACCENT_BLUE() } else { theme::BORDER_LIGHT() };
            ui.painter().line_segment(
                [Pos2::new(bar.left(), bar.center().y), Pos2::new(bar.right(), bar.center().y)],
                Stroke::new(if hot { 2.0 } else { 1.0 }, line_color),
            );
            for dx in [-8.0_f32, 0.0, 8.0] {
                ui.painter().circle_filled(
                    Pos2::new(bar.center().x + dx, bar.center().y),
                    1.6,
                    if hot { theme::ACCENT_BLUE() } else { theme::TEXT_MUTED() },
                );
            }
            let bar_resp = bar_resp.on_hover_text(tr("Arrastra para cambiar la altura del editor (doble clic: altura por defecto)"));
            if bar_resp.dragged() {
                editor_h = (editor_h + bar_resp.drag_delta().y).clamp(60.0, max_h);
            }
            if bar_resp.double_clicked() {
                editor_h = 210.0;
                save_editor_h = true;
            }
            if bar_resp.drag_stopped() {
                save_editor_h = true;
            }

            if let Some(res) = result {
                let color = if res.is_error {
                    theme::rgb(168, 34, 34)
                } else {
                    theme::rgb(24, 112, 48)
                };
                Frame::none()
                    .fill(theme::BG_HEADER())
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(g) = grid.as_ref() {
                                if action_button(ui, !g.rows.is_empty(), 5, tr("Exportar"))
                                    .on_hover_text(tr("Exportar el resultado (texto, CSV, JSON, XML, HTML, SQL o Excel)"))
                                    .clicked()
                                {
                                    export_req = Some((
                                        conn_id.clone().unwrap_or_default(),
                                        db.clone().unwrap_or_default(),
                                        g.columns.clone(),
                                        g.shown_rows(),
                                    ));
                                }
                                ui.separator();
                            }
                            ui.label(RichText::new(&res.message).size(12.0).color(color));
                            if res.is_error && res.message.starts_with(tr(RO_DENIED)) {
                                if let Some(c) = conn_id.clone() {
                                    if recorder::mk(
                                        ui.add(
                                            egui::Button::new(RichText::new(tr("Cambiar a Lectura/Escritura")).size(11.5).color(theme::RO_TEXT()))
                                                .fill(theme::RO_TINT())
                                                .stroke(Stroke::new(1.0, theme::RO_BORDER())),
                                        ),
                                        "btn:switch-rw-query",
                                    )
                                    .clicked()
                                    {
                                        switch_rw = Some(c);
                                    }
                                }
                            }
                            if let Some(g) = grid.as_ref() {
                                let sel = g.selection_label();
                                if !sel.is_empty() {
                                    ui.separator();
                                    ui.label(RichText::new(sel).size(12.0).color(theme::TEXT_MUTED()));
                                }
                                if !order.is_empty() {
                                    ui.separator();
                                    ui.label(
                                        RichText::new(tr("Ordenado aquí; al ejecutar de nuevo vuelve el orden de la consulta"))
                                            .size(11.5)
                                            .color(theme::TEXT_MUTED()),
                                    );
                                }
                            }
                        });
                    });
                if let Some(g) = grid.as_mut() {
                    for act in g.show(ui, tab_id, "", order, &mut clipboard, keyboard) {
                        if let GridAction::SetOrder(o) = act {
                            g.sort_local(&o);
                            *order = o;
                        }
                    }
                }
            } else {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(tr("Escribe tu consulta SQL y pulsa ▶ Ejecutar (o Ctrl+R / Ctrl+Enter). Al escribir se sugieren instrucciones, bases de datos, tablas, alias y, tras «tabla.» o «alias.», sus campos."))
                            .color(theme::TEXT_MUTED())
                            .size(12.0),
                    );
                });
            }
        }

        self.clipboard = clipboard;
        match need_load {
            Some((c, sql_complete::Need::Tables(d))) => {
                if !self.sql_schema.contains_key(&(c.clone(), d.clone())) {
                    self.start_sql_scan(ctx, &c, &d);
                }
            }
            Some((c, sql_complete::Need::Columns(d, t))) => self.start_column_scan(ctx, &c, &d, &t),
            None => {}
        }
        if let Some((c, d, cols, rows)) = export_req {
            self.export_wizard = Some(ExportWizard::for_rows(&c, &d, cols, rows));
        }
        if let Some(c) = switch_rw {
            self.set_read_only(&c, false);
        }
        self.settings.query_editor_h = editor_h;
        if save_editor_h {
            let _ = settings::save(&self.settings);
        }
        if should_run {
            self.run_query_tab(ctx, tab_id);
        }
        if let Some(ask) = save_query {
            self.save_query_tab(tab_id, ask);
        }
    }

    fn ui_inspector_panel(&self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new(tr("Detalles")).strong().size(13.0));
        ui.separator();
        if let Some(cid) = &self.selected_conn_id {
            if let Some(cfg) = self.connections.iter().find(|c| &c.id == cid) {
                ui.label(RichText::new(cfg.display_name()).strong());
                ui.label(tf!("Host: {}:{}", cfg.host, cfg.port));
                ui.label(tf!("Usuario: {}", cfg.username));
                ui.label(tf!("Servidor: {}", cfg.server_kind.label()));
                if cfg.ssh.enabled {
                    ui.label(tf!("Túnel SSH: {}:{}", cfg.ssh.host, cfg.ssh.port));
                }
            }
            if let Some(state) = self.active.get(cid) {
                ui.label(
                    RichText::new(tf!("Versión: {}", state.conn.server_version))
                        .size(11.5)
                        .color(theme::TEXT_MUTED()),
                );
            }
        }
        if let Some(db) = &self.selected_db {
            ui.add_space(6.0);
            ui.label(tf!("Base activa: {}", db));
        }
        if let Some(obj) = &self.selected_object {
            ui.add_space(6.0);
            ui.label(RichText::new(tf!("Objeto: {}", obj)).strong());
            if let Some(objs) = self.current_db_objects() {
                if let Some(tbl) = objs.tables.iter().find(|t| &t.name == obj) {
                    ui.label(tf!("Motor: {}", tbl.engine));
                    ui.label(tf!("Filas aprox.: {}", tbl.rows));
                    ui.label(tf!("Tamaño: {}", tbl.formatted_data_length()));
                }
            }
        }
    }

    fn ui_status_bar(&mut self, ui: &mut egui::Ui) {
        Frame::none()
            .fill(theme::BG_HEADER())
            .inner_margin(Margin::symmetric(8.0, 3.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let count = self.current_object_count();
                    ui.label(
                        RichText::new(format!("{count} {}", self.active_kind.plural_label()))
                            .size(12.0),
                    );
                    // Connection in use (tab or tree) in read-only mode.
                    let idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
                    let cur = match idx {
                        0 => self.selected_conn_id.clone(),
                        _ => self.tab_conn(self.tabs[idx].key_id()),
                    };
                    if cur.is_some_and(|c| self.is_ro(&c)) {
                        ui.separator();
                        Frame::none()
                            .fill(theme::RO_BANNER_BG())
                            .stroke(Stroke::new(1.0, theme::RO_BORDER()))
                            .rounding(3.0)
                            .inner_margin(Margin::symmetric(5.0, 0.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 14.0), Sense::hover());
                                    draw_lock(ui.painter(), r.center(), 0.75, theme::RO_ICON());
                                    ui.label(RichText::new(tr("Solo lectura")).size(11.5).color(theme::RO_TEXT()));
                                });
                            });
                    }
                    if !self.status_message.is_empty() {
                        ui.separator();
                        let color = if self.status_is_error {
                            theme::rgb(168, 34, 34)
                        } else {
                            theme::TEXT_MUTED()
                        };
                        ui.label(RichText::new(&self.status_message).size(11.5).color(color));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if draw_status_toggle_icon(ui, self.show_inspector, 3)
                            .on_hover_text(tr("Mostrar/Ocultar panel derecho"))
                            .clicked()
                        {
                            self.show_inspector = !self.show_inspector;
                        }
                        if draw_status_toggle_icon(ui, self.show_sidebar, 2)
                            .on_hover_text(tr("Mostrar/Ocultar panel de conexiones"))
                            .clicked()
                        {
                            self.show_sidebar = !self.show_sidebar;
                        }
                        if draw_status_toggle_icon(ui, self.table_form_view, 4)
                            .on_hover_text(tr("Vista formulario"))
                            .clicked()
                        {
                            self.table_form_view = true;
                        }
                        if draw_status_toggle_icon(ui, !self.table_form_view, 1)
                            .on_hover_text(tr("Vista cuadrícula"))
                            .clicked()
                        {
                            self.table_form_view = false;
                        }
                        ui.add_space(8.0);
                        self.ui_status_scale(ui);
                    });
                });
            });
    }

    /// Small "Factor de escala" slider of the status bar (same setting as
    /// Herramientas → Opciones). Applied when released, so the controls don't
    /// move under the pointer while dragging, and saved at once. Drawn in a
    /// right-to-left layout: the value first, then the slider.
    fn ui_status_scale(&mut self, ui: &mut egui::Ui) {
        let id = egui::Id::new("status_scale_drag");
        let mut pct: u32 = ui
            .data(|d| d.get_temp::<u32>(id))
            .unwrap_or(self.settings.scale_pct.clamp(SCALE_MIN, SCALE_MAX));
        ui.label(RichText::new(format!("{pct}%")).size(11.0).color(theme::TEXT_MUTED()));
        let r = ui
            .scope(|ui| {
                ui.spacing_mut().slider_width = 90.0;
                ui.spacing_mut().interact_size.y = 14.0;
                ui.visuals_mut().widgets.inactive.bg_fill = theme::BORDER_LIGHT();
                ui.add(egui::Slider::new(&mut pct, SCALE_MIN..=SCALE_MAX).step_by(SCALE_STEP as f64).show_value(false))
            })
            .inner
            .on_hover_text(tr("Factor de escala"));
        recorder::mark(|| "status:scale".into(), r.rect);
        // Mouse wheel over the slider: one step per notch; applied once it stops.
        let scrolling = scale_wheel(ui, &r, &mut pct, id.with("wheel"));
        if r.dragged() || scrolling {
            ui.data_mut(|d| d.insert_temp(id, pct));
        }
        let commit = !r.dragged() && !scrolling && pct != self.settings.scale_pct;
        if commit {
            ui.data_mut(|d| d.remove::<u32>(id));
            self.settings.scale_pct = pct;
            // "Como es" ignores the factor: moving the slider asks for scaling.
            if self.settings.scale_method == 0 {
                self.settings.scale_method = 2;
            }
            if let Some(d) = self.options_dialog.as_mut() {
                d.snapshot.scale_pct = self.settings.scale_pct;
                d.snapshot.scale_method = self.settings.scale_method;
                d.pct_edit = pct;
            }
            if let Err(e) = settings::save(&self.settings) {
                self.set_status(e, true);
            }
        }
    }

    fn ui_modals(&mut self, ctx: &egui::Context) {
        // Connection Dialog
        if let Some(dlg) = &mut self.connection_dialog {
            match dlg.show(ctx) {
                DialogOutcome::None => {}
                DialogOutcome::Cancel => {
                    self.connection_dialog = None;
                    self.editing_conn_index = None;
                }
                DialogOutcome::Save(saved) => {
                    let id = saved.id.clone();
                    if let Some(idx) = self.editing_conn_index {
                        if idx < self.connections.len() {
                            self.connections[idx] = saved;
                        }
                    } else {
                        self.connections.push(saved);
                    }
                    self.selected_conn_id = Some(id.clone());
                    if let Err(e) = models::save_connections(&self.connections) {
                        self.set_status(e, true);
                    } else {
                        self.set_status(tr("Conexión guardada."), false);
                    }
                    self.connection_dialog = None;
                    self.editing_conn_index = None;
                }
            }
        }

        // Confirmation dialog
        let mut confirm_result: Option<bool> = None;
        if let Some(m) = &self.confirm {
            let mut open = true;
            egui::Window::new(m.title.clone())
                .id(egui::Id::new("confirm_modal"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.label(m.message.as_str());
                    ui.add_space(4.0);
                    if let Some(r) = dialog_buttons(ui, tr("Aceptar")) {
                        confirm_result = Some(r);
                    }
                });
            if !open {
                confirm_result = Some(false);
            }
        }
        if let Some(ok) = confirm_result {
            if let Some(m) = self.confirm.take() {
                if ok {
                    match m.action {
                        ConfirmAction::Sql {
                            conn_id,
                            db,
                            stmts,
                            ok_msg,
                            after,
                        } => self.run_sql_job(ctx, &conn_id, db, stmts, ok_msg, after),
                        ConfirmAction::DropTables { conn_id, db, tables, ok_msg } => {
                            self.drop_tables_job(ctx, &conn_id, db, tables, ok_msg)
                        }
                        ConfirmAction::RemoveQuery { conn_id, db, name } => {
                            match models::remove_saved_query(&conn_id, &db, &name) {
                                Ok(()) => {
                                    self.refresh_saved_queries(&conn_id, &db);
                                    self.selected_object = None;
                                    self.set_status(tf!("Consulta «{}» eliminada.", name), false);
                                }
                                Err(e) => self.set_status(e, true),
                            }
                        }
                        ConfirmAction::RemoveBackup { conn_id, db, name, path } => match std::fs::remove_file(&path) {
                            Ok(()) => {
                                self.refresh_backups(&conn_id, &db);
                                self.selected_object = None;
                                self.set_status(tf!("Copia de seguridad «{}» eliminada.", name), false);
                            }
                            Err(e) => self.set_status(tf!("No se pudo eliminar {}: {}", path.display(), e), true),
                        },
                        ConfirmAction::RemoveConnection(id) => {
                            self.close_conn(&id);
                            self.connections.retain(|c| c.id != id);
                            if self.selected_conn_id.as_deref() == Some(id.as_str()) {
                                self.selected_conn_id = None;
                            }
                            match models::save_connections(&self.connections) {
                                Ok(()) => self.set_status(tr("Conexión eliminada."), false),
                                Err(e) => self.set_status(e, true),
                            }
                        }
                    }
                }
            }
        }

        // Input dialog (rename, duplicate, new/edit database, run file, dump)
        let mut prompt_result: Option<bool> = None;
        let mut prompt_pick: Option<PickRequest> = None;
        let prompt_d = match self.prompt.as_ref().map(|m| &m.kind) {
            Some(PromptKind::NewDatabase { conn_id }) | Some(PromptKind::EditDatabase { conn_id, .. }) => {
                self.dialect_of(conn_id)
            }
            _ => Dialect::My,
        };
        let prompt_pg = prompt_d == Dialect::Pg;
        if let Some(m) = &mut self.prompt {
            let mut open = true;
            egui::Window::new(m.title.clone())
                .id(egui::Id::new("prompt_modal"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    // Queries: label above, a field almost as wide as the dialog.
                    let field_w = 460.0;
                    match &m.kind {
                        PromptKind::SaveQuery { .. } | PromptKind::RenameQuery { .. } | PromptKind::RenameBackup { .. } => {
                            ui.set_min_width(field_w);
                            let backup = matches!(m.kind, PromptKind::RenameBackup { .. });
                            ui.label(if backup { tr("Nombre de la copia de seguridad:") } else { tr("Nombre de la consulta:") });
                            let r = ui.add_sized(
                                [field_w, 24.0],
                                egui::TextEdit::singleline(&mut m.value).hint_text(theme::hint(tr("ej. Alumnos por carrera 2024"))),
                            );
                            if !r.has_focus() && ui.memory(|mem| mem.focused().is_none()) {
                                r.request_focus();
                            }
                            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                prompt_result = Some(true);
                            }
                        }
                        PromptKind::ExportQuery { db, .. } => {
                            ui.set_min_width(field_w);
                            ui.label(tr("Guardar en:"));
                            ui.horizontal(|ui| {
                                let browse_w = 90.0;
                                ui.add_sized(
                                    [field_w - browse_w - ui.spacing().item_spacing.x, 24.0],
                                    egui::TextEdit::singleline(&mut m.value),
                                );
                                if ui.add_sized([browse_w, 24.0], egui::Button::new(tr("Examinar..."))).clicked() {
                                    prompt_pick = Some(PickRequest::save(
                                        FileTarget::Prompt,
                                        tr("Exportar consulta a SQL"),
                                        vec![(tr("SQL (*.sql)"), &["sql"][..])],
                                        &m.value,
                                    ));
                                }
                            });
                            ui.add_space(4.0);
                            if m.flag || !db.is_empty() {
                                ui.checkbox(&mut m.flag, tf!("Empezar el script con «USE `{}`;»", db));
                            }
                        }
                        _ => {}
                    }
                    egui::Grid::new("prompt_grid").spacing([10.0, 8.0]).show(ui, |ui| {
                        match &m.kind {
                            PromptKind::RenameTable { .. } => {
                                ui.label(tr("Nuevo nombre:"));
                                recorder::mark(|| "prompt:value".into(), ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(260.0)).rect);
                                ui.end_row();
                            }
                            PromptKind::DuplicateTable { .. } => {
                                ui.label(tr("Nombre de la copia:"));
                                recorder::mark(|| "prompt:value".into(), ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(260.0)).rect);
                                ui.end_row();
                                ui.label("");
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut m.flag, true, tr("Estructura y datos"));
                                    ui.radio_value(&mut m.flag, false, tr("Solo estructura"));
                                });
                                ui.end_row();
                            }
                            PromptKind::NewDatabase { .. } | PromptKind::EditDatabase { .. } if prompt_d == Dialect::Ms => {
                                ui.label(tr("Nombre de base de datos:"));
                                recorder::mark(|| "prompt:value".into(), ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(240.0)).rect);
                                ui.end_row();
                                ui.label(tr("Colación:"));
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut m.collation)
                                            .desired_width(200.0)
                                            .hint_text(theme::hint(tr("(predeterminada del servidor)"))),
                                    );
                                    ui.menu_button("⏷", |ui| {
                                        for c in [
                                            "Latin1_General_CI_AS",
                                            "Latin1_General_100_CI_AS_SC_UTF8",
                                            "Modern_Spanish_CI_AS",
                                            "SQL_Latin1_General_CP1_CI_AS",
                                            "Latin1_General_BIN2",
                                        ] {
                                            if ui.button(c).clicked() {
                                                m.collation = c.to_string();
                                                ui.close_menu();
                                            }
                                        }
                                    });
                                });
                                ui.end_row();
                            }
                            PromptKind::NewDatabase { .. } | PromptKind::EditDatabase { .. } if prompt_pg => {
                                ui.label(tr("Nombre de base de datos:"));
                                recorder::mark(|| "prompt:value".into(), ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(240.0)).rect);
                                ui.end_row();
                                if matches!(m.kind, PromptKind::NewDatabase { .. }) {
                                    ui.label(tr("Codificación:"));
                                    ComboBox::from_id_salt("prompt_pg_enc")
                                        .selected_text(m.charset.clone())
                                        .width(240.0)
                                        .show_ui(ui, |ui| {
                                            for e in ["UTF8", "LATIN1", "LATIN9", "WIN1252", "SQL_ASCII"] {
                                                ui.selectable_value(&mut m.charset, e.to_string(), e);
                                            }
                                        });
                                    ui.end_row();
                                } else {
                                    ui.label(tr("Codificación:"));
                                    ui.label(format!("{} · {}", m.charset, m.collation));
                                    ui.end_row();
                                }
                            }
                            PromptKind::NewDatabase { .. } | PromptKind::EditDatabase { .. } => {
                                if matches!(m.kind, PromptKind::NewDatabase { .. }) {
                                    ui.label(tr("Nombre de base de datos:"));
                                    recorder::mark(|| "prompt:value".into(), ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(240.0)).rect);
                                    ui.end_row();
                                }
                                ui.label(tr("Juego de caracteres:"));
                                ComboBox::from_id_salt("prompt_charset")
                                    .selected_text(if m.charset.is_empty() {
                                        tr("(predeterminado)").to_string()
                                    } else {
                                        m.charset.clone()
                                    })
                                    .width(240.0)
                                    .show_ui(ui, |ui| {
                                        for cs in [
                                            "utf8mb4", "utf8mb3", "utf8", "latin1", "ascii", "binary", "utf16",
                                            "utf32", "ucs2",
                                        ] {
                                            if ui.selectable_label(m.charset == cs, cs).clicked() {
                                                m.charset = cs.to_string();
                                                m.collation.clear();
                                            }
                                        }
                                    });
                                ui.end_row();
                                ui.label(tr("Colación:"));
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut m.collation)
                                            .desired_width(200.0)
                                            .hint_text(theme::hint(tr("(predeterminada)"))),
                                    );
                                    let cs = m.charset.clone();
                                    ui.menu_button("⏷", |ui| {
                                        if cs.is_empty() || cs == "binary" {
                                            ui.label(tr("Elige un juego de caracteres"));
                                        } else {
                                            for suffix in ["general_ci", "unicode_ci", "unicode_520_ci", "bin"] {
                                                let c = format!("{cs}_{suffix}");
                                                if ui.button(&c).clicked() {
                                                    m.collation = c;
                                                    ui.close_menu();
                                                }
                                            }
                                        }
                                    });
                                });
                                ui.end_row();
                            }
                            PromptKind::RunSqlFile { db, .. } => {
                                ui.label(tr("Archivo .sql:"));
                                ui.horizontal(|ui| {
                                    recorder::mark(
                                        || "prompt:value".into(),
                                        ui.add(
                                            egui::TextEdit::singleline(&mut m.value)
                                                .desired_width(300.0)
                                                .hint_text(theme::hint(tr("Pulse «Examinar...» para elegir el archivo"))),
                                        )
                                        .rect,
                                    );
                                    if ui.button(tr("Examinar...")).clicked() {
                                        prompt_pick = Some(PickRequest::open(
                                            FileTarget::Prompt,
                                            tr("Elegir archivo SQL"),
                                            vec![(tr("SQL (*.sql)"), &["sql"][..]), (tr("Todos"), &["*"][..])],
                                            &m.value,
                                        ));
                                    }
                                });
                                ui.end_row();
                                ui.label("");
                                ui.label(
                                    RichText::new(match db {
                                        Some(d) => tf!("Se ejecutará en `{}`.", d),
                                        None => tr("Se ejecutará en la conexión (sin base de datos activa).").to_string(),
                                    })
                                    .size(11.5)
                                    .color(theme::TEXT_MUTED()),
                                );
                                ui.end_row();
                            }
                            PromptKind::SaveQuery { .. }
                            | PromptKind::RenameQuery { .. }
                            | PromptKind::RenameBackup { .. }
                            | PromptKind::ExportQuery { .. } => {}
                            PromptKind::DumpSql { .. } => {
                                ui.label(tr("Guardar en:"));
                                ui.horizontal(|ui| {
                                    recorder::mark(|| "prompt:value".into(), ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(300.0)).rect);
                                    if ui.button(tr("Examinar...")).clicked() {
                                        prompt_pick = Some(PickRequest::save(
                                            FileTarget::Prompt,
                                            tr("Guardar volcado SQL"),
                                            vec![(tr("SQL (*.sql)"), &["sql"][..])],
                                            &m.value,
                                        ));
                                    }
                                });
                                ui.end_row();
                                ui.label(tr("Contenido:"));
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut m.flag, true, tr("Estructura y datos"));
                                    ui.radio_value(&mut m.flag, false, tr("Solo estructura"));
                                });
                                ui.end_row();
                            }
                        }
                    });
                    if let Some(r) = dialog_buttons(ui, tr("Aceptar")) {
                        prompt_result = Some(r);
                    }
                    if ui.input(|i| i.key_pressed(Key::Escape)) {
                        prompt_result = Some(false);
                    }
                });
            if !open {
                prompt_result = Some(false);
            }
        }
        if let Some(req) = prompt_pick {
            self.pick_file(ctx, req);
        }
        if let Some(ok) = prompt_result {
            if let Some(m) = self.prompt.take() {
                if ok {
                    self.run_prompt(ctx, m);
                }
            }
        }

        self.ui_wizards(ctx);

        // About Modal
        if self.show_shortcuts {
            self.ui_shortcuts_window(ctx);
        }
        if self.show_about {
            let mut open = true;
            egui::Window::new(tr("Acerca de navicraft"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(RichText::new("navicraft").strong().size(15.0));
                    ui.label(tr("Cliente nativo ligero en Rust para MySQL, MariaDB y PostgreSQL."));
                    ui.label(tr("Soporte para túnel SSH nativo (~/.ssh/config, claves PK y known_hosts)."));
                    ui.add_space(6.0);
                    if ui.button(tr("Cerrar")).clicked() {
                        self.show_about = false;
                    }
                });
            if !open {
                self.show_about = false;
            }
        }
    }

    /// Ayuda → Atajos de teclado y ratón.
    fn ui_shortcuts_window(&mut self, ctx: &egui::Context) {
        let keyboard: &[(&str, &[(&str, &str)])] = &[
            (
                n_("General"),
                &[
                    ("Ctrl+Q", n_("Nueva consulta")),
                    ("Ctrl+S", n_("Guardar (datos, diseño, consulta, objeto o usuario)")),
                    ("Ctrl+W", n_("Cerrar la pestaña")),
                    ("Ctrl+Shift+W", n_("Cerrar todas las pestañas")),
                    ("Ctrl+Shift+T", n_("Cerrar la conexión activa")),
                    ("F5", n_("Actualizar")),
                    ("F3", n_("Abrir / cerrar el panel doble")),
                    ("F6", n_("Cambiar de panel (panel doble)")),
                    ("F1", n_("Esta lista de atajos")),
                ],
            ),
            (
                n_("Lista de objetos"),
                &[
                    ("Enter", n_("Abrir la tabla / el objeto")),
                    ("Ctrl+N", n_("Nueva tabla")),
                    ("Ctrl+D", n_("Diseñar la tabla / el objeto")),
                    (n_("Supr"), n_("Eliminar")),
                    ("F2", n_("Renombrar")),
                    ("Ctrl+C", n_("Copiar las tablas seleccionadas")),
                    ("Ctrl+V", n_("Pegar las tablas copiadas (estructura y datos)")),
                    ("Ctrl+A", n_("Seleccionar todas las tablas")),
                    ("Ctrl+F", n_("Filtrar objetos")),
                    (n_("↑ ↓ RePág AvPág Inicio Fin"), n_("Moverse por la lista")),
                    (n_("Letras"), n_("Saltar a la tabla que empieza así (Retroceso borra, Esc olvida)")),
                ],
            ),
            (
                n_("Editor SQL"),
                &[
                    ("Ctrl+R / Ctrl+Enter", n_("Ejecutar")),
                    (n_("↑ ↓ RePág AvPág"), n_("Moverse por las sugerencias")),
                    ("Enter / Tab", n_("Aceptar la sugerencia")),
                    (n_("Esc"), n_("Cerrar las sugerencias")),
                ],
            ),
            (
                n_("Cuadrícula de datos"),
                &[
                    (n_("Flechas"), n_("Mover el cursor")),
                    (n_("Shift+flechas"), n_("Extender la selección")),
                    (n_("Ctrl+flechas"), n_("Ir al borde de los datos")),
                    (n_("Inicio / Fin"), n_("Primera / última columna")),
                    (n_("Ctrl+Inicio / Ctrl+Fin"), n_("Primera / última celda")),
                    (n_("RePág / AvPág"), n_("Página arriba / abajo")),
                    ("Tab / Shift+Tab", n_("Celda siguiente / anterior")),
                    ("F2 / Enter", n_("Editar la celda")),
                    (n_("Tab / ↑ / ↓ (editando)"), n_("Guardar el valor y moverse")),
                    (n_("Esc"), n_("Cancelar la edición / quitar la selección")),
                    ("Ctrl+A", n_("Seleccionar todo")),
                    ("Ctrl+C / Ctrl+V", n_("Copiar / pegar valores")),
                    ("Ctrl+S", n_("Aplicar los cambios")),
                ],
            ),
        ];
        let mouse: &[(&str, &str)] = &[
            (n_("Doble clic en una conexión"), n_("Abrir la conexión / desplegarla")),
            (n_("Shift+doble clic en una conexión"), n_("Abrir la conexión en modo Solo lectura")),
            (n_("Doble clic en una base de datos"), n_("Abrir la base de datos")),
            (n_("Doble clic en una tabla"), n_("Abrir la tabla")),
            (n_("Ctrl+clic"), n_("Añadir o quitar de la selección")),
            (n_("Shift+clic"), n_("Seleccionar el rango desde la última tabla")),
            (n_("Ctrl+Shift+clic"), n_("Añadir el rango a la selección")),
            (n_("Clic derecho"), n_("Menú contextual")),
            (n_("Clic central en una pestaña"), n_("Cerrar la pestaña")),
            (n_("Clic en un título de columna"), n_("Ordenar por esa columna")),
            (n_("Arrastrar el borde de un título"), n_("Cambiar el ancho de la columna")),
            (n_("Doble clic en el borde de un título"), n_("Ancho automático de la columna")),
            (n_("Doble clic en una celda"), n_("Editar la celda")),
            (n_("Doble clic en un separador"), n_("Volver a la altura por defecto")),
        ];
        let mut open = true;
        let mut close = false;
        egui::Window::new(tr("Atajos de teclado y ratón"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size(Vec2::new(620.0, 560.0))
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let row = |ui: &mut egui::Ui, keys: &'static str, what: &'static str| {
                    Frame::none()
                        .fill(theme::BG_HEADER())
                        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
                        .rounding(3.0)
                        .inner_margin(Margin::symmetric(6.0, 1.0))
                        .show(ui, |ui| {
                            ui.label(RichText::new(tr(keys)).monospace().size(11.5));
                        });
                    ui.label(RichText::new(tr(what)).size(12.0));
                    ui.end_row();
                };
                ScrollArea::vertical().max_height(ui.ctx().screen_rect().height() * 0.7).show(ui, |ui| {
                    ui.label(RichText::new(tr("Teclado")).strong().size(14.0));
                    for (title, items) in keyboard {
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr(title)).strong().color(theme::ACCENT_BLUE()));
                        egui::Grid::new(("shortcuts", *title)).num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
                            for (k, w) in *items {
                                row(ui, k, w);
                            }
                        });
                    }
                    ui.add_space(10.0);
                    ui.separator();
                    ui.label(RichText::new(tr("Teclado + ratón")).strong().size(14.0));
                    ui.add_space(4.0);
                    egui::Grid::new("shortcuts_mouse").num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
                        for (k, w) in mouse {
                            row(ui, k, w);
                        }
                    });
                });
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("Cerrar")).clicked() {
                        close = true;
                    }
                });
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    close = true;
                }
            });
        if !open || close {
            self.show_shortcuts = false;
        }
    }

    /// Opens at start the connections marked "Conexión automática".
    fn auto_connect(&mut self, ctx: &egui::Context) {
        if self.auto_connected {
            return;
        }
        self.auto_connected = true;
        if self.demo.is_some() || self.screenshot_path.is_some() || self.recorder.is_some() {
            return;
        }
        let ids: Vec<String> = self.connections.iter().filter(|c| c.auto_connect).map(|c| c.id.clone()).collect();
        for id in ids {
            self.start_connect(ctx, &id);
        }
    }

    /// "Mantener el Intervalo": pings the open connections that ask for it,
    /// so the server, a firewall or the SSH tunnel don't drop them while idle.
    fn keepalive_tick(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let mut next: Option<f64> = None;
        let due: Vec<(String, Pool)> = self
            .active
            .iter()
            .filter_map(|(id, st)| {
                let secs = self.connections.iter().find(|c| &c.id == id)?.keepalive()? as f64;
                let last = *self.last_ping.get(id).unwrap_or(&now);
                let left = secs - (now - last);
                if left <= 0.0 {
                    next = Some(next.map_or(secs, |n: f64| n.min(secs)));
                    Some((id.clone(), st.conn.pool.clone()))
                } else {
                    next = Some(next.map_or(left, |n: f64| n.min(left)));
                    None
                }
            })
            .collect();
        for id in self.active.keys() {
            self.last_ping.entry(id.clone()).or_insert(now);
        }
        for (id, pool) in due {
            self.last_ping.insert(id, now);
            std::thread::spawn(move || {
                let _ = db::ping(&pool);
            });
        }
        if let Some(n) = next {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(n.max(1.0)));
        }
    }

    fn run_prompt(&mut self, ctx: &egui::Context, m: PromptModal) {
        let value = m.value.trim().to_string();
        let charset_sql = |cs: &str, col: &str| {
            let mut out = String::new();
            if !cs.trim().is_empty() {
                out.push_str(&format!(" CHARACTER SET {}", cs.trim()));
            }
            if !col.trim().is_empty() {
                out.push_str(&format!(" COLLATE {}", col.trim()));
            }
            out
        };
        match m.kind {
            PromptKind::SaveQuery { tab_id } => {
                if value.is_empty() {
                    return;
                }
                if let Some(WorkspaceTab::SqlQuery { saved_name, title, .. }) =
                    self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                {
                    *saved_name = Some(value.clone());
                    *title = value.clone();
                }
                self.save_query_tab(tab_id, false);
            }
            PromptKind::RenameQuery { conn_id, db, name } => {
                if value.is_empty() || value == name {
                    return;
                }
                match models::rename_saved_query(&conn_id, &db, &name, &value) {
                    Ok(()) => {
                        for t in self.tabs.iter_mut() {
                            if let WorkspaceTab::SqlQuery { saved_name: Some(sn), title, conn_id: Some(c), db: Some(d), .. } = t {
                                if *sn == name && *c == conn_id && *d == db {
                                    *sn = value.clone();
                                    *title = value.clone();
                                }
                            }
                        }
                        self.selected_object = Some(value.clone());
                        self.refresh_saved_queries(&conn_id, &db);
                        self.set_status(tf!("Consulta renombrada a «{}».", value), false);
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            PromptKind::RenameBackup { conn_id, db, path } => {
                if value.is_empty() {
                    return;
                }
                match crate::backup::rename(&path, &value) {
                    Ok(name) => {
                        self.refresh_backups(&conn_id, &db);
                        self.set_status(tf!("Copia de seguridad renombrada a «{}».", name), false);
                        self.selected_object = Some(name);
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            PromptKind::ExportQuery { conn_id, db, name } => {
                if value.is_empty() {
                    self.set_status(tr("Indica el archivo de destino."), true);
                    return;
                }
                let mut path = PathBuf::from(&value);
                if path.extension().is_none() {
                    path.set_extension("sql");
                }
                let res = models::read_saved_query(&conn_id, &db, &name).and_then(|sql| {
                    let use_db = m.flag && !db.is_empty() && self.dialect_of(&conn_id) == Dialect::My;
                    let script = query_script(&name, &db, &sql, use_db);
                    std::fs::write(&path, script).map_err(|e| tf!("No se pudo escribir {}: {}", path.display(), e))
                });
                match res {
                    Ok(()) => self.set_status(tf!("Consulta «{}» exportada a {}", name, path.display()), false),
                    Err(e) => self.set_status(e, true),
                }
            }
            PromptKind::RenameTable { conn_id, db, table } => {
                if value.is_empty() || value == table {
                    return;
                }
                let d = self.dialect_of(&conn_id);
                let sql = if d.has_schemas() {
                    let short = value.rsplit('.').next().unwrap_or(&value).to_string();
                    let schema = table.split_once('.').map(|(s, _)| format!("{s}."));
                    self.selected_object = Some(format!("{}{short}", schema.unwrap_or_default()));
                    if d == Dialect::Ms {
                        // sp_rename takes the old name qualified and the new one bare.
                        format!("EXEC sp_rename {}, {}", d.lit(Some(&d.table("", &table))), d.lit(Some(&short)))
                    } else {
                        format!("ALTER TABLE {} RENAME TO {}", d.table(&db, &table), d.q(&short))
                    }
                } else {
                    self.selected_object = Some(value.clone());
                    format!("RENAME TABLE {} TO {}", d.table(&db, &table), d.table(&db, &value))
                };
                self.run_sql_job(
                    ctx,
                    &conn_id,
                    Some(db.clone()),
                    vec![sql],
                    tf!("`{}` renombrada a `{}`.", table, value),
                    AfterJob::Objects(conn_id.clone(), db),
                );
            }
            PromptKind::DuplicateTable { conn_id, db, table } => {
                if value.is_empty() {
                    return;
                }
                let d = self.dialect_of(&conn_id);
                let value = match table.split_once('.') {
                    Some((schema, _)) if d.has_schemas() && !value.contains('.') => format!("{schema}.{value}"),
                    _ => value,
                };
                let (src, dst) = (d.table(&db, &table), d.table(&db, &value));
                if d == Dialect::Ms {
                    // SELECT INTO copies columns, types and IDENTITY (not keys or indexes).
                    let filter = if m.flag { "" } else { " WHERE 1 = 0" };
                    self.run_sql_job(
                        ctx,
                        &conn_id,
                        Some(db.clone()),
                        vec![format!("SELECT * INTO {dst} FROM {src}{filter}")],
                        tf!("Tabla `{}` duplicada como `{}` (sin claves ni índices).", table, value),
                        AfterJob::Objects(conn_id.clone(), db),
                    );
                    return;
                }
                let mut stmts = if d == Dialect::Pg {
                    vec![format!("CREATE TABLE {dst} (LIKE {src} INCLUDING ALL)")]
                } else {
                    vec![format!("CREATE TABLE {dst} LIKE {src}")]
                };
                if m.flag {
                    stmts.push(if d == Dialect::Pg {
                        format!("INSERT INTO {dst} OVERRIDING SYSTEM VALUE SELECT * FROM {src}")
                    } else {
                        format!("INSERT INTO {dst} SELECT * FROM {src}")
                    });
                }
                self.run_sql_job(
                    ctx,
                    &conn_id,
                    Some(db.clone()),
                    stmts,
                    tf!("Tabla `{}` duplicada como `{}`.", table, value),
                    AfterJob::Objects(conn_id.clone(), db),
                );
            }
            PromptKind::NewDatabase { conn_id } => {
                if value.is_empty() {
                    return;
                }
                let d = self.dialect_of(&conn_id);
                let sql = if d == Dialect::Ms {
                    match ms_collation(&m.collation) {
                        Ok(c) => format!("CREATE DATABASE {}{c}", d.q(&value)),
                        Err(e) => return self.set_status(e, true),
                    }
                } else if d == Dialect::Pg {
                    if m.charset.trim().is_empty() {
                        format!("CREATE DATABASE {}", d.q(&value))
                    } else {
                        format!(
                            "CREATE DATABASE {} ENCODING {} TEMPLATE template0",
                            d.q(&value),
                            d.lit(Some(m.charset.trim()))
                        )
                    }
                } else {
                    format!("CREATE DATABASE {}{}", d.q(&value), charset_sql(&m.charset, &m.collation))
                };
                self.run_sql_job(
                    ctx,
                    &conn_id,
                    None,
                    vec![sql],
                    tf!("Base de datos `{}` creada.", value),
                    AfterJob::Databases(conn_id.clone()),
                );
            }
            PromptKind::EditDatabase { conn_id, db } => {
                let d = self.dialect_of(&conn_id);
                if d == Dialect::Ms {
                    let mut stmts = Vec::new();
                    let target = if value.is_empty() { db.clone() } else { value.clone() };
                    if target != db {
                        stmts.push(format!("ALTER DATABASE {} MODIFY NAME = {}", d.q(&db), d.q(&target)));
                    }
                    if m.collation.trim() != m.charset.trim() {
                        match ms_collation(&m.collation) {
                            Ok(c) if !c.is_empty() => stmts.push(format!("ALTER DATABASE {}{c}", d.q(&target))),
                            Ok(_) => {}
                            Err(e) => return self.set_status(e, true),
                        }
                    }
                    if stmts.is_empty() {
                        return;
                    }
                    if let Some(p) = self.pool_of(&conn_id) {
                        db::forget_db(&p, &db);
                    }
                    self.run_sql_job(
                        ctx,
                        &conn_id,
                        None,
                        stmts,
                        tf!("Base de datos «{}» actualizada.", target),
                        AfterJob::Databases(conn_id.clone()),
                    );
                    return;
                }
                if d == Dialect::Pg {
                    if value.is_empty() || value == db {
                        return;
                    }
                    if let Some(p) = self.pool_of(&conn_id) {
                        db::forget_db(&p, &db);
                    }
                    self.run_sql_job(
                        ctx,
                        &conn_id,
                        None,
                        vec![format!("ALTER DATABASE {} RENAME TO {}", d.q(&db), d.q(&value))],
                        tf!("Base de datos «{}» renombrada a «{}».", db, value),
                        AfterJob::Databases(conn_id.clone()),
                    );
                    return;
                }
                let opts = charset_sql(&m.charset, &m.collation);
                if opts.is_empty() {
                    return;
                }
                self.run_sql_job(
                    ctx,
                    &conn_id,
                    None,
                    vec![format!("ALTER DATABASE {}{opts}", d.q(&db))],
                    tf!("Base de datos `{}` actualizada.", db),
                    AfterJob::Nothing,
                );
            }
            PromptKind::RunSqlFile { conn_id, db } => {
                if value.is_empty() || self.deny_ro(&conn_id) {
                    return;
                }
                let Some(pool) = self.pool_of(&conn_id) else { return };
                self.set_status(tr("Ejecutando archivo SQL..."), false);
                let db_run = db.clone();
                self.spawn_task(
                    ctx,
                    move || {
                        let sql = std::fs::read_to_string(&value)
                            .map_err(|e| tf!("No se pudo leer {}: {}", value, e))?;
                        let res = db::execute_sql(&pool, db_run.as_deref(), &sql);
                        if res.is_error {
                            Err(res.message)
                        } else {
                            Ok(tf!("Archivo ejecutado: {}", res.message))
                        }
                    },
                    move |app, ctx, res: Result<String, String>| match res {
                        Ok(msg) => {
                            app.set_status(msg, false);
                            match db {
                                Some(d) => app.start_load_objects(ctx, &conn_id, &d),
                                None => app.reload_databases(ctx, &conn_id),
                            }
                        }
                        Err(e) => app.set_status(e, true),
                    },
                );
            }
            PromptKind::DumpSql { conn_id, db, tables } => {
                if value.is_empty() {
                    return;
                }
                let Some(pool) = self.pool_of(&conn_id) else { return };
                let ask = matches!(pool, Pool::My(_));
                let d = DumpOptionsDialog {
                    conn_id,
                    db,
                    tables,
                    with_data: m.flag,
                    path: value,
                    opts: if ask { self.settings.dump.clone() } else { Default::default() },
                };
                // The extras are MySQL/MariaDB's: the other engines have their own dump.
                if ask {
                    self.dump_options = Some(d);
                } else {
                    self.start_dump(ctx, d);
                }
            }
        }
    }

    fn start_dump(&mut self, ctx: &egui::Context, d: DumpOptionsDialog) {
        let Some(pool) = self.pool_of(&d.conn_id) else { return };
        if self.dump_run.as_ref().is_some_and(|d| d.done.is_none()) {
            self.set_status(tr("Ya hay un volcado en curso."), true);
            return;
        }
        self.set_status(tr("Generando volcado SQL..."), false);
        let DumpOptionsDialog { conn_id, db, tables, with_data, path: value, opts } = d;
        let source = Self::dump_source(&self.connections, &self.active, &conn_id);
        let progress = std::sync::Arc::new(crate::export::Progress::default());
        progress.start();
        self.dump_run = Some(DumpRun {
            server: source.server.clone(),
            db: db.clone(),
            path: std::path::PathBuf::from(&value),
            progress: progress.clone(),
            done: None,
        });
        self.spawn_task(
            ctx,
            move || {
                let path = std::path::Path::new(&value);
                let r = db::dump_sql(&pool, &db, tables.as_deref(), with_data, path, &source, &opts, &progress);
                progress.stop();
                r
            },
            |app, _ctx, res| {
                if let Some(d) = app.dump_run.as_mut() {
                    d.done = Some(res.clone());
                }
                match res {
                    Ok(msg) => app.set_status(msg, false),
                    Err(e) => app.set_status(e, true),
                }
            },
        );
    }

    /// Applies theme and DPI settings when they change (live, no restart needed).
    fn apply_settings(&mut self, ctx: &egui::Context) {
        if self.applied_settings.as_ref() == Some(&self.settings) {
            return;
        }
        let (zoom, font) = self.settings.zoom_and_font();
        crate::i18n::set_lang(crate::i18n::resolve(&self.settings.language));
        theme::set_dark(self.settings.dark);
        theme::apply_desktop_theme(ctx, font);
        if (ctx.zoom_factor() - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
        }
        self.applied_settings = Some(self.settings.clone());
    }

    /// Remembers the text field the Editar menu acts on, and runs a queued text command.
    fn track_text_focus(&mut self, ctx: &egui::Context) {
        if let Some((id, cmd)) = self.pending_text_cmd.take() {
            ctx.memory_mut(|m| m.request_focus(id));
            let ev = match cmd {
                TextCmd::Copy => Some(egui::Event::Copy),
                TextCmd::SelectAll => Some(egui::Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }),
                TextCmd::Paste => arboard::Clipboard::new()
                    .ok()
                    .and_then(|mut c| c.get_text().ok())
                    .map(egui::Event::Paste),
            };
            if let Some(ev) = ev {
                ctx.input_mut(|i| i.events.push(ev));
            }
        }
        let focused = ctx
            .memory(|m| m.focused())
            .filter(|id| egui::TextEdit::load_state(ctx, *id).is_some());
        if focused.is_some() {
            self.edit_text_target = focused;
        } else if !self.menu_was_open && ctx.input(|i| i.pointer.any_pressed()) {
            self.edit_text_target = None;
        }
        self.menu_was_open = false;
    }

    fn close_active_tab(&mut self) {
        self.remove_tab(self.active_tab_idx);
    }

    /// Closes every tab of the panel in use (in double panel mode the other
    /// panel keeps its tabs).
    fn close_all_tabs(&mut self) {
        let others: HashSet<usize> = (0..self.tabs.len())
            .filter(|&i| !self.tab_on_this_side(i))
            .map(|i| self.tabs[i].key_id())
            .collect();
        self.tabs.retain(|t| matches!(t, WorkspaceTab::Objects) || others.contains(&t.key_id()));
        self.active_tab_idx = 0;
    }

    /// Opens a .sql file in a new query tab and adds it to "Abrir Reciente".
    fn open_sql_file(&mut self, path: &str) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let sql = String::from_utf8_lossy(&bytes).to_string();
                self.open_new_query_tab(Some(sql));
                let name = std::path::Path::new(path)
                    .file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.to_string());
                if let Some(WorkspaceTab::SqlQuery { title, .. }) = self.tabs.last_mut() {
                    *title = name.clone();
                }
                self.settings.add_recent(path);
                let _ = settings::save(&self.settings);
                self.set_status(tf!("Archivo abierto: {}", name), false);
            }
            Err(e) => {
                self.settings.recent_files.retain(|p| p != path);
                let _ = settings::save(&self.settings);
                self.set_status(tf!("No se pudo abrir {}: {}", path, e), true);
            }
        }
    }

    fn import_cnx_file(&mut self, path: &str) {
        let text = match std::fs::read(path) {
            Ok(b) => String::from_utf8_lossy(&b).to_string(),
            Err(e) => {
                self.set_status(tf!("No se pudo leer {}: {}", path, e), true);
                return;
            }
        };
        match crate::cnx::import(&text) {
            Ok(res) => {
                let (mut added, mut replaced) = (0, 0);
                for mut c in res.conns {
                    if let Some(old) = self
                        .connections
                        .iter_mut()
                        .find(|o| o.display_name().eq_ignore_ascii_case(c.display_name()))
                    {
                        c.id = old.id.clone();
                        *old = c;
                        replaced += 1;
                    } else {
                        self.connections.push(c);
                        added += 1;
                    }
                }
                let mut msg = tf!("Conexiones importadas: {} nuevas, {} actualizadas", added, replaced);
                if res.skipped > 0 {
                    msg.push_str(&tf!(", {} omitidas (tipo no soportado)", res.skipped));
                }
                if res.bad_passwords > 0 {
                    msg.push_str(&tf!(", {} sin contraseña (no se pudo descifrar)", res.bad_passwords));
                }
                match models::save_connections(&self.connections) {
                    Ok(()) => self.set_status(msg, false),
                    Err(e) => self.set_status(e, true),
                }
            }
            Err(e) => self.set_status(e, true),
        }
    }

    fn export_cnx_file(&mut self, path: &str, ids: &[String], with_passwords: bool) -> bool {
        let mut path = path.trim().to_string();
        if path.is_empty() {
            self.set_status(tr("Indica el archivo de destino."), true);
            return false;
        }
        if !path.to_ascii_lowercase().ends_with(".ncx") {
            path.push_str(".ncx");
        }
        let list: Vec<ConnectionConfig> = self
            .connections
            .iter()
            .filter(|c| ids.contains(&c.id))
            .cloned()
            .collect();
        let xml = crate::cnx::export(&list, with_passwords);
        match std::fs::write(&path, xml) {
            Ok(()) => {
                self.set_status(tf!("{} conexiones exportadas a {}", list.len(), path), false);
                true
            }
            Err(e) => {
                self.set_status(tf!("No se pudo guardar {}: {}", path, e), true);
                false
            }
        }
    }

    /// Opens "Exportar a SQL" on the database in use: `only_kind` preselects
    /// one category, `only_name` one object; neither selects everything.
    fn open_obj_sql_export(&mut self, only_kind: Option<ObjectKind>, only_name: Option<String>) {
        let (Some(cid), Some(dbn)) = (self.selected_conn_id.clone(), self.selected_db.clone()) else {
            return;
        };
        let pg = self.dialect_of(&cid) == Dialect::Pg;
        let Some(o) = self.current_db_objects() else {
            self.set_status(tr("Abre la base de datos para exportar sus objetos."), true);
            return;
        };
        let mut items: Vec<ObjSqlItem> = Vec::new();
        for v in &o.views {
            items.push(ObjSqlItem { kind: "VIEW", name: v.name.clone(), detail: v.comment.clone(), on: false });
        }
        for r in &o.routines {
            let k = routine_kind(&r.routine_type);
            items.push(ObjSqlItem { kind: k, name: r.name.clone(), detail: r.data_type.clone(), on: false });
        }
        if !pg {
            for t in &o.triggers {
                items.push(ObjSqlItem {
                    kind: "TRIGGER",
                    name: t.name.clone(),
                    detail: format!("{} {} ON {}", t.timing, t.event, t.table),
                    on: false,
                });
            }
            for e in &o.events {
                items.push(ObjSqlItem { kind: "EVENT", name: e.name.clone(), detail: e.status.clone(), on: false });
            }
        }
        if items.is_empty() {
            self.set_status(tf!("`{}` no tiene vistas, funciones, triggers ni eventos.", dbn), true);
            return;
        }
        for it in &mut items {
            it.on = match (&only_name, only_kind) {
                (Some(n), _) => &it.name == n && only_kind.map_or(true, |k| obj_sql_group(it.kind) == k),
                (None, Some(k)) => obj_sql_group(it.kind) == k,
                (None, None) => true,
            };
        }
        let file = tf!("{}_objetos.sql", dbn.replace(['/', '\\', '.'], "_"));
        self.obj_sql_export = Some(ObjSqlExportDialog {
            conn_id: cid,
            db: dbn,
            pg,
            items,
            search: String::new(),
            path: dirs::home_dir()
                .map(|h| h.join(&file).display().to_string())
                .unwrap_or(file),
            opts: db::ObjScriptOptions { drop_first: true, strip_definer: false, strip_schema: true, delimiter: true },
            running: false,
            error: None,
        });
    }

    fn ui_obj_sql_export_dialog(&mut self, ctx: &egui::Context) {
        if self.obj_sql_export.is_none() {
            return;
        }
        let mut close = false;
        let mut go = false;
        let mut browse = false;
        let Some(dlg) = self.obj_sql_export.as_mut() else { return };
        let mut open = true;
        egui::Window::new(tr("Exportar objetos a SQL"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(560.0, 0.0))
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(tf!("Base de datos: {}", dlg.db))
                        .strong()
                        .size(12.5),
                );
                ui.add_space(2.0);
                let filter = dlg.search.trim().to_ascii_lowercase();
                Frame::none()
                    .fill(theme::BG_PANEL())
                    .stroke(Stroke::new(1.0, theme::BORDER_INPUT()))
                    .inner_margin(Margin::same(4.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt("obj_sql_export_list")
                            .max_height(320.0)
                            .min_scrolled_height(320.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for group in [ObjectKind::View, ObjectKind::Function, ObjectKind::Trigger, ObjectKind::Event] {
                                    let idx: Vec<usize> = (0..dlg.items.len())
                                        .filter(|&i| obj_sql_group(dlg.items[i].kind) == group)
                                        .collect();
                                    if idx.is_empty() {
                                        continue;
                                    }
                                    let n_on = idx.iter().filter(|&&i| dlg.items[i].on).count();
                                    let mut all = n_on == idx.len();
                                    ui.horizontal(|ui| {
                                        let resp = ui.add(
                                            egui::Checkbox::new(&mut all, "")
                                                .indeterminate(n_on > 0 && n_on < idx.len()),
                                        );
                                        if resp.changed() {
                                            for &i in &idx {
                                                dlg.items[i].on = all;
                                            }
                                        }
                                        let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
                                        icons::draw_category_icon(ui.painter(), group, r.center());
                                        ui.label(
                                            RichText::new(format!("{} ({n_on}/{})", group.plural_label(), idx.len()))
                                                .strong(),
                                        );
                                    });
                                    for &i in &idx {
                                        let it = &mut dlg.items[i];
                                        if !filter.is_empty() && !it.name.to_ascii_lowercase().contains(&filter) {
                                            continue;
                                        }
                                        ui.horizontal(|ui| {
                                            ui.add_space(22.0);
                                            ui.checkbox(&mut it.on, "");
                                            let (r, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
                                            if it.kind == "PROCEDURE" {
                                                icons::draw_procedure_icon(ui.painter(), r.center());
                                            } else {
                                                icons::draw_category_icon(ui.painter(), group, r.center());
                                            }
                                            ui.label(&it.name);
                                            if !it.detail.is_empty() {
                                                ui.label(RichText::new(&it.detail).size(11.0).color(theme::TEXT_MUTED()));
                                            }
                                        });
                                    }
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut dlg.search)
                                .hint_text(theme::hint(tr("Búsqueda")))
                                .desired_width(f32::INFINITY),
                        );
                    });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Seleccionar todo")).clicked() {
                        dlg.items.iter_mut().for_each(|i| i.on = true);
                    }
                    if ui.button(tr("No seleccionar nada")).clicked() {
                        dlg.items.iter_mut().for_each(|i| i.on = false);
                    }
                    let n = dlg.items.iter().filter(|i| i.on).count();
                    ui.label(RichText::new(tf!("{} seleccionado(s)", n)).color(theme::TEXT_MUTED()));
                });
                ui.add_space(4.0);
                if !dlg.pg {
                    ui.checkbox(&mut dlg.opts.strip_schema, tf!("Quitar el prefijo `{}`. (para ejecutar el script en otra base)", dlg.db));
                    ui.checkbox(&mut dlg.opts.drop_first, tr("DROP ... IF EXISTS antes de cada función, procedimiento, trigger y evento"));
                    ui.checkbox(&mut dlg.opts.delimiter, tr("Usar DELIMITER $$ en los cuerpos con ; (cliente mysql, NaviCraft)"));
                    ui.checkbox(&mut dlg.opts.strip_definer, tr("Quitar DEFINER= (los objetos quedan a nombre de quien ejecute el script)"));
                    ui.label(
                        RichText::new(tr("Las vistas se escriben como CREATE OR REPLACE VIEW, ordenadas según dependan unas de otras."))
                            .size(11.0)
                            .color(theme::TEXT_MUTED()),
                    );
                }
                ui.add_space(4.0);
                ui.label(tr("Guardar en:"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut dlg.path).desired_width(500.0));
                    if ui.button("...").clicked() {
                        browse = true;
                    }
                });
                if let Some(e) = &dlg.error {
                    ui.label(RichText::new(e).size(12.0).color(theme::rgb(168, 34, 34)));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 180.0) / 2.0);
                    let any = dlg.items.iter().any(|i| i.on);
                    if dlg.running {
                        ui.spinner();
                        ui.label(tr("Exportando..."));
                    } else {
                        if ui
                            .add_enabled(
                                any && !dlg.path.trim().is_empty(),
                                egui::Button::new(tr("Exportar")).min_size(Vec2::new(84.0, 26.0)),
                            )
                            .clicked()
                        {
                            go = true;
                        }
                        if ui.add(egui::Button::new(tr("Cancelar")).min_size(Vec2::new(84.0, 26.0))).clicked() {
                            close = true;
                        }
                    }
                });
            });
        if !open {
            close = true;
        }
        if browse {
            let start = dlg.path.clone();
            self.pick_file(
                ctx,
                PickRequest::save(FileTarget::ObjSqlExport, tr("Exportar objetos a SQL"), vec![(tr("SQL (*.sql)"), &["sql"][..])], &start),
            );
            return;
        }
        if close && !dlg.running {
            self.obj_sql_export = None;
            return;
        }
        if !go {
            return;
        }
        let Some(pool) = self.active.get(dlg.conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            dlg.error = Some(tr("La conexión no está abierta.").into());
            return;
        };
        let items: Vec<(&'static str, String)> =
            dlg.items.iter().filter(|i| i.on).map(|i| (i.kind, i.name.clone())).collect();
        let (db_s, path, opts) = (dlg.db.clone(), dlg.path.trim().to_string(), dlg.opts);
        dlg.running = true;
        dlg.error = None;
        self.spawn_task(
            ctx,
            move || {
                let (script, failed) = db::objects_sql_script(&pool, &db_s, &items, opts)?;
                std::fs::write(&path, script).map_err(|e| tf!("No se pudo guardar {}: {}", path, e))?;
                Ok::<_, String>((items.len(), failed, path))
            },
            move |app, _ctx, res| match res {
                Ok((n, failed, path)) => {
                    app.obj_sql_export = None;
                    if failed > 0 {
                        app.set_status(
                            tf!("{} objeto(s) exportados a {}; {} no se pudieron leer (ver comentarios ERROR en el archivo).", n, path, failed),
                            true,
                        );
                    } else {
                        app.set_status(tf!("{} objeto(s) exportados a {}", n, path), false);
                    }
                    app.settings.add_recent(&path);
                }
                Err(e) => {
                    if let Some(d) = app.obj_sql_export.as_mut() {
                        d.running = false;
                        d.error = Some(e);
                    }
                }
            },
        );
    }

    fn ui_export_cnx_dialog(&mut self, ctx: &egui::Context) {
        if self.export_cnx.is_none() {
            return;
        }
        let mut close = false;
        let mut go = false;
        let mut browse = false;
        if self.server_logos.is_none() {
            self.server_logos = Some(icons::ServerLogos::new(ctx));
        }
        let logos = self.server_logos.clone();
        let Some(dlg) = self.export_cnx.as_mut() else { return };
        egui::Window::new(tr("Exportar Conexiones"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(400.0, 0.0))
            .show(ctx, |ui| {
                ui.label(tr("Conexiones:"));
                Frame::none()
                    .fill(theme::BG_PANEL())
                    .stroke(Stroke::new(1.0, theme::BORDER_INPUT()))
                    .inner_margin(Margin::same(4.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let filter = dlg.search.trim().to_ascii_lowercase();
                        ScrollArea::vertical()
                            .id_salt("export_ncx_list")
                            .max_height(250.0)
                            .min_scrolled_height(250.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for (i, c) in self.connections.iter().enumerate() {
                                    if !filter.is_empty()
                                        && !c.display_name().to_ascii_lowercase().contains(&filter)
                                    {
                                        continue;
                                    }
                                    let Some(sel) = dlg.selected.get_mut(i) else { continue };
                                    ui.horizontal(|ui| {
                                        ui.checkbox(sel, "");
                                        let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
                                        let kind = if c.is_sqlserver() {
                                            ServerKind::SqlServer
                                        } else if c.is_postgres() {
                                            ServerKind::Postgres
                                        } else if c.server_kind == ServerKind::MariaDb {
                                            ServerKind::MariaDb
                                        } else {
                                            ServerKind::MySql
                                        };
                                        icons::draw_server_icon(ui.painter(), r.center(), true, kind, logos.as_ref());
                                        ui.label(c.display_name());
                                    });
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut dlg.search)
                                .hint_text(theme::hint(tr("Búsqueda")))
                                .desired_width(f32::INFINITY),
                        );
                    });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Seleccionar todo")).clicked() {
                        dlg.selected.iter_mut().for_each(|s| *s = true);
                    }
                    if ui.button(tr("No seleccionar nada")).clicked() {
                        dlg.selected.iter_mut().for_each(|s| *s = false);
                    }
                });
                ui.add_space(4.0);
                ui.label(tr("Exportar a:"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut dlg.path).desired_width(340.0));
                    if ui.button("...").clicked() {
                        browse = true;
                    }
                });
                ui.checkbox(&mut dlg.with_passwords, tr("Exportar Contraseña"))
                    .on_hover_text(tr("Incluye las contraseñas y frases de paso guardadas (cifradas) en el archivo"));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() - 180.0) / 2.0);
                    let any = dlg.selected.iter().any(|s| *s);
                    if ui
                        .add_enabled(any && !dlg.path.trim().is_empty(), egui::Button::new(tr("Aceptar")).min_size(Vec2::new(84.0, 26.0)))
                        .clicked()
                    {
                        go = true;
                    }
                    if ui.add(egui::Button::new(tr("Cancelar")).min_size(Vec2::new(84.0, 26.0))).clicked() {
                        close = true;
                    }
                });
            });
        if browse {
            let start = self.export_cnx.as_ref().map(|d| d.path.clone()).unwrap_or_default();
            self.pick_file(
                ctx,
                PickRequest::save(
                    FileTarget::CnxExport,
                    tr("Exportar Conexiones"),
                    vec![(tr("Conexiones (*.ncx)"), &["ncx"][..])],
                    &start,
                ),
            );
        }
        if go {
            let d = self.export_cnx.as_ref().unwrap();
            let ids: Vec<String> = self
                .connections
                .iter()
                .zip(d.selected.iter())
                .filter(|(_, s)| **s)
                .map(|(c, _)| c.id.clone())
                .collect();
            let (path, pw) = (d.path.clone(), d.with_passwords);
            if self.export_cnx_file(&path, &ids, pw) {
                self.export_cnx = None;
            }
        } else if close {
            self.export_cnx = None;
        }
    }

    fn ui_columns_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_columns_dialog {
            return;
        }
        let mut open = true;
        let mut changed = false;
        egui::Window::new(tr("Elegir Columnas"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(280.0, 0.0))
            .show(ctx, |ui| {
                ui.label(tr("Columnas visibles en la lista de objetos:"));
                ui.add_space(4.0);
                let mut name = true;
                ui.add_enabled(false, egui::Checkbox::new(&mut name, tr(OBJ_COLUMNS[0])));
                for i in 1..OBJ_COLUMNS.len() {
                    changed |= ui.checkbox(&mut self.settings.visible_cols[i], tr(OBJ_COLUMNS[i])).changed();
                }
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("Cerrar")).clicked() {
                        self.show_columns_dialog = false;
                    }
                    if ui.button(tr("Mostrar todas")).clicked() {
                        self.settings.visible_cols = [true; 7];
                        changed = true;
                    }
                });
            });
        if !open {
            self.show_columns_dialog = false;
        }
        if changed {
            let _ = settings::save(&self.settings);
        }
    }

    /// Herramientas → Opciones: only "General" (Tema) and "DPI alto" are active.
    fn ui_options_dialog(&mut self, ctx: &egui::Context) {
        let Some((snapshot, mut pct_edit)) =
            self.options_dialog.as_ref().map(|d| (d.snapshot.clone(), d.pct_edit))
        else {
            return;
        };
        let mut result: Option<bool> = None;
        let mut pick_folder = false;
        let mut open = true;
        egui::Window::new(tr("Opciones"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(640.0, 400.0))
            .frame(
                Frame::window(&ctx.style())
                    .inner_margin(Margin::ZERO)
                    .fill(theme::BG_WINDOW()),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                let total = Vec2::new(640.0, 400.0);
                let footer_h = 44.0;
                let body_h = total.y - footer_h;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    // Left: categories (only "General" is active).
                    Frame::none()
                        .fill(theme::BG_PANEL())
                        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
                        .show(ui, |ui| ui.vertical(|ui| {
                            ui.set_min_size(Vec2::new(170.0, body_h));
                            ui.set_max_width(170.0);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let items = [
                                tr("General"),
                                tr("Pestañas"),
                                tr("Finalización de código"),
                                tr("Editor"),
                                tr("Registros"),
                                tr("Recuperación automática"),
                                tr("Conectividad"),
                                tr("Entorno"),
                                tr("Avanzado"),
                            ];
                            for (i, it) in items.iter().enumerate() {
                                let (rect, resp) =
                                    ui.allocate_exact_size(Vec2::new(170.0, 24.0), Sense::hover());
                                let color = if i == 0 {
                                    ui.painter().rect_filled(rect, 0.0, theme::ACCENT_BLUE());
                                    Color32::WHITE
                                } else {
                                    theme::rgb(170, 170, 170)
                                };
                                ui.painter().text(
                                    Pos2::new(rect.left() + 8.0, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    *it,
                                    egui::FontId::proportional(13.0),
                                    color,
                                );
                                if i > 0 {
                                    resp.on_hover_text(tr("No disponible en esta versión"));
                                }
                            }
                        }));
                    // Right: settings.
                    Frame::none().inner_margin(Margin::symmetric(18.0, 14.0)).show(ui, |ui| ui.vertical(|ui| {
                        ui.set_min_size(Vec2::new(total.x - 170.0 - 36.0, body_h - 28.0));
                        ui.set_max_size(Vec2::new(total.x - 170.0 - 36.0, body_h - 28.0));
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let label_w = 150.0;
                        ui.label(RichText::new(tr("General")).strong());
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(Vec2::new(label_w, 22.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(label_w); ui.label(tr("Tema:")); });
                            ComboBox::from_id_salt("opt_theme")
                                .width(170.0)
                                .selected_text(if self.settings.dark { tr("Oscuro") } else { tr("Claro") })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.settings.dark, false, tr("Claro"));
                                    ui.selectable_value(&mut self.settings.dark, true, tr("Oscuro"));
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(Vec2::new(label_w, 22.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(label_w); ui.label(tr("Idioma:")); });
                            let system = crate::i18n::system_lang();
                            let auto_label = tf!("Automático (del sistema: {})", system.native_name());
                            let shown = match crate::i18n::Lang::from_code(&self.settings.language) {
                                Some(l) => l.native_name().to_string(),
                                None => auto_label.clone(),
                            };
                            ComboBox::from_id_salt("opt_language")
                                .width(170.0)
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.settings.language, "auto".to_string(), auto_label);
                                    for l in crate::i18n::Lang::ALL {
                                        ui.selectable_value(&mut self.settings.language, l.code().to_string(), l.native_name());
                                    }
                                });
                        });
                        ui.add_space(14.0);
                        ui.label(RichText::new(tr("DPI alto")).strong());
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(Vec2::new(label_w, 22.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(label_w); ui.label(tr("Método de escala:")); });
                            let cur = tr(SCALE_METHODS[(self.settings.scale_method as usize).min(2)]);
                            ComboBox::from_id_salt("opt_scale_method")
                                .width(170.0)
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    for (i, m) in SCALE_METHODS.iter().enumerate() {
                                        ui.selectable_value(&mut self.settings.scale_method, i as u8, tr(m));
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(Vec2::new(label_w, 22.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(label_w); ui.label(tr("Factor de escala:")); });
                            let enabled = self.settings.scale_method != 0;
                            ui.spacing_mut().slider_width = 200.0;
                            ui.visuals_mut().widgets.inactive.bg_fill = theme::BORDER_LIGHT();
                            let r = ui.add_enabled(
                                enabled,
                                egui::Slider::new(&mut pct_edit, SCALE_MIN..=SCALE_MAX)
                                    .step_by(SCALE_STEP as f64)
                                    .show_value(false),
                            );
                            // Mouse wheel over the slider: one step per notch.
                            let scrolling = enabled && scale_wheel(ui, &r, &mut pct_edit, egui::Id::new("options_scale_wheel"));
                            // Applied when the slider is released, so it doesn't jump under the pointer.
                            if !r.dragged() && !scrolling && pct_edit != self.settings.scale_pct {
                                self.settings.scale_pct = pct_edit;
                            }
                            ui.label(format!("{pct_edit}%"));
                        });
                        ui.label(
                            RichText::new(tr("Los cambios se aplican al instante."))
                                .size(11.0)
                                .color(theme::TEXT_MUTED()),
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr("Copias de seguridad")).strong());
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(Vec2::new(label_w, 22.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(label_w); ui.label(tr("Carpeta:")); });
                            let usual = crate::backup::default_root().display().to_string();
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.backup_dir)
                                    .desired_width(170.0)
                                    .hint_text(theme::hint(&usual)),
                            )
                            .on_hover_text(if self.settings.backup_dir.is_empty() { &usual } else { &self.settings.backup_dir });
                            pick_folder = ui.button(tr("Examinar...")).clicked();
                        });
                        ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                            if ui.button(tr("Predeterminado")).clicked() {
                                let d = AppSettings::default();
                                self.settings.dark = d.dark;
                                self.settings.language = d.language;
                                self.settings.scale_method = d.scale_method;
                                self.settings.scale_pct = d.scale_pct;
                                self.settings.backup_dir = d.backup_dir;
                                pct_edit = d.scale_pct;
                            }
                        });
                    }));
                });
                // Footer with the dialog buttons.
                Frame::none()
                    .fill(theme::BG_HEADER())
                    .stroke(Stroke::new(1.0, theme::BORDER_LIGHT()))
                    .inner_margin(Margin::symmetric(12.0, 8.0))
                    .show(ui, |ui| {
                        ui.set_min_width(total.x - 24.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add_sized([86.0, 26.0], egui::Button::new(tr("Cancelar"))).clicked() {
                                result = Some(false);
                            }
                            if ui.add_sized([86.0, 26.0], egui::Button::new(tr("Aceptar"))).clicked() {
                                result = Some(true);
                            }
                        });
                    });
            });
        if !open {
            result = Some(false);
        }
        if let Some(d) = self.options_dialog.as_mut() {
            d.pct_edit = pct_edit;
        }
        if pick_folder {
            let mut req = PickRequest::open(FileTarget::BackupDir, tr("Carpeta de las copias de seguridad"), vec![], &self.settings.backup_dir);
            req.folder = true;
            self.pick_file(ctx, req);
        }
        match result {
            Some(true) => {
                self.options_dialog = None;
                if self.settings.backup_dir != snapshot.backup_dir {
                    let open: Vec<(String, String)> =
                        self.active.iter().flat_map(|(c, s)| s.objects_by_db.keys().map(|d| (c.clone(), d.clone()))).collect();
                    for (c, d) in open.iter().filter(|(c, _)| self.dialect_of(c) == Dialect::My).cloned().collect::<Vec<_>>() {
                        self.refresh_backups(&c, &d);
                    }
                }
                match settings::save(&self.settings) {
                    Ok(()) => self.set_status(tr("Opciones guardadas."), false),
                    Err(e) => self.set_status(e, true),
                }
            }
            Some(false) => {
                self.options_dialog = None;
                self.settings.dark = snapshot.dark;
                self.settings.language = snapshot.language;
                self.settings.scale_method = snapshot.scale_method;
                self.settings.scale_pct = snapshot.scale_pct;
                self.settings.backup_dir = snapshot.backup_dir;
            }
            None => {}
        }
    }

    /// A dialog is open over the main window: it gets the keyboard.
    fn modal_open(&self) -> bool {
        self.connection_dialog.is_some()
            || self.prompt.is_some()
            || self.confirm.is_some()
            || self.import_wizard.is_some()
            || self.export_wizard.is_some()
            || self.dump_options.is_some()
            || self.dump_run.is_some()
            || self.backup_dialog.is_some()
            || self.transfer_dialog.is_some()
            || self.options_dialog.is_some()
            || self.export_cnx.is_some()
            || self.obj_sql_export.is_some()
    }

    /// Ctrl+Shift+T: closes the connection of the tab in use; on "Objetos",
    /// the one selected in the tree.
    fn close_active_connection(&mut self) {
        let idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
        let from_tab = match self.tabs.get(idx) {
            Some(WorkspaceTab::TableData { conn_id, .. })
            | Some(WorkspaceTab::TableDesign { conn_id, .. })
            | Some(WorkspaceTab::ObjectEditor { conn_id, .. }) => Some(conn_id.clone()),
            Some(WorkspaceTab::SqlQuery { conn_id, .. }) => conn_id.clone(),
            _ => None,
        };
        let target = from_tab
            .filter(|c| self.active.contains_key(c))
            .or_else(|| self.selected_conn_id.clone().filter(|c| self.active.contains_key(c)));
        match target {
            Some(cid) => {
                let name = self
                    .connections
                    .iter()
                    .find(|c| c.id == cid)
                    .map(|c| c.display_name().to_string())
                    .unwrap_or_default();
                self.close_conn(&cid);
                self.set_status(tf!("Conexión «{}» cerrada.", name), false);
            }
            None => self.set_status(tr("No hay una conexión abierta para cerrar."), true),
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.modal_open() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        if ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::W)) {
            self.close_all_tabs();
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::T)) {
            self.close_active_connection();
            return;
        }
        let (f5, ctrl_s, ctrl_q, ctrl_w, ctrl_n, ctrl_d, del, f2) = ctx.input(|i| {
            let ctrl = i.modifiers.command;
            (
                i.key_pressed(Key::F5),
                ctrl && i.key_pressed(Key::S),
                ctrl && i.key_pressed(Key::Q),
                ctrl && i.key_pressed(Key::W),
                ctrl && i.key_pressed(Key::N),
                ctrl && i.key_pressed(Key::D),
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::F2),
            )
        });
        let idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
        let tab_id = self.tabs[idx].key_id();
        let on_objects = idx == 0;

        if ctx.input(|i| i.key_pressed(Key::F1)) {
            self.show_shortcuts = true;
        }
        // Without an open connection only closing the double panel is allowed.
        let any_open = !self.active.is_empty();
        if ctx.input(|i| i.key_pressed(Key::F3)) {
            if any_open || self.dual_pane {
                self.toggle_dual_pane();
            } else {
                self.set_status(tr("Abre una conexión para usar esta función."), true);
            }
        }
        if ctx.input(|i| i.key_pressed(Key::F6)) && self.dual_pane {
            self.switch_pane();
        }
        if on_objects && ctx.input(|i| i.modifiers.command && i.key_pressed(Key::F)) {
            self.show_object_search = true;
            self.focus_object_search = true;
            self.type_ahead.clear();
        }

        if ctrl_q {
            if any_open {
                self.open_new_query_tab(None);
            } else {
                self.set_status(tr("Abre una conexión para usar esta función."), true);
            }
        }
        if ctrl_w && idx > 0 {
            self.remove_tab(idx);
            return;
        }
        if ctrl_s {
            match self.tabs[idx] {
                WorkspaceTab::TableData { .. } => self.save_data_tab(ctx, tab_id),
                WorkspaceTab::TableDesign { .. } => self.save_design_tab(ctx, tab_id),
                WorkspaceTab::SqlQuery { .. } => self.save_query_tab(tab_id, false),
                WorkspaceTab::ObjectEditor { .. } => self.save_object_editor(ctx, tab_id),
                WorkspaceTab::Account { .. } => self.save_account_tab(ctx, tab_id),
                _ => {}
            }
        }
        if f5 {
            match self.tabs[idx] {
                WorkspaceTab::Objects if self.active_kind == ObjectKind::User => {
                    self.handle_obj_action(ctx, ObjAction::RefreshAccounts)
                }
                WorkspaceTab::Objects => self.handle_obj_action(ctx, ObjAction::Refresh),
                WorkspaceTab::TableData { .. } => {
                    let dirty = matches!(&self.tabs[idx], WorkspaceTab::TableData { grid: Some(g), .. } if g.is_dirty());
                    if dirty {
                        self.set_status(tr("Hay cambios sin guardar en la tabla."), true);
                    } else {
                        self.fetch_table_data_for_tab(ctx, tab_id);
                    }
                }
                WorkspaceTab::TableDesign { .. } => self.fetch_design_for_tab(ctx, tab_id),
                WorkspaceTab::SqlQuery { .. } | WorkspaceTab::ObjectEditor { .. } => {}
                WorkspaceTab::Account { .. } => self.reload_account_tab(ctx, tab_id),
            }
        }
        if on_objects && !typing && self.active_kind == ObjectKind::User {
            if let Some(l) = self.selected_object.clone() {
                if del {
                    self.handle_obj_action(ctx, ObjAction::DropAccount(l));
                } else if ctrl_d {
                    self.handle_obj_action(ctx, ObjAction::EditAccount(l));
                }
            }
        }
        if on_objects && !typing && self.active_kind == ObjectKind::Table && self.selected_db.is_some() {
            let (copy, paste, sel_all) = ctx.input(|i| {
                (
                    i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                    i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))),
                    i.modifiers.command && i.key_pressed(Key::A),
                )
            });
            if sel_all {
                self.select_all_tables();
            }
            if copy {
                let list = self.selected_tables();
                if !list.is_empty() {
                    self.handle_obj_action(ctx, ObjAction::CopyTables(list));
                }
            }
            if paste && self.table_clip.is_some() {
                self.handle_obj_action(ctx, ObjAction::Paste(true));
            }
        }
        if on_objects && !typing && self.active_kind == ObjectKind::Table {
            let sel = self.selected_object.clone();
            if ctrl_n {
                self.handle_obj_action(ctx, ObjAction::NewTable);
            }
            if let Some(t) = sel {
                if ctrl_d {
                    self.handle_obj_action(ctx, ObjAction::Design(t));
                } else if del {
                    self.handle_obj_action(ctx, ObjAction::Drop(t));
                } else if f2 {
                    self.handle_obj_action(ctx, ObjAction::Rename(t));
                }
            }
        }
    }

    /// Opens the SQL editor for a view / function / procedure / event (new when `name` is None).
    fn open_object_editor(&mut self, ctx: &egui::Context, conn_id: &str, db: &str, kind: &'static str, name: Option<String>) {
        if let Some(n) = &name {
            if let Some(idx) = self.tabs.iter().position(|t| {
                matches!(t, WorkspaceTab::ObjectEditor { conn_id: c, db: d, kind: k, orig_name: Some(o), .. }
                    if c == conn_id && d == db && *k == kind && o == n)
            }) {
                self.active_tab_idx = idx;
                return;
            }
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let loading = name.is_some();
        self.tabs.push(WorkspaceTab::ObjectEditor {
            id,
            conn_id: conn_id.to_string(),
            db: db.to_string(),
            kind,
            orig_name: name.clone(),
            orig_ddl: String::new(),
            text: if loading { String::new() } else { object_template(kind, self.dialect_of(conn_id)) },
            loading,
            saving: false,
            error: None,
        });
        self.active_tab_idx = self.tabs.len() - 1;
        let Some(n) = name else { return };
        let Some(pool) = self.pool_of(conn_id) else { return };
        let db_s = db.to_string();
        self.spawn_task(
            ctx,
            move || db::fetch_object_ddl(&pool, &db_s, kind, &n),
            move |app, _ctx, res| {
                if let Some(WorkspaceTab::ObjectEditor { loading, text, orig_ddl, error, .. }) =
                    app.tabs.iter_mut().find(|t| t.key_id() == id)
                {
                    *loading = false;
                    match res {
                        Ok(ddl) => {
                            *orig_ddl = ddl.clone();
                            *text = ddl;
                        }
                        Err(e) => *error = Some(e),
                    }
                }
            },
        );
    }

    fn save_object_editor(&mut self, ctx: &egui::Context, tab_id: usize) {
        if self.tab_conn(tab_id).is_some_and(|c| self.deny_ro(&c)) {
            return;
        }
        let Some(WorkspaceTab::ObjectEditor { conn_id, db, kind, orig_name, orig_ddl, text, saving, error, .. }) =
            self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let Some(pool) = self.active.get(conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            self.set_status(tr("La conexión no está abierta."), true);
            return;
        };
        let new_ddl = text.trim().trim_end_matches(';').trim_end().to_string();
        if new_ddl.is_empty() {
            return;
        }
        *saving = true;
        *error = None;
        let (cid, db_s, k) = (conn_id.clone(), db.clone(), *kind);
        let (orig, orig_d) = (orig_name.clone(), orig_ddl.clone());
        let db_run = db_s.clone();
        let saved_text = new_ddl.clone();
        self.spawn_task(
            ctx,
            move || db::replace_object(&pool, &db_run, k, orig.as_deref(), &orig_d, &new_ddl),
            move |app, ctx, res| {
                if let Some(WorkspaceTab::ObjectEditor { saving, orig_name, orig_ddl, error, .. }) =
                    app.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                {
                    *saving = false;
                    match &res {
                        Ok(name) => {
                            *orig_name = Some(name.clone());
                            *orig_ddl = saved_text.clone();
                        }
                        Err(e) => *error = Some(e.clone()),
                    }
                }
                match res {
                    Ok(name) => {
                        app.set_status(tf!("{} `{}` guardada.", object_kind_label(k), name), false);
                        app.selected_object = Some(name);
                        app.start_load_objects(ctx, &cid, &db_s);
                    }
                    Err(e) => app.set_status(e, true),
                }
            },
        );
    }

    fn ui_object_editor_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let ro = self.tab_conn(tab_id).is_some_and(|c| self.is_ro(&c));
        let mut save = false;
        let mut run: Option<(&'static str, String)> = None;
        if let Some(WorkspaceTab::ObjectEditor { kind, orig_name, orig_ddl, text, loading, saving, error, .. }) =
            self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            let dirty = text.trim() != orig_ddl.trim();
            Frame::none()
                .fill(theme::BG_PANEL())
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if action_button_w(ui, dirty && !*saving && !*loading, ro, 8, tr("Guardar")).clicked() {
                            save = true;
                        }
                        if matches!(*kind, "FUNCTION" | "PROCEDURE")
                            && action_button(ui, orig_name.is_some(), 14, tr("Ejecutar")).clicked()
                        {
                            run = orig_name.clone().map(|n| (*kind, n));
                        }
                        if action_button(ui, dirty && orig_name.is_some(), 13, tr("Descartar cambios")).clicked() {
                            *text = orig_ddl.clone();
                        }
                        ui.separator();
                        let hint = match *kind {
                            "VIEW" => tr("Edita la sentencia CREATE OR REPLACE VIEW y pulsa Guardar (Ctrl+S)."),
                            "EVENT" => tr("Edita la sentencia CREATE EVENT completa y pulsa Guardar (Ctrl+S)."),
                            _ => tr("Edita la sentencia CREATE completa (sin DELIMITER) y pulsa Guardar (Ctrl+S)."),
                        };
                        ui.label(RichText::new(hint).size(11.5).color(theme::TEXT_MUTED()));
                        if *saving {
                            ui.spinner();
                        }
                    });
                });
            if let Some(e) = error.as_ref() {
                Frame::none()
                    .fill(theme::rgb(253, 236, 236))
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(e.as_str()).size(12.0).color(theme::rgb(168, 34, 34)));
                    });
            }
            ui.separator();
            if *loading {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            } else {
                ScrollArea::vertical()
                    .id_salt(("object_editor", tab_id))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let ed_id = egui::Id::new(("object_editor_text", tab_id));
                        if ui.ctx().memory(|m| m.has_focus(ed_id)) {
                            sql_complete::indent_keys(ui, ed_id, text);
                        }
                        ui.add_sized(
                            [ui.available_width(), ui.available_height().max(300.0)],
                            egui::TextEdit::multiline(text)
                                .id(ed_id)
                                .font(egui::TextStyle::Monospace)
                                .code_editor(),
                        );
                    });
            }
        }
        if save {
            self.save_object_editor(ctx, tab_id);
        }
        if let Some((k, n)) = run {
            self.handle_obj_action(ctx, ObjAction::RunRoutine(k, n));
        }
    }

    fn backup_dir(&self, conn_id: &str, db: &str) -> PathBuf {
        crate::backup::folder(&self.settings.backup_dir, conn_id, db)
    }

    fn backup_path(&self, conn_id: &str, db: &str, name: &str) -> Option<PathBuf> {
        let objs = self.active.get(conn_id)?.objects_by_db.get(db)?;
        objs.backups.iter().find(|b| b.name == name).map(|b| b.path.clone())
    }

    fn refresh_backups(&mut self, conn_id: &str, db: &str) {
        let dir = self.backup_dir(conn_id, db);
        if let Some(objs) = self.active.get_mut(conn_id).and_then(|s| s.objects_by_db.get_mut(db)) {
            objs.backups = crate::backup::list(&dir);
        }
    }

    fn new_backup(&mut self, ctx: &egui::Context, conn_id: &str, db: &str) {
        let Some(pool) = self.pool_of(conn_id) else { return };
        let dir = self.backup_dir(conn_id, db);
        self.backup_dialog = Some(BackupDialog::create(conn_id, &self.conn_name(conn_id), db, dir));
        let (cid, dbn) = (conn_id.to_string(), db.to_string());
        let key = (cid.clone(), dbn.clone());
        self.spawn_task(ctx, move || crate::backup::list_objects(&pool, &dbn), move |app, _, res| {
            let Some(d) = app.backup_dialog.as_mut() else { return };
            if d.mode != BackupMode::New || !d.loading || (d.conn_id.as_str(), d.db.as_str()) != (key.0.as_str(), key.1.as_str()) {
                return;
            }
            match res {
                Ok(list) => d.set_objects(list.into_iter().map(|(k, n)| (k, n, None)).collect()),
                Err(e) => {
                    d.loading = false;
                    d.error = Some(e);
                }
            }
        });
    }

    /// Opens a backup file to restore it in the selected database, or to extract it.
    fn open_backup(&mut self, mode: BackupMode, path: PathBuf) {
        let (Some(cid), Some(db)) = (self.selected_conn_id.clone(), self.selected_db.clone()) else { return };
        if mode == BackupMode::Restore && self.deny_ro(&cid) {
            return;
        }
        match BackupDialog::read(mode, &cid, &self.conn_name(&cid), &db, self.backup_dir(&cid, &db), path) {
            Ok(d) => self.backup_dialog = Some(d),
            Err(e) => self.set_status(e, true),
        }
    }

    /// Runs what the backup dialog is set to. `sql`: file of "Extraer SQL".
    fn start_backup_job(&mut self, ctx: &egui::Context, sql: Option<PathBuf>) {
        use crate::backup::{self, BackupJob, BackupOptions};
        let Some((mode, conn_id)) = self.backup_dialog.as_ref().filter(|d| !d.running).map(|d| (d.mode, d.conn_id.clone())) else {
            return;
        };
        if mode == BackupMode::Restore && self.deny_ro(&conn_id) {
            return;
        }
        let pool = self.pool_of(&conn_id);
        if pool.is_none() && mode != BackupMode::Extract {
            self.set_status(tr("Conexión no activa."), true);
            return;
        }
        let source = Self::dump_source(&self.connections, &self.active, &conn_id);
        let Some(d) = self.backup_dialog.as_mut() else { return };
        let (db, objects, opts, safety, dir) = (d.db.clone(), d.selected(), d.replay.clone(), d.safety, d.dir.clone());
        let file = d.file.as_ref().map(|(p, _)| p.clone()).unwrap_or_default();
        let output = match mode {
            BackupMode::New => {
                let pattern = if d.backup.custom_name && !d.backup.name.trim().is_empty() { d.backup.name.as_str() } else { "%Y%m%d%H%M%S" };
                Some(backup::free_path(&dir, &backup::file_name(pattern)))
            }
            BackupMode::Extract => sql,
            BackupMode::Restore => None,
        };
        let (comment, backup_opts) = (d.comment.clone(), d.backup.clone());
        d.begin(output.clone());
        let progress = d.progress.clone();
        let db2 = db.clone();
        self.spawn_task(
            ctx,
            move || {
                let p = &progress;
                let r = match (mode, &pool) {
                    (BackupMode::New, Some(b)) => {
                        let job = BackupJob { db, objects, comment, path: output.unwrap_or_default(), opts: backup_opts };
                        backup::create(b, &job, p)
                    }
                    (BackupMode::Restore, Some(b)) => {
                        let before = if safety {
                            let path = backup::free_path(&dir, &backup::file_name(tr("antes_de_restaurar_%Y%m%d%H%M%S")));
                            backup::list_objects(b, &db).map(|objects| {
                                let comment = tf!("Copia automática previa a restaurar {}", file.display());
                                Some(BackupJob { db: db.clone(), objects, comment, path, opts: BackupOptions::new() })
                            })
                        } else {
                            Ok(None)
                        };
                        before.and_then(|s| backup::restore(b, &db, &file, &objects, &opts, s, p))
                    }
                    _ => backup::extract(&file, &objects, &opts, &source, &output.unwrap_or_default(), p),
                };
                p.stop();
                r
            },
            move |app, ctx, res| {
                if let Some(d) = app.backup_dialog.as_mut() {
                    d.finish(res.clone());
                }
                match res {
                    Ok(m) => app.set_status(m, false),
                    Err(e) => app.set_status(e, true),
                }
                match mode {
                    // Lists the backups again too, the previous one included.
                    BackupMode::Restore => app.start_load_objects(ctx, &conn_id, &db2),
                    BackupMode::New => app.refresh_backups(&conn_id, &db2),
                    BackupMode::Extract => {}
                }
            },
        );
    }

    fn refresh_saved_queries(&mut self, conn_id: &str, db: &str) {
        if let Some(objs) = self
            .active
            .get_mut(conn_id)
            .and_then(|s| s.objects_by_db.get_mut(db))
        {
            objs.queries = models::list_saved_queries(conn_id, db);
        }
    }

    /// Saves the SQL of a query tab under its name (asks for one the first time).
    fn save_query_tab(&mut self, tab_id: usize, ask_name: bool) {
        let Some(WorkspaceTab::SqlQuery { conn_id, db, sql, saved_name, title, .. }) =
            self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let (Some(cid), Some(dbn)) = (conn_id.clone(), db.clone()) else {
            self.set_status(tr("Elige conexión y base de datos de la consulta antes de guardarla."), true);
            return;
        };
        match saved_name.clone() {
            Some(name) if !ask_name => {
                let sql = sql.clone();
                match models::write_saved_query(&cid, &dbn, &name, &sql) {
                    Ok(()) => {
                        self.set_status(tf!("Consulta «{}» guardada.", name), false);
                        self.refresh_saved_queries(&cid, &dbn);
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            _ => {
                let suggestion = saved_name.clone().unwrap_or_else(|| title.clone());
                self.prompt = Some(PromptModal {
                    title: tr("Guardar Consulta").into(),
                    kind: PromptKind::SaveQuery { tab_id },
                    value: suggestion,
                    charset: String::new(),
                    collation: String::new(),
                    flag: false,
                });
            }
        }
    }

    fn open_saved_query(&mut self, name: &str) {
        let (Some(cid), Some(dbn)) = (self.selected_conn_id.clone(), self.selected_db.clone()) else {
            return;
        };
        if let Some(idx) = self.tabs.iter().position(|t| {
            matches!(t, WorkspaceTab::SqlQuery { conn_id: Some(c), db: Some(d), saved_name: Some(n), .. }
                if *c == cid && *d == dbn && n == name)
        }) {
            self.active_tab_idx = idx;
            return;
        }
        match models::read_saved_query(&cid, &dbn, name) {
            Ok(sql) => {
                self.open_new_query_tab(Some(sql));
                if let Some(WorkspaceTab::SqlQuery { title, saved_name, .. }) = self.tabs.last_mut() {
                    *title = name.to_string();
                    *saved_name = Some(name.to_string());
                }
            }
            Err(e) => self.set_status(e, true),
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot_path.clone() else {
            return;
        };

        let captured = ctx.input(|i| {
            for ev in &i.raw.events {
                if let egui::Event::Screenshot { image, .. } = ev {
                    return Some(image.clone());
                }
            }
            None
        });

        if let Some(color_img) = captured {
            if !self.screenshot_saved {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let raw: Vec<u8> = color_img
                    .pixels
                    .iter()
                    .flat_map(|c| [c.r(), c.g(), c.b(), c.a()])
                    .collect();
                let _ = image::save_buffer(
                    &path,
                    &raw,
                    color_img.width() as u32,
                    color_img.height() as u32,
                    image::ColorType::Rgba8,
                );
                self.screenshot_saved = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }

        if self.demo.as_ref().is_some_and(|d| !d.done) {
            ctx.request_repaint();
            return;
        }
        self.screenshot_frames += 1;
        if self.screenshot_frames >= 120 && !self.screenshot_requested {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
        }
        ctx.request_repaint();
    }
}

impl eframe::App for NavicraftApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(d) = self.demo.as_mut() {
            raw_input.events.append(&mut d.pending);
        }
        if let Some(r) = self.recorder.as_mut().filter(|r| !r.done) {
            recorder::filter_input(raw_input);
            raw_input.events.append(&mut r.pending);
            raw_input.modifiers = r.modifiers;
            // A headless compositor gives no keyboard focus to the window;
            // egui would then drop the focus of the SQL editor every frame.
            raw_input.focused = true;
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::startup::first_frame();
        limit_frame_rate();
        self.clear_record_marks();
        self.apply_settings(ctx);
        self.run_demo(ctx);
        self.track_text_focus(ctx);

        self.process_bg_events(ctx);
        self.auto_connect(ctx);
        self.keepalive_tick(ctx);

        egui::TopBottomPanel::top("menu_panel")
            .frame(Frame::none().fill(theme::BG_TOOLBAR()))
            .show(ctx, |ui| {
                self.ui_menu_bar(ui, ctx);
            });

        egui::TopBottomPanel::top("toolbar_panel")
            .frame(
                Frame::none()
                    .fill(theme::BG_TOOLBAR())
                    .stroke(Stroke::new(1.0, theme::BORDER_LIGHT())),
            )
            .show(ctx, |ui| {
                self.ui_toolbar(ui);
            });

        egui::TopBottomPanel::bottom("status_panel")
            .frame(
                Frame::none()
                    .fill(theme::BG_HEADER())
                    .stroke(Stroke::new(1.0, theme::BORDER_LIGHT())),
            )
            .show(ctx, |ui| {
                self.ui_status_bar(ui);
            });

        if self.show_sidebar {
            egui::SidePanel::left("connections_sidebar")
                .default_width(215.0)
                .min_width(160.0)
                .max_width(380.0)
                .frame(
                    Frame::none()
                        .fill(theme::BG_PANEL())
                        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT())),
                )
                .show(ctx, |ui| {
                    self.ui_sidebar(ui, ctx);
                });
        }

        if self.show_inspector {
            egui::SidePanel::right("inspector_sidebar")
                .default_width(220.0)
                .min_width(170.0)
                .frame(
                    Frame::none()
                        .fill(theme::BG_HEADER())
                        .inner_margin(Margin::same(8.0))
                        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT())),
                )
                .show(ctx, |ui| {
                    self.ui_inspector_panel(ui);
                });
        }

        egui::CentralPanel::default()
            .frame(Frame::none().fill(theme::BG_WINDOW()))
            .show(ctx, |ui| {
                self.ui_central_panel(ui, ctx);
            });

        self.ui_modals(ctx);
        self.ui_options_dialog(ctx);
        self.ui_columns_dialog(ctx);
        self.ui_export_cnx_dialog(ctx);
        self.ui_obj_sql_export_dialog(ctx);
        if let Some(a) = self.tree_action.take() {
            self.handle_tree_action(ctx, a);
        }
        self.handle_shortcuts(ctx);
        self.handle_screenshot(ctx);
        self.run_recorder(ctx);
    }
}

/// Keeps continuous repaints (spinners, animations) at about 60 frames per
/// second now that vsync is off. Sleeps at most one frame, so the event loop
/// keeps answering the window system.
fn limit_frame_rate() {
    use std::cell::Cell;
    use std::time::{Duration, Instant};
    thread_local! {
        static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    const FRAME: Duration = Duration::from_micros(16_000);
    LAST.with(|last| {
        if let Some(prev) = last.get() {
            let spent = prev.elapsed();
            if spent < FRAME {
                std::thread::sleep(FRAME - spent);
            }
        }
        last.set(Some(Instant::now()));
    });
}

/// Flat action-bar button with a small painted icon (0 open, 1 design, 2 new, 3 delete, 4 import, 5 export).
/// `action_button` for an action that writes: greyed out, with the
/// "Solo lectura" tooltip, on a read-only connection.
pub(crate) fn action_button_w(ui: &mut egui::Ui, enabled: bool, ro: bool, kind: u8, label: &str) -> egui::Response {
    let resp = action_button(ui, enabled && !ro, kind, label);
    if ro {
        resp.on_hover_text(tr(RO_TIP))
    } else {
        resp
    }
}

pub(crate) fn action_button(ui: &mut egui::Ui, enabled: bool, kind: u8, label: &str) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_color = if enabled { theme::TEXT_PRIMARY() } else { theme::rgb(160, 160, 160) };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, text_color);
    // The filter-and-sort icon is two icons side by side: a wider slot.
    let icon_w = if kind == 6 { 26.0 } else { 18.0 };
    let size = Vec2::new(icon_w + galley.size().x + 4.0, 22.0_f32.max(galley.size().y + 4.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    recorder::mark(|| format!("btn:{label}"), rect);
    let p = ui.painter();
    if enabled && resp.hovered() {
        p.rect_filled(rect, 2.0, theme::SELECTION_BG());
    }
    let ic = Pos2::new(rect.left() + icon_w / 2.0, rect.center().y);
    let grey = theme::rgb(170, 170, 170);
    let col = |c: Color32| if enabled { c } else { grey };
    let s = |c: Color32| Stroke::new(1.3, col(c));
    match kind {
        0 => {
            let r = Rect::from_center_size(ic, Vec2::new(13.0, 10.0));
            p.rect_stroke(r, 1.0, s(theme::rgb(120, 120, 120)));
            p.line_segment([Pos2::new(r.left(), r.top() + 3.0), Pos2::new(r.right(), r.top() + 3.0)], s(theme::rgb(120, 120, 120)));
        }
        1 => {
            let a = Pos2::new(ic.x - 5.0, ic.y + 5.0);
            let b = Pos2::new(ic.x + 5.0, ic.y - 5.0);
            p.line_segment([a, b], Stroke::new(2.2, col(theme::rgb(120, 120, 120))));
            p.line_segment([Pos2::new(a.x - 1.0, a.y + 1.0), Pos2::new(a.x + 1.0, a.y - 1.0)], s(theme::rgb(60, 60, 60)));
        }
        14 => {
            // Play
            let c = col(theme::rgb(46, 160, 90));
            p.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(ic.x - 4.0, ic.y - 5.5),
                    Pos2::new(ic.x + 5.5, ic.y),
                    Pos2::new(ic.x - 4.0, ic.y + 5.5),
                ],
                c,
                Stroke::NONE,
            ));
        }
        6 => {
            // Filter and sort: a funnel with a downward sort arrow beside it.
            let c = col(theme::rgb(70, 110, 160));
            let f = Pos2::new(ic.x - 3.0, ic.y);
            let pts = vec![
                Pos2::new(f.x - 6.0, f.y - 5.0),
                Pos2::new(f.x + 6.0, f.y - 5.0),
                Pos2::new(f.x + 1.5, f.y + 0.5),
                Pos2::new(f.x + 1.5, f.y + 5.5),
                Pos2::new(f.x - 1.5, f.y + 4.0),
                Pos2::new(f.x - 1.5, f.y + 0.5),
            ];
            p.add(egui::Shape::closed_line(pts, Stroke::new(1.3, c)));
            let ax = ic.x + 7.0;
            p.line_segment([Pos2::new(ax, ic.y - 6.0), Pos2::new(ax, ic.y + 5.5)], Stroke::new(1.3, c));
            p.line_segment([Pos2::new(ax, ic.y + 5.5), Pos2::new(ax - 2.5, ic.y + 3.0)], Stroke::new(1.3, c));
            p.line_segment([Pos2::new(ax, ic.y + 5.5), Pos2::new(ax + 2.5, ic.y + 3.0)], Stroke::new(1.3, c));
        }
        7 => {
            // Sort: lines + arrow
            let c = col(theme::rgb(70, 110, 160));
            for (i, w) in [4.0_f32, 7.0, 10.0].iter().enumerate() {
                let y = ic.y - 4.0 + i as f32 * 4.0;
                p.line_segment([Pos2::new(ic.x - 1.0, y), Pos2::new(ic.x - 1.0 + w, y)], Stroke::new(1.3, c));
            }
            p.line_segment([Pos2::new(ic.x - 5.0, ic.y - 6.0), Pos2::new(ic.x - 5.0, ic.y + 5.0)], Stroke::new(1.3, c));
            p.line_segment([Pos2::new(ic.x - 5.0, ic.y + 5.0), Pos2::new(ic.x - 7.5, ic.y + 2.5)], Stroke::new(1.3, c));
            p.line_segment([Pos2::new(ic.x - 5.0, ic.y + 5.0), Pos2::new(ic.x - 2.5, ic.y + 2.5)], Stroke::new(1.3, c));
        }
        8 => {
            // Floppy disk
            let c = col(theme::rgb(50, 110, 190));
            let r = Rect::from_center_size(ic, Vec2::new(12.0, 12.0));
            p.rect_filled(r, 1.5, c);
            p.rect_filled(
                Rect::from_min_size(Pos2::new(r.left() + 3.0, r.top() + 1.0), Vec2::new(6.0, 3.5)),
                0.5,
                Color32::WHITE,
            );
            p.rect_filled(
                Rect::from_min_size(Pos2::new(r.left() + 2.0, r.top() + 6.5), Vec2::new(8.0, 4.5)),
                0.5,
                Color32::WHITE,
            );
        }
        9 => {
            // Insert: plus with a bar
            let c = theme::rgb(60, 170, 70);
            p.line_segment([Pos2::new(ic.x - 6.0, ic.y - 5.0), Pos2::new(ic.x + 6.0, ic.y - 5.0)], s(theme::rgb(120, 120, 120)));
            p.line_segment([Pos2::new(ic.x - 3.5, ic.y + 1.5), Pos2::new(ic.x + 3.5, ic.y + 1.5)], Stroke::new(1.6, col(c)));
            p.line_segment([Pos2::new(ic.x, ic.y - 2.0), Pos2::new(ic.x, ic.y + 5.0)], Stroke::new(1.6, col(c)));
        }
        10 => {
            // Key
            let c = col(theme::rgb(214, 160, 30));
            p.circle_stroke(Pos2::new(ic.x - 3.0, ic.y), 3.2, Stroke::new(1.6, c));
            p.line_segment([Pos2::new(ic.x, ic.y), Pos2::new(ic.x + 6.0, ic.y)], Stroke::new(1.6, c));
            p.line_segment([Pos2::new(ic.x + 4.5, ic.y), Pos2::new(ic.x + 4.5, ic.y + 3.0)], Stroke::new(1.6, c));
        }
        11 | 12 => {
            let c = col(theme::rgb(70, 110, 160));
            let dir = if kind == 11 { -1.0 } else { 1.0 };
            let tip = Pos2::new(ic.x, ic.y + 5.0 * dir);
            p.line_segment([Pos2::new(ic.x, ic.y - 5.0 * dir), tip], Stroke::new(1.6, c));
            p.line_segment([tip, Pos2::new(ic.x - 3.5, tip.y - 3.5 * dir)], Stroke::new(1.6, c));
            p.line_segment([tip, Pos2::new(ic.x + 3.5, tip.y - 3.5 * dir)], Stroke::new(1.6, c));
        }
        13 => {
            // Undo arrow
            let c = col(theme::rgb(150, 90, 60));
            p.add(egui::Shape::line(
                vec![
                    Pos2::new(ic.x - 5.0, ic.y - 2.0),
                    Pos2::new(ic.x + 2.0, ic.y - 2.0),
                    Pos2::new(ic.x + 5.0, ic.y + 1.0),
                    Pos2::new(ic.x + 2.0, ic.y + 4.5),
                    Pos2::new(ic.x - 2.0, ic.y + 4.5),
                ],
                Stroke::new(1.5, c),
            ));
            p.line_segment([Pos2::new(ic.x - 5.0, ic.y - 2.0), Pos2::new(ic.x - 2.0, ic.y - 5.0)], Stroke::new(1.5, c));
            p.line_segment([Pos2::new(ic.x - 5.0, ic.y - 2.0), Pos2::new(ic.x - 2.0, ic.y + 1.0)], Stroke::new(1.5, c));
        }
        2 | 3 => {
            let c = if kind == 2 { theme::rgb(60, 170, 70) } else { theme::rgb(150, 150, 150) };
            p.circle_stroke(ic, 6.0, s(c));
            p.line_segment([Pos2::new(ic.x - 3.0, ic.y), Pos2::new(ic.x + 3.0, ic.y)], s(c));
            if kind == 2 {
                p.line_segment([Pos2::new(ic.x, ic.y - 3.0), Pos2::new(ic.x, ic.y + 3.0)], s(c));
            }
        }
        _ => {
            let doc = Rect::from_center_size(Pos2::new(ic.x + 1.0, ic.y), Vec2::new(10.0, 13.0));
            p.rect_stroke(doc, 1.0, s(theme::rgb(90, 90, 90)));
            let arrow = if kind == 4 { theme::rgb(60, 170, 70) } else { theme::rgb(235, 140, 40) };
            let (from, to) = if kind == 4 {
                (Pos2::new(ic.x + 3.0, ic.y + 3.0), Pos2::new(ic.x - 4.0, ic.y + 3.0))
            } else {
                (Pos2::new(ic.x - 2.0, ic.y + 3.0), Pos2::new(ic.x + 5.0, ic.y + 3.0))
            };
            p.line_segment([from, to], Stroke::new(1.6, col(arrow)));
            let dir = if to.x < from.x { 1.0 } else { -1.0 };
            p.line_segment([to, Pos2::new(to.x + 2.5 * dir, to.y - 2.5)], Stroke::new(1.6, col(arrow)));
            p.line_segment([to, Pos2::new(to.x + 2.5 * dir, to.y + 2.5)], Stroke::new(1.6, col(arrow)));
        }
    }
    p.galley(Pos2::new(rect.left() + icon_w, rect.center().y - galley.size().y / 2.0), galley, text_color);
    resp
}

fn draw_status_toggle_icon(ui: &mut egui::Ui, active: bool, kind: u8) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 2.0, theme::TOOLBAR_ACTIVE_BG());
        ui.painter()
            .rect_stroke(rect, 2.0, Stroke::new(1.0_f32, theme::TOOLBAR_ACTIVE_BORDER()));
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 2.0, theme::rgb(230, 236, 244));
    }

    let c = rect.center();
    let fg = theme::rgb(76, 92, 112);
    let inner = egui::Rect::from_center_size(c, Vec2::new(12.0, 10.0));
    match kind {
        0 => {
            // List lines
            for dy in [-3.0_f32, 0.0_f32, 3.0_f32] {
                ui.painter().line_segment(
                    [Pos2::new(inner.left(), c.y + dy), Pos2::new(inner.right(), c.y + dy)],
                    Stroke::new(1.4_f32, fg),
                );
            }
        }
        1 => {
            // Grid icon
            ui.painter()
                .rect_stroke(inner, 1.0, Stroke::new(1.0_f32, fg));
            ui.painter().line_segment(
                [Pos2::new(inner.left(), c.y), Pos2::new(inner.right(), c.y)],
                Stroke::new(1.0_f32, fg),
            );
            ui.painter().line_segment(
                [Pos2::new(c.x, inner.top()), Pos2::new(c.x, inner.bottom())],
                Stroke::new(1.0_f32, fg),
            );
        }
        4 => {
            // Form: a label and a field on each line
            for dy in [-3.5_f32, 0.0_f32, 3.5_f32] {
                ui.painter().line_segment(
                    [Pos2::new(inner.left(), c.y + dy), Pos2::new(inner.left() + 3.0, c.y + dy)],
                    Stroke::new(1.4_f32, fg),
                );
                ui.painter().rect_stroke(
                    egui::Rect::from_min_max(
                        Pos2::new(inner.left() + 5.0, c.y + dy - 1.2),
                        Pos2::new(inner.right(), c.y + dy + 1.2),
                    ),
                    0.0,
                    Stroke::new(1.0_f32, fg),
                );
            }
        }
        2 => {
            // Left sidebar toggle
            ui.painter()
                .rect_stroke(inner, 1.0, Stroke::new(1.0_f32, fg));
            ui.painter().rect_filled(
                egui::Rect::from_min_max(inner.min, Pos2::new(inner.left() + 4.0, inner.bottom())),
                0.0,
                fg,
            );
        }
        _ => {
            // Right inspector toggle
            ui.painter()
                .rect_stroke(inner, 1.0, Stroke::new(1.0_f32, fg));
            ui.painter().rect_filled(
                egui::Rect::from_min_max(Pos2::new(inner.right() - 4.0, inner.top()), inner.max),
                0.0,
                fg,
            );
        }
    }
    resp
}

/// SQL script of a stored query: a header comment, optionally `USE db;`,
/// and the query ending with a semicolon.
fn query_script(name: &str, db: &str, sql: &str, use_db: bool) -> String {
    let mut out = String::new();
    out.push_str(&tf!("-- Consulta: {}\n", name.replace('\n', " ")));
    if !db.is_empty() {
        out.push_str(&tf!("-- Base de datos: {}\n", db));
    }
    out.push_str("-- Exportada con navicraft\n\n");
    if use_db {
        out.push_str(&format!("USE {};\n\n", Dialect::My.q(db)));
    }
    let body = sql.trim_end();
    out.push_str(body);
    let ends_with_delimiter = body.ends_with(';') || body.lines().last().is_some_and(|l| {
        let l = l.trim();
        l.starts_with("--") || l.starts_with('#') || l.to_ascii_uppercase().starts_with("DELIMITER")
    });
    if !body.is_empty() && !ends_with_delimiter {
        out.push(';');
    }
    out.push('\n');
    out
}

/// Suggested path for a file in the user's home folder.
/// Range and step of the "Factor de escala" sliders (percent).
const SCALE_MIN: u32 = 100;
const SCALE_MAX: u32 = 175;
const SCALE_STEP: u32 = 5;

/// Mouse wheel over a scale slider: each notch moves `SCALE_STEP` (up = larger).
/// Returns true while the wheel is being used (and a moment after), so the
/// caller applies the value once it stops and the controls don't move under
/// the pointer meanwhile.
fn scale_wheel(ui: &egui::Ui, r: &egui::Response, pct: &mut u32, id: egui::Id) -> bool {
    let now = ui.input(|i| i.time);
    if r.hovered() {
        let dy = ui.input(|i| i.raw_scroll_delta.y);
        if dy != 0.0 {
            let mut acc = ui.data(|d| d.get_temp::<f32>(id.with("acc"))).unwrap_or(0.0) + dy;
            if acc.abs() >= 30.0 {
                let delta = if acc > 0.0 { SCALE_STEP as i32 } else { -(SCALE_STEP as i32) };
                *pct = (*pct as i32 + delta).clamp(SCALE_MIN as i32, SCALE_MAX as i32) as u32;
                acc = 0.0;
            }
            ui.data_mut(|d| {
                d.insert_temp(id.with("acc"), acc);
                d.insert_temp(id.with("t"), now);
            });
            // The wheel belongs to the slider: nothing under it scrolls.
            ui.input_mut(|i| {
                i.raw_scroll_delta = Vec2::ZERO;
                i.smooth_scroll_delta = Vec2::ZERO;
            });
        }
    }
    let pending = ui.data(|d| d.get_temp::<f64>(id.with("t"))).is_some_and(|t| now - t < 0.4);
    if pending {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
    pending
}

fn default_file_path(file_name: &str) -> String {
    dirs::home_dir()
        .map(|h| h.join(file_name).display().to_string())
        .unwrap_or_else(|| file_name.to_string())
}

/// System schemas hidden when "Mostrar elementos ocultos" is off.
fn is_system_db(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "information_schema" | "performance_schema" | "mysql" | "sys" | "pg_catalog" | "pg_toast"
    )
}

/// Context-menu entry with an optional shortcut hint; closes the menu when clicked.
fn menu_item(ui: &mut egui::Ui, enabled: bool, text: &str, shortcut: &str) -> bool {
    let mut b = egui::Button::new(text);
    if !shortcut.is_empty() {
        b = b.shortcut_text(shortcut);
    }
    let resp = ui.add_enabled(enabled, b);
    recorder::mark(|| format!("menu:{text}"), resp.rect);
    let clicked = resp.clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// Query refused on a read-only connection (first line of the result message).
const RO_DENIED: &str = n_("Operación no permitida: esta conexión está en modo Solo lectura. No se pueden ejecutar consultas que modifiquen datos o estructura (INSERT, UPDATE, DELETE, DDL).");

/// Tooltip of everything greyed out by a read-only connection.
const RO_TIP: &str = n_("Deshabilitado en modo Solo lectura");

/// Like `menu_item`, for an entry that writes: greyed out (with a tooltip)
/// when the connection is read-only.
fn menu_item_w(ui: &mut egui::Ui, enabled: bool, ro: bool, text: &str, shortcut: &str) -> bool {
    let mut b = egui::Button::new(text);
    if !shortcut.is_empty() {
        b = b.shortcut_text(shortcut);
    }
    let mut resp = ui.add_enabled(enabled && !ro, b);
    recorder::mark(|| format!("menu:{text}"), resp.rect);
    if ro {
        resp = resp.on_disabled_hover_text(tr(RO_TIP));
    }
    let clicked = resp.clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// Menu entry with the padlock of the read-only mode before its text.
fn lock_menu_item(ui: &mut egui::Ui, enabled: bool, text: &str, shortcut: &str) -> bool {
    let mut b = egui::Button::new(format!("     {text}"));
    if !shortcut.is_empty() {
        b = b.shortcut_text(RichText::new(shortcut).color(theme::TEXT_MUTED()));
    }
    let resp = ui.add_enabled(enabled, b);
    recorder::mark(|| format!("menu:{text}"), resp.rect);
    let color = if enabled { theme::RO_ICON() } else { theme::TEXT_MUTED() };
    let pad = ui.spacing().button_padding.x;
    draw_lock(ui.painter(), Pos2::new(resp.rect.left() + pad + 6.0, resp.rect.center().y - 1.0), 0.85, color);
    let clicked = resp.clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// Actions on the objects that change the database (refused on a read-only connection).
fn selected_conn_is(sel: &Option<String>, id: &str) -> bool {
    sel.as_deref() == Some(id)
}

fn obj_action_writes(a: &ObjAction) -> bool {
    match a {
        ObjAction::NewObject(_)
        | ObjAction::DropObject(..)
        | ObjAction::NewTable
        | ObjAction::Drop(_)
        | ObjAction::Truncate(_)
        | ObjAction::Empty(_)
        | ObjAction::Duplicate(_)
        | ObjAction::Import
        | ObjAction::Rename(_)
        | ObjAction::Paste(_)
        | ObjAction::NewAccount(_)
        | ObjAction::DropAccount(_)
        | ObjAction::RestoreBackup(_)
        | ObjAction::BackupFrom(BackupMode::Restore) => true,
        ObjAction::Maintain(_, op) => *op != "CHECK",
        _ => false,
    }
}

/// Padlock of the read-only mode, about 10×12 px at scale 1.
fn draw_lock(p: &egui::Painter, c: Pos2, scale: f32, color: Color32) {
    let s = scale;
    let body = Rect::from_center_size(Pos2::new(c.x, c.y + 2.0 * s), Vec2::new(10.0 * s, 7.5 * s));
    let pts: Vec<Pos2> = (0..=12)
        .map(|i| {
            let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
            Pos2::new(c.x + 3.2 * s * a.cos(), body.top() - 0.5 * s + 3.6 * s * a.sin())
        })
        .collect();
    let mut arch = vec![Pos2::new(c.x - 3.2 * s, body.top())];
    arch.extend(pts);
    arch.push(Pos2::new(c.x + 3.2 * s, body.top()));
    p.add(egui::Shape::line(arch, Stroke::new(1.5 * s, color)));
    p.rect_filled(body, 1.5 * s, color);
    p.circle_filled(Pos2::new(c.x, body.center().y - 0.5 * s), 1.1 * s, theme::BG_PANEL());
}

/// Toolbar entries that already do something; the rest are shown muted.
fn kind_available(kind: ObjectKind) -> bool {
    !matches!(
        kind,
        ObjectKind::Automation | ObjectKind::Model | ObjectKind::Charts
    )
}

/// Small square icon button for the data grid footer:
/// 0 add, 1 remove, 2 apply, 3 discard, 4 refresh, 5 first, 6 prev, 7 next, 8 last.
fn small_icon_button(ui: &mut egui::Ui, kind: u8, enabled: bool, tooltip: &str) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(24.0, 22.0), sense);
    let p = ui.painter();
    if enabled && resp.hovered() {
        p.rect_filled(rect, 3.0, theme::SELECTION_BG());
    }
    let c = rect.center();
    let color = if enabled {
        theme::rgb(80, 92, 108)
    } else {
        theme::rgb(190, 190, 190)
    };
    let st = Stroke::new(1.8, color);
    let tri = |p: &egui::Painter, x: f32, left: bool| {
        let pts = if left {
            vec![Pos2::new(x + 2.5, c.y - 4.5), Pos2::new(x - 2.5, c.y), Pos2::new(x + 2.5, c.y + 4.5)]
        } else {
            vec![Pos2::new(x - 2.5, c.y - 4.5), Pos2::new(x + 2.5, c.y), Pos2::new(x - 2.5, c.y + 4.5)]
        };
        p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    };
    match kind {
        0 => {
            p.line_segment([Pos2::new(c.x - 6.0, c.y), Pos2::new(c.x + 6.0, c.y)], st);
            p.line_segment([Pos2::new(c.x, c.y - 6.0), Pos2::new(c.x, c.y + 6.0)], st);
        }
        1 => {
            p.line_segment([Pos2::new(c.x - 6.0, c.y), Pos2::new(c.x + 6.0, c.y)], st);
        }
        2 => {
            p.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - 6.0, c.y),
                    Pos2::new(c.x - 2.0, c.y + 4.5),
                    Pos2::new(c.x + 6.0, c.y - 5.0),
                ],
                st,
            ));
        }
        3 => {
            p.line_segment([Pos2::new(c.x - 5.0, c.y - 5.0), Pos2::new(c.x + 5.0, c.y + 5.0)], st);
            p.line_segment([Pos2::new(c.x + 5.0, c.y - 5.0), Pos2::new(c.x - 5.0, c.y + 5.0)], st);
        }
        4 => {
            let pts: Vec<Pos2> = (0..=20)
                .map(|i| {
                    let a = 0.6 + i as f32 / 20.0 * 5.0;
                    Pos2::new(c.x + 5.5 * a.cos(), c.y + 5.5 * a.sin())
                })
                .collect();
            let end = *pts.last().unwrap();
            p.add(egui::Shape::line(pts, Stroke::new(1.6, color)));
            p.line_segment([end, Pos2::new(end.x + 3.5, end.y - 0.5)], Stroke::new(1.6, color));
            p.line_segment([end, Pos2::new(end.x + 0.5, end.y - 3.5)], Stroke::new(1.6, color));
        }
        5 => {
            p.line_segment([Pos2::new(c.x - 5.0, c.y - 5.0), Pos2::new(c.x - 5.0, c.y + 5.0)], st);
            tri(p, c.x, true);
        }
        6 => tri(p, c.x, true),
        7 => tri(p, c.x, false),
        9 => {
            // Gear: eight teeth around a ring.
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (s, co) = a.sin_cos();
                p.line_segment(
                    [Pos2::new(c.x + 4.0 * co, c.y + 4.0 * s), Pos2::new(c.x + 7.0 * co, c.y + 7.0 * s)],
                    Stroke::new(2.4_f32, color),
                );
            }
            p.circle_filled(c, 5.0, color);
            p.circle_filled(c, 2.0, theme::BG_HEADER());
        }
        _ => {
            p.line_segment([Pos2::new(c.x + 5.0, c.y - 5.0), Pos2::new(c.x + 5.0, c.y + 5.0)], st);
            tri(p, c.x, false);
        }
    }
    resp.on_hover_text(tooltip)
}

/// Children shown under an opened database (picture-11).
const TREE_CATEGORIES: [ObjectKind; 6] = [
    ObjectKind::Table,
    ObjectKind::View,
    ObjectKind::Function,
    ObjectKind::Event,
    ObjectKind::Trigger,
    ObjectKind::Query,
];

/// One row of the connection tree. Returns the response and whether the
/// expand arrow itself was clicked.
fn tree_row(
    ui: &mut egui::Ui,
    depth: usize,
    has_arrow: bool,
    expanded: bool,
    selected: bool,
    label: &str,
    icon: impl FnOnce(&egui::Painter, Pos2),
) -> (egui::Response, bool) {
    tree_row_ro(ui, depth, has_arrow, expanded, selected, label, false, icon)
}

/// `tree_row` that can mark a read-only connection: soft orange row and a
/// "🔒 Solo lectura" badge after the name.
#[allow(clippy::too_many_arguments)]
fn tree_row_ro(
    ui: &mut egui::Ui,
    depth: usize,
    has_arrow: bool,
    expanded: bool,
    selected: bool,
    label: &str,
    read_only: bool,
    icon: impl FnOnce(&egui::Painter, Pos2),
) -> (egui::Response, bool) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click());
    recorder::mark(|| format!("tree:{label}"), rect);
    if read_only {
        ui.painter().rect_filled(rect, 0.0, theme::RO_TINT());
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())),
            0.0,
            theme::RO_ICON(),
        );
    }
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTION_BG());
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::rgb(242, 246, 250));
    }
    let indent = depth as f32 * 16.0;
    let ax = rect.left() + 8.0 + indent;
    let cy = rect.center().y;
    if has_arrow {
        let pts = if expanded {
            vec![
                Pos2::new(ax - 3.5, cy - 2.0),
                Pos2::new(ax + 3.5, cy - 2.0),
                Pos2::new(ax, cy + 2.5),
            ]
        } else {
            vec![
                Pos2::new(ax - 2.0, cy - 3.5),
                Pos2::new(ax + 2.5, cy),
                Pos2::new(ax - 2.0, cy + 3.5),
            ]
        };
        ui.painter()
            .add(egui::Shape::convex_polygon(pts, theme::TEXT_MUTED(), Stroke::NONE));
    }
    icon(ui.painter(), Pos2::new(ax + 16.0, cy));
    let text_rect = ui.painter().with_clip_rect(rect).text(
        Pos2::new(ax + 28.0, cy),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.5),
        theme::TEXT_PRIMARY(),
    );
    if read_only {
        let p = ui.painter().with_clip_rect(rect);
        let font = egui::FontId::proportional(11.0);
        let g = p.layout_no_wrap(tr("Solo lectura").to_string(), font, theme::RO_TEXT());
        let pill = Rect::from_min_size(
            Pos2::new(text_rect.right() + 8.0, cy - 8.5),
            Vec2::new(g.size().x + 24.0, 17.0),
        );
        p.rect(pill, 3.0, theme::RO_BANNER_BG(), Stroke::new(1.0, theme::RO_BORDER()));
        draw_lock(&p, Pos2::new(pill.left() + 9.0, cy - 0.5), 0.8, theme::RO_ICON());
        p.galley(Pos2::new(pill.left() + 17.0, cy - g.size().y / 2.0), g, theme::RO_TEXT());
    }
    let arrow_hit = has_arrow
        && resp.clicked()
        && resp
            .interact_pointer_pos()
            .map(|p| (p.x - ax).abs() <= 8.0)
            .unwrap_or(false);
    (resp, arrow_hit)
}

/// Database cylinder: green when opened, grey otherwise.
fn draw_db_icon(painter: &egui::Painter, center: Pos2, open: bool) {
    let (body, top) = if open {
        (theme::rgb(46, 160, 90), theme::rgb(110, 205, 140))
    } else {
        (theme::rgb(138, 146, 154), theme::rgb(176, 184, 192))
    };
    let r = Rect::from_center_size(center, Vec2::new(11.0, 13.0));
    painter.rect_filled(r, 3.0, body);
    painter.rect_filled(Rect::from_min_size(r.min, Vec2::new(11.0, 3.5)), 2.0, top);
    for dy in [0.5_f32, 3.5] {
        painter.line_segment(
            [Pos2::new(r.left() + 1.0, center.y + dy), Pos2::new(r.right() - 1.0, center.y + dy)],
            Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, 120)),
        );
    }
}

fn routine_kind(routine_type: &str) -> &'static str {
    if routine_type.eq_ignore_ascii_case("PROCEDURE") {
        "PROCEDURE"
    } else {
        "FUNCTION"
    }
}

/// (name, sub-kind) of the items of one category; sub-kind tells functions from procedures.
fn category_items(objs: &DatabaseObjects, cat: ObjectKind) -> Vec<(String, &'static str)> {
    match cat {
        ObjectKind::Table => objs.tables.iter().map(|t| (t.name.clone(), "")).collect(),
        ObjectKind::View => objs.views.iter().map(|t| (t.name.clone(), "")).collect(),
        ObjectKind::Function => objs
            .routines
            .iter()
            .map(|r| (r.name.clone(), routine_kind(&r.routine_type)))
            .collect(),
        ObjectKind::Event => objs.events.iter().map(|e| (e.name.clone(), "")).collect(),
        ObjectKind::Trigger => objs.triggers.iter().map(|t| (t.name.clone(), "")).collect(),
        ObjectKind::Query => objs.queries.iter().map(|q| (q.name.clone(), "")).collect(),
        _ => Vec::new(),
    }
}

/// Double-click action of an item.
fn default_action(cat: ObjectKind, name: &str, sub: &'static str) -> ObjAction {
    match cat {
        ObjectKind::Table | ObjectKind::View => ObjAction::Open(name.to_string()),
        ObjectKind::Function => ObjAction::EditObject(if sub.is_empty() { "FUNCTION" } else { sub }, name.to_string()),
        ObjectKind::Event => ObjAction::EditObject("EVENT", name.to_string()),
        ObjectKind::Trigger => ObjAction::EditObject("TRIGGER", name.to_string()),
        ObjectKind::Query => ObjAction::OpenQuery(name.to_string()),
        ObjectKind::Backup => ObjAction::ExtractBackup(name.to_string()),
        _ => ObjAction::Refresh,
    }
}

/// Right-click menu shared by the tree and the objects panel.
/// `name` is None for the category itself / empty area.
fn object_menu(
    ui: &mut egui::Ui,
    cat: ObjectKind,
    name: Option<&str>,
    sub: &'static str,
    can_paste: bool,
    dialect: Dialect,
    ro: bool,
) -> Option<ObjAction> {
    let pg = dialect == Dialect::Pg;
    let mut a: Option<ObjAction> = None;
    ui.set_min_width(250.0);
    let n = name.map(|s| s.to_string());
    let has = n.is_some();
    let nm = || n.clone().unwrap_or_default();
    match cat {
        ObjectKind::Table => {
            if has {
                if menu_item(ui, true, tr("Abrir Tabla"), "Enter") {
                    a = Some(ObjAction::Open(nm()));
                }
                if menu_item(ui, true, tr("Diseñar Tabla"), "Ctrl+D") {
                    a = Some(ObjAction::Design(nm()));
                }
            }
            if menu_item_w(ui, true, ro, tr("Nueva Tabla"), "Ctrl+N") {
                a = Some(ObjAction::NewTable);
            }
            if has {
                if menu_item_w(ui, true, ro, tr("Eliminar Tabla"), "Del") {
                    a = Some(ObjAction::Drop(nm()));
                }
                if menu_item_w(ui, true, ro, tr("Vaciar Tabla"), "") {
                    a = Some(ObjAction::Truncate(nm()));
                }
                if menu_item_w(ui, true, ro, tr("Borrar contenido de la tabla"), "") {
                    a = Some(ObjAction::Empty(nm()));
                }
                if menu_item_w(ui, true, ro, tr("Duplicar Tabla..."), "") {
                    a = Some(ObjAction::Duplicate(nm()));
                }
            }
            ui.separator();
            if has {
                if menu_item(ui, true, tr("Copiar"), "") {
                    a = Some(ObjAction::CopyTables(vec![nm()]));
                }
            } else if menu_item(ui, true, tr("Copiar todas las tablas"), "") {
                a = Some(ObjAction::CopyTables(Vec::new()));
            }
            if menu_item_w(ui, can_paste, ro, tr("Pegar solo estructura"), "") {
                a = Some(ObjAction::Paste(false));
            }
            if menu_item_w(ui, can_paste, ro, tr("Pegar estructura y datos"), "") {
                a = Some(ObjAction::Paste(true));
            }
            ui.separator();
            if menu_item_w(ui, true, ro, tr("Asistente de Importación..."), "") {
                a = Some(ObjAction::Import);
            }
            if has {
                if menu_item(ui, true, tr("Asistente de Exportación..."), "") {
                    a = Some(ObjAction::Export(nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Archivo de volcado SQL..."), "") {
                    a = Some(ObjAction::Dump(nm()));
                }
                let maintain = ui.menu_button(tr("Mantener"), |ui| {
                    let ops: &[(&str, &'static str)] = if pg {
                        &[
                            (tr("Analizar Tabla"), "ANALYZE"),
                            (tr("Vacuum (limpiar y analizar)"), "VACUUM"),
                            (tr("Reindexar Tabla"), "REINDEX"),
                        ]
                    } else if dialect == Dialect::Ms {
                        &[
                            (tr("Actualizar estadísticas"), "ANALYZE"),
                            (tr("Comprobar Tabla"), "CHECK"),
                            (tr("Reconstruir índices"), "REINDEX"),
                        ]
                    } else {
                        &[
                            (tr("Analizar Tabla"), "ANALYZE"),
                            (tr("Comprobar Tabla"), "CHECK"),
                            (tr("Optimizar Tabla"), "OPTIMIZE"),
                            (tr("Reparar Tabla"), "REPAIR"),
                        ]
                    };
                    for &(label, op) in ops {
                        if menu_item_w(ui, true, ro && op != "CHECK", label, "") {
                            a = Some(ObjAction::Maintain(nm(), op));
                        }
                    }
                });
                recorder::mark(|| format!("menu:{}", tr("Mantener")), maintain.response.rect);
                ui.separator();
                if menu_item(ui, true, tr("Copiar nombre"), "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
                if menu_item_w(ui, true, ro, tr("Renombrar"), "F2") {
                    a = Some(ObjAction::Rename(nm()));
                }
            }
        }
        ObjectKind::View => {
            if has {
                if menu_item(ui, true, tr("Abrir Vista"), "Enter") {
                    a = Some(ObjAction::Open(nm()));
                }
                if menu_item(ui, true, tr("Diseñar Vista"), "Ctrl+D") {
                    a = Some(ObjAction::EditObject("VIEW", nm()));
                }
            }
            if menu_item_w(ui, true, ro, tr("Nueva Vista"), "") {
                a = Some(ObjAction::NewObject("VIEW"));
            }
            if has {
                if menu_item_w(ui, true, ro, tr("Eliminar Vista"), "Del") {
                    a = Some(ObjAction::DropObject("VIEW", nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Asistente de Exportación..."), "") {
                    a = Some(ObjAction::Export(nm()));
                }
                if menu_item(ui, true, tr("Copiar nombre"), "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
                if menu_item_w(ui, true, ro, tr("Renombrar"), "F2") {
                    a = Some(ObjAction::Rename(nm()));
                }
            }
        }
        ObjectKind::Function => {
            let k = if sub.is_empty() { "FUNCTION" } else { sub };
            let what = if k == "PROCEDURE" { tr("Procedimiento") } else { tr("Función") };
            if has {
                if menu_item(ui, true, &tf!("Diseñar {}", what), "Ctrl+D") {
                    a = Some(ObjAction::EditObject(k, nm()));
                }
                if menu_item(ui, true, &tf!("Ejecutar {}", what), "") {
                    a = Some(ObjAction::RunRoutine(k, nm()));
                }
            }
            if menu_item_w(ui, true, ro, tr("Nueva Función"), "") {
                a = Some(ObjAction::NewObject("FUNCTION"));
            }
            if menu_item_w(ui, true, ro, tr("Nuevo Procedimiento"), "") {
                a = Some(ObjAction::NewObject("PROCEDURE"));
            }
            if has {
                if menu_item_w(ui, true, ro, &tf!("Eliminar {}", what), "Del") {
                    a = Some(ObjAction::DropObject(k, nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Copiar nombre"), "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
            }
        }
        ObjectKind::Event => {
            if has && menu_item(ui, true, tr("Diseñar Evento"), "Ctrl+D") {
                a = Some(ObjAction::EditObject("EVENT", nm()));
            }
            if menu_item_w(ui, true, ro, tr("Nuevo Evento"), "") {
                a = Some(ObjAction::NewObject("EVENT"));
            }
            if has {
                if menu_item_w(ui, true, ro, tr("Eliminar Evento"), "Del") {
                    a = Some(ObjAction::DropObject("EVENT", nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Copiar nombre"), "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
            }
        }
        ObjectKind::Trigger => {
            if has {
                if menu_item(ui, true, tr("Ver / Editar Trigger"), "Enter") {
                    a = Some(ObjAction::EditObject("TRIGGER", nm()));
                }
                if menu_item(ui, true, tr("Diseñar la tabla del trigger"), "") {
                    a = Some(ObjAction::DesignTriggerTable(nm()));
                }
            }
            if menu_item_w(ui, true, ro, tr("Nuevo Trigger"), "") {
                a = Some(ObjAction::NewObject("TRIGGER"));
            }
            if has {
                if menu_item_w(ui, true, ro, tr("Eliminar Trigger"), "Del") {
                    a = Some(ObjAction::DropObject("TRIGGER", nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Copiar nombre"), "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
            }
        }
        ObjectKind::Query => {
            if has && menu_item(ui, true, tr("Abrir Consulta"), "Enter") {
                a = Some(ObjAction::OpenQuery(nm()));
            }
            if menu_item(ui, true, tr("Nueva Consulta"), "Ctrl+Q") {
                a = Some(ObjAction::NewQuery);
            }
            if has {
                if menu_item(ui, true, tr("Renombrar Consulta"), "F2") {
                    a = Some(ObjAction::RenameQuery(nm()));
                }
                if menu_item(ui, true, tr("Eliminar Consulta"), "Del") {
                    a = Some(ObjAction::DropQuery(nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Exportar a SQL..."), "") {
                    a = Some(ObjAction::ExportQuerySql(nm()));
                }
            }
        }
        ObjectKind::Backup if dialect == Dialect::My => {
            if has && menu_item_w(ui, true, ro, tr("Restaurar Copia de seguridad"), "") {
                a = Some(ObjAction::RestoreBackup(nm()));
            }
            if menu_item(ui, true, tr("Nueva Copia de seguridad"), "") {
                a = Some(ObjAction::NewBackup);
            }
            if has && menu_item(ui, true, tr("Eliminar Copia de seguridad"), "") {
                a = Some(ObjAction::DropBackup(nm()));
            }
            ui.separator();
            if menu_item_w(ui, true, ro, tr("Restaurar copia de seguridad desde..."), "") {
                a = Some(ObjAction::BackupFrom(BackupMode::Restore));
            }
            if menu_item(ui, true, tr("Extraer SQL desde..."), "") {
                a = Some(ObjAction::BackupFrom(BackupMode::Extract));
            }
            if has {
                if menu_item(ui, true, tr("Extraer SQL"), "") {
                    a = Some(ObjAction::ExtractBackup(nm()));
                }
                ui.separator();
                if menu_item(ui, true, tr("Copiar nombre"), "") {
                    a = Some(ObjAction::CopyName(nm()));
                }
                if menu_item(ui, true, tr("Renombrar"), "") {
                    a = Some(ObjAction::RenameBackup(nm()));
                }
            }
            ui.separator();
            if menu_item(ui, true, tr("Abrir carpeta contenedora"), "") {
                a = Some(ObjAction::OpenBackupDir);
            }
        }
        _ => {}
    }
    let exportable = match cat {
        ObjectKind::View | ObjectKind::Function => true,
        ObjectKind::Trigger => !pg,
        ObjectKind::Event => dialect == Dialect::My,
        _ => false,
    };
    if exportable {
        ui.separator();
        let label = if has {
            tf!("Exportar «{}» a SQL...", nm())
        } else {
            tf!("Exportar {} a SQL...", cat.plural_label().to_lowercase())
        };
        if menu_item(ui, true, &label, "") {
            a = Some(ObjAction::ExportObjectsSql(Some(cat), n.clone()));
        }
        if menu_item(ui, true, tr("Exportar objetos a SQL (elegir)..."), "") {
            a = Some(ObjAction::ExportObjectsSql(None, None));
        }
    }
    ui.separator();
    if menu_item(ui, true, tr("Actualizar"), "F5") {
        a = Some(ObjAction::Refresh);
    }
    a
}

fn object_kind_label(kind: &str) -> &'static str {
    match kind {
        "VIEW" => tr("Vista"),
        "PROCEDURE" => tr("Procedimiento"),
        "EVENT" => tr("Evento"),
        "TRIGGER" => tr("Trigger"),
        _ => tr("Función"),
    }
}

/// ` COLLATE name` for SQL Server (empty when no collation is given). The name
/// is an identifier, not a string: only letters, digits and `_` are accepted.
fn ms_collation(c: &str) -> Result<String, String> {
    let c = c.trim();
    if c.is_empty() {
        return Ok(String::new());
    }
    if !c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return Err(tf!("Colación no válida: {}", c));
    }
    Ok(format!(" COLLATE {c}"))
}

fn object_template(kind: &str, d: Dialect) -> String {
    if d == Dialect::Ms {
        return match kind {
            "VIEW" => "CREATE OR ALTER VIEW dbo.nueva_vista AS\nSELECT 1 AS columna\n".to_string(),
            "PROCEDURE" => "CREATE OR ALTER PROCEDURE dbo.nuevo_procedimiento\n  @id int\nAS\nBEGIN\n  SET NOCOUNT ON;\n  SELECT @id AS id;\nEND\n".to_string(),
            "TRIGGER" => "CREATE OR ALTER TRIGGER dbo.nuevo_trigger\nON dbo.tabla\nAFTER INSERT\nAS\nBEGIN\n  SET NOCOUNT ON;\n  -- SELECT * FROM inserted;\nEND\n".to_string(),
            _ => "CREATE OR ALTER FUNCTION dbo.nueva_funcion(@valor int)\nRETURNS int\nAS\nBEGIN\n  RETURN @valor * 2;\nEND\n".to_string(),
        };
    }
    if d == Dialect::Pg {
        return match kind {
            "VIEW" => "CREATE OR REPLACE VIEW nueva_vista AS\nSELECT 1 AS columna\n".to_string(),
            "PROCEDURE" => "CREATE PROCEDURE nuevo_procedimiento(p_id integer)\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  RAISE NOTICE 'id: %', p_id;\nEND;\n$$\n".to_string(),
            _ => "CREATE FUNCTION nueva_funcion(p_valor integer)\nRETURNS integer\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  RETURN p_valor * 2;\nEND;\n$$\n".to_string(),
        };
    }
    match kind {
        "VIEW" => "CREATE OR REPLACE VIEW `nueva_vista` AS\nSELECT 1 AS columna\n".to_string(),
        "PROCEDURE" => "CREATE PROCEDURE `nuevo_procedimiento`(IN p_id INT)\nBEGIN\n  SELECT p_id AS id;\nEND\n".to_string(),
        "EVENT" => "CREATE EVENT `nuevo_evento`\nON SCHEDULE EVERY 1 DAY\nDO\n  SELECT 1\n".to_string(),
        "TRIGGER" => "CREATE TRIGGER `nuevo_trigger`\nBEFORE INSERT ON `tabla`\nFOR EACH ROW\nBEGIN\n  -- SET NEW.campo = ...;\nEND\n".to_string(),
        _ => "CREATE FUNCTION `nueva_funcion`(p_valor INT)\nRETURNS INT\nDETERMINISTIC\nBEGIN\n  RETURN p_valor * 2;\nEND\n".to_string(),
    }
}

/// Right-aligned "Aceptar / Cancelar" row sized to the dialog content
/// (a plain right-to-left layout would stretch the window to the screen width).
fn dialog_buttons(ui: &mut egui::Ui, ok_label: &str) -> Option<bool> {
    ui.add_space(8.0);
    let w = ui.min_rect().width().max(240.0);
    let mut r = None;
    ui.allocate_ui_with_layout(Vec2::new(w, 24.0), Layout::right_to_left(Align::Center), |ui| {
        if ui.button(tr("Cancelar")).clicked() {
            r = Some(false);
        }
        let ok = ui.button(RichText::new(ok_label).strong());
        recorder::mark(|| "prompt:ok".into(), ok.rect);
        if ok.clicked() {
            r = Some(true);
        }
    });
    r
}

/// Text comparison that orders numbers ("10 bytes" after "9 bytes") naturally.
fn compare_cells(a: &str, b: &str) -> std::cmp::Ordering {
    let num = |s: &str| {
        let lead: String = s.trim().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        lead.parse::<f64>().ok()
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

/// Header of the objects lists: click a column to sort it, click again to reverse.
fn sortable_header(
    ui: &mut egui::Ui,
    id: egui::Id,
    hdr: Rect,
    resp: &egui::Response,
    widths: &mut [f32],
    headers: &[&str],
    current: (usize, bool),
    new_sort: &mut (usize, bool),
) {
    let p = ui.painter().clone();
    p.rect_filled(hdr, 0.0, theme::BG_HEADER());
    p.line_segment([hdr.left_bottom(), hdr.right_bottom()], Stroke::new(1.0, theme::BORDER_LIGHT()));
    let hover_x = resp.hover_pos().map(|h| h.x);
    let mut x = hdr.left();
    for (i, w) in widths.iter().enumerate() {
        let cell = Rect::from_min_size(Pos2::new(x, hdr.top()), Vec2::new(*w, hdr.height()));
        if hover_x.map(|hx| hx >= cell.left() && hx < cell.right()).unwrap_or(false) {
            p.rect_filled(cell, 0.0, theme::rgb(236, 240, 245));
        }
        p.with_clip_rect(cell.shrink(1.0)).text(
            Pos2::new(x + 6.0, hdr.center().y),
            egui::Align2::LEFT_CENTER,
            headers.get(i).copied().unwrap_or(""),
            egui::FontId::proportional(12.0),
            theme::TEXT_PRIMARY(),
        );
        if current.0 == i {
            let tc = Pos2::new(x + w - 12.0, hdr.center().y);
            let pts = if current.1 {
                vec![
                    Pos2::new(tc.x - 3.5, tc.y - 2.0),
                    Pos2::new(tc.x + 3.5, tc.y - 2.0),
                    Pos2::new(tc.x, tc.y + 2.5),
                ]
            } else {
                vec![
                    Pos2::new(tc.x - 3.5, tc.y + 2.0),
                    Pos2::new(tc.x + 3.5, tc.y + 2.0),
                    Pos2::new(tc.x, tc.y - 2.5),
                ]
            };
            p.add(egui::Shape::convex_polygon(pts, theme::ACCENT_BLUE(), Stroke::NONE));
        }
        x += w;
        p.line_segment(
            [Pos2::new(x, hdr.top() + 2.0), Pos2::new(x, hdr.bottom() - 2.0)],
            Stroke::new(1.0, theme::BORDER_LIGHT()),
        );
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.x >= cell.left() && pos.x < cell.right() {
                    *new_sort = if current.0 == i { (i, !current.1) } else { (i, false) };
                }
            }
        }
    }
    columns::resize_handles(ui, id, hdr.left(), hdr.top(), hdr.bottom(), widths);
}

/// Height of the column titles of the objects lists.
const HEADER_H: f32 = 24.0;

/// Reserves the place of the column titles above an objects list. The titles
/// are drawn there by `sticky_header` once the rows (and their scroll) are known.
fn header_slot(ui: &mut egui::Ui) -> Rect {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, HEADER_H), Sense::hover());
    r
}

/// Column titles that stay in `slot` while the rows scroll vertically under
/// them, and follow the horizontal scroll (`x_offset`) of the rows.
#[allow(clippy::too_many_arguments)]
fn sticky_header(
    ui: &mut egui::Ui,
    slot: Rect,
    x_offset: f32,
    total_w: f32,
    id: egui::Id,
    widths: &mut [f32],
    headers: &[&str],
    current: (usize, bool),
    new_sort: &mut (usize, bool),
) {
    let mut hui = ui.new_child(egui::UiBuilder::new().max_rect(slot));
    hui.set_clip_rect(slot.intersect(ui.clip_rect()));
    let resp = hui.interact(slot, id.with("sticky_header"), Sense::click());
    let hdr = Rect::from_min_size(
        Pos2::new(slot.left() - x_offset, slot.top()),
        Vec2::new(total_w.max(slot.width() + x_offset), slot.height()),
    );
    sortable_header(&mut hui, id, hdr, &resp, widths, headers, current, new_sort);
}

/// Column widths fitted to the titles and the values of an objects list
/// (`first_pad` leaves room for the icon of the first column).
fn fitted_widths(ui: &egui::Ui, headers: &[&str], rows: &[Vec<String>], first_pad: f32) -> Vec<f32> {
    headers
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let pad = if i == 0 { first_pad + 8.0 } else { 14.0 };
            let cells = columns::fit(ui, "", 12.0, rows.iter().map(|r| r[i].as_str()), 12.0, pad, 60.0);
            // Title plus the sort arrow.
            cells.max((columns::text_w(ui, h, 12.0) + 30.0).min(columns::MAX_AUTO_W))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Saved profiles of the data transfer dialog
// ---------------------------------------------------------------------------

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct TransferProfile {
    src_conn: String,
    src_db: String,
    to_file: bool,
    dst_conn: String,
    dst_db: String,
    file_path: String,
    opts: transfer::TransferOptions,
    tables: Vec<String>,
}

fn transfer_profiles_path() -> Option<PathBuf> {
    Some(settings::app_dir().join("transfer_profiles.json"))
}

fn read_transfer_profiles() -> std::collections::BTreeMap<String, TransferProfile> {
    transfer_profiles_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_transfer_profiles(map: &std::collections::BTreeMap<String, TransferProfile>) -> Result<(), String> {
    let path = transfer_profiles_path().ok_or(tr("No se encontró la carpeta de configuración"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(map).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| tf!("No se pudo guardar el perfil: {}", e))
}

fn transfer_profile_names() -> Vec<String> {
    read_transfer_profiles().keys().cloned().collect()
}

fn save_transfer_profile(name: &str, t: &TransferDialog) -> Result<(), String> {
    let mut map = read_transfer_profiles();
    map.insert(
        name.to_string(),
        TransferProfile {
            src_conn: t.src_conn.clone(),
            src_db: t.src_db.clone(),
            to_file: t.to_file,
            dst_conn: t.dst_conn.clone(),
            dst_db: t.dst_db.clone(),
            file_path: t.file_path.clone(),
            opts: t.opts.clone(),
            tables: t.selected_tables(),
        },
    );
    write_transfer_profiles(&map)
}

fn load_transfer_profile(name: &str, t: &mut TransferDialog) -> Result<(), String> {
    let map = read_transfer_profiles();
    let p = map.get(name).ok_or_else(|| tf!("No existe el perfil «{}»", name))?;
    t.src_conn = p.src_conn.clone();
    t.src_db = p.src_db.clone();
    t.to_file = p.to_file;
    t.dst_conn = p.dst_conn.clone();
    t.dst_db = p.dst_db.clone();
    t.file_path = p.file_path.clone();
    t.opts = p.opts.clone();
    t.preselect = p.tables.clone();
    t.tables_for = (String::new(), String::new());
    t.profile_name = name.to_string();
    Ok(())
}

fn delete_transfer_profile(name: &str) {
    let mut map = read_transfer_profiles();
    map.remove(name);
    let _ = write_transfer_profiles(&map);
}
