//! Copies tables (structure and/or rows) between databases and servers,
//! translating column types between MySQL/MariaDB and PostgreSQL.

use crate::db::{self, Backend, Dialect};
use crate::models::{ColumnMeta, TableDesignData};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum NameCase {
    Keep,
    Lower,
    Upper,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TransferOptions {
    pub create_tables: bool,
    pub include_indexes: bool,
    pub include_auto_increment: bool,
    pub include_defaults: bool,
    pub include_engine: bool,
    pub include_charset: bool,
    pub name_case: NameCase,
    pub create_records: bool,
    pub use_transaction: bool,
    pub complete_inserts: bool,
    pub extended_inserts: bool,
    pub rows_per_insert: usize,
    pub continue_on_error: bool,
    pub create_target_db: bool,
    pub use_show_create: bool,
    pub drop_target_first: bool,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            create_tables: true,
            include_indexes: true,
            include_auto_increment: true,
            include_defaults: true,
            include_engine: true,
            include_charset: true,
            name_case: NameCase::Keep,
            create_records: true,
            use_transaction: true,
            complete_inserts: true,
            extended_inserts: true,
            rows_per_insert: 200,
            continue_on_error: false,
            create_target_db: false,
            use_show_create: true,
            drop_target_first: false,
        }
    }
}

/// One table to copy: source name and name in the target.
#[derive(Clone, Debug)]
pub struct TablePair {
    pub source: String,
    pub target: String,
}

pub struct TransferJob {
    pub src: Backend,
    pub src_db: String,
    pub dst: Backend,
    pub dst_db: String,
    pub tables: Vec<TablePair>,
    pub opts: TransferOptions,
    /// Set from the dialog ("Cancelar") to stop between two batches.
    pub cancel: Arc<AtomicBool>,
}

/// Message of a transfer stopped with "Cancelar".
pub const CANCELLED: &str = "Transferencia cancelada por el usuario.";

