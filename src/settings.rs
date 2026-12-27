use crate::i18n::n_;
#[allow(unused_imports)]
use crate::tf;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Scaling method of Herramientas → Opciones → DPI alto.
pub const SCALE_METHODS: [&str; 3] = [n_("Como es"), n_("Controles de UI"), n_("Controles de UI + Fuente")];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub dark: bool,
    /// 0 = as is, 1 = UI controls only, 2 = UI controls and fonts.
    pub scale_method: u8,
    /// Scale factor in percent (100..=300).
    pub scale_pct: u32,
    pub show_hidden: bool,
    /// Visible columns of the objects list (column 0, the name, is always shown).
    pub visible_cols: [bool; 7],
    pub recent_files: Vec<String>,
    /// Height of the SQL editor of the query tabs (dragged with the splitter).
    pub query_editor_h: f32,
    /// Width of the WHERE box of the table data tabs (dragged with its handle).
    pub filter_where_w: f32,
    /// Interface language: "auto" (the system's), "es" or "en".
    pub language: String,
    /// Table data tabs read `records_per_page` rows at a time (paging); off,
    /// they read every row of the table at once.
    pub limit_records: bool,
    pub records_per_page: u64,
    /// Extras ticked in the last MySQL/MariaDB dump.
    pub dump: crate::db::DumpOptions,
    /// Folder of the backups; empty = the usual one.
    pub backup_dir: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            dark: false,
            scale_method: 2,
            scale_pct: 100,
            show_hidden: true,
            visible_cols: [true; 7],
            recent_files: Vec::new(),
            query_editor_h: 210.0,
            filter_where_w: 300.0,
            language: "auto".to_string(),
            limit_records: true,
            records_per_page: 1000,
            dump: Default::default(),
            backup_dir: String::new(),
        }
    }
}

impl AppSettings {
    /// (zoom factor of the whole UI, extra font factor).
    pub fn zoom_and_font(&self) -> (f32, f32) {
        let f = self.scale_pct.clamp(100, 175) as f32 / 100.0;
        match self.scale_method {
            0 => (1.0, 1.0),
            1 => (f, 1.0 / f),
            _ => (f, 1.0),
        }
    }

    pub fn add_recent(&mut self, path: &str) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_string());
        self.recent_files.truncate(10);
    }
}

/// Folder of the program's own files, in each system's usual place:
/// `~/.config/navicraft` on Linux (or `$XDG_CONFIG_HOME`),
/// `~/Library/Application Support/navicraft` on macOS and
/// `%APPDATA%\navicraft` on Windows. Falls back to a folder next to the
/// executable, and to the current folder, when the system gives no such path.
pub fn app_dir() -> PathBuf {
    if let Some(d) = dirs::config_dir() {
        return d.join("navicraft");
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join("navicraft-data")))
        .unwrap_or_else(|| PathBuf::from("navicraft-data"))
}

fn settings_path() -> PathBuf {
    app_dir().join("settings.json")
}

pub fn load() -> AppSettings {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(s: &AppSettings) -> Result<(), String> {
    let path = settings_path();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| tf!("No se pudo guardar la configuración: {}", e))
}
