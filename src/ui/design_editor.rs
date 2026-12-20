//! Table designer: edit fields and indexes, then generate CREATE / ALTER TABLE.

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::db::{quote_sql_string, Dialect};
use crate::models::{TableDesignData, TableOptions};
use std::collections::{HashMap, HashSet};
use crate::ui::{columns, theme};
use egui::{ComboBox, RichText};

#[derive(Clone, PartialEq)]
pub struct ColDraft {
    pub orig_name: Option<String>,
    pub name: String,
    pub col_type: String,
    pub not_null: bool,
    pub pk: bool,
    pub auto_inc: bool,
    pub default_val: String,
    pub default_expr: bool,
    pub extra: String,
    /// Character set and collation of a text field (empty: the table's).
    pub charset: String,
    pub collation: String,
    pub comment: String,
    pub generated: bool,
}

#[derive(Clone, PartialEq)]
pub struct IdxDraft {
    pub orig_name: Option<String>,
    pub name: String,
    pub kind: String,
    pub columns: String,
}

pub struct DesignEdit {
    pub table_name: String,
    pub orig_table: Option<String>,
    pub engine: String,
    orig_engine: String,
    pub cols: Vec<ColDraft>,
    orig_cols: Vec<ColDraft>,
    pub idx: Vec<IdxDraft>,
    orig_idx: Vec<IdxDraft>,
    orig_pk: Vec<String>,
    pub sel: Option<usize>,
    pub sel_idx: Option<usize>,
    /// PostgreSQL table (different SQL for CREATE / ALTER).
    pub pg: bool,
    pg_pk_name: String,
    pub fks: Vec<FkDraft>,
    orig_fks: Vec<FkDraft>,
    pub sel_fk: Option<usize>,
    pub checks: Vec<CheckDraft>,
    orig_checks: Vec<CheckDraft>,
    pub sel_check: Option<usize>,
    pub trigs: Vec<TrigDraft>,
    orig_trigs: Vec<TrigDraft>,
    pub sel_trig: Option<usize>,
    pub opts: TableOptions,
    orig_opts: TableOptions,
    /// Charset change converts the stored data too (CONVERT TO CHARACTER SET).
    pub convert_charset: bool,
    collations: Vec<(String, String, bool)>,
    /// Columns of referenced tables, for the foreign key menus.
    pub ref_cols: HashMap<(String, String), Vec<String>>,
    /// Columns the app should load into `ref_cols` (db, table).
    pub ref_cols_wanted: Option<(String, String)>,
    ref_cols_asked: HashSet<(String, String)>,
    /// Read-only connection: shown for inspection, nothing can be changed
    /// (names and texts can still be selected and copied).
    pub locked: bool,
}

#[derive(Clone, Copy)]
pub enum ColAction {
    Add,
    Insert,
    Remove,
    TogglePk,
    Up,
    Down,
}

const COMMON_TYPES_PG: [&str; 20] = [
    "integer", "bigint", "smallint", "boolean", "numeric(10,2)", "real", "double precision",
    "varchar(255)", "char(36)", "text", "date", "timestamp", "timestamptz", "time", "interval",
    "uuid", "json", "jsonb", "bytea", "inet",
];

const COMMON_TYPES: [&str; 22] = [
    "int", "bigint", "smallint", "tinyint(1)", "decimal(10,2)", "float", "double", "varchar(255)",
    "char(36)", "text", "mediumtext", "longtext", "date", "datetime", "timestamp", "time", "year",
    "json", "blob", "longblob", "enum('a','b')", "bit(1)",
];

