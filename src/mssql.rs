//! Microsoft SQL Server support, over TDS with `tiberius` (pure Rust).
//!
//! Like PostgreSQL, a server holds databases and each database holds
//! schemas; tables outside `dbo` are named "schema.table". One client is kept
//! per database (the connection's default database is set at login, as SSMS
//! does), on a small tokio runtime owned by the hub, and every call blocks on
//! it, so the rest of the app stays synchronous.
//!
//! Scripts are split on `GO` lines (a client-side separator, as in SSMS and
//! sqlcmd). Statements that return rows go through the plain query path to
//! read their result sets; the others through `execute`, which reports the
//! rows affected.

use crate::db::{Dialect, RowOp};
use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::models::{
    CheckMeta, ColumnMeta, ConnectionConfig, DatabaseObjects, ForeignKeyMeta, IndexMeta, QueryResult,
    RoutineSummary, SslMode, TableDataPage, TableDesignData, TableSummary, TriggerMeta, TriggerSummary,
};
use futures_util::TryStreamExt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiberius::{AuthMethod, ColumnData, ColumnType, EncryptionLevel, FromSql, QueryItem};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

const D: Dialect = Dialect::Ms;

pub type Rows = Vec<Vec<Option<String>>>;
type Client = tiberius::Client<Compat<TcpStream>>;

/// One result set: column names, column types and rows as text.
struct ResultSet {
    cols: Vec<String>,
    binary: Vec<bool>,
    rows: Rows,
}

pub struct MsHub {
    rt: tokio::runtime::Runtime,
    base: tiberius::Config,
    /// Resolve the instance name with SQL Server Browser (UDP 1434).
    named: bool,
    timeout: Duration,
    default_db: String,
    clients: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Client>>>>,
}

fn err_text(e: &tiberius::error::Error) -> String {
    match e {
        tiberius::error::Error::Server(t) => format!("{} (código {}, nivel {})", t.message(), t.code(), t.class()),
        other => other.to_string(),
    }
}

async fn open_client(base: &tiberius::Config, named: bool) -> Result<Client, String> {
    let tcp = if named {
        use tiberius::SqlBrowser;
        TcpStream::connect_named(base).await.map_err(|e| err_text(&e))?
    } else {
        TcpStream::connect(base.get_addr()).await.map_err(|e| e.to_string())?
    };
    let _ = tcp.set_nodelay(true);
    match Client::connect(base.clone(), tcp.compat_write()).await {
        Ok(c) => Ok(c),
        // Azure SQL and availability groups redirect the login elsewhere.
        Err(tiberius::error::Error::Routing { host, port }) => {
            let mut cfg = base.clone();
            cfg.host(&host);
            cfg.port(port);
            let tcp = TcpStream::connect(cfg.get_addr()).await.map_err(|e| e.to_string())?;
            let _ = tcp.set_nodelay(true);
            Client::connect(cfg, tcp.compat_write()).await.map_err(|e| err_text(&e))
        }
        Err(e) => Err(err_text(&e)),
    }
}

impl MsHub {
    fn open(&self, db: &str) -> Result<Client, String> {
        let mut cfg = self.base.clone();
        cfg.database(db);
        let named = self.named;
        let timeout = self.timeout;
        self.rt.block_on(async move {
            match tokio::time::timeout(timeout, open_client(&cfg, named)).await {
                Ok(r) => r.map_err(|e| tf!("Error de conexión SQL Server ({}): {}", db, e)),
                Err(_) => Err(tf!("Error de conexión SQL Server ({}): {}", db, tr("Tiempo de espera agotado."))),
            }
        })
    }

    fn client(&self, db: Option<&str>) -> Result<Arc<tokio::sync::Mutex<Client>>, String> {
        let db = db.filter(|d| !d.trim().is_empty()).unwrap_or(&self.default_db).to_string();
        let mut map = self.clients.lock().map_err(|_| tr("Conexión bloqueada").to_string())?;
        if let Some(c) = map.get(&db) {
            return Ok(c.clone());
        }
        let c = Arc::new(tokio::sync::Mutex::new(self.open(&db)?));
        map.insert(db, c.clone());
        Ok(c)
    }

    /// Runs `f` on the client of `db`; a broken connection is opened again once.
    fn with<T>(
        &self,
        db: Option<&str>,
        f: impl for<'c> Fn(&'c mut Client) -> futures_util::future::BoxFuture<'c, Result<T, tiberius::error::Error>>,
    ) -> Result<T, String> {
        for attempt in 0..2 {
            let c = self.client(db)?;
            let res = self.rt.block_on(async {
                let mut g = c.lock().await;
                f(&mut g).await
            });
            match res {
                Ok(v) => return Ok(v),
                Err(e) => {
                    let broken = matches!(e, tiberius::error::Error::Io { .. });
                    if broken && attempt == 0 {
                        self.forget(db.unwrap_or(&self.default_db));
                        continue;
                    }
                    return Err(err_text(&e));
                }
            }
        }
        unreachable!()
    }

    /// Closes the client of a database (before dropping or renaming it).
    pub fn forget(&self, db: &str) {
        if let Ok(mut map) = self.clients.lock() {
            map.remove(db);
        }
    }
}

/// Text of one value (None = NULL), the way SSMS shows it.
fn cell_text(v: ColumnData<'static>) -> Option<String> {
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
    let dt = |v: &ColumnData<'static>| NaiveDateTime::from_sql(v).ok().flatten();
    match &v {
        ColumnData::U8(x) => x.map(|n| n.to_string()),
        ColumnData::I16(x) => x.map(|n| n.to_string()),
        ColumnData::I32(x) => x.map(|n| n.to_string()),
        ColumnData::I64(x) => x.map(|n| n.to_string()),
        ColumnData::F32(x) => x.map(|n| n.to_string()),
        ColumnData::F64(x) => x.map(|n| n.to_string()),
        ColumnData::Bit(x) => x.map(|b| if b { "1".into() } else { "0".into() }),
        ColumnData::String(x) => x.as_ref().map(|s| s.to_string()),
        ColumnData::Guid(x) => x.map(|g| g.to_string().to_uppercase()),
        ColumnData::Binary(x) => x.as_ref().map(|b| {
            let mut s = String::with_capacity(2 + b.len().min(64) * 2);
            s.push_str("0x");
            for byte in b.iter().take(64) {
                s.push_str(&format!("{byte:02X}"));
            }
            if b.len() > 64 {
                s.push_str("...");
            }
            s
        }),
        ColumnData::Numeric(x) => x.map(|n| n.to_string()),
        ColumnData::Xml(x) => x.as_ref().map(|x| x.as_ref().to_string()),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) => dt(&v).map(|d| d.format("%Y-%m-%d %H:%M:%S%.3f").to_string()),
        ColumnData::DateTime2(_) => dt(&v).map(|d| d.format("%Y-%m-%d %H:%M:%S%.f").to_string()),
        ColumnData::Date(_) => NaiveDate::from_sql(&v).ok().flatten().map(|d| d.format("%Y-%m-%d").to_string()),
        ColumnData::Time(_) => NaiveTime::from_sql(&v).ok().flatten().map(|t| t.format("%H:%M:%S%.f").to_string()),
        ColumnData::DateTimeOffset(_) => chrono::DateTime::<chrono::FixedOffset>::from_sql(&v)
            .ok()
            .flatten()
            .map(|d| d.format("%Y-%m-%d %H:%M:%S%.f %:z").to_string()),
    }
}

fn is_binary(t: ColumnType) -> bool {
    matches!(t, ColumnType::BigBinary | ColumnType::BigVarBin | ColumnType::Image | ColumnType::Udt)
}

/// Every result set of one batch (none for statements that return no rows).
async fn read_sets(c: &mut Client, sql: &str) -> Result<Vec<ResultSet>, tiberius::error::Error> {
    let mut stream = c.simple_query(sql).await?;
    let mut sets: Vec<ResultSet> = Vec::new();
    while let Some(item) = stream.try_next().await? {
        match item {
            QueryItem::Metadata(meta) => sets.push(ResultSet {
                cols: meta.columns().iter().map(|c| c.name().to_string()).collect(),
                binary: meta.columns().iter().map(|c| is_binary(c.column_type())).collect(),
                rows: Vec::new(),
            }),
            QueryItem::Row(row) => {
                if sets.is_empty() {
                    sets.push(ResultSet {
                        cols: row.columns().iter().map(|c| c.name().to_string()).collect(),
                        binary: row.columns().iter().map(|c| is_binary(c.column_type())).collect(),
                        rows: Vec::new(),
                    });
                }
                let vals: Vec<Option<String>> = row.into_iter().map(cell_text).collect();
                if let Some(s) = sets.last_mut() {
                    s.rows.push(vals);
                }
            }
        }
    }
    Ok(sets)
}

fn cell(rows: &Rows, r: usize, c: usize) -> String {
    rows.get(r).and_then(|x| x.get(c)).cloned().flatten().unwrap_or_default()
}

/// ("schema", "name") of "schema.name" ("dbo" when no schema is given).
pub fn split_name(name: &str) -> (String, String) {
    match name.split_once('.') {
        Some((s, t)) if !s.is_empty() && !t.is_empty() => (s.to_string(), t.to_string()),
        _ => ("dbo".to_string(), name.to_string()),
    }
}

