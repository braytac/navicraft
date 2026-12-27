use crate::i18n::tr;
use crate::tf;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SshAuthMethod {
    Password,
    PublicKey,
    PasswordAndPublicKey,
}

impl Default for SshAuthMethod {
    fn default() -> Self {
        Self::PublicKey
    }
}

impl SshAuthMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::Password => tr("Contraseña"),
            Self::PublicKey => tr("clave Pública"),
            Self::PasswordAndPublicKey => tr("Contraseña y clave pública"),
        }
    }

    pub const ALL: [Self; 3] = [Self::Password, Self::PublicKey, Self::PasswordAndPublicKey];
}

/// Program that opens the SSH tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SshClient {
    /// The SSH client built into navicraft: the same on Linux, macOS and
    /// Windows, no `ssh` program needed, secrets never written to disk.
    Builtin,
    /// The system's OpenSSH (`ssh -L`): every `~/.ssh/config` option
    /// (ProxyJump, Match, agents...) applies.
    OpenSsh,
}

impl Default for SshClient {
    /// Connections saved before this choice existed keep the system's ssh.
    fn default() -> Self {
        Self::OpenSsh
    }
}

impl SshClient {
    pub fn label(self) -> &'static str {
        match self {
            Self::Builtin => tr("Integrado"),
            Self::OpenSsh => tr("OpenSSH del sistema (recomendado)"),
        }
    }

    pub const ALL: [Self; 2] = [Self::OpenSsh, Self::Builtin];

    /// Client for a new connection: the system's ssh when it is installed,
    /// otherwise the built-in one (the only one that can work).
    pub fn preferred() -> Self {
        if crate::ssh::system_ssh_path().is_some() {
            Self::OpenSsh
        } else {
            Self::Builtin
        }
    }
}

/// Proxy between navicraft and the server (Conexión → HTTP / Proxy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProxyKind {
    #[default]
    None,
    /// HTTP proxy with `CONNECT` (corporate proxies, Squid...).
    Http,
    /// SOCKS5 proxy (`ssh -D`, Tor, Dante...).
    Socks5,
}

impl ProxyKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => tr("Sin proxy"),
            Self::Http => "HTTP (CONNECT)",
            Self::Socks5 => "SOCKS5",
        }
    }

    pub const ALL: [Self; 3] = [Self::None, Self::Http, Self::Socks5];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyConfig {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub save_password: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            kind: ProxyKind::None,
            host: String::new(),
            port: 8080,
            username: String::new(),
            password: String::new(),
            save_password: true,
        }
    }
}

impl ProxyConfig {
    pub fn enabled(&self) -> bool {
        self.kind != ProxyKind::None && !self.host.trim().is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SslMode {
    Disabled,
    Preferred,
    Required,
}

impl Default for SslMode {
    fn default() -> Self {
        Self::Preferred
    }
}

impl SslMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => tr("Deshabilitado"),
            Self::Preferred => tr("Preferido"),
            Self::Required => tr("Requerido (Verificar certificado)"),
        }
    }

    pub const ALL: [Self; 3] = [Self::Disabled, Self::Preferred, Self::Required];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SshConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_method: SshAuthMethod,
    pub private_key_path: String,
    pub passphrase: String,
    pub save_passphrase: bool,
    pub use_compression: bool,
    pub use_linux_ssh_config: bool,
    pub verify_known_hosts: bool,
    pub auto_accept_new_host: bool,
    /// Built-in client or the system's OpenSSH.
    pub client: SshClient,
}

