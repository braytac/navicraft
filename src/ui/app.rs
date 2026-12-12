use crate::db::{self, ActiveConnection};
use crate::icons;
use crate::models::{
    self, ConnectionConfig, DatabaseObjects, ObjectKind, QueryResult, TableDataPage,
    TableDesignData, TableSummary,
};
use crate::ui::connection_dialog::{ConnectionDialog, DialogOutcome};
use crate::ui::data_grid::{DataGrid, GridAction};
use crate::ui::design_editor::{ColAction, DesignEdit};
use crate::ui::theme;
use crate::db::{Backend as Pool, Dialect};
use crate::transfer;
use crate::ui::wizards::{
    ConnInfo, ExportOut, ExportWizard, FileTarget, ImportMode, ImportOut, ImportWizard, PickRequest,
    TransferDialog, TransferOut,
};
use egui::{
    Align, Color32, ComboBox, Frame, Key, Layout, Margin, Modifiers, Pos2, Rect, RichText,
    Rounding, ScrollArea, Sense, Stroke, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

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
    DataTab(usize),
}

enum ConfirmAction {
    Sql {
        conn_id: String,
        db: Option<String>,
        stmts: Vec<String>,
        ok_msg: String,
        after: AfterJob,
    },
    RemoveConnection(String),
    RemoveQuery { conn_id: String, db: String, name: String },
}

struct ConfirmModal {
    title: String,
    message: String,
    action: ConfirmAction,
}

enum PromptKind {
    SaveQuery { tab_id: usize },
    RenameQuery { conn_id: String, db: String, name: String },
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
    SelectItem(String, String, ObjectKind, String),
    Obj(String, String, ObjAction),
    Connect(String),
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
    CloseDb(String, String),
    EditDb(String, String),
    DropDb(String, String),
    DumpDb(String, String),
    RefreshDb(String, String),
    Paste(String, String, bool),
}