fn bt(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

fn index_cols_sql(cols: &str) -> String {
    cols.split(',')
        .map(|c| c.trim().trim_matches('`'))
        .filter(|c| !c.is_empty())
        .map(|c| match c.split_once('(') {
            Some((n, rest)) => format!("{}({rest}", bt(n.trim())),
            None => bt(c),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl ColDraft {
    fn blank(name: &str) -> Self {
        Self {
            orig_name: None,
            name: name.to_string(),
            col_type: "varchar(255)".to_string(),
            not_null: false,
            pk: false,
            auto_inc: false,
            default_val: String::new(),
            default_expr: false,
            extra: String::new(),
            charset: String::new(),
            collation: String::new(),
            comment: String::new(),
            generated: false,
        }
    }

    fn default_sql(&self) -> Option<String> {
        let d = self.default_val.trim();
        if d.is_empty() {
            return None;
        }
        let up = d.to_ascii_uppercase();
        if up == "NULL" {
            return Some("NULL".into());
        }
        if up.starts_with("CURRENT_TIMESTAMP")
            || up.starts_with("NOW(")
            || up.starts_with("CURRENT_DATE")
            || up.starts_with("LOCALTIMESTAMP")
        {
            return Some(d.to_string());
        }
        if self.default_expr {
            return Some(if d.starts_with('(') {
                d.to_string()
            } else {
                format!("({d})")
            });
        }
        if d.starts_with('\'') || d.starts_with("b'") || d.starts_with("x'") || d.starts_with('(') {
            return Some(d.to_string());
        }
        Some(quote_sql_string(d))
    }

    fn definition(&self) -> String {
        let mut s = format!("{} {}", bt(self.name.trim()), self.col_type.trim());
        if self.is_text() {
            if !self.charset.trim().is_empty() {
                s.push_str(&format!(" CHARACTER SET {}", self.charset.trim()));
            }
            if !self.collation.trim().is_empty() {
                s.push_str(&format!(" COLLATE {}", self.collation.trim()));
            }
        }
        s.push_str(if self.not_null { " NOT NULL" } else { " NULL" });
        if let Some(d) = self.default_sql() {
            s.push_str(&format!(" DEFAULT {d}"));
        }
        if !self.extra.trim().is_empty() {
            s.push(' ');
            s.push_str(self.extra.trim());
        }
        if self.auto_inc {
            s.push_str(" AUTO_INCREMENT");
        }
        if !self.comment.is_empty() {
            s.push_str(&format!(" COMMENT {}", quote_sql_string(&self.comment)));
        }
        s
    }

    /// Same definition, ignoring the "pk" flag (handled separately).
    fn same_definition(&self, other: &ColDraft) -> bool {
        self.name == other.name
            && self.col_type == other.col_type
            && self.not_null == other.not_null
            && self.auto_inc == other.auto_inc
            && self.default_val == other.default_val
            && self.default_expr == other.default_expr
            && self.extra == other.extra
            && self.charset == other.charset
            && self.collation == other.collation
            && self.comment == other.comment
    }

    /// Types that have a character set and collation.
    pub fn is_text(&self) -> bool {
        let t = self.col_type.trim().to_ascii_lowercase();
        let base = t.split(['(', ' ']).next().unwrap_or("");
        matches!(
            base,
            "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set"
                | "nchar" | "nvarchar" | "national"
        )
    }
}

impl IdxDraft {
    fn clause(&self) -> String {
        let kind = match self.kind.as_str() {
            "UNIQUE" => "UNIQUE ",
            "FULLTEXT" => "FULLTEXT ",
            "SPATIAL" => "SPATIAL ",
            _ => "",
        };
        format!(
            "{kind}INDEX {} ({})",
            bt(self.name.trim()),
            index_cols_sql(&self.columns)
        )
    }
}

/// Foreign key being edited; column lists are comma separated.
#[derive(Clone, PartialEq)]
pub struct FkDraft {
    pub orig_name: Option<String>,
    pub name: String,
    pub columns: String,
    pub ref_db: String,
    pub ref_table: String,
    pub ref_columns: String,
    pub on_delete: String,
    pub on_update: String,
}

#[derive(Clone, PartialEq)]
pub struct CheckDraft {
    pub orig_name: Option<String>,
    pub name: String,
    pub clause: String,
}

#[derive(Clone, PartialEq)]
pub struct TrigDraft {
    pub orig_name: Option<String>,
    pub name: String,
    pub timing: String,
    pub event: String,
    pub body: String,
}

/// One statement of the plan that saves a design.
pub struct Stmt {
    pub sql: String,
    /// Run when `sql` fails, to put back what an earlier statement dropped
    /// (the original trigger, foreign keys or checks).
    pub restore: Option<String>,
    /// Has `;` inside (shown between DELIMITER lines in the preview).
    pub block: bool,
}

pub const FK_RULES: [&str; 5] = ["RESTRICT", "CASCADE", "SET NULL", "NO ACTION", "SET DEFAULT"];
const ROW_FORMATS: [&str; 8] = ["", "DEFAULT", "DYNAMIC", "FIXED", "COMPRESSED", "REDUNDANT", "COMPACT", "PAGE"];
const STATS_VALUES: [&str; 4] = ["", "DEFAULT", "0", "1"];

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|c| c.trim().trim_matches('`').to_string())
        .filter(|c| !c.is_empty())
        .collect()
}

impl FkDraft {
    fn is_complete(&self) -> bool {
        !split_list(&self.columns).is_empty()
            && !self.ref_table.trim().is_empty()
            && !split_list(&self.ref_columns).is_empty()
    }

    fn clause(&self, db: &str) -> String {
        let ref_db = if self.ref_db.trim().is_empty() { db } else { self.ref_db.trim() };
        let list = |s: &str| split_list(s).iter().map(|c| bt(c)).collect::<Vec<_>>().join(", ");
        let rule = |r: &str| if r.trim().is_empty() { "RESTRICT".to_string() } else { r.trim().to_string() };
        let named = if self.name.trim().is_empty() {
            String::new()
        } else {
            format!("CONSTRAINT {} ", bt(self.name.trim()))
        };
        format!(
            "{named}FOREIGN KEY ({}) REFERENCES {}.{} ({}) ON DELETE {} ON UPDATE {}",
            list(&self.columns),
            bt(ref_db),
            bt(self.ref_table.trim()),
            list(&self.ref_columns),
            rule(&self.on_delete),
            rule(&self.on_update)
        )
    }
}

impl CheckDraft {
    fn clause(&self) -> String {
        let named = if self.name.trim().is_empty() {
            String::new()
        } else {
            format!("CONSTRAINT {} ", bt(self.name.trim()))
        };
        format!("{named}CHECK ({})", self.clause.trim())
    }
}

impl TrigDraft {
    fn is_complete(&self) -> bool {
        !self.name.trim().is_empty() && !self.body.trim().is_empty()
    }

    fn create_sql(&self, db: &str, table: &str) -> String {
        format!(
            "CREATE TRIGGER {}.{} {} {} ON {}.{}\nFOR EACH ROW\n{}",
            bt(db),
            bt(self.name.trim()),
            self.timing,
            self.event,
            bt(db),
            bt(table),
            self.body.trim().trim_end_matches(';').trim_end()
        )
    }
}

impl DesignEdit {
    pub fn new_table() -> Self {
        let mut id = ColDraft::blank("id");
        id.col_type = "int".into();
        id.not_null = true;
        id.pk = true;
        id.auto_inc = true;
        Self {
            table_name: String::new(),
            orig_table: None,
            engine: "InnoDB".into(),
            orig_engine: "InnoDB".into(),
            cols: vec![id],
            orig_cols: Vec::new(),
            idx: Vec::new(),
            orig_idx: Vec::new(),
            orig_pk: Vec::new(),
            sel: Some(0),
            sel_idx: None,
            pg: false,
            pg_pk_name: String::new(),
            fks: Vec::new(),
            orig_fks: Vec::new(),
            sel_fk: None,
            checks: Vec::new(),
            orig_checks: Vec::new(),
            sel_check: None,
            trigs: Vec::new(),
            orig_trigs: Vec::new(),
            sel_trig: None,
            opts: TableOptions::default(),
            orig_opts: TableOptions::default(),
            convert_charset: false,
            collations: Vec::new(),
            ref_cols: HashMap::new(),
            ref_cols_wanted: None,
            ref_cols_asked: HashSet::new(),
            locked: false,
        }
    }

    pub fn from_design(table: &str, d: &TableDesignData) -> Self {
        let mut pk: Vec<(u32, String)> = d
            .indexes
            .iter()
            .filter(|i| i.key_name == "PRIMARY")
            .map(|i| (i.seq_in_index, i.column_name.clone()))
            .collect();
        pk.sort();
        let orig_pk: Vec<String> = pk.into_iter().map(|(_, n)| n).collect();

        let cols: Vec<ColDraft> = d
            .columns
            .iter()
            .map(|c| {
                let extra_l = c.extra.to_ascii_lowercase();
                let mut rest = c.extra.clone();
                for token in ["auto_increment", "AUTO_INCREMENT", "DEFAULT_GENERATED", "default_generated"] {
                    rest = rest.replace(token, "");
                }
                ColDraft {
                    orig_name: Some(c.name.clone()),
                    name: c.name.clone(),
                    col_type: c.col_type.clone(),
                    not_null: c.nullable.eq_ignore_ascii_case("NO"),
                    pk: orig_pk.contains(&c.name),
                    auto_inc: extra_l.contains("auto_increment"),
                    default_val: c.default_val.clone(),
                    default_expr: extra_l.contains("default_generated"),
                    extra: rest.trim().to_string(),
                    charset: d
                        .collations
                        .iter()
                        .find(|(_, n, _)| !c.collation.is_empty() && *n == c.collation)
                        .map(|(cs, _, _)| cs.clone())
                        .or_else(|| {
                            // Short names (MariaDB 10.10+ lists full ones): the part before "_".
                            let cl = c.collation.trim();
                            (!cl.is_empty() && cl != "NULL").then(|| cl.split('_').next().unwrap_or(cl).to_string())
                        })
                        .unwrap_or_default(),
                    collation: if c.collation == "NULL" { String::new() } else { c.collation.clone() },
                    comment: c.comment.clone(),
                    generated: extra_l.contains("generated") && !extra_l.contains("default_generated")
                        || extra_l.contains("persistent"),
                }
            })
            .collect();

        let mut idx: Vec<IdxDraft> = Vec::new();
        let mut sorted = d.indexes.clone();
        sorted.sort_by(|a, b| a.key_name.cmp(&b.key_name).then(a.seq_in_index.cmp(&b.seq_in_index)));
        for i in sorted.iter().filter(|i| i.key_name != "PRIMARY") {
            if let Some(existing) = idx.iter_mut().find(|x| x.name == i.key_name) {
                existing.columns.push_str(&format!(", {}", i.column_name));
            } else {
                let kind = if i.index_type.eq_ignore_ascii_case("FULLTEXT") {
                    "FULLTEXT"
                } else if i.index_type.eq_ignore_ascii_case("SPATIAL") {
                    "SPATIAL"
                } else if !i.non_unique {
                    "UNIQUE"
                } else {
                    "INDEX"
                };
                idx.push(IdxDraft {
                    orig_name: Some(i.key_name.clone()),
                    name: i.key_name.clone(),
                    kind: kind.into(),
                    columns: i.column_name.clone(),
                });
            }
        }

        let engine = d
            .create_ddl
            .split("ENGINE=")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .unwrap_or("InnoDB")
            .to_string();

        let fks: Vec<FkDraft> = d
            .foreign_keys
            .iter()
            .map(|f| FkDraft {
                orig_name: Some(f.name.clone()),
                name: f.name.clone(),
                columns: f.columns.join(", "),
                ref_db: f.ref_db.clone(),
                ref_table: f.ref_table.clone(),
                ref_columns: f.ref_columns.join(", "),
                on_delete: f.on_delete.clone(),
                on_update: f.on_update.clone(),
            })
            .collect();
        let checks: Vec<CheckDraft> = d
            .checks
            .iter()
            .map(|c| CheckDraft { orig_name: Some(c.name.clone()), name: c.name.clone(), clause: c.clause.clone() })
            .collect();
        let trigs: Vec<TrigDraft> = d
            .triggers
            .iter()
            .map(|t| TrigDraft {
                orig_name: Some(t.name.clone()),
                name: t.name.clone(),
                timing: t.timing.clone(),
                event: t.event.clone(),
                body: t.body.clone(),
            })
            .collect();

        Self {
            table_name: table.to_string(),
            orig_table: Some(table.to_string()),
            orig_engine: engine.clone(),
            engine,
            orig_cols: cols.clone(),
            cols,
            orig_idx: idx.clone(),
            idx,
            orig_pk,
            sel: None,
            sel_idx: None,
            pg: false,
            pg_pk_name: d
                .indexes
                .iter()
                .find(|i| i.key_name == "PRIMARY")
                .map(|i| i.comment.clone())
                .unwrap_or_default(),
            orig_fks: fks.clone(),
            fks,
            sel_fk: None,
            orig_checks: checks.clone(),
            checks,
            sel_check: None,
            orig_trigs: trigs.clone(),
            sel_trig: if trigs.is_empty() { None } else { Some(0) },
            trigs,
            opts: d.options.clone(),
            orig_opts: d.options.clone(),
            convert_charset: false,
            collations: d.collations.clone(),
            ref_cols: HashMap::new(),
            ref_cols_wanted: None,
            ref_cols_asked: HashSet::new(),
            locked: false,
        }
    }

    pub fn is_new(&self) -> bool {
        self.orig_table.is_none()
    }

    /// SQL shown in "Vista previa SQL", or None when nothing changed. Blocks
    /// with `;` inside (triggers) are wrapped in DELIMITER, so the text can be
    /// pasted as is into a query tab.
    pub fn sql(&self, db: &str) -> Option<String> {
        if self.pg {
            return self.sql_pg(db);
        }
        let plan = self.plan(db);
        if plan.is_empty() {
            return None;
        }
        let mut out = String::new();
        for st in plan {
            if st.block {
                out.push_str(&format!("DELIMITER $$\n{}$$\nDELIMITER ;\n\n", st.sql));
            } else {
                out.push_str(&format!("{};\n\n", st.sql));
            }
        }
        Some(out.trim_end().to_string())
    }

    /// Statements that apply the edits, in order (empty when nothing changed).
    pub fn plan(&self, db: &str) -> Vec<Stmt> {
        if self.pg {
            return self
                .sql_pg(db)
                .map(|s| vec![Stmt { sql: s, restore: None, block: false }])
                .unwrap_or_default();
        }
        let mut out: Vec<Stmt> = Vec::new();
        let plain = |sql: String| Stmt { sql, restore: None, block: false };
        let name = self.table_name.trim();
        if name.is_empty() {
            return out;
        }
        let cols: Vec<&ColDraft> = self.cols.iter().filter(|c| !c.name.trim().is_empty()).collect();
        let pk: Vec<String> = cols.iter().filter(|c| c.pk).map(|c| bt(c.name.trim())).collect();
        let fks: Vec<&FkDraft> = self.fks.iter().filter(|f| f.is_complete()).collect();
        let checks: Vec<&CheckDraft> = self.checks.iter().filter(|c| !c.clause.trim().is_empty()).collect();

        if self.is_new() {
            if cols.is_empty() {
                return out;
            }
            let mut defs: Vec<String> = cols.iter().map(|c| c.definition()).collect();
            if !pk.is_empty() {
                defs.push(format!("PRIMARY KEY ({})", pk.join(", ")));
            }
            for i in &self.idx {
                if !i.name.trim().is_empty() && !i.columns.trim().is_empty() {
                    defs.push(i.clause());
                }
            }
            defs.extend(fks.iter().map(|f| f.clause(db)));
            defs.extend(checks.iter().map(|c| c.clause()));
            let mut opts = vec![format!("ENGINE={}", self.engine.trim())];
            opts.extend(self.option_clauses(true));
            out.push(plain(format!(
                "CREATE TABLE {}.{} (\n  {}\n) {}",
                bt(db),
                bt(name),
                defs.join(",\n  "),
                opts.join(" ")
            )));
            for t in &self.trigs {
                if t.is_complete() {
                    out.push(Stmt { sql: t.create_sql(db, name), restore: None, block: true });
                }
            }
            return out;
        }

        let orig_table = self.orig_table.as_deref().unwrap_or(name);
        let mut clauses: Vec<String> = Vec::new();

        // Foreign keys and checks removed or changed go first: an index used
        // by a foreign key cannot be dropped before the key.
        for o in &self.orig_fks {
            let cur = self.fks.iter().find(|f| f.orig_name == o.orig_name);
            if cur.map(|c| c != o).unwrap_or(true) {
                clauses.push(format!("DROP FOREIGN KEY {}", bt(&o.name)));
            }
        }
        for o in &self.orig_checks {
            let cur = self.checks.iter().find(|c| c.orig_name == o.orig_name);
            if cur.map(|c| c != o).unwrap_or(true) {
                clauses.push(format!("DROP CONSTRAINT {}", bt(&o.name)));
            }
        }
        // Indexes removed or changed
        for o in &self.orig_idx {
            let cur = self.idx.iter().find(|i| i.orig_name.as_deref() == o.orig_name.as_deref());
            if cur.map(|c| c != o).unwrap_or(true) {
                clauses.push(format!("DROP INDEX {}", bt(&o.name)));
            }
        }
        // Columns removed
        for o in &self.orig_cols {
            if !self.cols.iter().any(|c| c.orig_name.as_deref() == Some(o.name.as_str())) {
                clauses.push(format!("DROP COLUMN {}", bt(&o.name)));
            }
        }
        // Order of the columns that remain
        let orig_seq: Vec<&str> = self
            .orig_cols
            .iter()
            .filter(|o| self.cols.iter().any(|c| c.orig_name.as_deref() == Some(o.name.as_str())))
            .map(|o| o.name.as_str())
            .collect();
        let new_seq: Vec<&str> = self.cols.iter().filter_map(|c| c.orig_name.as_deref()).collect();
        let reordered = orig_seq != new_seq;

        let mut prev: Option<&str> = None;
        for c in &cols {
            let pos = match prev {
                None => "FIRST".to_string(),
                Some(p) => format!("AFTER {}", bt(p)),
            };
            match &c.orig_name {
                None => clauses.push(format!("ADD COLUMN {} {pos}", c.definition())),
                Some(on) => {
                    let o = self.orig_cols.iter().find(|x| &x.name == on);
                    let changed = o.map(|o| !c.same_definition(o)).unwrap_or(true);
                    if !c.generated && (changed || reordered) {
                        let pos_sql = if reordered { format!(" {pos}") } else { String::new() };
                        clauses.push(format!("CHANGE COLUMN {} {}{pos_sql}", bt(on), c.definition()));
                    }
                }
            }
            prev = Some(c.name.trim());
        }

        // Primary key (compared by original names so a rename alone keeps it)
        let mut cur_pk_ids: Vec<String> = cols
            .iter()
            .filter(|c| c.pk)
            .map(|c| c.orig_name.clone().unwrap_or_else(|| format!("\u{0}{}", c.name)))
            .collect();
        let mut orig_pk_sorted = self.orig_pk.clone();
        cur_pk_ids.sort();
        orig_pk_sorted.sort();
        if cur_pk_ids != orig_pk_sorted {
            if !self.orig_pk.is_empty() {
                clauses.push("DROP PRIMARY KEY".into());
            }
            if !pk.is_empty() {
                clauses.push(format!("ADD PRIMARY KEY ({})", pk.join(", ")));
            }
        }

        // Indexes added or changed
        for i in &self.idx {
            if i.name.trim().is_empty() || i.columns.trim().is_empty() {
                continue;
            }
            let orig = self.orig_idx.iter().find(|o| o.orig_name.is_some() && o.orig_name == i.orig_name);
            if orig.map(|o| o != i).unwrap_or(true) {
                clauses.push(format!("ADD {}", i.clause()));
            }
        }

        let engine_changed =
            !self.engine.trim().is_empty() && self.engine.trim() != self.orig_engine;
        if engine_changed {
            clauses.push(format!("ENGINE={}", self.engine.trim()));
        }
        clauses.extend(self.option_clauses(false));

        if name != orig_table {
            clauses.push(format!("RENAME TO {}.{}", bt(db), bt(name)));
        }

        if !clauses.is_empty() {
            out.push(plain(format!(
                "ALTER TABLE {}.{}\n  {}",
                bt(db),
                bt(orig_table),
                clauses.join(",\n  ")
            )));
        }

        // Foreign keys and checks added or changed, in a second statement so a
        // changed one can keep its name.
        // If it fails (e.g. rows that break the new rule) the originals of
        // the changed ones, dropped above, are added back.
        let mut adds: Vec<String> = Vec::new();
        let mut originals: Vec<String> = Vec::new();
        for f in &fks {
            let orig = self.orig_fks.iter().find(|o| o.orig_name.is_some() && o.orig_name == f.orig_name);
            if orig.map(|o| o != *f).unwrap_or(true) {
                adds.push(format!("ADD {}", f.clause(db)));
                if let Some(o) = orig.filter(|o| o.is_complete()) {
                    originals.push(format!("ADD {}", o.clause(db)));
                }
            }
        }
        for c in &checks {
            let orig = self.orig_checks.iter().find(|o| o.orig_name.is_some() && o.orig_name == c.orig_name);
            if orig.map(|o| o != *c).unwrap_or(true) {
                adds.push(format!("ADD {}", c.clause()));
                if let Some(o) = orig {
                    originals.push(format!("ADD {}", o.clause()));
                }
            }
        }
        if !adds.is_empty() {
            let alter = |list: &[String]| format!("ALTER TABLE {}.{}\n  {}", bt(db), bt(name), list.join(",\n  "));
            out.push(Stmt {
                sql: alter(&adds),
                restore: if originals.is_empty() { None } else { Some(alter(&originals)) },
                block: false,
            });
        }

        // Triggers: a changed one is dropped and created again; if the new
        // version fails the original is put back.
        for o in &self.orig_trigs {
            let cur = self.trigs.iter().find(|t| t.orig_name == o.orig_name);
            if cur.map(|c| c != o).unwrap_or(true) {
                out.push(plain(format!("DROP TRIGGER IF EXISTS {}.{}", bt(db), bt(&o.name))));
            }
        }
        for t in &self.trigs {
            if !t.is_complete() {
                continue;
            }
            let orig = self.orig_trigs.iter().find(|o| o.orig_name.is_some() && o.orig_name == t.orig_name);
            if orig.map(|o| o != t).unwrap_or(true) {
                out.push(Stmt {
                    sql: t.create_sql(db, name),
                    restore: orig.map(|o| o.create_sql(db, name)),
                    block: true,
                });
            }
        }
        out
    }

    /// Table options: all that are set (new table) or only those changed.
    fn option_clauses(&self, all: bool) -> Vec<String> {
        let (o, p) = (&self.opts, &self.orig_opts);
        let mut out = Vec::new();
        let changed = |a: &str, b: &str| if all { !a.trim().is_empty() } else { a.trim() != b.trim() };
        if changed(&o.auto_increment, &p.auto_increment) && !o.auto_increment.trim().is_empty() {
            out.push(format!("AUTO_INCREMENT={}", o.auto_increment.trim()));
        }
        if changed(&o.charset, &p.charset) || changed(&o.collation, &p.collation) {
            let cs = o.charset.trim();
            let coll = o.collation.trim();
            if self.convert_charset && !all && !cs.is_empty() {
                let c = if coll.is_empty() { String::new() } else { format!(" COLLATE {coll}") };
                out.push(format!("CONVERT TO CHARACTER SET {cs}{c}"));
            } else {
                if !cs.is_empty() {
                    out.push(format!("DEFAULT CHARSET={cs}"));
                }
                if !coll.is_empty() {
                    out.push(format!("COLLATE={coll}"));
                }
            }
        }
        // Clearing a value goes back to the server default.
        for (key, cur, orig, empty) in [
            ("ROW_FORMAT", &o.row_format, &p.row_format, "DEFAULT"),
            ("AVG_ROW_LENGTH", &o.avg_row_length, &p.avg_row_length, "0"),
            ("MAX_ROWS", &o.max_rows, &p.max_rows, "0"),
            ("MIN_ROWS", &o.min_rows, &p.min_rows, "0"),
            ("KEY_BLOCK_SIZE", &o.key_block_size, &p.key_block_size, "0"),
            ("STATS_AUTO_RECALC", &o.stats_auto_recalc, &p.stats_auto_recalc, "DEFAULT"),
            ("STATS_PERSISTENT", &o.stats_persistent, &p.stats_persistent, "DEFAULT"),
            ("STATS_SAMPLE_PAGES", &o.stats_sample_pages, &p.stats_sample_pages, "DEFAULT"),
        ] {
            if changed(cur, orig) {
                let v = if cur.trim().is_empty() { empty } else { cur.trim() };
                out.push(format!("{key}={v}"));
            }
        }
        if if all { o.checksum } else { o.checksum != p.checksum } {
            out.push(format!("CHECKSUM={}", if o.checksum { 1 } else { 0 }));
        }
        if if all { !o.comment.is_empty() } else { o.comment != p.comment } {
            out.push(format!("COMMENT={}", quote_sql_string(&o.comment)));
        }
        out
    }

    fn pg_definition(c: &ColDraft) -> String {
        let d = Dialect::Pg;
        let mut s = format!("{} {}", d.q(c.name.trim()), c.col_type.trim());
        if c.auto_inc {
            s.push_str(" GENERATED BY DEFAULT AS IDENTITY");
        }
        if c.not_null {
            s.push_str(" NOT NULL");
        }
        if let Some(def) = Self::pg_default(c) {
            s.push_str(&format!(" DEFAULT {def}"));
        }
        s
    }

    fn pg_default(c: &ColDraft) -> Option<String> {
        let v = c.default_val.trim();
        if v.is_empty() || c.auto_inc {
            return None;
        }
        let up = v.to_ascii_uppercase();
        if c.default_expr
            || up == "NULL"
            || up.starts_with("CURRENT_")
            || up.starts_with("NOW(")
            || up.starts_with("LOCALTIMESTAMP")
            || up == "TRUE"
            || up == "FALSE"
            || v.starts_with('\'')
            || v.starts_with('(')
            || v.parse::<f64>().is_ok()
        {
            return Some(v.to_string());
        }
        Some(Dialect::Pg.lit(Some(v)))
    }

    fn pg_index_sql(&self, fq: &str, i: &IdxDraft) -> String {
        let d = Dialect::Pg;
        let cols: Vec<String> = i
            .columns
            .split(',')
            .map(|c| c.trim().trim_matches('"'))
            .filter(|c| !c.is_empty())
            .map(|c| d.q(c))
            .collect();
        let unique = if i.kind == "UNIQUE" { "UNIQUE " } else { "" };
        format!("CREATE {unique}INDEX {} ON {fq} ({})", d.q(i.name.trim()), cols.join(", "))
    }

    /// PostgreSQL version of `sql()`: several statements separated by ";".
    fn sql_pg(&self, db: &str) -> Option<String> {
        let d = Dialect::Pg;
        let name = self.table_name.trim();
        if name.is_empty() {
            return None;
        }
        let cols: Vec<&ColDraft> = self.cols.iter().filter(|c| !c.name.trim().is_empty()).collect();
        let pk: Vec<String> = cols.iter().filter(|c| c.pk).map(|c| d.q(c.name.trim())).collect();
        let mut out: Vec<String> = Vec::new();
        if self.is_new() {
            if cols.is_empty() {
                return None;
            }
            let fq = d.table(db, name);
            let mut defs: Vec<String> = cols.iter().map(|c| Self::pg_definition(c)).collect();
            if !pk.is_empty() {
                defs.push(format!("PRIMARY KEY ({})", pk.join(", ")));
            }
            out.push(format!("CREATE TABLE {fq} (\n  {}\n)", defs.join(",\n  ")));
            for i in &self.idx {
                if !i.name.trim().is_empty() && !i.columns.trim().is_empty() {
                    out.push(self.pg_index_sql(&fq, i));
                }
            }
            for c in &cols {
                if !c.comment.is_empty() {
                    out.push(format!(
                        "COMMENT ON COLUMN {fq}.{} IS {}",
                        d.q(c.name.trim()),
                        d.lit(Some(&c.comment))
                    ));
                }
            }
            return Some(out.join(";\n") + ";");
        }

        let orig_table = self.orig_table.as_deref().unwrap_or(name);
        let fq = d.table(db, orig_table);
        let schema = orig_table.split_once('.').map(|(s, _)| s).unwrap_or("public");
        for o in &self.orig_idx {
            let cur = self.idx.iter().find(|i| i.orig_name.as_deref() == o.orig_name.as_deref());
            if cur.map(|c| c != o).unwrap_or(true) {
                out.push(format!("{} {}.{}", ["DROP", "INDEX IF EXISTS"].join(" "), d.q(schema), d.q(&o.name)));
            }
        }
        for o in &self.orig_cols {
            if !self.cols.iter().any(|c| c.orig_name.as_deref() == Some(o.name.as_str())) {
                out.push(format!("ALTER TABLE {fq} {} {}", ["DROP", "COLUMN"].join(" "), d.q(&o.name)));
            }
        }
        for c in &cols {
            match &c.orig_name {
                None => out.push(format!("ALTER TABLE {fq} ADD COLUMN {}", Self::pg_definition(c))),
                Some(on) => {
                    let Some(o) = self.orig_cols.iter().find(|x| &x.name == on) else { continue };
                    if c.generated {
                        continue;
                    }
                    let n = d.q(c.name.trim());
                    if c.name.trim() != on {
                        out.push(format!("ALTER TABLE {fq} RENAME COLUMN {} TO {n}", d.q(on)));
                    }
                    if c.col_type.trim() != o.col_type.trim() {
                        out.push(format!(
                            "ALTER TABLE {fq} ALTER COLUMN {n} TYPE {t} USING {n}::{t}",
                            t = c.col_type.trim()
                        ));
                    }
                    if c.auto_inc != o.auto_inc {
                        out.push(if c.auto_inc {
                            format!("ALTER TABLE {fq} ALTER COLUMN {n} ADD GENERATED BY DEFAULT AS IDENTITY")
                        } else {
                            format!("ALTER TABLE {fq} ALTER COLUMN {n} {} IDENTITY IF EXISTS", "DROP")
                        });
                    }
                    if c.not_null != o.not_null {
                        out.push(format!(
                            "ALTER TABLE {fq} ALTER COLUMN {n} {} NOT NULL",
                            if c.not_null { "SET" } else { "DROP" }
                        ));
                    }
                    if c.default_val != o.default_val || c.default_expr != o.default_expr {
                        out.push(match Self::pg_default(c) {
                            Some(def) => format!("ALTER TABLE {fq} ALTER COLUMN {n} SET DEFAULT {def}"),
                            None => format!("ALTER TABLE {fq} ALTER COLUMN {n} {} DEFAULT", "DROP"),
                        });
                    }
                    if c.comment != o.comment {
                        out.push(format!(
                            "COMMENT ON COLUMN {fq}.{n} IS {}",
                            if c.comment.is_empty() { "NULL".to_string() } else { d.lit(Some(&c.comment)) }
                        ));
                    }
                }
            }
        }
        let mut cur_pk_ids: Vec<String> = cols
            .iter()
            .filter(|c| c.pk)
            .map(|c| c.orig_name.clone().unwrap_or_else(|| format!("\u{0}{}", c.name)))
            .collect();
        let mut orig_pk_sorted = self.orig_pk.clone();
        cur_pk_ids.sort();
        orig_pk_sorted.sort();
        if cur_pk_ids != orig_pk_sorted {
            if !self.orig_pk.is_empty() {
                let pk_name = if self.pg_pk_name.is_empty() {
                    format!("{}_pkey", orig_table.rsplit('.').next().unwrap_or(orig_table))
                } else {
                    self.pg_pk_name.clone()
                };
                out.push(format!("ALTER TABLE {fq} {} CONSTRAINT {}", "DROP", d.q(&pk_name)));
            }
            if !pk.is_empty() {
                out.push(format!("ALTER TABLE {fq} ADD PRIMARY KEY ({})", pk.join(", ")));
            }
        }
        for i in &self.idx {
            if i.name.trim().is_empty() || i.columns.trim().is_empty() {
                continue;
            }
            let orig = self.orig_idx.iter().find(|o| o.orig_name.is_some() && o.orig_name == i.orig_name);
            if orig.map(|o| o != i).unwrap_or(true) {
                out.push(self.pg_index_sql(&fq, i));
            }
        }
        if name != orig_table {
            let new_short = name.rsplit('.').next().unwrap_or(name);
            out.push(format!("ALTER TABLE {fq} RENAME TO {}", d.q(new_short)));
        }
        if out.is_empty() {
            None
        } else {
            Some(out.join(";\n") + ";")
        }
    }


    pub fn apply(&mut self, action: ColAction) {
        if self.locked {
            return;
        }
        match action {
            ColAction::Add => {
                self.cols.push(ColDraft::blank(&format!("campo{}", self.cols.len() + 1)));
                self.sel = Some(self.cols.len() - 1);
            }
            ColAction::Insert => {
                let at = self.sel.unwrap_or(0).min(self.cols.len());
                self.cols.insert(at, ColDraft::blank(&format!("campo{}", self.cols.len() + 1)));
                self.sel = Some(at);
            }
            ColAction::Remove => {
                if let Some(i) = self.sel {
                    if i < self.cols.len() {
                        self.cols.remove(i);
                        self.sel = if self.cols.is_empty() {
                            None
                        } else {
                            Some(i.min(self.cols.len() - 1))
                        };
                    }
                }
            }
            ColAction::TogglePk => {
                if let Some(i) = self.sel {
                    if let Some(c) = self.cols.get_mut(i) {
                        c.pk = !c.pk;
                        if c.pk {
                            c.not_null = true;
                        }
                    }
                }
            }
            ColAction::Up => {
                if let Some(i) = self.sel {
                    if i > 0 && i < self.cols.len() {
                        self.cols.swap(i, i - 1);
                        self.sel = Some(i - 1);
                    }
                }
            }
            ColAction::Down => {
                if let Some(i) = self.sel {
                    if i + 1 < self.cols.len() {
                        self.cols.swap(i, i + 1);
                        self.sel = Some(i + 1);
                    }
                }
            }
        }
    }

    pub fn show_columns(&mut self, ui: &mut egui::Ui) {
        let mut action: Option<ColAction> = None;
        let pg = self.pg;
        let locked = self.locked;
        // Field list above, properties below: the bar between them is dragged
        // to share the height (remembered between sessions; double click resets it).
        let total_h = ui.available_height();
        let split_id = egui::Id::new("design_cols_split_h");
        let default_h = (total_h * 0.62).max(120.0);
        let max_h = (total_h - 70.0).max(60.0);
        let list_h = ui
            .data_mut(|d| d.get_persisted::<f32>(split_id))
            .unwrap_or(default_h)
            .clamp(60.0, max_h);
        egui::ScrollArea::both()
            .id_salt("design_cols_scroll")
            .auto_shrink([false, false])
            .max_height(list_h)
            .min_scrolled_height(list_h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let types: &[&str] = if pg { &COMMON_TYPES_PG } else { &COMMON_TYPES };
                // Text edits need their text plus the inner margin and a little air.
                let edit_pad = 2.0 * ui.spacing().button_padding.x + 14.0;
                fn fit_edit<'a>(
                    ui: &egui::Ui,
                    edit_pad: f32,
                    title: &str,
                    vals: impl Iterator<Item = &'a str>,
                    min: f32,
                    max: f32,
                ) -> f32 {
                    let mut w = columns::text_w(ui, title, 12.0) + 12.0;
                    for v in vals.take(500) {
                        w = w.max(columns::body_w(ui, v) + edit_pad);
                    }
                    w.clamp(min, max)
                }
                fn check_w(ui: &egui::Ui, title: &str) -> f32 {
                    (columns::text_w(ui, title, 12.0) + 16.0).max(34.0)
                }
                let menu_btn = ui.spacing().interact_size.y + 6.0;
                let auto = {
                    let ui: &egui::Ui = ui;
                    [
                    30.0,
                    fit_edit(ui, edit_pad, tr("Nombre"), self.cols.iter().map(|c| c.name.as_str()), 90.0, 360.0),
                    fit_edit(ui, edit_pad, tr("Tipo"), self.cols.iter().map(|c| c.col_type.as_str()), 80.0, 300.0) + menu_btn,
                    check_w(ui, tr("No Nulo")),
                    check_w(ui, tr("Clave")),
                    check_w(ui, "A.I."),
                    fit_edit(
                        ui,
                        edit_pad,
                        tr("Por defecto"),
                        self.cols.iter().map(|c| c.default_val.as_str()).chain(std::iter::once(tr("(ninguno)"))),
                        90.0,
                        320.0,
                    ),
                    fit_edit(ui, edit_pad, tr("Comentario"), self.cols.iter().map(|c| c.comment.as_str()), 140.0, 420.0),
                    ]
                };
                let cols_id = ui.id().with("design_cols_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(
                    ui,
                    cols_id,
                    &["", tr("Nombre"), tr("Tipo"), tr("No Nulo"), tr("Clave"), "A.I.", tr("Por defecto"), tr("Comentario")],
                    &mut widths,
                    24.0,
                    12.0,
                );
                let row_h = ui.spacing().interact_size.y + 4.0;

                for (i, c) in self.cols.iter_mut().enumerate() {
                    let selected = self.sel == Some(i);
                    let enabled = !c.generated && !locked;
                    let mut marker: Option<egui::Response> = None;
                    let mut name_resp: Option<egui::Response> = None;
                    let row_rect = columns::row(ui, egui::Id::new(("design_col_row", i)), &widths, row_h, |ui, col| {
                        let fill_w = ui.available_width();
                        if (3..=5).contains(&col) {
                            // Check boxes centred in their column.
                            let box_w = ui.spacing().icon_width;
                            ui.add_space(((fill_w - box_w) / 2.0).max(0.0));
                        }
                        match col {
                            0 => {
                                marker = Some(ui.selectable_label(
                                    selected,
                                    RichText::new(format!("{:>2}", i + 1)).size(11.0).color(theme::TEXT_MUTED()),
                                ));
                            }
                            1 if locked => {
                                // Selectable and copyable, not editable.
                                name_resp = Some(ui.add(
                                    egui::TextEdit::singleline(&mut c.name.as_str()).desired_width(fill_w),
                                ));
                            }
                            1 => {
                                name_resp = Some(
                                    ui.add_enabled(
                                        enabled,
                                        egui::TextEdit::singleline(&mut c.name).desired_width(fill_w),
                                    ),
                                );
                            }
                            2 => {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if locked {
                                    ui.add(egui::TextEdit::singleline(&mut c.col_type.as_str()).desired_width(fill_w - menu_btn));
                                } else {
                                    ui.add_enabled(
                                        enabled,
                                        egui::TextEdit::singleline(&mut c.col_type).desired_width(fill_w - menu_btn),
                                    );
                                }
                                ui.add_enabled_ui(enabled, |ui| {
                                    ui.menu_button("⏷", |ui| {
                                        ui.set_min_width(140.0);
                                        for t in types {
                                            if ui.button(*t).clicked() {
                                                c.col_type = t.to_string();
                                                ui.close_menu();
                                            }
                                        }
                                    });
                                });
                            }
                            3 => {
                                ui.add_enabled(enabled, egui::Checkbox::without_text(&mut c.not_null));
                            }
                            4 => {
                                if ui.add_enabled(enabled, egui::Checkbox::without_text(&mut c.pk)).changed() && c.pk {
                                    c.not_null = true;
                                }
                            }
                            5 => {
                                ui.add_enabled(enabled, egui::Checkbox::without_text(&mut c.auto_inc));
                            }
                            6 if locked => {
                                ui.add(
                                    egui::TextEdit::singleline(&mut c.default_val.as_str())
                                        .hint_text(theme::hint(tr("(ninguno)")))
                                        .desired_width(fill_w),
                                );
                            }
                            6 => {
                                ui.add_enabled(
                                    enabled,
                                    egui::TextEdit::singleline(&mut c.default_val)
                                        .hint_text(theme::hint(tr("(ninguno)")))
                                        .desired_width(fill_w),
                                );
                            }
                            _ if locked => {
                                ui.add(egui::TextEdit::singleline(&mut c.comment.as_str()).desired_width(fill_w));
                            }
                            _ => {
                                ui.add_enabled(
                                    enabled,
                                    egui::TextEdit::singleline(&mut c.comment).desired_width(fill_w),
                                );
                            }
                        }
                    });
                    crate::ui::app::recorder::mark(|| format!("col:{}", c.name), row_rect);
                    if selected {
                        ui.painter().rect_stroke(
                            row_rect.shrink(0.5),
                            0.0,
                            egui::Stroke::new(1.0, theme::SELECTION_BORDER()),
                        );
                    }
                    let (Some(marker), Some(name_resp)) = (marker, name_resp) else {
                        continue;
                    };
                    if marker.clicked() || marker.secondary_clicked() {
                        self.sel = Some(i);
                    }

                    if name_resp.gained_focus() {
                        self.sel = Some(i);
                    }
                    for resp in [&marker, &name_resp].into_iter().filter(|_| !locked) {
                        resp.context_menu(|ui| {
                            ui.set_min_width(180.0);
                            for (label, a) in [
                                (tr("Añadir Campo"), ColAction::Add),
                                (tr("Insertar Campo"), ColAction::Insert),
                                (tr("Eliminar Campo"), ColAction::Remove),
                                (tr("Clave Primaria"), ColAction::TogglePk),
                                (tr("Subir"), ColAction::Up),
                                (tr("Bajar"), ColAction::Down),
                            ] {
                                if ui.button(label).clicked() {
                                    self.sel = Some(i);
                                    action = Some(a);
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                }
            });

        if let Some(a) = action {
            self.apply(a);
        }

        let bar = splitter(ui, tr("Arrastra para repartir la altura entre los campos y sus propiedades (doble clic: por defecto)"));
        if bar.dragged() {
            let h = (list_h + bar.drag_delta().y).clamp(60.0, max_h);
            ui.data_mut(|d| d.insert_persisted(split_id, h));
        }
        if bar.double_clicked() {
            ui.data_mut(|d| d.remove::<f32>(split_id));
        }

        // Properties of the selected field, scrolled when they don't fit.
        egui::ScrollArea::both()
            .id_salt("design_col_props_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.locked {
                    ui.disable();
                }
                self.show_column_props(ui)
            });
    }

    /// Bottom panel of "Campos": properties of the selected field.
    fn show_column_props(&mut self, ui: &mut egui::Ui) {
        if let Some(c) = self.sel.and_then(|i| self.cols.get_mut(i)) {
            egui::Grid::new("design_col_props").spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label(RichText::new(tf!("Propiedades de «{}»", c.name)).strong().size(12.0));
                ui.end_row();
                if !self.pg {
                    let text_type = c.is_text();
                    ui.label(tr("Conjunto de caracteres:"));
                    ui.add_enabled_ui(text_type, |ui| {
                        if self.collations.is_empty() {
                            ui.add(
                                egui::TextEdit::singleline(&mut c.charset)
                                    .desired_width(220.0)
                                    .hint_text(theme::hint(if text_type { tr("(el de la tabla)") } else { tr("(no aplica)") })),
                            );
                        } else {
                            let mut charsets: Vec<&str> = self.collations.iter().map(|(cs, _, _)| cs.as_str()).collect();
                            charsets.dedup();
                            let before = c.charset.clone();
                            let shown = if !text_type {
                                tr("(no aplica)").to_string()
                            } else if c.charset.is_empty() {
                                tr("(el de la tabla)").to_string()
                            } else {
                                c.charset.clone()
                            };
                            ComboBox::from_id_salt("col_charset")
                                .selected_text(shown)
                                .width(220.0)
                                .height(360.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut c.charset, String::new(), tr("(el de la tabla)"));
                                    for cs in charsets {
                                        ui.selectable_value(&mut c.charset, cs.to_string(), cs);
                                    }
                                });
                            if c.charset != before {
                                // The collation follows: the new charset's default one.
                                c.collation = self
                                    .collations
                                    .iter()
                                    .find(|(cs, _, d)| *cs == c.charset && *d)
                                    .map(|(_, n, _)| n.clone())
                                    .unwrap_or_default();
                            }
                        }
                    });
                    ui.end_row();
                    ui.label(tr("Collation:"));
                    ui.add_enabled_ui(text_type, |ui| {
                        if self.collations.is_empty() {
                            ui.add(
                                egui::TextEdit::singleline(&mut c.collation)
                                    .desired_width(220.0)
                                    .hint_text(theme::hint(if text_type { tr("(la del conjunto de caracteres)") } else { tr("(no aplica)") })),
                            );
                        } else {
                            let shown = if !text_type {
                                tr("(no aplica)").to_string()
                            } else if c.collation.is_empty() {
                                tr("(predeterminada)").to_string()
                            } else {
                                c.collation.clone()
                            };
                            let before = c.collation.clone();
                            ComboBox::from_id_salt("col_collation")
                                .selected_text(shown)
                                .width(220.0)
                                .height(360.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut c.collation, String::new(), tr("(predeterminada)"));
                                    for (cs, n, d) in &self.collations {
                                        if !c.charset.is_empty() && *cs != c.charset {
                                            continue;
                                        }
                                        let label = if *d { tf!("{} (predeterminada)", n) } else { n.clone() };
                                        ui.selectable_value(&mut c.collation, n.clone(), label);
                                    }
                                });
                            if c.collation != before && c.charset.is_empty() {
                                // A collation names its charset.
                                if let Some((cs, _, _)) = self.collations.iter().find(|(_, n, _)| *n == c.collation) {
                                    c.charset = cs.clone();
                                }
                            }
                        }
                    });
                    ui.end_row();
                }
                ui.label(tr("Extra:"));
                ui.add(
                    egui::TextEdit::singleline(&mut c.extra)
                        .desired_width(260.0)
                        .hint_text(theme::hint(tr("ej. ON UPDATE CURRENT_TIMESTAMP"))),
                );
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut c.default_expr, tr("El valor por defecto es una expresión"));
                ui.end_row();
                if c.generated {
                    ui.label("");
                    ui.label(
                        RichText::new(tr("Columna generada: edítala desde una consulta SQL."))
                            .color(theme::TEXT_MUTED()),
                    );
                    ui.end_row();
                }
            });
        } else {
            ui.label(
                RichText::new(tr("Selecciona un campo para ver sus propiedades. Clic derecho para más acciones."))
                    .size(11.5)
                    .color(theme::TEXT_MUTED()),
            );
        }
    }

    pub fn show_indexes(&mut self, ui: &mut egui::Ui) {
        let locked = self.locked;
        let col_names: Vec<String> = self.cols.iter().map(|c| c.name.clone()).collect();
        let mut remove: Option<usize> = None;
        ui.horizontal(|ui| {
            if ui.add_enabled(!locked, egui::Button::new(tr("Añadir Índice"))).clicked() {
                self.idx.push(IdxDraft {
                    orig_name: None,
                    name: format!("idx_{}", self.idx.len() + 1),
                    kind: "INDEX".into(),
                    columns: String::new(),
                });
                self.sel_idx = Some(self.idx.len() - 1);
            }
            if ui
                .add_enabled(!locked && self.sel_idx.is_some(), egui::Button::new(tr("Eliminar Índice")))
                .clicked()
            {
                remove = self.sel_idx;
            }
            let pk: Vec<&str> = self.cols.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect();
            ui.label(
                RichText::new(tf!("Clave primaria: {}", if pk.is_empty() { tr("(ninguna)").to_string() } else { pk.join(", ") }))
                .size(11.5)
                .color(theme::TEXT_MUTED()),
            );
        });
        ui.separator();
        egui::ScrollArea::both()
            .id_salt("design_idx_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                let edit_pad = 2.0 * ui.spacing().button_padding.x + 14.0;
                let menu_btn = ui.spacing().interact_size.y + 6.0;
                let mut name_w = columns::text_w(ui, tr("Nombre"), 12.0) + 12.0;
                let mut cols_w = columns::text_w(ui, tr("Campos"), 12.0) + 12.0;
                for ix in &self.idx {
                    name_w = name_w.max(columns::body_w(ui, &ix.name) + edit_pad);
                    cols_w = cols_w.max(columns::body_w(ui, &ix.columns) + edit_pad);
                }
                let auto = [
                    30.0,
                    name_w.clamp(120.0, 360.0),
                    columns::body_w(ui, "FULLTEXT").max(columns::text_w(ui, tr("Tipo de índice"), 12.0)) + 44.0,
                    cols_w.clamp(200.0, 520.0) + menu_btn,
                ];
                let cols_id = ui.id().with("design_idx_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(ui, cols_id, &["", tr("Nombre"), tr("Tipo de índice"), tr("Campos")], &mut widths, 24.0, 12.0);
                let row_h = ui.spacing().interact_size.y + 4.0;
                for (i, ix) in self.idx.iter_mut().enumerate() {
                    let selected = self.sel_idx == Some(i);
                    let mut marker: Option<egui::Response> = None;
                    let row_rect = columns::row(ui, egui::Id::new(("design_idx_row", i)), &widths, row_h, |ui, col| {
                        let fill_w = ui.available_width();
                        match col {
                            0 => {
                                marker = Some(ui.selectable_label(
                                    selected,
                                    RichText::new(format!("{:>2}", i + 1)).size(11.0).color(theme::TEXT_MUTED()),
                                ));
                            }
                            1 => {
                                ui.add(egui::TextEdit::singleline(&mut ix.name).desired_width(fill_w));
                            }
                            2 => {
                                ComboBox::from_id_salt(("idx_kind", i))
                                    .selected_text(ix.kind.clone())
                                    .width(fill_w - 4.0)
                                    .show_ui(ui, |ui| {
                                        for k in ["INDEX", "UNIQUE", "FULLTEXT", "SPATIAL"] {
                                            ui.selectable_value(&mut ix.kind, k.to_string(), k);
                                        }
                                    });
                            }
                            _ => {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                ui.add(
                                    egui::TextEdit::singleline(&mut ix.columns)
                                        .desired_width(fill_w - menu_btn)
                                        .hint_text(theme::hint(tr("campo1, campo2"))),
                                );
                                ui.menu_button("⏷", |ui| {
                                    for n in &col_names {
                                        if ui.button(n).clicked() {
                                            if ix.columns.trim().is_empty() {
                                                ix.columns = n.clone();
                                            } else {
                                                ix.columns.push_str(&format!(", {n}"));
                                            }
                                            ui.close_menu();
                                        }
                                    }
                                });
                            }
                        }
                    });
                    if selected {
                        ui.painter().rect_stroke(
                            row_rect.shrink(0.5),
                            0.0,
                            egui::Stroke::new(1.0, theme::SELECTION_BORDER()),
                        );
                    }
                    if let Some(marker) = marker {
                        if marker.clicked() || marker.secondary_clicked() {
                            self.sel_idx = Some(i);
                        }
                        marker.context_menu(|ui| {
                            if ui.button(tr("Eliminar Índice")).clicked() {
                                remove = Some(i);
                                ui.close_menu();
                            }
                        });
                    }
                }
            });
        if let Some(i) = remove {
            if i < self.idx.len() {
                self.idx.remove(i);
            }
            self.sel_idx = None;
        }
    }
}

