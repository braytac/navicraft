//! PostgreSQL support. Tables outside the `public` schema are named "schema.table".

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::db::{Dialect, RowOp};
use crate::models::{
    ColumnMeta, ConnectionConfig, DatabaseObjects, IndexMeta, QueryResult, RoutineSummary,
    TableDataPage, TableDesignData, TableSummary, UserSummary,
};
use postgres::{Client, NoTls, SimpleQueryMessage};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const D: Dialect = Dialect::Pg;

pub type Rows = Vec<Vec<Option<String>>>;

/// One client per database (PostgreSQL connections are bound to a database).
pub struct PgHub {
    base: postgres::Config,
    default_db: String,
    clients: Mutex<HashMap<String, Arc<Mutex<Client>>>>,
}

pub fn err_text(e: &postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => {
            let mut s = format!("{}: {}", db.severity(), db.message());
            if let Some(d) = db.detail() {
                s.push_str(&format!("\n{d}"));
            }
            if let Some(h) = db.hint() {
                s.push_str(&tf!("\nSugerencia: {}", h));
            }
            s
        }
        None => e.to_string(),
    }
}

impl PgHub {
    fn open(&self, db: &str) -> Result<Client, String> {
        let mut c = self.base.clone();
        c.dbname(db);
        c.connect(NoTls)
            .map_err(|e| tf!("Error de conexión PostgreSQL ({}): {}", db, err_text(&e)))
    }

    /// A connection of its own (not shared with the rest of the app): for
    /// work that keeps session state, such as an open transaction or locks.
    pub fn dedicated(&self, db: Option<&str>) -> Result<Client, String> {
        self.open(db.filter(|d| !d.trim().is_empty()).unwrap_or(&self.default_db))
    }

    pub fn client(&self, db: Option<&str>) -> Result<Arc<Mutex<Client>>, String> {
        let db = db.filter(|d| !d.trim().is_empty()).unwrap_or(&self.default_db).to_string();
        let mut map = self.clients.lock().map_err(|_| tr("Conexión bloqueada").to_string())?;
        if let Some(c) = map.get(&db) {
            let closed = c.lock().map(|g| g.is_closed()).unwrap_or(true);
            if !closed {
                return Ok(c.clone());
            }
        }
        let c = Arc::new(Mutex::new(self.open(&db)?));
        map.insert(db, c.clone());
        Ok(c)
    }

    fn with<T>(&self, db: Option<&str>, f: impl FnOnce(&mut Client) -> Result<T, String>) -> Result<T, String> {
        let c = self.client(db)?;
        let mut g = c.lock().map_err(|_| tr("Conexión bloqueada").to_string())?;
        f(&mut g)
    }

    /// Closes the client of a database (needed before dropping or renaming it).
    pub fn forget(&self, db: &str) {
        if let Ok(mut map) = self.clients.lock() {
            map.remove(db);
        }
    }
}

/// Runs one query and returns column names and text values (None = NULL).
pub fn query(client: &mut Client, sql: &str) -> Result<(Vec<String>, Rows), String> {
    let msgs = client.simple_query(sql).map_err(|e| err_text(&e))?;
    let mut cols: Vec<String> = Vec::new();
    let mut rows: Rows = Vec::new();
    for m in msgs {
        match m {
            SimpleQueryMessage::RowDescription(desc) => {
                cols = desc.iter().map(|c| c.name().to_string()).collect();
                rows.clear();
            }
            SimpleQueryMessage::Row(r) => {
                if cols.is_empty() {
                    cols = r.columns().iter().map(|c| c.name().to_string()).collect();
                }
                rows.push((0..r.len()).map(|i| r.get(i).map(|s| s.to_string())).collect());
            }
            _ => {}
        }
    }
    Ok((cols, rows))
}

fn cell(rows: &Rows, r: usize, c: usize) -> String {
    rows.get(r).and_then(|x| x.get(c)).cloned().flatten().unwrap_or_default()
}

fn split_name(name: &str) -> (String, String) {
    match name.split_once('.') {
        Some((s, t)) if !s.is_empty() && !t.is_empty() => (s.to_string(), t.to_string()),
        _ => ("public".to_string(), name.to_string()),
    }
}

fn display_name(schema: &str, name: &str) -> String {
    if schema == "public" {
        name.to_string()
    } else {
        format!("{schema}.{name}")
    }
}

fn regclass(table: &str) -> String {
    format!("{}::regclass", D.lit(Some(&D.table("", table))))
}

