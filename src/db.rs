use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::models::{
    CheckMeta, ColumnMeta, ConnectionConfig, DatabaseObjects, EventSummary, ForeignKeyMeta, IndexMeta,
    QueryResult, TableOptions, TriggerMeta,
    RoutineSummary, SslMode, TableDataPage, TableDesignData, TableSummary, TriggerSummary,
    UserSummary,
};
use crate::export::Progress;
use crate::tunnel::Tunnel;
use crate::models::ServerKind;
use std::net::ToSocketAddrs;
use std::time::Duration;
use mysql::prelude::*;
use mysql::{Conn, OptsBuilder, Pool, Row, SslOpts, Value};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

/// Handle to a connected server (cheap to clone).
#[derive(Clone)]
pub enum Backend {
    My(Pool),
    Pg(Arc<crate::pg::PgHub>),
    Ms(Arc<crate::mssql::MsHub>),
}

impl Backend {
    pub fn dialect(&self) -> Dialect {
        match self {
            Backend::My(_) => Dialect::My,
            Backend::Pg(_) => Dialect::Pg,
            Backend::Ms(_) => Dialect::Ms,
        }
    }
    pub fn is_pg(&self) -> bool {
        matches!(self, Backend::Pg(_))
    }
}

/// SQL flavour: identifier quoting, literals and table names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    My,
    Pg,
    /// SQL Server: [brackets], N'unicode' literals, "schema.table" names (dbo by default).
    Ms,
}

impl Dialect {
    pub fn q(self, ident: &str) -> String {
        match self {
            Dialect::My => backtick_ident(ident),
            Dialect::Pg => format!("\"{}\"", ident.replace('"', "\"\"")),
            Dialect::Ms => format!("[{}]", ident.replace(']', "]]")),
        }
    }
    pub fn lit(self, v: Option<&str>) -> String {
        match v {
            None => "NULL".to_string(),
            Some(s) => match self {
                Dialect::My => quote_sql_string(s),
                Dialect::Pg => format!("'{}'", s.replace('\'', "''")),
                Dialect::Ms => format!("N'{}'", s.replace('\'', "''")),
            },
        }
    }
    /// Fully qualified table name. PostgreSQL names may carry a schema ("schema.table").
    pub fn table(self, db: &str, table: &str) -> String {
        match self {
            Dialect::My => format!("{}.{}", backtick_ident(db), backtick_ident(table)),
            Dialect::Pg => match table.split_once('.') {
                Some((s, t)) if !s.is_empty() && !t.is_empty() => format!("{}.{}", self.q(s), self.q(t)),
                _ => format!("{}.{}", self.q("public"), self.q(table)),
            },
            Dialect::Ms => {
                let (s, t) = crate::mssql::split_name(table);
                if db.is_empty() {
                    format!("{}.{}", self.q(&s), self.q(&t))
                } else {
                    format!("{}.{}.{}", self.q(db), self.q(&s), self.q(&t))
                }
            }
        }
    }

    /// Engines whose tables are named "schema.table" (PostgreSQL, SQL Server).
    pub fn has_schemas(self) -> bool {
        matches!(self, Dialect::Pg | Dialect::Ms)
    }

    /// Paging tail for a SELECT: `LIMIT n OFFSET m`, or on SQL Server
    /// `OFFSET m ROWS FETCH NEXT n ROWS ONLY` (it needs an ORDER BY: one that
    /// keeps the server's order is added when `has_order` is false).
    pub fn page(self, has_order: bool, limit: u64, offset: u64) -> String {
        match self {
            Dialect::Ms => format!(
                "{} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY",
                if has_order { "" } else { " ORDER BY (SELECT NULL)" }
            ),
            _ => format!(" LIMIT {limit} OFFSET {offset}"),
        }
    }

    /// `SELECT` of the first `n` rows of a table.
    pub fn select_first(self, fq_table: &str, n: u64) -> String {
        match self {
            Dialect::Ms => format!("SELECT TOP ({n}) * FROM {fq_table};"),
            _ => format!("SELECT * FROM {fq_table} LIMIT {n};"),
        }
    }
}

pub struct ActiveConnection {
    pub pool: Backend,
    pub tunnel: Option<Tunnel>,
    pub server_version: String,
    /// "Automático": the server and port found when connecting (to remember them).
    pub detected: Option<(ServerKind, u16)>,
}

pub(crate) fn backtick_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

fn format_mysql_value(val: &Value) -> String {
    match val {
        Value::NULL => "NULL".to_string(),
        Value::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => s.to_string(),
            Err(_) => format!("0x{}", hex_preview(b)),
        },
        Value::Int(i) => i.to_string(),
        Value::UInt(u) => u.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Double(d) => d.to_string(),
        Value::Date(y, m, d, h, min, s, us) => {
            if *h == 0 && *min == 0 && *s == 0 && *us == 0 {
                format!("{y:04}-{m:02}-{d:02}")
            } else {
                format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}")
            }
        }
        Value::Time(neg, days, h, m, s, _) => {
            let sign = if *neg { "-" } else { "" };
            let total_hours = (*days as u64) * 24 + (*h as u64);
            format!("{sign}{total_hours:02}:{m:02}:{s:02}")
        }
    }
}

/// Text of one result cell, `None` for NULL. BIT columns arrive as raw bytes
/// (`0x01`, invisible as text): they are shown as their number, 0 or 1 for BIT(1).
fn cell_text(v: Value, col: Option<&mysql::Column>) -> Option<String> {
    match v {
        Value::NULL => None,
        Value::Bytes(b) if col.is_some_and(|c| c.column_type() == mysql::consts::ColumnType::MYSQL_TYPE_BIT) => {
            Some(bit_bytes_to_u64(&b).to_string())
        }
        other => Some(format_mysql_value(&other)),
    }
}

fn bit_bytes_to_u64(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |acc, &x| (acc << 8) | x as u64)
}

/// Value to write into a BIT column: 1/0, true/false, b'101', 0x05 or a number.
/// Anything else is sent as typed, so the server reports the error.
fn bit_value(s: &str) -> Value {
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    let parsed = match lower.as_str() {
        "true" | "t" | "yes" | "on" => Some(1),
        "false" | "f" | "no" | "off" | "" => Some(0),
        _ => {
            if let Some(bits) = lower.strip_prefix("b'").and_then(|r| r.strip_suffix('\'')) {
                u64::from_str_radix(bits, 2).ok()
            } else if let Some(hex) = lower.strip_prefix("0x") {
                u64::from_str_radix(hex, 16).ok()
            } else if let Some(bits) = lower.strip_prefix("0b") {
                u64::from_str_radix(bits, 2).ok()
            } else {
                lower.parse::<u64>().ok()
            }
        }
    };
    match parsed {
        Some(n) => Value::UInt(n),
        None => Value::Bytes(s.as_bytes().to_vec()),
    }
}

fn hex_preview(bytes: &[u8]) -> String {
    let take = bytes.len().min(32);
    let mut out = String::with_capacity(take * 2 + 3);
    for b in &bytes[..take] {
        out.push_str(&format!("{b:02X}"));
    }
    if bytes.len() > take {
        out.push_str("...");
    }
    out
}

pub(crate) fn col_str(row: &Row, idx: usize) -> String {
    row.get::<Value, _>(idx)
        .map(|v| match v {
            Value::NULL => String::new(),
            other => format_mysql_value(&other),
        })
        .unwrap_or_default()
}

fn col_u64(row: &Row, idx: usize) -> Option<u64> {
    match row.get::<Value, _>(idx)? {
        Value::NULL => None,
        Value::UInt(u) => Some(u),
        Value::Int(i) => u64::try_from(i).ok(),
        Value::Bytes(b) => std::str::from_utf8(&b).ok().and_then(|s| s.parse().ok()),
        _ => None,
    }
}

fn build_opts(
    cfg: &ConnectionConfig,
    target_host: &str,
    target_port: u16,
    use_ssl: bool,
) -> OptsBuilder {
    // mysql_async tries only the first address of a name: pick the one that
    // answers (`localhost` → `::1` refused, `127.0.0.1` listening). The name is
    // kept when a verified certificate must match it.
    let resolved;
    let mut target_host = target_host;
    if cfg.socket().is_none() && crate::detect::is_multi_address(target_host, target_port) {
        let loopback_only = (target_host, target_port)
            .to_socket_addrs()
            .map(|mut it| it.all(|a| a.ip().is_loopback()))
            .unwrap_or(false);
        if loopback_only || !(use_ssl && cfg.ssl_mode == SslMode::Required) {
            if let Ok(a) = crate::detect::first_reachable(target_host, target_port, cfg.connect_timeout().unwrap_or(Duration::from_secs(10))) {
                resolved = a.ip().to_string();
                target_host = resolved.as_str();
            }
        }
    }
    let mut builder = OptsBuilder::new()
        .ip_or_hostname(Some(target_host))
        .tcp_port(target_port)
        .user(Some(cfg.username.as_str()))
        .pass(if cfg.password.is_empty() {
            None
        } else {
            Some(cfg.password.as_str())
        })
        .tcp_connect_timeout(cfg.connect_timeout())
        .read_timeout(cfg.read_timeout())
        .write_timeout(cfg.write_timeout())
        .prefer_socket(false);
    if let Some(sock) = cfg.socket() {
        builder = builder.socket(Some(sock));
    }
    if cfg.use_compression {
        builder = builder.compress(Some(mysql::Compression::default()));
    }
    if let Some(secs) = cfg.keepalive() {
        // TCP keep-alive too, so routers and firewalls see traffic.
        builder = builder.tcp_keepalive_time_ms(Some((secs * 1000).min(u32::MAX as u64) as u32));
    }
    if let Some(max) = cfg.session_limit() {
        if let Some(c) = mysql::PoolConstraints::new(max.min(10), max) {
            builder = builder.pool_opts(mysql::PoolOpts::default().with_constraints(c));
        }
    }

    // TLS over a local socket is pointless (and many servers refuse it).
    if use_ssl && cfg.socket().is_none() {
        match cfg.ssl_mode {
            SslMode::Disabled => {}
            SslMode::Preferred => {
                let ssl = SslOpts::default().with_danger_accept_invalid_certs(true);
                builder = builder.ssl_opts(ssl);
            }
            SslMode::Required => {
                let mut ssl = SslOpts::default();
                if !cfg.ssl_ca_path.trim().is_empty() {
                    ssl = ssl.with_root_cert_path(Some(std::path::PathBuf::from(
                        cfg.ssl_ca_path.trim(),
                    )));
                }
                builder = builder.ssl_opts(ssl);
            }
        }
    }

    builder
}

fn is_ssl_unsupported_error(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("does not have this capability")
        || lower.contains("client requires secure connection")
        || lower.contains("ssl is required")
}

fn open_conn_respecting_ssl(
    cfg: &ConnectionConfig,
    db_host: &str,
    db_port: u16,
) -> Result<Conn, String> {
    match cfg.ssl_mode {
        SslMode::Disabled => Conn::new(build_opts(cfg, db_host, db_port, false))
            .map_err(|e| tf!("Error de conexión MySQL/MariaDB: {}", e)),
        SslMode::Required => Conn::new(build_opts(cfg, db_host, db_port, true))
            .map_err(|e| tf!("Error de conexión MySQL/MariaDB: {}", e)),
        SslMode::Preferred => match Conn::new(build_opts(cfg, db_host, db_port, true)) {
            Ok(c) => Ok(c),
            Err(e) => {
                let msg = e.to_string();
                if is_ssl_unsupported_error(&msg) {
                    Conn::new(build_opts(cfg, db_host, db_port, false))
                        .map_err(|e2| tf!("Error de conexión MySQL/MariaDB: {}", e2))
                } else {
                    Err(tf!("Error de conexión MySQL/MariaDB: {}", msg))
                }
            }
        },
    }
}

fn open_pool_respecting_ssl(
    cfg: &ConnectionConfig,
    db_host: &str,
    db_port: u16,
) -> Result<Pool, String> {
    match cfg.ssl_mode {
        SslMode::Disabled => Pool::new(build_opts(cfg, db_host, db_port, false))
            .map_err(|e| tf!("Error conectando a MySQL/MariaDB: {}", e)),
        SslMode::Required => Pool::new(build_opts(cfg, db_host, db_port, true))
            .map_err(|e| tf!("Error conectando a MySQL/MariaDB: {}", e)),
        SslMode::Preferred => match Pool::new(build_opts(cfg, db_host, db_port, true)) {
            Ok(p) => Ok(p),
            Err(e) => {
                let msg = e.to_string();
                if is_ssl_unsupported_error(&msg) {
                    Pool::new(build_opts(cfg, db_host, db_port, false))
                        .map_err(|e2| tf!("Error conectando a MySQL/MariaDB: {}", e2))
                } else {
                    Err(tf!("Error conectando a MySQL/MariaDB: {}", msg))
                }
            }
        },
    }
}