/// Text field plus a "⏷" menu of choices: a choice replaces the text, or is
/// appended to a comma separated list when `append` is true.
fn edit_with_menu(ui: &mut egui::Ui, text: &mut String, options: &[String], append: bool, hint: &str) {
    let menu_btn = ui.spacing().interact_size.y + 6.0;
    let fill_w = ui.available_width();
    ui.spacing_mut().item_spacing.x = 2.0;
    ui.add(egui::TextEdit::singleline(text).desired_width(fill_w - menu_btn).hint_text(theme::hint(hint)));
    ui.add_enabled_ui(!options.is_empty(), |ui| {
        ui.menu_button("⏷", |ui| {
            ui.set_min_width(170.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for o in options {
                    if ui.button(o).clicked() {
                        if append && !text.trim().is_empty() {
                            text.push_str(&format!(", {o}"));
                        } else {
                            *text = o.clone();
                        }
                        ui.close_menu();
                    }
                }
            });
        });
    });
}

/// Horizontal bar that is dragged to resize the panes above and below it.
fn splitter(ui: &mut egui::Ui, hint: &str) -> egui::Response {
    let (bar, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::click_and_drag());
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let color = if hot { theme::ACCENT_BLUE() } else { theme::BORDER_LIGHT() };
    ui.painter().line_segment(
        [egui::pos2(bar.left(), bar.center().y), egui::pos2(bar.right(), bar.center().y)],
        egui::Stroke::new(if hot { 2.0 } else { 1.0 }, color),
    );
    for dx in [-8.0_f32, 0.0, 8.0] {
        ui.painter().circle_filled(
            egui::pos2(bar.center().x + dx, bar.center().y),
            1.6,
            if hot { theme::ACCENT_BLUE() } else { theme::TEXT_MUTED() },
        );
    }
    resp.on_hover_text(hint)
}