impl Default for SshConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 22,
            username: String::new(),
            auth_method: SshAuthMethod::PublicKey,
            private_key_path: String::new(),
            passphrase: String::new(),
            save_passphrase: false,
            use_compression: false,
            use_linux_ssh_config: true,
            verify_known_hosts: true,
            auto_accept_new_host: false,
            client: SshClient::OpenSsh,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionConfig {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub save_password: bool,
    pub ssh: SshConfig,
    /// HTTP / SOCKS5 proxy to reach the server (or the SSH server).
    pub proxy: ProxyConfig,
    pub ssl_mode: SslMode,
    pub ssl_ca_path: String,
    pub charset: String,
    pub timeout_secs: u32,
    pub filter_databases: String,
    pub server_kind: ServerKind,
    /// Database engine family chosen by the user (MySQL/MariaDB or PostgreSQL).
    pub engine: DbEngine,
    /// PostgreSQL: database used for the first connection (lists the others).
    pub initial_db: String,
    // "Avanzado" tab ----------------------------------------------------
    /// Off: no connect timeout for the database (the SSH tunnel keeps `timeout_secs`).
    pub connect_timeout_enabled: bool,
    /// Ping the server every `keepalive_secs` so idle connections (and SSH
    /// tunnels) are not dropped by the server or a firewall.
    pub keepalive_enabled: bool,
    pub keepalive_secs: u32,
    /// Socket read timeout: a query answering later than this fails.
    pub read_timeout_enabled: bool,
    pub read_timeout_secs: u32,
    /// Socket write timeout.
    pub write_timeout_enabled: bool,
    pub write_timeout_secs: u32,
    /// MySQL/MariaDB compressed protocol.
    pub use_compression: bool,
    /// Opened when navicraft starts.
    pub auto_connect: bool,
    /// MySQL/MariaDB: connect through a Unix socket instead of TCP (local servers, no SSH).
    pub use_socket: bool,
    pub socket_path: String,
    /// Maximum simultaneous sessions opened with the server.
    pub limit_sessions: bool,
    pub max_sessions: u32,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            id: generate_id(),
            name: String::new(),
            host: "localhost".to_string(),
            port: 3306,
            username: "root".to_string(),
            password: String::new(),
            save_password: true,
            // New connections use the built-in SSH client (saved ones keep theirs).
            ssh: SshConfig { client: SshClient::preferred(), ..SshConfig::default() },
            proxy: ProxyConfig::default(),
            ssl_mode: SslMode::Preferred,
            ssl_ca_path: String::new(),
            charset: "utf8mb4".to_string(),
            timeout_secs: 10,
            filter_databases: String::new(),
            server_kind: ServerKind::Unknown,
            engine: DbEngine::MySql,
            initial_db: String::new(),
            connect_timeout_enabled: true,
            keepalive_enabled: false,
            keepalive_secs: 240,
            read_timeout_enabled: false,
            read_timeout_secs: 30,
            write_timeout_enabled: false,
            write_timeout_secs: 30,
            use_compression: false,
            auto_connect: false,
            use_socket: false,
            socket_path: String::new(),
            limit_sessions: false,
            max_sessions: 10,
        }
    }
}

impl ConnectionConfig {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            if self.host.trim().is_empty() {
                tr("Nueva Conexión")
            } else {
                &self.host
            }
        } else {
            &self.name
        }
    }

    pub fn sanitized_for_disk(&self) -> Self {
        let mut copy = self.clone();
        if !copy.save_password {
            copy.password.clear();
        }
        if !copy.ssh.save_passphrase {
            copy.ssh.passphrase.clear();
        }
        if !copy.proxy.save_password {
            copy.proxy.password.clear();
        }
        copy
    }
}

pub fn generate_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("conn_{nanos}_{seq}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    Table,
    View,
    Function,
    Event,
    Trigger,
    User,
    Query,
    Backup,
    Automation,
    Model,
    Charts,
}

impl ObjectKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Table => tr("Tabla"),
            Self::View => tr("Vista"),
            Self::Function => tr("Función"),
            Self::Event => tr("Evento"),
            Self::Trigger => tr("Trigger"),
            Self::User => tr("Usuario"),
            Self::Query => tr("Consulta"),
            Self::Backup => tr("Copia de seguridad"),
            Self::Automation => tr("Automatización"),
            Self::Model => tr("Modelo"),
            Self::Charts => tr("Gráficos"),
        }
    }

    pub fn plural_label(self) -> &'static str {
        match self {
            Self::Table => tr("Tablas"),
            Self::View => tr("Vistas"),
            Self::Function => tr("Funciones"),
            Self::Event => tr("Eventos"),
            Self::Trigger => tr("Triggers"),
            Self::User => tr("Usuarios"),
            Self::Query => tr("Consultas"),
            Self::Backup => tr("Copias de seguridad"),
            Self::Automation => tr("Automatizaciones"),
            Self::Model => tr("Modelos"),
            Self::Charts => tr("Gráficos"),
        }
    }

    pub const TOOLBAR_ITEMS: [Self; 10] = [
        Self::Table,
        Self::View,
        Self::Function,
        Self::Event,
        Self::User,
        Self::Query,
        Self::Backup,
        Self::Automation,
        Self::Model,
        Self::Charts,
    ];
}

