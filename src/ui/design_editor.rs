//! Table designer: edit fields and indexes, then generate CREATE / ALTER TABLE.

use crate::db::{quote_sql_string, Dialect};
use crate::models::TableDesignData;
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
        if !self.collation.trim().is_empty() {
            s.push_str(&format!(" COLLATE {}", self.collation.trim()));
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
            && self.collation == other.collation
            && self.comment == other.comment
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
                    collation: c.collation.clone(),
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
        }
    }

    pub fn is_new(&self) -> bool {
        self.orig_table.is_none()
    }

    /// SQL that applies the edits, or None when nothing changed.
    pub fn sql(&self, db: &str) -> Option<String> {
        if self.pg {
            return self.sql_pg(db);
        }
        let name = self.table_name.trim();
        if name.is_empty() {
            return None;
        }
        let cols: Vec<&ColDraft> = self.cols.iter().filter(|c| !c.name.trim().is_empty()).collect();
        let pk: Vec<String> = cols.iter().filter(|c| c.pk).map(|c| bt(c.name.trim())).collect();

        if self.is_new() {
            if cols.is_empty() {
                return None;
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
            return Some(format!(
                "CREATE TABLE {}.{} (\n  {}\n) ENGINE={};",
                bt(db),
                bt(name),
                defs.join(",\n  "),
                self.engine.trim()
            ));
        }

        let orig_table = self.orig_table.as_deref().unwrap_or(name);
        let mut clauses: Vec<String> = Vec::new();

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

        if name != orig_table {
            clauses.push(format!("RENAME TO {}.{}", bt(db), bt(name)));
        }

        if clauses.is_empty() {
            None
        } else {
            Some(format!(
                "ALTER TABLE {}.{}\n  {};",
                bt(db),
                bt(orig_table),
                clauses.join(",\n  ")
            ))
        }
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
        egui::ScrollArea::both()
            .id_salt("design_cols_scroll")
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 120.0).max(120.0))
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
                    fit_edit(ui, edit_pad, "Nombre", self.cols.iter().map(|c| c.name.as_str()), 90.0, 360.0),
                    fit_edit(ui, edit_pad, "Tipo", self.cols.iter().map(|c| c.col_type.as_str()), 80.0, 300.0) + menu_btn,
                    check_w(ui, "No Nulo"),
                    check_w(ui, "Clave"),
                    check_w(ui, "A.I."),
                    fit_edit(
                        ui,
                        edit_pad,
                        "Por defecto",
                        self.cols.iter().map(|c| c.default_val.as_str()).chain(std::iter::once("(ninguno)")),
                        90.0,
                        320.0,
                    ),
                    fit_edit(ui, edit_pad, "Comentario", self.cols.iter().map(|c| c.comment.as_str()), 140.0, 420.0),
                    ]
                };
                let cols_id = ui.id().with("design_cols_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(
                    ui,
                    cols_id,
                    &["", "Nombre", "Tipo", "No Nulo", "Clave", "A.I.", "Por defecto", "Comentario"],
                    &mut widths,
                    24.0,
                    12.0,
                );
                let row_h = ui.spacing().interact_size.y + 4.0;

                for (i, c) in self.cols.iter_mut().enumerate() {
                    let selected = self.sel == Some(i);
                    let enabled = !c.generated;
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
                                ui.add_enabled(
                                    enabled,
                                    egui::TextEdit::singleline(&mut c.col_type).desired_width(fill_w - menu_btn),
                                );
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
                            6 => {
                                ui.add_enabled(
                                    enabled,
                                    egui::TextEdit::singleline(&mut c.default_val)
                                        .hint_text("(ninguno)")
                                        .desired_width(fill_w),
                                );
                            }
                            _ => {
                                ui.add_enabled(
                                    enabled,
                                    egui::TextEdit::singleline(&mut c.comment).desired_width(fill_w),
                                );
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
                    let (Some(marker), Some(name_resp)) = (marker, name_resp) else {
                        continue;
                    };
                    if marker.clicked() || marker.secondary_clicked() {
                        self.sel = Some(i);
                    }

                    if name_resp.gained_focus() {
                        self.sel = Some(i);
                    }
                    for resp in [&marker, &name_resp] {
                        resp.context_menu(|ui| {
                            ui.set_min_width(180.0);
                            for (label, a) in [
                                ("Añadir Campo", ColAction::Add),
                                ("Insertar Campo", ColAction::Insert),
                                ("Eliminar Campo", ColAction::Remove),
                                ("Clave Primaria", ColAction::TogglePk),
                                ("Subir", ColAction::Up),
                                ("Bajar", ColAction::Down),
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

        // Properties of the selected field
        ui.separator();
        if let Some(c) = self.sel.and_then(|i| self.cols.get_mut(i)) {
            egui::Grid::new("design_col_props").spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label(RichText::new(format!("Propiedades de «{}»", c.name)).strong().size(12.0));
                ui.end_row();
                ui.label("Colación:");
                ui.add(
                    egui::TextEdit::singleline(&mut c.collation)
                        .desired_width(200.0)
                        .hint_text("(predeterminada de la tabla)"),
                );
                ui.end_row();
                ui.label("Extra:");
                ui.add(
                    egui::TextEdit::singleline(&mut c.extra)
                        .desired_width(260.0)
                        .hint_text("ej. ON UPDATE CURRENT_TIMESTAMP"),
                );
                ui.end_row();
                ui.label("");
                ui.checkbox(&mut c.default_expr, "El valor por defecto es una expresión");
                ui.end_row();
                if c.generated {
                    ui.label("");
                    ui.label(
                        RichText::new("Columna generada: edítala desde una consulta SQL.")
                            .color(theme::TEXT_MUTED()),
                    );
                    ui.end_row();
                }
            });
        } else {
            ui.label(
                RichText::new("Selecciona un campo para ver sus propiedades. Clic derecho para más acciones.")
                    .size(11.5)
                    .color(theme::TEXT_MUTED()),
            );
        }
    }

    pub fn show_indexes(&mut self, ui: &mut egui::Ui) {
        let col_names: Vec<String> = self.cols.iter().map(|c| c.name.clone()).collect();
        let mut remove: Option<usize> = None;
        ui.horizontal(|ui| {
            if ui.button("Añadir Índice").clicked() {
                self.idx.push(IdxDraft {
                    orig_name: None,
                    name: format!("idx_{}", self.idx.len() + 1),
                    kind: "INDEX".into(),
                    columns: String::new(),
                });
                self.sel_idx = Some(self.idx.len() - 1);
            }
            if ui
                .add_enabled(self.sel_idx.is_some(), egui::Button::new("Eliminar Índice"))
                .clicked()
            {
                remove = self.sel_idx;
            }
            let pk: Vec<&str> = self.cols.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect();
            ui.label(
                RichText::new(format!(
                    "Clave primaria: {}",
                    if pk.is_empty() { "(ninguna)".to_string() } else { pk.join(", ") }
                ))
                .size(11.5)
                .color(theme::TEXT_MUTED()),
            );
        });
        ui.separator();
        egui::ScrollArea::both()
            .id_salt("design_idx_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let edit_pad = 2.0 * ui.spacing().button_padding.x + 14.0;
                let menu_btn = ui.spacing().interact_size.y + 6.0;
                let mut name_w = columns::text_w(ui, "Nombre", 12.0) + 12.0;
                let mut cols_w = columns::text_w(ui, "Campos", 12.0) + 12.0;
                for ix in &self.idx {
                    name_w = name_w.max(columns::body_w(ui, &ix.name) + edit_pad);
                    cols_w = cols_w.max(columns::body_w(ui, &ix.columns) + edit_pad);
                }
                let auto = [
                    30.0,
                    name_w.clamp(120.0, 360.0),
                    columns::body_w(ui, "FULLTEXT").max(columns::text_w(ui, "Tipo de índice", 12.0)) + 44.0,
                    cols_w.clamp(200.0, 520.0) + menu_btn,
                ];
                let cols_id = ui.id().with("design_idx_widths");
                let mut widths = columns::widths(ui, cols_id, &auto);
                columns::header(ui, cols_id, &["", "Nombre", "Tipo de índice", "Campos"], &mut widths, 24.0, 12.0);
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
                                        .hint_text("campo1, campo2"),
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
                            if ui.button("Eliminar Índice").clicked() {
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