/// Right-click / toolbar actions on tables of the objects list.
enum ObjAction {
    NewObject(&'static str),
    EditObject(&'static str, String),
    DropObject(&'static str, String),
    RunRoutine(&'static str, String),
    OpenQuery(String),
    NewQuery,
    RenameQuery(String),
    DropQuery(String),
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
        loading: bool,
        saving: bool,
        grid: Option<DataGrid>,
        error: Option<String>,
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
}

impl WorkspaceTab {
    fn key_id(&self) -> usize {
        match self {
            Self::Objects => 0,
            Self::TableData { id, .. }
            | Self::TableDesign { id, .. }
            | Self::SqlQuery { id, .. }
            | Self::ObjectEditor { id, .. } => *id,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Objects => "Objetos".to_string(),
            Self::TableData { table, db, .. } => format!("{table} @{db}"),
            Self::TableDesign { table, .. } if table.is_empty() => "Sin título (Tabla)".to_string(),
            Self::TableDesign { table, .. } => format!("{table} (Diseño)"),
            Self::SqlQuery { title, .. } => title.clone(),
            Self::ObjectEditor { kind, orig_name, .. } => match orig_name {
                Some(n) => format!("{n} ({})", object_kind_label(kind)),
                None => format!("Sin título ({})", object_kind_label(kind)),
            },
        }
    }
}

/// Tables copied with "Copiar", waiting for "Pegar".
#[derive(Clone)]
struct TableClip {
    conn_id: String,
    db: String,
    tables: Vec<String>,
}

pub struct NavicraftApp {
    connections: Vec<ConnectionConfig>,
    active: HashMap<String, ConnectedState>,
    expanded_conns: HashSet<String>,
    connecting_conns: HashSet<String>,
    selected_conn_id: Option<String>,
    selected_db: Option<String>,
    selected_object: Option<String>,

    active_kind: ObjectKind,
    tabs: Vec<WorkspaceTab>,
    active_tab_idx: usize,
    next_tab_id: usize,
    query_counter: usize,

    sidebar_search: String,
    object_search: String,
    show_object_search: bool,
    sort_desc: bool,
    show_sidebar: bool,
    show_inspector: bool,
    grid_compact_view: bool,

    status_message: String,
    status_is_error: bool,

    connection_dialog: Option<ConnectionDialog>,
    editing_conn_index: Option<usize>,
    import_wizard: Option<ImportWizard>,
    export_wizard: Option<ExportWizard>,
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
    theme_initialized: bool,
}

impl NavicraftApp {
    pub fn new(screenshot_path: Option<PathBuf>) -> Self {
        let (bg_tx, bg_rx) = mpsc::channel();
        let connections = models::load_connections();
        let selected_conn_id = connections.first().map(|c| c.id.clone());

        Self {
            connections,
            active: HashMap::new(),
            expanded_conns: HashSet::new(),
            connecting_conns: HashSet::new(),
            selected_conn_id,
            selected_db: None,
            selected_object: None,

            active_kind: ObjectKind::Table,
            tabs: vec![WorkspaceTab::Objects],
            active_tab_idx: 0,
            next_tab_id: 1,
            query_counter: 1,

            sidebar_search: String::new(),
            object_search: String::new(),
            show_object_search: false,
            sort_desc: false,
            show_sidebar: true,
            show_inspector: false,
            grid_compact_view: false,

            status_message: String::new(),
            status_is_error: false,

            connection_dialog: None,
            editing_conn_index: None,
            import_wizard: None,
            export_wizard: None,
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
            theme_initialized: false,
        }
    }

    fn set_status(&mut self, msg: impl Into<String>, is_error: bool) {
        self.status_message = msg.into();
        self.status_is_error = is_error;
    }

    fn open_new_connection_dialog(&mut self) {
        self.editing_conn_index = None;
        self.connection_dialog = Some(ConnectionDialog::new(ConnectionConfig::default(), false));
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
        self.set_status(format!("Conectando a {}...", cfg.display_name()), false);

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
        self.expanded_conns.remove(conn_id);
        if self.selected_conn_id.as_deref() == Some(conn_id) {
            self.selected_db = None;
            self.selected_object = None;
        }
        self.set_status("Conexión cerrada.", false);
    }

    fn start_load_objects(&mut self, ctx: &egui::Context, conn_id: &str, db_name: &str) {
        let Some(pool) = self.active.get(conn_id).map(|s| s.conn.pool.clone()) else {
            return;
        };
        self.set_status(format!("Cargando objetos de `{db_name}`..."), false);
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
        let title = format!("Consulta {}", self.query_counter);
        self.query_counter += 1;
        let sql = initial_sql.unwrap_or_else(|| {
            let d = self
                .selected_conn_id
                .as_deref()
                .map(|c| self.dialect_of(c))
                .unwrap_or(Dialect::My);
            if let (Some(db), Some(obj)) = (&self.selected_db, &self.selected_object) {
                format!("SELECT * FROM {} LIMIT 100;", d.table(db, obj))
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
            page_size: 1000,
            loading: true,
            saving: false,
            grid: None,
            error: None,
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
            loading,
            error,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let Some(pool) = self.active.get(conn_id).map(|s| s.conn.pool.clone()) else {
            *loading = false;
            *error = Some("Conexión no activa.".to_string());
            return;
        };
        *loading = true;
        *error = None;
        let db_s = db.clone();
        let tbl_s = table.clone();
        let wc = where_clause.clone();
        let ob = order_by.clone();
        let limit = *page_size;
        let offset = (*page) * (*page_size);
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
            *error = Some("Conexión no activa.".to_string());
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
                        "PostgreSQL".into()
                    } else {
                        c.server_kind.label().to_string()
                    },
                    host: c.host.clone(),
                    port: c.port,
                    connected: st.is_some(),
                    connecting: self.connecting_conns.contains(&c.id),
                    version: st.map(|s| s.conn.server_version.clone()).unwrap_or_default(),
                    databases: st.map(|s| s.databases.clone()).unwrap_or_default(),
                }
            })
            .collect()
    }

    fn open_import_wizard(&mut self, conn_id: &str, db: &str, table: Option<String>) {
        let tables: Vec<String> = self
            .active
            .get(conn_id)
            .and_then(|s| s.objects_by_db.get(db))
            .map(|o| o.tables.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default();
        self.import_wizard = Some(ImportWizard::new(conn_id, db, tables, table));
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
                if req.save {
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
                            w.path = text;
                        }
                    }
                    FileTarget::Transfer => {
                        if let Some(t) = app.transfer_dialog.as_mut() {
                            t.file_path = text;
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
            self.set_status("No hay tablas copiadas.", true);
            return;
        };
        if clip.conn_id != conn_id {
            // Between connections: open the data transfer dialog.
            let mut dlg = TransferDialog::new(&clip.conn_id, &clip.db, conn_id, db_name, clip.tables.clone(), with_data);
            dlg.profiles = transfer_profile_names();
            self.transfer_dialog = Some(dlg);
            self.load_transfer_tables(ctx);
            return;
        }
        let Some(pool) = self.pool_of(conn_id) else {
            self.set_status("La conexión no está abierta.", true);
            return;
        };
        let (src_db, dst_db) = (clip.db.clone(), db_name.to_string());
        let tables = clip.tables.clone();
        let cid = conn_id.to_string();
        let dst_name = db_name.to_string();
        self.set_status("Pegando tablas...", false);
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
                            ..Default::default()
                        },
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
                        w.done = Some(Err("La conexión no está abierta.".into()));
                        return;
                    };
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
                ExportOut::Start => {
                    let Some(pool) = self.active.get(&w.conn_id).map(|s| s.conn.pool.clone()) else {
                        w.done = Some(Err("La conexión no está abierta.".into()));
                        return;
                    };
                    let mut path = std::path::PathBuf::from(w.path.trim());
                    if path.extension().is_none() {
                        path.set_extension(w.format.ext());
                    }
                    let job = transfer::ExportJob {
                        table: w.table.clone(),
                        where_clause: if w.use_filter { w.where_clause.clone() } else { String::new() },
                        order_by: w.order_by.clone(),
                        format: w.format,
                        path,
                        header: w.header,
                        delimiter: w.delimiter,
                        quote: w.quote,
                        null_text: w.null_text.clone(),
                    };
                    w.running = true;
                    w.done = None;
                    let log = w.log.clone();
                    let dbn = w.db.clone();
                    let repaint = ctx.clone();
                    self.spawn_task(
                        ctx,
                        move || {
                            transfer::export_rows(&pool, &dbn, &job, &|m| {
                                if let Ok(mut l) = log.lock() {
                                    l.push(m);
                                }
                                repaint.request_repaint();
                            })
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
                    Ok(()) => self.set_status(format!("Perfil «{name}» guardado."), false),
                    Err(e) => self.set_status(e, true),
                }
            }
            TransferOut::LoadProfile(name) => match load_transfer_profile(&name, t) {
                Ok(()) => {
                    let ids = [t.src_conn.clone(), t.dst_conn.clone()];
                    self.set_status(format!("Perfil «{name}» cargado."), false);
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
                    t.done = Some(Err("La conexión de origen no está abierta.".into()));
                    return;
                };
                let tables = t.selected_tables();
                t.running = true;
                t.done = None;
                let log = t.log.clone();
                let repaint = ctx.clone();
                let push = move |m: String| {
                    if let Ok(mut l) = log.lock() {
                        l.push(m);
                    }
                    repaint.request_repaint();
                };
                if t.to_file {
                    let (src_db, path, with_data) = (t.src_db.clone(), t.file_path.clone(), t.opts.create_records);
                    self.spawn_task(
                        ctx,
                        move || {
                            push(format!("Volcando {} tabla(s)...", tables.len()));
                            let r = db::dump_sql(&src, &src_db, Some(&tables), with_data, std::path::Path::new(&path));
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
                        t.done = Some(Err("La conexión de destino no está abierta.".into()));
                        return;
                    };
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
            AfterJob::DataTab(tab_id) => self.fetch_table_data_for_tab(ctx, tab_id),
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
        let Some(pool) = self.pool_of(conn_id) else {
            self.set_status("La conexión no está abierta.", true);
            return;
        };
        self.set_status("Ejecutando...", false);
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
                    app.set_status("Lista de bases de datos actualizada.", false);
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
        let Some(sql) = edit.sql(db) else {
            self.set_status("No hay cambios que guardar.", false);
            return;
        };
        let Some(pool) = self.active.get(conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            self.set_status("La conexión no está abierta.", true);
            return;
        };
        *saving = true;
        let new_name = edit.table_name.trim().to_string();
        let (cid, db_s) = (conn_id.clone(), db.clone());
        let db_run = db_s.clone();
        self.spawn_task(
            ctx,
            move || db::run_statements(&pool, Some(&db_run), &[sql]),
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
                        app.set_status(format!("Tabla `{new_name}` guardada."), false);
                        app.fetch_design_for_tab(ctx, tab_id);
                        app.start_load_objects(ctx, &cid, &db_s);
                    }
                    Err(e) => app.set_status(e, true),
                }
            },
        );
    }

    fn handle_tree_action(&mut self, ctx: &egui::Context, action: TreeAction) {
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
            TreeAction::SelectItem(id, d, k, name) => {
                self.select_database(ctx, &id, &d, false);
                self.active_kind = k;
                self.selected_object = Some(name);
                self.tree_level = 3;
            }
            TreeAction::Obj(id, d, a) => {
                self.selected_conn_id = Some(id);
                self.selected_db = Some(d);
                self.handle_obj_action(ctx, a);
            }
            TreeAction::Connect(id) => self.start_connect(ctx, &id),
            TreeAction::Disconnect(id) => self.disconnect_conn(&id),
            TreeAction::Reconnect(id) => {
                self.disconnect_conn(&id);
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
                    title: "Eliminar conexión".into(),
                    message: format!("¿Seguro que deseas eliminar la conexión «{name}»?"),
                    action: ConfirmAction::RemoveConnection(id),
                });
            }
            TreeAction::DuplicateConn(idx) => {
                if let Some(mut cfg) = self.connections.get(idx).cloned() {
                    cfg.id = models::generate_id();
                    cfg.name = format!("{} (copia)", cfg.display_name());
                    self.connections.insert(idx + 1, cfg);
                    match models::save_connections(&self.connections) {
                        Ok(()) => self.set_status("Conexión duplicada.", false),
                        Err(e) => self.set_status(e, true),
                    }
                }
            }
            TreeAction::NewDb(id) => {
                let pg = self.dialect_of(&id) == Dialect::Pg;
                self.prompt = Some(PromptModal {
                    title: "Nueva Base de datos".into(),
                    kind: PromptKind::NewDatabase { conn_id: id },
                    value: String::new(),
                    charset: if pg { "UTF8".into() } else { "utf8mb4".into() },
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
                    title: "Ejecutar Archivo SQL".into(),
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
                self.set_status(format!("Base de datos `{d}` cerrada."), false);
            }
            TreeAction::EditDb(id, d) => {
                let Some(pool) = self.pool_of(&id) else { return };
                let d2 = d.clone();
                self.spawn_task(
                    ctx,
                    move || db::database_charset(&pool, &d2),
                    move |app, _ctx, res| match res {
                        Ok((cs, col)) => {
                            app.prompt = Some(PromptModal {
                                title: format!("Editar Base de Datos «{d}»"),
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
                    title: "Eliminar Base de datos".into(),
                    message: format!(
                        "¿Seguro que deseas eliminar la base de datos `{d}` y TODO su contenido?\nEsta acción no se puede deshacer."
                    ),
                    action: ConfirmAction::Sql {
                        conn_id: id.clone(),
                        db: None,
                        stmts: vec![format!("DROP DATABASE {}", self.dialect_of(&id).q(&d))],
                        ok_msg: format!("Base de datos `{d}` eliminada."),
                        after: AfterJob::Databases(id),
                    },
                });
            }
            TreeAction::DumpDb(id, d) => {
                self.prompt = Some(PromptModal {
                    title: format!("Archivo de volcado SQL «{d}»"),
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

    fn handle_obj_action(&mut self, ctx: &egui::Context, action: ObjAction) {
        let (Some(cid), Some(dbn)) = (self.selected_conn_id.clone(), self.selected_db.clone()) else {
            return;
        };
        let dialect = self.dialect_of(&cid);
        let pg = dialect == Dialect::Pg;
        let fq = |t: &str| dialect.table(&dbn, t);
        match action {
            ObjAction::CopyTables(list) => {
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
                    format!("{n} tabla(s) copiada(s). Usa «Pegar» sobre otra base de datos."),
                    false,
                );
            }
            ObjAction::Paste(with_data) => self.paste_tables(ctx, &cid, &dbn, with_data),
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
                let kind = "TABLE";
                self.confirm = Some(ConfirmModal {
                    title: "Eliminar Tabla".into(),
                    message: format!("¿Seguro que deseas eliminar `{dbn}`.`{t}`?"),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![format!("DROP {kind} {}", fq(&t))],
                        ok_msg: format!("Se eliminó `{t}`."),
                        after: AfterJob::Objects(cid.clone(), dbn.clone()),
                    },
                });
            }
            ObjAction::Truncate(t) => {
                self.confirm = Some(ConfirmModal {
                    title: "Vaciar Tabla".into(),
                    message: format!(
                        "¿Vaciar `{t}`? Se borran todas las filas y se reinicia el auto incremento."
                    ),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![if pg {
                            format!("TRUNCATE TABLE {} RESTART IDENTITY", fq(&t))
                        } else {
                            format!("TRUNCATE TABLE {}", fq(&t))
                        }],
                        ok_msg: format!("Tabla `{t}` vaciada."),
                        after: AfterJob::Objects(cid.clone(), dbn.clone()),
                    },
                });
            }
            ObjAction::Empty(t) => {
                self.confirm = Some(ConfirmModal {
                    title: "Borrar contenido de la tabla".into(),
                    message: format!(
                        "¿Borrar todas las filas de `{t}`? (el auto incremento se conserva)"
                    ),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![format!("DELETE FROM {}", fq(&t))],
                        ok_msg: format!("Contenido de `{t}` borrado."),
                        after: AfterJob::Objects(cid.clone(), dbn.clone()),
                    },
                });
            }
            ObjAction::Duplicate(t) => {
                self.prompt = Some(PromptModal {
                    title: format!("Duplicar Tabla «{t}»"),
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
                self.export_wizard = Some(ExportWizard::new(&cid, &dbn, &t, "", ""));
            }
            ObjAction::Dump(t) => {
                self.prompt = Some(PromptModal {
                    title: format!("Archivo de volcado SQL «{t}»"),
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
                let sql = if pg {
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
                self.set_status("Nombre copiado al portapapeles.", false);
            }
            ObjAction::Rename(t) => {
                self.prompt = Some(PromptModal {
                    title: format!("Renombrar «{t}»"),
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
            ObjAction::DropObject(k, n) => {
                let what = object_kind_label(k);
                self.confirm = Some(ConfirmModal {
                    title: format!("Eliminar {what}"),
                    message: format!("¿Seguro que deseas eliminar {} `{dbn}`.`{n}`?", what.to_lowercase()),
                    action: ConfirmAction::Sql {
                        conn_id: cid.clone(),
                        db: None,
                        stmts: vec![format!("DROP {k} {}", fq(&n))],
                        ok_msg: format!("{what} `{n}` eliminada."),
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
                self.set_status("Completa los parámetros y pulsa Ejecutar.", false);
            }
            ObjAction::OpenQuery(n) => self.open_saved_query(&n),
            ObjAction::NewQuery => {
                self.selected_object = None;
                self.open_new_query_tab(Some(String::new()));
            }
            ObjAction::RenameQuery(n) => {
                self.prompt = Some(PromptModal {
                    title: format!("Renombrar consulta «{n}»"),
                    value: n.clone(),
                    kind: PromptKind::RenameQuery { conn_id: cid, db: dbn, name: n },
                    charset: String::new(),
                    collation: String::new(),
                    flag: false,
                });
            }
            ObjAction::DropQuery(n) => {
                self.confirm = Some(ConfirmModal {
                    title: "Eliminar Consulta".into(),
                    message: format!("¿Eliminar la consulta guardada «{n}»?"),
                    action: ConfirmAction::RemoveQuery { conn_id: cid, db: dbn, name: n },
                });
            }
        }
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
                message: "Selecciona y conecta una base de datos primero.".to_string(),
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
                message: "La conexión seleccionada no está conectada.".to_string(),
                is_error: true,
            });
            return;
        };
        *conn_id = Some(cid);
        *running = true;
        let sql_text = sql.clone();
        let db_opt = db.clone();
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let res = db::execute_sql(&pool, db_opt.as_deref(), &sql_text);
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
                            let kind = models::ServerKind::from_version(&ver);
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
                            self.set_status(format!("Conectado ({ver})"), false);
                            let mut changed = false;
                            if let Some(c) = self.connections.iter_mut().find(|c| c.id == conn_id) {
                                if kind != models::ServerKind::Unknown && c.server_kind != kind {
                                    c.server_kind = kind;
                                    changed = true;
                                }
                                if kind == models::ServerKind::Postgres && c.engine != models::DbEngine::Postgres {
                                    c.engine = models::DbEngine::Postgres;
                                    changed = true;
                                }
                            }
                            if changed {
                                let _ = models::save_connections(&self.connections);
                            }
                        }
                        Err(err) => {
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
                        let count = objs.tables.len();
                        if let Some(state) = self.active.get_mut(&conn_id) {
                            state.objects_by_db.insert(db.clone(), objs);
                        }
                        self.set_status(format!("`{db}` cargado ({count} tablas)"), false);
                    }
                    Err(err) => self.set_status(err, true),
                },
                BackgroundEvent::TableDataLoaded { tab_id, result } => {
                    let pg_tabs: Vec<usize> = self.pg_tab_ids();
                    if let Some(WorkspaceTab::TableData {
                        loading,
                        grid,
                        error,
                        ..
                    }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                    {
                        *loading = false;
                        match result {
                            Ok(page) => {
                                let mut g = DataGrid::from_page(page);
                                g.pg = pg_tabs.contains(&tab_id);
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
                BackgroundEvent::QueryExecuted { tab_id, result } => {
                    let msg = result.message.clone();
                    let is_err = result.is_error;
                    if let Some(WorkspaceTab::SqlQuery {
                        running,
                        result: slot,
                        ..
                    }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
                    {
                        *running = false;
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
        let Some(objs) = self.current_db_objects() else {
            return 0;
        };
        match self.active_kind {
            ObjectKind::Table => objs.tables.len(),
            ObjectKind::View => objs.views.len(),
            ObjectKind::Function => objs.routines.len(),
            ObjectKind::Event => objs.events.len(),
            ObjectKind::User => objs.users.len(),
            ObjectKind::Query => objs.queries.len(),
            _ => objs.tables.len(),
        }
    }

    fn ui_menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        Frame::none()
            .fill(theme::BG_TOOLBAR)
            .inner_margin(Margin::symmetric(6.0, 2.0))
            .show(ui, |ui| {
                egui::menu::bar(ui, |ui| {
                    ui.menu_button("Archivo", |ui| {
                        if ui.button("Nueva Conexión...").clicked() {
                            self.open_new_connection_dialog();
                            ui.close_menu();
                        }
                        if ui.button("Nueva Consulta").clicked() {
                            self.open_new_query_tab(None);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Salir").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                    ui.menu_button("Editar", |ui| {
                        let has_sel = self.selected_conn_id.is_some();
                        if ui
                            .add_enabled(has_sel, egui::Button::new("Propiedades de Conexión..."))
                            .clicked()
                        {
                            if let Some(cid) = self.selected_conn_id.clone() {
                                if let Some(idx) = self.connections.iter().position(|c| c.id == cid) {
                                    self.open_edit_connection_dialog(idx);
                                }
                            }
                            ui.close_menu();
                        }
                    });
                    ui.menu_button("Ver", |ui| {
                        ui.checkbox(&mut self.show_sidebar, "Panel de Conexiones");
                        ui.checkbox(&mut self.show_inspector, "Panel de Detalles");
                        ui.checkbox(&mut self.grid_compact_view, "Vista compacta");
                    });
                    ui.menu_button("Favoritos", |ui| {
                        if self.connections.is_empty() {
                            ui.label("Sin conexiones guardadas");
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
                    ui.menu_button("Herramientas", |ui| {
                        if ui.button("Actualizar objetos").clicked() {
                            if let (Some(cid), Some(db)) =
                                (self.selected_conn_id.clone(), self.selected_db.clone())
                            {
                                self.start_load_objects(ctx, &cid, &db);
                            }
                            ui.close_menu();
                        }
                        if ui.button("Archivo de volcado SQL...").clicked() {
                            if let (Some(cid), Some(db)) =
                                (self.selected_conn_id.clone(), self.selected_db.clone())
                            {
                                self.tree_action = Some(TreeAction::DumpDb(cid, db));
                            }
                            ui.close_menu();
                        }
                        if ui.button("Ejecutar Archivo SQL...").clicked() {
                            if let Some(cid) = self.selected_conn_id.clone() {
                                self.tree_action =
                                    Some(TreeAction::RunSqlFile(cid, self.selected_db.clone()));
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Transferencia de datos...").clicked() {
                            let cid = self.selected_conn_id.clone().unwrap_or_default();
                            let db = self.selected_db.clone().unwrap_or_default();
                            let mut dlg = TransferDialog::new(&cid, &db, &cid, "", Vec::new(), true);
                            dlg.profiles = transfer_profile_names();
                            self.transfer_dialog = Some(dlg);
                            ui.close_menu();
                        }
                    });
                    ui.menu_button("Ventanas", |ui| {
                        if ui.button("Ir a Objetos").clicked() {
                            self.active_tab_idx = 0;
                            ui.close_menu();
                        }
                        if ui.button("Cerrar pestaña actual").clicked() && self.active_tab_idx > 0 {
                            self.tabs.remove(self.active_tab_idx);
                            self.active_tab_idx = self.active_tab_idx.saturating_sub(1);
                            ui.close_menu();
                        }
                    });
                    ui.menu_button("Ayuda", |ui| {
                        if ui.button("Acerca de navicraft").clicked() {
                            self.show_about = true;
                            ui.close_menu();
                        }
                    });
                });
            });
    }

    fn ui_toolbar(&mut self, ui: &mut egui::Ui) {
        Frame::none()
            .fill(theme::BG_TOOLBAR)
            .inner_margin(Margin::symmetric(8.0, 5.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    // Conexión button
                    if self
                        .toolbar_icon_button(ui, "Conexión", false, true, |p, c| {
                            icons::draw_connection_toolbar_icon(p, c);
                        })
                        .clicked()
                    {
                        self.open_new_connection_dialog();
                    }

                    // Nueva Consulta button
                    if self
                        .toolbar_icon_button(ui, "Nueva Consulta", false, true, |p, c| {
                            icons::draw_new_query_toolbar_icon(p, c);
                        })
                        .clicked()
                    {
                        self.open_new_query_tab(None);
                    }

                    ui.add_space(2.0);
                    let sep_rect = ui.allocate_space(Vec2::new(6.0, 44.0)).1;
                    ui.painter().line_segment(
                        [
                            Pos2::new(sep_rect.center().x, sep_rect.top() + 4.0),
                            Pos2::new(sep_rect.center().x, sep_rect.bottom() - 4.0),
                        ],
                        Stroke::new(1.0, theme::BORDER_LIGHT),
                    );

                    let sel_pg = self
                        .selected_conn_id
                        .as_deref()
                        .map(|c| self.dialect_of(c) == Dialect::Pg)
                        .unwrap_or(false);
                    for kind in ObjectKind::TOOLBAR_ITEMS {
                        let available = kind_available(kind) && !(sel_pg && kind == ObjectKind::Event);
                        let selected = available && self.active_kind == kind;
                        let resp = self.toolbar_icon_button(ui, kind.label(), selected, available, |p, c| {
                            icons::draw_object_toolbar_icon(p, kind, c);
                        });
                        let resp = if available {
                            resp
                        } else if sel_pg && kind == ObjectKind::Event {
                            resp.on_hover_text("PostgreSQL no tiene eventos programados")
                        } else {
                            resp.on_hover_text("Disponible próximamente")
                        };
                        if available && resp.clicked() {
                            if kind == ObjectKind::Backup {
                                if let (Some(cid), Some(db)) =
                                    (self.selected_conn_id.clone(), self.selected_db.clone())
                                {
                                    self.tree_action = Some(TreeAction::DumpDb(cid, db));
                                } else {
                                    self.set_status("Selecciona una base de datos para el volcado.", true);
                                }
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

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(34.0, 34.0), Sense::click());
                        icons::draw_profile_avatar(ui.painter(), rect.center());
                        if resp.clicked() {
                            self.show_about = true;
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
                Color32::from_rgb(168, 168, 168),
            );
            return resp;
        }

        if selected {
            ui.painter().rect_filled(rect, 3.0, theme::TOOLBAR_ACTIVE_BG);
            ui.painter().rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0, theme::TOOLBAR_ACTIVE_BORDER),
            );
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, 3.0, Color32::from_rgb(236, 240, 244));
        }

        let icon_center = Pos2::new(rect.center().x, rect.top() + 17.0);
        draw_icon(ui.painter(), icon_center);

        ui.painter().text(
            Pos2::new(rect.center().x, rect.bottom() - 8.5),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.5),
            theme::TEXT_PRIMARY,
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
                for (idx, cfg) in conn_list.iter().enumerate() {
                    let id = cfg.id.clone();
                    let conn_pg = self.dialect_of(&id) == Dialect::Pg;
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
                        format!("{} (conectando...)", cfg.display_name())
                    } else {
                        cfg.display_name().to_string()
                    };
                    let kind = if cfg.is_postgres() { models::ServerKind::Postgres } else { cfg.server_kind };
                    let logos = self.server_logos.as_ref();
                    let (resp, arrow) = tree_row(ui, 0, true, is_expanded, selected, &label, |p, c| {
                        icons::draw_server_icon(p, c, is_connected, kind, logos);
                    });
                    let resp = resp.on_hover_text(format!(
                        "{} · {}:{}",
                        kind.label(),
                        cfg.host,
                        cfg.port
                    ));
                    if arrow || resp.double_clicked() {
                        act = Some(TreeAction::ToggleConn(id.clone()));
                    } else if resp.clicked() || resp.secondary_clicked() {
                        act = Some(TreeAction::SelectConn(id.clone()));
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(230.0);
                        if is_connected {
                            if menu_item(ui, true, "Cerrar Conexión", "") {
                                act = Some(TreeAction::Disconnect(id.clone()));
                            }
                        } else if menu_item(ui, !is_connecting, "Abrir Conexión", "") {
                            act = Some(TreeAction::Connect(id.clone()));
                        }
                        ui.separator();
                        if menu_item(ui, true, "Editar Conexión", "") {
                            act = Some(TreeAction::EditConn(idx));
                        }
                        if menu_item(ui, true, "Nueva conexión", "") {
                            act = Some(TreeAction::NewConn);
                        }
                        if menu_item(ui, true, "Eliminar conexión", "Del") {
                            act = Some(TreeAction::RemoveConn(id.clone()));
                        }
                        if menu_item(ui, true, "Duplicar conexión", "") {
                            act = Some(TreeAction::DuplicateConn(idx));
                        }
                        ui.separator();
                        if menu_item(ui, is_connected, "Nueva Base de datos", "") {
                            act = Some(TreeAction::NewDb(id.clone()));
                        }
                        if menu_item(ui, is_connected, "Nueva Consulta", "Ctrl+Q") {
                            act = Some(TreeAction::NewQuery(id.clone(), None));
                        }
                        ui.separator();
                        if menu_item(ui, is_connected, "Ejecutar Archivo SQL...", "") {
                            act = Some(TreeAction::RunSqlFile(id.clone(), None));
                        }
                        if menu_item(ui, is_connected, "Recargar (reconectar)", "") {
                            act = Some(TreeAction::Reconnect(id.clone()));
                        }
                        ui.separator();
                        if menu_item(ui, is_connected, "Actualizar", "F5") {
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
                        let (resp, arrow) = tree_row(ui, 1, true, db_expanded, same_db && self.tree_level == 1, &d, |p, c| {
                            draw_db_icon(p, c, open);
                        });
                        if arrow || resp.double_clicked() {
                            act = Some(TreeAction::ToggleDb(id.clone(), d.clone()));
                        } else if resp.clicked() || resp.secondary_clicked() {
                            act = Some(TreeAction::SelectDb(id.clone(), d.clone()));
                        }
                        resp.context_menu(|ui| {
                            ui.set_min_width(250.0);
                            if open {
                                if menu_item(ui, true, "Cerrar Base de datos", "") {
                                    act = Some(TreeAction::CloseDb(id.clone(), d.clone()));
                                }
                            } else if menu_item(ui, true, "Abrir Base de datos", "Enter") {
                                act = Some(TreeAction::OpenDb(id.clone(), d.clone()));
                            }
                            ui.separator();
                            if menu_item(ui, true, "Editar Base de Datos", "") {
                                act = Some(TreeAction::EditDb(id.clone(), d.clone()));
                            }
                            if menu_item(ui, true, "Nueva Base de datos", "") {
                                act = Some(TreeAction::NewDb(id.clone()));
                            }
                            if menu_item(ui, true, "Eliminar Base de datos", "Del") {
                                act = Some(TreeAction::DropDb(id.clone(), d.clone()));
                            }
                            ui.separator();
                            if menu_item(ui, true, "Nueva Tabla", "") {
                                act = Some(TreeAction::Obj(id.clone(), d.clone(), ObjAction::NewTable));
                            }
                            if menu_item(ui, true, "Nueva Vista", "") {
                                act = Some(TreeAction::Obj(id.clone(), d.clone(), ObjAction::NewObject("VIEW")));
                            }
                            if menu_item(ui, true, "Nueva Consulta", "Ctrl+Q") {
                                act = Some(TreeAction::NewQuery(id.clone(), Some(d.clone())));
                            }
                            ui.separator();
                            if menu_item(ui, can_paste, "Pegar solo estructura", "") {
                                act = Some(TreeAction::Paste(id.clone(), d.clone(), false));
                            }
                            if menu_item(ui, can_paste, "Pegar estructura y datos", "") {
                                act = Some(TreeAction::Paste(id.clone(), d.clone(), true));
                            }
                            ui.separator();
                            if menu_item(ui, true, "Ejecutar Archivo SQL...", "") {
                                act = Some(TreeAction::RunSqlFile(id.clone(), Some(d.clone())));
                            }
                            if menu_item(ui, true, "Archivo de volcado SQL...", "") {
                                act = Some(TreeAction::DumpDb(id.clone(), d.clone()));
                            }
                            ui.separator();
                            if menu_item(ui, true, "Actualizar", "F5") {
                                act = Some(TreeAction::RefreshDb(id.clone(), d.clone()));
                            }
                        });

                        let Some(objs) = objs else { continue };
                        if !db_expanded {
                            continue;
                        }
                        for cat in TREE_CATEGORIES {
                            if conn_pg && cat == ObjectKind::Event {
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
                                if let Some(a) = object_menu(ui, cat, None, "", can_paste, conn_pg) {
                                    act = Some(TreeAction::Obj(id.clone(), d.clone(), a));
                                }
                            });
                            if !cat_expanded {
                                continue;
                            }
                            for (name, sub) in category_items(objs, cat) {
                                let item_sel = same_db
                                    && self.active_kind == cat
                                    && self.tree_level == 3
                                    && self.selected_object.as_deref() == Some(name.as_str());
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
                                    act = Some(TreeAction::SelectItem(id.clone(), d.clone(), cat, name.clone()));
                                }
                                resp.context_menu(|ui| {
                                    if let Some(a) = object_menu(ui, cat, Some(&name), sub, can_paste, conn_pg) {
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
                    if menu_item(ui, true, "Nueva conexión", "") {
                        act = Some(TreeAction::NewConn);
                    }
                });
            });
        if let Some(a) = act {
            self.tree_action = Some(a);
        }

        // Bottom sidebar search box matching picture-1.png
        Frame::none()
            .fill(theme::BG_HEADER)
            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT))
            .inner_margin(Margin::symmetric(6.0, 3.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (s_rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                    let sc = Pos2::new(s_rect.center().x - 1.0, s_rect.center().y - 1.0);
                    ui.painter().circle_stroke(sc, 3.8, Stroke::new(1.2, theme::TEXT_MUTED));
                    ui.painter().line_segment(
                        [Pos2::new(sc.x + 2.7, sc.y + 2.7), Pos2::new(sc.x + 5.5, sc.y + 5.5)],
                        Stroke::new(1.3, theme::TEXT_MUTED),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.sidebar_search)
                            .desired_width(ui.available_width() - 22.0)
                            .hint_text("Búsqueda"),
                    );
                });
            });
    }

    fn ui_central_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Tab bar
        let mut close_tab_idx: Option<usize> = None;
        let mut close_others: Option<usize> = None;
        Frame::none()
            .fill(theme::BG_HEADER)
            .inner_margin(Margin::symmetric(4.0, 0.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for idx in 0..self.tabs.len() {
                        let active = idx == self.active_tab_idx;
                        let title = self.tabs[idx].label();
                        let bg = if active {
                            theme::BG_PANEL
                        } else {
                            Color32::from_rgb(236, 236, 236)
                        };
                        Frame::none()
                            .fill(bg)
                            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT))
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
                                            RichText::new(title).size(12.0).color(theme::TEXT_PRIMARY),
                                        )
                                        .sense(Sense::click()),
                                    );
                                    if text_resp.clicked() {
                                        self.active_tab_idx = idx;
                                    }
                                    if text_resp.middle_clicked() && idx > 0 {
                                        close_tab_idx = Some(idx);
                                    }
                                    text_resp.context_menu(|ui| {
                                        ui.set_min_width(200.0);
                                        if menu_item(ui, idx > 0, "Cerrar", "Ctrl+W") {
                                            close_tab_idx = Some(idx);
                                        }
                                        if menu_item(ui, true, "Cerrar otras pestañas", "") {
                                            close_others = Some(idx);
                                        }
                                        if menu_item(ui, true, "Cerrar todas las pestañas", "") {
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
            self.tabs.retain(|t| matches!(t, WorkspaceTab::Objects) || t.key_id() == keep_id);
            self.active_tab_idx = self.tabs.len() - 1;
        }
        if let Some(idx) = close_tab_idx {
            self.tabs.remove(idx);
            if self.active_tab_idx >= self.tabs.len() {
                self.active_tab_idx = self.tabs.len().saturating_sub(1);
            }
        }

        Frame::none()
            .fill(theme::BG_PANEL)
            .stroke(Stroke::new(1.0, theme::BORDER_LIGHT))
            .show(ui, |ui| {
                let idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
                match idx {
                    0 => self.ui_objects_tab(ui, ctx),
                    _ => {
                        let tab_id = self.tabs[idx].key_id();
                        if matches!(self.tabs[idx], WorkspaceTab::TableData { .. }) {
                            self.ui_table_data_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::TableDesign { .. }) {
                            self.ui_table_design_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::SqlQuery { .. }) {
                            self.ui_sql_query_tab(ui, ctx, tab_id);
                        } else if matches!(self.tabs[idx], WorkspaceTab::ObjectEditor { .. }) {
                            self.ui_object_editor_tab(ui, ctx, tab_id);
                        }
                    }
                }
            });
    }

    fn ui_objects_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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
            .fill(theme::BG_PANEL)
            .inner_margin(Margin::symmetric(8.0, 5.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    match kind {
                        ObjectKind::Table => {
                            if action_button(ui, has_sel, 0, "Abrir Tabla").clicked() {
                                action = Some(ObjAction::Open(s()));
                            }
                            if action_button(ui, has_sel, 1, "Diseñar Tabla").clicked() {
                                action = Some(ObjAction::Design(s()));
                            }
                            if action_button(ui, has_db, 2, "Nueva Tabla").clicked() {
                                action = Some(ObjAction::NewTable);
                            }
                            if action_button(ui, has_sel, 3, "Eliminar Tabla").clicked() {
                                action = Some(ObjAction::Drop(s()));
                            }
                            if action_button(ui, has_db, 4, "Asistente de Importación").clicked() {
                                action = Some(ObjAction::Import);
                            }
                            if action_button(ui, has_sel, 5, "Asistente de Exportación").clicked() {
                                action = Some(ObjAction::Export(s()));
                            }
                        }
                        ObjectKind::View => {
                            if action_button(ui, has_sel, 0, "Abrir Vista").clicked() {
                                action = Some(ObjAction::Open(s()));
                            }
                            if action_button(ui, has_sel, 1, "Diseñar Vista").clicked() {
                                action = Some(ObjAction::EditObject("VIEW", s()));
                            }
                            if action_button(ui, has_db, 2, "Nueva Vista").clicked() {
                                action = Some(ObjAction::NewObject("VIEW"));
                            }
                            if action_button(ui, has_sel, 3, "Eliminar Vista").clicked() {
                                action = Some(ObjAction::DropObject("VIEW", s()));
                            }
                            if action_button(ui, has_sel, 5, "Asistente de Exportación").clicked() {
                                action = Some(ObjAction::Export(s()));
                            }
                        }
                        ObjectKind::Function => {
                            if action_button(ui, has_sel, 1, "Diseñar Función").clicked() {
                                action = Some(ObjAction::EditObject(sel_sub, s()));
                            }
                            if action_button(ui, has_db, 2, "Nueva Función").clicked() {
                                action = Some(ObjAction::NewObject("FUNCTION"));
                            }
                            if action_button(ui, has_db, 2, "Nuevo Procedimiento").clicked() {
                                action = Some(ObjAction::NewObject("PROCEDURE"));
                            }
                            if action_button(ui, has_sel, 3, "Eliminar Función").clicked() {
                                action = Some(ObjAction::DropObject(sel_sub, s()));
                            }
                            if action_button(ui, has_sel, 14, "Ejecutar Función").clicked() {
                                action = Some(ObjAction::RunRoutine(sel_sub, s()));
                            }
                        }
                        ObjectKind::Event => {
                            if action_button(ui, has_sel, 1, "Diseñar Evento").clicked() {
                                action = Some(ObjAction::EditObject("EVENT", s()));
                            }
                            if action_button(ui, has_db, 2, "Nuevo Evento").clicked() {
                                action = Some(ObjAction::NewObject("EVENT"));
                            }
                            if action_button(ui, has_sel, 3, "Eliminar Evento").clicked() {
                                action = Some(ObjAction::DropObject("EVENT", s()));
                            }
                        }
                        ObjectKind::Query => {
                            if action_button(ui, has_sel, 0, "Abrir Consulta").clicked() {
                                action = Some(ObjAction::OpenQuery(s()));
                            }
                            if action_button(ui, true, 2, "Nueva Consulta").clicked() {
                                action = Some(ObjAction::NewQuery);
                            }
                            if action_button(ui, has_sel, 1, "Renombrar Consulta").clicked() {
                                action = Some(ObjAction::RenameQuery(s()));
                            }
                            if action_button(ui, has_sel, 3, "Eliminar Consulta").clicked() {
                                action = Some(ObjAction::DropQuery(s()));
                            }
                        }
                        _ => {
                            ui.label(
                                RichText::new("Usuarios del servidor (solo lectura)")
                                    .size(12.0)
                                    .color(theme::TEXT_MUTED),
                            );
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (search_rect, search_resp) =
                            ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::click());
                        if search_resp.hovered() || self.show_object_search {
                            ui.painter().rect_filled(search_rect, 2.0, theme::SELECTION_BG);
                        }
                        let sc = Pos2::new(search_rect.center().x - 1.5, search_rect.center().y - 1.5);
                        ui.painter()
                            .circle_stroke(sc, 4.5, Stroke::new(1.5, theme::ACCENT_BLUE));
                        ui.painter().line_segment(
                            [Pos2::new(sc.x + 3.2, sc.y + 3.2), Pos2::new(sc.x + 6.5, sc.y + 6.5)],
                            Stroke::new(1.6, theme::ACCENT_BLUE),
                        );
                        if search_resp.clicked() {
                            self.show_object_search = !self.show_object_search;
                        }
                        if self.show_object_search {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.object_search)
                                    .desired_width(150.0)
                                    .hint_text("Filtrar objetos..."),
                            );
                        }
                    });
                });
            });

        ui.separator();

        if !has_db && kind != ObjectKind::User {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Abre una base de datos (doble clic en el árbol) para ver sus objetos.")
                        .color(theme::TEXT_MUTED),
                );
            });
        }

        match kind {
            ObjectKind::Table => {
                if let Some(a) = self.ui_table_objects_grid(ui) {
                    action = Some(a);
                }
            }
            ObjectKind::User => self.ui_users_grid(ui),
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
        let (headers, widths, rows): (Vec<&str>, Vec<f32>, Vec<(String, &'static str, Vec<String>)>) = {
            let Some(o) = self.current_db_objects() else {
                return None;
            };
            match kind {
                ObjectKind::View => (
                    vec!["Nombre", "Comentario"],
                    vec![260.0, 300.0],
                    o.views
                        .iter()
                        .map(|v| (v.name.clone(), "", vec![v.name.clone(), v.comment.clone()]))
                        .collect(),
                ),
                ObjectKind::Function => (
                    vec!["Nombre", "Tipo", "Retorno", "Definidor", "Modificado", "Comentario"],
                    vec![230.0, 120.0, 110.0, 160.0, 150.0, 200.0],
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
                    vec!["Nombre", "Estado", "Tipo", "Ejecución", "Comentario"],
                    vec![230.0, 110.0, 120.0, 170.0, 220.0],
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
                ObjectKind::Query => (
                    vec!["Nombre", "Fecha Modificada (UTC)", "Tamaño"],
                    vec![260.0, 190.0, 110.0],
                    o.queries
                        .iter()
                        .map(|q| {
                            (
                                q.name.clone(),
                                "",
                                vec![q.name.clone(), q.modified.clone(), format!("{} bytes", q.size)],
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
        rows.sort_by(|a, b| {
            let o = compare_cells(&a.2[sort_col], &b.2[sort_col]);
            if sort_desc {
                o.reverse()
            } else {
                o
            }
        });
        let total_w: f32 = widths.iter().sum();
        let can_paste = self.table_clip.is_some();
        let pg = self
            .selected_conn_id
            .as_deref()
            .map(|c| self.dialect_of(c) == Dialect::Pg)
            .unwrap_or(false);
        let mut new_sort = self.obj_sort;

        ScrollArea::both()
            .id_salt(("generic_objects", kind as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (hdr, hdr_resp) = ui.allocate_exact_size(
                    Vec2::new(total_w.max(ui.available_width()), 24.0),
                    Sense::click(),
                );
                sortable_header(ui, hdr, &hdr_resp, &widths, &headers, (sort_col, sort_desc), &mut new_sort);

                let row_h = if self.grid_compact_view { 19.0 } else { 22.0 };
                for (name, sub, cells) in &rows {
                    let selected = self.selected_object.as_deref() == Some(name.as_str());
                    let (rect, resp) = ui.allocate_exact_size(
                        Vec2::new(total_w.max(ui.available_width()), row_h),
                        Sense::click(),
                    );
                    if selected {
                        ui.painter().rect_filled(rect, 0.0, theme::SELECTION_BG);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(245, 249, 253));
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
                            theme::TEXT_PRIMARY,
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
                        if let Some(a) = object_menu(ui, kind, Some(name), sub, can_paste, pg) {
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
                    if let Some(a) = object_menu(ui, kind, None, "", can_paste, pg) {
                        action = Some(a);
                    }
                });
            });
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
        let pg = self
            .selected_conn_id
            .as_deref()
            .map(|c| self.dialect_of(c) == Dialect::Pg)
            .unwrap_or(false);
        let mut new_sort = self.obj_sort;

        let col_widths = [210.0, 130.0, 150.0, 125.0, 100.0, 95.0, 180.0];
        let headers = [
            "Nombre",
            "Valor de Auto Increm",
            "Fecha Modificada",
            "Longitud de Datos",
            "Tipo de Tabla",
            "Filas",
            "Comentario",
        ];

        ScrollArea::both()
            .id_salt("objects_table_grid")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Header row
                let header_h = 24.0;
                let total_w: f32 = col_widths.iter().sum();
                let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                    Vec2::new(total_w.max(ui.available_width()), header_h),
                    Sense::click(),
                );
                sortable_header(ui, hdr_rect, &hdr_resp, &col_widths, &headers, (sort_col, sort_desc), &mut new_sort);

                let row_h = if self.grid_compact_view { 19.0 } else { 22.0 };
                for item in &items {
                    let selected = self.selected_object.as_deref() == Some(&item.name);
                    let (row_rect, row_resp) = ui.allocate_exact_size(
                        Vec2::new(total_w.max(ui.available_width()), row_h),
                        Sense::click(),
                    );
                    if selected {
                        ui.painter().rect_filled(row_rect, 0.0, theme::SELECTION_BG);
                        ui.painter().rect_stroke(
                            Rect::from_min_size(row_rect.min, Vec2::new(col_widths[0], row_h)),
                            0.0,
                            Stroke::new(1.0, theme::SELECTION_BORDER),
                        );
                    } else if row_resp.hovered() {
                        ui.painter()
                            .rect_filled(row_rect, 0.0, Color32::from_rgb(245, 249, 253));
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
                        ui.painter().text(
                            Pos2::new(cx + pad, row_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            vals[i],
                            egui::FontId::proportional(12.0),
                            theme::TEXT_PRIMARY,
                        );
                        cx += w;
                    }

                    if row_resp.clicked() || row_resp.secondary_clicked() {
                        self.selected_object = Some(item.name.clone());
                    }
                    if row_resp.double_clicked() {
                        action = Some(ObjAction::Open(item.name.clone()));
                    }
                    let t = item.name.clone();
                    row_resp.context_menu(|ui| {
                        if let Some(a) = object_menu(ui, ObjectKind::Table, Some(&t), "", can_paste, pg) {
                            action = Some(a);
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
                        if let Some(a) = object_menu(ui, ObjectKind::Table, None, "", can_paste, pg) {
                            action = Some(a);
                        }
                    }
                });
            });
        self.obj_sort = new_sort;
        action
    }

    fn ui_users_grid(&self, ui: &mut egui::Ui) {
        let items = self
            .current_db_objects()
            .map(|o| o.users.clone())
            .unwrap_or_default();
        self.ui_simple_object_grid(
            ui,
            &["Usuario", "Host", "Plugin", "Bloqueado"],
            &items
                .iter()
                .map(|u| {
                    vec![
                        u.user.clone(),
                        u.host.clone(),
                        u.plugin.clone(),
                        u.account_locked.clone(),
                    ]
                })
                .collect::<Vec<_>>(),
        );
    }

    fn ui_simple_object_grid(&self, ui: &mut egui::Ui, headers: &[&str], rows: &[Vec<String>]) {
        ScrollArea::both()
            .id_salt("simple_objects_grid")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("simple_obj_table")
                    .striped(true)
                    .min_col_width(130.0)
                    .show(ui, |ui| {
                        for h in headers {
                            ui.label(RichText::new(*h).strong().size(12.0));
                        }
                        ui.end_row();
                        for row in rows {
                            for cell in row {
                                ui.label(RichText::new(cell).size(12.0));
                            }
                            ui.end_row();
                        }
                    });
            });
    }

    fn ui_table_data_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let mut reload = false;
        let mut save = false;
        let mut export: Option<(String, String, String, String, String)> = None;
        let mut import: Option<(String, String, String)> = None;
        let mut status: Option<(String, bool)> = None;
        let mut clipboard = self.clipboard.take();

        if let Some(WorkspaceTab::TableData {
            conn_id,
            db,
            table,
            where_clause,
            order_by,
            show_filter,
            page,
            page_size,
            loading,
            saving,
            grid,
            error,
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            let dirty = grid.as_ref().map(|g| g.is_dirty()).unwrap_or(false);
            let mut want_reload = false;

            // Toolbar (picture-7 style)
            Frame::none()
                .fill(theme::BG_PANEL)
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if action_button(ui, true, 6, "Filtro").clicked() {
                            *show_filter = !*show_filter;
                        }
                        if action_button(ui, true, 7, "Clasificar").clicked() {
                            *show_filter = true;
                        }
                        ui.separator();
                        if action_button(ui, true, 4, "Importar").clicked() {
                            import = Some((conn_id.clone(), db.clone(), table.clone()));
                        }
                        if action_button(ui, true, 5, "Exportar").clicked() {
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

            if *show_filter || !where_clause.is_empty() || !order_by.is_empty() {
                Frame::none()
                    .fill(theme::BG_HEADER)
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("WHERE").size(12.0).strong());
                            let r1 = ui.add(
                                egui::TextEdit::singleline(where_clause)
                                    .desired_width(300.0)
                                    .hint_text("ej. id > 10 AND nombre LIKE 'a%'"),
                            );
                            ui.label(RichText::new("ORDER BY").size(12.0).strong());
                            let r2 = ui.add(
                                egui::TextEdit::singleline(order_by)
                                    .desired_width(180.0)
                                    .hint_text("ej. `id` DESC"),
                            );
                            let enter = ui.input(|i| i.key_pressed(Key::Enter));
                            if (r1.lost_focus() || r2.lost_focus()) && enter {
                                *page = 0;
                                want_reload = true;
                            }
                            if ui.button("Aplicar").clicked() {
                                *page = 0;
                                want_reload = true;
                            }
                            if ui.button("Quitar").clicked() {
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
                    ui.label(RichText::new(err.as_str()).color(Color32::from_rgb(168, 34, 34)));
                } else if let Some(g) = grid.as_mut() {
                    for act in g.show(ui, tab_id, table, order_by, &mut clipboard) {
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
                .fill(theme::BG_HEADER)
                .inner_margin(Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let has_grid = grid.is_some();
                        let has_sel = grid.as_ref().and_then(|g| g.sel_row).is_some();
                        if small_icon_button(ui, 0, has_grid, "Añadir registro").clicked() {
                            if let Some(g) = grid.as_mut() {
                                g.add_row();
                            }
                        }
                        if small_icon_button(ui, 1, has_sel, "Eliminar registro").clicked() {
                            if let Some(g) = grid.as_mut() {
                                g.remove_selected();
                            }
                        }
                        if small_icon_button(ui, 2, dirty && !*saving, "Aplicar cambios (Ctrl+S)").clicked() {
                            save = true;
                        }
                        if small_icon_button(ui, 3, dirty, "Descartar cambios").clicked() {
                            if let Some(g) = grid.as_mut() {
                                g.discard();
                            }
                        }
                        if small_icon_button(ui, 4, true, "Actualizar (F5)").clicked() {
                            want_reload = true;
                        }
                        ui.add_space(8.0);
                        let info = if *saving {
                            "Guardando cambios...".to_string()
                        } else if *loading {
                            "Cargando...".to_string()
                        } else if dirty {
                            "Cambios sin guardar".to_string()
                        } else {
                            grid.as_ref().map(|g| g.selection_label()).unwrap_or_default()
                        };
                        ui.label(RichText::new(info).size(12.0));

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let total = grid.as_ref().map(|g| g.total_rows).unwrap_or(0);
                            let total_pages = total.div_ceil((*page_size).max(1)).max(1);
                            let last = total_pages - 1;
                            if small_icon_button(ui, 8, *page < last, "Última página").clicked() {
                                *page = last;
                                want_reload = true;
                            }
                            if small_icon_button(ui, 7, *page < last, "Página siguiente").clicked() {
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
                            if small_icon_button(ui, 6, *page > 0, "Página anterior").clicked() {
                                *page = page.saturating_sub(1);
                                want_reload = true;
                            }
                            if small_icon_button(ui, 5, *page > 0, "Primera página").clicked() {
                                *page = 0;
                                want_reload = true;
                            }
                            ui.add_space(10.0);
                            let rows_len = grid.as_ref().map(|g| g.rows.len()).unwrap_or(0);
                            let text = match grid.as_ref().and_then(|g| g.sel_row) {
                                Some(r) => format!(
                                    "Registro {} de {} en la página {}",
                                    r + 1,
                                    rows_len,
                                    *page + 1
                                ),
                                None => format!(
                                    "{rows_len} registros en la página {} · {total} en total",
                                    *page + 1
                                ),
                            };
                            ui.label(RichText::new(text).size(12.0).color(theme::TEXT_MUTED));
                        });
                    });
                });

            if want_reload {
                if dirty {
                    status = Some((
                        "Hay cambios sin guardar: aplícalos (✓) o descártalos (✕) antes de recargar.".into(),
                        true,
                    ));
                } else {
                    reload = true;
                }
            }
        }

        self.clipboard = clipboard;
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
            self.export_wizard = Some(ExportWizard::new(&cid, &db, &tbl, &w, &o));
        }
        if let Some((cid, db, tbl)) = import {
            self.open_import_wizard(&cid, &db, Some(tbl));
        }
    }

    fn ui_table_design_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let mut save = false;
        let mut reload = false;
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
                ui.label(RichText::new(err.as_str()).color(Color32::from_rgb(168, 34, 34)));
            }
            let Some(ed) = edit.as_mut() else {
                return;
            };
            let sql = ed.sql(db);
            let has_sel = ed.sel.is_some();

            Frame::none()
                .fill(theme::BG_PANEL)
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if action_button(ui, sql.is_some() && !*saving, 8, "Guardar").clicked() {
                            save = true;
                        }
                        ui.separator();
                        if action_button(ui, true, 2, "Añadir Campo").clicked() {
                            ed.apply(ColAction::Add);
                            *sub_tab = DesignSubTab::Columns;
                        }
                        if action_button(ui, true, 9, "Insertar Campo").clicked() {
                            ed.apply(ColAction::Insert);
                            *sub_tab = DesignSubTab::Columns;
                        }
                        if action_button(ui, has_sel, 3, "Eliminar Campo").clicked() {
                            ed.apply(ColAction::Remove);
                        }
                        if action_button(ui, has_sel, 10, "Clave Primaria").clicked() {
                            ed.apply(ColAction::TogglePk);
                        }
                        if action_button(ui, has_sel, 11, "Subir").clicked() {
                            ed.apply(ColAction::Up);
                        }
                        if action_button(ui, has_sel, 12, "Bajar").clicked() {
                            ed.apply(ColAction::Down);
                        }
                        ui.separator();
                        if action_button(ui, sql.is_some() && !ed.is_new(), 13, "Descartar cambios").clicked() {
                            reload = true;
                        }
                    });
                });

            Frame::none()
                .fill(theme::BG_HEADER)
                .inner_margin(Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Nombre de tabla:");
                        ui.add(
                            egui::TextEdit::singleline(&mut ed.table_name)
                                .desired_width(200.0)
                                .hint_text("nombre_de_tabla"),
                        );
                        if !ed.pg {
                            ui.label("Motor:");
                            ComboBox::from_id_salt(("design_engine", tab_id))
                                .selected_text(ed.engine.clone())
                                .width(110.0)
                                .show_ui(ui, |ui| {
                                    for e in ["InnoDB", "MyISAM", "Aria", "MEMORY", "CSV", "ARCHIVE"] {
                                        ui.selectable_value(&mut ed.engine, e.to_string(), e);
                                    }
                                });
                        }
                        if *saving {
                            ui.spinner();
                            ui.label("Guardando...");
                        } else if sql.is_some() {
                            ui.label(
                                RichText::new("● cambios sin guardar")
                                    .size(11.5)
                                    .color(Color32::from_rgb(196, 120, 20)),
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.selectable_value(sub_tab, DesignSubTab::Columns, "Campos");
                        ui.selectable_value(sub_tab, DesignSubTab::Indexes, "Índices");
                        ui.selectable_value(sub_tab, DesignSubTab::Preview, "Vista previa SQL");
                        if design.is_some() {
                            ui.selectable_value(sub_tab, DesignSubTab::Ddl, "DDL actual");
                        }
                    });
                });
            ui.separator();

            match *sub_tab {
                DesignSubTab::Columns => ed.show_columns(ui),
                DesignSubTab::Indexes => ed.show_indexes(ui),
                DesignSubTab::Preview => {
                    let mut text = sql.unwrap_or_else(|| "-- Sin cambios".to_string());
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
        if save {
            self.save_design_tab(ctx, tab_id);
        }
        if reload {
            self.fetch_design_for_tab(ctx, tab_id);
        }
    }

    fn ui_sql_query_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let mut should_run = false;
        let mut save_query: Option<bool> = None;
        let conn_options: Vec<(String, String)> = self
            .active
            .keys()
            .filter_map(|id| {
                self.connections
                    .iter()
                    .find(|c| &c.id == id)
                    .map(|c| (id.clone(), c.display_name().to_string()))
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
            ..
        }) = self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            Frame::none()
                .fill(theme::BG_HEADER)
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !*running,
                                egui::Button::new(if *running {
                                    "Ejecutando..."
                                } else {
                                    "▶ Ejecutar"
                                })
                                .fill(theme::ACCENT_BLUE),
                            )
                            .clicked()
                        {
                            should_run = true;
                        }
                        if ui.button("Limpiar").clicked() {
                            sql.clear();
                            *result = None;
                        }
                        if ui.button("Guardar").on_hover_text("Guardar consulta (Ctrl+S)").clicked() {
                            save_query = Some(false);
                        }
                        if ui.button("Guardar como...").clicked() {
                            save_query = Some(true);
                        }

                        ui.separator();
                        ui.label("Conexión:");
                        let current_conn_label = conn_id
                            .as_deref()
                            .and_then(|id| conn_options.iter().find(|(cid, _)| cid == id))
                            .map(|(_, n)| n.as_str())
                            .unwrap_or("(seleccionar)");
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

                        ui.label("Base de datos:");
                        let dbs = conn_id
                            .as_deref()
                            .and_then(|id| active_dbs.get(id))
                            .cloned()
                            .unwrap_or_default();
                        let current_db_label = db.as_deref().unwrap_or("(ninguna)");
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

            if ui.input(|i| i.modifiers.matches_logically(Modifiers::CTRL) && i.key_pressed(Key::Enter)) {
                should_run = true;
            }

            ui.separator();
            ScrollArea::vertical()
                .id_salt(("sql_editor_scroll", tab_id))
                .max_height(210.0)
                .show(ui, |ui| {
                    let editor = ui.add_sized(
                        [ui.available_width(), 190.0],
                        egui::TextEdit::multiline(sql)
                            .font(egui::TextStyle::Monospace)
                            .code_editor(),
                    );
                    editor.context_menu(|ui| {
                        ui.set_min_width(200.0);
                        if menu_item(ui, !*running, "Ejecutar", "Ctrl+Enter") {
                            should_run = true;
                        }
                        if menu_item(ui, true, "Copiar todo", "") {
                            ui.ctx().copy_text(sql.clone());
                        }
                        if menu_item(ui, true, "Limpiar", "") {
                            sql.clear();
                        }
                    });
                });

            ui.separator();
            if let Some(res) = result {
                let color = if res.is_error {
                    Color32::from_rgb(168, 34, 34)
                } else {
                    Color32::from_rgb(24, 112, 48)
                };
                Frame::none()
                    .fill(theme::BG_HEADER)
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(&res.message).size(12.0).color(color));
                    });
                if !res.columns.is_empty() {
                    ui_result_table(ui, &res.columns, &res.rows);
                }
            } else {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Escribe tu consulta SQL y pulsa ▶ Ejecutar (o Ctrl+Enter).")
                            .color(theme::TEXT_MUTED)
                            .size(12.0),
                    );
                });
            }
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
        ui.label(RichText::new("Detalles").strong().size(13.0));
        ui.separator();
        if let Some(cid) = &self.selected_conn_id {
            if let Some(cfg) = self.connections.iter().find(|c| &c.id == cid) {
                ui.label(RichText::new(cfg.display_name()).strong());
                ui.label(format!("Host: {}:{}", cfg.host, cfg.port));
                ui.label(format!("Usuario: {}", cfg.username));
                ui.label(format!("Servidor: {}", cfg.server_kind.label()));
                if cfg.ssh.enabled {
                    ui.label(format!("Túnel SSH: {}:{}", cfg.ssh.host, cfg.ssh.port));
                }
            }
            if let Some(state) = self.active.get(cid) {
                ui.label(
                    RichText::new(format!("Versión: {}", state.conn.server_version))
                        .size(11.5)
                        .color(theme::TEXT_MUTED),
                );
            }
        }
        if let Some(db) = &self.selected_db {
            ui.add_space(6.0);
            ui.label(format!("Base activa: {db}"));
        }
        if let Some(obj) = &self.selected_object {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Objeto: {obj}")).strong());
            if let Some(objs) = self.current_db_objects() {
                if let Some(tbl) = objs.tables.iter().find(|t| &t.name == obj) {
                    ui.label(format!("Motor: {}", tbl.engine));
                    ui.label(format!("Filas aprox.: {}", tbl.rows));
                    ui.label(format!("Tamaño: {}", tbl.formatted_data_length()));
                }
            }
        }
    }

    fn ui_status_bar(&mut self, ui: &mut egui::Ui) {
        Frame::none()
            .fill(theme::BG_HEADER)
            .inner_margin(Margin::symmetric(8.0, 3.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let count = self.current_object_count();
                    ui.label(
                        RichText::new(format!("{count} {}", self.active_kind.plural_label()))
                            .size(12.0),
                    );
                    if !self.status_message.is_empty() {
                        ui.separator();
                        let color = if self.status_is_error {
                            Color32::from_rgb(168, 34, 34)
                        } else {
                            theme::TEXT_MUTED
                        };
                        ui.label(RichText::new(&self.status_message).size(11.5).color(color));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if draw_status_toggle_icon(ui, self.show_inspector, 3)
                            .on_hover_text("Mostrar/Ocultar panel derecho")
                            .clicked()
                        {
                            self.show_inspector = !self.show_inspector;
                        }
                        if draw_status_toggle_icon(ui, self.show_sidebar, 2)
                            .on_hover_text("Mostrar/Ocultar panel de conexiones")
                            .clicked()
                        {
                            self.show_sidebar = !self.show_sidebar;
                        }
                        if draw_status_toggle_icon(ui, self.grid_compact_view, 1)
                            .on_hover_text("Vista compacta")
                            .clicked()
                        {
                            self.grid_compact_view = !self.grid_compact_view;
                        }
                        if draw_status_toggle_icon(ui, !self.grid_compact_view, 0)
                            .on_hover_text("Vista lista")
                            .clicked()
                        {
                            self.grid_compact_view = false;
                        }
                    });
                });
            });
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
                        self.set_status("Conexión guardada.", false);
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
                    if let Some(r) = dialog_buttons(ui, "Aceptar") {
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
                        ConfirmAction::RemoveQuery { conn_id, db, name } => {
                            match models::remove_saved_query(&conn_id, &db, &name) {
                                Ok(()) => {
                                    self.refresh_saved_queries(&conn_id, &db);
                                    self.selected_object = None;
                                    self.set_status(format!("Consulta «{name}» eliminada."), false);
                                }
                                Err(e) => self.set_status(e, true),
                            }
                        }
                        ConfirmAction::RemoveConnection(id) => {
                            self.disconnect_conn(&id);
                            self.connections.retain(|c| c.id != id);
                            if self.selected_conn_id.as_deref() == Some(id.as_str()) {
                                self.selected_conn_id = None;
                            }
                            match models::save_connections(&self.connections) {
                                Ok(()) => self.set_status("Conexión eliminada.", false),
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
        let prompt_pg = match self.prompt.as_ref().map(|m| &m.kind) {
            Some(PromptKind::NewDatabase { conn_id }) | Some(PromptKind::EditDatabase { conn_id, .. }) => {
                self.dialect_of(conn_id) == Dialect::Pg
            }
            _ => false,
        };
        if let Some(m) = &mut self.prompt {
            let mut open = true;
            egui::Window::new(m.title.clone())
                .id(egui::Id::new("prompt_modal"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    egui::Grid::new("prompt_grid").spacing([10.0, 8.0]).show(ui, |ui| {
                        match &m.kind {
                            PromptKind::RenameTable { .. } => {
                                ui.label("Nuevo nombre:");
                                ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(260.0));
                                ui.end_row();
                            }
                            PromptKind::DuplicateTable { .. } => {
                                ui.label("Nombre de la copia:");
                                ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(260.0));
                                ui.end_row();
                                ui.label("");
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut m.flag, true, "Estructura y datos");
                                    ui.radio_value(&mut m.flag, false, "Solo estructura");
                                });
                                ui.end_row();
                            }
                            PromptKind::NewDatabase { .. } | PromptKind::EditDatabase { .. } if prompt_pg => {
                                ui.label("Nombre de base de datos:");
                                ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(240.0));
                                ui.end_row();
                                if matches!(m.kind, PromptKind::NewDatabase { .. }) {
                                    ui.label("Codificación:");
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
                                    ui.label("Codificación:");
                                    ui.label(format!("{} · {}", m.charset, m.collation));
                                    ui.end_row();
                                }
                            }
                            PromptKind::NewDatabase { .. } | PromptKind::EditDatabase { .. } => {
                                if matches!(m.kind, PromptKind::NewDatabase { .. }) {
                                    ui.label("Nombre de base de datos:");
                                    ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(240.0));
                                    ui.end_row();
                                }
                                ui.label("Juego de caracteres:");
                                ComboBox::from_id_salt("prompt_charset")
                                    .selected_text(if m.charset.is_empty() {
                                        "(predeterminado)".to_string()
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
                                ui.label("Colación:");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut m.collation)
                                            .desired_width(200.0)
                                            .hint_text("(predeterminada)"),
                                    );
                                    let cs = m.charset.clone();
                                    ui.menu_button("▾", |ui| {
                                        if cs.is_empty() || cs == "binary" {
                                            ui.label("Elige un juego de caracteres");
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
                                ui.label("Archivo .sql:");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut m.value)
                                            .desired_width(300.0)
                                            .hint_text("Pulse «Examinar...» para elegir el archivo"),
                                    );
                                    if ui.button("Examinar...").clicked() {
                                        prompt_pick = Some(PickRequest::open(
                                            FileTarget::Prompt,
                                            "Elegir archivo SQL",
                                            vec![("SQL (*.sql)", &["sql"][..]), ("Todos", &["*"][..])],
                                            &m.value,
                                        ));
                                    }
                                });
                                ui.end_row();
                                ui.label("");
                                ui.label(
                                    RichText::new(match db {
                                        Some(d) => format!("Se ejecutará en `{d}`."),
                                        None => "Se ejecutará en la conexión (sin base de datos activa).".to_string(),
                                    })
                                    .size(11.5)
                                    .color(theme::TEXT_MUTED),
                                );
                                ui.end_row();
                            }
                            PromptKind::SaveQuery { .. } | PromptKind::RenameQuery { .. } => {
                                ui.label("Nombre de la consulta:");
                                ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(260.0));
                                ui.end_row();
                            }
                            PromptKind::DumpSql { .. } => {
                                ui.label("Guardar en:");
                                ui.horizontal(|ui| {
                                    ui.add(egui::TextEdit::singleline(&mut m.value).desired_width(300.0));
                                    if ui.button("Examinar...").clicked() {
                                        prompt_pick = Some(PickRequest::save(
                                            FileTarget::Prompt,
                                            "Guardar volcado SQL",
                                            vec![("SQL (*.sql)", &["sql"][..])],
                                            &m.value,
                                        ));
                                    }
                                });
                                ui.end_row();
                                ui.label("Contenido:");
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut m.flag, true, "Estructura y datos");
                                    ui.radio_value(&mut m.flag, false, "Solo estructura");
                                });
                                ui.end_row();
                            }
                        }
                    });
                    if let Some(r) = dialog_buttons(ui, "Aceptar") {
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
        if self.show_about {
            let mut open = true;
            egui::Window::new("Acerca de navicraft")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(RichText::new("navicraft").strong().size(15.0));
                    ui.label("Cliente nativo ligero en Rust para MySQL, MariaDB y PostgreSQL.");
                    ui.label("Soporte para túnel SSH nativo (~/.ssh/config, claves PK y known_hosts).");
                    ui.add_space(6.0);
                    if ui.button("Cerrar").clicked() {
                        self.show_about = false;
                    }
                });
            if !open {
                self.show_about = false;
            }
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
                        self.set_status(format!("Consulta renombrada a «{value}»."), false);
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            PromptKind::RenameTable { conn_id, db, table } => {
                if value.is_empty() || value == table {
                    return;
                }
                let d = self.dialect_of(&conn_id);
                let sql = if d == Dialect::Pg {
                    let short = value.rsplit('.').next().unwrap_or(&value).to_string();
                    let schema = table.split_once('.').map(|(s, _)| format!("{s}."));
                    self.selected_object = Some(format!("{}{short}", schema.unwrap_or_default()));
                    format!("ALTER TABLE {} RENAME TO {}", d.table(&db, &table), d.q(&short))
                } else {
                    self.selected_object = Some(value.clone());
                    format!("RENAME TABLE {} TO {}", d.table(&db, &table), d.table(&db, &value))
                };
                self.run_sql_job(
                    ctx,
                    &conn_id,
                    Some(db.clone()),
                    vec![sql],
                    format!("`{table}` renombrada a `{value}`."),
                    AfterJob::Objects(conn_id.clone(), db),
                );
            }
            PromptKind::DuplicateTable { conn_id, db, table } => {
                if value.is_empty() {
                    return;
                }
                let d = self.dialect_of(&conn_id);
                let value = match table.split_once('.') {
                    Some((schema, _)) if d == Dialect::Pg && !value.contains('.') => format!("{schema}.{value}"),
                    _ => value,
                };
                let (src, dst) = (d.table(&db, &table), d.table(&db, &value));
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
                    format!("Tabla `{table}` duplicada como `{value}`."),
                    AfterJob::Objects(conn_id.clone(), db),
                );
            }
            PromptKind::NewDatabase { conn_id } => {
                if value.is_empty() {
                    return;
                }
                let d = self.dialect_of(&conn_id);
                let sql = if d == Dialect::Pg {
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
                    format!("Base de datos `{value}` creada."),
                    AfterJob::Databases(conn_id.clone()),
                );
            }
            PromptKind::EditDatabase { conn_id, db } => {
                let d = self.dialect_of(&conn_id);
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
                        format!("Base de datos «{db}» renombrada a «{value}»."),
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
                    format!("Base de datos `{db}` actualizada."),
                    AfterJob::Nothing,
                );
            }
            PromptKind::RunSqlFile { conn_id, db } => {
                if value.is_empty() {
                    return;
                }
                let Some(pool) = self.pool_of(&conn_id) else { return };
                self.set_status("Ejecutando archivo SQL...", false);
                let db_run = db.clone();
                self.spawn_task(
                    ctx,
                    move || {
                        let sql = std::fs::read_to_string(&value)
                            .map_err(|e| format!("No se pudo leer {value}: {e}"))?;
                        let res = db::execute_sql(&pool, db_run.as_deref(), &sql);
                        if res.is_error {
                            Err(res.message)
                        } else {
                            Ok(format!("Archivo ejecutado: {}", res.message))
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
                self.set_status("Generando volcado SQL...", false);
                let with_data = m.flag;
                self.spawn_task(
                    ctx,
                    move || {
                        db::dump_sql(
                            &pool,
                            &db,
                            tables.as_deref(),
                            with_data,
                            std::path::Path::new(&value),
                        )
                    },
                    |app, _ctx, res| match res {
                        Ok(msg) => app.set_status(msg, false),
                        Err(e) => app.set_status(e, true),
                    },
                );
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.connection_dialog.is_some()
            || self.prompt.is_some()
            || self.confirm.is_some()
            || self.import_wizard.is_some()
            || self.export_wizard.is_some()
            || self.transfer_dialog.is_some()
        {
            return;
        }
        let typing = ctx.wants_keyboard_input();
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

        if ctrl_q {
            self.open_new_query_tab(None);
        }
        if ctrl_w && idx > 0 {
            self.tabs.remove(idx);
            self.active_tab_idx = self.active_tab_idx.min(self.tabs.len() - 1);
            return;
        }
        if ctrl_s {
            match self.tabs[idx] {
                WorkspaceTab::TableData { .. } => self.save_data_tab(ctx, tab_id),
                WorkspaceTab::TableDesign { .. } => self.save_design_tab(ctx, tab_id),
                WorkspaceTab::SqlQuery { .. } => self.save_query_tab(tab_id, false),
                WorkspaceTab::ObjectEditor { .. } => self.save_object_editor(ctx, tab_id),
                _ => {}
            }
        }
        if f5 {
            match self.tabs[idx] {
                WorkspaceTab::Objects => self.handle_obj_action(ctx, ObjAction::Refresh),
                WorkspaceTab::TableData { .. } => {
                    let dirty = matches!(&self.tabs[idx], WorkspaceTab::TableData { grid: Some(g), .. } if g.is_dirty());
                    if dirty {
                        self.set_status("Hay cambios sin guardar en la tabla.", true);
                    } else {
                        self.fetch_table_data_for_tab(ctx, tab_id);
                    }
                }
                WorkspaceTab::TableDesign { .. } => self.fetch_design_for_tab(ctx, tab_id),
                WorkspaceTab::SqlQuery { .. } | WorkspaceTab::ObjectEditor { .. } => {}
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
            text: if loading { String::new() } else { object_template(kind, self.dialect_of(conn_id) == Dialect::Pg) },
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
        let Some(WorkspaceTab::ObjectEditor { conn_id, db, kind, orig_name, orig_ddl, text, saving, error, .. }) =
            self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        else {
            return;
        };
        let Some(pool) = self.active.get(conn_id.as_str()).map(|s| s.conn.pool.clone()) else {
            self.set_status("La conexión no está abierta.", true);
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
                        app.set_status(format!("{} `{name}` guardada.", object_kind_label(k)), false);
                        app.selected_object = Some(name);
                        app.start_load_objects(ctx, &cid, &db_s);
                    }
                    Err(e) => app.set_status(e, true),
                }
            },
        );
    }

    fn ui_object_editor_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, tab_id: usize) {
        let mut save = false;
        let mut run: Option<(&'static str, String)> = None;
        if let Some(WorkspaceTab::ObjectEditor { kind, orig_name, orig_ddl, text, loading, saving, error, .. }) =
            self.tabs.iter_mut().find(|t| t.key_id() == tab_id)
        {
            let dirty = text.trim() != orig_ddl.trim();
            Frame::none()
                .fill(theme::BG_PANEL)
                .inner_margin(Margin::symmetric(8.0, 5.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if action_button(ui, dirty && !*saving && !*loading, 8, "Guardar").clicked() {
                            save = true;
                        }
                        if matches!(*kind, "FUNCTION" | "PROCEDURE")
                            && action_button(ui, orig_name.is_some(), 14, "Ejecutar").clicked()
                        {
                            run = orig_name.clone().map(|n| (*kind, n));
                        }
                        if action_button(ui, dirty && orig_name.is_some(), 13, "Descartar cambios").clicked() {
                            *text = orig_ddl.clone();
                        }
                        ui.separator();
                        let hint = match *kind {
                            "VIEW" => "Edita la sentencia CREATE OR REPLACE VIEW y pulsa Guardar (Ctrl+S).",
                            "EVENT" => "Edita la sentencia CREATE EVENT completa y pulsa Guardar (Ctrl+S).",
                            _ => "Edita la sentencia CREATE completa (sin DELIMITER) y pulsa Guardar (Ctrl+S).",
                        };
                        ui.label(RichText::new(hint).size(11.5).color(theme::TEXT_MUTED));
                        if *saving {
                            ui.spinner();
                        }
                    });
                });
            if let Some(e) = error.as_ref() {
                Frame::none()
                    .fill(Color32::from_rgb(253, 236, 236))
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(e.as_str()).size(12.0).color(Color32::from_rgb(168, 34, 34)));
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
                        ui.add_sized(
                            [ui.available_width(), ui.available_height().max(300.0)],
                            egui::TextEdit::multiline(text)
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
            self.set_status("Elige conexión y base de datos de la consulta antes de guardarla.", true);
            return;
        };
        match saved_name.clone() {
            Some(name) if !ask_name => {
                let sql = sql.clone();
                match models::write_saved_query(&cid, &dbn, &name, &sql) {
                    Ok(()) => {
                        self.set_status(format!("Consulta «{name}» guardada."), false);
                        self.refresh_saved_queries(&cid, &dbn);
                    }
                    Err(e) => self.set_status(e, true),
                }
            }
            _ => {
                let suggestion = saved_name.clone().unwrap_or_else(|| title.clone());
                self.prompt = Some(PromptModal {
                    title: "Guardar Consulta".into(),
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

        self.screenshot_frames += 1;
        if self.screenshot_frames >= 120 && !self.screenshot_requested {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
        }
        ctx.request_repaint();
    }
}

impl eframe::App for NavicraftApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.theme_initialized {
            theme::apply_light_desktop_theme(ctx);
            self.theme_initialized = true;
        }

        self.process_bg_events(ctx);

        egui::TopBottomPanel::top("menu_panel")
            .frame(Frame::none().fill(theme::BG_TOOLBAR))
            .show(ctx, |ui| {
                self.ui_menu_bar(ui, ctx);
            });

        egui::TopBottomPanel::top("toolbar_panel")
            .frame(
                Frame::none()
                    .fill(theme::BG_TOOLBAR)
                    .stroke(Stroke::new(1.0, theme::BORDER_LIGHT)),
            )
            .show(ctx, |ui| {
                self.ui_toolbar(ui);
            });

        egui::TopBottomPanel::bottom("status_panel")
            .frame(
                Frame::none()
                    .fill(theme::BG_HEADER)
                    .stroke(Stroke::new(1.0, theme::BORDER_LIGHT)),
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
                        .fill(theme::BG_PANEL)
                        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT)),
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
                        .fill(theme::BG_HEADER)
                        .inner_margin(Margin::same(8.0))
                        .stroke(Stroke::new(1.0, theme::BORDER_LIGHT)),
                )
                .show(ctx, |ui| {
                    self.ui_inspector_panel(ui);
                });
        }

        egui::CentralPanel::default()
            .frame(Frame::none().fill(theme::BG_WINDOW))
            .show(ctx, |ui| {
                self.ui_central_panel(ui, ctx);
            });

        self.ui_modals(ctx);
        if let Some(a) = self.tree_action.take() {
            self.handle_tree_action(ctx, a);
        }
        self.handle_shortcuts(ctx);
        self.handle_screenshot(ctx);
    }
}