fn display_name(schema: &str, name: &str) -> String {
    if schema.eq_ignore_ascii_case("dbo") {
        name.to_string()
    } else {
        format!("{schema}.{name}")
    }
}

/// `OBJECT_ID(N'[schema].[name]')` of an object of the current database.
fn object_id(name: &str) -> String {
    let (s, n) = split_name(name);
    format!("OBJECT_ID({})", D.lit(Some(&format!("{}.{}", D.q(&s), D.q(&n)))))
}

/// Splits a script on `GO` lines (optionally `GO n` to repeat a batch).
pub fn split_batches(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in script.lines() {
        let t = line.trim();
        let mut words = t.split_whitespace();
        let is_go = words.next().is_some_and(|w| w.eq_ignore_ascii_case("GO"))
            && words.clone().count() <= 1
            && words.next().map_or(true, |n| n.parse::<u32>().is_ok());
        if is_go {
            let reps: usize = t.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or(1);
            if !cur.trim().is_empty() {
                for _ in 0..reps.clamp(1, 1000) {
                    out.push(cur.trim().to_string());
                }
            }
            cur.clear();
        } else {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// First keyword of a batch, after comments.
fn first_keyword(sql: &str) -> String {
    let mut s = sql.trim_start();
    loop {
        if let Some(r) = s.strip_prefix("--") {
            s = r.split_once('\n').map_or("", |(_, rest)| rest).trim_start();
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map_or("", |(_, rest)| rest).trim_start();
        } else {
            break;
        }
    }
    s.trim_start_matches(['(', ';'])
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("")
        .to_ascii_uppercase()
}

/// Whether a batch is read for its rows (SELECT, EXEC...) rather than for
/// the count of rows it changes (INSERT, UPDATE, CREATE...).
fn returns_rows(sql: &str) -> bool {
    let upper = sql.to_ascii_uppercase();
    let has_word = |w: &str| {
        upper.match_indices(w).any(|(i, _)| {
            let before = upper[..i].chars().next_back().map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
            let after = upper[i + w.len()..].chars().next().map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
            before && after
        })
    };
    match first_keyword(sql).as_str() {
        // A later statement of the batch may read rows (`DELETE ...; SELECT ...`).
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" => {
            has_word("OUTPUT")
                || sql.split(';').skip(1).any(|st| matches!(first_keyword(st).as_str(), "SELECT" | "EXEC" | "EXECUTE" | "WITH"))
        }
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "GRANT" | "REVOKE" | "DENY" | "USE" | "BACKUP" | "RESTORE" => false,
        // Control flow and session statements: rows when a SELECT / EXEC follows.
        "SET" | "BEGIN" | "COMMIT" | "ROLLBACK" | "SAVE" | "DECLARE" | "IF" | "WHILE" | "PRINT" => {
            has_word("SELECT") || has_word("EXEC") || has_word("EXECUTE")
        }
        _ => true,
    }
}

pub fn connect(cfg: &ConnectionConfig, host: &str, port: u16, tunnelled: bool) -> Result<(MsHub, String, Vec<String>), String> {
    let mut base = tiberius::Config::new();
    // "HOST\INSTANCE": a named instance, found through SQL Server Browser
    // (not through a tunnel: Browser answers on UDP).
    let (h, instance) = match host.split_once('\\') {
        Some((h, i)) if !i.is_empty() => (h, Some(i)),
        _ => (host, None),
    };
    base.host(if h.is_empty() { "localhost" } else { h });
    base.port(port);
    let named = instance.is_some() && !tunnelled && !cfg.port_is_explicit_for_instance();
    if let Some(i) = instance {
        base.instance_name(i);
    }
    base.application_name("navicraft");
    if cfg.username.trim().is_empty() {
        #[cfg(windows)]
        base.authentication(AuthMethod::Integrated);
        #[cfg(not(windows))]
        return Err(tr("Indica usuario y contraseña de SQL Server (la autenticación de Windows solo está disponible en Windows).").into());
    } else {
        base.authentication(AuthMethod::sql_server(cfg.username.trim(), &cfg.password));
    }
    match cfg.ssl_mode {
        SslMode::Disabled => base.encryption(EncryptionLevel::NotSupported),
        // Like SSMS's default: encrypted, server certificate not checked.
        SslMode::Preferred => {
            base.encryption(EncryptionLevel::On);
            base.trust_cert();
        }
        SslMode::Required => {
            base.encryption(EncryptionLevel::Required);
            if !cfg.ssl_ca_path.trim().is_empty() {
                base.trust_cert_ca(cfg.ssl_ca_path.trim());
            }
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("navicraft-mssql")
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let timeout = cfg.connect_timeout().unwrap_or(Duration::from_secs(60));
    let wanted = cfg.initial_db.trim();
    let default_db = if wanted.is_empty() { "master".to_string() } else { wanted.to_string() };
    let hub = MsHub {
        rt,
        base,
        named,
        timeout,
        default_db: default_db.clone(),
        clients: Mutex::new(HashMap::new()),
    };
    let (_, v) = query_rows(&hub, None, "SELECT @@VERSION")?;
    let version = cell(&v, 0, 0).lines().next().unwrap_or_default().trim().to_string();
    let dbs = list_databases(&hub, &cfg.filter_databases)?;
    Ok((hub, version, dbs))
}

pub fn list_databases(hub: &MsHub, filter: &str) -> Result<Vec<String>, String> {
    let (_, rows) = query_rows(
        hub,
        None,
        "SELECT name FROM sys.databases WHERE HAS_DBACCESS(name) = 1 AND state = 0 ORDER BY name",
    )?;
    let all: Vec<String> = rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect();
    let f: Vec<String> = filter.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
    Ok(if f.is_empty() {
        all
    } else {
        all.into_iter().filter(|d| f.iter().any(|x| d.to_ascii_lowercase().contains(x))).collect()
    })
}

pub fn query_rows(hub: &MsHub, db: Option<&str>, sql: &str) -> Result<(Vec<String>, Rows), String> {
    let sql = sql.to_string();
    let sets = hub.with(db, move |c| {
        let sql = sql.clone();
        Box::pin(async move { read_sets(c, &sql).await })
    })?;
    Ok(sets.into_iter().last().map(|s| (s.cols, s.rows)).unwrap_or_default())
}

fn exec_batch(hub: &MsHub, db: Option<&str>, sql: &str) -> Result<u64, String> {
    let sql = sql.to_string();
    hub.with(db, move |c| {
        let sql = sql.clone();
        Box::pin(async move { exec_on(c, &sql).await })
    })
}

/// Runs a batch that returns no rows. `execute` sends it as an RPC (which
/// reports the affected rows), but CREATE VIEW / PROCEDURE / FUNCTION /
/// TRIGGER and a few others must open a plain SQL batch: those go as one.
async fn exec_on(c: &mut Client, sql: &str) -> Result<u64, tiberius::error::Error> {
    if needs_plain_batch(sql) {
        c.simple_query(sql).await?.into_results().await?;
        Ok(0)
    } else {
        c.execute(sql, &[]).await.map(|r| r.total())
    }
}

/// DDL that SQL Server only accepts at the start of its own batch (and other
/// statements that need no row count).
fn needs_plain_batch(sql: &str) -> bool {
    !matches!(first_keyword(sql).as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "TRUNCATE" | "EXEC" | "EXECUTE")
}

const MS_DESC: &str = "ep.name = 'MS_Description' AND ep.class = 1";

pub fn fetch_database_objects(hub: &MsHub, db: &str) -> Result<DatabaseObjects, String> {
    let mut out = DatabaseObjects::default();
    let (_, rows) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT s.name, o.name, o.type, \
             ISNULL((SELECT SUM(p.rows) FROM sys.partitions p WHERE p.object_id = o.object_id AND p.index_id IN (0,1)), 0), \
             ISNULL((SELECT SUM(a.total_pages) FROM sys.partitions p JOIN sys.allocation_units a ON a.container_id = p.partition_id \
                     WHERE p.object_id = o.object_id), 0) * 8192, \
             CONVERT(varchar(19), o.modify_date, 120), ISNULL(CAST(ep.value AS nvarchar(4000)), ''), \
             CAST(IDENT_CURRENT(QUOTENAME(s.name) + '.' + QUOTENAME(o.name)) AS bigint), \
             CASE WHEN o.type = 'U' AND (SELECT temporal_type FROM sys.tables t WHERE t.object_id = o.object_id) = 2 THEN 'temporal' ELSE '' END \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             LEFT JOIN sys.extended_properties ep ON ep.major_id = o.object_id AND ep.minor_id = 0 AND {MS_DESC} \
             WHERE o.type IN ('U','V') AND o.is_ms_shipped = 0 \
             ORDER BY CASE WHEN s.name = 'dbo' THEN 0 ELSE 1 END, s.name, o.name"
        ),
    )?;
    for i in 0..rows.len() {
        let summary = TableSummary {
            name: display_name(&cell(&rows, i, 0), &cell(&rows, i, 1)),
            auto_increment: cell(&rows, i, 7).parse::<u64>().ok().map(|n| n + 1),
            update_time: cell(&rows, i, 5),
            data_length_bytes: cell(&rows, i, 4).parse().unwrap_or(0),
            engine: cell(&rows, i, 8),
            rows: cell(&rows, i, 3).parse().unwrap_or(0),
            comment: cell(&rows, i, 6),
        };
        if cell(&rows, i, 2).trim() == "V" {
            out.views.push(summary);
        } else {
            out.tables.push(summary);
        }
    }
    if let Ok((_, rows)) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT s.name, o.name, CASE WHEN o.type IN ('P','PC') THEN 'PROCEDURE' ELSE 'FUNCTION' END, \
             ISNULL(USER_NAME(OBJECTPROPERTY(o.object_id, 'OwnerId')), ''), CONVERT(varchar(19), o.modify_date, 120), \
             CASE o.type WHEN 'IF' THEN 'TABLE (inline)' WHEN 'TF' THEN 'TABLE' \
             ELSE ISNULL((SELECT TYPE_NAME(p.user_type_id) FROM sys.parameters p WHERE p.object_id = o.object_id AND p.parameter_id = 0), '') END, \
             ISNULL(CAST(ep.value AS nvarchar(4000)), '') \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             LEFT JOIN sys.extended_properties ep ON ep.major_id = o.object_id AND ep.minor_id = 0 AND {MS_DESC} \
             WHERE o.type IN ('P','PC','FN','IF','TF','FS','FT') AND o.is_ms_shipped = 0 \
             ORDER BY CASE WHEN s.name = 'dbo' THEN 0 ELSE 1 END, s.name, o.name"
        ),
    ) {
        for i in 0..rows.len() {
            out.routines.push(RoutineSummary {
                name: display_name(&cell(&rows, i, 0), &cell(&rows, i, 1)),
                routine_type: cell(&rows, i, 2),
                definer: cell(&rows, i, 3),
                last_altered: cell(&rows, i, 4),
                data_type: cell(&rows, i, 5),
                comment: cell(&rows, i, 6),
            });
        }
    }
    if let Ok((_, rows)) = query_rows(hub, Some(db), TRIGGERS_SQL) {
        for i in 0..rows.len() {
            out.triggers.push(TriggerSummary {
                name: display_name(&cell(&rows, i, 0), &cell(&rows, i, 1)),
                table: display_name(&cell(&rows, i, 0), &cell(&rows, i, 2)),
                timing: cell(&rows, i, 3),
                event: cell(&rows, i, 4),
                order: (i + 1) as u64,
                definer: String::new(),
                created: cell(&rows, i, 5),
            });
        }
    }
    Ok(out)
}