/// Why a connection test failed: in the SSH tunnel (the database was never
/// reached) or at the database itself.
#[derive(Debug, Clone)]
pub struct TestFailure {
    pub at_ssh: bool,
    pub msg: String,
}

/// A successful connection test.
#[derive(Debug, Clone)]
pub struct TestOk {
    pub msg: String,
    /// "Automático": the server and port that answered.
    pub detected: Option<(ServerKind, u16)>,
}

/// Opens the SSH tunnel (when there is one) and, in "Automático" mode with
/// the server still unknown, finds out which server listens: on the given
/// port, or on the standard ones (3306, 5432, 1433) when there is none.
/// Returns the configuration with the server (and port) filled in.
fn open_target(
    cfg: &ConnectionConfig,
) -> Result<(ConnectionConfig, Option<Tunnel>, String, u16, Option<(ServerKind, u16)>), TestFailure> {
    let ssh_err = |e: crate::tunnel::TunnelError| TestFailure { at_ssh: true, msg: e.msg };
    let mut cfg = cfg.clone();
    if !cfg.needs_detection() {
        let (t, h, p) = crate::tunnel::open_for(&cfg).map_err(ssh_err)?;
        return Ok((cfg, t, h, p, None));
    }
    // Only SQL Server names instances as host\INSTANCE (found through SQL Server Browser).
    if cfg.host.contains('\\') {
        cfg.server_kind = ServerKind::SqlServer;
        if cfg.port == 0 {
            cfg.port = 1433;
        }
        let (t, h, p) = crate::tunnel::open_for(&cfg).map_err(ssh_err)?;
        let found = Some((ServerKind::SqlServer, cfg.port));
        return Ok((cfg, t, h, p, found));
    }
    let ports: Vec<u16> = if cfg.port == 0 { crate::detect::STANDARD_PORTS.to_vec() } else { vec![cfg.port] };
    let timeout = Duration::from_secs(u64::from(cfg.timeout_secs.clamp(2, 30)));
    let mut last = String::new();
    for p in &ports {
        cfg.port = *p;
        let (t, h, lp) = crate::tunnel::open_for(&cfg).map_err(ssh_err)?;
        match crate::detect::probe(&h, lp, timeout) {
            Ok(kind) => {
                cfg.server_kind = kind;
                return Ok((cfg, t, h, lp, Some((kind, *p))));
            }
            Err(e) => last = e.message(&cfg.host, *p),
        }
    }
    let msg = if ports.len() > 1 {
        let host = if cfg.host.trim().is_empty() { "localhost" } else { cfg.host.trim() };
        tf!("No se encontró ningún servidor de base de datos en {} en los puertos estándar (3306, 5432, 1433). Indica el puerto.", host)
    } else {
        last
    };
    Err(TestFailure { at_ssh: false, msg })
}

pub fn test_connection(cfg: &ConnectionConfig) -> Result<TestOk, TestFailure> {
    let (cfg, _tunnel, db_host, db_port, detected) = open_target(cfg)?;
    let cfg = &cfg;
    let db_err = |msg: String| TestFailure { at_ssh: false, msg };
    let done = |msg: String| Ok(TestOk { msg, detected });

    if cfg.is_sqlserver() {
        let (_hub, ver, _) = crate::mssql::connect(cfg, &db_host, db_port, _tunnel.is_some()).map_err(db_err)?;
        let via = if cfg.ssh.enabled { tr(" vía túnel SSH") } else { "" };
        return done(tf!("Conexión exitosa{} · Servidor: {}", via, ver));
    }
    if cfg.is_postgres() {
        let (_hub, ver, _) = crate::pg::connect(cfg, &db_host, db_port).map_err(db_err)?;
        let via = if cfg.ssh.enabled { tr(" vía túnel SSH") } else { "" };
        return done(tf!("Conexión exitosa{} · Servidor: {}", via, ver));
    }
    let mut conn = open_conn_respecting_ssl(cfg, &db_host, db_port).map_err(db_err)?;
    let version: Option<String> = conn
        .query_first("SELECT VERSION()")
        .map_err(|e| db_err(tf!("Conectado, pero falló consulta de versión: {}", e)))?;
    let ver = version.unwrap_or_else(|| "desconocida".to_string());
    if cfg.ssh.enabled {
        done(tf!("Conexión exitosa vía túnel SSH · Servidor: {}", ver))
    } else {
        done(tf!("Conexión exitosa · Servidor: {}", ver))
    }
}

pub fn connect_and_list_databases(
    cfg: &ConnectionConfig,
) -> Result<(ActiveConnection, Vec<String>), String> {
    let (cfg, tunnel, db_host, db_port, detected) = open_target(cfg).map_err(|f| f.msg)?;
    let cfg = &cfg;

    if cfg.is_sqlserver() {
        let (hub, version, databases) = crate::mssql::connect(cfg, &db_host, db_port, tunnel.is_some())?;
        return Ok((
            ActiveConnection {
                pool: Backend::Ms(Arc::new(hub)),
                tunnel,
                server_version: version,
                detected,
            },
            databases,
        ));
    }
    if cfg.is_postgres() {
        let (hub, version, databases) = crate::pg::connect(cfg, &db_host, db_port)?;
        return Ok((
            ActiveConnection {
                pool: Backend::Pg(Arc::new(hub)),
                tunnel,
                server_version: version,
                detected,
            },
            databases,
        ));
    }
    let pool = open_pool_respecting_ssl(cfg, &db_host, db_port)?;
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("No se pudo obtener conexión del pool: {}", e))?;

    if !cfg.charset.trim().is_empty() {
        let _ = conn.query_drop(format!("SET NAMES {}", cfg.charset.trim()));
    }

    let version: String = conn
        .query_first::<String, _>("SELECT VERSION()")
        .ok()
        .flatten()
        .unwrap_or_else(|| "MySQL/MariaDB".to_string());

    let all_dbs: Vec<String> = conn
        .query("SHOW DATABASES")
        .map_err(|e| tf!("Error listando bases de datos: {}", e))?;

    let filter: Vec<String> = cfg
        .filter_databases
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let databases = if filter.is_empty() {
        all_dbs
    } else {
        all_dbs
            .into_iter()
            .filter(|db| filter.iter().any(|f| db.to_ascii_lowercase().contains(f)))
            .collect()
    };

    Ok((
        ActiveConnection {
            pool: Backend::My(pool),
            tunnel,
            server_version: version,
            detected,
        },
        databases,
    ))
}

pub fn fetch_database_objects(b: &Backend, db: &str) -> Result<DatabaseObjects, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::fetch_database_objects(h, db),
        Backend::Ms(h) => return crate::mssql::fetch_database_objects(h, db),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;

    let mut result = DatabaseObjects::default();

    let table_rows: Vec<Row> = conn
        .exec(
            "SELECT TABLE_NAME, AUTO_INCREMENT, \
             COALESCE(DATE_FORMAT(UPDATE_TIME, '%Y-%m-%d %H:%i:%s'), ''), \
             COALESCE(DATA_LENGTH, 0), COALESCE(ENGINE, ''), \
             COALESCE(TABLE_ROWS, 0), COALESCE(TABLE_COMMENT, ''), TABLE_TYPE \
             FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
            (db,),
        )
        .map_err(|e| tf!("Error leyendo tablas de {}: {}", db, e))?;

    for r in table_rows {
        let table_type = col_str(&r, 7);
        let summary = TableSummary {
            name: col_str(&r, 0),
            auto_increment: col_u64(&r, 1),
            update_time: col_str(&r, 2),
            data_length_bytes: col_u64(&r, 3).unwrap_or(0),
            engine: col_str(&r, 4),
            rows: col_u64(&r, 5).unwrap_or(0),
            comment: col_str(&r, 6),
        };
        if table_type.eq_ignore_ascii_case("VIEW") {
            result.views.push(summary);
        } else {
            result.tables.push(summary);
        }
    }

    if let Ok(routine_rows) = conn.exec::<Row, _, _>(
        "SELECT ROUTINE_NAME, ROUTINE_TYPE, DEFINER, \
         COALESCE(DATE_FORMAT(LAST_ALTERED, '%Y-%m-%d %H:%i:%s'), ''), \
         COALESCE(DATA_TYPE, ''), COALESCE(ROUTINE_COMMENT, '') \
         FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = ? ORDER BY ROUTINE_NAME",
        (db,),
    ) {
        for r in routine_rows {
            result.routines.push(RoutineSummary {
                name: col_str(&r, 0),
                routine_type: col_str(&r, 1),
                definer: col_str(&r, 2),
                last_altered: col_str(&r, 3),
                data_type: col_str(&r, 4),
                comment: col_str(&r, 5),
            });
        }
    }

    if let Ok(event_rows) = conn.exec::<Row, _, _>(
        "SELECT EVENT_NAME, COALESCE(STATUS, ''), COALESCE(EVENT_TYPE, ''), \
         COALESCE(CAST(EXECUTE_AT AS CHAR), ''), COALESCE(EVENT_COMMENT, '') \
         FROM information_schema.EVENTS WHERE EVENT_SCHEMA = ? ORDER BY EVENT_NAME",
        (db,),
    ) {
        for r in event_rows {
            result.events.push(EventSummary {
                name: col_str(&r, 0),
                status: col_str(&r, 1),
                event_type: col_str(&r, 2),
                execute_at: col_str(&r, 3),
                comment: col_str(&r, 4),
            });
        }
    }

    if let Ok(trigger_rows) = conn.exec::<Row, _, _>(
        "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE, ACTION_TIMING, EVENT_MANIPULATION, \
         COALESCE(ACTION_ORDER, 0), COALESCE(DEFINER, ''), \
         COALESCE(DATE_FORMAT(CREATED, '%Y-%m-%d %H:%i:%s'), '') \
         FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = ? \
         ORDER BY EVENT_OBJECT_TABLE, ACTION_TIMING DESC, EVENT_MANIPULATION, ACTION_ORDER",
        (db,),
    ) {
        for r in trigger_rows {
            result.triggers.push(TriggerSummary {
                name: col_str(&r, 0),
                table: col_str(&r, 1),
                timing: col_str(&r, 2),
                event: col_str(&r, 3),
                order: col_u64(&r, 4).unwrap_or(0),
                definer: col_str(&r, 5),
                created: col_str(&r, 6),
            });
        }
    }

    if let Ok(user_rows) = conn.query::<Row, _>(
        "SELECT User, Host, COALESCE(plugin, ''), '' FROM mysql.user ORDER BY User, Host",
    ) {
        for r in user_rows {
            result.users.push(UserSummary {
                user: col_str(&r, 0),
                host: col_str(&r, 1),
                plugin: col_str(&r, 2),
                account_locked: col_str(&r, 3),
            });
        }
    }

    Ok(result)
}

pub fn fetch_table_rows(
    b: &Backend,
    db: &str,
    table: &str,
    where_clause: &str,
    order_by: &str,
    limit: u64,
    offset: u64,
) -> Result<TableDataPage, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::fetch_table_rows(h, db, table, where_clause, order_by, limit, offset),
        Backend::Ms(h) => return crate::mssql::fetch_table_rows(h, db, table, where_clause, order_by, limit, offset),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;

    let fq_table = format!("{}.{}", backtick_ident(db), backtick_ident(table));
    let filter = where_clause.trim();
    let where_sql = if filter.is_empty() {
        String::new()
    } else {
        format!(" WHERE {filter}")
    };
    let order = order_by.trim();
    let order_sql = if order.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {order}")
    };

    let count_sql = format!("SELECT COUNT(*) FROM {fq_table}{where_sql}");
    let total_rows: u64 = conn
        .query_first(&count_sql)
        .map_err(|e| tf!("Error contando filas: {}", e))?
        .unwrap_or(0);

    let pk_names: Vec<String> = conn
        .exec(
            "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY ORDINAL_POSITION",
            (db, table),
        )
        .unwrap_or_default();

    // limit 0: every row (no LIMIT).
    let page_sql = if limit == 0 { String::new() } else { format!(" LIMIT {limit} OFFSET {offset}") };
    let data_sql = format!("SELECT * FROM {fq_table}{where_sql}{order_sql}{page_sql}");
    let res = conn
        .query_iter(&data_sql)
        .map_err(|e| tf!("Error leyendo filas: {}", e))?;

    let cols_meta = res.columns();
    let columns: Vec<String> = cols_meta
        .as_ref()
        .iter()
        .map(|c| c.name_str().to_string())
        .collect();
    let readonly: Vec<bool> = cols_meta
        .as_ref()
        .iter()
        .map(|c| {
            use mysql::consts::ColumnType::*;
            c.character_set() == 63
                && matches!(
                    c.column_type(),
                    MYSQL_TYPE_BLOB
                        | MYSQL_TYPE_TINY_BLOB
                        | MYSQL_TYPE_MEDIUM_BLOB
                        | MYSQL_TYPE_LONG_BLOB
                        | MYSQL_TYPE_GEOMETRY
                        | MYSQL_TYPE_VAR_STRING
                        | MYSQL_TYPE_STRING
                        | MYSQL_TYPE_VARCHAR
                )
        })
        .collect();
    let pk_cols: Vec<usize> = pk_names
        .iter()
        .filter_map(|n| columns.iter().position(|c| c == n))
        .collect();

    let mut rows = Vec::new();
    for row_res in res {
        let row = row_res.map_err(|e| tf!("Error leyendo fila: {}", e))?;
        let mut cells = Vec::with_capacity(columns.len());
        for i in 0..columns.len() {
            let v = row.get::<Value, _>(i).unwrap_or(Value::NULL);
            cells.push(cell_text(v, row.columns_ref().get(i)));
        }
        rows.push(cells);
    }

    Ok(TableDataPage {
        columns,
        rows,
        pk_cols,
        readonly,
        total_rows,
    })
}