#[derive(Debug, Clone)]
pub struct TableSummary {
    pub name: String,
    pub auto_increment: Option<u64>,
    pub update_time: String,
    pub data_length_bytes: u64,
    pub engine: String,
    pub rows: u64,
    pub comment: String,
}

impl TableSummary {
    pub fn formatted_data_length(&self) -> String {
        let kb = self.data_length_bytes as f64 / 1024.0;
        if kb < 10240.0 {
            format!("{kb:.2} KB")
        } else {
            format!("{:.2} MB", kb / 1024.0)
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoutineSummary {
    pub name: String,
    pub routine_type: String,
    pub definer: String,
    pub last_altered: String,
    pub data_type: String,
    pub comment: String,
}

#[derive(Debug, Clone)]
pub struct EventSummary {
    pub name: String,
    pub status: String,
    pub event_type: String,
    pub execute_at: String,
    pub comment: String,
}

#[derive(Debug, Clone)]
pub struct TriggerSummary {
    pub name: String,
    pub table: String,
    /// BEFORE / AFTER.
    pub timing: String,
    /// INSERT / UPDATE / DELETE.
    pub event: String,
    pub order: u64,
    pub definer: String,
    pub created: String,
}

#[derive(Debug, Clone)]
pub struct UserSummary {
    pub user: String,
    pub host: String,
    pub plugin: String,
    pub account_locked: String,
}

#[derive(Debug, Clone, Default)]
pub struct DatabaseObjects {
    pub tables: Vec<TableSummary>,
    pub views: Vec<TableSummary>,
    pub routines: Vec<RoutineSummary>,
    pub events: Vec<EventSummary>,
    pub triggers: Vec<TriggerSummary>,
    pub users: Vec<UserSummary>,
    pub queries: Vec<SavedQuery>,
    pub backups: Vec<crate::backup::BackupInfo>,
}

#[derive(Debug, Clone)]
pub struct ColumnMeta {
    pub name: String,
    pub col_type: String,
    pub collation: String,
    pub nullable: String,
    pub key: String,
    pub default_val: String,
    pub extra: String,
    pub comment: String,
}

#[derive(Debug, Clone)]
pub struct IndexMeta {
    pub key_name: String,
    pub non_unique: bool,
    pub seq_in_index: u32,
    pub column_name: String,
    pub index_type: String,
    pub comment: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForeignKeyMeta {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_db: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_delete: String,
    pub on_update: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckMeta {
    pub name: String,
    pub clause: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TriggerMeta {
    pub name: String,
    /// BEFORE / AFTER.
    pub timing: String,
    /// INSERT / UPDATE / DELETE.
    pub event: String,
    /// Statement after FOR EACH ROW (usually BEGIN ... END).
    pub body: String,
}

/// Table options of CREATE TABLE (empty = not set / server default).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableOptions {
    pub auto_increment: String,
    pub charset: String,
    pub collation: String,
    pub row_format: String,
    pub avg_row_length: String,
    pub max_rows: String,
    pub min_rows: String,
    pub key_block_size: String,
    pub stats_auto_recalc: String,
    pub stats_persistent: String,
    pub stats_sample_pages: String,
    pub checksum: bool,
    pub comment: String,
}

#[derive(Debug, Clone, Default)]
pub struct TableDesignData {
    pub columns: Vec<ColumnMeta>,
    pub indexes: Vec<IndexMeta>,
    pub create_ddl: String,
    pub foreign_keys: Vec<ForeignKeyMeta>,
    pub checks: Vec<CheckMeta>,
    pub triggers: Vec<TriggerMeta>,
    pub options: TableOptions,
    /// (charset, collation, is the charset's default) known by the server.
    pub collations: Vec<(String, String, bool)>,
}

#[derive(Debug, Clone)]
pub struct QueryResult {
    pub columns: Vec<String>,
    /// `None` = SQL NULL.
    pub rows: Vec<Vec<Option<String>>>,
    pub affected_rows: u64,
    pub elapsed_ms: u128,
    pub message: String,
    pub is_error: bool,
}

#[derive(Debug, Clone)]
pub struct TableDataPage {
    pub columns: Vec<String>,
    /// `None` = SQL NULL.
    pub rows: Vec<Vec<Option<String>>>,
    /// Column indexes that form the primary key (empty when the table has none).
    pub pk_cols: Vec<usize>,
    /// Columns that cannot be edited safely as text (binary data).
    pub readonly: Vec<bool>,
    pub total_rows: u64,
}

pub fn config_file_path() -> PathBuf {
    crate::settings::app_dir().join("connections.json")
}

pub fn load_connections() -> Vec<ConnectionConfig> {
    let mut path = config_file_path();
    if !path.exists() {
        // Migrate connections saved by the previous program name.
        let legacy = crate::settings::app_dir()
            .with_file_name("datadesk-sql")
            .join("connections.json");
        if legacy.exists() {
            path = legacy;
        }
    }
    if let Ok(content) = std::fs::read_to_string(&path) {
        if let Ok(list) = serde_json::from_str::<Vec<ConnectionConfig>>(&content) {
            return list;
        }
    }
    vec![ConnectionConfig {
        id: "default_localhost".to_string(),
        name: "localhost".to_string(),
        host: "localhost".to_string(),
        port: 3306,
        username: "root".to_string(),
        password: String::new(),
        save_password: true,
        ..Default::default()
    }]
}

pub fn save_connections(conns: &[ConnectionConfig]) -> Result<(), String> {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| tf!("No se pudo crear carpeta de configuración: {}", e))?;
    }
    let clean: Vec<ConnectionConfig> = conns.iter().map(|c| c.sanitized_for_disk()).collect();
    let json = serde_json::to_string_pretty(&clean)
        .map_err(|e| tf!("Error al serializar conexiones: {}", e))?;
    std::fs::write(&path, json).map_err(|e| tf!("Error al guardar conexiones: {}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Server family, detected on the first successful connection or test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ServerKind {
    #[default]
    Unknown,
    MySql,
    MariaDb,
    Postgres,
    SqlServer,
}

/// Engine family used to talk to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DbEngine {
    #[default]
    MySql,
    /// "Automático": the server is identified when connecting (see
    /// `detect`) and remembered in `server_kind`.
    Auto,
    Postgres,
    /// Microsoft SQL Server (and Azure SQL).
    SqlServer,
}

impl ConnectionConfig {
    /// "Automático" and the server (or, without a port, the port) still unknown.
    pub fn needs_detection(&self) -> bool {
        self.engine == DbEngine::Auto && (self.server_kind == ServerKind::Unknown || self.port == 0)
    }

    /// True when this connection uses the SQL Server driver.
    pub fn is_sqlserver(&self) -> bool {
        self.engine == DbEngine::SqlServer || self.server_kind == ServerKind::SqlServer
    }

    /// True when this connection must use the PostgreSQL driver.
    /// Old entries on port 5432 with an unknown server are treated as PostgreSQL.
    pub fn is_postgres(&self) -> bool {
        !self.is_sqlserver()
            && (self.engine == DbEngine::Postgres
                || self.server_kind == ServerKind::Postgres
                || (self.port == 5432 && self.server_kind == ServerKind::Unknown))
    }

    /// Connect timeout of the database connection (None = wait as long as the system does).
    pub fn connect_timeout(&self) -> Option<std::time::Duration> {
        self.connect_timeout_enabled
            .then(|| std::time::Duration::from_secs(self.timeout_secs.max(3) as u64))
    }

    pub fn read_timeout(&self) -> Option<std::time::Duration> {
        self.read_timeout_enabled
            .then(|| std::time::Duration::from_secs(self.read_timeout_secs.max(1) as u64))
    }

    pub fn write_timeout(&self) -> Option<std::time::Duration> {
        self.write_timeout_enabled
            .then(|| std::time::Duration::from_secs(self.write_timeout_secs.max(1) as u64))
    }

    /// Seconds between keep-alive pings, when enabled.
    pub fn keepalive(&self) -> Option<u64> {
        self.keepalive_enabled.then(|| self.keepalive_secs.max(5) as u64)
    }

    /// Unix socket to use: only for MySQL/MariaDB without SSH tunnel.
    pub fn socket(&self) -> Option<&str> {
        let p = self.socket_path.trim();
        (self.use_socket && !self.ssh.enabled && !self.is_postgres() && !p.is_empty()).then_some(p)
    }

    /// Maximum sessions with the server, when limited.
    pub fn session_limit(&self) -> Option<usize> {
        self.limit_sessions.then(|| self.max_sessions.max(1) as usize)
    }
}

impl ServerKind {
    pub fn from_version(version: &str) -> Self {
        let v = version.to_ascii_lowercase();
        if v.contains("postgresql") {
            Self::Postgres
        } else if v.contains("microsoft sql server") || v.contains("azure sql") {
            Self::SqlServer
        } else if v.contains("mariadb") {
            Self::MariaDb
        } else if v.chars().any(|c| c.is_ascii_digit()) {
            Self::MySql
        } else {
            Self::Unknown
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => tr("Servidor SQL"),
            Self::MySql => "MySQL",
            Self::MariaDb => "MariaDB",
            Self::Postgres => "PostgreSQL",
            Self::SqlServer => "SQL Server",
        }
    }
}

/// A query saved by the user, stored as a .sql file per connection and database.
#[derive(Debug, Clone)]
pub struct SavedQuery {
    pub name: String,
    pub modified: String,
    pub size: u64,
}

pub fn safe_segment(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' })
        .collect();
    // Windows drops trailing dots and spaces from file names.
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        return "_".to_string();
    }
    // Names Windows reserves for devices, with or without an extension.
    let stem = cleaned.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

pub fn queries_dir(conn_id: &str, db: &str) -> PathBuf {
    crate::settings::app_dir()
        .join("queries")
        .join(safe_segment(conn_id))
        .join(safe_segment(db))
}

fn query_path(conn_id: &str, db: &str, name: &str) -> PathBuf {
    queries_dir(conn_id, db).join(format!("{}.sql", safe_segment(name)))
}

pub fn list_saved_queries(conn_id: &str, db: &str) -> Vec<SavedQuery> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(queries_dir(conn_id, db)) else {
        return out;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("sql") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let meta = e.metadata().ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| format_unix_time(d.as_secs()))
            .unwrap_or_default();
        out.push(SavedQuery { name, modified, size });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn read_saved_query(conn_id: &str, db: &str, name: &str) -> Result<String, String> {
    std::fs::read_to_string(query_path(conn_id, db, name))
        .map_err(|e| tf!("No se pudo leer la consulta «{}»: {}", name, e))
}

pub fn write_saved_query(conn_id: &str, db: &str, name: &str, sql: &str) -> Result<(), String> {
    let dir = queries_dir(conn_id, db);
    std::fs::create_dir_all(&dir).map_err(|e| tf!("No se pudo crear {}: {}", dir.display(), e))?;
    std::fs::write(query_path(conn_id, db, name), sql)
        .map_err(|e| tf!("No se pudo guardar la consulta «{}»: {}", name, e))
}

pub fn remove_saved_query(conn_id: &str, db: &str, name: &str) -> Result<(), String> {
    std::fs::remove_file(query_path(conn_id, db, name))
        .map_err(|e| tf!("No se pudo eliminar la consulta «{}»: {}", name, e))
}

pub fn rename_saved_query(conn_id: &str, db: &str, from: &str, to: &str) -> Result<(), String> {
    std::fs::rename(query_path(conn_id, db, from), query_path(conn_id, db, to))
        .map_err(|e| tf!("No se pudo renombrar la consulta: {}", e))
}

/// UTC "YYYY-MM-DD HH:MM:SS" without extra dependencies.
fn format_unix_time(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil-from-days algorithm (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}")
}