/// Triggers of the tables: schema, trigger, table, timing, events, created, disabled.
const TRIGGERS_SQL: &str = "SELECT s.name, tr.name, o.name, \
     CASE WHEN tr.is_instead_of_trigger = 1 THEN 'INSTEAD OF' ELSE 'AFTER' END, \
     STUFF((SELECT ',' + te.type_desc FROM sys.trigger_events te WHERE te.object_id = tr.object_id FOR XML PATH('')), 1, 1, ''), \
     CONVERT(varchar(19), tr.create_date, 120), tr.is_disabled \
     FROM sys.triggers tr JOIN sys.objects o ON o.object_id = tr.parent_id JOIN sys.schemas s ON s.schema_id = o.schema_id \
     WHERE tr.parent_class = 1 AND tr.is_ms_shipped = 0 ORDER BY s.name, o.name, tr.name";

fn primary_key(hub: &MsHub, db: &str, table: &str) -> Vec<String> {
    let sql = format!(
        "SELECT c.name FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
         JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
         WHERE i.object_id = {} AND i.is_primary_key = 1 ORDER BY ic.key_ordinal",
        object_id(table)
    );
    query_rows(hub, Some(db), &sql)
        .map(|(_, r)| r.into_iter().filter_map(|x| x.into_iter().next().flatten()).collect())
        .unwrap_or_default()
}

pub fn fetch_table_rows(
    hub: &MsHub,
    db: &str,
    table: &str,
    where_clause: &str,
    order_by: &str,
    limit: u64,
    offset: u64,
) -> Result<TableDataPage, String> {
    let fq = D.table(db, table);
    let w = if where_clause.trim().is_empty() { String::new() } else { format!(" WHERE {}", where_clause.trim()) };
    let (_, cnt) = query_rows(hub, Some(db), &format!("SELECT COUNT_BIG(*) FROM {fq}{w}"))
        .map_err(|e| tf!("Error contando filas: {}", e))?;
    let total_rows = cell(&cnt, 0, 0).parse().unwrap_or(0);
    let pk = primary_key(hub, db, table);
    // OFFSET ... FETCH needs an ORDER BY: the primary key keeps pages stable.
    let o = if !order_by.trim().is_empty() {
        order_by.trim().to_string()
    } else if !pk.is_empty() {
        pk.iter().map(|c| D.q(c)).collect::<Vec<_>>().join(", ")
    } else {
        "(SELECT NULL)".to_string()
    };
    // limit 0: every row (no OFFSET ... FETCH).
    let page = if limit == 0 { String::new() } else { format!(" OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY") };
    let sql = format!("SELECT * FROM {fq}{w} ORDER BY {o}{page}");
    let sqlc = sql.clone();
    let sets = hub
        .with(Some(db), move |c| {
            let sql = sqlc.clone();
            Box::pin(async move { read_sets(c, &sql).await })
        })
        .map_err(|e| tf!("Error leyendo filas: {}", e))?;
    let set = sets.into_iter().last().unwrap_or(ResultSet { cols: Vec::new(), binary: Vec::new(), rows: Vec::new() });
    let pk_cols = pk.iter().filter_map(|n| set.cols.iter().position(|c| c == n)).collect();
    // Computed and timestamp/rowversion columns can't be written.
    let fixed: Vec<String> = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT name FROM sys.columns WHERE object_id = {} AND (is_computed = 1 OR system_type_id = 189)",
            object_id(table)
        ),
    )
    .map(|(_, r)| r.into_iter().filter_map(|x| x.into_iter().next().flatten()).collect())
    .unwrap_or_default();
    let readonly = set.cols.iter().zip(&set.binary).map(|(c, b)| *b || fixed.contains(c)).collect();
    Ok(TableDataPage { columns: set.cols, rows: set.rows, pk_cols, readonly, total_rows })
}