pub fn connect(cfg: &ConnectionConfig, host: &str, port: u16) -> Result<(PgHub, String, Vec<String>), String> {
    let mut base = postgres::Config::new();
    base.host(if host.is_empty() { "localhost" } else { host })
        .port(port)
        .user(cfg.username.trim())
        .application_name("navicraft");
    if let Some(t) = cfg.connect_timeout() {
        base.connect_timeout(t);
    }
    if let Some(secs) = cfg.keepalive() {
        base.keepalives(true).keepalives_idle(Duration::from_secs(secs));
    }
    if let Some(t) = cfg.read_timeout() {
        // No socket read timeout in the client: the server cancels the statement.
        base.options(&format!("-c statement_timeout={}", t.as_millis()));
    }
    #[cfg(target_os = "linux")]
    if let Some(t) = cfg.write_timeout() {
        base.tcp_user_timeout(t);
    }
    if !cfg.password.is_empty() {
        base.password(cfg.password.as_str());
    }
    let wanted = cfg.initial_db.trim();
    let mut candidates: Vec<String> = Vec::new();
    for c in [wanted, "postgres", "template1", cfg.username.trim()] {
        if !c.is_empty() && !candidates.iter().any(|x| x == c) {
            candidates.push(c.to_string());
        }
    }
    let mut last_err = String::new();
    for db in candidates {
        let mut c = base.clone();
        c.dbname(&db);
        match c.connect(NoTls) {
            Ok(mut client) => {
                let (_, v) = query(&mut client, "SELECT version()")?;
                let version = cell(&v, 0, 0);
                let (_, list) = query(
                    &mut client,
                    "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY datname",
                )?;
                let dbs: Vec<String> = list.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect();
                let hub = PgHub {
                    base,
                    default_db: db.clone(),
                    clients: Mutex::new(HashMap::new()),
                };
                hub.clients.lock().unwrap().insert(db, Arc::new(Mutex::new(client)));
                return Ok((hub, version, apply_filter(dbs, &cfg.filter_databases)));
            }
            Err(e) => {
                last_err = err_text(&e);
                let missing_db = last_err.contains("does not exist") || last_err.contains("no existe");
                if !missing_db {
                    break;
                }
            }
        }
    }
    Err(tf!("Error de conexión PostgreSQL: {}", last_err))
}

fn apply_filter(all: Vec<String>, filter_csv: &str) -> Vec<String> {
    let filter: Vec<String> = filter_csv
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if filter.is_empty() {
        all
    } else {
        all.into_iter()
            .filter(|d| filter.iter().any(|f| d.to_ascii_lowercase().contains(f)))
            .collect()
    }
}

pub fn list_databases(hub: &PgHub, filter: &str) -> Result<Vec<String>, String> {
    hub.with(None, |c| {
        let (_, rows) = query(
            c,
            "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY datname",
        )?;
        Ok(apply_filter(
            rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect(),
            filter,
        ))
    })
}

pub fn fetch_database_objects(hub: &PgHub, db: &str) -> Result<DatabaseObjects, String> {
    hub.with(Some(db), |c| {
        let mut out = DatabaseObjects::default();
        let (_, rows) = query(
            c,
            "SELECT n.nspname, c.relname, c.relkind::text, GREATEST(c.reltuples, 0)::bigint, \
             pg_total_relation_size(c.oid), COALESCE(obj_description(c.oid, 'pg_class'), ''), \
             COALESCE(to_char(GREATEST(s.last_autoanalyze, s.last_analyze), 'YYYY-MM-DD HH24:MI:SS'), '') \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_stat_user_tables s ON s.relid = c.oid \
             WHERE c.relkind IN ('r','p','v','m') AND n.nspname NOT IN ('pg_catalog','information_schema') \
             AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
             ORDER BY n.nspname <> 'public', n.nspname, c.relname",
        )?;
        for i in 0..rows.len() {
            let kind = cell(&rows, i, 2);
            let summary = TableSummary {
                name: display_name(&cell(&rows, i, 0), &cell(&rows, i, 1)),
                auto_increment: None,
                update_time: cell(&rows, i, 6),
                data_length_bytes: cell(&rows, i, 4).parse().unwrap_or(0),
                engine: match kind.as_str() {
                    "p" => "particionada".into(),
                    "m" => "materializada".into(),
                    "v" => String::new(),
                    _ => "heap".into(),
                },
                rows: cell(&rows, i, 3).parse().unwrap_or(0),
                comment: cell(&rows, i, 5),
            };
            if kind == "v" || kind == "m" {
                out.views.push(summary);
            } else {
                out.tables.push(summary);
            }
        }
        if let Ok((_, rows)) = query(
            c,
            "SELECT n.nspname, p.proname, CASE p.prokind WHEN 'p' THEN 'PROCEDURE' ELSE 'FUNCTION' END, \
             pg_get_userbyid(p.proowner), COALESCE(format_type(p.prorettype, NULL), ''), \
             COALESCE(obj_description(p.oid, 'pg_proc'), '') \
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             LEFT JOIN pg_depend d ON d.objid = p.oid AND d.deptype = 'e' \
             WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND p.prokind IN ('f','p') \
             AND d.objid IS NULL ORDER BY n.nspname <> 'public', 1, 2",
        ) {
            for i in 0..rows.len() {
                out.routines.push(RoutineSummary {
                    name: display_name(&cell(&rows, i, 0), &cell(&rows, i, 1)),
                    routine_type: cell(&rows, i, 2),
                    definer: cell(&rows, i, 3),
                    last_altered: String::new(),
                    data_type: cell(&rows, i, 4),
                    comment: cell(&rows, i, 5),
                });
            }
        }
        if let Ok((_, rows)) = query(
            c,
            "SELECT rolname, CASE WHEN rolcanlogin THEN 'login' ELSE 'rol' END, \
             CASE WHEN rolsuper THEN 'superusuario' ELSE '' END, '' \
             FROM pg_roles WHERE rolname NOT LIKE 'pg\\_%' ORDER BY 1",
        ) {
            for i in 0..rows.len() {
                out.users.push(UserSummary {
                    user: cell(&rows, i, 0),
                    host: cell(&rows, i, 1),
                    plugin: cell(&rows, i, 2),
                    account_locked: cell(&rows, i, 3),
                });
            }
        }
        Ok(out)
    })
}