pub fn fetch_table_design(b: &Backend, db: &str, table: &str) -> Result<TableDesignData, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::fetch_table_design(h, db, table),
        Backend::Ms(h) => return crate::mssql::fetch_table_design(h, db, table),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;

    let fq_table = format!("{}.{}", backtick_ident(db), backtick_ident(table));

    let col_rows: Vec<Row> = conn
        .query(format!("SHOW FULL COLUMNS FROM {fq_table}"))
        .map_err(|e| tf!("Error leyendo columnas: {}", e))?;

    let mut columns = Vec::new();
    for r in col_rows {
        columns.push(ColumnMeta {
            name: col_str(&r, 0),
            col_type: col_str(&r, 1),
            collation: col_str(&r, 2),
            nullable: col_str(&r, 3),
            key: col_str(&r, 4),
            // NULL default (or none) is shown as empty: no DEFAULT clause.
            default_val: col_str(&r, 5),
            extra: col_str(&r, 6),
            comment: col_str(&r, 8),
        });
    }

    let idx_rows: Vec<Row> = conn
        .query(format!("SHOW INDEX FROM {fq_table}"))
        .unwrap_or_default();
    let mut indexes = Vec::new();
    for r in idx_rows {
        indexes.push(IndexMeta {
            non_unique: col_u64(&r, 1).unwrap_or(1) != 0,
            key_name: col_str(&r, 2),
            seq_in_index: col_u64(&r, 3).unwrap_or(1) as u32,
            column_name: col_str(&r, 4),
            index_type: col_str(&r, 10),
            comment: col_str(&r, 11),
        });
    }

    let ddl_row: Option<Row> = conn.query_first(format!("SHOW CREATE TABLE {fq_table}")).ok().flatten();
    let create_ddl = ddl_row.map(|r| col_str(&r, 1)).unwrap_or_default();

    // Foreign keys, one row per column.
    let mut foreign_keys: Vec<ForeignKeyMeta> = Vec::new();
    let fk_rows: Vec<Row> = conn
        .exec(
            "SELECT k.CONSTRAINT_NAME, k.COLUMN_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, \
             k.REFERENCED_COLUMN_NAME, r.DELETE_RULE, r.UPDATE_RULE \
             FROM information_schema.KEY_COLUMN_USAGE k \
             JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
               ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME \
              AND r.TABLE_NAME = k.TABLE_NAME \
             WHERE k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ? AND k.REFERENCED_TABLE_NAME IS NOT NULL \
             ORDER BY k.CONSTRAINT_NAME, k.ORDINAL_POSITION",
            (db, table),
        )
        .unwrap_or_default();
    for r in fk_rows {
        let name = col_str(&r, 0);
        if foreign_keys.last().map(|f| f.name != name).unwrap_or(true) {
            foreign_keys.push(ForeignKeyMeta {
                name: name.clone(),
                ref_db: col_str(&r, 2),
                ref_table: col_str(&r, 3),
                on_delete: col_str(&r, 5),
                on_update: col_str(&r, 6),
                ..Default::default()
            });
        }
        if let Some(fk) = foreign_keys.last_mut() {
            fk.columns.push(col_str(&r, 1));
            fk.ref_columns.push(col_str(&r, 4));
        }
    }

    // CHECK constraints: MariaDB keeps the table name (and the level, so the
    // column-level ones, part of their column, stay out); MySQL needs a join.
    let check_queries = [
        "SELECT CONSTRAINT_NAME, CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS \
         WHERE CONSTRAINT_SCHEMA = ? AND TABLE_NAME = ? AND LEVEL = 'Table' ORDER BY CONSTRAINT_NAME",
        "SELECT CONSTRAINT_NAME, CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS \
         WHERE CONSTRAINT_SCHEMA = ? AND TABLE_NAME = ? ORDER BY CONSTRAINT_NAME",
        "SELECT cc.CONSTRAINT_NAME, cc.CHECK_CLAUSE FROM information_schema.TABLE_CONSTRAINTS tc \
         JOIN information_schema.CHECK_CONSTRAINTS cc \
           ON cc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA AND cc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME \
         WHERE tc.CONSTRAINT_TYPE = 'CHECK' AND tc.TABLE_SCHEMA = ? AND tc.TABLE_NAME = ? \
         ORDER BY cc.CONSTRAINT_NAME",
    ];
    let mut checks = Vec::new();
    for q in check_queries {
        if let Ok(rows) = conn.exec::<Row, _, _>(q, (db, table)) {
            checks = rows
                .iter()
                .map(|r| CheckMeta { name: col_str(r, 0), clause: col_str(r, 1) })
                .collect();
            break;
        }
    }

    let triggers: Vec<TriggerMeta> = conn
        .exec::<Row, _, _>(
            "SELECT TRIGGER_NAME, ACTION_TIMING, EVENT_MANIPULATION, ACTION_STATEMENT \
             FROM information_schema.TRIGGERS WHERE EVENT_OBJECT_SCHEMA = ? AND EVENT_OBJECT_TABLE = ? \
             ORDER BY ACTION_TIMING DESC, EVENT_MANIPULATION, ACTION_ORDER",
            (db, table),
        )
        .unwrap_or_default()
        .iter()
        .map(|r| TriggerMeta {
            name: col_str(r, 0),
            timing: col_str(r, 1),
            event: col_str(r, 2),
            body: col_str(r, 3),
        })
        .collect();

    // Charsets and collations: MariaDB 10.10+ lists the full names
    // (utf8mb4_uca1400_ai_ci) only in the applicability table.
    let mut collations: Vec<(String, String, bool)> = Vec::new();
    for q in [
        "SELECT CHARACTER_SET_NAME, FULL_COLLATION_NAME, IS_DEFAULT \
         FROM information_schema.COLLATION_CHARACTER_SET_APPLICABILITY ORDER BY 1, 2",
        "SELECT CHARACTER_SET_NAME, COLLATION_NAME, IS_DEFAULT FROM information_schema.COLLATIONS \
         WHERE CHARACTER_SET_NAME IS NOT NULL ORDER BY 1, 2",
    ] {
        if let Ok(rows) = conn.query::<Row, _>(q) {
            collations = rows
                .iter()
                .map(|r| (col_str(r, 0), col_str(r, 1), col_str(r, 2).eq_ignore_ascii_case("yes")))
                .filter(|(c, n, _)| !c.is_empty() && !n.is_empty())
                .collect();
            if !collations.is_empty() {
                break;
            }
        }
    }

    let info: Option<Row> = conn
        .exec_first(
            "SELECT COALESCE(TABLE_COMMENT, ''), COALESCE(TABLE_COLLATION, ''), AUTO_INCREMENT \
             FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
            (db, table),
        )
        .unwrap_or(None);
    let mut options = parse_table_options(&create_ddl);
    if let Some(r) = info {
        options.comment = col_str(&r, 0);
        if options.collation.is_empty() {
            options.collation = col_str(&r, 1);
        }
        if options.auto_increment.is_empty() {
            options.auto_increment = col_u64(&r, 2).map(|v| v.to_string()).unwrap_or_default();
        }
    }
    if options.charset.is_empty() {
        if let Some((cs, _, _)) = collations.iter().find(|(_, c, _)| *c == options.collation) {
            options.charset = cs.clone();
        }
    }

    Ok(TableDesignData {
        columns,
        indexes,
        create_ddl,
        foreign_keys,
        checks,
        triggers,
        options,
        collations,
    })
}

/// Table options written after the closing parenthesis of SHOW CREATE TABLE
/// (`) ENGINE=InnoDB AUTO_INCREMENT=5 DEFAULT CHARSET=utf8mb4 ...`). The
/// comment is read from information_schema instead.
pub fn parse_table_options(ddl: &str) -> TableOptions {
    let mut o = TableOptions::default();
    let Some(line) = ddl.lines().find(|l| l.starts_with(')')) else {
        return o;
    };
    let chars: Vec<char> = line[1..].chars().collect();
    let mut i = 0;
    let mut prev_word = String::new();
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let start = i;
        while i < chars.len() && chars[i] != '=' && !chars[i].is_whitespace() {
            i += 1;
        }
        let key: String = chars[start..i].iter().filter(|c| **c != '`').collect::<String>().to_ascii_uppercase();
        if i >= chars.len() || chars[i] != '=' {
            prev_word = key;
            continue;
        }
        i += 1;
        let mut val = String::new();
        if i < chars.len() && chars[i] == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        val.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                val.push(chars[i]);
                i += 1;
            }
        } else {
            while i < chars.len() && !chars[i].is_whitespace() {
                val.push(chars[i]);
                i += 1;
            }
        }
        let key = if key == "SET" && prev_word == "CHARACTER" { "CHARSET".to_string() } else { key };
        match key.as_str() {
            "AUTO_INCREMENT" => o.auto_increment = val,
            "CHARSET" => o.charset = val,
            "COLLATE" => o.collation = val,
            "ROW_FORMAT" => o.row_format = val.to_ascii_uppercase(),
            "AVG_ROW_LENGTH" => o.avg_row_length = val,
            "MAX_ROWS" => o.max_rows = val,
            "MIN_ROWS" => o.min_rows = val,
            "KEY_BLOCK_SIZE" => o.key_block_size = val,
            "STATS_AUTO_RECALC" => o.stats_auto_recalc = val.to_ascii_uppercase(),
            "STATS_PERSISTENT" => o.stats_persistent = val.to_ascii_uppercase(),
            "STATS_SAMPLE_PAGES" => o.stats_sample_pages = val,
            "CHECKSUM" => o.checksum = val == "1",
            _ => {}
        }
        prev_word.clear();
    }
    o
}

#[cfg(test)]
mod table_option_tests {
    use super::parse_table_options;

    #[test]
    fn reads_options_line() {
        let ddl = "CREATE TABLE `t` (\n  `id` int NOT NULL,\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB AUTO_INCREMENT=1502354 DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci ROW_FORMAT=DYNAMIC STATS_PERSISTENT=0 `PAGE_CHECKSUM`=1 COMMENT='a b ''c'''\n/*!50100 PARTITION BY HASH (`id`) */";
        let o = parse_table_options(ddl);
        assert_eq!(o.auto_increment, "1502354");
        assert_eq!(o.charset, "utf8mb4");
        assert_eq!(o.collation, "utf8mb4_0900_ai_ci");
        assert_eq!(o.row_format, "DYNAMIC");
        assert_eq!(o.stats_persistent, "0");
        assert!(o.max_rows.is_empty());
        let o = parse_table_options("CREATE TABLE x (\n  a int\n) ENGINE=MyISAM DEFAULT CHARACTER SET=latin1 CHECKSUM=1");
        assert_eq!(o.charset, "latin1");
        assert!(o.checksum);
    }
}

pub fn execute_sql(b: &Backend, db_opt: Option<&str>, sql: &str) -> QueryResult {
    execute_sql_ro(b, db_opt, sql, false)
}