impl TransferJob {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Conv {
    Plain,
    NumRaw,
    BoolToInt,
    HexToMy,
    HexToPg,
    ByteaToMy,
    StripTz,
    ZeroDateNull,
}

struct ColPlan {
    select: String,
    target: String,
    conv: Conv,
}

fn base_and_args(t: &str) -> (String, String) {
    let lc = t.trim().to_ascii_lowercase();
    match lc.find('(') {
        Some(p) => {
            let end = lc[p..].find(')').map(|e| p + e).unwrap_or(lc.len());
            (lc[..p].trim().to_string(), lc[p + 1..end].trim().to_string())
        }
        None => (
            lc.split_whitespace().next().unwrap_or("").to_string(),
            String::new(),
        ),
    }
}

fn is_my_binary(t: &str) -> bool {
    let (b, _) = base_and_args(t);
    matches!(
        b.as_str(),
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "geometry" | "point"
            | "linestring" | "polygon"
    )
}

fn map_my_to_pg(t: &str, auto_inc: bool) -> String {
    let lc = t.to_ascii_lowercase();
    let unsigned = lc.contains("unsigned");
    let (b, args) = base_and_args(t);
    let with_args = |name: &str| {
        if args.is_empty() {
            name.to_string()
        } else {
            format!("{name}({args})")
        }
    };
    let ty = match b.as_str() {
        "tinyint" | "smallint" => {
            if unsigned && b == "smallint" {
                "integer".into()
            } else {
                "smallint".into()
            }
        }
        "mediumint" => "integer".into(),
        "int" | "integer" => if unsigned { "bigint" } else { "integer" }.into(),
        "bigint" => {
            if unsigned && !auto_inc {
                "numeric(20,0)".into()
            } else {
                "bigint".into()
            }
        }
        "decimal" | "numeric" | "dec" | "fixed" => with_args("numeric"),
        "float" => "real".into(),
        "double" | "real" => "double precision".into(),
        "bit" => "bigint".into(),
        "char" => with_args("char"),
        "varchar" => with_args("varchar"),
        "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set" | "long" => "text".into(),
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => "bytea".into(),
        "date" => "date".into(),
        "datetime" | "timestamp" => with_args("timestamp"),
        "time" => with_args("time"),
        "year" => "smallint".into(),
        "json" => "json".into(),
        "uuid" => "uuid".into(),
        "inet4" | "inet6" => "inet".into(),
        _ => "text".into(),
    };
    if auto_inc && matches!(ty.as_str(), "smallint" | "integer" | "bigint") {
        format!("{ty} GENERATED BY DEFAULT AS IDENTITY")
    } else {
        ty
    }
}

fn map_pg_to_my(t: &str, auto_inc: bool, keyed: bool) -> String {
    let lc = t.trim().to_ascii_lowercase();
    if lc.ends_with("[]") {
        return "longtext".into();
    }
    let (b, args) = base_and_args(&lc);
    let full_base = lc.split('(').next().unwrap_or("").trim().to_string();
    let text_like = || if keyed { "varchar(255)".to_string() } else { "longtext".to_string() };
    let ty = if full_base.starts_with("character varying") || b == "varchar" {
        if args.is_empty() {
            text_like()
        } else {
            format!("varchar({args})")
        }
    } else if full_base.starts_with("character") || b == "char" || b == "bpchar" {
        format!("char({})", if args.is_empty() { "1" } else { &args })
    } else if full_base.starts_with("timestamp") {
        let p = args.parse::<u32>().unwrap_or(6).min(6);
        format!("datetime({p})")
    } else if full_base.starts_with("time") {
        let p = args.parse::<u32>().unwrap_or(6).min(6);
        format!("time({p})")
    } else if full_base.starts_with("double precision") {
        "double".into()
    } else {
        match b.as_str() {
            "text" | "name" | "citext" => text_like(),
            "smallint" | "int2" => "smallint".into(),
            "integer" | "int" | "int4" => "int".into(),
            "bigint" | "int8" => "bigint".into(),
            "oid" => "bigint unsigned".into(),
            "boolean" | "bool" => "tinyint(1)".into(),
            "real" | "float4" => "float".into(),
            "float8" => "double".into(),
            "numeric" | "decimal" => {
                if args.is_empty() {
                    "decimal(38,10)".into()
                } else {
                    format!("decimal({args})")
                }
            }
            "money" => "decimal(19,2)".into(),
            "date" => "date".into(),
            "interval" | "inet" | "cidr" | "macaddr" | "macaddr8" => "varchar(64)".into(),
            "uuid" => "char(36)".into(),
            "json" | "jsonb" => "json".into(),
            "bytea" => "longblob".into(),
            "bit" | "varbit" => "varchar(255)".into(),
            _ => "longtext".into(),
        }
    };
    if auto_inc && keyed && (ty.contains("int")) {
        format!("{ty} AUTO_INCREMENT")
    } else {
        ty
    }
}

fn convert_name(n: &str, case: NameCase) -> String {
    match case {
        NameCase::Keep => n.to_string(),
        NameCase::Lower => n.to_lowercase(),
        NameCase::Upper => n.to_uppercase(),
    }
}

/// Target table name: schemas only survive between PostgreSQL servers.
pub fn target_table_name(src: Dialect, dst: Dialect, name: &str, case: NameCase) -> String {
    let base = if src == Dialect::Pg && dst == Dialect::My {
        name.rsplit('.').next().unwrap_or(name)
    } else {
        name
    };
    convert_name(base, case)
}

fn strip_quotes(v: &str) -> Option<String> {
    let v = v.trim();
    if v.len() >= 2 && v.starts_with('\'') {
        let end = v[1..].find("'::").map(|p| p + 1).unwrap_or(v.len() - 1);
        if end >= 1 && end <= v.len() {
            return Some(v[1..end].replace("''", "'"));
        }
    }
    None
}

fn default_clause(src: Dialect, dst: Dialect, col: &ColumnMeta, target_type: &str) -> Option<String> {
    let v = col.default_val.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("null") {
        return None;
    }
    let up = v.to_ascii_uppercase();
    let tt = target_type.to_ascii_lowercase();
    if dst == Dialect::My && (tt.contains("text") || tt.contains("blob") || tt.contains("json")) {
        return None;
    }
    if up.starts_with("CURRENT_TIMESTAMP") || up.starts_with("NOW()") || up.starts_with("LOCALTIMESTAMP") {
        if tt.contains("time") || tt.contains("date") {
            return Some("CURRENT_TIMESTAMP".into());
        }
        return None;
    }
    if src == dst && src == Dialect::Pg {
        return Some(v.to_string());
    }
    match src {
        Dialect::My => {
            if col.extra.to_ascii_lowercase().contains("default_generated") {
                return if dst == Dialect::My { Some(format!("({v})")) } else { None };
            }
            if v.starts_with("b'") || v.starts_with("x'") {
                return if dst == Dialect::My { Some(v.to_string()) } else { None };
            }
            let lit = strip_quotes(v).unwrap_or_else(|| v.to_string());
            Some(dst.lit(Some(&lit)))
        }
        Dialect::Pg => {
            if let Some(s) = strip_quotes(v) {
                return Some(dst.lit(Some(&s)));
            }
            match v {
                "true" => return Some(if dst == Dialect::My { "1".into() } else { "true".into() }),
                "false" => return Some(if dst == Dialect::My { "0".into() } else { "false".into() }),
                _ => {}
            }
            let num = v.trim_matches(|c| c == '(' || c == ')');
            if num.parse::<f64>().is_ok() {
                return Some(dst.lit(Some(num)));
            }
            None
        }
    }
}

fn plan_columns(src: Dialect, dst: Dialect, design: &TableDesignData, case: NameCase) -> Vec<ColPlan> {
    design
        .columns
        .iter()
        .map(|c| {
            let lc = c.col_type.to_ascii_lowercase();
            let target = convert_name(&c.name, case);
            let qn = src.q(&c.name);
            let (select, conv) = match (src, dst) {
                (Dialect::My, _) if is_my_binary(&lc) => (
                    format!("HEX({qn})"),
                    if dst == Dialect::My { Conv::HexToMy } else { Conv::HexToPg },
                ),
                (Dialect::My, Dialect::My) if lc.starts_with("bit") => {
                    (format!("CAST({qn} AS UNSIGNED)"), Conv::NumRaw)
                }
                (Dialect::My, Dialect::Pg) if lc.starts_with("bit") => {
                    (format!("CAST({qn} AS UNSIGNED)"), Conv::Plain)
                }
                (Dialect::My, Dialect::Pg)
                    if lc.starts_with("date") || lc.starts_with("timestamp") =>
                {
                    (qn.clone(), Conv::ZeroDateNull)
                }
                (Dialect::Pg, Dialect::My) if lc == "boolean" => (qn.clone(), Conv::BoolToInt),
                (Dialect::Pg, Dialect::My) if lc == "bytea" => (qn.clone(), Conv::ByteaToMy),
                (Dialect::Pg, Dialect::My) if lc.contains("with time zone") => (qn.clone(), Conv::StripTz),
                _ => (qn.clone(), Conv::Plain),
            };
            ColPlan { select: format!("{select} AS {qn}"), target, conv }
        })
        .collect()
}

fn literal(dst: Dialect, conv: Conv, v: Option<&str>) -> String {
    let Some(s) = v else { return "NULL".into() };
    match conv {
        Conv::Plain => dst.lit(Some(s)),
        Conv::NumRaw => {
            if s.parse::<f64>().is_ok() {
                s.to_string()
            } else {
                dst.lit(Some(s))
            }
        }
        Conv::BoolToInt => match s {
            "t" | "true" => "1".into(),
            "f" | "false" => "0".into(),
            other => dst.lit(Some(other)),
        },
        Conv::HexToMy => {
            if s.is_empty() {
                "''".into()
            } else {
                format!("0x{s}")
            }
        }
        Conv::HexToPg => format!("'\\x{s}'"),
        Conv::ByteaToMy => {
            let hex = s.strip_prefix("\\x").unwrap_or("");
            if hex.is_empty() {
                "''".into()
            } else {
                format!("0x{hex}")
            }
        }
        Conv::StripTz => {
            // "2024-01-02 10:00:00+00" -> "2024-01-02 10:00:00"
            let cut = s
                .char_indices()
                .skip(10)
                .find(|(_, c)| *c == '+' || *c == '-')
                .map(|(i, _)| i)
                .unwrap_or(s.len());
            dst.lit(Some(&s[..cut]))
        }
        Conv::ZeroDateNull => {
            if s.starts_with("0000-00-00") {
                "NULL".into()
            } else {
                dst.lit(Some(s))
            }
        }
    }
}

/// Builds the CREATE TABLE (and CREATE INDEX) statements for the target.
pub fn create_statements(
    src: Dialect,
    dst: Dialect,
    dst_db: &str,
    target: &str,
    design: &TableDesignData,
    o: &TransferOptions,
) -> Vec<String> {
    let fq = dst.table(dst_db, target);
    if src == Dialect::My && dst == Dialect::My && o.use_show_create && !design.create_ddl.is_empty() {
        let ddl = &design.create_ddl;
        if let Some(p) = ddl.find('(') {
            let mut body = ddl[p..].to_string();
            if !o.include_auto_increment {
                body = strip_table_option(&body, "AUTO_INCREMENT=");
            }
            if !o.include_engine {
                body = strip_table_option(&body, "ENGINE=");
            }
            if !o.include_charset {
                body = strip_table_option(&body, "DEFAULT CHARSET=");
                body = strip_table_option(&body, "COLLATE=");
            }
            body = drop_myisam_row_format(&body);
            return vec![format!("CREATE TABLE {fq} {body}")];
        }
    }
    let mut pk: Vec<(u32, String)> = design
        .indexes
        .iter()
        .filter(|i| i.key_name == "PRIMARY")
        .map(|i| (i.seq_in_index, i.column_name.clone()))
        .collect();
    pk.sort();
    let pk: Vec<String> = pk.into_iter().map(|(_, n)| n).collect();
    let indexed: Vec<&str> = design.indexes.iter().map(|i| i.column_name.as_str()).collect();
    let mut defs = Vec::new();
    for c in &design.columns {
        let auto = o.include_auto_increment && c.extra.to_ascii_lowercase().contains("auto_increment");
        let keyed = indexed.contains(&c.name.as_str());
        let ty = match (src, dst) {
            (Dialect::My, Dialect::Pg) => map_my_to_pg(&c.col_type, auto),
            (Dialect::Pg, Dialect::My) => map_pg_to_my(&c.col_type, auto, keyed),
            (Dialect::My, Dialect::My) => {
                if auto {
                    format!("{} AUTO_INCREMENT", c.col_type)
                } else {
                    c.col_type.clone()
                }
            }
            (Dialect::Pg, Dialect::Pg) => {
                if auto {
                    format!("{} GENERATED BY DEFAULT AS IDENTITY", c.col_type)
                } else {
                    c.col_type.clone()
                }
            }
        };
        let mut d = format!("{} {}", dst.q(&convert_name(&c.name, o.name_case)), ty);
        if c.nullable.eq_ignore_ascii_case("NO") {
            d.push_str(" NOT NULL");
        }
        if o.include_defaults && !auto {
            if let Some(def) = default_clause(src, dst, c, &ty) {
                d.push_str(&format!(" DEFAULT {def}"));
            }
        }
        if dst == Dialect::My && !c.comment.is_empty() {
            d.push_str(&format!(" COMMENT {}", dst.lit(Some(&c.comment))));
        }
        defs.push(d);
    }
    if !pk.is_empty() {
        let cols: Vec<String> = pk.iter().map(|p| dst.q(&convert_name(p, o.name_case))).collect();
        defs.push(format!("PRIMARY KEY ({})", cols.join(", ")));
    }
    let mut out = vec![format!("CREATE TABLE {fq} (\n  {}\n)", defs.join(",\n  "))];
    if o.include_indexes {
        let mut names: Vec<String> = Vec::new();
        for i in design.indexes.iter().filter(|i| i.key_name != "PRIMARY") {
            if !names.contains(&i.key_name) {
                names.push(i.key_name.clone());
            }
        }
        let short_target = target.rsplit('.').next().unwrap_or(target);
        for n in names {
            let mut parts: Vec<&crate::models::IndexMeta> =
                design.indexes.iter().filter(|i| i.key_name == n).collect();
            parts.sort_by_key(|i| i.seq_in_index);
            let unique = parts.first().map(|i| !i.non_unique).unwrap_or(false);
            let fulltext = parts.first().map(|i| i.index_type == "FULLTEXT").unwrap_or(false);
            if fulltext && dst == Dialect::Pg {
                continue;
            }
            let cols: Vec<String> = parts
                .iter()
                .map(|i| {
                    let qn = dst.q(&convert_name(&i.column_name, o.name_case));
                    let col_type = design
                        .columns
                        .iter()
                        .find(|c| c.name == i.column_name)
                        .map(|c| c.col_type.to_ascii_lowercase())
                        .unwrap_or_default();
                    let mapped_text = src == Dialect::My
                        && dst == Dialect::My
                        && (col_type.contains("text") || col_type.contains("blob"));
                    if mapped_text {
                        format!("{qn}(191)")
                    } else {
                        qn
                    }
                })
                .collect();
            let idx_name = if dst == Dialect::Pg {
                convert_name(&format!("{short_target}_{n}"), o.name_case)
            } else {
                convert_name(&n, o.name_case)
            };
            let kind = if fulltext {
                "FULLTEXT "
            } else if unique {
                "UNIQUE "
            } else {
                ""
            };
            out.push(format!(
                "CREATE {kind}INDEX {} ON {fq} ({})",
                dst.q(&idx_name),
                cols.join(", ")
            ));
        }
    }
    if dst == Dialect::Pg {
        for c in &design.columns {
            if !c.comment.is_empty() {
                out.push(format!(
                    "COMMENT ON COLUMN {fq}.{} IS {}",
                    dst.q(&convert_name(&c.name, o.name_case)),
                    dst.lit(Some(&c.comment))
                ));
            }
        }
    }
    out
}

/// `ROW_FORMAT=FIXED` only exists for MyISAM and Aria: InnoDB refuses it
/// (error 1005 "Wrong create options"). It stays when the DDL still names one
/// of those engines and goes otherwise (engine left out, or another engine).
fn drop_myisam_row_format(body: &str) -> String {
    let Some(close) = body.rfind(')') else { return body.to_string() };
    let opts = body[close..].to_ascii_uppercase();
    if !opts.contains("ROW_FORMAT=FIXED") || opts.contains("ENGINE=MYISAM") || opts.contains("ENGINE=ARIA") {
        return body.to_string();
    }
    strip_table_option(body, "ROW_FORMAT=")
}

fn strip_table_option(body: &str, key: &str) -> String {
    let Some(close) = body.rfind(')') else { return body.to_string() };
    let (cols, opts) = body.split_at(close + 1);
    let mut out_opts = String::new();
    let mut rest = opts;
    while let Some(p) = rest.find(key) {
        out_opts.push_str(&rest[..p]);
        let after = &rest[p + key.len()..];
        let end = after.find(' ').unwrap_or(after.len());
        rest = &after[end..];
    }
    out_opts.push_str(rest);
    format!("{cols}{out_opts}")
}

fn drop_table_sql(d: Dialect, db: &str, t: &str) -> String {
    format!("{} {}", ["DROP", "TABLE IF EXISTS"].join(" "), d.table(db, t))
}

fn ensure_target_db(job: &TransferJob, log: &dyn Fn(String)) -> Result<(), String> {
    let d = job.dst.dialect();
    match d {
        Dialect::My => db::run_statements(
            &job.dst,
            None,
            &[format!("CREATE DATABASE IF NOT EXISTS {}", d.q(&job.dst_db))],
        )?,
        Dialect::Pg => {
            let existing = db::list_databases(&job.dst, "")?;
            if !existing.iter().any(|x| x == &job.dst_db) {
                db::run_statements(&job.dst, None, &[format!("CREATE DATABASE {}", d.q(&job.dst_db))])?;
            }
        }
    }
    log(format!("Base de datos de destino lista: {}", job.dst_db));
    Ok(())
}

/// Runs the copy, reporting progress lines through `log`.
pub fn run(job: &TransferJob, log: &dyn Fn(String)) -> Result<String, String> {
    let (sd, dd) = (job.src.dialect(), job.dst.dialect());
    let o = &job.opts;
    if o.create_target_db {
        ensure_target_db(job, log)?;
    }
    let (mut ok_tables, mut failed, mut total_rows) = (0usize, 0usize, 0u64);
    for pair in &job.tables {
        if job.cancelled() {
            log(CANCELLED.to_string());
            return Err(CANCELLED.to_string());
        }
        log(format!("[{}] → [{}]", pair.source, pair.target));
        match copy_one(job, sd, dd, pair, log) {
            Ok(n) => {
                ok_tables += 1;
                total_rows += n;
            }
            Err(e) if e == CANCELLED => {
                log(CANCELLED.to_string());
                return Err(CANCELLED.to_string());
            }
            Err(e) => {
                failed += 1;
                log(format!("{}{e}", crate::ui::wizards::ERROR_MARK));
                if !o.continue_on_error {
                    return Err(format!("Transferencia detenida en \"{}\": {e}", pair.source));
                }
            }
        }
    }
    let msg = format!(
        "Transferencia terminada: {ok_tables} tabla(s), {total_rows} registro(s){}",
        if failed > 0 { format!(", {failed} con errores") } else { String::new() }
    );
    log(msg.clone());
    Ok(msg)
}

fn copy_one(job: &TransferJob, sd: Dialect, dd: Dialect, pair: &TablePair, log: &dyn Fn(String)) -> Result<u64, String> {
    let o = &job.opts;
    let design = db::fetch_table_design(&job.src, &job.src_db, &pair.source)?;
    let my_prefix: Vec<String> = if dd == Dialect::My {
        vec!["SET FOREIGN_KEY_CHECKS=0".into()]
    } else {
        Vec::new()
    };
    if dd == Dialect::Pg {
        if let Some((schema, _)) = pair.target.split_once('.') {
            db::run_statements(
                &job.dst,
                Some(&job.dst_db),
                &[format!("CREATE SCHEMA IF NOT EXISTS {}", dd.q(schema))],
            )?;
        }
    }
    if o.drop_target_first {
        let mut st = my_prefix.clone();
        st.push(drop_table_sql(dd, &job.dst_db, &pair.target));
        db::run_statements(&job.dst, Some(&job.dst_db), &st)?;
        log("  Tabla de destino eliminada".into());
    }
    if o.create_tables {
        let mut st = my_prefix.clone();
        st.extend(create_statements(sd, dd, &job.dst_db, &pair.target, &design, o));
        db::run_statements(&job.dst, Some(&job.dst_db), &st)?;
        log("  Estructura creada".into());
    }
    if !o.create_records {
        return Ok(0);
    }
    let plan = plan_columns(sd, dd, &design, o.name_case);
    if plan.is_empty() {
        return Ok(0);
    }
    // Primary key in index order: rows are read in that order, and a key of
    // integers or text lets each page start after the last key read (keyset
    // paging). LIMIT/OFFSET makes the server skip every row read before, so
    // big tables get slower page after page; it is only the fallback.
    let mut pk: Vec<(u32, String)> = design
        .indexes
        .iter()
        .filter(|i| i.key_name == "PRIMARY")
        .map(|i| (i.seq_in_index, i.column_name.clone()))
        .collect();
    pk.sort();
    let mut pk: Vec<String> = pk.into_iter().map(|(_, n)| n).collect();
    if pk.is_empty() {
        pk = design.columns.iter().filter(|c| c.key == "PRI").map(|c| c.name.clone()).collect();
    }
    let keyset = !pk.is_empty()
        && pk.iter().all(|n| {
            design
                .columns
                .iter()
                .find(|c| &c.name == n)
                .is_some_and(|c| keyset_type(&c.col_type))
        });
    let pk_q: Vec<String> = pk.iter().map(|n| sd.q(n)).collect();
    let order = if pk_q.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", pk_q.join(", "))
    };
    let mut select_list: Vec<String> = plan.iter().map(|p| p.select.clone()).collect();
    if keyset {
        // The raw key goes last, after the converted values.
        select_list.extend(pk_q.iter().cloned());
    }
    let target_cols: Vec<String> = plan.iter().map(|p| dd.q(&p.target)).collect();
    let fq_src = sd.table(&job.src_db, &pair.source);
    let fq_dst = dd.table(&job.dst_db, &pair.target);
    let col_list = if o.complete_inserts {
        format!(" ({})", target_cols.join(", "))
    } else {
        String::new()
    };
    let per = if o.extended_inserts { o.rows_per_insert.max(1) } else { 1 };
    let max_bytes = max_statement_bytes(&job.dst);
    let head = format!("INSERT INTO {fq_dst}{col_list} VALUES ");
    let page = 2000u64;
    let mut offset = 0u64;
    let mut after: Option<Vec<String>> = None;
    let mut count = 0u64;
    loop {
        if job.cancelled() {
            return Err(CANCELLED.to_string());
        }
        let sql = match (&after, keyset) {
            (Some(last), true) => {
                let lits: Vec<String> = last.iter().map(|v| sd.lit(Some(v))).collect();
                format!(
                    "SELECT {} FROM {fq_src} WHERE ({}) > ({}){order} LIMIT {page}",
                    select_list.join(", "),
                    pk_q.join(", "),
                    lits.join(", ")
                )
            }
            (None, true) => format!("SELECT {} FROM {fq_src}{order} LIMIT {page}", select_list.join(", ")),
            (_, false) => format!(
                "SELECT {} FROM {fq_src}{order} LIMIT {page} OFFSET {offset}",
                select_list.join(", ")
            ),
        };
        let (_, rows) = db::query_rows(&job.src, Some(&job.src_db), &sql)?;
        if rows.is_empty() {
            break;
        }
        let mut stmts = my_prefix.clone();
        stmts.extend(insert_statements(&head, &rows, per, max_bytes, |r| {
            let vals: Vec<String> = r
                .iter()
                .zip(plan.iter())
                .map(|(v, p)| literal(dd, p.conv, v.as_deref()))
                .collect();
            format!("({})", vals.join(", "))
        }));
        if job.cancelled() {
            return Err(CANCELLED.to_string());
        }
        if o.use_transaction {
            db::run_in_transaction(&job.dst, Some(&job.dst_db), &stmts)?;
        } else {
            db::run_statements(&job.dst, Some(&job.dst_db), &stmts)?;
        }
        count += rows.len() as u64;
        log(format!("  {count} registro(s) copiados"));
        if (rows.len() as u64) < page {
            break;
        }
        if keyset {
            let last = rows.last().map(|r| r[plan.len()..].to_vec()).unwrap_or_default();
            match last.into_iter().collect::<Option<Vec<String>>>() {
                Some(k) if k.len() == pk_q.len() => after = Some(k),
                _ => return Err("No se pudo leer la clave primaria de la última fila copiada.".into()),
            }
        }
        offset += page;
    }
    if dd == Dialect::Pg && o.create_tables && o.include_auto_increment {
        // move identity sequences past the copied values
        for c in &design.columns {
            if c.extra.to_ascii_lowercase().contains("auto_increment") {
                let col = convert_name(&c.name, o.name_case);
                let _ = db::run_statements(
                    &job.dst,
                    Some(&job.dst_db),
                    &[format!(
                        "SELECT setval(pg_get_serial_sequence({}, {}), COALESCE((SELECT MAX({}) FROM {fq_dst}), 0) + 1, false)",
                        dd.lit(Some(&fq_dst)),
                        dd.lit(Some(&col)),
                        dd.q(&col)
                    )],
                );
            }
        }
    }
    Ok(count)
}