fn primary_key(c: &mut Client, table: &str) -> Vec<String> {
    let sql = format!(
        "SELECT a.attname FROM pg_index i JOIN pg_attribute a ON a.attrelid = i.indrelid \
         AND a.attnum = ANY(i.indkey) WHERE i.indrelid = {} AND i.indisprimary \
         ORDER BY array_position(i.indkey::int2[], a.attnum)",
        regclass(table)
    );
    query(c, &sql)
        .map(|(_, r)| r.into_iter().filter_map(|x| x.into_iter().next().flatten()).collect())
        .unwrap_or_default()
}

pub fn fetch_table_rows(
    hub: &PgHub,
    db: &str,
    table: &str,
    where_clause: &str,
    order_by: &str,
    limit: u64,
    offset: u64,
) -> Result<TableDataPage, String> {
    hub.with(Some(db), |c| {
        let fq = D.table(db, table);
        let w = if where_clause.trim().is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_clause.trim())
        };
        let o = if order_by.trim().is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", order_by.trim())
        };
        let (_, cnt) = query(c, &format!("SELECT COUNT(*) FROM {fq}{w}"))
            .map_err(|e| tf!("Error contando filas: {}", e))?;
        let total_rows = cell(&cnt, 0, 0).parse().unwrap_or(0);
        let pk = primary_key(c, table);
        // limit 0: every row (no LIMIT).
        let page = if limit == 0 { String::new() } else { format!(" LIMIT {limit} OFFSET {offset}") };
        let (columns, rows) = query(c, &format!("SELECT * FROM {fq}{w}{o}{page}"))
            .map_err(|e| tf!("Error leyendo filas: {}", e))?;
        let pk_cols = pk.iter().filter_map(|n| columns.iter().position(|c| c == n)).collect();
        let readonly = vec![false; columns.len()];
        Ok(TableDataPage {
            columns,
            rows,
            pk_cols,
            readonly,
            total_rows,
        })
    })
}

