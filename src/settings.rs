use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Scaling method of Herramientas → Opciones → DPI alto.
pub const SCALE_METHODS: [&str; 3] = ["Como es", "Controles de UI", "Controles de UI + Fuente"];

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
        }
    }
}

impl AppSettings {
    /// (zoom factor of the whole UI, extra font factor).
    pub fn zoom_and_font(&self) -> (f32, f32) {
        let f = self.scale_pct.clamp(100, 300) as f32 / 100.0;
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

fn settings_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("navicraft")
        .join("settings.json")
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
    std::fs::write(&path, json).map_err(|e| format!("No se pudo guardar la configuración: {e}"))
}