/// Runs a script. With `read_only` the session is put in read-only
/// transaction mode while it runs (`SET SESSION TRANSACTION READ ONLY`), so
/// the server itself refuses any change, even one made by a function called
/// from a SELECT; the normal mode is restored before the connection goes back
/// to the pool.
pub fn execute_sql_ro(b: &Backend, db_opt: Option<&str>, sql: &str, read_only: bool) -> QueryResult {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::execute_sql(h, db_opt, sql, read_only),
        Backend::Ms(h) => return crate::mssql::execute_sql(h, db_opt, sql, read_only),
    };
    let start = Instant::now();
    let mut conn = match pool.get_conn() {
        Ok(c) => c,
        Err(e) => {
            return QueryResult {
                columns: Vec::new(),
                rows: Vec::new(),
                affected_rows: 0,
                elapsed_ms: start.elapsed().as_millis(),
                message: tf!("Error obteniendo conexión: {}", e),
                is_error: true,
            };
        }
    };

    if let Some(db) = db_opt {
        if !db.trim().is_empty() {
            if let Err(e) = conn.query_drop(format!("USE {}", backtick_ident(db))) {
                return QueryResult {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    affected_rows: 0,
                    elapsed_ms: start.elapsed().as_millis(),
                    message: tf!("Error seleccionando base `{}`: {}", db, e),
                    is_error: true,
                };
            }
        }
    }

    let statements = split_sql_statements(sql);
    if statements.is_empty() {
        return QueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
            affected_rows: 0,
            elapsed_ms: 0,
            message: tr("No hay sentencias SQL para ejecutar.").to_string(),
            is_error: true,
        };
    }
    if !read_only {
        return run_my_statements(&mut conn, statements, start);
    }
    // MySQL 5.6.5+ / MariaDB 10.0+; older servers only have the client check.
    let ro_set = conn.query_drop("SET SESSION TRANSACTION READ ONLY").is_ok();
    let res = run_my_statements(&mut conn, statements, start);
    if ro_set {
        let _ = conn.query_drop("ROLLBACK");
        if conn.query_drop("SET SESSION TRANSACTION READ WRITE").is_err() {
            // Never hand a read-only session back to the pool.
            drop(mysql::PooledConn::unwrap(conn));
        }
    }
    res
}

fn run_my_statements(conn: &mut mysql::PooledConn, statements: Vec<String>, start: Instant) -> QueryResult {

    let mut last_columns = Vec::new();
    let mut last_rows = Vec::new();
    let mut total_affected = 0u64;
    let mut executed_count = 0usize;

    for stmt in statements {
        let err = |msg: String, columns: Vec<String>, rows: Vec<Vec<Option<String>>>, affected: u64| QueryResult {
            columns,
            rows,
            affected_rows: affected,
            elapsed_ms: start.elapsed().as_millis(),
            message: msg,
            is_error: true,
        };
        match conn.query_iter(&stmt) {
            Ok(mut res) => {
                executed_count += 1;
                // CALL and multi-result statements return several sets: read
                // them all so an error raised after the first one is reported.
                while let Some(set) = res.iter() {
                    let cols: Vec<String> = set
                        .columns()
                        .as_ref()
                        .iter()
                        .map(|c| c.name_str().to_string())
                        .collect();
                    if cols.is_empty() {
                        total_affected += set.affected_rows();
                        for r in set {
                            if let Err(e) = r {
                                return err(tf!("Error SQL: {}", e), Vec::new(), Vec::new(), total_affected);
                            }
                        }
                        continue;
                    }
                    let mut rows = Vec::new();
                    for row_res in set {
                        match row_res {
                            Ok(row) => {
                                let mut cells = Vec::with_capacity(cols.len());
                                for i in 0..cols.len() {
                                    let cell = match row.get::<Value, _>(i) {
                                        Some(v) => cell_text(v, row.columns_ref().get(i)),
                                        None => Some(String::new()),
                                    };
                                    cells.push(cell);
                                }
                                rows.push(cells);
                            }
                            Err(e) => {
                                return err(tf!("Error leyendo resultados: {}", e), cols, rows, total_affected);
                            }
                        }
                    }
                    last_columns = cols;
                    last_rows = rows;
                }
            }
            Err(e) => {
                let msg = tf!("Error SQL en la sentencia {} ({} ejecutada(s) antes): {}\n\nSQL: {}", executed_count + 1, executed_count, e, {
                        let head: String = stmt.chars().take(300).collect();
                        if head.len() < stmt.len() { format!("{head} …") } else { head }
                    });
                return err(msg, Vec::new(), Vec::new(), total_affected);
            }
        }
    }

    let elapsed_ms = start.elapsed().as_millis();
    let msg = if !last_columns.is_empty() {
        tf!("OK · {} fila(s) · {} sentencia(s) · {} ms", last_rows.len(), executed_count, elapsed_ms)
    } else {
        tf!("OK · {} fila(s) afectada(s) · {} sentencia(s) · {} ms", total_affected, executed_count, elapsed_ms)
    };

    QueryResult {
        columns: last_columns,
        rows: last_rows,
        affected_rows: total_affected,
        elapsed_ms,
        message: msg,
        is_error: false,
    }
}

fn sql_literal(v: &Value) -> String {
    match v {
        Value::NULL => "NULL".to_string(),
        Value::Int(n) => n.to_string(),
        Value::UInt(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Double(d) => d.to_string(),
        Value::Bytes(b) if std::str::from_utf8(b).is_err() => {
            let mut out = String::from("0x");
            for byte in b {
                out.push_str(&format!("{byte:02X}"));
            }
            out
        }
        other => quote_sql_string(&format_mysql_value(other)),
    }
}

/// Quotes a text as an SQL string literal. NUL and Ctrl+Z are escaped as
/// `mysqldump` does: the `mysql` client rejects a script with a raw NUL.
pub fn quote_sql_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\x1a' => out.push_str("\\Z"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// Where a dump comes from, for its header.
#[derive(Clone, Default)]
pub struct DumpSource {
    pub server: String,
    pub host: String,
    pub version: String,
}

/// Optional extras of a MySQL/MariaDB dump. All off = the plain dump.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DumpOptions {
    /// Fixed SQL_MODE while loading: ids 0, zero dates and escapes stay as they are.
    pub sql_mode: bool,
    /// TIMESTAMP columns written, and loaded, in UTC.
    pub utc: bool,
    pub no_unique_checks: bool,
    /// Every table as it was at the same moment.
    pub snapshot: bool,
    /// Collations of recent servers replaced by ones every server knows.
    pub portable_collations: bool,
    /// No DROP TABLE; tables are created only when missing.
    pub keep_tables: bool,
    pub multi_rows: bool,
    pub rows_per_insert: usize,
}

impl Default for DumpOptions {
    fn default() -> Self {
        Self {
            sql_mode: false,
            utc: false,
            no_unique_checks: false,
            snapshot: false,
            portable_collations: false,
            keep_tables: false,
            multi_rows: false,
            rows_per_insert: 500,
        }
    }
}

impl DumpOptions {
    /// Extras that only make the load more faithful.
    pub fn check_recommended(&mut self) {
        (self.sql_mode, self.utc, self.snapshot) = (true, true, true);
    }
}

/// Session variables set at the start of a script, and put back at its end.
pub fn session_guard(sql_mode: bool, utc: bool, no_unique_checks: bool) -> (String, String) {
    let (mut head, mut tail) = (String::new(), String::new());
    for (on, var, value) in [
        (sql_mode, "SQL_MODE", "'NO_AUTO_VALUE_ON_ZERO'"),
        (utc, "TIME_ZONE", "'+00:00'"),
        (no_unique_checks, "UNIQUE_CHECKS", "0"),
    ] {
        if on {
            head.push_str(&format!("SET @OLD_{var} = @@{var}, {var} = {value};\n"));
            tail.push_str(&format!("SET {var} = @OLD_{var};\n"));
        }
    }
    (head, tail)
}

/// Replaces the collations only recent servers have (`utf8mb4_uca1400_ai_ci`
/// of MariaDB, `utf8mb4_0900_ai_ci` of MySQL 8). Those that tell accents or
/// case apart become `_bin`, so a unique key never finds new duplicates.
fn portable_collations(ddl: &str) -> String {
    let mut out = String::with_capacity(ddl.len());
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let flush = |word: &mut String, out: &mut String| {
        let cut = ["_uca1400_", "_0900_"].iter().find_map(|m| word.find(m));
        match cut {
            Some(i) => {
                let strict = word.contains("_as_") || word.ends_with("_bin") || word.ends_with("_cs");
                out.push_str(&word[..i]);
                out.push_str(if strict { "_bin" } else { "_unicode_ci" });
            }
            None => out.push_str(word),
        }
        word.clear();
    };
    for c in ddl.chars() {
        if let Some(q) = quote {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' && q == '\'' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            if matches!(c, '\'' | '`') {
                quote = Some(c);
            }
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Header comment of a dump.
pub(crate) fn dump_header(src: &DumpSource, db: &str) -> String {
    let kind = if src.version.to_ascii_lowercase().contains("mariadb") { "MariaDB" } else { "MySQL" };
    let rows = [
        (tr("Servidor de origen"), src.server.as_str()),
        (tr("Tipo de servidor"), kind),
        (tr("Versión del servidor"), src.version.as_str()),
        (tr("Host de origen"), src.host.as_str()),
        (tr("Base de datos de origen"), db),
        (tr("Codificación del archivo"), "65001 (UTF-8)"),
    ];
    let mut out = format!("/*\n {}\n\n", tr("Volcado SQL de navicraft"));
    for (k, v) in rows {
        // A name with "*/" would close the comment.
        let v = crate::export::one_line(v).replace("*/", "* /");
        out.push_str(&format!(" {k:<25}: {v}\n"));
    }
    out.push_str(&format!("\n {}: {}\n*/\n\n", tr("Fecha"), crate::export::now_text("%d/%m/%Y %H:%M:%S")));
    out
}

/// Numeric columns go without quotes when the text is a plain number.
fn is_numeric_column(t: mysql::consts::ColumnType) -> bool {
    use mysql::consts::ColumnType::*;
    matches!(
        t,
        MYSQL_TYPE_TINY
            | MYSQL_TYPE_SHORT
            | MYSQL_TYPE_INT24
            | MYSQL_TYPE_LONG
            | MYSQL_TYPE_LONGLONG
            | MYSQL_TYPE_FLOAT
            | MYSQL_TYPE_DOUBLE
            | MYSQL_TYPE_DECIMAL
            | MYSQL_TYPE_NEWDECIMAL
            | MYSQL_TYPE_YEAR
    )
}

/// Literal of a dumped value, by the type of its column.
pub(crate) fn dump_literal(v: &Value, t: mysql::consts::ColumnType) -> String {
    match v {
        Value::Bytes(b) if t == mysql::consts::ColumnType::MYSQL_TYPE_BIT => format!("b'{:b}'", bit_bytes_to_u64(b)),
        Value::Bytes(b)
            if is_numeric_column(t)
                && !b.is_empty()
                && b.iter().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'+' | b'e' | b'E')) =>
        {
            String::from_utf8_lossy(b).into_owned()
        }
        v => sql_literal(v),
    }
}

/// Stops the query a connection is still sending. Without it, leaving a big
/// result half read would wait until the server sent the rest.
pub(crate) fn kill_query(pool: &Pool, id: u32) {
    if let Ok(mut c) = pool.get_conn() {
        let _ = c.query_drop(format!("KILL QUERY {id}"));
    }
}

/// Text in UTF-8 whatever the character set of the connection is. Servers
/// before 5.5.3 only know `utf8`. Returns the name used.
pub(crate) fn set_names_utf8(conn: &mut mysql::PooledConn) -> Result<&'static str, String> {
    if conn.query_drop("SET NAMES utf8mb4").is_ok() {
        return Ok("utf8mb4");
    }
    conn.query_drop("SET NAMES utf8").map(|_| "utf8").map_err(|e| e.to_string())
}

/// Runs a query and hands over its rows one by one, without keeping them in
/// memory. `row` stops the query by returning an error. `utc` (MySQL):
/// TIMESTAMP values in UTC.
pub fn stream_rows(
    b: &Backend,
    db: &str,
    sql: &str,
    has_order: bool,
    utc: bool,
    row: &mut dyn FnMut(Vec<Option<String>>) -> Result<(), String>,
) -> Result<(), String> {
    match b {
        Backend::My(pool) => {
            let mut conn = pool.get_conn().map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
            conn.query_drop(format!("USE {}", backtick_ident(db)))
                .map_err(|e| tf!("No se pudo usar `{}`: {}", db, e))?;
            set_names_utf8(&mut conn)?;
            if utc {
                conn.query_drop("SET TIME_ZONE = '+00:00'").map_err(|e| e.to_string())?;
            }
            let id = conn.connection_id();
            let res = conn.query_iter(sql).map_err(|e| e.to_string())?;
            for r in res {
                let r = r.map_err(|e| tf!("Error leyendo fila: {}", e))?;
                let cells = (0..r.len()).map(|i| mysql_text(&r, i)).collect();
                if let Err(e) = row(cells) {
                    kill_query(pool, id);
                    return Err(e);
                }
            }
            Ok(())
        }
        Backend::Pg(_) => {
            // A cursor on its own connection: one snapshot, a page at a time.
            let mut s = Session::open(b, Some(db))?;
            s.exec("BEGIN READ ONLY")?;
            s.exec(&format!("DECLARE navicraft_export NO SCROLL CURSOR FOR {sql}"))?;
            loop {
                let (_, rows) = s.query("FETCH 1000 FROM navicraft_export")?;
                if rows.is_empty() {
                    return s.exec("COMMIT");
                }
                for r in rows {
                    row(r)?;
                }
            }
        }
        Backend::Ms(_) => {
            const PAGE: u64 = 2000;
            let mut offset = 0;
            loop {
                let (_, rows) = query_rows(b, Some(db), &format!("{sql}{}", Dialect::Ms.page(has_order, PAGE, offset)))?;
                let n = rows.len() as u64;
                for r in rows {
                    row(r)?;
                }
                if n < PAGE {
                    return Ok(());
                }
                offset += PAGE;
            }
        }
    }
}