pub fn fetch_table_design(hub: &PgHub, db: &str, table: &str) -> Result<TableDesignData, String> {
    hub.with(Some(db), |c| {
        let rc = regclass(table);
        let (_, rows) = query(
            c,
            &format!(
                "SELECT a.attname, format_type(a.atttypid, a.atttypmod), COALESCE(co.collname, ''), \
                 CASE WHEN a.attnotnull THEN 'NO' ELSE 'YES' END, \
                 COALESCE(pg_get_expr(d.adbin, d.adrelid), ''), a.attidentity::text, \
                 COALESCE(col_description(a.attrelid, a.attnum), ''), a.attgenerated::text \
                 FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                 LEFT JOIN pg_collation co ON co.oid = a.attcollation AND a.attcollation <> 0 \
                 AND co.collname <> 'default' \
                 WHERE a.attrelid = {rc} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
            ),
        )
        .map_err(|e| tf!("Error leyendo columnas: {}", e))?;
        let pk = primary_key(c, table);
        let mut columns = Vec::new();
        for i in 0..rows.len() {
            let name = cell(&rows, i, 0);
            let mut default_val = cell(&rows, i, 4);
            let identity = cell(&rows, i, 5);
            let generated = cell(&rows, i, 7);
            let mut col_type = cell(&rows, i, 1);
            let mut extra = String::new();
            if !identity.trim().is_empty() || default_val.starts_with("nextval(") {
                extra = "auto_increment".into();
                default_val.clear();
            } else if !generated.trim().is_empty() {
                extra = format!("GENERATED ALWAYS AS ({default_val}) STORED");
                default_val.clear();
            } else if default_val.contains('(') || default_val.contains("::") {
                // expressions are kept literally
                extra = "DEFAULT_GENERATED".into();
            }
            if col_type == "character varying" {
                col_type = "varchar".into();
            }
            columns.push(ColumnMeta {
                key: if pk.contains(&name) { "PRI".into() } else { String::new() },
                name,
                col_type,
                collation: cell(&rows, i, 2),
                nullable: cell(&rows, i, 3),
                default_val,
                extra,
                comment: cell(&rows, i, 6),
            });
        }
        let (_, irows) = query(
            c,
            &format!(
                "SELECT ic.relname, (NOT i.indisunique)::text, k.n, a.attname, am.amname, i.indisprimary::text, \
                 pg_get_indexdef(i.indexrelid) \
                 FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid JOIN pg_am am ON am.oid = ic.relam \
                 CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, n) \
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
                 WHERE i.indrelid = {rc} ORDER BY ic.relname, k.n"
            ),
        )
        .unwrap_or_default();
        let mut indexes = Vec::new();
        let mut index_defs: Vec<String> = Vec::new();
        for i in 0..irows.len() {
            let primary = cell(&irows, i, 5) == "true";
            let real = cell(&irows, i, 0);
            if !primary {
                let def = cell(&irows, i, 6);
                if !index_defs.contains(&def) {
                    index_defs.push(def);
                }
            }
            indexes.push(IndexMeta {
                non_unique: cell(&irows, i, 1) == "true",
                key_name: if primary { "PRIMARY".into() } else { real.clone() },
                seq_in_index: cell(&irows, i, 2).parse().unwrap_or(1),
                column_name: cell(&irows, i, 3),
                index_type: cell(&irows, i, 4).to_ascii_uppercase(),
                comment: if primary { real } else { String::new() },
            });
        }
        let (_, cons) = query(
            c,
            &format!(
                "SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint \
                 WHERE conrelid = {rc} AND contype IN ('f','c') ORDER BY conname"
            ),
        )
        .unwrap_or_default();

        let fq = D.table(db, table);
        let mut defs: Vec<String> = columns
            .iter()
            .map(|col| {
                let mut s = format!("{} {}", D.q(&col.name), col.col_type);
                if col.extra == "auto_increment" {
                    s.push_str(" GENERATED BY DEFAULT AS IDENTITY");
                }
                if col.nullable == "NO" {
                    s.push_str(" NOT NULL");
                }
                if !col.default_val.is_empty() {
                    s.push_str(&format!(" DEFAULT {}", col.default_val));
                }
                if col.extra.starts_with("GENERATED") {
                    s.push_str(&format!(" {}", col.extra));
                }
                s
            })
            .collect();
        if !pk.is_empty() {
            defs.push(format!(
                "PRIMARY KEY ({})",
                pk.iter().map(|p| D.q(p)).collect::<Vec<_>>().join(", ")
            ));
        }
        for i in 0..cons.len() {
            defs.push(format!("CONSTRAINT {} {}", D.q(&cell(&cons, i, 0)), cell(&cons, i, 1)));
        }
        let mut create_ddl = format!("CREATE TABLE {fq} (\n  {}\n);", defs.join(",\n  "));
        for d in index_defs {
            create_ddl.push_str(&format!("\n{d};"));
        }
        for col in &columns {
            if !col.comment.is_empty() {
                create_ddl.push_str(&format!(
                    "\nCOMMENT ON COLUMN {fq}.{} IS {};",
                    D.q(&col.name),
                    D.lit(Some(&col.comment))
                ));
            }
        }
        Ok(TableDesignData {
            columns,
            indexes,
            create_ddl,
            ..Default::default()
        })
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

pub fn execute_sql(hub: &PgHub, db: Option<&str>, sql: &str, read_only: bool) -> QueryResult {
    let start = Instant::now();
    if sql.trim().is_empty() {
        return qr_err(start, tr("No hay sentencias SQL para ejecutar.").into());
    }
    let client = match hub.client(db) {
        Ok(c) => c,
        Err(e) => return qr_err(start, e),
    };
    let mut c = match client.lock() {
        Ok(g) => g,
        Err(_) => return qr_err(start, tr("Conexión bloqueada").into()),
    };
    // Read-only connection: every transaction of the session is read only
    // while the script runs, so the server refuses any change.
    if read_only {
        if let Err(e) = c.simple_query("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY") {
            return qr_err(start, tf!("Error SQL: {}", err_text(&e)));
        }
    }
    let run = c.simple_query(sql);
    if read_only {
        // A transaction left open (or aborted) by the script is undone first.
        let _ = c.simple_query("ROLLBACK");
        let _ = c.simple_query("SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE");
    }
    let msgs = match run {
        Ok(m) => m,
        Err(e) => return qr_err(start, tf!("Error SQL: {}", err_text(&e))),
    };
    let mut last_cols: Vec<String> = Vec::new();
    let mut last_rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut cur_cols: Option<Vec<String>> = None;
    let mut cur_rows: Vec<Vec<Option<String>>> = Vec::new();
    let (mut affected, mut count) = (0u64, 0usize);
    for m in msgs {
        match m {
            SimpleQueryMessage::RowDescription(d) => {
                cur_cols = Some(d.iter().map(|x| x.name().to_string()).collect());
                cur_rows.clear();
            }
            SimpleQueryMessage::Row(r) => {
                if cur_cols.is_none() {
                    cur_cols = Some(r.columns().iter().map(|x| x.name().to_string()).collect());
                }
                cur_rows.push((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect());
            }
            SimpleQueryMessage::CommandComplete(n) => {
                count += 1;
                match cur_cols.take() {
                    Some(cols) => {
                        last_cols = cols;
                        last_rows = std::mem::take(&mut cur_rows);
                    }
                    None => affected += n,
                }
            }
            _ => {}
        }
    }
    let elapsed_ms = start.elapsed().as_millis();
    let message = if !last_cols.is_empty() {
        tf!("OK · {} fila(s) · {} sentencia(s) · {} ms", last_rows.len(), count, elapsed_ms)
    } else {
        tf!("OK · {} fila(s) afectada(s) · {} sentencia(s) · {} ms", affected, count, elapsed_ms)
    };
    QueryResult {
        columns: last_cols,
        rows: last_rows,
        affected_rows: affected,
        elapsed_ms,
        message,
        is_error: false,
    }
}

pub fn run_statements(hub: &PgHub, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    hub.with(db, |c| {
        for st in stmts {
            c.batch_execute(st).map_err(|e| format!("{}\n\nSQL: {}", err_text(&e), crate::db::sql_excerpt(st)))?;
        }
        Ok(())
    })
}

/// Runs statements inside one transaction (all or nothing).
pub fn run_in_transaction(hub: &PgHub, db: Option<&str>, stmts: &[String]) -> Result<(), String> {
    hub.with(db, |c| {
        let mut tx = c.transaction().map_err(|e| err_text(&e))?;
        for st in stmts {
            tx.batch_execute(st).map_err(|e| format!("{}\n\nSQL: {}", err_text(&e), crate::db::sql_excerpt(st)))?;
        }
        tx.commit().map_err(|e| err_text(&e))
    })
}

pub fn query_rows(hub: &PgHub, db: Option<&str>, sql: &str) -> Result<(Vec<String>, Rows), String> {
    hub.with(db, |c| query(c, sql))
}

pub fn database_charset(hub: &PgHub, db: &str) -> Result<(String, String), String> {
    hub.with(None, |c| {
        let (_, r) = query(
            c,
            &format!(
                "SELECT pg_encoding_to_char(encoding), datcollate FROM pg_database WHERE datname = {}",
                D.lit(Some(db))
            ),
        )?;
        if r.is_empty() {
            return Err(tf!("No se encontró la base de datos \"{}\"", db));
        }
        Ok((cell(&r, 0, 0), cell(&r, 0, 1)))
    })
}

pub fn apply_row_changes(hub: &PgHub, db: &str, table: &str, ops: Vec<RowOp>) -> Result<String, String> {
    let fq = D.table(db, table);
    let where_of = |key: &[(String, Option<String>)]| -> String {
        let cond: Vec<String> = key
            .iter()
            .map(|(c, v)| format!("{} IS NOT DISTINCT FROM {}", D.q(c), D.lit(v.as_deref())))
            .collect();
        format!("ctid = (SELECT ctid FROM {} WHERE {} LIMIT 1)", fq, cond.join(" AND "))
    };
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
                    stmts.push(format!("INSERT INTO {fq} ({}) VALUES ({})", cols.join(", "), v.join(", ")));
                }
                n_ins += 1;
            }
            RowOp::Update { set, key } => {
                if set.is_empty() {
                    continue;
                }
                let sets: Vec<String> = set
                    .iter()
                    .map(|(c, v)| format!("{} = {}", D.q(c), D.lit(v.as_deref())))
                    .collect();
                stmts.push(format!("UPDATE {fq} SET {} WHERE {}", sets.join(", "), where_of(&key)));
                n_upd += 1;
            }
            RowOp::Remove { key } => {
                stmts.push(format!("DELETE FROM {fq} WHERE {}", where_of(&key)));
                n_rem += 1;
            }
        }
    }
    run_in_transaction(hub, Some(db), &stmts)?;
    Ok(tf!("Cambios guardados en \"{}\": {} insertado(s), {} actualizado(s), {} eliminado(s).", table, n_ins, n_upd, n_rem))
}