/// Key columns that can be paged with `WHERE (key) > (last key)`: integers
/// and text. Others (dates with fractions, binaries, floats...) may not come
/// back exactly as stored in their text form, so those tables use OFFSET.
fn keyset_type(col_type: &str) -> bool {
    let t = col_type.trim().to_ascii_lowercase();
    if t.contains("binary") || t.contains("blob") || t.contains("bytea") {
        return false;
    }
    let base = t.split(['(', ' ']).next().unwrap_or("");
    matches!(
        base,
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "serial" | "bigserial"
            | "smallserial" | "int2" | "int4" | "int8" | "char" | "varchar" | "character" | "text"
    )
}

/// Largest INSERT sent to the target. MySQL and MariaDB refuse a statement
/// bigger than `max_allowed_packet` (and drop the connection), so stay well
/// under it; PostgreSQL has no such limit but huge statements only cost memory.
fn max_statement_bytes(dst: &Backend) -> usize {
    const CAP: usize = 8 * 1024 * 1024;
    const FLOOR: usize = 256 * 1024;
    if dst.dialect() == Dialect::Pg {
        return CAP;
    }
    let packet = db::query_rows(dst, None, "SELECT @@max_allowed_packet")
        .ok()
        .and_then(|(_, r)| r.into_iter().next())
        .and_then(|r| r.into_iter().next().flatten())
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(4 * 1024 * 1024);
    (packet.saturating_sub(64 * 1024) / 4 * 3).clamp(FLOOR, CAP)
}