/// Writes an SQL dump (structure, optionally data) of a whole database or of some tables.
/// `opts` applies to MySQL/MariaDB.
#[allow(clippy::too_many_arguments)]
pub fn dump_sql(
    b: &Backend,
    db: &str,
    only_tables: Option<&[String]>,
    with_data: bool,
    out_path: &Path,
    source: &DumpSource,
    opts: &DumpOptions,
    p: &Progress,
) -> Result<String, String> {
    p.log(tf!("[DMP] Inicio del volcado SQL ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    let r = match b {
        Backend::My(pool) => dump_my(b, pool, db, only_tables, with_data, out_path, source, opts, p),
        Backend::Pg(h) => crate::pg::dump_sql(h, db, only_tables, with_data, out_path, p),
        Backend::Ms(h) => crate::mssql::dump_sql(h, db, only_tables, with_data, out_path, p),
    };
    match &r {
        Ok(_) => p.log(tf!("[DMP] Finalizado correctamente ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S"))),
        Err(e) => {
            p.error(e);
            p.log(tr("[DMP] El volcado quedó incompleto: no lo use para restaurar.").into());
        }
    }
    r
}

/// Longest INSERT of several rows in a dump.
pub(crate) const INSERT_BYTES: usize = 1 << 20;

#[allow(clippy::too_many_arguments)]
fn dump_my(
    b: &Backend,
    pool: &Pool,
    db: &str,
    only_tables: Option<&[String]>,
    with_data: bool,
    out_path: &Path,
    source: &DumpSource,
    opts: &DumpOptions,
    p: &Progress,
) -> Result<String, String> {
    p.log(tr("[DMP] Obteniendo tablas").into());
    let tables: Vec<String> = match only_tables {
        Some(list) => list.to_vec(),
        None => base_tables(b, db)?,
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let names = set_names_utf8(&mut conn)?;
    let conn_id = conn.connection_id();
    if opts.utc {
        conn.query_drop("SET TIME_ZONE = '+00:00'").map_err(|e| e.to_string())?;
    }
    if opts.snapshot && with_data {
        conn.query_drop("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .and_then(|_| conn.query_drop("START TRANSACTION WITH CONSISTENT SNAPSHOT"))
            .map_err(|e| tf!("No se pudo iniciar la transacción: {}", e))?;
    }
    let (guard, restore) = session_guard(opts.sql_mode, opts.utc, opts.no_unique_checks);
    if with_data {
        for table in &tables {
            p.check()?;
            let n: Option<u64> = conn
                .query_first(format!("SELECT COUNT(*) FROM {}.{}", backtick_ident(db), backtick_ident(table)))
                .map_err(|e| tf!("Error leyendo `{}`: {}", table, e))?;
            p.total.fetch_add(n.unwrap_or(0), Ordering::Relaxed);
        }
    }

    let mut file = BufWriter::new(
        File::create(out_path).map_err(|e| tf!("No se pudo crear {}: {}", out_path.display(), e))?,
    );
    let werr = |e: std::io::Error| tf!("Error escribiendo el volcado: {}", e);
    let title = |file: &mut BufWriter<File>, text: &str| {
        let line = "-- ----------------------------";
        writeln!(file, "{line}\n-- {}\n{line}", crate::export::one_line(text)).map_err(werr)
    };
    write!(file, "{}", dump_header(source, db)).map_err(werr)?;
    writeln!(file, "SET NAMES {names};\n{guard}SET FOREIGN_KEY_CHECKS = 0;\n").map_err(werr)?;
    if only_tables.is_none() {
        writeln!(file, "CREATE DATABASE IF NOT EXISTS {};", backtick_ident(db)).map_err(werr)?;
        writeln!(file, "USE {};\n", backtick_ident(db)).map_err(werr)?;
    }

    let mut row_count = 0usize;
    for table in &tables {
        p.check()?;
        let started = Instant::now();
        let fq_table = format!("{}.{}", backtick_ident(db), backtick_ident(table));
        p.log(tf!("[DMP] {}: obteniendo la estructura", table));
        let row: Option<Row> = conn
            .query_first(format!("SHOW CREATE TABLE {fq_table}"))
            .map_err(|e| tf!("Error leyendo DDL de `{}`: {}", table, e))?;
        if let Some(row) = row {
            let mut ddl = col_str(&row, 1);
            if opts.portable_collations {
                ddl = portable_collations(&ddl);
            }
            if opts.keep_tables {
                ddl = ddl.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1);
            }
            title(&mut file, &tf!("Estructura de la tabla {}", table))?;
            if !opts.keep_tables {
                writeln!(file, "DROP TABLE IF EXISTS {};", backtick_ident(table)).map_err(werr)?;
            }
            writeln!(file, "{ddl};\n").map_err(werr)?;
        }
        if with_data {
            p.log(tf!("[DMP] {}: transfiriendo registros", table));
            // Generated columns cannot be inserted.
            let fields: Vec<Row> = conn
                .query(format!("SHOW COLUMNS FROM {fq_table}"))
                .map_err(|e| tf!("Error leyendo columnas: {}", e))?;
            let cols: Vec<String> = fields
                .iter()
                .filter(|r| !col_str(r, 5).to_ascii_uppercase().contains(" GENERATED"))
                .map(|r| backtick_ident(&col_str(r, 0)))
                .collect();
            let cols = cols.join(", ");
            title(&mut file, &tf!("Registros de {}", table))?;
            let prefix = format!("INSERT INTO {} ({cols}) VALUES", backtick_ident(table));
            let per_insert = if opts.multi_rows { opts.rows_per_insert.max(1) } else { 1 };
            // Rows waiting for their INSERT, and their size.
            let mut pending: Vec<String> = Vec::new();
            let mut bytes = 0;
            let insert = |file: &mut BufWriter<File>, rows: &mut Vec<String>| {
                let gap = if rows.len() > 1 { "\n  " } else { " " };
                let r = match rows.is_empty() {
                    true => Ok(()),
                    false => writeln!(file, "{prefix}{gap}{};", rows.join(",\n  ")).map_err(werr),
                };
                rows.clear();
                r
            };
            writeln!(file, "BEGIN;").map_err(werr)?;
            let res = conn
                .query_iter(format!("SELECT {cols} FROM {fq_table}"))
                .map_err(|e| tf!("Error leyendo `{}`: {}", table, e))?;
            for row_res in res {
                let row = row_res.map_err(|e| tf!("Error leyendo fila: {}", e))?;
                let vals: Vec<String> = row
                    .columns_ref()
                    .iter()
                    .enumerate()
                    .map(|(i, c)| dump_literal(row.as_ref(i).unwrap_or(&Value::NULL), c.column_type()))
                    .collect();
                let text = format!("({})", vals.join(", "));
                let mut wrote = Ok(());
                // Small enough for the default max_allowed_packet of any server.
                if pending.len() >= per_insert || bytes + text.len() > INSERT_BYTES {
                    wrote = insert(&mut file, &mut pending);
                    bytes = 0;
                }
                bytes += text.len();
                pending.push(text);
                if let Err(e) = wrote.and_then(|_| p.row()) {
                    kill_query(pool, conn_id);
                    return Err(e);
                }
                row_count += 1;
            }
            insert(&mut file, &mut pending)?;
            writeln!(file, "COMMIT;\n").map_err(werr)?;
        }
        p.log(tf!("[DMP] {}: finalizada ({} s)", table, format!("{:.2}", started.elapsed().as_secs_f64())));
    }
    write!(file, "SET FOREIGN_KEY_CHECKS = 1;\n{restore}").map_err(werr)?;
    file.flush().map_err(werr)?;

    Ok(if with_data {
        tf!("Volcado de {} tabla(s) y {} fila(s) guardado en {}", tables.len(), row_count, out_path.display())
    } else {
        tf!("Volcado de estructura de {} tabla(s) guardado en {}", tables.len(), out_path.display())
    })
}

pub fn list_databases(b: &Backend, filter_csv: &str) -> Result<Vec<String>, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::list_databases(h, filter_csv),
        Backend::Ms(h) => return crate::mssql::list_databases(h, filter_csv),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let all: Vec<String> = conn
        .query("SHOW DATABASES")
        .map_err(|e| tf!("Error listando bases de datos: {}", e))?;
    let filter: Vec<String> = filter_csv
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    Ok(if filter.is_empty() {
        all
    } else {
        all.into_iter()
            .filter(|d| filter.iter().any(|f| d.to_ascii_lowercase().contains(f)))
            .collect()
    })
}

/// Longest piece of a failed statement quoted in an error message.
const SQL_EXCERPT_CHARS: usize = 1500;

/// The statement quoted in an error message, cut when it is long: a bulk
/// INSERT can be megabytes, too much to show (or to keep in a log).
pub fn sql_excerpt(st: &str) -> String {
    match st.char_indices().nth(SQL_EXCERPT_CHARS) {
        None => st.to_string(),
        Some((cut, _)) => tf!("{} … [{} bytes más sin mostrar]", &st[..cut], st.len() - cut),
    }
}

/// Runs several statements on one connection, stopping at the first error.
pub fn run_statements(b: &Backend, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::run_statements(h, db, stmts),
        Backend::Ms(h) => return crate::mssql::run_statements(h, db, stmts),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    if let Some(d) = db {
        conn.query_drop(format!("USE {}", backtick_ident(d)))
            .map_err(|e| tf!("No se pudo usar `{}`: {}", d, e))?;
    }
    for st in stmts {
        conn.query_drop(st).map_err(|e| format!("{e}\n\nSQL: {}", sql_excerpt(st)))?;
    }
    Ok(())
}

/// Drops several tables of `db` in one `DROP TABLE`. PostgreSQL accepts
/// foreign keys between tables dropped together in any order; MySQL and
/// MariaDB drop them in the order written, so children go before the tables
/// they reference.
pub fn drop_tables(b: &Backend, db: &str, tables: &[String]) -> Result<(), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(_) => {
            let list: Vec<String> = tables.iter().map(|t| Dialect::Pg.table(db, t)).collect();
            return run_statements(b, Some(db), &[format!("DROP TABLE {}", list.join(", "))]);
        }
        // SQL Server refuses to drop a table still referenced by a foreign key,
        // even by one dropped in the same statement: those keys go first.
        Backend::Ms(_) => {
            let d = Dialect::Ms;
            let list: Vec<String> = tables.iter().map(|t| d.table(db, t)).collect();
            let ids: Vec<String> = tables
                .iter()
                .map(|t| format!("OBJECT_ID({})", d.lit(Some(&d.table("", t)))))
                .collect();
            let drop_fks = format!(
                "DECLARE @s nvarchar(max) = N''; \
                 SELECT @s += N'ALTER TABLE ' + QUOTENAME(OBJECT_SCHEMA_NAME(parent_object_id)) + N'.' + QUOTENAME(OBJECT_NAME(parent_object_id)) \
                 + N' DROP CONSTRAINT ' + QUOTENAME(name) + N'; ' FROM sys.foreign_keys WHERE referenced_object_id IN ({}); \
                 EXEC sp_executesql @s;",
                ids.join(", ")
            );
            return run_in_transaction(b, Some(db), &[drop_fks, format!("DROP TABLE {}", list.join(", "))]);
        }
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let edges: Vec<(String, String)> = conn
        .exec(
            "SELECT TABLE_NAME, REFERENCED_TABLE_NAME FROM information_schema.REFERENTIAL_CONSTRAINTS \
             WHERE CONSTRAINT_SCHEMA = ? AND UNIQUE_CONSTRAINT_SCHEMA = ?",
            (db, db),
        )
        .map_err(|e| tf!("No se pudieron leer las claves foráneas: {}", e))?;
    let list: Vec<String> = children_first(tables, &edges)
        .iter()
        .map(|t| Dialect::My.table(db, t))
        .collect();
    let st = format!("DROP TABLE {}", list.join(", "));
    conn.query_drop(&st).map_err(|e| format!("{e}\n\nSQL: {}", sql_excerpt(&st)))
}

/// `tables` ordered so that a table comes before every table it references
/// (`edges` are (child, parent) pairs). Cycles keep their original order.
fn children_first(tables: &[String], edges: &[(String, String)]) -> Vec<String> {
    let mut rest: Vec<String> = tables.to_vec();
    let mut out = Vec::with_capacity(rest.len());
    while !rest.is_empty() {
        // Tables no other remaining table references can go now.
        let (free, blocked): (Vec<String>, Vec<String>) = rest.iter().cloned().partition(|t| {
            !edges.iter().any(|(c, p)| p == t && c != t && rest.contains(c))
        });
        if free.is_empty() {
            out.extend(blocked);
            break;
        }
        out.extend(free);
        rest = blocked;
    }
    out
}