pub fn fetch_object_ddl(hub: &PgHub, db: &str, kind: &str, name: &str) -> Result<String, String> {
    let (schema, obj) = split_name(name);
    hub.with(Some(db), |c| match kind {
        "VIEW" => {
            let (_, r) = query(c, &format!("SELECT pg_get_viewdef({}, true)", regclass(name)))?;
            let body = cell(&r, 0, 0);
            Ok(format!(
                "CREATE OR REPLACE VIEW {} AS\n{}",
                D.table(db, name),
                body.trim_end().trim_end_matches(';')
            ))
        }
        "FUNCTION" | "PROCEDURE" => {
            let (_, r) = query(
                c,
                &format!(
                    "SELECT pg_get_functiondef(p.oid) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                     WHERE n.nspname = {} AND p.proname = {} LIMIT 1",
                    D.lit(Some(&schema)),
                    D.lit(Some(&obj))
                ),
            )?;
            let ddl = cell(&r, 0, 0);
            if ddl.is_empty() {
                Err(tf!("No se encontró \"{}\"", name))
            } else {
                Ok(ddl)
            }
        }
        _ => Err(tr("PostgreSQL no tiene eventos programados.").into()),
    })
}

fn read_ident(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut it = rest.char_indices().peekable();
        while let Some((i, ch)) = it.next() {
            if ch == '"' {
                if let Some((_, '"')) = it.peek() {
                    out.push('"');
                    it.next();
                    continue;
                }
                return Some((out, &rest[i + 1..]));
            }
            out.push(ch);
        }
        None
    } else {
        let end = s
            .find(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$'))
            .unwrap_or(s.len());
        if end == 0 {
            None
        } else {
            Some((s[..end].to_ascii_lowercase(), &s[end..]))
        }
    }
}

/// Name declared in a CREATE VIEW / FUNCTION / PROCEDURE statement ("schema.name" outside public).
pub fn parse_object_name(ddl: &str, kind: &str) -> Option<String> {
    let upper = ddl.to_ascii_uppercase();
    let key = format!("{kind} ");
    let mut from = 0;
    let pos = loop {
        let p = upper[from..].find(&key)? + from;
        if p == 0 || !upper.as_bytes()[p - 1].is_ascii_alphanumeric() {
            break p;
        }
        from = p + key.len();
    };
    let mut rest = &ddl[pos + key.len()..];
    if rest.trim_start().to_ascii_uppercase().starts_with("IF NOT EXISTS") {
        rest = &rest.trim_start()["IF NOT EXISTS".len()..];
    }
    let (first, after) = read_ident(rest)?;
    if let Some(after_dot) = after.strip_prefix('.') {
        let (second, _) = read_ident(after_dot)?;
        return Some(display_name(&first, &second));
    }
    Some(first)
}

pub fn replace_object(
    hub: &PgHub,
    db: &str,
    kind: &str,
    orig_name: Option<&str>,
    _orig_ddl: &str,
    new_ddl: &str,
) -> Result<String, String> {
    let new_name = parse_object_name(new_ddl, kind)
        .ok_or_else(|| tf!("No se encontró el nombre en la sentencia CREATE {}.", kind))?;
    let mut stmts = Vec::new();
    if let Some(o) = orig_name {
        stmts.push(format!("DROP {kind} IF EXISTS {}", D.table(db, o)));
    }
    stmts.push(new_ddl.to_string());
    run_in_transaction(hub, Some(db), &stmts)?;
    Ok(new_name)
}