/// INSERT statements for `rows`: up to `per` rows each, and no bigger than
/// `max_bytes` unless one row alone is.
fn insert_statements<R>(head: &str, rows: &[R], per: usize, max_bytes: usize, tuple: impl Fn(&R) -> String) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0usize;
    for r in rows {
        let t = tuple(r);
        if n > 0 && (n >= per || cur.len() + 2 + t.len() > max_bytes) {
            out.push(std::mem::take(&mut cur));
            n = 0;
        }
        if n == 0 {
            cur.push_str(head);
        } else {
            cur.push_str(", ");
        }
        cur.push_str(&t);
        n += 1;
    }
    if n > 0 {
        out.push(cur);
    }
    out
}

/// Same MySQL server: copies with CREATE TABLE ... LIKE and INSERT ... SELECT.
pub fn copy_same_mysql(
    b: &Backend,
    src_db: &str,
    dst_db: &str,
    pairs: &[TablePair],
    with_data: bool,
) -> Result<String, String> {
    let d = Dialect::My;
    let mut done = 0;
    for p in pairs {
        let mut st = vec![format!(
            "CREATE TABLE {} LIKE {}",
            d.table(dst_db, &p.target),
            d.table(src_db, &p.source)
        )];
        if with_data {
            st.push(format!(
                "INSERT INTO {} SELECT * FROM {}",
                d.table(dst_db, &p.target),
                d.table(src_db, &p.source)
            ));
        }
        db::run_statements(b, None, &st)?;
        done += 1;
    }
    Ok(format!(
        "{done} tabla(s) pegada(s) en `{dst_db}` ({})",
        if with_data { "estructura y datos" } else { "solo estructura" }
    ))
}