#[cfg(test)]
mod drop_order_tests {
    use super::children_first;

    #[test]
    fn children_before_parents() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let e = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let edges = e(&[("pedidos", "clientes"), ("lineas", "pedidos"), ("x", "x"), ("otra", "clientes")]);
        assert_eq!(
            children_first(&s(&["clientes", "pedidos", "lineas", "x"]), &edges),
            s(&["lineas", "x", "pedidos", "clientes"])
        );
        // A cycle cannot be ordered: left as given.
        let cyc = e(&[("a", "b"), ("b", "a")]);
        assert_eq!(children_first(&s(&["a", "b", "c"]), &cyc), s(&["c", "a", "b"]));
    }
}

/// Returns (charset, collation) of a database.
pub fn database_charset(b: &Backend, db: &str) -> Result<(String, String), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::database_charset(h, db),
        Backend::Ms(h) => return crate::mssql::database_charset(h, db),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let row: Option<(String, String)> = conn
        .exec_first(
            "SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?",
            (db,),
        )
        .map_err(|e| tf!("Error leyendo opciones de `{}`: {}", db, e))?;
    row.ok_or_else(|| tf!("No se encontró la base de datos `{}`", db))
}

/// One pending change on table data. Values: `None` = NULL.
pub enum RowOp {
    Insert(Vec<(String, Option<String>)>),
    Update {
        set: Vec<(String, Option<String>)>,
        key: Vec<(String, Option<String>)>,
    },
    Remove {
        key: Vec<(String, Option<String>)>,
    },
}

fn to_value(v: &Option<String>) -> Value {
    match v {
        None => Value::NULL,
        Some(s) => Value::Bytes(s.as_bytes().to_vec()),
    }
}

/// Applies inserts, updates and row removals inside one transaction.
pub fn apply_row_changes(
    b: &Backend,
    db: &str,
    table: &str,
    ops: Vec<RowOp>,
) -> Result<String, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::apply_row_changes(h, db, table, ops),
        Backend::Ms(h) => return crate::mssql::apply_row_changes(h, db, table, ops),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let fq = format!("{}.{}", backtick_ident(db), backtick_ident(table));
    // BIT columns take numbers: the text '1' is one byte of 8 bits and does
    // not fit in BIT(1) ("Data too long").
    let bit_cols: Vec<String> = conn
        .exec(
            "SELECT COLUMN_NAME FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND DATA_TYPE = 'bit'",
            (db, table),
        )
        .unwrap_or_default();
    let to_value = |c: &str, v: &Option<String>| -> Value {
        match v {
            Some(s) if bit_cols.iter().any(|b| b == c) => bit_value(s),
            _ => to_value(v),
        }
    };
    let mut tx = conn
        .start_transaction(mysql::TxOpts::default())
        .map_err(|e| tf!("No se pudo iniciar la transacción: {}", e))?;
    let (mut n_ins, mut n_upd, mut n_rem) = (0, 0, 0);
    let where_of = |key: &[(String, Option<String>)]| -> (String, Vec<Value>) {
        let parts: Vec<String> = key
            .iter()
            .map(|(c, _)| format!("{} <=> ?", backtick_ident(c)))
            .collect();
        (
            parts.join(" AND "),
            key.iter().map(|(c, v)| to_value(c, v)).collect(),
        )
    };
    for op in ops {
        match op {
            RowOp::Insert(vals) => {
                let sql = if vals.is_empty() {
                    format!("INSERT INTO {fq} () VALUES ()")
                } else {
                    let cols: Vec<String> = vals.iter().map(|(c, _)| backtick_ident(c)).collect();
                    let marks: Vec<&str> = vals.iter().map(|_| "?").collect();
                    format!(
                        "INSERT INTO {fq} ({}) VALUES ({})",
                        cols.join(", "),
                        marks.join(", ")
                    )
                };
                let params: Vec<Value> = vals.iter().map(|(c, v)| to_value(c, v)).collect();
                tx.exec_drop(&sql, params)
                    .map_err(|e| tf!("Error insertando registro: {}", e))?;
                n_ins += 1;
            }
            RowOp::Update { set, key } => {
                if set.is_empty() {
                    continue;
                }
                let sets: Vec<String> = set
                    .iter()
                    .map(|(c, _)| format!("{} = ?", backtick_ident(c)))
                    .collect();
                let (w, wparams) = where_of(&key);
                let sql = format!("UPDATE {fq} SET {} WHERE {w} LIMIT 1", sets.join(", "));
                let mut params: Vec<Value> = set.iter().map(|(c, v)| to_value(c, v)).collect();
                params.extend(wparams);
                tx.exec_drop(&sql, params)
                    .map_err(|e| tf!("Error actualizando registro: {}", e))?;
                n_upd += 1;
            }
            RowOp::Remove { key } => {
                let (w, wparams) = where_of(&key);
                let sql = format!("DELETE FROM {fq} WHERE {w} LIMIT 1");
                tx.exec_drop(&sql, wparams)
                    .map_err(|e| tf!("Error eliminando registro: {}", e))?;
                n_rem += 1;
            }
        }
    }
    tx.commit()
        .map_err(|e| tf!("Error confirmando cambios: {}", e))?;
    Ok(tf!("Cambios guardados en `{}`: {} insertado(s), {} actualizado(s), {} eliminado(s).", table, n_ins, n_upd, n_rem))
}

/// Splits a MySQL/MariaDB script into statements the way the `mysql` client
/// does: on the current delimiter (`;` by default) outside strings, quoted
/// identifiers and comments. `DELIMITER xx` lines are client commands: they
/// change the delimiter and are never sent to the server, so procedure,
/// function and trigger bodies with `;` inside reach it whole.
/// Comments inside a statement are kept (they are part of routine bodies and
/// `/*! ... */` comments are executable); comment-only chunks are dropped.
pub fn split_sql_statements(input: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    // `current` holds something other than whitespace and comments.
    let mut has_code = false;
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut delim: Vec<char> = vec![';'];
    let mut i = 0;
    // Quote char while inside '...', "..." or `...`.
    let mut quote: Option<char> = None;
    let mut at_line_start = true;

    fn flush(statements: &mut Vec<String>, current: &mut String, has_code: &mut bool) {
        if *has_code {
            let t = current.trim();
            if !t.is_empty() {
                statements.push(t.to_string());
            }
        }
        current.clear();
        *has_code = false;
    }

    while i < n {
        let c = chars[i];
        let next = chars.get(i + 1).copied();

        if let Some(q) = quote {
            current.push(c);
            if c == '\\' && q != '`' {
                if let Some(nc) = next {
                    current.push(nc);
                    i += 2;
                    continue;
                }
            } else if c == q {
                if next == Some(q) {
                    current.push(q);
                    i += 2;
                    continue;
                }
                quote = None;
            }
            at_line_start = c == '\n';
            i += 1;
            continue;
        }

        // DELIMITER command: only at the start of a line.
        if at_line_start && (c == 'd' || c == 'D') {
            let word: String = chars[i..n.min(i + 9)].iter().collect();
            let after = chars.get(i + 9).copied();
            if word.eq_ignore_ascii_case("DELIMITER") && matches!(after, Some(' ') | Some('\t')) {
                let mut j = i + 9;
                while j < n && chars[j] != '\n' {
                    j += 1;
                }
                let arg: String = chars[i + 9..j].iter().collect();
                if let Some(d) = arg.split_whitespace().next() {
                    flush(&mut statements, &mut current, &mut has_code);
                    delim = d.chars().collect();
                    i = j;
                    continue;
                }
            }
        }
        if c == '\n' {
            at_line_start = true;
        } else if !c.is_whitespace() {
            at_line_start = false;
        }

        // Comments: `-- ` (dash dash + whitespace), `#`, `/* */`.
        let dash_comment = c == '-' && next == Some('-') && chars.get(i + 2).map_or(true, |x| x.is_whitespace());
        if dash_comment || c == '#' {
            let start = i;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            if has_code {
                current.extend(&chars[start..i]);
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            let start = i;
            let executable = matches!(chars.get(i + 2), Some('!'))
                || (chars.get(i + 2) == Some(&'M') && chars.get(i + 3) == Some(&'!'));
            i += 2;
            while i < n && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i = (i + 2).min(n);
            if executable {
                has_code = true;
            }
            if has_code {
                current.extend(&chars[start..i]);
            }
            continue;
        }

        if chars[i..].starts_with(&delim) {
            flush(&mut statements, &mut current, &mut has_code);
            i += delim.len();
            continue;
        }

        if c == '\'' || c == '"' || c == '`' {
            quote = Some(c);
        }
        if !c.is_whitespace() {
            has_code = true;
        }
        current.push(c);
        i += 1;
    }
    flush(&mut statements, &mut current, &mut has_code);
    statements
}

#[cfg(test)]
mod split_tests {
    use super::split_sql_statements as split;

    #[test]
    fn basic_and_comments() {
        assert_eq!(split("SELECT 1; -- hola\nSELECT 'a;b';"), vec!["SELECT 1", "SELECT 'a;b'"]);
        assert_eq!(split("-- solo comentario\n/* nada */"), Vec::<String>::new());
        assert_eq!(split("SELECT '\\\\'; SELECT 2"), vec!["SELECT '\\\\'", "SELECT 2"]);
        assert_eq!(split("SELECT 'it''s';SELECT `a;b`"), vec!["SELECT 'it''s'", "SELECT `a;b`"]);
        assert_eq!(split("SELECT 5--1;"), vec!["SELECT 5--1"]);
        assert_eq!(
            split("/*!40101 SET NAMES utf8 */;\nSELECT 1"),
            vec!["/*!40101 SET NAMES utf8 */", "SELECT 1"]
        );
    }

    #[test]
    fn delimiter_blocks() {
        let sql = "DROP PROCEDURE IF EXISTS p;\nDELIMITER //\nCREATE PROCEDURE p()\nBEGIN\n  SELECT 1; -- uno\n  SELECT 2;\nEND //\nDELIMITER ;\nCALL p();\ndelimiter $$\nCREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = 1; END$$\nDELIMITER ;\n";
        let st = split(sql);
        assert_eq!(st.len(), 4, "{st:#?}");
        assert_eq!(st[0], "DROP PROCEDURE IF EXISTS p");
        assert!(st[1].starts_with("CREATE PROCEDURE p()") && st[1].ends_with("END"));
        assert!(st[1].contains("SELECT 1; -- uno\n  SELECT 2;"));
        assert_eq!(st[2], "CALL p()");
        assert!(st[3].starts_with("CREATE TRIGGER t") && st[3].ends_with("END"));
    }
}

/// Full CREATE statement of a view, function, procedure or event.
/// `kind` is one of VIEW, FUNCTION, PROCEDURE, EVENT.
pub fn fetch_object_ddl(b: &Backend, db: &str, kind: &str, name: &str) -> Result<String, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::fetch_object_ddl(h, db, kind, name),
        Backend::Ms(h) => return crate::mssql::fetch_object_ddl(h, db, kind, name),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let row: Option<Row> = conn
        .query_first(format!(
            "SHOW CREATE {kind} {}.{}",
            backtick_ident(db),
            backtick_ident(name)
        ))
        .map_err(|e| tf!("Error leyendo la definición de `{}`: {}", name, e))?;
    let row = row.ok_or_else(|| tf!("No se encontró `{}`", name))?;
    let idx = match kind {
        "VIEW" => 1,
        "EVENT" => 3,
        _ => 2,
    };
    let ddl = col_str(&row, idx);
    if ddl.trim().is_empty() {
        return Err(tf!("El servidor no devolvió la definición de `{}` (¿faltan privilegios?)", name));
    }
    if kind == "VIEW" {
        if let Some(rest) = ddl.strip_prefix("CREATE ") {
            return Ok(format!("CREATE OR REPLACE {rest}"));
        }
    }
    Ok(ddl)
}

fn read_ident(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix('`') {
        let mut out = String::new();
        let mut chars = rest.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if c == '`' {
                if let Some((_, '`')) = chars.peek() {
                    out.push('`');
                    chars.next();
                    continue;
                }
                return Some((out, &rest[i + 1..]));
            }
            out.push(c);
        }
        None
    } else {
        let end = s
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(s.len());
        if end == 0 {
            None
        } else {
            Some((s[..end].to_string(), &s[end..]))
        }
    }
}

/// Name declared in a CREATE VIEW / FUNCTION / PROCEDURE / EVENT statement.
pub fn parse_object_name(ddl: &str, kind: &str) -> Option<String> {
    let upper = ddl.to_ascii_uppercase();
    let key = format!("{kind} ");
    let mut search_from = 0;
    let pos = loop {
        let p = upper[search_from..].find(&key)? + search_from;
        let before_ok = p == 0 || !upper.as_bytes()[p - 1].is_ascii_alphanumeric();
        if before_ok {
            break p;
        }
        search_from = p + key.len();
    };
    let mut rest = &ddl[pos + key.len()..];
    let trimmed_upper = rest.trim_start().to_ascii_uppercase();
    if trimmed_upper.starts_with("IF NOT EXISTS") {
        rest = &rest.trim_start()["IF NOT EXISTS".len()..];
    }
    let (first, after) = read_ident(rest)?;
    if let Some(after_dot) = after.strip_prefix('.') {
        return read_ident(after_dot).map(|(n, _)| n);
    }
    Some(first)
}

