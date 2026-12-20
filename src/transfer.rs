//! Copies tables (structure and/or rows) between databases and servers,
//! translating column types between MySQL/MariaDB and PostgreSQL.

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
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
    // Tables
    pub create_tables: bool,
    pub include_indexes: bool,
    pub include_foreign_keys: bool,
    pub include_checks: bool,
    pub include_engine: bool,
    /// Off: tables and columns get the default charset / collation of the
    /// target database (no CHARACTER SET / COLLATE copied from the source).
    pub include_charset: bool,
    pub include_auto_increment: bool,
    /// ROW_FORMAT, KEY_BLOCK_SIZE, STATS_..., CHECKSUM and the like.
    pub include_other_options: bool,
    pub include_triggers: bool,
    pub include_defaults: bool,
    pub name_case: NameCase,
    // Records
    pub create_records: bool,
    pub lock_target: bool,
    pub use_transaction: bool,
    pub complete_inserts: bool,
    pub extended_inserts: bool,
    pub rows_per_insert: usize,
    pub limit_statement_size: bool,
    pub max_statement_kb: usize,
    pub delayed_inserts: bool,
    pub insert_ignore: bool,
    pub insert_replace: bool,
    pub hex_blob: bool,
    // Other
    pub continue_on_error: bool,
    pub lock_source: bool,
    pub create_target_db: bool,
    pub use_show_create: bool,
    pub include_definer: bool,
    pub single_transaction: bool,
    pub drop_target_first: bool,
    pub empty_target: bool,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            create_tables: true,
            include_indexes: true,
            include_foreign_keys: true,
            include_checks: true,
            include_engine: true,
            include_charset: true,
            include_auto_increment: true,
            include_other_options: false,
            include_triggers: true,
            include_defaults: true,
            name_case: NameCase::Keep,
            create_records: true,
            lock_target: false,
            use_transaction: true,
            complete_inserts: true,
            extended_inserts: true,
            rows_per_insert: 200,
            limit_statement_size: true,
            max_statement_kb: 512,
            delayed_inserts: false,
            insert_ignore: false,
            insert_replace: false,
            hex_blob: true,
            continue_on_error: false,
            lock_source: false,
            create_target_db: false,
            use_show_create: true,
            include_definer: false,
            single_transaction: false,
            drop_target_first: true,
            empty_target: false,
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
pub const CANCELLED: &str = crate::i18n::n_("Transferencia cancelada por el usuario.");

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
            format!("varchar({})", args)
        }
    } else if full_base.starts_with("character") || b == "char" || b == "bpchar" {
        format!("char({})", if args.is_empty() { "1" } else { &args })
    } else if full_base.starts_with("timestamp") {
        let p = args.parse::<u32>().unwrap_or(6).min(6);
        format!("datetime({})", p)
    } else if full_base.starts_with("time") {
        let p = args.parse::<u32>().unwrap_or(6).min(6);
        format!("time({})", p)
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
                    format!("decimal({})", args)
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
        Dialect::Ms => strip_quotes(v).map(|s| dst.lit(Some(&s))),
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
        Conv::HexToPg => format!("'\\x{}'", s),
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

/// Top-level tokens of a piece of DDL: split on spaces, but quoted text
/// ('...', `...`, "...") and parenthesized groups stay inside their token.
fn ddl_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            cur.push(c);
            if c == '\\' && q == '\'' {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            } else if c == q {
                if chars.peek() == Some(&q) {
                    cur.push(chars.next().unwrap());
                } else {
                    quote = None;
                }
            }
            continue;
        }
        match c {
            '\'' | '`' | '"' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            c if c.is_whitespace() && depth <= 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// One column line of SHOW CREATE TABLE without the parts the options leave out.
fn rewrite_column_def(line: &str, o: &TransferOptions) -> String {
    let toks = ddl_tokens(line);
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let up = toks[i].to_ascii_uppercase();
        // Name and type (first two tokens) are always kept.
        if i >= 2 {
            let next_up = toks.get(i + 1).map(|t| t.to_ascii_uppercase()).unwrap_or_default();
            if !o.include_charset {
                if up == "CHARACTER" && next_up == "SET" {
                    i += 3;
                    continue;
                }
                if up == "CHARSET" || up == "COLLATE" {
                    i += 2;
                    continue;
                }
            }
            if !o.include_defaults && up == "DEFAULT" {
                i += 2;
                continue;
            }
            if !o.include_auto_increment && up == "AUTO_INCREMENT" {
                i += 1;
                continue;
            }
            if !o.include_checks && up == "CHECK" {
                i += 2;
                continue;
            }
        }
        out.push(toks[i].clone());
        i += 1;
    }
    out.join(" ")
}

/// Table options after the closing parenthesis (`ENGINE=InnoDB DEFAULT
/// CHARSET=utf8mb4 ...`) that the options keep. COMMENT always stays.
fn filter_table_options(opts: &str, o: &TransferOptions) -> String {
    // Partitioning and version comments come last and are kept as they are.
    let (main, rest) = match opts.find("/*") {
        Some(p) => (&opts[..p], &opts[p..]),
        None => (opts, ""),
    };
    let mut kept: Vec<String> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for tok in ddl_tokens(main) {
        let Some(eq) = tok.find('=').filter(|&p| !tok[..p].contains('\'')) else {
            pending.push(tok);
            continue;
        };
        let mut words = std::mem::take(&mut pending);
        let key = format!("{} {}", words.join(" "), &tok[..eq]).trim().to_ascii_uppercase();
        words.push(tok);
        let keep = if key == "AUTO_INCREMENT" {
            o.include_auto_increment
        } else if key == "ENGINE" || key == "TYPE" {
            o.include_engine
        } else if key.contains("CHARSET") || key.contains("CHARACTER SET") || key.contains("COLLATE") {
            o.include_charset
        } else if key == "COMMENT" {
            true
        } else {
            o.include_other_options
        };
        if keep {
            kept.push(words.join(" "));
        }
    }
    kept.extend(pending);
    let mut out = kept.join(" ");
    if !rest.is_empty() {
        out.push('\n');
        out.push_str(rest);
    }
    out
}

/// Changes the case of every `quoted` name of the DDL (not of '...' texts).
fn convert_backticked(ddl: &str, case: NameCase) -> String {
    if case == NameCase::Keep {
        return ddl.to_string();
    }
    let mut out = String::with_capacity(ddl.len());
    let mut chars = ddl.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\'' {
            while let Some(n) = chars.next() {
                out.push(n);
                if n == '\\' {
                    if let Some(e) = chars.next() {
                        out.push(e);
                    }
                } else if n == '\'' {
                    if chars.peek() == Some(&'\'') {
                        out.push(chars.next().unwrap());
                    } else {
                        break;
                    }
                }
            }
        } else if c == '`' {
            let mut name = String::new();
            while let Some(n) = chars.next() {
                if n == '`' {
                    if chars.peek() == Some(&'`') {
                        chars.next();
                        name.push_str("``");
                        continue;
                    }
                    break;
                }
                name.push(n);
            }
            out.push_str(&convert_name(&name, case));
            out.push('`');
        }
    }
    out
}