/// Picks a free name in the target ("name_copia", "name_copia2", ...).
pub fn free_name(wanted: &str, existing: &[String]) -> String {
    if !existing.iter().any(|e| e.eq_ignore_ascii_case(wanted)) {
        return wanted.to_string();
    }
    let mut n = 1;
    loop {
        let cand = if n == 1 {
            format!("{wanted}_copia")
        } else {
            format!("{wanted}_copia{n}")
        };
        if !existing.iter().any(|e| e.eq_ignore_ascii_case(&cand)) {
            return cand;
        }
        n += 1;
    }
}

/// Rows read from a txt/csv/xlsx file, ready to insert.
pub struct ImportJob {
    pub table: String,
    pub new_table: bool,
    pub target_cols: Vec<String>,
    pub mapping: Vec<Option<usize>>,
    pub rows: Vec<Vec<String>>,
    pub replace: bool,
    pub empty_null: bool,
}

fn guess_type(d: Dialect, values: &[&str]) -> String {
    let non_empty: Vec<&&str> = values.iter().filter(|v| !v.trim().is_empty()).collect();
    let all_int = !non_empty.is_empty() && non_empty.iter().all(|v| v.trim().parse::<i64>().is_ok());
    let all_num = !non_empty.is_empty() && non_empty.iter().all(|v| v.trim().parse::<f64>().is_ok());
    let max_len = values.iter().map(|v| v.chars().count()).max().unwrap_or(0);
    match d {
        Dialect::My => {
            if all_int {
                "BIGINT".into()
            } else if all_num {
                "DOUBLE".into()
            } else if max_len <= 255 {
                "VARCHAR(255)".into()
            } else {
                "LONGTEXT".into()
            }
        }
        Dialect::Pg => {
            if all_int {
                "bigint".into()
            } else if all_num {
                "double precision".into()
            } else {
                "text".into()
            }
        }
    }
}