/// Replaces (or creates) a stored object from its full CREATE statement.
/// Functions, procedures and events are dropped and re-created; if the new
/// definition fails, the previous one is restored.
pub fn replace_object(
    b: &Backend,
    db: &str,
    kind: &str,
    orig_name: Option<&str>,
    orig_ddl: &str,
    new_ddl: &str,
) -> Result<String, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::replace_object(h, db, kind, orig_name, orig_ddl, new_ddl),
        Backend::Ms(h) => return crate::mssql::replace_object(h, db, kind, orig_name, orig_ddl, new_ddl),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    conn.query_drop(format!("USE {}", backtick_ident(db)))
        .map_err(|e| tf!("No se pudo usar `{}`: {}", db, e))?;
    let new_name = parse_object_name(new_ddl, kind)
        .ok_or_else(|| tf!("No se encontró el nombre en la sentencia CREATE {}.", kind))?;

    if kind == "VIEW" {
        conn.query_drop(new_ddl).map_err(|e| format!("{e}"))?;
        if let Some(o) = orig_name {
            if o != new_name {
                conn.query_drop(format!("DROP VIEW IF EXISTS {}", backtick_ident(o)))
                    .map_err(|e| tf!("Vista creada, pero no se pudo quitar `{}`: {}", o, e))?;
            }
        }
        return Ok(new_name);
    }

    if let Some(o) = orig_name {
        conn.query_drop(format!("DROP {kind} IF EXISTS {}", backtick_ident(o)))
            .map_err(|e| tf!("No se pudo reemplazar `{}`: {}", o, e))?;
    }
    match conn.query_drop(new_ddl) {
        Ok(()) => Ok(new_name),
        Err(e) => {
            if orig_name.is_some() && !orig_ddl.trim().is_empty() {
                let restored = conn.query_drop(orig_ddl).is_ok();
                if restored {
                    return Err(tf!("{}\n(Se restauró la versión anterior.)", e));
                }
            }
            Err(format!("{e}"))
        }
    }
}

pub type Rows = Vec<Vec<Option<String>>>;

fn mysql_text(r: &Row, i: usize) -> Option<String> {
    cell_text(r.get::<Value, _>(i).unwrap_or(Value::NULL), r.columns_ref().get(i))
}

/// Runs one query and returns column names and text values (None = NULL).
pub fn query_rows(b: &Backend, db: Option<&str>, sql: &str) -> Result<(Vec<String>, Rows), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::query_rows(h, db, sql),
        Backend::Ms(h) => return crate::mssql::query_rows(h, db, sql),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    if let Some(d) = db.filter(|d| !d.is_empty()) {
        conn.query_drop(format!("USE {}", backtick_ident(d)))
            .map_err(|e| tf!("No se pudo usar `{}`: {}", d, e))?;
    }
    let res = conn.query_iter(sql).map_err(|e| e.to_string())?;
    let cols: Vec<String> = res
        .columns()
        .as_ref()
        .iter()
        .map(|c| c.name_str().to_string())
        .collect();
    let mut rows = Vec::new();
    for r in res {
        let r = r.map_err(|e| tf!("Error leyendo fila: {}", e))?;
        rows.push(
            (0..cols.len())
                .map(|i| mysql_text(&r, i))
                .collect(),
        );
    }
    Ok((cols, rows))
}

/// Runs statements inside one transaction (all or nothing).
pub fn run_in_transaction(b: &Backend, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::run_in_transaction(h, db, stmts),
        Backend::Ms(h) => return crate::mssql::run_in_transaction(h, db, stmts),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    if let Some(d) = db.filter(|d| !d.is_empty()) {
        conn.query_drop(format!("USE {}", backtick_ident(d)))
            .map_err(|e| tf!("No se pudo usar `{}`: {}", d, e))?;
    }
    let mut tx = conn
        .start_transaction(mysql::TxOpts::default())
        .map_err(|e| tf!("No se pudo iniciar la transacción: {}", e))?;
    for st in stmts {
        tx.query_drop(st).map_err(|e| format!("{e}\n\nSQL: {}", sql_excerpt(st)))?;
    }
    tx.commit().map_err(|e| tf!("Error confirmando cambios: {}", e))
}

/// Base tables of a database (PostgreSQL: "schema.table" outside public).
pub fn base_tables(b: &Backend, db: &str) -> Result<Vec<String>, String> {
    match b {
        Backend::Pg(h) => crate::pg::base_tables(h, db),
        Backend::Ms(h) => crate::mssql::base_tables(h, db),
        Backend::My(_) => {
            let (_, rows) = query_rows(
                b,
                None,
                &format!(
                    "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = {} \
                     AND TABLE_TYPE = 'BASE TABLE' ORDER BY TABLE_NAME",
                    quote_sql_string(db)
                ),
            )?;
            Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
        }
    }
}

/// Closes cached PostgreSQL clients of a database (before removing or renaming it).
pub fn forget_db(b: &Backend, db: &str) {
    match b {
        Backend::Pg(h) => h.forget(db),
        Backend::Ms(h) => h.forget(db),
        Backend::My(_) => {}
    }
}

/// Options of "Exportar objetos a SQL".
#[derive(Clone, Copy)]
pub struct ObjScriptOptions {
    /// `DROP <kind> IF EXISTS` before each routine, trigger and event
    /// (views are written as CREATE OR REPLACE).
    pub drop_first: bool,
    /// Remove the `DEFINER=user@host` clause, so the objects are owned by
    /// whoever runs the script.
    pub strip_definer: bool,
    /// Remove the "`db`." qualifier, so the script can run on another database.
    pub strip_schema: bool,
    /// Wrap bodies that may contain `;` in `DELIMITER $$ ... $$` (MySQL client style).
    pub delimiter: bool,
}

/// Order in the script: routines before the views that may call them, views
/// before triggers and events.
fn script_rank(kind: &str) -> u8 {
    match kind {
        "FUNCTION" => 0,
        "PROCEDURE" => 1,
        "VIEW" => 2,
        "TRIGGER" => 3,
        _ => 4,
    }
}

fn script_kind_label(kind: &str) -> &'static str {
    match kind {
        "VIEW" => tr("Vista"),
        "FUNCTION" => tr("Función"),
        "PROCEDURE" => tr("Procedimiento"),
        "TRIGGER" => tr("Trigger"),
        _ => tr("Evento"),
    }
}

/// Removes the first `DEFINER=<user>@<host>` of a CREATE statement.
pub fn strip_definer_clause(ddl: &str) -> String {
    let upper = ddl.to_ascii_uppercase();
    let Some(pos) = upper.find("DEFINER=") else {
        return ddl.to_string();
    };
    let rest = &ddl[pos + "DEFINER=".len()..];
    // One part of user@host: quoted with ` ' " or bare.
    fn part(s: &str) -> usize {
        let mut it = s.char_indices();
        match it.next() {
            Some((_, q @ ('`' | '\'' | '"'))) => {
                let mut prev_q = false;
                for (i, c) in it {
                    if c == q {
                        if prev_q {
                            prev_q = false;
                            continue;
                        }
                        prev_q = true;
                        continue;
                    }
                    if prev_q {
                        return i;
                    }
                }
                s.len()
            }
            _ => s.find(|c: char| c == '@' || c.is_whitespace()).unwrap_or(s.len()),
        }
    }
    let mut used = part(rest);
    if rest[used..].starts_with('@') {
        used += 1;
        used += part(&rest[used..]);
    }
    let tail = rest[used..].trim_start();
    format!("{}{}", &ddl[..pos], tail)
}