pub fn fetch_table_design(hub: &MsHub, db: &str, table: &str) -> Result<TableDesignData, String> {
    let oid = object_id(table);
    let (_, rows) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT c.name, \
             CASE WHEN t.name IN ('varchar','char','varbinary','binary') THEN t.name + '(' + CASE WHEN c.max_length = -1 THEN 'max' ELSE CAST(c.max_length AS varchar) END + ')' \
                  WHEN t.name IN ('nvarchar','nchar') THEN t.name + '(' + CASE WHEN c.max_length = -1 THEN 'max' ELSE CAST(c.max_length / 2 AS varchar) END + ')' \
                  WHEN t.name IN ('decimal','numeric') THEN t.name + '(' + CAST(c.precision AS varchar) + ',' + CAST(c.scale AS varchar) + ')' \
                  WHEN t.name IN ('datetime2','time','datetimeoffset') THEN t.name + '(' + CAST(c.scale AS varchar) + ')' \
                  ELSE t.name END, \
             ISNULL(c.collation_name, ''), CASE WHEN c.is_nullable = 1 THEN 'YES' ELSE 'NO' END, \
             ISNULL(dc.definition, ''), c.is_identity, ISNULL(CAST(ep.value AS nvarchar(4000)), ''), \
             ISNULL(cc.definition, ''), ISNULL(CAST(ic.seed_value AS varchar(40)), ''), ISNULL(CAST(ic.increment_value AS varchar(40)), '') \
             FROM sys.columns c JOIN sys.types t ON t.user_type_id = c.user_type_id \
             LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
             LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
             LEFT JOIN sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
             LEFT JOIN sys.extended_properties ep ON ep.major_id = c.object_id AND ep.minor_id = c.column_id AND {MS_DESC} \
             WHERE c.object_id = {oid} ORDER BY c.column_id"
        ),
    )
    .map_err(|e| tf!("Error leyendo columnas: {}", e))?;
    if rows.is_empty() {
        return Err(tf!("No se encontró la tabla \"{}\"", table));
    }
    let pk = primary_key(hub, db, table);
    let mut columns = Vec::new();
    let mut defs = Vec::new();
    for i in 0..rows.len() {
        let name = cell(&rows, i, 0);
        let col_type = cell(&rows, i, 1);
        let computed = cell(&rows, i, 7);
        let identity = cell(&rows, i, 5) == "1" || cell(&rows, i, 5).eq_ignore_ascii_case("true");
        let extra = if identity {
            "auto_increment".to_string()
        } else if !computed.is_empty() {
            format!("AS {computed}")
        } else {
            String::new()
        };
        let mut def = format!("{} ", D.q(&name));
        if computed.is_empty() {
            def.push_str(&col_type);
            if identity {
                def.push_str(&format!(" IDENTITY({},{})", cell(&rows, i, 8), cell(&rows, i, 9)));
            }
            let coll = cell(&rows, i, 2);
            if !coll.is_empty() {
                def.push_str(&format!(" COLLATE {coll}"));
            }
            def.push_str(if cell(&rows, i, 3) == "NO" { " NOT NULL" } else { " NULL" });
            let dflt = cell(&rows, i, 4);
            if !dflt.is_empty() {
                def.push_str(&format!(" DEFAULT {dflt}"));
            }
        } else {
            def.push_str(&format!("AS {computed}"));
        }
        defs.push(def);
        columns.push(ColumnMeta {
            key: if pk.contains(&name) { "PRI".into() } else { String::new() },
            name,
            col_type,
            collation: cell(&rows, i, 2),
            nullable: cell(&rows, i, 3),
            default_val: cell(&rows, i, 4),
            extra,
            comment: cell(&rows, i, 6),
        });
    }
    let (_, irows) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT i.name, CASE WHEN i.is_unique = 1 THEN 0 ELSE 1 END, ic.key_ordinal, c.name, i.type_desc, i.is_primary_key, \
             i.is_unique_constraint, ic.is_descending_key \
             FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
             JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
             WHERE i.object_id = {oid} AND i.index_id > 0 AND ic.is_included_column = 0 ORDER BY i.name, ic.key_ordinal"
        ),
    )
    .unwrap_or_default();
    let mut indexes = Vec::new();
    let mut idx_cols: Vec<(String, bool, bool, bool, String, Vec<String>)> = Vec::new();
    for i in 0..irows.len() {
        let primary = matches!(cell(&irows, i, 5).as_str(), "1" | "true");
        let uq_cons = matches!(cell(&irows, i, 6).as_str(), "1" | "true");
        let real = cell(&irows, i, 0);
        let colname = cell(&irows, i, 3);
        let desc = matches!(cell(&irows, i, 7).as_str(), "1" | "true");
        let non_unique = cell(&irows, i, 1) == "1";
        let kind = cell(&irows, i, 4);
        indexes.push(IndexMeta {
            non_unique,
            key_name: if primary { "PRIMARY".into() } else { real.clone() },
            seq_in_index: cell(&irows, i, 2).parse().unwrap_or(1),
            column_name: colname.clone(),
            index_type: kind.clone(),
            comment: if primary { real.clone() } else { String::new() },
        });
        let c = format!("{}{}", D.q(&colname), if desc { " DESC" } else { "" });
        match idx_cols.iter_mut().find(|x| x.0 == real) {
            Some(x) => x.5.push(c),
            None => idx_cols.push((real, primary, uq_cons, non_unique, kind, vec![c])),
        }
    }
    let fq = D.table(db, table);
    let mut after = Vec::new();
    for (name, primary, uq_cons, non_unique, kind, cols) in &idx_cols {
        let clustered = if kind.starts_with("CLUSTERED") { " CLUSTERED" } else if kind.starts_with("NONCLUSTERED") { " NONCLUSTERED" } else { "" };
        if *primary {
            defs.push(format!("CONSTRAINT {} PRIMARY KEY{clustered} ({})", D.q(name), cols.join(", ")));
        } else if *uq_cons {
            defs.push(format!("CONSTRAINT {} UNIQUE{clustered} ({})", D.q(name), cols.join(", ")));
        } else {
            after.push(format!(
                "CREATE {}{clustered} INDEX {} ON {fq} ({});",
                if *non_unique { "" } else { "UNIQUE" },
                D.q(name),
                cols.join(", ")
            ).replace("CREATE  ", "CREATE "));
        }
    }
    // Foreign keys.
    let (_, frows) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT fk.name, pc.name, rs.name, rt.name, rc.name, fk.delete_referential_action_desc, fk.update_referential_action_desc \
             FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
             JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
             JOIN sys.tables rt ON rt.object_id = fkc.referenced_object_id JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
             JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
             WHERE fk.parent_object_id = {oid} ORDER BY fk.name, fkc.constraint_column_id"
        ),
    )
    .unwrap_or_default();
    let mut foreign_keys: Vec<ForeignKeyMeta> = Vec::new();
    for i in 0..frows.len() {
        let name = cell(&frows, i, 0);
        let act = |s: String| s.replace('_', " ");
        match foreign_keys.iter_mut().find(|f| f.name == name) {
            Some(f) => {
                f.columns.push(cell(&frows, i, 1));
                f.ref_columns.push(cell(&frows, i, 4));
            }
            None => foreign_keys.push(ForeignKeyMeta {
                name,
                columns: vec![cell(&frows, i, 1)],
                ref_db: db.to_string(),
                ref_table: display_name(&cell(&frows, i, 2), &cell(&frows, i, 3)),
                ref_columns: vec![cell(&frows, i, 4)],
                on_delete: act(cell(&frows, i, 5)),
                on_update: act(cell(&frows, i, 6)),
            }),
        }
    }
    for f in &foreign_keys {
        let (rs, rt) = split_name(&f.ref_table);
        defs.push(format!(
            "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({}) ON DELETE {} ON UPDATE {}",
            D.q(&f.name),
            f.columns.iter().map(|c| D.q(c)).collect::<Vec<_>>().join(", "),
            D.q(&rs),
            D.q(&rt),
            f.ref_columns.iter().map(|c| D.q(c)).collect::<Vec<_>>().join(", "),
            f.on_delete,
            f.on_update
        ));
    }
    let (_, crows) = query_rows(
        hub,
        Some(db),
        &format!("SELECT name, definition FROM sys.check_constraints WHERE parent_object_id = {oid} ORDER BY name"),
    )
    .unwrap_or_default();
    let checks: Vec<CheckMeta> = (0..crows.len())
        .map(|i| CheckMeta { name: cell(&crows, i, 0), clause: cell(&crows, i, 1) })
        .collect();
    for c in &checks {
        defs.push(format!("CONSTRAINT {} CHECK {}", D.q(&c.name), c.clause));
    }
    // Triggers of the table, with their definition.
    let (_, trows) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT tr.name, CASE WHEN tr.is_instead_of_trigger = 1 THEN 'INSTEAD OF' ELSE 'AFTER' END, \
             STUFF((SELECT ',' + te.type_desc FROM sys.trigger_events te WHERE te.object_id = tr.object_id FOR XML PATH('')), 1, 1, ''), \
             ISNULL(OBJECT_DEFINITION(tr.object_id), '') FROM sys.triggers tr WHERE tr.parent_id = {oid} ORDER BY tr.name"
        ),
    )
    .unwrap_or_default();
    let triggers: Vec<TriggerMeta> = (0..trows.len())
        .map(|i| TriggerMeta {
            name: cell(&trows, i, 0),
            timing: cell(&trows, i, 1),
            event: cell(&trows, i, 2),
            body: cell(&trows, i, 3),
            ..Default::default()
        })
        .collect();

    let mut create_ddl = format!("CREATE TABLE {fq} (\n  {}\n);", defs.join(",\n  "));
    for a in after {
        create_ddl.push('\n');
        create_ddl.push_str(&a);
    }
    Ok(TableDesignData {
        columns,
        indexes,
        create_ddl,
        foreign_keys,
        checks,
        triggers,
        ..Default::default()
    })
}

fn qr_err(start: Instant, msg: String) -> QueryResult {
    QueryResult {
        columns: Vec::new(),
        rows: Vec::new(),
        affected_rows: 0,
        elapsed_ms: start.elapsed().as_millis(),
        message: msg,
        is_error: true,
    }
}

/// Query editor: every batch of the script (split on GO); the last result
/// set is shown. With `read_only` the whole script runs inside a transaction
/// that is always rolled back (SQL Server undoes DDL too).
pub fn execute_sql(hub: &MsHub, db: Option<&str>, sql: &str, read_only: bool) -> QueryResult {
    let start = Instant::now();
    let batches = split_batches(sql);
    if batches.is_empty() {
        return qr_err(start, tr("No hay sentencias SQL para ejecutar.").into());
    }
    let batches2 = batches.clone();
    let db_name = Some(db.filter(|d| !d.trim().is_empty()).unwrap_or(&hub.default_db).to_string());
    let res = hub.with(db, move |c| {
        let batches = batches2.clone();
        let db_name = db_name.clone();
        Box::pin(async move {
            if read_only {
                c.simple_query("BEGIN TRANSACTION").await?.into_results().await?;
            }
            let mut last: Option<ResultSet> = None;
            let mut affected = 0u64;
            let mut outcome = Ok(());
            for b in &batches {
                let r = if returns_rows(b) {
                    read_sets(c, b).await.map(|sets| {
                        if let Some(s) = sets.into_iter().last() {
                            last = Some(s);
                        }
                    })
                } else {
                    exec_on(c, b).await.map(|n| affected += n)
                };
                if let Err(e) = r {
                    outcome = Err(e);
                    break;
                }
            }
            if read_only {
                let _ = c.simple_query("IF @@TRANCOUNT > 0 ROLLBACK").await?.into_results().await;
            }
            // A USE in the script must not leave this database's client on another one.
            if let Some(d) = &db_name {
                if batches.iter().any(|b| b.to_ascii_uppercase().contains("USE ")) {
                    let _ = c.simple_query(format!("USE {}", D.q(d))).await?.into_results().await;
                }
            }
            outcome.map(|_| (last, affected))
        })
    });
    let elapsed_ms = start.elapsed().as_millis();
    match res {
        Err(e) => qr_err(start, tf!("Error SQL: {}", e)),
        Ok((last, affected)) => {
            let n = batches.len();
            match last {
                Some(s) => QueryResult {
                    message: tf!("OK · {} fila(s) · {} sentencia(s) · {} ms", s.rows.len(), n, elapsed_ms),
                    columns: s.cols,
                    rows: s.rows,
                    affected_rows: affected,
                    elapsed_ms,
                    is_error: false,
                },
                None => QueryResult {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    affected_rows: affected,
                    elapsed_ms,
                    message: tf!("OK · {} fila(s) afectada(s) · {} sentencia(s) · {} ms", affected, n, elapsed_ms),
                    is_error: false,
                },
            }
        }
    }
}