pub fn import_rows(b: &Backend, db_name: &str, job: &ImportJob, log: &dyn Fn(String)) -> Result<String, String> {
    let d = b.dialect();
    let fq = d.table(db_name, &job.table);
    let used: Vec<(usize, &String)> = job
        .mapping
        .iter()
        .zip(job.target_cols.iter())
        .filter_map(|(m, c)| m.map(|i| (i, c)))
        .collect();
    if used.is_empty() {
        return Err("No hay campos relacionados para importar.".into());
    }
    if job.new_table {
        let defs: Vec<String> = used
            .iter()
            .map(|(i, c)| {
                let vals: Vec<&str> = job.rows.iter().take(2000).map(|r| r.get(*i).map(|s| s.as_str()).unwrap_or("")).collect();
                format!("{} {}", d.q(c), guess_type(d, &vals))
            })
            .collect();
        db::run_statements(b, Some(db_name), &[format!("CREATE TABLE {fq} (\n  {}\n)", defs.join(",\n  "))])?;
        log(format!("Tabla {} creada", job.table));
    } else if job.replace {
        db::run_statements(b, Some(db_name), &[format!("DELETE FROM {fq}")])?;
        log("Contenido anterior borrado".into());
    }
    let cols: Vec<String> = used.iter().map(|(_, c)| d.q(c)).collect();
    let mut done = 0usize;
    for batch in job.rows.chunks(1000) {
        let mut stmts = Vec::new();
        for chunk in batch.chunks(200) {
            let values: Vec<String> = chunk
                .iter()
                .map(|r| {
                    let v: Vec<String> = used
                        .iter()
                        .map(|(i, _)| {
                            let s = r.get(*i).map(|s| s.as_str()).unwrap_or("");
                            if job.empty_null && s.is_empty() {
                                "NULL".to_string()
                            } else {
                                d.lit(Some(s))
                            }
                        })
                        .collect();
                    format!("({})", v.join(", "))
                })
                .collect();
            stmts.push(format!("INSERT INTO {fq} ({}) VALUES {}", cols.join(", "), values.join(", ")));
        }
        db::run_in_transaction(b, Some(db_name), &stmts).map_err(|e| format!("Error tras {done} registro(s): {e}"))?;
        done += batch.len();
        log(format!("{done} registro(s) importados"));
    }
    Ok(format!("Importación terminada: {done} registro(s) en {}", job.table))
}