/// Views first in dependency order: a view that reads another selected view
/// goes after it. Cycles (impossible on a real server) keep the given order.
pub(crate) fn order_views(views: Vec<(String, String)>) -> Vec<(String, String)> {
    let names: Vec<String> = views.iter().map(|(n, _)| n.clone()).collect();
    let deps: Vec<Vec<usize>> = views
        .iter()
        .enumerate()
        .map(|(i, (_, ddl))| {
            names
                .iter()
                .enumerate()
                .filter(|(j, n)| *j != i && ddl.contains(&backtick_ident(n)))
                .map(|(j, _)| j)
                .collect()
        })
        .collect();
    let mut done = vec![false; views.len()];
    let mut order = Vec::with_capacity(views.len());
    loop {
        let mut progressed = false;
        for i in 0..views.len() {
            if !done[i] && deps[i].iter().all(|&d| done[d]) {
                done[i] = true;
                order.push(i);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    order.extend((0..views.len()).filter(|i| !done[*i]));
    let mut slots: Vec<Option<(String, String)>> = views.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// Builds one SQL script with the CREATE statements of the given objects
/// (kind, name). Returns the script and how many objects could not be read
/// (their error is written as a comment).
pub fn objects_sql_script(
    b: &Backend,
    db: &str,
    items: &[(&'static str, String)],
    o: ObjScriptOptions,
) -> Result<(String, usize), String> {
    let pg = matches!(b, Backend::Pg(_));
    let mut fetched: Vec<(&'static str, String, Result<String, String>)> = items
        .iter()
        .map(|(k, n)| (*k, n.clone(), fetch_object_ddl(b, db, k, n)))
        .collect();
    fetched.sort_by_key(|(k, _, _)| script_rank(k));

    // Views in dependency order (kept among themselves, rank 2).
    let view_pos: Vec<usize> = (0..fetched.len()).filter(|&i| fetched[i].0 == "VIEW").collect();
    if view_pos.len() > 1 {
        let ok_views: Vec<(String, String)> = view_pos
            .iter()
            .filter_map(|&i| fetched[i].2.as_ref().ok().map(|d| (fetched[i].1.clone(), d.clone())))
            .collect();
        if ok_views.len() == view_pos.len() {
            for (slot, (n, d)) in view_pos.iter().zip(order_views(ok_views)) {
                fetched[*slot] = ("VIEW", n, Ok(d));
            }
        }
    }

    let schema_prefix = backtick_ident(db) + ".";
    let mut out = String::new();
    out.push_str(&tf!("-- Objetos de la base de datos {}\n-- Generado por NaviCraft: {} objeto(s)\n\n", if pg { format!("\"{db}\"") } else { backtick_ident(db) }, fetched.len()));
    let mut failed = 0usize;
    for (kind, name, ddl) in fetched {
        out.push_str(&format!(
            "-- ----------------------------\n-- {}: {name}\n-- ----------------------------\n",
            script_kind_label(kind)
        ));
        let mut ddl = match ddl {
            Ok(d) => d,
            Err(e) => {
                failed += 1;
                out.push_str(&format!("-- ERROR: {}\n\n", e.replace('\n', " ")));
                continue;
            }
        };
        ddl = ddl.trim().trim_end_matches(';').trim_end().to_string();
        if pg {
            out.push_str(&ddl);
            out.push_str(";\n\n");
            continue;
        }
        if o.strip_definer {
            ddl = strip_definer_clause(&ddl);
        }
        if o.strip_schema {
            ddl = ddl.replace(&schema_prefix, "");
        }
        if kind == "VIEW" {
            out.push_str(&ddl);
            out.push_str(";\n\n");
            continue;
        }
        if o.drop_first {
            let target = if o.strip_schema {
                backtick_ident(&name)
            } else {
                format!("{schema_prefix}{}", backtick_ident(&name))
            };
            out.push_str(&format!("DROP {kind} IF EXISTS {target};\n"));
        }
        if o.delimiter {
            let d = ["$$", "//", ";;"]
                .into_iter()
                .find(|d| !ddl.contains(d))
                .unwrap_or("$$");
            out.push_str(&format!("DELIMITER {d}\n{ddl}{d}\nDELIMITER ;\n\n"));
        } else {
            out.push_str(&ddl);
            out.push_str(";\n\n");
        }
    }
    Ok((out, failed))
}

#[cfg(test)]
mod script_tests {
    use super::*;

    #[test]
    fn definer_is_removed() {
        assert_eq!(
            strip_definer_clause("CREATE DEFINER=`root`@`%` PROCEDURE `p`() BEGIN END"),
            "CREATE PROCEDURE `p`() BEGIN END"
        );
        assert_eq!(
            strip_definer_clause("CREATE ALGORITHM=UNDEFINED DEFINER=`a``b`@`localhost` SQL SECURITY DEFINER VIEW `v` AS select 1"),
            "CREATE ALGORITHM=UNDEFINED SQL SECURITY DEFINER VIEW `v` AS select 1"
        );
        assert_eq!(strip_definer_clause("CREATE DEFINER=root@localhost EVENT e"), "CREATE EVENT e");
        assert_eq!(strip_definer_clause("CREATE VIEW v AS select 1"), "CREATE VIEW v AS select 1");
    }

    #[test]
    fn views_follow_dependencies() {
        let v = |n: &str, d: &str| (n.to_string(), d.to_string());
        let out = order_views(vec![
            v("b", "VIEW `b` AS select * from `a`"),
            v("c", "VIEW `c` AS select * from `b` join `a`"),
            v("a", "VIEW `a` AS select 1"),
        ]);
        let names: Vec<&str> = out.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
    }

    #[test]
    fn script_splits_back() {
        // A generated routine block is read back whole by the splitter.
        let block = "DELIMITER $$\nCREATE FUNCTION `f`() RETURNS INT BEGIN DECLARE x INT; RETURN 1; END$$\nDELIMITER ;\n";
        let st = split_sql_statements(block);
        assert_eq!(st.len(), 1);
        assert!(st[0].ends_with("END"));
    }
}

/// Runs the statements of a table design in order. When one fails and has a
/// `restore` statement (the original of a trigger dropped just before), that
/// one is run to put things back, and the error says so.
pub fn run_design_plan(b: &Backend, db: &str, plan: &[(String, Option<String>)]) -> Result<(), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => {
            let stmts: Vec<String> = plan.iter().map(|(s, _)| s.clone()).collect();
            return crate::pg::run_statements(h, Some(db), &stmts);
        }
        Backend::Ms(h) => {
            let stmts: Vec<String> = plan.iter().map(|(s, _)| s.clone()).collect();
            return crate::mssql::run_statements(h, Some(db), &stmts);
        }
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    conn.query_drop(format!("USE {}", backtick_ident(db)))
        .map_err(|e| tf!("No se pudo usar `{}`: {}", db, e))?;
    for (k, (st, restore)) in plan.iter().enumerate() {
        if let Err(e) = conn.query_drop(st) {
            let mut msg = format!("{e}\n\nSQL: {}", sql_excerpt(st));
            if let Some(r) = restore {
                msg.push_str(match conn.query_drop(r) {
                    Ok(()) => tr("\n\n(Se restauró la definición anterior.)"),
                    Err(_) => tr("\n\n(No se pudo restaurar la definición anterior.)"),
                });
            }
            if k > 0 {
                msg.push_str(&tf!("\n\nSentencias ya aplicadas antes del error: {}.", k));
            }
            return Err(msg);
        }
    }
    Ok(())
}

/// Column names of a table, in order (for the foreign key menus).
pub fn table_column_names(b: &Backend, db: &str, table: &str) -> Result<Vec<String>, String> {
    if let Backend::Ms(h) = b {
        return crate::mssql::column_names(h, db, table);
    }
    let sql = format!(
        "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} ORDER BY ORDINAL_POSITION",
        quote_sql_string(db),
        quote_sql_string(table)
    );
    let (_, rows) = query_rows(b, None, &sql)?;
    Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
}

// ---------------------------------------------------------------------------
// SQL editor autocompletion
// ---------------------------------------------------------------------------

fn first_column(rows: Rows) -> Vec<String> {
    rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect()
}

/// Tables and views of a database, for the SQL editor's autocompletion
/// (PostgreSQL: "schema.table" outside public).
pub fn completion_tables(b: &Backend, db: &str) -> Result<Vec<String>, String> {
    match b {
        Backend::Pg(_) => {
            let (_, rows) = query_rows(
                b,
                Some(db),
                "SELECT CASE WHEN n.nspname = 'public' THEN c.relname ELSE n.nspname || '.' || c.relname END \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE c.relkind IN ('r','p','v','m','f') AND n.nspname NOT IN ('pg_catalog','information_schema') \
                 AND n.nspname NOT LIKE 'pg_toast%' ORDER BY n.nspname <> 'public', 1",
            )?;
            Ok(first_column(rows))
        }
        Backend::Ms(h) => crate::mssql::completion_tables(h, db),
        Backend::My(_) => {
            let (_, rows) = query_rows(
                b,
                None,
                &format!(
                    "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = {} ORDER BY TABLE_NAME",
                    quote_sql_string(db)
                ),
            )?;
            Ok(first_column(rows))
        }
    }
}

/// Columns of a table or view, in order, for the SQL editor's autocompletion.
pub fn completion_columns(b: &Backend, db: &str, table: &str) -> Result<Vec<String>, String> {
    match b {
        Backend::Pg(_) => {
            let (schema, name) = match table.split_once('.') {
                Some((s, t)) if !s.is_empty() && !t.is_empty() => (s, t),
                _ => ("public", table),
            };
            let sql = format!(
                "SELECT a.attname FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {} AND c.relname = {} AND a.attnum > 0 AND NOT a.attisdropped \
                 ORDER BY a.attnum",
                Dialect::Pg.lit(Some(schema)),
                Dialect::Pg.lit(Some(name))
            );
            let (_, rows) = query_rows(b, Some(db), &sql)?;
            Ok(first_column(rows))
        }
        Backend::My(_) | Backend::Ms(_) => table_column_names(b, db, table),
    }
}

/// Words the server accepts: its keyword list plus, on MySQL/MariaDB, the
/// statement and function names of the server help (when it is installed).
/// Every source is optional: what fails is skipped.
pub fn sql_keywords(b: &Backend) -> Vec<String> {
    let mut words = Vec::new();
    let sources: &[&str] = match b {
        Backend::Ms(_) => {
            words.extend(crate::mssql::KEYWORDS.iter().map(|w| w.to_string()));
            &["SELECT UPPER(name) FROM sys.all_objects WHERE is_ms_shipped = 1 AND type IN ('P','X','FN','IF','TF') AND name LIKE 'sp[_]%'"]
        }
        Backend::Pg(_) => &["SELECT upper(word) FROM pg_get_keywords()"],
        Backend::My(_) => &[
            "SELECT UPPER(WORD) FROM information_schema.KEYWORDS",
            "SELECT UPPER(FUNCTION) FROM information_schema.SQL_FUNCTIONS",
            "SELECT name FROM mysql.help_topic",
        ],
    };
    for sql in sources {
        if let Ok((_, rows)) = query_rows(b, None, sql) {
            words.extend(first_column(rows));
        }
    }
    words
}

/// Approximate size of a table from the server statistics: (rows, data
/// bytes). Cheap (no COUNT(*)); None when the statistics can't be read.
pub fn table_size_estimate(b: &Backend, db: &str, table: &str) -> Option<(u64, u64)> {
    let sql = match b {
        Backend::Ms(h) => return crate::mssql::table_size_estimate(h, db, table),
        Backend::My(_) => format!(
            "SELECT TABLE_ROWS, DATA_LENGTH FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {}",
            quote_sql_string(db),
            quote_sql_string(table)
        ),
        Backend::Pg(_) => {
            let fq = Dialect::Pg.table(db, table);
            format!(
                "SELECT GREATEST(c.reltuples, 0)::bigint, pg_relation_size(c.oid) FROM pg_class c WHERE c.oid = {}::regclass",
                Dialect::Pg.lit(Some(&fq))
            )
        }
    };
    let (_, rows) = query_rows(b, Some(db), &sql).ok()?;
    let r = rows.into_iter().next()?;
    let n = |i: usize| r.get(i).cloned().flatten().and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0) as u64;
    Some((n(0), n(1)))
}

/// Keep-alive: a trivial round trip on a pooled connection.
pub fn ping(b: &Backend) -> Result<(), String> {
    query_rows(b, None, "SELECT 1").map(|_| ())
}

// ---------------------------------------------------------------------------
// Sessions: one connection kept for a whole job
// ---------------------------------------------------------------------------

/// One connection held for a whole job, so session state (transactions,
/// LOCK TABLES, SET ...) lasts between statements. Pooled helpers like
/// `run_statements` may use a different connection on each call.
pub enum Session {
    My(mysql::PooledConn),
    Pg(postgres::Client),
    /// SQL Server: the hub's client of the database, kept for every call (so
    /// session state lasts as with the other engines).
    Ms(Arc<crate::mssql::MsHub>, Option<String>),
}

impl Session {
    pub fn open(b: &Backend, db: Option<&str>) -> Result<Session, String> {
        match b {
            Backend::My(pool) => {
                let mut conn = pool
                    .get_conn()
                    .map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
                if let Some(d) = db.filter(|d| !d.is_empty()) {
                    conn.query_drop(format!("USE {}", backtick_ident(d)))
                        .map_err(|e| tf!("No se pudo usar `{}`: {}", d, e))?;
                }
                Ok(Session::My(conn))
            }
            Backend::Pg(h) => Ok(Session::Pg(h.dedicated(db)?)),
            Backend::Ms(h) => Ok(Session::Ms(h.clone(), db.filter(|d| !d.is_empty()).map(str::to_string))),
        }
    }

    /// Runs one statement (or several, on PostgreSQL) without reading rows.
    pub fn exec(&mut self, sql: &str) -> Result<(), String> {
        match self {
            Session::My(c) => c.query_drop(sql).map_err(|e| format!("{e}\n\nSQL: {}", sql_excerpt(sql))),
            Session::Pg(c) => c
                .batch_execute(sql)
                .map_err(|e| format!("{}\n\nSQL: {}", crate::pg::err_text(&e), sql_excerpt(sql))),
            Session::Ms(h, db) => crate::mssql::run_statements(h, db.as_deref(), &[sql.to_string()]),
        }
    }

    /// Runs one query and returns column names and text values (None = NULL).
    pub fn query(&mut self, sql: &str) -> Result<(Vec<String>, Rows), String> {
        match self {
            Session::Pg(c) => crate::pg::query(c, sql),
            Session::Ms(h, db) => crate::mssql::query_rows(h, db.as_deref(), sql),
            Session::My(conn) => {
                let res = conn.query_iter(sql).map_err(|e| e.to_string())?;
                let cols: Vec<String> = res.columns().as_ref().iter().map(|c| c.name_str().to_string()).collect();
                let mut rows = Vec::new();
                for r in res {
                    let r = r.map_err(|e| tf!("Error leyendo fila: {}", e))?;
                    rows.push((0..cols.len()).map(|i| mysql_text(&r, i)).collect());
                }
                Ok((cols, rows))
            }
        }
    }
}

#[cfg(test)]
mod bit_tests {
    use super::{bit_bytes_to_u64, bit_value, dump_literal, portable_collations, quote_sql_string};
    use mysql::consts::ColumnType;
    use mysql::Value;

    #[test]
    fn collations_known_everywhere() {
        let ddl = "`a_uca1400_ai_ci` text COLLATE utf8mb4_uca1400_ai_ci COMMENT 'it\\'s utf8mb4_0900_ai_ci', b text COLLATE utf8mb4_0900_as_cs) COLLATE=utf8mb4_0900_ai_ci";
        assert_eq!(
            portable_collations(ddl),
            "`a_uca1400_ai_ci` text COLLATE utf8mb4_unicode_ci COMMENT 'it\\'s utf8mb4_0900_ai_ci', b text COLLATE utf8mb4_bin) COLLATE=utf8mb4_unicode_ci"
        );
    }

    #[test]
    fn dump_literals() {
        assert_eq!(quote_sql_string("Argen\0na 'x'\\\n\x1a"), r"'Argen\0na \'x\'\\\n\Z'");
        let lit = |s: &str, t| dump_literal(&Value::Bytes(s.as_bytes().to_vec()), t);
        assert_eq!(lit("12", ColumnType::MYSQL_TYPE_LONG), "12");
        assert_eq!(lit("-1.50", ColumnType::MYSQL_TYPE_NEWDECIMAL), "-1.50");
        assert_eq!(lit("12", ColumnType::MYSQL_TYPE_VAR_STRING), "'12'");
        assert_eq!(lit("2026-12-26", ColumnType::MYSQL_TYPE_DATE), "'2026-12-26'");
        assert_eq!(dump_literal(&Value::Bytes(vec![5]), ColumnType::MYSQL_TYPE_BIT), "b'101'");
        assert_eq!(dump_literal(&Value::NULL, ColumnType::MYSQL_TYPE_LONG), "NULL");
    }

    #[test]
    fn bit_aliases() {
        assert_eq!(bit_value("1"), Value::UInt(1));
        assert_eq!(bit_value("0"), Value::UInt(0));
        assert_eq!(bit_value("TRUE"), Value::UInt(1));
        assert_eq!(bit_value(" false "), Value::UInt(0));
        assert_eq!(bit_value("b'101'"), Value::UInt(5));
        assert_eq!(bit_value("0x0F"), Value::UInt(15));
        assert_eq!(bit_value("abc"), Value::Bytes(b"abc".to_vec()));
        assert_eq!(bit_bytes_to_u64(&[0x01]), 1);
        assert_eq!(bit_bytes_to_u64(&[0x01, 0x00]), 256);
    }
}