/// One table as the dump writes it.
struct DumpTable {
    /// "schema"."table"
    fq: String,
    create: String,
    /// Sequences of serial columns, created before the table.
    sequences: Vec<String>,
    /// After the data: foreign keys, OWNED BY, setval, indexes, comments.
    after_data: Vec<String>,
    fks: Vec<String>,
    /// (column list, SELECT list) for the data.
    cols: Vec<String>,
    reads: Vec<String>,
    overriding: bool,
    order: String,
}

/// Reads what the dump needs of a table, with every name schema-qualified
/// (search_path = pg_catalog while reading, as pg_dump does).
fn dump_table(c: &mut Client, table: &str) -> Result<DumpTable, String> {
    let rc = regclass(table);
    let (schema, name) = split_name(table);
    let fq = format!("{}.{}", D.q(&schema), D.q(&name));
    let (_, sp) = query(c, "SELECT pg_catalog.current_setting('search_path')")?;
    let saved = cell(&sp, 0, 0);
    query(c, "SELECT pg_catalog.set_config('search_path', 'pg_catalog', false)")?;
    let res = (|| -> Result<DumpTable, String> {
        let (_, cols) = query(
            c,
            &format!(
                "SELECT a.attname, format_type(a.atttypid, a.atttypmod), \
                 CASE WHEN a.attcollation <> 0 AND co.collname <> 'default' THEN quote_ident(cn.nspname) || '.' || quote_ident(co.collname) ELSE '' END, \
                 a.attnotnull::text, COALESCE(pg_get_expr(d.adbin, d.adrelid), ''), a.attidentity::text, a.attgenerated::text, \
                 COALESCE(pg_get_serial_sequence({lit}, a.attname), ''), t.typname, COALESCE(col_description(a.attrelid, a.attnum), '') \
                 FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid \
                 LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                 LEFT JOIN pg_collation co ON co.oid = a.attcollation LEFT JOIN pg_namespace cn ON cn.oid = co.collnamespace \
                 WHERE a.attrelid = {rc} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
                lit = D.lit(Some(&fq))
            ),
        )?;
        let mut defs = Vec::new();
        let mut sequences = Vec::new();
        let mut after_data = Vec::new();
        let mut sel_cols = Vec::new();
        let mut reads = Vec::new();
        let mut overriding = false;
        for i in 0..cols.len() {
            let col = cell(&cols, i, 0);
            let q = D.q(&col);
            let (ty, coll, notnull, default) = (cell(&cols, i, 1), cell(&cols, i, 2), cell(&cols, i, 3) == "true", cell(&cols, i, 4));
            let (identity, generated, seq, typname) = (cell(&cols, i, 5), cell(&cols, i, 6), cell(&cols, i, 7), cell(&cols, i, 8));
            let mut def = format!("{q} {ty}");
            if !coll.is_empty() {
                def.push_str(&format!(" COLLATE {coll}"));
            }
            if generated == "s" {
                def.push_str(&format!(" GENERATED ALWAYS AS ({default}) STORED"));
            } else {
                match identity.as_str() {
                    "a" => {
                        def.push_str(" GENERATED ALWAYS AS IDENTITY");
                        overriding = true;
                    }
                    "d" => def.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
                    _ => {
                        if !default.is_empty() {
                            def.push_str(&format!(" DEFAULT {default}"));
                        }
                    }
                }
            }
            if notnull {
                def.push_str(" NOT NULL");
            }
            defs.push(def);
            if !seq.is_empty() {
                // serial: its sequence exists before the table and belongs to the column.
                if identity.is_empty() {
                    sequences.push(format!("CREATE SEQUENCE IF NOT EXISTS {seq};"));
                    after_data.push(format!("ALTER SEQUENCE {seq} OWNED BY {fq}.{q};"));
                }
                after_data.push(format!(
                    "SELECT pg_catalog.setval({}, COALESCE((SELECT max({q}) FROM {fq}), 1), (SELECT max({q}) FROM {fq}) IS NOT NULL);",
                    D.lit(Some(&seq))
                ));
            }
            let comment = cell(&cols, i, 9);
            if !comment.is_empty() {
                after_data.push(format!("COMMENT ON COLUMN {fq}.{q} IS {};", D.lit(Some(&comment))));
            }
            if generated == "s" {
                continue;
            }
            sel_cols.push(q.clone());
            // money is written by locale ($1,234.50): as a plain number it loads anywhere.
            reads.push(if typname == "money" { format!("{q}::numeric::text") } else { format!("{q}::text") });
        }
        let (_, cons) = query(
            c,
            &format!(
                "SELECT conname, contype::text, pg_get_constraintdef(oid) FROM pg_constraint \
                 WHERE conrelid = {rc} ORDER BY contype <> 'p', conname"
            ),
        )?;
        let mut fks = Vec::new();
        for i in 0..cons.len() {
            let (n, kind, cdef) = (cell(&cons, i, 0), cell(&cons, i, 1), cell(&cons, i, 2));
            let line = format!("CONSTRAINT {} {cdef}", D.q(&n));
            if kind == "f" {
                fks.push(format!("ALTER TABLE {fq} ADD {line};"));
            } else if kind != "n" {
                defs.push(line);
            }
        }
        // Indexes not created by a constraint.
        let (_, idx) = query(
            c,
            &format!(
                "SELECT pg_get_indexdef(i.indexrelid) FROM pg_index i \
                 WHERE i.indrelid = {rc} AND NOT EXISTS (SELECT 1 FROM pg_constraint k WHERE k.conindid = i.indexrelid) \
                 ORDER BY i.indexrelid"
            ),
        )?;
        for i in 0..idx.len() {
            after_data.push(format!("{};", cell(&idx, i, 0)));
        }
        let (_, tc) = query(c, &format!("SELECT COALESCE(obj_description({rc}, 'pg_class'), '')"))?;
        let tcomment = cell(&tc, 0, 0);
        if !tcomment.is_empty() {
            after_data.push(format!("COMMENT ON TABLE {fq} IS {};", D.lit(Some(&tcomment))));
        }
        let pk = primary_key(c, table);
        let order = if pk.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", pk.iter().map(|k| D.q(k)).collect::<Vec<_>>().join(", "))
        };
        Ok(DumpTable {
            create: format!("CREATE TABLE {fq} (\n  {}\n);", defs.join(",\n  ")),
            fq: fq.clone(),
            sequences,
            after_data,
            fks,
            cols: sel_cols,
            reads,
            overriding,
            order,
        })
    })();
    let _ = query(c, &format!("SELECT pg_catalog.set_config('search_path', {}, false)", D.lit(Some(&saved))));
    res
}