/// The body of SHOW CREATE TABLE (from the opening parenthesis on), with
/// what the options leave out removed.
fn rewrite_show_create(ddl: &str, o: &TransferOptions) -> Option<String> {
    let p = ddl.find('(')?;
    let body = &ddl[p..];
    let close = body.rfind("\n)")?;
    let defs = &body[1..close];
    let tail = &body[close + 2..];
    let mut lines: Vec<String> = Vec::new();
    for raw in defs.lines() {
        let line = raw.trim().trim_end_matches(',');
        if line.is_empty() {
            continue;
        }
        let up = line.to_ascii_uppercase();
        let is_fk = up.contains(" FOREIGN KEY ") || up.starts_with("FOREIGN KEY");
        let is_check = !is_fk && (up.starts_with("CHECK") || (up.starts_with("CONSTRAINT") && up.contains(" CHECK ")));
        let is_index = ["KEY ", "UNIQUE ", "FULLTEXT ", "SPATIAL ", "INDEX "].iter().any(|k| up.starts_with(k));
        if (is_fk && !o.include_foreign_keys) || (is_check && !o.include_checks) || (is_index && !o.include_indexes) {
            continue;
        }
        if line.starts_with('`') {
            lines.push(rewrite_column_def(line, o));
        } else {
            lines.push(line.to_string());
        }
    }
    let body = format!("(\n  {}\n) {}", lines.join(",\n  "), filter_table_options(tail.trim(), o));
    Some(drop_myisam_row_format(&convert_backticked(body.trim_end(), o.name_case)))
}

