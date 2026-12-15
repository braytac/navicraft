use crate::models::{
    ColumnMeta, ConnectionConfig, DatabaseObjects, EventSummary, IndexMeta, QueryResult,
    RoutineSummary, SslMode, TableDataPage, TableDesignData, TableSummary, UserSummary,
};
use crate::ssh::SshTunnel;
use mysql::prelude::*;
use mysql::{Conn, OptsBuilder, Pool, Row, SslOpts, Value};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Handle to a connected server (cheap to clone).
#[derive(Clone)]
pub enum Backend {
    My(Pool),
    Pg(Arc<crate::pg::PgHub>),
}

impl Backend {
    pub fn dialect(&self) -> Dialect {
        match self {
            Backend::My(_) => Dialect::My,
            Backend::Pg(_) => Dialect::Pg,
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
}

impl Dialect {
    pub fn q(self, ident: &str) -> String {
        match self {
            Dialect::My => backtick_ident(ident),
            Dialect::Pg => format!("\"{}\"", ident.replace('"', "\"\"")),
        }
    }
    pub fn lit(self, v: Option<&str>) -> String {
        match v {
            None => "NULL".to_string(),
            Some(s) => match self {
                Dialect::My => quote_sql_string(s),
                Dialect::Pg => format!("'{}'", s.replace('\'', "''")),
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
        }
    }
}

pub struct ActiveConnection {
    pub pool: Backend,
    pub tunnel: Option<SshTunnel>,
    pub server_version: String,
}

fn backtick_ident(ident: &str) -> String {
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

fn col_str(row: &Row, idx: usize) -> String {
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
    let mut builder = OptsBuilder::new()
        .ip_or_hostname(Some(target_host))
        .tcp_port(target_port)
        .user(Some(cfg.username.as_str()))
        .pass(if cfg.password.is_empty() {
            None
        } else {
            Some(cfg.password.as_str())
        })
        .tcp_connect_timeout(Some(Duration::from_secs(cfg.timeout_secs.max(3) as u64)))
        .prefer_socket(false);

    if use_ssl {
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
            .map_err(|e| format!("Error de conexión MySQL/MariaDB: {e}")),
        SslMode::Required => Conn::new(build_opts(cfg, db_host, db_port, true))
            .map_err(|e| format!("Error de conexión MySQL/MariaDB: {e}")),
        SslMode::Preferred => match Conn::new(build_opts(cfg, db_host, db_port, true)) {
            Ok(c) => Ok(c),
            Err(e) => {
                let msg = e.to_string();
                if is_ssl_unsupported_error(&msg) {
                    Conn::new(build_opts(cfg, db_host, db_port, false))
                        .map_err(|e2| format!("Error de conexión MySQL/MariaDB: {e2}"))
                } else {
                    Err(format!("Error de conexión MySQL/MariaDB: {msg}"))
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
            .map_err(|e| format!("Error conectando a MySQL/MariaDB: {e}")),
        SslMode::Required => Pool::new(build_opts(cfg, db_host, db_port, true))
            .map_err(|e| format!("Error conectando a MySQL/MariaDB: {e}")),
        SslMode::Preferred => match Pool::new(build_opts(cfg, db_host, db_port, true)) {
            Ok(p) => Ok(p),
            Err(e) => {
                let msg = e.to_string();
                if is_ssl_unsupported_error(&msg) {
                    Pool::new(build_opts(cfg, db_host, db_port, false))
                        .map_err(|e2| format!("Error conectando a MySQL/MariaDB: {e2}"))
                } else {
                    Err(format!("Error conectando a MySQL/MariaDB: {msg}"))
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

pub fn test_connection(cfg: &ConnectionConfig) -> Result<String, TestFailure> {
    let mut _tunnel: Option<SshTunnel> = None;
    let (db_host, db_port) = if cfg.ssh.enabled {
        let target_host = if cfg.host.trim().is_empty() {
            "127.0.0.1"
        } else {
            cfg.host.trim()
        };
        let t = SshTunnel::open(&cfg.ssh, target_host, cfg.port, cfg.timeout_secs)
            .map_err(|msg| TestFailure { at_ssh: true, msg })?;
        let lp = t.local_port;
        _tunnel = Some(t);
        ("127.0.0.1".to_string(), lp)
    } else {
        (cfg.host.trim().to_string(), cfg.port)
    };
    let db_err = |msg: String| TestFailure { at_ssh: false, msg };

    if cfg.is_postgres() {
        let (_hub, ver, _) = crate::pg::connect(cfg, &db_host, db_port).map_err(db_err)?;
        let via = if cfg.ssh.enabled { " vía túnel SSH" } else { "" };
        return Ok(format!("Conexión exitosa{via} · Servidor: {ver}"));
    }
    let mut conn = open_conn_respecting_ssl(cfg, &db_host, db_port).map_err(db_err)?;
    let version: Option<String> = conn
        .query_first("SELECT VERSION()")
        .map_err(|e| db_err(format!("Conectado, pero falló consulta de versión: {e}")))?;
    let ver = version.unwrap_or_else(|| "desconocida".to_string());
    if cfg.ssh.enabled {
        Ok(format!("Conexión exitosa vía túnel SSH · Servidor: {ver}"))
    } else {
        Ok(format!("Conexión exitosa · Servidor: {ver}"))
    }
}

pub fn connect_and_list_databases(
    cfg: &ConnectionConfig,
) -> Result<(ActiveConnection, Vec<String>), String> {
    let mut tunnel: Option<SshTunnel> = None;
    let (db_host, db_port) = if cfg.ssh.enabled {
        let target_host = if cfg.host.trim().is_empty() {
            "127.0.0.1"
        } else {
            cfg.host.trim()
        };
        let t = SshTunnel::open(&cfg.ssh, target_host, cfg.port, cfg.timeout_secs)?;
        let lp = t.local_port;
        tunnel = Some(t);
        ("127.0.0.1".to_string(), lp)
    } else {
        (cfg.host.trim().to_string(), cfg.port)
    };

    if cfg.is_postgres() {
        let (hub, version, databases) = crate::pg::connect(cfg, &db_host, db_port)?;
        return Ok((
            ActiveConnection {
                pool: Backend::Pg(Arc::new(hub)),
                tunnel,
                server_version: version,
            },
            databases,
        ));
    }
    let pool = open_pool_respecting_ssl(cfg, &db_host, db_port)?;
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("No se pudo obtener conexión del pool: {e}"))?;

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
        .map_err(|e| format!("Error listando bases de datos: {e}"))?;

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
        },
        databases,
    ))
}

pub fn fetch_database_objects(b: &Backend, db: &str) -> Result<DatabaseObjects, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::fetch_database_objects(h, db),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;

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
        .map_err(|e| format!("Error leyendo tablas de {db}: {e}"))?;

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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;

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
        .map_err(|e| format!("Error contando filas: {e}"))?
        .unwrap_or(0);

    let pk_names: Vec<String> = conn
        .exec(
            "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY ORDINAL_POSITION",
            (db, table),
        )
        .unwrap_or_default();

    let data_sql =
        format!("SELECT * FROM {fq_table}{where_sql}{order_sql} LIMIT {limit} OFFSET {offset}");
    let res = conn
        .query_iter(&data_sql)
        .map_err(|e| format!("Error leyendo filas: {e}"))?;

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
        let row = row_res.map_err(|e| format!("Error leyendo fila: {e}"))?;
        let mut cells = Vec::with_capacity(columns.len());
        for i in 0..columns.len() {
            let cell = match row.get::<Value, _>(i).unwrap_or(Value::NULL) {
                Value::NULL => None,
                other => Some(format_mysql_value(&other)),
            };
            cells.push(cell);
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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;

    let fq_table = format!("{}.{}", backtick_ident(db), backtick_ident(table));

    let col_rows: Vec<Row> = conn
        .query(format!("SHOW FULL COLUMNS FROM {fq_table}"))
        .map_err(|e| format!("Error leyendo columnas: {e}"))?;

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

    Ok(TableDesignData {
        columns,
        indexes,
        create_ddl,
    })
}

pub fn execute_sql(b: &Backend, db_opt: Option<&str>, sql: &str) -> QueryResult {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::execute_sql(h, db_opt, sql),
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
                message: format!("Error obteniendo conexión: {e}"),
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
                    message: format!("Error seleccionando base `{db}`: {e}"),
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
            message: "No hay sentencias SQL para ejecutar.".to_string(),
            is_error: true,
        };
    }

    let mut last_columns = Vec::new();
    let mut last_rows = Vec::new();
    let mut total_affected = 0u64;
    let mut executed_count = 0usize;

    for stmt in statements {
        match conn.query_iter(&stmt) {
            Ok(res) => {
                executed_count += 1;
                let cols: Vec<String> = res
                    .columns()
                    .as_ref()
                    .iter()
                    .map(|c| c.name_str().to_string())
                    .collect();

                if cols.is_empty() {
                    total_affected += res.affected_rows();
                    // drain iterator
                    for _ in res {}
                } else {
                    let mut rows = Vec::new();
                    for row_res in res {
                        match row_res {
                            Ok(row) => {
                                let mut cells = Vec::with_capacity(cols.len());
                                for i in 0..cols.len() {
                                    let cell = row
                                        .get::<Value, _>(i)
                                        .map(|v| format_mysql_value(&v))
                                        .unwrap_or_default();
                                    cells.push(cell);
                                }
                                rows.push(cells);
                            }
                            Err(e) => {
                                return QueryResult {
                                    columns: cols,
                                    rows,
                                    affected_rows: total_affected,
                                    elapsed_ms: start.elapsed().as_millis(),
                                    message: format!("Error leyendo resultados: {e}"),
                                    is_error: true,
                                };
                            }
                        }
                    }
                    last_columns = cols;
                    last_rows = rows;
                }
            }
            Err(e) => {
                return QueryResult {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    affected_rows: total_affected,
                    elapsed_ms: start.elapsed().as_millis(),
                    message: format!("Error SQL: {e}"),
                    is_error: true,
                };
            }
        }
    }

    let elapsed_ms = start.elapsed().as_millis();
    let msg = if !last_columns.is_empty() {
        format!(
            "OK · {} fila(s) · {} sentencia(s) · {} ms",
            last_rows.len(),
            executed_count,
            elapsed_ms
        )
    } else {
        format!(
            "OK · {} fila(s) afectada(s) · {} sentencia(s) · {} ms",
            total_affected, executed_count, elapsed_ms
        )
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

/// Quotes a text as an SQL string literal.
pub fn quote_sql_string(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("'{escaped}'")
}

/// Writes an SQL dump (structure, optionally data) of a whole database or of some tables.
pub fn dump_sql(
    b: &Backend,
    db: &str,
    only_tables: Option<&[String]>,
    with_data: bool,
    out_path: &Path,
) -> Result<String, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(_) => return dump_sql_generic(b, db, only_tables, with_data, out_path),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    let tables: Vec<String> = match only_tables {
        Some(list) => list.to_vec(),
        None => conn
            .exec(
                "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_TYPE = 'BASE TABLE' ORDER BY TABLE_NAME",
                (db,),
            )
            .map_err(|e| format!("Error listando tablas: {e}"))?,
    };

    let mut file = File::create(out_path)
        .map_err(|e| format!("No se pudo crear {}: {e}", out_path.display()))?;
    let werr = |e: std::io::Error| format!("Error escribiendo el volcado: {e}");
    writeln!(file, "-- Volcado SQL de `{db}` generado por navicraft").map_err(werr)?;
    writeln!(file, "SET FOREIGN_KEY_CHECKS=0;\n").map_err(werr)?;
    if only_tables.is_none() {
        writeln!(file, "CREATE DATABASE IF NOT EXISTS {};", backtick_ident(db)).map_err(werr)?;
        writeln!(file, "USE {};\n", backtick_ident(db)).map_err(werr)?;
    }

    let mut row_count = 0usize;
    for table in &tables {
        let fq_table = format!("{}.{}", backtick_ident(db), backtick_ident(table));
        let row: Option<Row> = conn
            .query_first(format!("SHOW CREATE TABLE {fq_table}"))
            .map_err(|e| format!("Error leyendo DDL de `{table}`: {e}"))?;
        if let Some(row) = row {
            let ddl = col_str(&row, 1);
            writeln!(file, "DROP TABLE IF EXISTS {};", backtick_ident(table)).map_err(werr)?;
            writeln!(file, "{ddl};\n").map_err(werr)?;
        }
        if with_data {
            let res = conn
                .query_iter(format!("SELECT * FROM {fq_table}"))
                .map_err(|e| format!("Error leyendo `{table}`: {e}"))?;
            let cols: Vec<String> = res
                .columns()
                .as_ref()
                .iter()
                .map(|c| backtick_ident(&c.name_str()))
                .collect();
            let prefix = format!(
                "INSERT INTO {} ({}) VALUES ",
                backtick_ident(table),
                cols.join(", ")
            );
            for row_res in res {
                let row = row_res.map_err(|e| format!("Error leyendo fila: {e}"))?;
                let vals: Vec<String> = (0..cols.len())
                    .map(|i| sql_literal(&row.get::<Value, _>(i).unwrap_or(Value::NULL)))
                    .collect();
                writeln!(file, "{prefix}({});", vals.join(", ")).map_err(werr)?;
                row_count += 1;
            }
            writeln!(file).map_err(werr)?;
        }
    }
    writeln!(file, "SET FOREIGN_KEY_CHECKS=1;").map_err(werr)?;

    Ok(if with_data {
        format!(
            "Volcado de {} tabla(s) y {row_count} fila(s) guardado en {}",
            tables.len(),
            out_path.display()
        )
    } else {
        format!(
            "Volcado de estructura de {} tabla(s) guardado en {}",
            tables.len(),
            out_path.display()
        )
    })
}

pub fn list_databases(b: &Backend, filter_csv: &str) -> Result<Vec<String>, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::list_databases(h, filter_csv),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    let all: Vec<String> = conn
        .query("SHOW DATABASES")
        .map_err(|e| format!("Error listando bases de datos: {e}"))?;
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
        Some((cut, _)) => format!(
            "{} … [{} bytes más sin mostrar]",
            &st[..cut],
            st.len() - cut
        ),
    }
}

/// Runs several statements on one connection, stopping at the first error.
pub fn run_statements(b: &Backend, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::run_statements(h, db, stmts),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    if let Some(d) = db {
        conn.query_drop(format!("USE {}", backtick_ident(d)))
            .map_err(|e| format!("No se pudo usar `{d}`: {e}"))?;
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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    let edges: Vec<(String, String)> = conn
        .exec(
            "SELECT TABLE_NAME, REFERENCED_TABLE_NAME FROM information_schema.REFERENTIAL_CONSTRAINTS \
             WHERE CONSTRAINT_SCHEMA = ? AND UNIQUE_CONSTRAINT_SCHEMA = ?",
            (db, db),
        )
        .map_err(|e| format!("No se pudieron leer las claves foráneas: {e}"))?;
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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    let row: Option<(String, String)> = conn
        .exec_first(
            "SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?",
            (db,),
        )
        .map_err(|e| format!("Error leyendo opciones de `{db}`: {e}"))?;
    row.ok_or_else(|| format!("No se encontró la base de datos `{db}`"))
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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    let fq = format!("{}.{}", backtick_ident(db), backtick_ident(table));
    let mut tx = conn
        .start_transaction(mysql::TxOpts::default())
        .map_err(|e| format!("No se pudo iniciar la transacción: {e}"))?;
    let (mut n_ins, mut n_upd, mut n_rem) = (0, 0, 0);
    let where_of = |key: &[(String, Option<String>)]| -> (String, Vec<Value>) {
        let parts: Vec<String> = key
            .iter()
            .map(|(c, _)| format!("{} <=> ?", backtick_ident(c)))
            .collect();
        (
            parts.join(" AND "),
            key.iter().map(|(_, v)| to_value(v)).collect(),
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
                let params: Vec<Value> = vals.iter().map(|(_, v)| to_value(v)).collect();
                tx.exec_drop(&sql, params)
                    .map_err(|e| format!("Error insertando registro: {e}"))?;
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
                let mut params: Vec<Value> = set.iter().map(|(_, v)| to_value(v)).collect();
                params.extend(wparams);
                tx.exec_drop(&sql, params)
                    .map_err(|e| format!("Error actualizando registro: {e}"))?;
                n_upd += 1;
            }
            RowOp::Remove { key } => {
                let (w, wparams) = where_of(&key);
                let sql = format!("DELETE FROM {fq} WHERE {w} LIMIT 1");
                tx.exec_drop(&sql, wparams)
                    .map_err(|e| format!("Error eliminando registro: {e}"))?;
                n_rem += 1;
            }
        }
    }
    tx.commit()
        .map_err(|e| format!("Error confirmando cambios: {e}"))?;
    Ok(format!(
        "Cambios guardados en `{table}`: {n_ins} insertado(s), {n_upd} actualizado(s), {n_rem} eliminado(s)."
    ))
}

pub fn split_sql_statements(input: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;

    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();

        if in_line_comment {
            if c == '\n' {
                in_line_comment = false;
                current.push(c);
            }
            i += 1;
            continue;
        }

        if in_block_comment {
            if c == '*' && next == Some('/') {
                in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if !in_single && !in_double && !in_backtick {
            if c == '-' && next == Some('-') {
                in_line_comment = true;
                i += 2;
                continue;
            }
            if c == '#' {
                in_line_comment = true;
                i += 1;
                continue;
            }
            if c == '/' && next == Some('*') {
                in_block_comment = true;
                i += 2;
                continue;
            }
        }

        if c == '\'' && !in_double && !in_backtick {
            if in_single && next == Some('\'') {
                current.push(c);
                current.push('\'');
                i += 2;
                continue;
            }
            let prev_backslash = i > 0 && chars[i - 1] == '\\';
            if !prev_backslash {
                in_single = !in_single;
            }
        } else if c == '"' && !in_single && !in_backtick {
            let prev_backslash = i > 0 && chars[i - 1] == '\\';
            if !prev_backslash {
                in_double = !in_double;
            }
        } else if c == '`' && !in_single && !in_double {
            in_backtick = !in_backtick;
        } else if c == ';' && !in_single && !in_double && !in_backtick {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                statements.push(trimmed.to_string());
            }
            current.clear();
            i += 1;
            continue;
        }

        current.push(c);
        i += 1;
    }

    let trimmed = current.trim();
    if !trimmed.is_empty() {
        statements.push(trimmed.to_string());
    }
    statements
}

/// Full CREATE statement of a view, function, procedure or event.
/// `kind` is one of VIEW, FUNCTION, PROCEDURE, EVENT.
pub fn fetch_object_ddl(b: &Backend, db: &str, kind: &str, name: &str) -> Result<String, String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::fetch_object_ddl(h, db, kind, name),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    let row: Option<Row> = conn
        .query_first(format!(
            "SHOW CREATE {kind} {}.{}",
            backtick_ident(db),
            backtick_ident(name)
        ))
        .map_err(|e| format!("Error leyendo la definición de `{name}`: {e}"))?;
    let row = row.ok_or_else(|| format!("No se encontró `{name}`"))?;
    let idx = match kind {
        "VIEW" => 1,
        "EVENT" => 3,
        _ => 2,
    };
    let ddl = col_str(&row, idx);
    if ddl.trim().is_empty() {
        return Err(format!(
            "El servidor no devolvió la definición de `{name}` (¿faltan privilegios?)"
        ));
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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    conn.query_drop(format!("USE {}", backtick_ident(db)))
        .map_err(|e| format!("No se pudo usar `{db}`: {e}"))?;
    let new_name = parse_object_name(new_ddl, kind)
        .ok_or_else(|| format!("No se encontró el nombre en la sentencia CREATE {kind}."))?;

    if kind == "VIEW" {
        conn.query_drop(new_ddl).map_err(|e| format!("{e}"))?;
        if let Some(o) = orig_name {
            if o != new_name {
                conn.query_drop(format!("DROP VIEW IF EXISTS {}", backtick_ident(o)))
                    .map_err(|e| format!("Vista creada, pero no se pudo quitar `{o}`: {e}"))?;
            }
        }
        return Ok(new_name);
    }

    if let Some(o) = orig_name {
        conn.query_drop(format!("DROP {kind} IF EXISTS {}", backtick_ident(o)))
            .map_err(|e| format!("No se pudo reemplazar `{o}`: {e}"))?;
    }
    match conn.query_drop(new_ddl) {
        Ok(()) => Ok(new_name),
        Err(e) => {
            if orig_name.is_some() && !orig_ddl.trim().is_empty() {
                let restored = conn.query_drop(orig_ddl).is_ok();
                if restored {
                    return Err(format!("{e}\n(Se restauró la versión anterior.)"));
                }
            }
            Err(format!("{e}"))
        }
    }
}

pub type Rows = Vec<Vec<Option<String>>>;

fn mysql_text(v: Value) -> Option<String> {
    match v {
        Value::NULL => None,
        other => Some(format_mysql_value(&other)),
    }
}

/// Runs one query and returns column names and text values (None = NULL).
pub fn query_rows(b: &Backend, db: Option<&str>, sql: &str) -> Result<(Vec<String>, Rows), String> {
    let pool = match b {
        Backend::My(p) => p,
        Backend::Pg(h) => return crate::pg::query_rows(h, db, sql),
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    if let Some(d) = db.filter(|d| !d.is_empty()) {
        conn.query_drop(format!("USE {}", backtick_ident(d)))
            .map_err(|e| format!("No se pudo usar `{d}`: {e}"))?;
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
        let r = r.map_err(|e| format!("Error leyendo fila: {e}"))?;
        rows.push(
            (0..cols.len())
                .map(|i| mysql_text(r.get::<Value, _>(i).unwrap_or(Value::NULL)))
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
    };
    let mut conn = pool
        .get_conn()
        .map_err(|e| format!("Error obteniendo conexión: {e}"))?;
    if let Some(d) = db.filter(|d| !d.is_empty()) {
        conn.query_drop(format!("USE {}", backtick_ident(d)))
            .map_err(|e| format!("No se pudo usar `{d}`: {e}"))?;
    }
    let mut tx = conn
        .start_transaction(mysql::TxOpts::default())
        .map_err(|e| format!("No se pudo iniciar la transacción: {e}"))?;
    for st in stmts {
        tx.query_drop(st).map_err(|e| format!("{e}\n\nSQL: {}", sql_excerpt(st)))?;
    }
    tx.commit().map_err(|e| format!("Error confirmando cambios: {e}"))
}

/// Base tables of a database (PostgreSQL: "schema.table" outside public).
pub fn base_tables(b: &Backend, db: &str) -> Result<Vec<String>, String> {
    match b {
        Backend::Pg(h) => crate::pg::base_tables(h, db),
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
    if let Backend::Pg(h) = b {
        h.forget(db);
    }
}

/// SQL dump built from the table designs (used for PostgreSQL).
fn dump_sql_generic(
    b: &Backend,
    db: &str,
    only_tables: Option<&[String]>,
    with_data: bool,
    out_path: &Path,
) -> Result<String, String> {
    let d = b.dialect();
    let tables = match only_tables {
        Some(t) => t.to_vec(),
        None => base_tables(b, db)?,
    };
    let mut file = File::create(out_path)
        .map_err(|e| format!("No se pudo crear {}: {e}", out_path.display()))?;
    let werr = |e: std::io::Error| format!("Error escribiendo el volcado: {e}");
    writeln!(file, "-- Volcado SQL de \"{db}\" generado por navicraft\n").map_err(werr)?;
    let mut row_count = 0usize;
    for t in &tables {
        let fq = d.table(db, t);
        let design = fetch_table_design(b, db, t)?;
        writeln!(file, "{} {fq};", ["DROP", "TABLE IF EXISTS"].join(" ")).map_err(werr)?;
        writeln!(file, "{}\n", design.create_ddl).map_err(werr)?;
        if with_data {
            let mut offset = 0u64;
            loop {
                let (cols, rows) = query_rows(
                    b,
                    Some(db),
                    &format!("SELECT * FROM {fq} LIMIT 5000 OFFSET {offset}"),
                )?;
                let list: Vec<String> = cols.iter().map(|c| d.q(c)).collect();
                for r in &rows {
                    let vals: Vec<String> = r.iter().map(|v| d.lit(v.as_deref())).collect();
                    writeln!(file, "INSERT INTO {fq} ({}) VALUES ({});", list.join(", "), vals.join(", "))
                        .map_err(werr)?;
                }
                row_count += rows.len();
                if rows.len() < 5000 {
                    break;
                }
                offset += 5000;
            }
            writeln!(file).map_err(werr)?;
        }
    }
    Ok(format!(
        "Volcado de {} tabla(s) y {row_count} fila(s) guardado en {}",
        tables.len(),
        out_path.display()
    ))
}