/// Flat action-bar button with a small painted icon (0 open, 1 design, 2 new, 3 delete, 4 import, 5 export).
fn action_button(ui: &mut egui::Ui, enabled: bool, kind: u8, label: &str) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_color = if enabled { theme::TEXT_PRIMARY } else { Color32::from_rgb(160, 160, 160) };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, text_color);
    let size = Vec2::new(18.0 + galley.size().x + 4.0, 22.0_f32.max(galley.size().y + 4.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let p = ui.painter();
    if enabled && resp.hovered() {
        p.rect_filled(rect, 2.0, theme::SELECTION_BG);
    }
    let ic = Pos2::new(rect.left() + 9.0, rect.center().y);
    let grey = Color32::from_rgb(170, 170, 170);
    let col = |c: Color32| if enabled { c } else { grey };
    let s = |c: Color32| Stroke::new(1.3, col(c));
    match kind {
        0 => {
            let r = Rect::from_center_size(ic, Vec2::new(13.0, 10.0));
            p.rect_stroke(r, 1.0, s(Color32::from_rgb(120, 120, 120)));
            p.line_segment([Pos2::new(r.left(), r.top() + 3.0), Pos2::new(r.right(), r.top() + 3.0)], s(Color32::from_rgb(120, 120, 120)));
        }
        1 => {
            let a = Pos2::new(ic.x - 5.0, ic.y + 5.0);
            let b = Pos2::new(ic.x + 5.0, ic.y - 5.0);
            p.line_segment([a, b], Stroke::new(2.2, col(Color32::from_rgb(120, 120, 120))));
            p.line_segment([Pos2::new(a.x - 1.0, a.y + 1.0), Pos2::new(a.x + 1.0, a.y - 1.0)], s(Color32::from_rgb(60, 60, 60)));
        }
        14 => {
            // Play
            let c = col(Color32::from_rgb(46, 160, 90));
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
            // Funnel
            let c = col(Color32::from_rgb(70, 110, 160));
            let pts = vec![
                Pos2::new(ic.x - 6.0, ic.y - 5.0),
                Pos2::new(ic.x + 6.0, ic.y - 5.0),
                Pos2::new(ic.x + 1.5, ic.y + 0.5),
                Pos2::new(ic.x + 1.5, ic.y + 5.5),
                Pos2::new(ic.x - 1.5, ic.y + 4.0),
                Pos2::new(ic.x - 1.5, ic.y + 0.5),
            ];
            p.add(egui::Shape::closed_line(pts, Stroke::new(1.3, c)));
        }
        7 => {
            // Sort: lines + arrow
            let c = col(Color32::from_rgb(70, 110, 160));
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
            let c = col(Color32::from_rgb(50, 110, 190));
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
            let c = Color32::from_rgb(60, 170, 70);
            p.line_segment([Pos2::new(ic.x - 6.0, ic.y - 5.0), Pos2::new(ic.x + 6.0, ic.y - 5.0)], s(Color32::from_rgb(120, 120, 120)));
            p.line_segment([Pos2::new(ic.x - 3.5, ic.y + 1.5), Pos2::new(ic.x + 3.5, ic.y + 1.5)], Stroke::new(1.6, col(c)));
            p.line_segment([Pos2::new(ic.x, ic.y - 2.0), Pos2::new(ic.x, ic.y + 5.0)], Stroke::new(1.6, col(c)));
        }
        10 => {
            // Key
            let c = col(Color32::from_rgb(214, 160, 30));
            p.circle_stroke(Pos2::new(ic.x - 3.0, ic.y), 3.2, Stroke::new(1.6, c));
            p.line_segment([Pos2::new(ic.x, ic.y), Pos2::new(ic.x + 6.0, ic.y)], Stroke::new(1.6, c));
            p.line_segment([Pos2::new(ic.x + 4.5, ic.y), Pos2::new(ic.x + 4.5, ic.y + 3.0)], Stroke::new(1.6, c));
        }
        11 | 12 => {
            let c = col(Color32::from_rgb(70, 110, 160));
            let dir = if kind == 11 { -1.0 } else { 1.0 };
            let tip = Pos2::new(ic.x, ic.y + 5.0 * dir);
            p.line_segment([Pos2::new(ic.x, ic.y - 5.0 * dir), tip], Stroke::new(1.6, c));
            p.line_segment([tip, Pos2::new(ic.x - 3.5, tip.y - 3.5 * dir)], Stroke::new(1.6, c));
            p.line_segment([tip, Pos2::new(ic.x + 3.5, tip.y - 3.5 * dir)], Stroke::new(1.6, c));
        }
        13 => {
            // Undo arrow
            let c = col(Color32::from_rgb(150, 90, 60));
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
            let c = if kind == 2 { Color32::from_rgb(60, 170, 70) } else { Color32::from_rgb(150, 150, 150) };
            p.circle_stroke(ic, 6.0, s(c));
            p.line_segment([Pos2::new(ic.x - 3.0, ic.y), Pos2::new(ic.x + 3.0, ic.y)], s(c));
            if kind == 2 {
                p.line_segment([Pos2::new(ic.x, ic.y - 3.0), Pos2::new(ic.x, ic.y + 3.0)], s(c));
            }
        }
        _ => {
            let doc = Rect::from_center_size(Pos2::new(ic.x + 1.0, ic.y), Vec2::new(10.0, 13.0));
            p.rect_stroke(doc, 1.0, s(Color32::from_rgb(90, 90, 90)));
            let arrow = if kind == 4 { Color32::from_rgb(60, 170, 70) } else { Color32::from_rgb(235, 140, 40) };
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
    p.galley(Pos2::new(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0), galley, text_color);
    resp
}

fn draw_status_toggle_icon(ui: &mut egui::Ui, active: bool, kind: u8) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 2.0, theme::TOOLBAR_ACTIVE_BG);
        ui.painter()
            .rect_stroke(rect, 2.0, Stroke::new(1.0_f32, theme::TOOLBAR_ACTIVE_BORDER));
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 2.0, Color32::from_rgb(230, 236, 244));
    }

    let c = rect.center();
    let fg = Color32::from_rgb(76, 92, 112);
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