/// Builds the CREATE TABLE (and CREATE INDEX) statements for the target.
/// Foreign keys, checks and triggers of rebuilt tables come later
/// (`extra_statements`): after the rows, when every table exists.
pub fn create_statements(
    src: Dialect,
    dst: Dialect,
    dst_db: &str,
    target: &str,
    design: &TableDesignData,
    o: &TransferOptions,
) -> Vec<String> {
    let fq = dst.table(dst_db, target);
    if uses_show_create(src, dst, design, o) {
        if let Some(body) = rewrite_show_create(&design.create_ddl, o) {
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
            (Dialect::Ms, _) | (_, Dialect::Ms) => c.col_type.clone(),
            (Dialect::My, Dialect::Pg) => map_my_to_pg(&c.col_type, auto),
            (Dialect::Pg, Dialect::My) => map_pg_to_my(&c.col_type, auto, keyed),
            (Dialect::My, Dialect::My) => {
                let mut t = c.col_type.clone();
                if o.include_charset && !c.collation.is_empty() && c.collation != "NULL" {
                    t.push_str(&format!(" COLLATE {}", c.collation));
                }
                if auto {
                    t.push_str(" AUTO_INCREMENT");
                }
                t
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
    // Table options: MySQL to MySQL copies those of SHOW CREATE TABLE the
    // options keep; otherwise only the comment.
    let table_opts = match (src, dst) {
        (Dialect::My, Dialect::My) => design
            .create_ddl
            .rfind("\n)")
            .map(|p| filter_table_options(design.create_ddl[p + 2..].trim(), o))
            .unwrap_or_default(),
        (_, Dialect::My) if !design.options.comment.is_empty() => {
            format!("COMMENT={}", dst.lit(Some(&design.options.comment)))
        }
        _ => String::new(),
    };
    let mut create = format!("CREATE TABLE {fq} (\n  {}\n)", defs.join(",\n  "));
    if !table_opts.trim().is_empty() {
        create = drop_myisam_row_format(&format!("{create} {}", table_opts.trim()));
    }
    let mut out = vec![create];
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
        if !design.options.comment.is_empty() {
            out.push(format!("COMMENT ON TABLE {fq} IS {}", dst.lit(Some(&design.options.comment))));
        }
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

/// MySQL to MySQL with "SHOW CREATE TABLE": the source DDL, filtered.
fn uses_show_create(src: Dialect, dst: Dialect, design: &TableDesignData, o: &TransferOptions) -> bool {
    src == Dialect::My && dst == Dialect::My && o.use_show_create && !design.create_ddl.is_empty()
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
        Dialect::Ms => db::run_statements(
            &job.dst,
            None,
            &[format!("IF DB_ID({}) IS NULL CREATE DATABASE {}", d.lit(Some(&job.dst_db)), d.q(&job.dst_db))],
        )?,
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
    log(tf!("Base de datos de destino lista: {}", job.dst_db));
    Ok(())
}

/// A connection held for the whole transfer. If the transfer stops halfway,
/// the open transaction is rolled back and MySQL table locks released before
/// the connection goes back to the pool.
struct Sess {
    s: db::Session,
    d: Dialect,
    in_tx: bool,
    locked: bool,
    /// MySQL: autocommit turned off (LOCK TABLES with transactional tables).
    no_autocommit: bool,
    /// Session settings, replayed when the connection is opened again
    /// after a network cut.
    setup: Vec<String>,
}

impl Sess {
    fn open(b: &Backend, dbn: &str) -> Result<Sess, String> {
        let mut s = Sess {
            s: db::Session::open(b, Some(dbn))?,
            d: b.dialect(),
            in_tx: false,
            locked: false,
            no_autocommit: false,
            setup: Vec::new(),
        };
        if s.d == Dialect::My {
            // Big rows and slow links: give each packet time instead of
            // dropping the connection (the defaults are 30 / 60 s).
            s.setting("SET SESSION net_read_timeout = 600, net_write_timeout = 600", false)?;
        }
        Ok(s)
    }

    /// Runs a session setting and remembers it for `reopen`. With
    /// `required` false a refusal (old server, missing privilege) is ignored.
    fn setting(&mut self, sql: &str, required: bool) -> Result<(), String> {
        match self.exec(sql) {
            Ok(()) => {
                self.setup.push(sql.to_string());
                Ok(())
            }
            Err(e) if required => Err(e),
            Err(_) => Ok(()),
        }
    }

    /// Whether the work in progress can go on in a new connection: not in
    /// the middle of a transaction or holding table locks.
    fn can_reopen(&self) -> bool {
        !self.in_tx && !self.locked && !self.no_autocommit
    }

    /// A new connection with the same database and session settings.
    fn reopen(&mut self, b: &Backend, dbn: &str) -> Result<(), String> {
        let new = db::Session::open(b, Some(dbn))?;
        // The old connection is dead: forget it without the clean-up of Drop.
        let old = std::mem::replace(&mut self.s, new);
        drop(old);
        for st in self.setup.clone() {
            let _ = self.exec(&st);
        }
        Ok(())
    }
    fn exec(&mut self, sql: &str) -> Result<(), String> {
        self.s.exec(sql)
    }
    fn begin(&mut self) -> Result<(), String> {
        if !self.no_autocommit {
            self.exec(if self.d == Dialect::My { "START TRANSACTION" } else { "BEGIN" })?;
        }
        self.in_tx = true;
        Ok(())
    }
    fn commit(&mut self) -> Result<(), String> {
        self.in_tx = false;
        self.exec("COMMIT")
    }
    fn rollback(&mut self) {
        self.in_tx = false;
        let _ = self.exec("ROLLBACK");
    }
}

impl Drop for Sess {
    fn drop(&mut self) {
        if self.in_tx {
            self.rollback();
        }
        if self.d == Dialect::My {
            if self.locked {
                let _ = self.exec("UNLOCK TABLES");
            }
            if self.no_autocommit {
                let _ = self.exec("SET autocommit=1");
            }
            let _ = self.exec("SET FOREIGN_KEY_CHECKS=1");
            let _ = self.exec("SET unique_checks=1");
        }
    }
}

/// Whether an error means the connection was lost (network cut, server
/// restart, timeout), so the same work can be tried again on a new one.
fn connection_lost(e: &str) -> bool {
    let e = e.to_ascii_lowercase();
    [
        "lost connection",
        "gone away",
        "connection reset",
        "broken pipe",
        "connection closed",
        "connectionclosed",
        "connection aborted",
        "connection refused",
        "unexpected eof",
        "timed out",
        "os error 104",
        "os error 32",
        "os error 110",
        "error communicating with the server",
        "closed the connection",
        "server closed",
    ]
    .iter()
    .any(|k| e.contains(k))
}

/// Attempts after a lost connection, and the wait before each one.
const RETRY_WAITS: [u64; 4] = [2, 5, 10, 20];

/// Waits before a new attempt, a second at a time so "Cancelar" stays quick.
fn retry_wait(job: &TransferJob, secs: u64) -> Result<(), String> {
    for _ in 0..secs {
        if job.cancelled() {
            return Err(tr(CANCELLED).to_string());
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    Ok(())
}

/// Tables with more rows or data than this get the bulk pipeline: secondary
/// indexes built once after the rows instead of row by row.
const BIG_ROWS: u64 = 10_000;
const BIG_BYTES: u64 = 20 * 1024 * 1024;

/// Rows read from the source per query: a page holds about this much data
/// (adjusted after each page from the size of the rows read).
const PAGE_TARGET_BYTES: usize = 8 * 1024 * 1024;
const PAGE_MIN_ROWS: u64 = 50;
const PAGE_MAX_ROWS: u64 = 20_000;

fn human_bytes(b: u64) -> String {
    if b >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", b / 1024)
    }
}

/// Moves the secondary indexes (and, when no INSERT IGNORE / REPLACE needs
/// them, the unique ones) out of the CREATE statements, to build them after
/// the rows: one sorted build per index instead of an update per row. The
/// primary key stays (InnoDB stores the rows in its order), and so does the
/// index an AUTO_INCREMENT column needs when it isn't the primary key.
/// Returns (statements to run now, statements to run after the rows).
fn defer_secondary_indexes(dd: Dialect, fq: &str, stmts: Vec<String>, o: &TransferOptions) -> (Vec<String>, Vec<String>) {
    let keep_unique = o.insert_ignore || o.insert_replace;
    let mut now = Vec::new();
    let mut later = Vec::new();
    for st in stmts {
        let up = st.trim_start().to_ascii_uppercase();
        if up.starts_with("CREATE INDEX") || up.starts_with("CREATE FULLTEXT INDEX") || up.starts_with("CREATE SPATIAL INDEX") {
            later.push(st);
            continue;
        }
        if up.starts_with("CREATE UNIQUE INDEX") {
            if keep_unique {
                now.push(st);
            } else {
                later.push(st);
            }
            continue;
        }
        if dd == Dialect::My && up.starts_with("CREATE TABLE") {
            if let (Some(open), Some(close)) = (st.find("(\n"), st.rfind("\n)")) {
                if open < close {
                    let head = &st[..open + 2];
                    let defs = &st[open + 2..close];
                    let tail = &st[close..];
                    let parts: Vec<&str> = defs.split(",\n").collect();
                    // AUTO_INCREMENT outside the primary key needs an index from the start.
                    let auto_col = parts.iter().find_map(|p| {
                        let t = p.trim_start();
                        (t.starts_with('`') && t.to_ascii_uppercase().contains(" AUTO_INCREMENT"))
                            .then(|| t[1..].split('`').next().unwrap_or("").to_string())
                    });
                    let pk_has_auto = auto_col.as_ref().is_some_and(|c| {
                        parts.iter().any(|p| p.trim_start().to_ascii_uppercase().starts_with("PRIMARY KEY") && p.contains(&format!("(`{c}`")))
                    });
                    let mut kept: Vec<&str> = Vec::new();
                    let mut moved: Vec<String> = Vec::new();
                    for p in parts {
                        let t = p.trim();
                        let tu = t.to_ascii_uppercase();
                        let is_unique = tu.starts_with("UNIQUE ");
                        let is_index = is_unique || ["KEY ", "INDEX ", "FULLTEXT ", "SPATIAL "].iter().any(|k| tu.starts_with(k));
                        let needed = auto_col.as_ref().is_some_and(|c| !pk_has_auto && t.contains(&format!("(`{c}`")));
                        if is_index && !needed && !(is_unique && keep_unique) {
                            moved.push(format!("ADD {t}"));
                        } else {
                            kept.push(p);
                        }
                    }
                    if !moved.is_empty() {
                        now.push(format!("{head}{}{tail}", kept.join(",\n")));
                        // One ALTER for all of them: the table is read once.
                        later.push(format!("ALTER TABLE {fq} {}", moved.join(", ")));
                        continue;
                    }
                }
            }
        }
        now.push(st);
    }
    (now, later)
}

/// Logs an error; Err stops the transfer (unless "Continuar en error").
fn report(o: &TransferOptions, log: &dyn Fn(String), errors: &mut usize, table: &str, e: String) -> Result<(), String> {
    *errors += 1;
    log(format!("{}{e}", crate::ui::wizards::ERROR_MARK));
    if o.continue_on_error {
        Ok(())
    } else {
        Err(tf!("Transferencia detenida en \"{}\": {}", table, e))
    }
}

/// Runs the copy, reporting progress lines through `log`: first the
/// structure of every table, then their rows, then foreign keys, checks and
/// triggers (so rows never trip over them).
pub fn run(job: &TransferJob, log: &dyn Fn(String)) -> Result<String, String> {
    let (sd, dd) = (job.src.dialect(), job.dst.dialect());
    if sd == Dialect::Ms || dd == Dialect::Ms {
        return Err(tr("La transferencia de datos entre servidores todavía no admite SQL Server. Usa Exportar / Importar o un volcado SQL.").into());
    }
    let o = &job.opts;
    if o.create_target_db {
        ensure_target_db(job, log)?;
    }
    let mut dst = Sess::open(&job.dst, &job.dst_db)?;
    if dd == Dialect::My {
        dst.setting("SET FOREIGN_KEY_CHECKS=0", true)?;
    }
    let n = job.tables.len();
    let mut errors = 0usize;
    let mut bad = vec![false; n];
    let mut designs: Vec<Option<TableDesignData>> = Vec::with_capacity(n);
    // Secondary indexes of big tables, built after their rows.
    let mut deferred: Vec<Vec<String>> = vec![Vec::new(); n];
    let can_defer = o.create_tables && o.create_records && o.include_indexes;

    // 1. Structure
    for (i, pair) in job.tables.iter().enumerate() {
        if job.cancelled() {
            log(tr(CANCELLED).to_string());
            return Err(tr(CANCELLED).to_string());
        }
        log(format!("[{}] → [{}]", pair.source, pair.target));
        let big = can_defer
            && db::table_size_estimate(&job.src, &job.src_db, &pair.source).is_some_and(|(rows, bytes)| {
                let big = rows >= BIG_ROWS || bytes >= BIG_BYTES;
                if big {
                    log(tf!("  Tabla grande (≈{} registros, {}): los índices secundarios se crean al final, en bloque",
                        rows,
                        human_bytes(bytes)
                    ));
                }
                big
            });
        match prepare_table(job, &mut dst, sd, dd, pair, big, log) {
            Ok((d, later)) => {
                deferred[i] = later;
                designs.push(Some(d));
            }
            Err(e) => {
                bad[i] = true;
                designs.push(None);
                report(o, log, &mut errors, &pair.source, e)?;
            }
        }
    }

    // 2. Records
    let mut total_rows = 0u64;
    if o.create_records {
        total_rows = copy_all_rows(job, &mut dst, sd, dd, &designs, &mut bad, &mut errors, log)?;
    }

    // 3. Foreign keys, checks and triggers
    if o.create_tables {
        for (i, pair) in job.tables.iter().enumerate() {
            let Some(design) = designs[i].as_ref() else { continue };
            if job.cancelled() {
                log(tr(CANCELLED).to_string());
                return Err(tr(CANCELLED).to_string());
            }
            if !deferred[i].is_empty() {
                log(tf!("  [{}] creando índices secundarios...", pair.target));
                let started = std::time::Instant::now();
                let mut ok = true;
                for sql in std::mem::take(&mut deferred[i]) {
                    if let Err(e) = dst.exec(&sql) {
                        ok = false;
                        bad[i] = true;
                        report(o, log, &mut errors, &pair.source, tf!("[{}] índices: {}", pair.target, e))?;
                    }
                }
                if ok {
                    log(tf!("  [{}] Índices secundarios creados ({} s)", pair.target, format!("{:.1}", started.elapsed().as_secs_f64())));
                    if dd == Dialect::Pg {
                        // Fresh statistics for the planner after a bulk load.
                        let _ = dst.exec(&format!("ANALYZE {}", dd.table(&job.dst_db, &pair.target)));
                    }
                }
            }
            let (stmts, notes) = extra_statements(job, sd, dd, pair, design);
            for note in notes {
                log(format!("  [{}] {note}", pair.target));
            }
            for (what, sql) in stmts {
                match dst.exec(&sql) {
                    Ok(()) => log(format!("  [{}] {what}", pair.target)),
                    Err(e) => {
                        bad[i] = true;
                        report(o, log, &mut errors, &pair.source, format!("[{}] {what}: {e}", pair.target))?;
                    }
                }
            }
        }
    }

    let ok_tables = bad.iter().filter(|b| !**b).count();
    let msg = tf!("Transferencia terminada: {} tabla(s), {} registro(s){}", ok_tables, total_rows, if errors > 0 { tf!(", {} error(es)", errors) } else { String::new() });
    log(msg.clone());
    Ok(msg)
}

/// Reads the source design, then drops and creates the target table as asked.
fn prepare_table(
    job: &TransferJob,
    dst: &mut Sess,
    sd: Dialect,
    dd: Dialect,
    pair: &TablePair,
    defer: bool,
    log: &dyn Fn(String),
) -> Result<(TableDesignData, Vec<String>), String> {
    let o = &job.opts;
    let design = db::fetch_table_design(&job.src, &job.src_db, &pair.source)?;
    let mut later = Vec::new();
    if dd == Dialect::Pg {
        if let Some((schema, _)) = pair.target.split_once('.') {
            dst.exec(&format!("CREATE SCHEMA IF NOT EXISTS {}", dd.q(schema)))?;
        }
    }
    if o.drop_target_first {
        dst.exec(&drop_table_sql(dd, &job.dst_db, &pair.target))?;
        log(tr("  Tabla de destino eliminada").into());
    }
    if o.create_tables {
        let mut stmts = create_statements(sd, dd, &job.dst_db, &pair.target, &design, o);
        if defer {
            let fq = dd.table(&job.dst_db, &pair.target);
            (stmts, later) = defer_secondary_indexes(dd, &fq, stmts, o);
        }
        for st in stmts {
            dst.exec(&st)?;
        }
        log(tr("  Estructura creada").into());
    }
    Ok((design, later))
}

/// Copies the rows of every prepared table, with the locks and transactions
/// the options ask for. Returns the number of rows copied.
#[allow(clippy::too_many_arguments)]
fn copy_all_rows(
    job: &TransferJob,
    dst: &mut Sess,
    sd: Dialect,
    dd: Dialect,
    designs: &[Option<TableDesignData>],
    bad: &mut [bool],
    errors: &mut usize,
    log: &dyn Fn(String),
) -> Result<u64, String> {
    let o = &job.opts;
    let todo: Vec<usize> = (0..job.tables.len()).filter(|&i| designs[i].is_some()).collect();
    if todo.is_empty() {
        return Ok(0);
    }
    let mut src = Sess::open(&job.src, &job.src_db)?;
    let mut setvals: Vec<String> = Vec::new();
    // Freshly created tables receive rows that were unique in the source:
    // InnoDB may skip the uniqueness checks of secondary indexes meanwhile.
    let fresh = o.create_tables && !o.insert_ignore && !o.insert_replace;
    if dd == Dialect::My && fresh {
        dst.setting("SET unique_checks=0", false)?;
    }

    if o.lock_source {
        let names: Vec<String> = todo.iter().map(|&i| sd.table(&job.src_db, &job.tables[i].source)).collect();
        match sd {
            Dialect::Ms => {}
            Dialect::My => {
                src.exec(&format!("LOCK TABLES {}", names.iter().map(|t| format!("{t} READ")).collect::<Vec<_>>().join(", ")))?;
                src.locked = true;
            }
            Dialect::Pg => {
                src.begin()?;
                src.exec(&format!("LOCK TABLE {} IN SHARE MODE", names.join(", ")))?;
            }
        }
        log(tr("Tablas de origen bloqueadas").into());
    }
    let my_lock = o.lock_target && dd == Dialect::My;
    if my_lock {
        // LOCK TABLES and transactions: autocommit off, COMMIT by hand
        // (START TRANSACTION would release the locks).
        dst.exec("SET autocommit=0")?;
        dst.no_autocommit = true;
        let names: Vec<String> = todo.iter().map(|&i| dd.table(&job.dst_db, &job.tables[i].target)).collect();
        dst.exec(&format!("LOCK TABLES {}", names.iter().map(|t| format!("{t} WRITE")).collect::<Vec<_>>().join(", ")))?;
        dst.locked = true;
        log(tr("Tablas de destino bloqueadas").into());
    }
    if o.single_transaction {
        dst.begin()?;
        log(tr("Transacción única iniciada").into());
    }
    let mut total = 0u64;
    for &i in &todo {
        let pair = &job.tables[i];
        let design = designs[i].as_ref().unwrap();
        if job.cancelled() {
            log(tr(CANCELLED).to_string());
            return Err(tr(CANCELLED).to_string());
        }
        log(tf!("[{}] registros", pair.target));
        if o.single_transaction {
            dst.exec("SAVEPOINT navicraft_tabla")?;
        }
        match copy_rows(job, &mut src, dst, sd, dd, pair, design, log, &mut setvals) {
            Ok(n) => {
                total += n;
                if o.single_transaction {
                    dst.exec("RELEASE SAVEPOINT navicraft_tabla")?;
                }
            }
            Err(e) if e == tr(CANCELLED) => {
                log(tr(CANCELLED).to_string());
                return Err(tr(CANCELLED).to_string());
            }
            Err(e) => {
                bad[i] = true;
                if o.single_transaction {
                    let _ = dst.exec("ROLLBACK TO SAVEPOINT navicraft_tabla");
                }
                report(o, log, errors, &pair.source, e)?;
            }
        }
    }
    if dst.in_tx {
        dst.commit()?;
        if o.single_transaction {
            log(tr("Transacción única confirmada").into());
        }
    }
    if my_lock {
        dst.exec("UNLOCK TABLES")?;
        dst.locked = false;
        dst.exec("SET autocommit=1")?;
        dst.no_autocommit = false;
    }
    if src.in_tx {
        src.commit()?;
    }
    if src.locked {
        src.exec("UNLOCK TABLES")?;
        src.locked = false;
    }
    // Identity sequences past the copied values (outside any transaction:
    // a failure here must not undo the rows).
    for st in setvals {
        let _ = dst.exec(&st);
    }
    Ok(total)
}

/// Text of binary data for the INSERT when "formato hexadecimal de BLOB" is
/// off: the bytes as a string when they are readable text, else None (hex).
fn blob_as_text(hex: &str) -> Option<String> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect();
    let text = String::from_utf8(bytes?).ok()?;
    text.chars().all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')).then_some(text)
}

fn literal_opt(dst: Dialect, conv: Conv, v: Option<&str>, hex_blob: bool) -> String {
    if !hex_blob {
        if let Some(s) = v.filter(|s| !s.is_empty()) {
            let hex = match conv {
                Conv::HexToMy | Conv::HexToPg => Some(s),
                Conv::ByteaToMy => s.strip_prefix("\\x"),
                _ => None,
            };
            if let Some(text) = hex.and_then(blob_as_text) {
                return match dst {
                    Dialect::Ms => dst.lit(Some(&text)),
                    Dialect::My => format!("_binary{}", db::quote_sql_string(&text)),
                    Dialect::Pg => format!("{}::bytea", dst.lit(Some(&text.replace('\\', "\\\\")))),
                };
            }
        }
    }
    literal(dst, conv, v)
}

#[allow(clippy::too_many_arguments)]
fn copy_rows(
    job: &TransferJob,
    src: &mut Sess,
    dst: &mut Sess,
    sd: Dialect,
    dd: Dialect,
    pair: &TablePair,
    design: &TableDesignData,
    log: &dyn Fn(String),
    setvals: &mut Vec<String>,
) -> Result<u64, String> {
    let o = &job.opts;
    let plan = plan_columns(sd, dd, design, o.name_case);
    if plan.is_empty() {
        return Ok(0);
    }
    let fq_src = sd.table(&job.src_db, &pair.source);
    let fq_dst = dd.table(&job.dst_db, &pair.target);
    let outer_tx = o.single_transaction;
    let my_lock = o.lock_target && dd == Dialect::My;
    let pg_lock = o.lock_target && dd == Dialect::Pg;
    let pg_lock_sql = format!("LOCK TABLE {fq_dst} IN EXCLUSIVE MODE");
    if pg_lock && outer_tx {
        dst.exec(&pg_lock_sql)?;
    }
    if o.empty_target && !o.drop_target_first {
        // TRUNCATE commits on MySQL: inside a transaction or a lock, DELETE.
        let sql = if dd == Dialect::My && (outer_tx || my_lock) {
            format!("DELETE FROM {fq_dst}")
        } else {
            format!("TRUNCATE TABLE {fq_dst}")
        };
        dst.exec(&sql)?;
        if my_lock && !outer_tx {
            dst.exec("COMMIT")?;
        }
        log(tr("  Tabla de destino vaciada").into());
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
    // PostgreSQL ON CONFLICT and REPLACE need the column list.
    let col_list = if o.complete_inserts || (dd == Dialect::Pg && (o.insert_ignore || o.insert_replace)) {
        format!(" ({})", target_cols.join(", "))
    } else {
        String::new()
    };
    let per = if o.extended_inserts { o.rows_per_insert.max(1) } else { 1 };
    let mut max_bytes = max_statement_bytes(&job.dst);
    if o.limit_statement_size {
        max_bytes = max_bytes.min(o.max_statement_kb.max(1) * 1024);
    }
    // INSERT / REPLACE / IGNORE / DELAYED
    let mut delayed = o.delayed_inserts && dd == Dialect::My;
    let verb = |delayed: bool| -> String {
        match dd {
            Dialect::Ms => "INSERT".into(),
            Dialect::My => {
                let mut v = String::from(if o.insert_replace { "REPLACE" } else { "INSERT" });
                if delayed {
                    v.push_str(" DELAYED");
                }
                if o.insert_ignore && !o.insert_replace {
                    v.push_str(" IGNORE");
                }
                v
            }
            Dialect::Pg => "INSERT".into(),
        }
    };
    let tail = match dd {
        Dialect::Ms => String::new(),
        Dialect::My => String::new(),
        Dialect::Pg if o.insert_replace => {
            let pk_dst: Vec<String> = pk.iter().map(|n| dd.q(&convert_name(n, o.name_case))).collect();
            if pk_dst.is_empty() {
                log(tr("  Sin clave primaria: no se puede reemplazar, se insertan los registros.").into());
                String::new()
            } else {
                let sets: Vec<String> = target_cols
                    .iter()
                    .filter(|c| !pk_dst.contains(c))
                    .map(|c| format!("{c} = EXCLUDED.{c}"))
                    .collect();
                if sets.is_empty() {
                    format!(" ON CONFLICT ({}) DO NOTHING", pk_dst.join(", "))
                } else {
                    format!(" ON CONFLICT ({}) DO UPDATE SET {}", pk_dst.join(", "), sets.join(", "))
                }
            }
        }
        Dialect::Pg if o.insert_ignore => " ON CONFLICT DO NOTHING".into(),
        Dialect::Pg => String::new(),
    };
    let head_for = |delayed: bool| format!("{} INTO {fq_dst}{col_list} VALUES ", verb(delayed));
    // Rows per page: starts at 1000 and follows the size of the rows, so
    // each short query brings about PAGE_TARGET_BYTES (big rows, small pages).
    let mut page = 1000u64;
    let mut offset = 0u64;
    let mut after: Option<Vec<String>> = None;
    let mut count = 0u64;
    // A batch may be sent again on a new connection when it ran in a
    // transaction of its own (a cut undoes all of it).
    let dst_retry = !outer_tx && !my_lock && (o.use_transaction || pg_lock);
    loop {
        if job.cancelled() {
            return Err(tr(CANCELLED).to_string());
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
        let mut attempt = 0usize;
        let rows = loop {
            match src.s.query(&sql) {
                Ok((_, rows)) => break rows,
                Err(e) if connection_lost(&e) && src.can_reopen() && attempt < RETRY_WAITS.len() => {
                    log(tf!("  Conexión de origen perdida tras {} registro(s): reintento {} de {} en {} s ({})",
                        count,
                        attempt + 1,
                        RETRY_WAITS.len(),
                        RETRY_WAITS[attempt],
                        e.lines().next().unwrap_or("")
                    ));
                    retry_wait(job, RETRY_WAITS[attempt])?;
                    attempt += 1;
                    if let Err(e2) = src.reopen(&job.src, &job.src_db) {
                        log(tf!("  No se pudo reconectar: {}", e2));
                    } else {
                        log(tr("  Reconectado al origen: se continúa desde el último registro copiado").into());
                    }
                }
                Err(e) => return Err(e),
            }
        };
        if rows.is_empty() {
            break;
        }
        let asked = page;
        let bytes: usize = rows.iter().map(|r| r.iter().map(|v| v.as_ref().map_or(4, |s| s.len() + 3)).sum::<usize>()).sum();
        let per_row = (bytes / rows.len()).max(1);
        page = ((PAGE_TARGET_BYTES / per_row) as u64).clamp(PAGE_MIN_ROWS, PAGE_MAX_ROWS);
        let build = |delayed: bool| {
            insert_statements(&head_for(delayed), &tail, &rows, per, max_bytes, |r| {
                let vals: Vec<String> = r
                    .iter()
                    .zip(plan.iter())
                    .map(|(v, p)| literal_opt(dd, p.conv, v.as_deref(), o.hex_blob))
                    .collect();
                format!("({})", vals.join(", "))
            })
        };
        if job.cancelled() {
            return Err(tr(CANCELLED).to_string());
        }
        let mut stmts = build(delayed);
        let mut result = write_batch(dst, o, outer_tx, my_lock, pg_lock, &pg_lock_sql, &stmts);
        if delayed && result.as_ref().is_err_and(|e| e.to_ascii_uppercase().contains("DELAYED")) {
            // MariaDB refuses DELAYED on InnoDB and other engines.
            log(tr("  El motor de la tabla no admite INSERT DELAYED: se usa INSERT normal.").into());
            delayed = false;
            stmts = build(false);
            result = write_batch(dst, o, outer_tx, my_lock, pg_lock, &pg_lock_sql, &stmts);
        }
        let mut attempt = 0usize;
        while let Err(e) = &result {
            if !(dst_retry && connection_lost(e) && dst.can_reopen() && attempt < RETRY_WAITS.len()) {
                break;
            }
            log(tf!("  Conexión de destino perdida tras {} registro(s): reintento {} de {} en {} s ({})",
                count,
                attempt + 1,
                RETRY_WAITS.len(),
                RETRY_WAITS[attempt],
                e.lines().next().unwrap_or("")
            ));
            retry_wait(job, RETRY_WAITS[attempt])?;
            attempt += 1;
            match dst.reopen(&job.dst, &job.dst_db) {
                Ok(()) => {
                    log(tr("  Reconectado al destino: se reenvía el último lote").into());
                    result = write_batch(dst, o, outer_tx, my_lock, pg_lock, &pg_lock_sql, &stmts);
                }
                Err(e2) => log(tf!("  No se pudo reconectar: {}", e2)),
            }
        }
        result?;
        count += rows.len() as u64;
        log(tf!("  {} registro(s) copiados", count));
        if (rows.len() as u64) < asked {
            break;
        }
        if keyset {
            let last = rows.last().map(|r| r[plan.len()..].to_vec()).unwrap_or_default();
            match last.into_iter().collect::<Option<Vec<String>>>() {
                Some(k) if k.len() == pk_q.len() => after = Some(k),
                _ => return Err(tr("No se pudo leer la clave primaria de la última fila copiada.").into()),
            }
        }
        offset += rows.len() as u64;
    }
    if dd == Dialect::Pg && o.create_tables && o.include_auto_increment {
        // move identity sequences past the copied values
        for c in &design.columns {
            if c.extra.to_ascii_lowercase().contains("auto_increment") {
                let col = convert_name(&c.name, o.name_case);
                setvals.push(format!(
                    "SELECT setval(pg_get_serial_sequence({}, {}), COALESCE((SELECT MAX({}) FROM {fq_dst}), 0) + 1, false)",
                    dd.lit(Some(&fq_dst)),
                    dd.lit(Some(&col)),
                    dd.q(&col)
                ));
            }
        }
    }
    Ok(count)
}

/// Writes one batch of INSERTs: inside the transfer's transaction, under
/// MySQL's LOCK TABLES (committed by hand), in a transaction of its own, or
/// statement by statement.
fn write_batch(
    dst: &mut Sess,
    o: &TransferOptions,
    outer_tx: bool,
    my_lock: bool,
    pg_lock: bool,
    pg_lock_sql: &str,
    stmts: &[String],
) -> Result<(), String> {
    if outer_tx {
        return stmts.iter().try_for_each(|s| dst.exec(s));
    }
    if my_lock {
        for s in stmts {
            if let Err(e) = dst.exec(s) {
                let _ = dst.exec("ROLLBACK");
                return Err(e);
            }
            if !o.use_transaction {
                dst.exec("COMMIT")?;
            }
        }
        return dst.exec("COMMIT");
    }
    if o.use_transaction || pg_lock {
        dst.begin()?;
        if pg_lock {
            if let Err(e) = dst.exec(pg_lock_sql) {
                dst.rollback();
                return Err(e);
            }
        }
        for s in stmts {
            if let Err(e) = dst.exec(s) {
                dst.rollback();
                return Err(e);
            }
        }
        return dst.commit();
    }
    stmts.iter().try_for_each(|s| dst.exec(s))
}

/// Foreign keys, checks and triggers to create after the rows, as
/// (description, SQL), and notes on what can't be copied.
fn extra_statements(
    job: &TransferJob,
    sd: Dialect,
    dd: Dialect,
    pair: &TablePair,
    design: &TableDesignData,
) -> (Vec<(String, String)>, Vec<String>) {
    let o = &job.opts;
    let case = o.name_case;
    let fq = dd.table(&job.dst_db, &pair.target);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let inline = uses_show_create(sd, dd, design, o);
    // PostgreSQL source: constraints as pg_get_constraintdef writes them.
    let pg_constraints = |kind: &str| -> Vec<(String, String)> {
        let sql = format!(
            "SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid = {}::regclass AND contype = '{kind}' ORDER BY conname",
            sd.lit(Some(&sd.table(&job.src_db, &pair.source)))
        );
        db::query_rows(&job.src, Some(&job.src_db), &sql)
            .map(|(_, rows)| {
                rows.into_iter()
                    .filter_map(|r| Some((r.first()?.clone()?, r.get(1)?.clone()?)))
                    .collect()
            })
            .unwrap_or_default()
    };

    if o.include_foreign_keys && !inline {
        match (sd, dd) {
            (Dialect::Ms, _) | (_, Dialect::Ms) => {}
            (Dialect::My, _) => {
                for fk in &design.foreign_keys {
                    let ref_t = target_table_name(sd, dd, &fk.ref_table, case);
                    let ref_fq = if fk.ref_db.is_empty() || fk.ref_db == job.src_db {
                        dd.table(&job.dst_db, &ref_t)
                    } else if dd == Dialect::My {
                        dd.table(&fk.ref_db, &ref_t)
                    } else {
                        notes.push(tf!("Clave foránea {} omitida: apunta a otra base de datos ({}).", fk.name, fk.ref_db));
                        continue;
                    };
                    let cols = |v: &[String]| v.iter().map(|c| dd.q(&convert_name(c, case))).collect::<Vec<_>>().join(", ");
                    let mut sql = format!(
                        "ALTER TABLE {fq} ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {ref_fq} ({})",
                        dd.q(&convert_name(&fk.name, case)),
                        cols(&fk.columns),
                        cols(&fk.ref_columns)
                    );
                    for (k, rule) in [("DELETE", &fk.on_delete), ("UPDATE", &fk.on_update)] {
                        if !rule.is_empty() {
                            sql.push_str(&format!(" ON {k} {rule}"));
                        }
                    }
                    out.push((tf!("Clave foránea {} creada", fk.name), sql));
                }
            }
            (Dialect::Pg, Dialect::Pg) => {
                for (name, def) in pg_constraints("f") {
                    out.push((
                        tf!("Clave foránea {} creada", name),
                        format!("ALTER TABLE {fq} ADD CONSTRAINT {} {def}", dd.q(&convert_name(&name, case))),
                    ));
                }
            }
            (Dialect::Pg, Dialect::My) => {
                if !pg_constraints("f").is_empty() {
                    notes.push(tr("Claves foráneas omitidas: no se traducen de PostgreSQL a MySQL.").into());
                }
            }
        }
    }

    if o.include_checks && !inline {
        match (sd, dd) {
            (Dialect::Ms, _) | (_, Dialect::Ms) => {}
            (Dialect::My, Dialect::My) => {
                for c in &design.checks {
                    out.push((
                        tf!("Comprobación {} creada", c.name),
                        format!("ALTER TABLE {fq} ADD CONSTRAINT {} CHECK ({})", dd.q(&convert_name(&c.name, case)), c.clause),
                    ));
                }
            }
            (Dialect::Pg, Dialect::Pg) => {
                for (name, def) in pg_constraints("c") {
                    out.push((
                        tf!("Comprobación {} creada", name),
                        format!("ALTER TABLE {fq} ADD CONSTRAINT {} {def}", dd.q(&convert_name(&name, case))),
                    ));
                }
            }
            (Dialect::My, Dialect::Pg) => {
                if !design.checks.is_empty() {
                    notes.push(tr("Comprobaciones omitidas: no se traducen de MySQL a PostgreSQL.").into());
                }
            }
            (Dialect::Pg, Dialect::My) => {
                if !pg_constraints("c").is_empty() {
                    notes.push(tr("Comprobaciones omitidas: no se traducen de PostgreSQL a MySQL.").into());
                }
            }
        }
    }

    if o.include_triggers {
        match (sd, dd) {
            (Dialect::Ms, _) | (_, Dialect::Ms) => {}
            (Dialect::My, Dialect::My) => {
                for t in &design.triggers {
                    let name = convert_name(&t.name, case);
                    let ddl = if o.include_definer {
                        match db::fetch_object_ddl(&job.src, &job.src_db, "TRIGGER", &t.name) {
                            Ok(d) => retarget_trigger(&d, &fq),
                            Err(e) => {
                                notes.push(tf!("Trigger {} omitido: {}", t.name, e));
                                continue;
                            }
                        }
                    } else {
                        format!(
                            "CREATE TRIGGER {} {} {} ON {fq} FOR EACH ROW {}",
                            dd.q(&name),
                            t.timing,
                            t.event,
                            t.body
                        )
                    };
                    if o.drop_target_first {
                        out.push((
                            tf!("Trigger {} anterior eliminado", name),
                            format!("{} {}.{}", ["DROP", "TRIGGER IF EXISTS"].join(" "), dd.q(&job.dst_db), dd.q(&name)),
                        ));
                    }
                    out.push((tf!("Trigger {} creado", name), ddl));
                }
            }
            (Dialect::Pg, Dialect::Pg) => {
                let sql = format!(
                    "SELECT tgname, pg_get_triggerdef(oid) FROM pg_trigger WHERE tgrelid = {}::regclass AND NOT tgisinternal ORDER BY tgname",
                    sd.lit(Some(&sd.table(&job.src_db, &pair.source)))
                );
                if let Ok((_, rows)) = db::query_rows(&job.src, Some(&job.src_db), &sql) {
                    for r in rows {
                        let (Some(Some(name)), Some(Some(def))) = (r.first(), r.get(1)) else { continue };
                        if o.drop_target_first {
                            out.push((
                                tf!("Trigger {} anterior eliminado", name),
                                format!("{} {} ON {fq}", ["DROP", "TRIGGER IF EXISTS"].join(" "), dd.q(name)),
                            ));
                        }
                        out.push((tf!("Trigger {} creado", name), retarget_trigger(def, &fq)));
                    }
                }
            }
            (Dialect::My, Dialect::Pg) => {
                if !design.triggers.is_empty() {
                    notes.push(tr("Triggers omitidos: no se traducen de MySQL a PostgreSQL.").into());
                }
            }
            // The PostgreSQL design carries no trigger list: nothing to warn about.
            (Dialect::Pg, Dialect::My) => {}
        }
    }
    (out, notes)
}

/// Points a CREATE TRIGGER at the target table: replaces what follows " ON "
/// up to "FOR EACH" / "REFERENCING" / "FROM" / "NOT DEFERRABLE"...
fn retarget_trigger(ddl: &str, fq: &str) -> String {
    let up = ddl.to_ascii_uppercase();
    let Some(t) = up.find(" TRIGGER ") else { return ddl.to_string() };
    let Some(on) = up[t..].find(" ON ").map(|p| t + p + 4) else { return ddl.to_string() };
    let end = [" FOR EACH ", " REFERENCING ", " FROM ", " NOT DEFERRABLE", " DEFERRABLE", " FOR ", " EXECUTE "]
        .iter()
        .filter_map(|k| up[on..].find(k).map(|p| on + p))
        .min()
        .unwrap_or(ddl.len());
    format!("{}{fq}{}", &ddl[..on], &ddl[end..])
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
fn insert_statements<R>(head: &str, tail: &str, rows: &[R], per: usize, max_bytes: usize, tuple: impl Fn(&R) -> String) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0usize;
    for r in rows {
        let t = tuple(r);
        if n > 0 && (n >= per || cur.len() + 2 + t.len() + tail.len() > max_bytes) {
            cur.push_str(tail);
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
        cur.push_str(tail);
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
    Ok(tf!("{} tabla(s) pegada(s) en `{}` ({})", done, dst_db, if with_data { tr("estructura y datos") } else { tr("solo estructura") }))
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
        Dialect::Ms => {
            if all_int {
                "bigint".into()
            } else if all_num {
                "float".into()
            } else if max_len <= 4000 {
                format!("nvarchar({})", max_len.max(1).next_power_of_two().clamp(50, 4000))
            } else {
                "nvarchar(max)".into()
            }
        }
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
        return Err(tr("No hay campos relacionados para importar.").into());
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
        log(tf!("Tabla {} creada", job.table));
    } else if job.replace {
        db::run_statements(b, Some(db_name), &[format!("DELETE FROM {fq}")])?;
        log(tr("Contenido anterior borrado").into());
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
        db::run_in_transaction(b, Some(db_name), &stmts).map_err(|e| tf!("Error tras {} registro(s): {}", done, e))?;
        done += batch.len();
        log(tf!("{} registro(s) importados", done));
    }
    Ok(tf!("Importación terminada: {} registro(s) en {}", done, job.table))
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
        let (cols, rows) = db::query_rows(b, Some(db_name), &format!("SELECT * FROM {fq}{w}{o}{}", d.page(!o.is_empty(), page, offset)))?;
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
            log(tf!("{} registro(s) exportados", count));
        }
        if (rows.len() as u64) < page {
            break;
        }
        offset += page;
    }
    writer.finish()?;
    Ok(tf!("Exportados {} registro(s) a {}", count, job.path.display()))
}

/// Writes rows already loaded (a query result) to a file.
pub fn export_loaded_rows(
    columns: &[String],
    rows: &[Vec<Option<String>>],
    job: &ExportJob,
    log: &dyn Fn(String),
) -> Result<String, String> {
    let mut writer = crate::fileio::TableWriter::create(&job.path, job.format, job.delimiter, job.quote, &job.table)?;
    if job.header {
        let h: Vec<Option<String>> = columns.iter().map(|c| Some(c.clone())).collect();
        writer.write_row(&h, true, "")?;
    }
    for (i, r) in rows.iter().enumerate() {
        writer.write_row(r, false, &job.null_text)?;
        if (i + 1) % 5000 == 0 {
            log(tf!("{} registro(s) exportados", i + 1));
        }
    }
    writer.finish()?;
    log(tf!("{} registro(s) exportados", rows.len()));
    Ok(tf!("Exportados {} registro(s) a {}", rows.len(), job.path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_respect_row_count_and_size() {
        let rows: Vec<String> = (0..10).map(|i| format!("({i})")).collect();
        let st = insert_statements("INSERT INTO t VALUES ", "", &rows, 4, 1 << 20, |r| r.clone());
        assert_eq!(st.len(), 3);
        assert_eq!(st[0], "INSERT INTO t VALUES (0), (1), (2), (3)");
        assert_eq!(st[2], "INSERT INTO t VALUES (8), (9)");
        // Size cap: 'x' * 100 per row, at most ~250 bytes per statement.
        let big: Vec<String> = (0..6).map(|_| format!("('{}')", "x".repeat(100))).collect();
        let st = insert_statements("INSERT INTO t VALUES ", "", &big, 2000, 250, |r| r.clone());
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

    const DDL: &str = "CREATE TABLE `alumnos` (\n  `id` int(11) NOT NULL AUTO_INCREMENT,\n  `nombre` varchar(255) CHARACTER SET latin1 COLLATE latin1_swedish_ci DEFAULT NULL COMMENT 'con COLLATE x y ''DEFAULT''',\n  `tipo` enum('a b','c') COLLATE utf8mb4_bin NOT NULL DEFAULT 'a b',\n  `j` longtext CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT NULL CHECK (json_valid(`j`)),\n  `cid` int(11) DEFAULT NULL,\n  PRIMARY KEY (`id`),\n  KEY `fk_c` (`cid`),\n  CONSTRAINT `fk_c` FOREIGN KEY (`cid`) REFERENCES `carreras` (`id`) ON DELETE CASCADE,\n  CONSTRAINT `chk` CHECK (`id` > 0)\n) ENGINE=InnoDB AUTO_INCREMENT=12 DEFAULT CHARSET=latin1 COLLATE=latin1_swedish_ci ROW_FORMAT=DYNAMIC COMMENT='tabla de alumnos'";

    #[test]
    fn show_create_without_charset_uses_target_defaults() {
        let o = TransferOptions { include_charset: false, ..Default::default() };
        let body = rewrite_show_create(DDL, &o).unwrap();
        let up = body.to_ascii_uppercase();
        // No charset or collation left outside quoted texts.
        let outside: String = body.split('\'').step_by(2).collect::<String>().to_ascii_uppercase();
        assert!(!outside.contains("CHARACTER SET"), "{body}");
        assert!(!outside.contains("COLLATE"), "{body}");
        assert!(!outside.contains("CHARSET"), "{body}");
        // Comments, enum values, defaults and checks stay intact.
        assert!(body.contains("COMMENT 'con COLLATE x y ''DEFAULT'''"), "{body}");
        assert!(body.contains("enum('a b','c') NOT NULL DEFAULT 'a b'"), "{body}");
        assert!(body.contains("CHECK (json_valid(`j`))"), "{body}");
        assert!(up.contains("ENGINE=INNODB") && up.contains("COMMENT='TABLA DE ALUMNOS'"), "{body}");
        // Other table options are off by default.
        assert!(!up.contains("ROW_FORMAT"), "{body}");
    }

    #[test]
    fn show_create_keeps_charset_when_asked() {
        let o = TransferOptions { include_other_options: true, ..Default::default() };
        let body = rewrite_show_create(DDL, &o).unwrap();
        assert!(body.contains("`nombre` varchar(255) CHARACTER SET latin1 COLLATE latin1_swedish_ci DEFAULT NULL"), "{body}");
        assert!(body.contains("DEFAULT CHARSET=latin1 COLLATE=latin1_swedish_ci ROW_FORMAT=DYNAMIC"), "{body}");
        assert!(body.contains("CONSTRAINT `fk_c` FOREIGN KEY"), "{body}");
    }

    #[test]
    fn show_create_options_drop_parts() {
        let o = TransferOptions {
            include_indexes: false,
            include_foreign_keys: false,
            include_checks: false,
            include_defaults: false,
            include_auto_increment: false,
            include_engine: false,
            name_case: NameCase::Upper,
            ..Default::default()
        };
        let body = rewrite_show_create(DDL, &o).unwrap();
        assert!(!body.contains("KEY `FK_C`"), "{body}");
        assert!(!body.contains("FOREIGN KEY"), "{body}");
        assert!(!body.contains("CHECK"), "{body}");
        assert!(!body.contains("DEFAULT NULL") && !body.contains("DEFAULT 'a b'"), "{body}");
        assert!(!body.contains("AUTO_INCREMENT") && !body.contains("ENGINE="), "{body}");
        assert!(body.contains("`ID` int(11) NOT NULL"), "{body}");
        assert!(body.contains("PRIMARY KEY (`ID`)"), "{body}");
        assert!(body.contains("enum('a b','c')"), "{body}");
    }

    #[test]
    fn trigger_points_at_target() {
        let my = "CREATE DEFINER=`root`@`%` TRIGGER `t1` BEFORE INSERT ON `alumnos` FOR EACH ROW SET NEW.id = 1";
        assert_eq!(
            retarget_trigger(my, "`dst`.`ALUMNOS`"),
            "CREATE DEFINER=`root`@`%` TRIGGER `t1` BEFORE INSERT ON `dst`.`ALUMNOS` FOR EACH ROW SET NEW.id = 1"
        );
        let pg = "CREATE TRIGGER t2 AFTER UPDATE ON public.alumnos FOR EACH ROW EXECUTE FUNCTION f()";
        assert_eq!(
            retarget_trigger(pg, "\"s\".\"a\""),
            "CREATE TRIGGER t2 AFTER UPDATE ON \"s\".\"a\" FOR EACH ROW EXECUTE FUNCTION f()"
        );
    }

    #[test]
    fn blobs_as_text_only_when_readable() {
        assert_eq!(blob_as_text("686F6C61").as_deref(), Some("hola"));
        assert_eq!(blob_as_text("00FF"), None);
        assert_eq!(literal_opt(Dialect::My, Conv::HexToMy, Some("686F6C61"), false), "_binary'hola'");
        assert_eq!(literal_opt(Dialect::My, Conv::HexToMy, Some("686F6C61"), true), "0x686F6C61");
        assert_eq!(literal_opt(Dialect::Pg, Conv::HexToPg, Some("615C62"), false), r"'a\\b'::bytea");
    }

    #[test]
    fn insert_tail_is_appended() {
        let rows = vec!["(1)".to_string(), "(2)".to_string()];
        let st = insert_statements("INSERT INTO t VALUES ", " ON CONFLICT DO NOTHING", &rows, 1, 1 << 20, |r| r.clone());
        assert_eq!(st, ["INSERT INTO t VALUES (1) ON CONFLICT DO NOTHING", "INSERT INTO t VALUES (2) ON CONFLICT DO NOTHING"]);
    }

    #[test]
    fn secondary_indexes_are_deferred() {
        let o = TransferOptions::default();
        let create = "CREATE TABLE `d`.`t` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  `a` varchar(10) DEFAULT 'x,\ny',\n  `b` int,\n  PRIMARY KEY (`id`),\n  UNIQUE KEY `ua` (`a`),\n  KEY `kb` (`b`),\n  FULLTEXT KEY `fa` (`a`)\n) ENGINE=InnoDB".to_string();
        let (now, later) = defer_secondary_indexes(Dialect::My, "`d`.`t`", vec![create.clone()], &o);
        assert_eq!(now.len(), 1);
        assert!(now[0].contains("PRIMARY KEY (`id`)\n) ENGINE=InnoDB"), "{}", now[0]);
        assert!(!now[0].contains("KEY `kb`") && !now[0].contains("`ua`"));
        assert!(now[0].contains("DEFAULT 'x,\ny'"));
        assert_eq!(later, ["ALTER TABLE `d`.`t` ADD UNIQUE KEY `ua` (`a`), ADD KEY `kb` (`b`), ADD FULLTEXT KEY `fa` (`a`)"]);

        // INSERT IGNORE needs the unique keys while inserting.
        let ig = TransferOptions { insert_ignore: true, ..Default::default() };
        let (now, later) = defer_secondary_indexes(Dialect::My, "`d`.`t`", vec![create], &ig);
        assert!(now[0].contains("UNIQUE KEY `ua`"));
        assert_eq!(later, ["ALTER TABLE `d`.`t` ADD KEY `kb` (`b`), ADD FULLTEXT KEY `fa` (`a`)"]);

        // AUTO_INCREMENT outside the primary key keeps its index.
        let c2 = "CREATE TABLE `t` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  `c` int,\n  PRIMARY KEY (`c`),\n  KEY `kid` (`id`),\n  KEY `kc` (`c`)\n)".to_string();
        let (now, later) = defer_secondary_indexes(Dialect::My, "`t`", vec![c2], &o);
        assert!(now[0].contains("KEY `kid` (`id`)"));
        assert_eq!(later, ["ALTER TABLE `t` ADD KEY `kc` (`c`)"]);

        // Separate CREATE INDEX statements (PostgreSQL).
        let (now, later) = defer_secondary_indexes(
            Dialect::Pg,
            "\"public\".\"t\"",
            vec!["CREATE TABLE x (a int)".into(), "CREATE INDEX \"i\" ON x (a)".into(), "COMMENT ON TABLE x IS 'c'".into()],
            &o,
        );
        assert_eq!(now, ["CREATE TABLE x (a int)", "COMMENT ON TABLE x IS 'c'"]);
        assert_eq!(later, ["CREATE INDEX \"i\" ON x (a)"]);
    }

    #[test]
    fn lost_connections_are_recognised() {
        assert!(connection_lost("Lost connection to MySQL server during query"));
        assert!(connection_lost("MySqlError { ERROR 2006 (HY000): MySQL server has gone away }"));
        assert!(connection_lost("IoError { Connection reset by peer (os error 104) }"));
        assert!(!connection_lost("Duplicate entry '1' for key 'PRIMARY'"));
    }
}