pub fn run_statements(hub: &MsHub, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    for st in stmts {
        for b in split_batches(st) {
            exec_batch(hub, db, &b).map_err(|e| format!("{e}\n\nSQL: {}", crate::db::sql_excerpt(&b)))?;
        }
    }
    Ok(())
}

/// Runs statements inside one transaction (all or nothing).
pub fn run_in_transaction(hub: &MsHub, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    let stmts: Vec<String> = stmts.iter().flat_map(|s| split_batches(s)).collect();
    let res = hub.with(db, move |c| {
        let stmts = stmts.clone();
        Box::pin(async move {
            c.simple_query("SET XACT_ABORT ON; BEGIN TRANSACTION").await?.into_results().await?;
            // The client is kept for later calls: XACT_ABORT goes back off.
            for st in &stmts {
                if let Err(e) = exec_on(c, st).await {
                    let _ = c.simple_query("IF @@TRANCOUNT > 0 ROLLBACK; SET XACT_ABORT OFF").await?.into_results().await;
                    return Ok(Err(format!("{}\n\nSQL: {}", err_text(&e), crate::db::sql_excerpt(st))));
                }
            }
            c.simple_query("COMMIT; SET XACT_ABORT OFF").await?.into_results().await?;
            Ok(Ok(()))
        })
    })?;
    res
}

pub fn database_charset(hub: &MsHub, db: &str) -> Result<(String, String), String> {
    let (_, r) = query_rows(
        hub,
        None,
        &format!("SELECT '', collation_name FROM sys.databases WHERE name = {}", D.lit(Some(db))),
    )?;
    if r.is_empty() {
        return Err(tf!("No se encontró la base de datos \"{}\"", db));
    }
    Ok((cell(&r, 0, 0), cell(&r, 0, 1)))
}