pub struct ExportJob {
    pub table: String,
    pub where_clause: String,
    pub order_by: String,
    pub format: crate::fileio::FileFormat,
    pub path: std::path::PathBuf,
    pub header: bool,
    pub delimiter: char,
    pub quote: bool,
    pub null_text: String,
}

pub fn export_rows(b: &Backend, db_name: &str, job: &ExportJob, log: &dyn Fn(String)) -> Result<String, String> {
    let d = b.dialect();
    let fq = d.table(db_name, &job.table);
    let w = if job.where_clause.trim().is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", job.where_clause.trim())
    };
    let o = if job.order_by.trim().is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", job.order_by.trim())
    };
    let sheet = job.table.rsplit('.').next().unwrap_or(&job.table);
    let mut writer = crate::fileio::TableWriter::create(&job.path, job.format, job.delimiter, job.quote, sheet)?;
    let page = 5000u64;
    let mut offset = 0u64;
    let mut count = 0u64;
    let mut wrote_header = false;
    loop {
        let (cols, rows) = db::query_rows(b, Some(db_name), &format!("SELECT * FROM {fq}{w}{o} LIMIT {page} OFFSET {offset}"))?;
        if job.header && !wrote_header {
            let h: Vec<Option<String>> = cols.iter().map(|c| Some(c.clone())).collect();
            writer.write_row(&h, true, "")?;
            wrote_header = true;
        }
        for r in &rows {
            writer.write_row(r, false, &job.null_text)?;
        }
        count += rows.len() as u64;
        if !rows.is_empty() {
            log(format!("{count} registro(s) exportados"));
        }
        if (rows.len() as u64) < page {
            break;
        }
        offset += page;
    }
    writer.finish()?;
    Ok(format!("Exportados {count} registro(s) a {}", job.path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_respect_row_count_and_size() {
        let rows: Vec<String> = (0..10).map(|i| format!("({i})")).collect();
        let st = insert_statements("INSERT INTO t VALUES ", &rows, 4, 1 << 20, |r| r.clone());
        assert_eq!(st.len(), 3);
        assert_eq!(st[0], "INSERT INTO t VALUES (0), (1), (2), (3)");
        assert_eq!(st[2], "INSERT INTO t VALUES (8), (9)");
        // Size cap: 'x' * 100 per row, at most ~250 bytes per statement.
        let big: Vec<String> = (0..6).map(|_| format!("('{}')", "x".repeat(100))).collect();
        let st = insert_statements("INSERT INTO t VALUES ", &big, 2000, 250, |r| r.clone());
        assert!(st.len() >= 3, "{}", st.len());
        assert!(st.iter().all(|s| s.len() <= 250 || s.matches("('").count() == 1));
        let total: usize = st.iter().map(|s| s.matches("('").count()).sum();
        assert_eq!(total, 6);
    }

    #[test]
    fn keyset_only_for_exact_keys() {
        assert!(keyset_type("int(11)"));
        assert!(keyset_type("bigint(20) unsigned"));
        assert!(keyset_type("varchar(20)"));
        assert!(keyset_type("character varying(255)"));
        assert!(!keyset_type("datetime(6)"));
        assert!(!keyset_type("varbinary(16)"));
        assert!(!keyset_type("binary(16)"));
        assert!(!keyset_type("double"));
    }

    #[test]
    fn row_format_fixed_only_for_myisam() {
        let innodb = "(\n  `id` int\n) AUTO_INCREMENT=5 ROW_FORMAT=FIXED";
        assert_eq!(drop_myisam_row_format(innodb), "(\n  `id` int\n) AUTO_INCREMENT=5 ");
        let myisam = "(`id` int) ENGINE=MyISAM ROW_FORMAT=FIXED";
        assert_eq!(drop_myisam_row_format(myisam), myisam);
        let dynamic = "(`id` int) ENGINE=InnoDB ROW_FORMAT=DYNAMIC";
        assert_eq!(drop_myisam_row_format(dynamic), dynamic);
    }
}