/// SQL dump that PostgreSQL loads again (psql or navicraft), on an empty
/// database or over the same tables: schemas created when missing, foreign
/// keys dropped first and added after the data, sequences moved past the
/// loaded ids, identity columns kept as they are.
pub fn dump_sql(
    hub: &PgHub,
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
    let dumps: Vec<DumpTable> = hub.with(Some(db), |c| tables.iter().map(|t| dump_table(c, t)).collect())?;
    if with_data {
        for t in &tables {
            let (_, r) = query_rows(hub, Some(db), &format!("SELECT COUNT(*) FROM {}", D.table(db, t)))?;
            p.total.fetch_add(cell(&r, 0, 0).parse().unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
        }
    }
    let file = std::fs::File::create(out_path).map_err(|e| tf!("No se pudo crear {}: {}", out_path.display(), e))?;
    let mut f = std::io::BufWriter::new(file);
    let werr = |e: std::io::Error| tf!("Error escribiendo el volcado: {}", e);
    let mut head = String::new();
    head.push_str(&tf!("-- Volcado SQL de \"{}\" generado por navicraft", db));
    head.push_str("\nSET client_encoding = 'UTF8';\nSET standard_conforming_strings = on;\n\n");
    let mut schemas: Vec<String> = tables.iter().map(|t| split_name(t).0).filter(|s| s != "public").collect();
    schemas.dedup();
    for s in &schemas {
        head.push_str(&format!("CREATE SCHEMA IF NOT EXISTS {};\n", D.q(s)));
    }
    if !dumps.is_empty() {
        // Keys that point at the dumped tables go first, so they drop in any order.
        let list: Vec<String> = dumps.iter().map(|d| D.lit(Some(&d.fq))).collect();
        head.push_str(&format!(
            "DO $navicraft$\nDECLARE r record;\nBEGIN\n  FOR r IN SELECT conrelid::regclass AS t, conname FROM pg_catalog.pg_constraint\n    \
             WHERE contype = 'f' AND confrelid IN (SELECT pg_catalog.to_regclass(x) FROM unnest(ARRAY[{}]) AS x)\n  LOOP\n    \
             EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', r.t, r.conname);\n  END LOOP;\nEND\n$navicraft$;\n",
            list.join(", ")
        ));
        for d in &dumps {
            head.push_str(&format!("DROP TABLE IF EXISTS {};\n", d.fq));
        }
        head.push('\n');
    }
    f.write_all(head.as_bytes()).map_err(werr)?;
    let mut row_count = 0usize;
    for (d, t) in dumps.iter().zip(&tables) {
        p.log(tf!("[DMP] {}: transfiriendo registros", t));
        for sq in &d.sequences {
            writeln!(f, "{sq}").map_err(werr)?;
        }
        writeln!(f, "{}\n", d.create).map_err(werr)?;
        if !with_data || d.cols.is_empty() {
            continue;
        }
        let verb = format!(
            "INSERT INTO {} ({}){} VALUES",
            d.fq,
            d.cols.join(", "),
            if d.overriding { " OVERRIDING SYSTEM VALUE" } else { "" }
        );
        let mut offset = 0u64;
        loop {
            let sql = format!("SELECT {} FROM {}{} LIMIT 5000 OFFSET {offset}", d.reads.join(", "), d.fq, d.order);
            let (_, rows) = query_rows(hub, Some(db), &sql)?;
            for chunk in rows.chunks(100) {
                let vals: Vec<String> = chunk
                    .iter()
                    .map(|r| format!("({})", r.iter().map(|v| D.lit(v.as_deref())).collect::<Vec<_>>().join(", ")))
                    .collect();
                writeln!(f, "{verb}\n  {};", vals.join(",\n  ")).map_err(werr)?;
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
        writeln!(f).map_err(werr)?;
    }
    for d in &dumps {
        for line in d.after_data.iter().chain(&d.fks) {
            writeln!(f, "{line}").map_err(werr)?;
        }
    }
    f.flush().map_err(werr)?;
    Ok(if with_data {
        tf!("Volcado de {} tabla(s) y {} fila(s) guardado en {}", tables.len(), row_count, out_path.display())
    } else {
        tf!("Volcado de estructura de {} tabla(s) guardado en {}", tables.len(), out_path.display())
    })
}

pub fn base_tables(hub: &PgHub, db: &str) -> Result<Vec<String>, String> {
    let (_, rows) = query_rows(
        hub,
        Some(db),
        "SELECT n.nspname, c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relkind IN ('r','p') AND n.nspname NOT IN ('pg_catalog','information_schema') \
         AND n.nspname NOT LIKE 'pg_toast%' ORDER BY n.nspname <> 'public', 1, 2",
    )?;
    Ok((0..rows.len()).map(|i| display_name(&cell(&rows, i, 0), &cell(&rows, i, 1))).collect())
}

#[cfg(test)]
mod live_tests {
    use crate::db;
    use crate::models::{ConnectionConfig, DbEngine};

    /// Dump and reload against a real server:
    /// `NAVICRAFT_TEST_PG=host:port:user:password cargo test pg_dump_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pg_dump_live() {
        let Ok(spec) = std::env::var("NAVICRAFT_TEST_PG") else { return };
        let mut it = spec.splitn(4, ':');
        let (host, port, user, pass) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let cfg = ConnectionConfig {
            engine: DbEngine::Postgres,
            host: host.into(),
            port: port.parse().unwrap(),
            username: user.into(),
            password: pass.into(),
            initial_db: "postgres".into(),
            ..ConnectionConfig::default()
        };
        let (conn, _) = db::connect_and_list_databases(&cfg).expect("connect");
        let b = &conn.pool;
        for d in ["navi_src", "navi_dst"] {
            let _ = db::run_statements(b, None, &[format!("DROP DATABASE IF EXISTS {d} WITH (FORCE)")]);
            db::run_statements(b, None, &[format!("CREATE DATABASE {d}")]).expect("create db");
        }
        let script = "CREATE SCHEMA ventas;
            CREATE TABLE public.cliente (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, nombre text NOT NULL, alta timestamptz, saldo numeric(10,2) CHECK (saldo >= 0), foto bytea, activo boolean DEFAULT true, tags text[], datos jsonb);
            CREATE TABLE public.serie (id serial PRIMARY KEY, n int);
            CREATE TABLE ventas.pedido (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, cliente_id int NOT NULL REFERENCES public.cliente(id), total money);
            CREATE TABLE public.auto_ref (id int PRIMARY KEY, padre int REFERENCES public.auto_ref(id));
            INSERT INTO public.cliente (nombre, alta, saldo, foto, tags, datos) VALUES ('Ana ñandú', '2026-01-02 03:04:05+00', 10.5, '\\x00ff10ab', ARRAY['a','b c'], '{\"k\": \"v''q\"}'), ('O''Brien; DROP', NULL, NULL, NULL, NULL, NULL);
            INSERT INTO public.serie (n) VALUES (1), (2), (3);
            INSERT INTO ventas.pedido (cliente_id, total) VALUES (1, 99.95), (2, 5);
            INSERT INTO public.auto_ref VALUES (1, NULL), (2, 1);";
        let r = db::execute_sql(b, Some("navi_src"), script);
        assert!(!r.is_error, "{}", r.message);
        let check = "SELECT c.id, c.nombre, c.alta::text, c.saldo::text, encode(c.foto, 'hex'), c.activo::text, c.tags::text, c.datos::text, \
                     (SELECT string_agg(p.id || ':' || p.total::text, ',' ORDER BY p.id) FROM ventas.pedido p WHERE p.cliente_id = c.id) \
                     FROM public.cliente c ORDER BY c.id";
        let before = db::query_rows(b, Some("navi_src"), check).unwrap().1;
        println!("before: {before:?}");
        let out = std::env::temp_dir().join("navi_pg_dump.sql");
        println!("dump: {:?}", db::dump_sql(b, "navi_src", None, true, &out, &Default::default(), &Default::default(), &Default::default()));
        let dump = std::fs::read_to_string(&out).unwrap();
        println!("{dump}");
        for pass in 1..=2 {
            let r = db::execute_sql(b, Some("navi_dst"), &dump);
            println!("reload {pass}: err={} {}", r.is_error, r.message);
        }
        println!("after: {:?}", db::query_rows(b, Some("navi_dst"), check).map(|r| r.1));
        println!(
            "next ids: {:?}",
            db::query_rows(
                b,
                Some("navi_dst"),
                "INSERT INTO public.cliente (nombre) VALUES ('nuevo') RETURNING id"
            )
            .map(|r| r.1)
        );
        println!("serie next: {:?}", db::query_rows(b, Some("navi_dst"), "INSERT INTO public.serie (n) VALUES (9) RETURNING id").map(|r| r.1));
        println!("fks: {:?}", db::query_rows(b, Some("navi_dst"), "SELECT conrelid::regclass::text, conname FROM pg_constraint WHERE contype = 'f' ORDER BY 1").map(|r| r.1));
        let _ = std::fs::remove_file(&out);
        db::forget_db(b, "navi_src");
        db::forget_db(b, "navi_dst");
        for d in ["navi_src", "navi_dst"] {
            let _ = db::run_statements(b, None, &[format!("DROP DATABASE IF EXISTS {d} WITH (FORCE)")]);
        }
    }
}