pub fn apply_row_changes(hub: &MsHub, db: &str, table: &str, ops: Vec<RowOp>) -> Result<String, String> {
    let fq = D.table(db, table);
    // Without a primary key the row is found by all its values; TOP (1) keeps
    // duplicates from all changing at once.
    let where_of = |key: &[(String, Option<String>)]| -> String {
        key.iter()
            .map(|(c, v)| match v {
                None => format!("{} IS NULL", D.q(c)),
                Some(_) => format!("{} = {}", D.q(c), D.lit(v.as_deref())),
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    // Identity columns given a value need IDENTITY_INSERT for that statement.
    let ident: Vec<String> = query_rows(
        hub,
        Some(db),
        &format!("SELECT name FROM sys.identity_columns WHERE object_id = {}", object_id(table)),
    )
    .map(|(_, r)| r.into_iter().filter_map(|x| x.into_iter().next().flatten()).collect())
    .unwrap_or_default();
    let (mut n_ins, mut n_upd, mut n_rem) = (0, 0, 0);
    let mut stmts = Vec::new();
    for op in ops {
        match op {
            RowOp::Insert(vals) => {
                if vals.is_empty() {
                    stmts.push(format!("INSERT INTO {fq} DEFAULT VALUES"));
                } else {
                    let cols: Vec<String> = vals.iter().map(|(c, _)| D.q(c)).collect();
                    let v: Vec<String> = vals.iter().map(|(_, v)| D.lit(v.as_deref())).collect();
                    let ins = format!("INSERT INTO {fq} ({}) VALUES ({})", cols.join(", "), v.join(", "));
                    if vals.iter().any(|(c, _)| ident.contains(c)) {
                        stmts.push(format!("SET IDENTITY_INSERT {fq} ON; {ins}; SET IDENTITY_INSERT {fq} OFF"));
                    } else {
                        stmts.push(ins);
                    }
                }
                n_ins += 1;
            }
            RowOp::Update { set, key } => {
                if set.is_empty() {
                    continue;
                }
                let sets: Vec<String> = set.iter().map(|(c, v)| format!("{} = {}", D.q(c), D.lit(v.as_deref()))).collect();
                stmts.push(format!("UPDATE TOP (1) {fq} SET {} WHERE {}", sets.join(", "), where_of(&key)));
                n_upd += 1;
            }
            RowOp::Remove { key } => {
                stmts.push(format!("DELETE TOP (1) FROM {fq} WHERE {}", where_of(&key)));
                n_rem += 1;
            }
        }
    }
    run_in_transaction(hub, Some(db), &stmts)?;
    Ok(tf!("Cambios guardados en \"{}\": {} insertado(s), {} actualizado(s), {} eliminado(s).", table, n_ins, n_upd, n_rem))
}

/// CREATE statement of a view, function, procedure or trigger, written as
/// `CREATE OR ALTER` so saving it changes the object in place.
pub fn fetch_object_ddl(hub: &MsHub, db: &str, kind: &str, name: &str) -> Result<String, String> {
    if kind == "EVENT" {
        return Err(tr("SQL Server no tiene eventos programados (usa trabajos del Agente SQL Server).").into());
    }
    let (_, r) = query_rows(hub, Some(db), &format!("SELECT OBJECT_DEFINITION({})", object_id(name)))?;
    let ddl = cell(&r, 0, 0);
    if ddl.trim().is_empty() {
        return Err(tf!("El servidor no devolvió la definición de `{}` (¿no existe, está cifrada o faltan privilegios?)", name));
    }
    Ok(to_create_or_alter(&ddl))
}

/// "CREATE VIEW ..." → "CREATE OR ALTER VIEW ..." (SQL Server 2016 SP1+).
fn to_create_or_alter(ddl: &str) -> String {
    let lead = ddl.len() - ddl.trim_start().len();
    let mut body = &ddl[lead..];
    // Skip leading comments.
    loop {
        let t = body.trim_start();
        if let Some(r) = t.strip_prefix("--") {
            body = r.split_once('\n').map_or("", |(_, x)| x);
        } else if let Some(r) = t.strip_prefix("/*") {
            body = r.split_once("*/").map_or("", |(_, x)| x);
        } else {
            body = t;
            break;
        }
    }
    let upper = body.to_ascii_uppercase();
    if upper.starts_with("CREATE ") && !upper.starts_with("CREATE OR ALTER") {
        let start = ddl.len() - body.len();
        format!("{}CREATE OR ALTER {}", &ddl[..start], body["CREATE ".len()..].trim_start())
    } else {
        ddl.to_string()
    }
}

/// Name declared in a CREATE [OR ALTER] VIEW / FUNCTION / PROCEDURE / TRIGGER.
pub fn parse_object_name(ddl: &str, kind: &str) -> Option<String> {
    let upper = ddl.to_ascii_uppercase();
    let alt = if kind == "PROCEDURE" { Some("PROC ") } else { None };
    let key = format!("{kind} ");
    let pos = upper.find(&key).map(|p| (p, key.len())).or_else(|| alt.and_then(|a| upper.find(a).map(|p| (p, a.len()))))?;
    let rest = ddl[pos.0 + pos.1..].trim_start();
    let mut parts = Vec::new();
    let mut s = rest;
    loop {
        let (ident, after) = if let Some(r) = s.strip_prefix('[') {
            let end = r.find(']')?;
            (r[..end].to_string(), &r[end + 1..])
        } else if let Some(r) = s.strip_prefix('"') {
            let end = r.find('"')?;
            (r[..end].to_string(), &r[end + 1..])
        } else {
            let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '@' || c == '#' || c == '$')).unwrap_or(s.len());
            if end == 0 {
                return None;
            }
            (s[..end].to_string(), &s[end..])
        };
        parts.push(ident);
        if let Some(r) = after.strip_prefix('.') {
            s = r;
        } else {
            break;
        }
    }
    match parts.len() {
        1 => Some(parts.remove(0)),
        _ => {
            let n = parts.pop()?;
            let sch = parts.pop()?;
            Some(display_name(&sch, &n))
        }
    }
}

pub fn replace_object(
    hub: &MsHub,
    db: &str,
    kind: &str,
    orig_name: Option<&str>,
    _orig_ddl: &str,
    new_ddl: &str,
) -> Result<String, String> {
    let new_name =
        parse_object_name(new_ddl, kind).ok_or_else(|| tf!("No se encontró el nombre en la sentencia CREATE {}.", kind))?;
    // CREATE / ALTER of a module must be the only statement of its batch.
    let mut stmts = Vec::new();
    if let Some(o) = orig_name.filter(|o| *o != new_name) {
        let (s, n) = split_name(o);
        stmts.push(format!("DROP {kind} IF EXISTS {}.{}", D.q(&s), D.q(&n)));
    }
    stmts.push(new_ddl.trim().trim_end_matches(';').to_string());
    run_in_transaction(hub, Some(db), &stmts)?;
    Ok(new_name)
}

/// SQL dump that SQL Server can load again (in SSMS, sqlcmd or navicraft):
/// two-part names (it runs on whatever database is current), batches split
/// by `GO`, foreign keys added after the data, IDENTITY_INSERT around tables
/// with an identity column, full binary values and ISO dates.
pub fn dump_sql(
    hub: &MsHub,
    db: &str,
    only_tables: Option<&[String]>,
    with_data: bool,
    out_path: &std::path::Path,
    p: &crate::export::Progress,
) -> Result<String, String> {
    use std::io::Write;
    p.log(tr("[DMP] Obteniendo tablas").into());
    let tables = match only_tables {
        Some(t) => t.to_vec(),
        None => base_tables(hub, db)?,
    };
    if with_data {
        for t in &tables {
            let (_, r) = query_rows(hub, Some(db), &format!("SELECT COUNT(*) FROM {}", D.table(db, t)))?;
            p.total.fetch_add(cell(&r, 0, 0).parse().unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
        }
    }
    let file = std::fs::File::create(out_path).map_err(|e| tf!("No se pudo crear {}: {}", out_path.display(), e))?;
    let mut f = std::io::BufWriter::new(file);
    let werr = |e: std::io::Error| tf!("Error escribiendo el volcado: {}", e);
    let mut designs = Vec::new();
    for t in &tables {
        designs.push(fetch_table_design(hub, db, t)?);
    }
    let two = |t: &str| D.table("", t);
    let three = format!("{}.", D.q(db));
    let mut out = String::new();
    out.push_str(&tf!("-- Volcado SQL de \"{}\" generado por navicraft", db));
    out.push_str("\nSET NOCOUNT ON;\nGO\n\n");
    // Keys that point at the dumped tables go first, so they can be dropped in any order.
    if !tables.is_empty() {
        let ids: Vec<String> = tables.iter().map(|t| object_id(t)).collect();
        out.push_str(&format!(
            "DECLARE @drop nvarchar(max) = N'';\n\
             SELECT @drop += N'ALTER TABLE ' + QUOTENAME(OBJECT_SCHEMA_NAME(parent_object_id)) + N'.' + QUOTENAME(OBJECT_NAME(parent_object_id)) \
             + N' DROP CONSTRAINT ' + QUOTENAME(name) + N'; ' FROM sys.foreign_keys WHERE referenced_object_id IN ({});\n\
             EXEC sp_executesql @drop;\nGO\n",
            ids.join(", ")
        ));
        for t in &tables {
            out.push_str(&format!("DROP TABLE IF EXISTS {};\n", two(t)));
        }
        out.push_str("GO\n\n");
    }
    f.write_all(out.as_bytes()).map_err(werr)?;
    let mut row_count = 0usize;
    for (t, d) in tables.iter().zip(&designs) {
        p.log(tf!("[DMP] {}: transfiriendo registros", t));
        // CREATE TABLE without its foreign keys (added at the end) and with two-part names.
        let ddl: Vec<&str> = d.create_ddl.lines().filter(|l| !l.contains(" FOREIGN KEY (")).collect();
        let mut ddl = ddl.join("\n").replace(&format!("CREATE TABLE {three}"), "CREATE TABLE ").replace(&format!(" ON {three}"), " ON ");
        // The line before the closing parenthesis may have lost its follower.
        if let Some(i) = ddl.find("\n);") {
            if ddl[..i].ends_with(',') {
                ddl.remove(i - 1);
            }
        }
        writeln!(f, "{ddl}\nGO\n").map_err(werr)?;
        if !with_data {
            continue;
        }
        // Columns that can be written (not computed, not rowversion) and how to read them.
        let mut cols = Vec::new();
        let mut reads = Vec::new();
        let mut raw = Vec::new();
        let mut identity = false;
        for c in &d.columns {
            let ty = c.col_type.to_ascii_lowercase();
            if c.extra.starts_with("AS ") || ty == "timestamp" || ty == "rowversion" {
                continue;
            }
            identity |= c.extra == "auto_increment";
            let q = D.q(&c.name);
            let base = ty.split('(').next().unwrap_or("").trim();
            let (read, is_raw) = match base {
                "binary" | "varbinary" | "image" => (format!("CONVERT(varchar(max), CAST({q} AS varbinary(max)), 1)"), true),
                "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" => (format!("CONVERT(nvarchar(40), {q}, 126)"), false),
                "int" | "bigint" | "smallint" | "tinyint" | "bit" | "decimal" | "numeric" | "money" | "smallmoney" => {
                    (q.clone(), true)
                }
                "float" | "real" => (format!("CONVERT(varchar(30), {q}, 3)"), true),
                "xml" | "sql_variant" | "hierarchyid" | "geometry" | "geography" => (format!("CAST({q} AS nvarchar(max))"), false),
                _ => (q.clone(), false),
            };
            cols.push(q);
            reads.push(read);
            raw.push(is_raw);
        }
        if cols.is_empty() {
            continue;
        }
        let pk = primary_key(hub, db, t);
        let order = if pk.is_empty() {
            " ORDER BY (SELECT NULL)".to_string()
        } else {
            format!(" ORDER BY {}", pk.iter().map(|c| D.q(c)).collect::<Vec<_>>().join(", "))
        };
        let fq = D.table(db, t);
        let target = two(t);
        let mut offset = 0u64;
        let mut wrote = false;
        loop {
            let sql = format!(
                "SELECT {} FROM {fq}{order} OFFSET {offset} ROWS FETCH NEXT 5000 ROWS ONLY",
                reads.join(", ")
            );
            let (_, rows) = query_rows(hub, Some(db), &sql)?;
            if !rows.is_empty() && !wrote {
                if identity {
                    writeln!(f, "SET IDENTITY_INSERT {target} ON;").map_err(werr)?;
                }
                wrote = true;
            }
            // Up to 100 rows per INSERT (the limit of a VALUES list is 1000).
            for chunk in rows.chunks(100) {
                let vals: Vec<String> = chunk
                    .iter()
                    .map(|r| {
                        let v: Vec<String> = r
                            .iter()
                            .zip(&raw)
                            .map(|(v, &is_raw)| match v {
                                None => "NULL".to_string(),
                                Some(x) if is_raw && is_plain_literal(x) => x.clone(),
                                Some(x) => D.lit(Some(x)),
                            })
                            .collect();
                        format!("({})", v.join(", "))
                    })
                    .collect();
                writeln!(f, "INSERT INTO {target} ({}) VALUES\n  {};", cols.join(", "), vals.join(",\n  ")).map_err(werr)?;
            }
            row_count += rows.len();
            p.processed.fetch_add(rows.len() as u64, std::sync::atomic::Ordering::Relaxed);
            p.written.fetch_add(rows.len() as u64, std::sync::atomic::Ordering::Relaxed);
            p.check()?;
            if rows.len() < 5000 {
                break;
            }
            offset += 5000;
        }
        if wrote {
            if identity {
                writeln!(f, "SET IDENTITY_INSERT {target} OFF;").map_err(werr)?;
            }
            writeln!(f, "GO\n").map_err(werr)?;
        }
    }
    // Foreign keys and triggers once every table holds its rows.
    for (t, d) in tables.iter().zip(&designs) {
        for k in &d.foreign_keys {
            let (rs, rt) = split_name(&k.ref_table);
            writeln!(
                f,
                "ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({}) ON DELETE {} ON UPDATE {};\nGO",
                two(t),
                D.q(&k.name),
                k.columns.iter().map(|c| D.q(c)).collect::<Vec<_>>().join(", "),
                D.q(&rs),
                D.q(&rt),
                k.ref_columns.iter().map(|c| D.q(c)).collect::<Vec<_>>().join(", "),
                k.on_delete,
                k.on_update
            )
            .map_err(werr)?;
        }
    }
    for d in &designs {
        for tr in &d.triggers {
            if !tr.body.trim().is_empty() {
                writeln!(f, "{}\nGO", tr.body.trim()).map_err(werr)?;
            }
        }
    }
    f.flush().map_err(werr)?;
    Ok(if with_data {
        tf!("Volcado de {} tabla(s) y {} fila(s) guardado en {}", tables.len(), row_count, out_path.display())
    } else {
        tf!("Volcado de estructura de {} tabla(s) guardado en {}", tables.len(), out_path.display())
    })
}

/// A number or a 0x... binary value, safe to write without quotes.
fn is_plain_literal(v: &str) -> bool {
    if let Some(hex) = v.strip_prefix("0x") {
        return hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    let v = v.strip_prefix('-').unwrap_or(v);
    !v.is_empty()
        && v.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && v.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.')
}

pub fn base_tables(hub: &MsHub, db: &str) -> Result<Vec<String>, String> {
    let (_, rows) = query_rows(
        hub,
        Some(db),
        "SELECT s.name, t.name FROM sys.tables t JOIN sys.schemas s ON s.schema_id = t.schema_id \
         WHERE t.is_ms_shipped = 0 ORDER BY CASE WHEN s.name = 'dbo' THEN 0 ELSE 1 END, s.name, t.name",
    )?;
    Ok((0..rows.len()).map(|i| display_name(&cell(&rows, i, 0), &cell(&rows, i, 1))).collect())
}

pub fn completion_tables(hub: &MsHub, db: &str) -> Result<Vec<String>, String> {
    let (_, rows) = query_rows(
        hub,
        Some(db),
        "SELECT s.name, o.name FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
         WHERE o.type IN ('U','V') AND o.is_ms_shipped = 0 ORDER BY CASE WHEN s.name = 'dbo' THEN 0 ELSE 1 END, s.name, o.name",
    )?;
    Ok((0..rows.len()).map(|i| display_name(&cell(&rows, i, 0), &cell(&rows, i, 1))).collect())
}

pub fn column_names(hub: &MsHub, db: &str, table: &str) -> Result<Vec<String>, String> {
    let (_, rows) = query_rows(
        hub,
        Some(db),
        &format!("SELECT name FROM sys.columns WHERE object_id = {} ORDER BY column_id", object_id(table)),
    )?;
    Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
}

pub fn table_size_estimate(hub: &MsHub, db: &str, table: &str) -> Option<(u64, u64)> {
    let oid = object_id(table);
    let (_, r) = query_rows(
        hub,
        Some(db),
        &format!(
            "SELECT ISNULL((SELECT SUM(rows) FROM sys.partitions WHERE object_id = {oid} AND index_id IN (0,1)), 0), \
             ISNULL((SELECT SUM(a.total_pages) FROM sys.partitions p JOIN sys.allocation_units a ON a.container_id = p.partition_id \
             WHERE p.object_id = {oid}), 0) * 8192"
        ),
    )
    .ok()?;
    Some((cell(&r, 0, 0).parse().ok()?, cell(&r, 0, 1).parse().ok()?))
}

/// Reserved words of T-SQL (the server has no catalog of them).
pub const KEYWORDS: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "AUTHORIZATION", "BACKUP", "BEGIN", "BETWEEN", "BREAK", "BROWSE", "BULK",
    "BY", "CASCADE", "CASE", "CHECK", "CHECKPOINT", "CLOSE", "CLUSTERED", "COALESCE", "COLLATE", "COLUMN", "COMMIT", "COMPUTE",
    "CONSTRAINT", "CONTAINS", "CONTINUE", "CONVERT", "CREATE", "CROSS", "CURRENT", "CURSOR", "DATABASE", "DBCC", "DEALLOCATE",
    "DECLARE", "DEFAULT", "DELETE", "DENY", "DESC", "DISTINCT", "DROP", "ELSE", "END", "ESCAPE", "EXCEPT", "EXEC", "EXECUTE",
    "EXISTS", "EXIT", "FETCH", "FILLFACTOR", "FOR", "FOREIGN", "FROM", "FULL", "FUNCTION", "GO", "GOTO", "GRANT", "GROUP",
    "HAVING", "HOLDLOCK", "IDENTITY", "IDENTITY_INSERT", "IF", "IN", "INDEX", "INNER", "INSERT", "INTERSECT", "INTO", "IS",
    "JOIN", "KEY", "KILL", "LEFT", "LIKE", "MERGE", "NOCHECK", "NOCOUNT", "NONCLUSTERED", "NOT", "NULL", "NULLIF", "OF", "OFF",
    "OFFSET", "ON", "OPEN", "OPTION", "OR", "ORDER", "OUTER", "OUTPUT", "OVER", "PARTITION", "PERCENT", "PIVOT", "PRIMARY",
    "PRINT", "PROC", "PROCEDURE", "RAISERROR", "READ", "REFERENCES", "RETURN", "RETURNS", "REVOKE", "RIGHT", "ROLLBACK",
    "ROWCOUNT", "ROWS", "SAVE", "SCHEMA", "SELECT", "SET", "SOME", "TABLE", "THEN", "THROW", "TO", "TOP", "TRAN",
    "TRANSACTION", "TRIGGER", "TRUNCATE", "TRY", "CATCH", "UNION", "UNIQUE", "UNPIVOT", "UPDATE", "USE", "VALUES", "VIEW",
    "WAITFOR", "WHEN", "WHERE", "WHILE", "WITH", "NVARCHAR", "VARCHAR", "NCHAR", "CHAR", "INT", "BIGINT", "SMALLINT",
    "TINYINT", "BIT", "DECIMAL", "NUMERIC", "MONEY", "FLOAT", "REAL", "DATE", "DATETIME", "DATETIME2", "DATETIMEOFFSET",
    "TIME", "UNIQUEIDENTIFIER", "VARBINARY", "XML", "GETDATE", "SYSDATETIME", "ISNULL", "CAST", "TRY_CAST", "TRY_CONVERT",
    "LEN", "DATALENGTH", "SUBSTRING", "CHARINDEX", "REPLACE", "STRING_AGG", "STRING_SPLIT", "FORMAT", "IIF", "CHOOSE",
    "NEWID", "SCOPE_IDENTITY", "OBJECT_ID", "COUNT", "COUNT_BIG", "SUM", "AVG", "MIN", "MAX", "ROW_NUMBER", "RANK",
    "DENSE_RANK", "LAG", "LEAD", "APPLY", "NEXT", "ONLY", "MATCHED", "SOURCE", "TARGET",
];

/// Whether the ConnectionConfig names an instance but also gives a port:
/// then the port is used directly (needed through tunnels and firewalls).
trait InstancePort {
    fn port_is_explicit_for_instance(&self) -> bool;
}

impl InstancePort for ConnectionConfig {
    fn port_is_explicit_for_instance(&self) -> bool {
        self.port != 1433 && self.port != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end check against a real server:
    /// `NAVICRAFT_TEST_MSSQL=host:port:user:password cargo test mssql_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn mssql_live() {
        use crate::db::{self, RowOp};
        let Ok(spec) = std::env::var("NAVICRAFT_TEST_MSSQL") else { return };
        let mut it = spec.splitn(4, ':');
        let (host, port, user, pass) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let cfg = ConnectionConfig {
            engine: crate::models::DbEngine::SqlServer,
            host: host.into(),
            port: port.parse().unwrap(),
            username: user.into(),
            password: pass.into(),
            ..ConnectionConfig::default()
        };
        println!("test: {:?}", db::test_connection(&cfg).map(|o| o.msg).map_err(|f| f.msg));
        let (conn, dbs) = db::connect_and_list_databases(&cfg).expect("connect");
        println!("version: {} · dbs: {dbs:?}", conn.server_version);
        let b = &conn.pool;
        let _ = db::run_statements(b, None, &["IF DB_ID(N'navi_t') IS NOT NULL BEGIN ALTER DATABASE [navi_t] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [navi_t]; END".into()]);
        db::run_statements(b, None, &["CREATE DATABASE [navi_t]".into()]).expect("create db");
        let script = "CREATE TABLE dbo.cliente (id int IDENTITY(1,1) PRIMARY KEY, nombre nvarchar(80) NOT NULL DEFAULT N'x', alta datetime2 NULL, saldo decimal(10,2) NULL, foto varbinary(max) NULL, activo bit NOT NULL DEFAULT 1, CONSTRAINT ck_saldo CHECK (saldo >= 0));\n\
            CREATE TABLE dbo.pedido (id int PRIMARY KEY, cliente_id int NOT NULL REFERENCES dbo.cliente(id), total money NULL, uid uniqueidentifier DEFAULT NEWID());\n\
            CREATE INDEX ix_ped_cli ON dbo.pedido(cliente_id);\n\
            INSERT INTO dbo.cliente (nombre, alta, saldo, activo) VALUES (N'Ana ñandú', '2026-01-02T03:04:05', 10.5, 1), (N'Beto', NULL, NULL, 0);\n\
            INSERT INTO dbo.pedido (id, cliente_id, total) VALUES (1, 1, 99.95);\n\
            GO\n\
            CREATE VIEW dbo.v_cli AS SELECT id, nombre FROM dbo.cliente;\n\
            GO\n\
            CREATE PROCEDURE dbo.p_cli @id int AS SELECT * FROM dbo.cliente WHERE id = @id;\n\
            GO\n\
            CREATE FUNCTION dbo.f_doble(@v int) RETURNS int AS BEGIN RETURN @v * 2; END\n\
            GO\n\
            CREATE TRIGGER dbo.tr_cli ON dbo.cliente AFTER INSERT AS SET NOCOUNT ON;\n";
        let r = db::execute_sql(b, Some("navi_t"), script);
        println!("script: err={} msg={}", r.is_error, r.message);
        assert!(!r.is_error, "{}", r.message);
        let objs = db::fetch_database_objects(b, "navi_t").expect("objects");
        println!(
            "tables={:?} views={:?} routines={:?} triggers={:?}",
            objs.tables.iter().map(|t| (&t.name, t.rows)).collect::<Vec<_>>(),
            objs.views.iter().map(|t| &t.name).collect::<Vec<_>>(),
            objs.routines.iter().map(|r| (&r.name, &r.routine_type)).collect::<Vec<_>>(),
            objs.triggers.iter().map(|t| &t.name).collect::<Vec<_>>()
        );
        let page = db::fetch_table_rows(b, "navi_t", "dbo.cliente", "", "", 100, 0).expect("rows");
        println!("cols={:?} pk={:?} ro={:?} total={}", page.columns, page.pk_cols, page.readonly, page.total_rows);
        for r in &page.rows {
            println!("  {r:?}");
        }
        let page2 = db::fetch_table_rows(b, "navi_t", "dbo.cliente", "activo = 1", "[nombre] DESC", 1, 0).expect("rows filtered");
        println!("filtered: {:?}", page2.rows);
        let d = db::fetch_table_design(b, "navi_t", "dbo.pedido").expect("design");
        println!("design cols: {:?}", d.columns.iter().map(|c| (&c.name, &c.col_type, &c.nullable, &c.default_val, &c.extra)).collect::<Vec<_>>());
        println!("indexes: {:?}", d.indexes.iter().map(|i| (&i.key_name, &i.column_name, &i.non_unique)).collect::<Vec<_>>());
        println!("fks: {:?}", d.foreign_keys.iter().map(|f| (&f.name, &f.ref_table, &f.columns)).collect::<Vec<_>>());
        println!("ddl:\n{}", d.create_ddl);
        let dc = db::fetch_table_design(b, "navi_t", "dbo.cliente").expect("design cliente");
        println!("checks: {:?} triggers: {:?}", dc.checks.iter().map(|c| (&c.name, &c.clause)).collect::<Vec<_>>(), dc.triggers.iter().map(|t| &t.name).collect::<Vec<_>>());
        let ops = vec![
            RowOp::Insert(vec![("nombre".into(), Some("Carla".into())), ("saldo".into(), Some("3.25".into()))]),
            RowOp::Insert(vec![("id".into(), Some("10".into())), ("nombre".into(), Some("Diez 'comilla'".into()))]),
            RowOp::Update { set: vec![("saldo".into(), Some("20".into()))], key: vec![("id".into(), Some("2".into()))] },
        ];
        println!("apply: {:?}", db::apply_row_changes(b, "navi_t", "dbo.cliente", ops));
        let _ = db::run_statements(b, Some("navi_t"), &["UPDATE dbo.cliente SET foto = 0x00FF10AB WHERE id = 1".into()]);
        let ops = vec![RowOp::Remove { key: vec![("id".into(), Some("3".into()))] }];
        println!("delete: {:?}", db::apply_row_changes(b, "navi_t", "dbo.cliente", ops));
        let q = db::execute_sql(b, Some("navi_t"), "SELECT TOP (5) id, nombre, saldo, dbo.f_doble(id) AS d FROM dbo.cliente ORDER BY id; UPDATE dbo.cliente SET activo = 1 WHERE id = 2; EXEC dbo.p_cli 1;");
        println!("query: err={} cols={:?} rows={:?} affected={} msg={}", q.is_error, q.columns, q.rows, q.affected_rows, q.message);
        let ro = db::execute_sql_ro(b, Some("navi_t"), "DELETE FROM dbo.pedido; SELECT COUNT(*) FROM dbo.pedido", true);
        println!("read-only: err={} rows={:?} msg={}", ro.is_error, ro.rows, ro.message);
        let after = db::query_rows(b, Some("navi_t"), "SELECT COUNT(*) FROM dbo.pedido").unwrap();
        println!("pedidos after ro: {:?}", after.1);
        let err = db::execute_sql(b, Some("navi_t"), "SELECT * FROM no_existe");
        println!("error: {}", err.message);
        for (k, n) in [("VIEW", "dbo.v_cli"), ("PROCEDURE", "dbo.p_cli"), ("FUNCTION", "dbo.f_doble"), ("TRIGGER", "dbo.tr_cli")] {
            println!("ddl {k}: {:?}", db::fetch_object_ddl(b, "navi_t", k, n));
        }
        let v = db::fetch_object_ddl(b, "navi_t", "VIEW", "dbo.v_cli").unwrap();
        let v2 = v.replace("SELECT id, nombre", "SELECT id, nombre, saldo");
        println!("replace view: {:?}", db::replace_object(b, "navi_t", "VIEW", Some("dbo.v_cli"), &v, &v2));
        println!("charset: {:?}", db::database_charset(b, "navi_t"));
        println!("completion tables: {:?}", db::completion_tables(b, "navi_t"));
        println!("completion cols: {:?}", db::completion_columns(b, "navi_t", "dbo.cliente"));
        println!("size: {:?}", db::table_size_estimate(b, "navi_t", "dbo.cliente"));
        println!("kw: {}", db::sql_keywords(b).len());
        let out = std::env::temp_dir().join("navi_t_dump.sql");
        println!("dump: {:?}", db::dump_sql(b, "navi_t", None, true, &out, &Default::default(), &Default::default(), &Default::default()));
        let dump = std::fs::read_to_string(&out).unwrap_or_default();
        println!("{}", dump.chars().take(3000).collect::<String>());
        let _ = db::run_statements(b, None, &["IF DB_ID(N'navi_t2') IS NOT NULL DROP DATABASE [navi_t2]".into(), "CREATE DATABASE [navi_t2]".into()]);
        let back = db::execute_sql(b, Some("navi_t2"), &dump);
        println!("reload: err={} {}", back.is_error, back.message);
        println!("reloaded: {:?}", db::query_rows(b, Some("navi_t2"), "SELECT c.id, c.nombre, c.alta, CONVERT(varchar(20), c.foto, 1), p.total FROM dbo.cliente c LEFT JOIN dbo.pedido p ON p.cliente_id = c.id ORDER BY c.id").map(|r| r.1));
        let again = db::execute_sql(b, Some("navi_t2"), &dump);
        println!("reload twice: err={} {}", again.is_error, again.message);
        db::forget_db(b, "navi_t2");
        let _ = db::run_statements(b, None, &["ALTER DATABASE [navi_t2] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [navi_t2]".into()]);
        println!("rename: {:?}", db::run_statements(b, Some("navi_t"), &["EXEC sp_rename N'[dbo].[pedido]', N'pedido2'".into()]));
        println!("drop: {:?}", db::drop_tables(b, "navi_t", &["dbo.cliente".into()]));
        println!("tables after drop: {:?}", db::base_tables(b, "navi_t"));
        db::forget_db(b, "navi_t");
        println!(
            "drop db: {:?}",
            db::run_statements(b, None, &["ALTER DATABASE [navi_t] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [navi_t]".into()])
        );
    }

    #[test]
    fn rows_after_dml() {
        assert!(!returns_rows("INSERT INTO t SELECT * FROM u"));
        assert!(returns_rows("DELETE FROM t; SELECT COUNT(*) FROM t"));
        assert!(returns_rows("UPDATE t SET a = 1 OUTPUT inserted.a"));
        assert!(!returns_rows("CREATE VIEW v AS SELECT 1"));
        assert!(is_plain_literal("-12.5") && is_plain_literal("0x00FF") && is_plain_literal("1E+10"));
        assert!(!is_plain_literal("0xZZ") && !is_plain_literal("1; DROP") && !is_plain_literal("-"));
    }

    #[test]
    fn batches_split_on_go() {
        let b = split_batches("CREATE VIEW v AS SELECT 1\nGO\nSELECT * FROM v\ngo 2\n-- fin");
        assert_eq!(b, vec!["CREATE VIEW v AS SELECT 1", "SELECT * FROM v", "SELECT * FROM v", "-- fin"]);
        assert_eq!(split_batches("SELECT 'GO'"), vec!["SELECT 'GO'"]);
    }

    #[test]
    fn rows_or_count() {
        assert!(returns_rows("SELECT 1"));
        assert!(returns_rows("-- x\nWITH a AS (SELECT 1 x) SELECT * FROM a"));
        assert!(returns_rows("EXEC sp_who"));
        assert!(!returns_rows("INSERT INTO t VALUES (1)"));
        assert!(returns_rows("DELETE FROM t OUTPUT deleted.id"));
    }

    #[test]
    fn object_names() {
        assert_eq!(parse_object_name("CREATE OR ALTER VIEW [ventas].[v1] AS SELECT 1", "VIEW").as_deref(), Some("ventas.v1"));
        assert_eq!(parse_object_name("create proc dbo.p @a int AS SELECT 1", "PROCEDURE").as_deref(), Some("p"));
        assert_eq!(parse_object_name("CREATE FUNCTION f() RETURNS int AS BEGIN RETURN 1 END", "FUNCTION").as_deref(), Some("f"));
    }

    #[test]
    fn create_becomes_create_or_alter() {
        assert_eq!(to_create_or_alter("CREATE VIEW v AS SELECT 1"), "CREATE OR ALTER VIEW v AS SELECT 1");
        assert_eq!(to_create_or_alter("-- c\nCREATE PROCEDURE p AS SELECT 1"), "-- c\nCREATE OR ALTER PROCEDURE p AS SELECT 1");
        assert_eq!(to_create_or_alter("CREATE OR ALTER VIEW v AS SELECT 1"), "CREATE OR ALTER VIEW v AS SELECT 1");
    }
}