fn ui_result_table(ui: &mut egui::Ui, columns: &[String], rows: &[Vec<String>]) {
    ScrollArea::both()
        .id_salt("data_result_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("data_result_grid")
                .striped(true)
                .min_col_width(90.0)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    for col in columns {
                        ui.label(RichText::new(col).strong().size(12.0));
                    }
                    ui.end_row();
                    for row in rows {
                        for cell in row {
                            let r = ui.add(
                                egui::Label::new(RichText::new(cell).size(12.0)).sense(Sense::click()),
                            );
                            r.context_menu(|ui| {
                                if menu_item(ui, true, "Copiar valor", "") {
                                    ui.ctx().copy_text(cell.clone());
                                }
                                if menu_item(ui, true, "Copiar fila (tabulaciones)", "") {
                                    ui.ctx().copy_text(row.join("\t"));
                                }
                            });
                        }
                        ui.end_row();
                    }
                });
        });
}

/// Suggested path for a file in the user's home folder.
fn default_file_path(file_name: &str) -> String {
    dirs::home_dir()
        .map(|h| h.join(file_name).display().to_string())
        .unwrap_or_else(|| file_name.to_string())
}

/// Context-menu entry with an optional shortcut hint; closes the menu when clicked.
fn menu_item(ui: &mut egui::Ui, enabled: bool, text: &str, shortcut: &str) -> bool {
    let mut b = egui::Button::new(text);
    if !shortcut.is_empty() {
        b = b.shortcut_text(shortcut);
    }
    let clicked = ui.add_enabled(enabled, b).clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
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
        p.rect_filled(rect, 3.0, theme::SELECTION_BG);
    }
    let c = rect.center();
    let color = if enabled {
        Color32::from_rgb(80, 92, 108)
    } else {
        Color32::from_rgb(190, 190, 190)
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
        _ => {
            p.line_segment([Pos2::new(c.x + 5.0, c.y - 5.0), Pos2::new(c.x + 5.0, c.y + 5.0)], st);
            tri(p, c.x, false);
        }
    }
    resp.on_hover_text(tooltip)
}