fn muted(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(theme::TEXT_MUTED()));
}

fn row_marker(ui: &mut egui::Ui, selected: bool, i: usize) -> egui::Response {
    ui.selectable_label(selected, RichText::new(format!("{:>2}", i + 1)).size(11.0).color(theme::TEXT_MUTED()))
}

fn outline_selected(ui: &egui::Ui, rect: egui::Rect) {
    ui.painter()
        .rect_stroke(rect.shrink(0.5), 0.0, egui::Stroke::new(1.0, theme::SELECTION_BORDER()));
}

impl DesignEdit {
    /// "Claves foráneas" tab. `tables_of` has the tables of the databases
    /// already opened in the tree.
    pub fn show_foreign_keys(
        &mut self,
        ui: &mut egui::Ui,
        db: &str,
        dbs: &[String],
        tables_of: &HashMap<String, Vec<String>>,
    ) {
        let locked = self.locked;
        let col_names: Vec<String> = self.cols.iter().map(|c| c.name.clone()).collect();
        let own_table = self.table_name.trim().to_string();
        let mut remove: Option<usize> = None;
        ui.horizontal(|ui| {
            if ui.add_enabled(!locked, egui::Button::new(tr("Añadir Clave Foránea"))).clicked() {
                let n = self.fks.len() + 1;
                self.fks.push(FkDraft {
                    orig_name: None,
                    name: format!("fk_{}_{n}", if own_table.is_empty() { "tabla" } else { &own_table }),
                    columns: String::new(),
                    ref_db: db.to_string(),
                    ref_table: String::new(),
                    ref_columns: String::new(),
                    on_delete: "RESTRICT".into(),
                    on_update: "RESTRICT".into(),
                });
                self.sel_fk = Some(self.fks.len() - 1);
            }
            if ui.add_enabled(!locked && self.sel_fk.is_some(), egui::Button::new(tr("Eliminar Clave Foránea"))).clicked() {
                remove = self.sel_fk;
            }
            muted(ui, tr("Varios campos separados por comas; los referidos, en el mismo orden."));
        });
        ui.separator();
        egui::ScrollArea::both()
            .id_salt("design_fk_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                let edit_pad = 2.0 * ui.spacing().button_padding.x + 14.0;
                let menu_btn = ui.spacing().interact_size.y + 6.0;
                let fit = |ui: &egui::Ui, title: &str, vals: Vec<&str>, min: f32, max: f32| {
                    let mut w = columns::text_w(ui, title, 12.0) + 12.0;
                    for v in vals {
                        w = w.max(columns::body_w(ui, v) + edit_pad);
                    }
                    w.clamp(min, max)
                };
                let rule_w = columns::body_w(ui, "SET DEFAULT") + 44.0;
                let auto = [
                    30.0,
                    fit(ui, tr("Nombre"), self.fks.iter().map(|f| f.name.as_str()).collect(), 120.0, 320.0),
                    fit(ui, tr("Campos"), self.fks.iter().map(|f| f.columns.as_str()).collect(), 110.0, 320.0) + menu_btn,
                    fit(ui, tr("Base de datos referida"), self.fks.iter().map(|f| f.ref_db.as_str()).collect(), 120.0, 260.0) + 24.0,
                    fit(ui, tr("Tabla referida"), self.fks.iter().map(|f| f.ref_table.as_str()).collect(), 120.0, 320.0) + menu_btn,
                    fit(ui, tr("Campos referidos"), self.fks.iter().map(|f| f.ref_columns.as_str()).collect(), 110.0, 320.0) + menu_btn,
                    rule_w.max(columns::text_w(ui, tr("Al eliminar"), 12.0) + 16.0),
                    rule_w.max(columns::text_w(ui, tr("Al actualizar"), 12.0) + 16.0),
                ];
                let cols_id = ui.id().with("design_fk_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(
                    ui,
                    cols_id,
                    &["", tr("Nombre"), tr("Campos"), tr("Base de datos referida"), tr("Tabla referida"), tr("Campos referidos"), tr("Al eliminar"), tr("Al actualizar")],
                    &mut widths,
                    24.0,
                    12.0,
                );
                let row_h = ui.spacing().interact_size.y + 4.0;
                for (i, fk) in self.fks.iter_mut().enumerate() {
                    let selected = self.sel_fk == Some(i);
                    let ref_db = if fk.ref_db.trim().is_empty() { db.to_string() } else { fk.ref_db.trim().to_string() };
                    let key = (ref_db.clone(), fk.ref_table.trim().to_string());
                    let ref_cols: Vec<String> = if key.0 == db && key.1 == own_table {
                        col_names.clone()
                    } else {
                        match self.ref_cols.get(&key) {
                            Some(c) => c.clone(),
                            None => {
                                if !key.1.is_empty() && self.ref_cols_wanted.is_none() && !self.ref_cols_asked.contains(&key) {
                                    self.ref_cols_asked.insert(key.clone());
                                    self.ref_cols_wanted = Some(key.clone());
                                }
                                Vec::new()
                            }
                        }
                    };
                    let ref_tables = tables_of.get(&ref_db).cloned().unwrap_or_default();
                    let mut marker: Option<egui::Response> = None;
                    let rect = columns::row(ui, egui::Id::new(("design_fk_row", i)), &widths, row_h, |ui, col| {
                        let fill_w = ui.available_width();
                        match col {
                            0 => marker = Some(row_marker(ui, selected, i)),
                            1 => {
                                ui.add(egui::TextEdit::singleline(&mut fk.name).desired_width(fill_w));
                            }
                            2 => edit_with_menu(ui, &mut fk.columns, &col_names, true, tr("campo1, campo2")),
                            3 => {
                                ComboBox::from_id_salt(("fk_db", i))
                                    .selected_text(ref_db.clone())
                                    .width(fill_w - 4.0)
                                    .show_ui(ui, |ui| {
                                        for d in dbs {
                                            ui.selectable_value(&mut fk.ref_db, d.clone(), d);
                                        }
                                    });
                            }
                            4 => edit_with_menu(ui, &mut fk.ref_table, &ref_tables, false, "tabla"),
                            5 => edit_with_menu(ui, &mut fk.ref_columns, &ref_cols, true, "id"),
                            _ => {
                                let rule = if col == 6 { &mut fk.on_delete } else { &mut fk.on_update };
                                ComboBox::from_id_salt(("fk_rule", i, col))
                                    .selected_text(if rule.is_empty() { "RESTRICT".to_string() } else { rule.clone() })
                                    .width(fill_w - 4.0)
                                    .show_ui(ui, |ui| {
                                        for r in FK_RULES {
                                            ui.selectable_value(rule, r.to_string(), r);
                                        }
                                    });
                            }
                        }
                    });
                    if selected {
                        outline_selected(ui, rect);
                    }
                    if let Some(m) = marker {
                        if m.clicked() || m.secondary_clicked() {
                            self.sel_fk = Some(i);
                        }
                        m.context_menu(|ui| {
                            if ui.button(tr("Eliminar Clave Foránea")).clicked() {
                                remove = Some(i);
                                ui.close_menu();
                            }
                        });
                    }
                }
                if self.fks.is_empty() {
                    ui.add_space(8.0);
                    muted(ui, tr("La tabla no tiene claves foráneas."));
                }
            });
        if let Some(i) = remove {
            if i < self.fks.len() {
                self.fks.remove(i);
            }
            self.sel_fk = None;
        }
    }

    /// "Comprobaciones" tab: CHECK constraints.
    pub fn show_checks(&mut self, ui: &mut egui::Ui) {
        let locked = self.locked;
        let mut remove: Option<usize> = None;
        let table = self.table_name.trim().to_string();
        ui.horizontal(|ui| {
            if ui.add_enabled(!locked, egui::Button::new(tr("Añadir Comprobación"))).clicked() {
                let n = self.checks.len() + 1;
                self.checks.push(CheckDraft {
                    orig_name: None,
                    name: format!("chk_{}_{n}", if table.is_empty() { "tabla" } else { &table }),
                    clause: String::new(),
                });
                self.sel_check = Some(self.checks.len() - 1);
            }
            if ui.add_enabled(!locked && self.sel_check.is_some(), egui::Button::new(tr("Eliminar Comprobación"))).clicked() {
                remove = self.sel_check;
            }
            muted(ui, tr("Expresión sin CHECK ni paréntesis exteriores, ej.: precio >= 0"));
        });
        ui.separator();
        egui::ScrollArea::both()
            .id_salt("design_check_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                let edit_pad = 2.0 * ui.spacing().button_padding.x + 14.0;
                let mut name_w = columns::text_w(ui, tr("Nombre"), 12.0) + 12.0;
                let mut expr_w = columns::text_w(ui, tr("Expresión"), 12.0) + 12.0;
                for c in &self.checks {
                    name_w = name_w.max(columns::body_w(ui, &c.name) + edit_pad);
                    expr_w = expr_w.max(columns::body_w(ui, &c.clause) + edit_pad);
                }
                let auto = [30.0, name_w.clamp(140.0, 360.0), expr_w.clamp(320.0, 900.0)];
                let cols_id = ui.id().with("design_check_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(ui, cols_id, &["", tr("Nombre"), tr("Expresión")], &mut widths, 24.0, 12.0);
                let row_h = ui.spacing().interact_size.y + 4.0;
                for (i, c) in self.checks.iter_mut().enumerate() {
                    let selected = self.sel_check == Some(i);
                    let mut marker: Option<egui::Response> = None;
                    let rect = columns::row(ui, egui::Id::new(("design_check_row", i)), &widths, row_h, |ui, col| {
                        let fill_w = ui.available_width();
                        match col {
                            0 => marker = Some(row_marker(ui, selected, i)),
                            1 => {
                                ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(fill_w));
                            }
                            _ => {
                                ui.add(
                                    egui::TextEdit::singleline(&mut c.clause)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(fill_w)
                                        .hint_text(theme::hint(tr("campo > 0"))),
                                );
                            }
                        }
                    });
                    if selected {
                        outline_selected(ui, rect);
                    }
                    if let Some(m) = marker {
                        if m.clicked() || m.secondary_clicked() {
                            self.sel_check = Some(i);
                        }
                        m.context_menu(|ui| {
                            if ui.button(tr("Eliminar Comprobación")).clicked() {
                                remove = Some(i);
                                ui.close_menu();
                            }
                        });
                    }
                }
                if self.checks.is_empty() {
                    ui.add_space(8.0);
                    muted(ui, tr("La tabla no tiene comprobaciones (CHECK)."));
                }
            });
        if let Some(i) = remove {
            if i < self.checks.len() {
                self.checks.remove(i);
            }
            self.sel_check = None;
        }
    }

    /// "Triggers" tab: list on top, body of the selected trigger below.
    pub fn show_triggers(&mut self, ui: &mut egui::Ui) {
        let locked = self.locked;
        let mut remove: Option<usize> = None;
        let table = self.table_name.trim().to_string();
        ui.horizontal(|ui| {
            if ui.add_enabled(!locked, egui::Button::new(tr("Añadir Trigger"))).clicked() {
                let n = self.trigs.len() + 1;
                self.trigs.push(TrigDraft {
                    orig_name: None,
                    name: format!("trg_{}_{n}", if table.is_empty() { "tabla" } else { &table }),
                    timing: "BEFORE".into(),
                    event: "INSERT".into(),
                    body: "BEGIN\n  \nEND".into(),
                });
                self.sel_trig = Some(self.trigs.len() - 1);
            }
            if ui.add_enabled(!locked && self.sel_trig.is_some(), egui::Button::new(tr("Eliminar Trigger"))).clicked() {
                remove = self.sel_trig;
            }
            muted(ui, tr("Cada trigger responde a un solo evento. Al guardar un cambio se recrea (DROP + CREATE)."));
        });
        ui.separator();
        let list_h = (ui.available_height() * 0.38).clamp(90.0, 260.0);
        egui::ScrollArea::both()
            .id_salt("design_trig_scroll")
            .auto_shrink([false, false])
            .max_height(list_h)
            .min_scrolled_height(list_h)
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                let edit_pad = 2.0 * ui.spacing().button_padding.x + 14.0;
                let mut name_w = columns::text_w(ui, tr("Nombre"), 12.0) + 12.0;
                for t in &self.trigs {
                    name_w = name_w.max(columns::body_w(ui, &t.name) + edit_pad);
                }
                let check = |ui: &egui::Ui, t: &str| (columns::text_w(ui, t, 12.0) + 16.0).max(60.0);
                let auto = [
                    30.0,
                    name_w.clamp(160.0, 420.0),
                    columns::body_w(ui, "BEFORE") + 48.0,
                    check(ui, tr("Insertar")),
                    check(ui, tr("Actualizar")),
                    check(ui, tr("Eliminar")),
                ];
                let cols_id = ui.id().with("design_trig_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(
                    ui,
                    cols_id,
                    &["", tr("Nombre"), tr("Momento"), tr("Insertar"), tr("Actualizar"), tr("Eliminar")],
                    &mut widths,
                    24.0,
                    12.0,
                );
                let row_h = ui.spacing().interact_size.y + 4.0;
                for (i, t) in self.trigs.iter_mut().enumerate() {
                    let selected = self.sel_trig == Some(i);
                    let mut marker: Option<egui::Response> = None;
                    let mut name_resp: Option<egui::Response> = None;
                    let rect = columns::row(ui, egui::Id::new(("design_trig_row", i)), &widths, row_h, |ui, col| {
                        let fill_w = ui.available_width();
                        if col >= 3 {
                            let box_w = ui.spacing().icon_width;
                            ui.add_space(((fill_w - box_w) / 2.0).max(0.0));
                        }
                        match col {
                            0 => marker = Some(row_marker(ui, selected, i)),
                            1 => name_resp = Some(ui.add(egui::TextEdit::singleline(&mut t.name).desired_width(fill_w))),
                            2 => {
                                ComboBox::from_id_salt(("trig_timing", i))
                                    .selected_text(t.timing.clone())
                                    .width(fill_w - 4.0)
                                    .show_ui(ui, |ui| {
                                        for k in ["BEFORE", "AFTER"] {
                                            ui.selectable_value(&mut t.timing, k.to_string(), k);
                                        }
                                    });
                            }
                            _ => {
                                let ev = ["INSERT", "UPDATE", "DELETE"][col - 3];
                                let mut on = t.event == ev;
                                if ui.add(egui::Checkbox::without_text(&mut on)).changed() && on {
                                    t.event = ev.to_string();
                                }
                            }
                        }
                    });
                    if selected {
                        outline_selected(ui, rect);
                    }
                    if name_resp.is_some_and(|r| r.gained_focus()) {
                        self.sel_trig = Some(i);
                    }
                    if let Some(m) = marker {
                        if m.clicked() || m.secondary_clicked() {
                            self.sel_trig = Some(i);
                        }
                        m.context_menu(|ui| {
                            if ui.button(tr("Eliminar Trigger")).clicked() {
                                remove = Some(i);
                                ui.close_menu();
                            }
                        });
                    }
                }
                if self.trigs.is_empty() {
                    ui.add_space(8.0);
                    muted(ui, tr("La tabla no tiene triggers."));
                }
            });
        ui.separator();
        if let Some(t) = self.sel_trig.and_then(|i| self.trigs.get_mut(i)) {
            ui.label(
                RichText::new(tf!("Definición de «{}»: {} {} ... FOR EACH ROW", t.name, t.timing, t.event))
                .strong()
                .size(12.0),
            );
            egui::ScrollArea::vertical()
                .id_salt("design_trig_body")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                    let ed_id = ui.make_persistent_id("design_trig_body_text");
                    if !locked && ui.ctx().memory(|m| m.has_focus(ed_id)) {
                        crate::ui::sql_complete::indent_keys(ui, ed_id, &mut t.body);
                    }
                    ui.add_sized(
                        [ui.available_width(), ui.available_height().max(160.0)],
                        egui::TextEdit::multiline(&mut t.body)
                            .id(ed_id)
                            .font(egui::TextStyle::Monospace)
                            .code_editor(),
                    );
                });
        } else {
            muted(ui, tr("Selecciona un trigger para ver y editar su definición."));
        }
        if let Some(i) = remove {
            if i < self.trigs.len() {
                self.trigs.remove(i);
            }
            self.sel_trig = if self.trigs.is_empty() { None } else { Some(i.min(self.trigs.len() - 1)) };
        }
    }

    /// "Opciones" tab: engine, charset, row format and the other table options.
    pub fn show_options(&mut self, ui: &mut egui::Ui) {
        let locked = self.locked;
        let charsets: Vec<String> = {
            let mut v: Vec<String> = self.collations.iter().map(|(c, _, _)| c.clone()).collect();
            v.dedup();
            v
        };
        let is_new = self.is_new();
        let charset_changed =
            self.opts.charset != self.orig_opts.charset || self.opts.collation != self.orig_opts.collation;
        egui::ScrollArea::vertical()
            .id_salt("design_options")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                egui::Grid::new("design_options_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        let w = 300.0;
                        let combo = |ui: &mut egui::Ui, id: &str, value: &mut String, items: &[&str]| {
                            ComboBox::from_id_salt(id)
                                .selected_text(if value.is_empty() { tr("(predeterminado)").to_string() } else { value.clone() })
                                .width(w)
                                .show_ui(ui, |ui| {
                                    for it in items {
                                        let label = if it.is_empty() { tr("(predeterminado)") } else { it };
                                        ui.selectable_value(value, it.to_string(), label);
                                    }
                                });
                        };
                        let text = |ui: &mut egui::Ui, value: &mut String, hint: &str| {
                            ui.add(egui::TextEdit::singleline(value).desired_width(w).hint_text(theme::hint(hint)));
                        };

                        ui.label(tr("Motor:"));
                        ComboBox::from_id_salt("opt_engine")
                            .selected_text(self.engine.clone())
                            .width(w)
                            .show_ui(ui, |ui| {
                                for e in ["InnoDB", "MyISAM", "Aria", "MEMORY", "CSV", "ARCHIVE"] {
                                    ui.selectable_value(&mut self.engine, e.to_string(), e);
                                }
                            });
                        ui.end_row();

                        ui.label(tr("Auto incremento:"));
                        text(ui, &mut self.opts.auto_increment, tr("(siguiente valor)"));
                        ui.end_row();

                        ui.label(tr("Conjunto de caracteres:"));
                        if charsets.is_empty() {
                            text(ui, &mut self.opts.charset, tr("ej. utf8mb4"));
                        } else {
                            let before = self.opts.charset.clone();
                            ComboBox::from_id_salt("opt_charset")
                                .selected_text(if self.opts.charset.is_empty() { tr("(predeterminado)").to_string() } else { self.opts.charset.clone() })
                                .width(w)
                                .height(360.0)
                                .show_ui(ui, |ui| {
                                    for c in &charsets {
                                        ui.selectable_value(&mut self.opts.charset, c.clone(), c);
                                    }
                                });
                            if self.opts.charset != before {
                                // The collation follows: the new charset's default one.
                                self.opts.collation = self
                                    .collations
                                    .iter()
                                    .find(|(c, _, d)| *c == self.opts.charset && *d)
                                    .map(|(_, n, _)| n.clone())
                                    .unwrap_or_default();
                            }
                        }
                        ui.end_row();

                        ui.label(tr("Collation:"));
                        if self.collations.is_empty() {
                            text(ui, &mut self.opts.collation, tr("ej. utf8mb4_unicode_ci"));
                        } else {
                            let cs = self.opts.charset.clone();
                            ComboBox::from_id_salt("opt_collation")
                                .selected_text(if self.opts.collation.is_empty() { tr("(predeterminada)").to_string() } else { self.opts.collation.clone() })
                                .width(w)
                                .height(360.0)
                                .show_ui(ui, |ui| {
                                    for (c, n, d) in &self.collations {
                                        if !cs.is_empty() && *c != cs {
                                            continue;
                                        }
                                        let label = if *d { tf!("{} (predeterminada)", n) } else { n.clone() };
                                        ui.selectable_value(&mut self.opts.collation, n.clone(), label);
                                    }
                                });
                        }
                        ui.end_row();

                        if !is_new && charset_changed {
                            ui.label("");
                            ui.checkbox(&mut self.convert_charset, tr("Convertir también los datos existentes (CONVERT TO)"))
                                .on_hover_text(tr("Sin marcar solo cambia el valor predeterminado para columnas nuevas"));
                            ui.end_row();
                        }

                        ui.label(tr("Formato de filas:"));
                        combo(ui, "opt_row_format", &mut self.opts.row_format, &ROW_FORMATS);
                        ui.end_row();

                        ui.label(tr("Promedio de longitud de fila:"));
                        text(ui, &mut self.opts.avg_row_length, "0");
                        ui.end_row();
                        ui.label(tr("Filas máx.:"));
                        text(ui, &mut self.opts.max_rows, "0");
                        ui.end_row();
                        ui.label(tr("Filas mín.:"));
                        text(ui, &mut self.opts.min_rows, "0");
                        ui.end_row();
                        ui.label(tr("Tamaño de bloque de clave:"));
                        text(ui, &mut self.opts.key_block_size, "0");
                        ui.end_row();

                        ui.label(tr("Recálculo automático de estadísticas:"));
                        combo(ui, "opt_stats_recalc", &mut self.opts.stats_auto_recalc, &STATS_VALUES);
                        ui.end_row();
                        ui.label(tr("Estadísticas persistentes:"));
                        combo(ui, "opt_stats_persistent", &mut self.opts.stats_persistent, &STATS_VALUES);
                        ui.end_row();
                        ui.label(tr("Páginas de muestra de estadísticas:"));
                        text(ui, &mut self.opts.stats_sample_pages, tr("(predeterminado)"));
                        ui.end_row();

                        ui.label("");
                        ui.checkbox(&mut self.opts.checksum, tr("Checksum (MyISAM / Aria)"));
                        ui.end_row();
                    });
                ui.add_space(8.0);
                muted(ui, tr("Un valor vacío deja el predeterminado del servidor. Las particiones se editan con SQL."));
            });
    }

    /// "Comentario" tab: the table comment.
    pub fn show_comment(&mut self, ui: &mut egui::Ui) {
        let locked = self.locked;
        muted(ui, tr("Comentario de la tabla (COMMENT). Se guarda con el botón Guardar (Ctrl+S)."));
        egui::ScrollArea::vertical()
            .id_salt("design_comment")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if locked {
                    ui.disable();
                }
                ui.add_sized(
                    [ui.available_width(), ui.available_height().max(120.0)],
                    egui::TextEdit::multiline(&mut self.opts.comment).hint_text(theme::hint(tr("Sin comentario"))),
                );
            });
    }
}