/// Children shown under an opened database (picture-11).
const TREE_CATEGORIES: [ObjectKind; 5] = [
    ObjectKind::Table,
    ObjectKind::View,
    ObjectKind::Function,
    ObjectKind::Event,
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
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTION_BG);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(242, 246, 250));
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
            .add(egui::Shape::convex_polygon(pts, theme::TEXT_MUTED, Stroke::NONE));
    }
    icon(ui.painter(), Pos2::new(ax + 16.0, cy));
    ui.painter().with_clip_rect(rect).text(
        Pos2::new(ax + 28.0, cy),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.5),
        theme::TEXT_PRIMARY,
    );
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
        (Color32::from_rgb(46, 160, 90), Color32::from_rgb(110, 205, 140))
    } else {
        (Color32::from_rgb(138, 146, 154), Color32::from_rgb(176, 184, 192))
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
        ObjectKind::Query => ObjAction::OpenQuery(name.to_string()),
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
    pg: bool,
) -> Option<ObjAction> {
    let mut a: Option<ObjAction> = None;
    ui.set_min_width(250.0);
    let n = name.map(|s| s.to_string());
    let has = n.is_some();
    let nm = || n.clone().unwrap_or_default();
    match cat {
        ObjectKind::Table => {
            if has {
                if menu_item(ui, true, "Abrir Tabla", "Enter") {
                    a = Some(ObjAction::Open(nm()));
                }
                if menu_item(ui, true, "Diseñar Tabla", "Ctrl+D") {
                    a = Some(ObjAction::Design(nm()));
                }
            }
            if menu_item(ui, true, "Nueva Tabla", "Ctrl+N") {
                a = Some(ObjAction::NewTable);
            }
            if has {
                if menu_item(ui, true, "Eliminar Tabla", "Del") {
                    a = Some(ObjAction::Drop(nm()));
                }
                if menu_item(ui, true, "Vaciar Tabla", "") {
                    a = Some(ObjAction::Truncate(nm()));
                }
                if menu_item(ui, true, "Borrar contenido de la tabla", "") {
                    a = Some(ObjAction::Empty(nm()));
                }
                if menu_item(ui, true, "Duplicar Tabla...", "") {
                    a = Some(ObjAction::Duplicate(nm()));
                }
            }
            ui.separator();
            if has {
                if menu_item(ui, true, "Copiar", "") {
                    a = Some(ObjAction::CopyTables(vec![nm()]));
                }
            } else if menu_item(ui, true, "Copiar todas las tablas", "") {
                a = Some(ObjAction::CopyTables(Vec::new()));
            }
            if menu_item(ui, can_paste, "Pegar solo estructura", "") {
                a = Some(ObjAction::Paste(false));
            }
            if menu_item(ui, can_paste, "Pegar estructura y datos", "") {
                a = Some(ObjAction::Paste(true));
            }
            ui.separator();
            if menu_item(ui, true, "Asistente de Importación...", "") {
                a = Some(ObjAction::Import);
            }
            if has {
                if menu_item(ui, true, "Asistente de Exportación...", "") {
                    a = Some(ObjAction::Export(nm()));
                }
                ui.separator();
                if menu_item(ui, true, "Archivo de volcado SQL...", "") {
                    a = Some(ObjAction::Dump(nm()));
                }
                ui.menu_button("Mantener", |ui| {
                    let ops: &[(&str, &'static str)] = if pg {
                        &[
                            ("Analizar Tabla", "ANALYZE"),
                            ("Vacuum (limpiar y analizar)", "VACUUM"),
                            ("Reindexar Tabla", "REINDEX"),
                        ]
                    } else {
                        &[
                            ("Analizar Tabla", "ANALYZE"),
                            ("Comprobar Tabla", "CHECK"),
                            ("Optimizar Tabla", "OPTIMIZE"),
                            ("Reparar Tabla", "REPAIR"),
                        ]
                    };
                    for &(label, op) in ops {
                        if menu_item(ui, true, label, "") {
                            a = Some(ObjAction::Maintain(nm(), op));
                        }
                    }
                });
                ui.separator();
                if menu_item(ui, true, "Copiar nombre", "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
                if menu_item(ui, true, "Renombrar", "F2") {
                    a = Some(ObjAction::Rename(nm()));
                }
            }
        }
        ObjectKind::View => {
            if has {
                if menu_item(ui, true, "Abrir Vista", "Enter") {
                    a = Some(ObjAction::Open(nm()));
                }
                if menu_item(ui, true, "Diseñar Vista", "Ctrl+D") {
                    a = Some(ObjAction::EditObject("VIEW", nm()));
                }
            }
            if menu_item(ui, true, "Nueva Vista", "") {
                a = Some(ObjAction::NewObject("VIEW"));
            }
            if has {
                if menu_item(ui, true, "Eliminar Vista", "Del") {
                    a = Some(ObjAction::DropObject("VIEW", nm()));
                }
                ui.separator();
                if menu_item(ui, true, "Asistente de Exportación...", "") {
                    a = Some(ObjAction::Export(nm()));
                }
                if menu_item(ui, true, "Copiar nombre", "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
                if menu_item(ui, true, "Renombrar", "F2") {
                    a = Some(ObjAction::Rename(nm()));
                }
            }
        }
        ObjectKind::Function => {
            let k = if sub.is_empty() { "FUNCTION" } else { sub };
            let what = if k == "PROCEDURE" { "Procedimiento" } else { "Función" };
            if has {
                if menu_item(ui, true, &format!("Diseñar {what}"), "Ctrl+D") {
                    a = Some(ObjAction::EditObject(k, nm()));
                }
                if menu_item(ui, true, &format!("Ejecutar {what}"), "") {
                    a = Some(ObjAction::RunRoutine(k, nm()));
                }
            }
            if menu_item(ui, true, "Nueva Función", "") {
                a = Some(ObjAction::NewObject("FUNCTION"));
            }
            if menu_item(ui, true, "Nuevo Procedimiento", "") {
                a = Some(ObjAction::NewObject("PROCEDURE"));
            }
            if has {
                if menu_item(ui, true, &format!("Eliminar {what}"), "Del") {
                    a = Some(ObjAction::DropObject(k, nm()));
                }
                ui.separator();
                if menu_item(ui, true, "Copiar nombre", "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
            }
        }
        ObjectKind::Event => {
            if has && menu_item(ui, true, "Diseñar Evento", "Ctrl+D") {
                a = Some(ObjAction::EditObject("EVENT", nm()));
            }
            if menu_item(ui, true, "Nuevo Evento", "") {
                a = Some(ObjAction::NewObject("EVENT"));
            }
            if has {
                if menu_item(ui, true, "Eliminar Evento", "Del") {
                    a = Some(ObjAction::DropObject("EVENT", nm()));
                }
                ui.separator();
                if menu_item(ui, true, "Copiar nombre", "Ctrl+C") {
                    a = Some(ObjAction::CopyName(nm()));
                }
            }
        }
        ObjectKind::Query => {
            if has && menu_item(ui, true, "Abrir Consulta", "Enter") {
                a = Some(ObjAction::OpenQuery(nm()));
            }
            if menu_item(ui, true, "Nueva Consulta", "Ctrl+Q") {
                a = Some(ObjAction::NewQuery);
            }
            if has {
                if menu_item(ui, true, "Renombrar Consulta", "F2") {
                    a = Some(ObjAction::RenameQuery(nm()));
                }
                if menu_item(ui, true, "Eliminar Consulta", "Del") {
                    a = Some(ObjAction::DropQuery(nm()));
                }
            }
        }
        _ => {}
    }
    ui.separator();
    if menu_item(ui, true, "Actualizar", "F5") {
        a = Some(ObjAction::Refresh);
    }
    a
}

fn object_kind_label(kind: &str) -> &'static str {
    match kind {
        "VIEW" => "Vista",
        "PROCEDURE" => "Procedimiento",
        "EVENT" => "Evento",
        _ => "Función",
    }
}

fn object_template(kind: &str, pg: bool) -> String {
    if pg {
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
        if ui.button("Cancelar").clicked() {
            r = Some(false);
        }
        if ui.button(RichText::new(ok_label).strong()).clicked() {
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
    hdr: Rect,
    resp: &egui::Response,
    widths: &[f32],
    headers: &[&str],
    current: (usize, bool),
    new_sort: &mut (usize, bool),
) {
    let p = ui.painter();
    p.rect_filled(hdr, 0.0, theme::BG_HEADER);
    p.line_segment([hdr.left_bottom(), hdr.right_bottom()], Stroke::new(1.0, theme::BORDER_LIGHT));
    let hover_x = resp.hover_pos().map(|h| h.x);
    let mut x = hdr.left();
    for (i, w) in widths.iter().enumerate() {
        let cell = Rect::from_min_size(Pos2::new(x, hdr.top()), Vec2::new(*w, hdr.height()));
        if hover_x.map(|hx| hx >= cell.left() && hx < cell.right()).unwrap_or(false) {
            p.rect_filled(cell, 0.0, Color32::from_rgb(236, 240, 245));
        }
        p.with_clip_rect(cell.shrink(1.0)).text(
            Pos2::new(x + 6.0, hdr.center().y),
            egui::Align2::LEFT_CENTER,
            headers.get(i).copied().unwrap_or(""),
            egui::FontId::proportional(12.0),
            theme::TEXT_PRIMARY,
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
            p.add(egui::Shape::convex_polygon(pts, theme::ACCENT_BLUE, Stroke::NONE));
        }
        x += w;
        p.line_segment(
            [Pos2::new(x, hdr.top() + 2.0), Pos2::new(x, hdr.bottom() - 2.0)],
            Stroke::new(1.0, theme::BORDER_LIGHT),
        );
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if pos.x >= cell.left() && pos.x < cell.right() {
                    *new_sort = if current.0 == i { (i, !current.1) } else { (i, false) };
                }
            }
        }
    }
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
    dirs::config_dir().map(|d| d.join("navicraft").join("transfer_profiles.json"))
}

fn read_transfer_profiles() -> std::collections::BTreeMap<String, TransferProfile> {
    transfer_profiles_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_transfer_profiles(map: &std::collections::BTreeMap<String, TransferProfile>) -> Result<(), String> {
    let path = transfer_profiles_path().ok_or("No se encontró la carpeta de configuración")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(map).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("No se pudo guardar el perfil: {e}"))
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
    let p = map.get(name).ok_or_else(|| format!("No existe el perfil «{name}»"))?;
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
