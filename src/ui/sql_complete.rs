//! SQL editor with autocompletion: SQL words of the server, tables of the
//! active database and, after "table." (or "alias."), the columns of that table.

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::db::Dialect;
use crate::ui::theme;
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Align, FontId, Frame, Id, Key, Layout, Modifiers, Order, Rect, ScrollArea, Vec2};
use std::collections::{HashMap, HashSet};

/// Tables and columns of one database (connection + database), scanned for the editor.
#[derive(Default)]
pub struct SchemaCache {
    pub tables: Vec<String>,
    pub loading: bool,
    /// Lowercase table name → its columns (None while they load).
    pub columns: HashMap<String, Option<Vec<String>>>,
}

/// What the editor reads to complete.
pub struct Sources<'a> {
    pub keywords: &'a [String],
    /// Database of the editor.
    pub db: &'a str,
    /// Databases of the connection.
    pub databases: &'a [String],
    /// Scanned databases of the connection: lowercase name → tables / columns.
    pub schemas: HashMap<String, &'a SchemaCache>,
    pub dialect: Dialect,
}

impl Sources<'_> {
    fn schema(&self, db: &str) -> Option<&SchemaCache> {
        self.schemas.get(&db.to_lowercase()).copied()
    }

    /// Database of the connection with that name, as the server spells it.
    fn database(&self, name: &str) -> Option<String> {
        self.databases.iter().find(|d| d.eq_ignore_ascii_case(name)).cloned()
    }
}

/// Something the editor needs loaded to go on completing.
#[derive(Debug, PartialEq, Eq)]
pub enum Need {
    /// Tables of a database.
    Tables(String),
    /// Columns of a table: (database, table).
    Columns(String, String),
}

/// Result of looking a table up.
enum Look {
    /// (database, table) as the server spells them.
    Found(String, String),
    /// Its database is still loading (and maybe has to be asked for).
    Pending(Option<Need>),
    Missing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Keyword,
    Table,
    Column,
    Database,
    Alias,
}

struct Item {
    kind: ItemKind,
    /// Shown in the list.
    label: String,
    /// Inserted in place of the word being written.
    insert: String,
}

/// State of the suggestion list of one query tab.
#[derive(Default)]
pub struct SqlAutocomplete {
    /// (connection, database) whose tables were last scanned for this tab.
    pub scanned: Option<(String, String)>,
    open: bool,
    items: Vec<Item>,
    selected: usize,
    /// Char range of the word the selected item replaces.
    start: usize,
    end: usize,
    /// Message shown instead of the list ("Cargando columnas...").
    note: Option<String>,
    /// Table whose columns are awaited: the list reopens when they arrive.
    waiting: Option<String>,
    scroll_to_selected: bool,
    popup_rect: Option<Rect>,
    last_cursor: Option<usize>,
}

/// Statements and clauses always offered (the server adds its own words).
const COMMON_SQL: &[&str] = &[
    "SELECT", "SELECT DISTINCT", "FROM", "WHERE", "AND", "OR", "NOT", "IN", "EXISTS", "BETWEEN",
    "LIKE", "IS NULL", "IS NOT NULL", "AS", "ON", "USING", "JOIN", "INNER JOIN", "LEFT JOIN",
    "RIGHT JOIN", "CROSS JOIN", "GROUP BY", "ORDER BY", "HAVING", "LIMIT", "OFFSET", "UNION",
    "UNION ALL", "ASC", "DESC", "DISTINCT", "CASE", "WHEN", "THEN", "ELSE", "END", "NULL",
    "INSERT INTO", "VALUES", "UPDATE", "SET", "DELETE FROM", "TRUNCATE TABLE", "CREATE TABLE",
    "CREATE VIEW", "CREATE INDEX", "CREATE DATABASE", "CREATE FUNCTION", "CREATE PROCEDURE",
    "CREATE TRIGGER", "ALTER TABLE", "ALTER VIEW", "DROP TABLE", "DROP VIEW", "DROP INDEX",
    "DROP DATABASE", "ADD COLUMN", "DROP COLUMN", "PRIMARY KEY", "FOREIGN KEY", "REFERENCES",
    "DEFAULT", "BEGIN", "COMMIT", "ROLLBACK", "GRANT", "REVOKE", "EXPLAIN", "WITH", "COUNT",
    "SUM", "AVG", "MIN", "MAX", "COALESCE", "CAST",
];
const MYSQL_SQL: &[&str] = &[
    "SHOW TABLES", "SHOW DATABASES", "SHOW COLUMNS FROM", "SHOW CREATE TABLE", "SHOW INDEX FROM",
    "SHOW PROCESSLIST", "SHOW VARIABLES", "SHOW STATUS", "SHOW GRANTS", "DESCRIBE", "USE",
    "REPLACE INTO", "INSERT IGNORE INTO", "ON DUPLICATE KEY UPDATE", "AUTO_INCREMENT",
    "OPTIMIZE TABLE", "ANALYZE TABLE", "CHECK TABLE", "REPAIR TABLE", "RENAME TABLE",
    "START TRANSACTION", "LOCK TABLES", "UNLOCK TABLES", "CALL", "DELIMITER", "NOW", "CONCAT",
    "IFNULL", "DATE_FORMAT", "GROUP_CONCAT",
];
const PG_SQL: &[&str] = &[
    "RETURNING", "ILIKE", "ON CONFLICT", "DO NOTHING", "DO UPDATE", "VACUUM", "VACUUM ANALYZE",
    "ANALYZE", "COPY", "LISTEN", "NOTIFY", "SHOW", "SET search_path", "CREATE SCHEMA",
    "CREATE EXTENSION", "CREATE SEQUENCE", "CREATE MATERIALIZED VIEW", "REFRESH MATERIALIZED VIEW",
    "CREATE OR REPLACE FUNCTION", "DISTINCT ON", "SERIAL", "BIGSERIAL", "NOW", "CONCAT",
    "STRING_AGG", "ARRAY_AGG", "GENERATE_SERIES",
];

/// Previous words after which a table name is expected.
const TABLE_CONTEXT: &[&str] = &[
    "FROM", "JOIN", "UPDATE", "INTO", "TABLE", "DESCRIBE", "DESC", "TRUNCATE", "TABLES", "USE",
    "DATABASE", "SCHEMA",
];

/// Merges the words reported by the server with the built-in list:
/// uppercase, deduplicated, alphabetical. Help topics that aren't SQL words
/// (lowercase, punctuation) are dropped.
pub fn build_keywords(server: Vec<String>, pg: bool) -> Vec<String> {
    let extra: &[&str] = if pg { PG_SQL } else { MYSQL_SQL };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let builtin = COMMON_SQL.iter().chain(extra.iter()).map(|s| s.to_string());
    for w in builtin.chain(server) {
        let w = w.trim().to_string();
        let valid = !w.is_empty()
            && w.len() <= 40
            && w.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ');
        if !valid {
            continue;
        }
        let w = if w.chars().any(|c| c.is_ascii_lowercase()) && !w.contains(' ') {
            w.to_ascii_uppercase()
        } else {
            w
        };
        if seen.insert(w.to_ascii_uppercase()) {
            out.push(w);
        }
    }
    out.sort();
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn char_to_byte(s: &str, idx: usize) -> usize {
    s.char_indices().nth(idx).map(|(b, _)| b).unwrap_or(s.len())
}

/// True when the position is inside a string, a quoted name or a comment.
fn in_literal_or_comment(chars: &[char], pos: usize) -> bool {
    let mut i = 0;
    while i < pos {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\'' | '"' | '`' => {
                let mut j = i + 1;
                loop {
                    if j >= chars.len() {
                        return true;
                    }
                    if chars[j] == '\\' && c == '\'' {
                        j += 2;
                        continue;
                    }
                    if chars[j] == c {
                        if chars.get(j + 1) == Some(&c) {
                            j += 2;
                            continue;
                        }
                        break;
                    }
                    j += 1;
                }
                if j >= pos {
                    return true;
                }
                i = j + 1;
            }
            '-' if next == Some('-') => match chars[i..].iter().position(|&c| c == '\n') {
                Some(n) if i + n < pos => i += n + 1,
                _ => return true,
            },
            '#' => match chars[i..].iter().position(|&c| c == '\n') {
                Some(n) if i + n < pos => i += n + 1,
                _ => return true,
            },
            '/' if next == Some('*') => {
                let mut j = i + 2;
                while j + 1 < chars.len() && !(chars[j] == '*' && chars[j + 1] == '/') {
                    j += 1;
                }
                if j + 1 >= chars.len() || j + 1 >= pos {
                    return true;
                }
                i = j + 2;
            }
            _ => i += 1,
        }
    }
    false
}

/// Simple tokens of a statement: names (unquoted), and punctuation.
#[derive(Debug, PartialEq)]
enum Tok {
    Name(String),
    Punct(char),
}

fn tokenize(chars: &[char]) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '`' || c == '"' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != c {
                j += 1;
            }
            out.push(Tok::Name(chars[i + 1..j.min(chars.len())].iter().collect()));
            i = j + 1;
        } else if c == '\'' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '\'' {
                j += if chars[j] == '\\' { 2 } else { 1 };
            }
            out.push(Tok::Punct('\''));
            i = j + 1;
        } else if is_word(c) {
            let mut j = i;
            while j < chars.len() && is_word(chars[j]) {
                j += 1;
            }
            out.push(Tok::Name(chars[i..j].iter().collect()));
            i = j;
        } else {
            out.push(Tok::Punct(c));
            i += 1;
        }
    }
    out
}

const NOT_ALIAS: &[&str] = &[
    "WHERE", "ON", "USING", "JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL", "OUTER",
    "GROUP", "ORDER", "LIMIT", "HAVING", "SET", "VALUES", "VALUE", "SELECT", "UNION", "WINDOW",
    "OFFSET", "FOR", "LOCK", "STRAIGHT_JOIN", "PARTITION", "USE", "IGNORE", "FORCE", "RETURNING",
];

/// Tables named by the statement (after FROM, JOIN, UPDATE, INTO) with their
/// aliases: lowercase alias or name → table name as written.
#[cfg(test)]
fn table_refs(chars: &[char]) -> HashMap<String, String> {
    table_refs_and_aliases(chars).0
}

/// [`table_refs`] plus the aliases as written, each with its table.
fn table_refs_and_aliases(chars: &[char]) -> (HashMap<String, String>, Vec<(String, String)>) {
    let toks = tokenize(chars);
    let mut map = HashMap::new();
    let mut aliases: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let starts_list = match &toks[i] {
            Tok::Name(n) => {
                let u = n.to_ascii_uppercase();
                ["FROM", "JOIN", "UPDATE", "INTO", "STRAIGHT_JOIN"].contains(&u.as_str())
            }
            _ => false,
        };
        i += 1;
        if !starts_list {
            continue;
        }
        // table [AS] alias [, table [AS] alias ...]
        loop {
            let Some(Tok::Name(first)) = toks.get(i) else { break };
            let mut name = first.clone();
            i += 1;
            // db.table / schema.table
            while let (Some(Tok::Punct('.')), Some(Tok::Name(part))) = (toks.get(i), toks.get(i + 1)) {
                name = format!("{name}.{part}");
                i += 2;
            }
            map.insert(name.to_lowercase(), name.clone());
            if let Some(last) = name.rsplit('.').next() {
                map.entry(last.to_lowercase()).or_insert_with(|| name.clone());
            }
            if let Some(Tok::Name(w)) = toks.get(i) {
                if w.eq_ignore_ascii_case("AS") {
                    i += 1;
                }
            }
            if let Some(Tok::Name(alias)) = toks.get(i) {
                if !NOT_ALIAS.contains(&alias.to_ascii_uppercase().as_str()) {
                    map.insert(alias.to_lowercase(), name.clone());
                    if !aliases.iter().any(|(a, _)| a.eq_ignore_ascii_case(alias)) {
                        aliases.push((alias.clone(), name.clone()));
                    }
                    i += 1;
                }
            }
            if let Some(Tok::Punct(',')) = toks.get(i) {
                i += 1;
                continue;
            }
            break;
        }
    }
    (map, aliases)
}

/// Char range of the statement (between semicolons) that holds `pos`.
fn statement_bounds(chars: &[char], pos: usize) -> (usize, usize) {
    let start = chars[..pos].iter().rposition(|&c| c == ';').map(|p| p + 1).unwrap_or(0);
    let end = chars[pos..].iter().position(|&c| c == ';').map(|p| pos + p).unwrap_or(chars.len());
    (start, end)
}

/// Name before a dot, ending at `end` (exclusive): `name`, `` `name` `` or `"name"`,
/// itself possibly qualified (`schema.table`).
fn qualifier_before(chars: &[char], end: usize) -> Option<(String, usize)> {
    let mut parts = Vec::new();
    let mut e = end;
    loop {
        if e == 0 {
            break;
        }
        let last = chars[e - 1];
        let (part, s) = if last == '`' || last == '"' {
            let open = chars[..e - 1].iter().rposition(|&c| c == last)?;
            (chars[open + 1..e - 1].iter().collect::<String>(), open)
        } else {
            let mut s = e;
            while s > 0 && is_word(chars[s - 1]) {
                s -= 1;
            }
            if s == e {
                break;
            }
            (chars[s..e].iter().collect::<String>(), s)
        };
        parts.push(part);
        e = s;
        if e > 0 && chars[e - 1] == '.' {
            e -= 1;
        } else {
            break;
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.reverse();
    Some((parts.join("."), e))
}

/// Name ready to insert: quoted when it isn't a plain identifier.
fn quote_name(d: Dialect, name: &str) -> String {
    let plain = |s: &str| {
        !s.is_empty()
            && !s.chars().next().unwrap().is_ascii_digit()
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
            && (d == Dialect::My || !s.chars().any(|c| c.is_ascii_uppercase()))
    };
    if plain(name) {
        return name.to_string();
    }
    if d == Dialect::Pg {
        if let Some((s, t)) = name.split_once('.') {
            if plain(s) && plain(t) {
                return name.to_string();
            }
            let q = |p: &str| if plain(p) { p.to_string() } else { d.q(p) };
            return format!("{}.{}", q(s), q(t));
        }
    }
    d.q(name)
}

/// Keyword in the case the user is writing in.
fn keyword_case(word: &str, prefix: &str) -> String {
    let lower = prefix.chars().any(|c| c.is_alphabetic())
        && prefix.chars().all(|c| !c.is_alphabetic() || c.is_lowercase());
    if lower && word.chars().all(|c| !c.is_alphabetic() || c.is_uppercase()) {
        word.to_lowercase()
    } else {
        word.to_string()
    }
}

/// Rank of a candidate against what was typed: 0 = starts with it,
/// 1 = a later word starts with it, 2 = contains it, None = no match.
fn match_rank(candidate: &str, typed_lower: &str) -> Option<u8> {
    if typed_lower.is_empty() {
        return Some(0);
    }
    let c = candidate.to_lowercase();
    if c.starts_with(typed_lower) {
        Some(0)
    } else if c
        .match_indices(typed_lower)
        .any(|(i, _)| i > 0 && !c[..i].ends_with(|ch: char| ch.is_alphanumeric()))
    {
        Some(1)
    } else if typed_lower.chars().count() >= 2 && c.contains(typed_lower) {
        Some(2)
    } else {
        None
    }
}

impl SqlAutocomplete {
    pub fn close(&mut self) {
        self.open = false;
        self.items.clear();
        self.note = None;
        self.waiting = None;
        self.popup_rect = None;
    }

    /// Looks a table up: `name` is `table` or (MySQL) `db.table`.
    fn lookup(src: &Sources, name: &str) -> Look {
        let in_db = |db: &str, table: &str| -> Look {
            match src.schema(db) {
                None => Look::Pending(Some(Need::Tables(db.to_string()))),
                Some(s) if s.loading => Look::Pending(None),
                Some(s) => match s.tables.iter().find(|t| t.eq_ignore_ascii_case(table)) {
                    Some(t) => Look::Found(db.to_string(), t.clone()),
                    None => Look::Missing,
                },
            }
        };
        if src.dialect == Dialect::My {
            if let Some((d, t)) = name.split_once('.') {
                return match src.database(d) {
                    Some(d) => in_db(&d, t),
                    None => Look::Missing,
                };
            }
            return in_db(src.db, name);
        }
        // PostgreSQL: "schema.table" is one entry of the database's list.
        match in_db(src.db, name) {
            Look::Missing => match name.rsplit_once('.') {
                Some((_, t)) => in_db(src.db, t),
                None => Look::Missing,
            },
            other => other,
        }
    }

    /// Rebuilds the list for the cursor position. `typing` is true when the
    /// text just changed (only then is a closed list opened). Returns what
    /// must be loaded (tables of a database, columns of a table), if anything.
    fn refresh(&mut self, text: &str, cursor: usize, typing: bool, src: &Sources) -> Option<Need> {
        if !typing && !self.open && self.waiting.is_none() {
            return None;
        }
        let chars: Vec<char> = text.chars().collect();
        let cursor = cursor.min(chars.len());
        if in_literal_or_comment(&chars, cursor) {
            self.close();
            return None;
        }
        let mut start = cursor;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let prefix: String = chars[start..cursor].iter().collect();
        let typed = prefix.to_lowercase();
        let (st_start, st_end) = statement_bounds(&chars, cursor);
        let (refs, aliases) = table_refs_and_aliases(&chars[st_start..st_end]);
        let my = src.dialect == Dialect::My;
        let current = src.schema(src.db);
        let tables: &[String] = current.map(|s| s.tables.as_slice()).unwrap_or(&[]);

        let mut need: Option<Need> = None;
        let mut pending: Option<String> = None;
        let mut items: Vec<(u8, u8, Item)> = Vec::new();

        if start > 0 && chars[start - 1] == '.' {
            // After "qualifier.": columns of that table (or alias), tables of
            // that database (MySQL) or schema (PostgreSQL).
            let Some((qual, _)) = qualifier_before(&chars, start - 1) else {
                self.close();
                return None;
            };
            let ql = qual.to_lowercase();
            let mut look = match refs.get(&ql) {
                Some(t) => Self::lookup(src, t),
                None => Look::Missing,
            };
            if matches!(look, Look::Missing) {
                look = Self::lookup(src, &qual);
            }
            match look {
                Look::Found(d, t) => match src.schema(&d).and_then(|s| s.columns.get(&t.to_lowercase())) {
                    Some(Some(cols)) => {
                        for c in cols {
                            if let Some(r) = match_rank(c, &typed) {
                                items.push((0, r, Item { kind: ItemKind::Column, label: c.clone(), insert: quote_name(src.dialect, c) }));
                            }
                        }
                    }
                    Some(None) => pending = Some(tf!("Cargando columnas de {}...", t)),
                    None => {
                        pending = Some(tf!("Cargando columnas de {}...", t));
                        need = Some(Need::Columns(d, t));
                    }
                },
                Look::Pending(n) => {
                    pending = Some(tr("Cargando tablas...").to_string());
                    need = n;
                }
                Look::Missing => {}
            }
            // MySQL "database." → its tables.
            if let Some(d) = src.database(&qual).filter(|_| my && !qual.contains('.')) {
                match src.schema(&d) {
                    Some(s) if !s.loading => {
                        for t in &s.tables {
                            if let Some(r) = match_rank(t, &typed) {
                                items.push((1, r, Item { kind: ItemKind::Table, label: t.clone(), insert: quote_name(src.dialect, t) }));
                            }
                        }
                    }
                    Some(_) => pending = Some(tf!("Cargando tablas de {}...", d)),
                    None => {
                        pending = Some(tf!("Cargando tablas de {}...", d));
                        if need.is_none() {
                            need = Some(Need::Tables(d));
                        }
                    }
                }
            }
            if !my {
                // PostgreSQL "schema." → its tables.
                let pre = format!("{ql}.");
                for t in tables {
                    let tl = t.to_lowercase();
                    if let Some(rest) = tl.strip_prefix(&pre) {
                        if let Some(r) = match_rank(rest, &typed) {
                            let shown = &t[pre.len()..];
                            items.push((1, r, Item { kind: ItemKind::Table, label: shown.to_string(), insert: quote_name(src.dialect, shown) }));
                        }
                    }
                }
            }
        } else {
            if prefix.is_empty() || prefix.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                self.close();
                return None;
            }
            // Previous word decides what comes first.
            let mut p = start;
            while p > 0 && chars[p - 1].is_whitespace() {
                p -= 1;
            }
            let mut ps = p;
            while ps > 0 && is_word(chars[ps - 1]) {
                ps -= 1;
            }
            let prev: String = chars[ps..p].iter().collect::<String>().to_ascii_uppercase();
            let after_comma = p > 0 && chars[p - 1] == ',';
            let want_table = TABLE_CONTEXT.contains(&prev.as_str())
                || (after_comma && {
                    // "FROM a, b": a comma inside the table list.
                    let before: String = chars[st_start..p].iter().collect::<String>().to_ascii_uppercase();
                    let f = before.rfind("FROM").map(|i| i as i64).unwrap_or(-1);
                    let w = ["WHERE", "SET", "ON", "GROUP", "ORDER", "SELECT"]
                        .iter()
                        .filter_map(|k| before.rfind(k))
                        .max()
                        .map(|i| i as i64)
                        .unwrap_or(-1);
                    f >= 0 && f > w
                });
            let (kw_group, tb_group, db_group) = if want_table { (2, 0, 1) } else { (0, 1, 2) };

            for t in tables {
                if let Some(r) = match_rank(t, &typed) {
                    items.push((tb_group, r, Item { kind: ItemKind::Table, label: t.clone(), insert: quote_name(src.dialect, t) }));
                }
            }
            if my {
                // Other databases of the connection (for "db.table").
                for d in src.databases {
                    if let Some(r) = match_rank(d, &typed) {
                        items.push((db_group, r, Item { kind: ItemKind::Database, label: d.clone(), insert: quote_name(src.dialect, d) }));
                    }
                }
            }
            if !want_table {
                // Aliases of this statement.
                for (a, t) in &aliases {
                    if let Some(r) = match_rank(a, &typed) {
                        items.push((0, r, Item { kind: ItemKind::Alias, label: format!("{a}  ({t})"), insert: a.clone() }));
                    }
                }
                // Columns of the tables of this statement already loaded.
                let mut seen = HashSet::new();
                for t in refs.values() {
                    let Look::Found(d, t) = Self::lookup(src, t) else { continue };
                    if !seen.insert((d.to_lowercase(), t.to_lowercase())) {
                        continue;
                    }
                    if let Some(Some(cols)) = src.schema(&d).and_then(|s| s.columns.get(&t.to_lowercase())) {
                        for c in cols {
                            if let Some(r) = match_rank(c, &typed) {
                                items.push((1, r, Item { kind: ItemKind::Column, label: format!("{c}  ({t})"), insert: quote_name(src.dialect, c) }));
                            }
                        }
                    }
                }
            }
            for k in src.keywords {
                // Keywords only by their start: "UPD" → UPDATE, not words that contain it.
                if match_rank(k, &typed) == Some(0) {
                    items.push((kw_group, 0, Item { kind: ItemKind::Keyword, label: k.clone(), insert: keyword_case(k, &prefix) }));
                }
            }
        }

        // Best match first, then by group, then shortest name.
        items.sort_by(|a, b| {
            (a.1, a.0, a.2.insert.chars().count(), &a.2.label).cmp(&(b.1, b.0, b.2.insert.chars().count(), &b.2.label))
        });
        let mut seen = HashSet::new();
        let items: Vec<Item> = items
            .into_iter()
            .map(|(_, _, it)| it)
            .filter(|it| seen.insert((it.kind as u8, it.insert.to_lowercase())))
            .take(300)
            .collect();

        // Keep asking while something loads; the note shows only with nothing else to list.
        self.waiting = pending.clone();
        self.note = if items.is_empty() { pending } else { None };
        // Nothing to suggest, or the word is already complete.
        let complete = items.len() == 1 && items[0].insert.eq_ignore_ascii_case(&prefix);
        if self.note.is_none() && (items.is_empty() || complete) {
            let waiting = self.waiting.take();
            self.close();
            self.waiting = waiting;
            return need;
        }
        let keep = self.open
            && self.items.get(self.selected).map(|i| &i.label)
                == items.get(self.selected).map(|i| &i.label);
        if !keep {
            self.selected = 0;
            self.scroll_to_selected = true;
        }
        self.items = items;
        self.start = start;
        self.end = cursor;
        self.open = true;
        need
    }

    /// Replaces the word being written by the selected item and moves the cursor after it.
    fn accept(&mut self, ctx: &egui::Context, id: Id, text: &mut String) {
        let Some(item) = self.items.get(self.selected) else {
            self.close();
            return;
        };
        let insert = item.insert.clone();
        let total = text.chars().count();
        let (s, e) = (self.start.min(total), self.end.min(total));
        let (bs, be) = (char_to_byte(text, s), char_to_byte(text, e));
        text.replace_range(bs..be, &insert);
        let pos = s + insert.chars().count();
        let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(pos))));
        state.store(ctx, id);
        self.last_cursor = Some(pos);
        self.close();
    }
}

/// Multiline SQL editor with syntax colours and the suggestion list. Returns
/// the editor response and what should be loaded for the list (if anything).
pub fn sql_editor(
    ui: &mut egui::Ui,
    id: Id,
    text: &mut String,
    size: Vec2,
    ac: &mut SqlAutocomplete,
    src: &Sources,
) -> (egui::Response, Option<Need>) {
    let ctx = ui.ctx().clone();
    let mut need = None;
    let focused = ctx.memory(|m| m.has_focus(id));

    // Keys of the list, taken before the editor sees them.
    if ac.open && focused {
        let n = ac.items.len();
        let (down, up, pg_down, pg_up, enter, tab, esc) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::PageDown),
                i.consume_key(Modifiers::NONE, Key::PageUp),
                n > 0 && i.consume_key(Modifiers::NONE, Key::Enter),
                n > 0 && i.consume_key(Modifiers::NONE, Key::Tab),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if n > 0 {
            let moved = if down {
                Some((ac.selected + 1) % n)
            } else if up {
                Some((ac.selected + n - 1) % n)
            } else if pg_down {
                Some((ac.selected + 8).min(n - 1))
            } else if pg_up {
                Some(ac.selected.saturating_sub(8))
            } else {
                None
            };
            if let Some(s) = moved {
                ac.selected = s;
                ac.scroll_to_selected = true;
            }
        }
        if enter || tab {
            ac.accept(&ctx, id, text);
        } else if esc {
            ac.close();
        }
    }

    // Tab / Shift+Tab indent or outdent instead of replacing the selection.
    if focused && !ac.open {
        indent_keys(ui, id, text);
    }

    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = theme::is_dark();
    let mut layouter = |ui: &egui::Ui, text: &str, wrap_width: f32| {
        let mut job = highlight_cached(ui.ctx(), text, &font, dark);
        job.wrap.max_width = wrap_width;
        ui.fonts(|f| f.layout_job(job))
    };
    let out = egui::TextEdit::multiline(text)
        .id(id)
        .font(egui::TextStyle::Monospace)
        .code_editor()
        .desired_width(size.x)
        .min_size(size)
        .layouter(&mut layouter)
        .show(ui);
    let resp = out.response.clone();
    let cursor = out.cursor_range.map(|r| r.primary.ccursor.index);

    let pointer_on_popup = ac
        .popup_rect
        .zip(ctx.pointer_hover_pos())
        .is_some_and(|(r, p)| r.contains(p));
    if resp.lost_focus() && !pointer_on_popup {
        ac.close();
    } else if let Some(c) = cursor.filter(|_| resp.has_focus()) {
        let changed = resp.changed();
        let moved = ac.last_cursor != Some(c);
        if changed || moved || ac.waiting.is_some() {
            need = ac.refresh(text, c, changed, src);
        }
        ac.last_cursor = Some(c);
    }
    if resp.clicked() {
        ac.close();
    }

    if ac.open {
        let anchor = out
            .cursor_range
            .map(|r| out.galley.pos_from_cursor(&r.primary).translate(out.galley_pos.to_vec2()))
            .unwrap_or(resp.rect);
        let mut accept_idx = None;
        let area = egui::Area::new(id.with("sql_ac_popup"))
            .order(Order::Foreground)
            .fixed_pos(anchor.left_bottom() + Vec2::new(0.0, 2.0))
            .constrain(true)
            .show(&ctx, |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(240.0);
                    ui.set_max_width(460.0);
                    if let Some(note) = &ac.note {
                        ui.label(egui::RichText::new(note).italics().color(theme::TEXT_MUTED()));
                        return;
                    }
                    ScrollArea::vertical()
                        .id_salt(id.with("sql_ac_scroll"))
                        .max_height(240.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.with_layout(Layout::top_down_justified(Align::LEFT), |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for (i, it) in ac.items.iter().enumerate() {
                                    let (tag, color) = match it.kind {
                                        ItemKind::Keyword => ("SQL  ", theme::ACCENT_BLUE()),
                                        ItemKind::Table => ("TBL  ", theme::rgb(24, 140, 70)),
                                        ItemKind::Column => ("COL  ", theme::rgb(200, 120, 20)),
                                        ItemKind::Database => ("DB   ", theme::rgb(150, 70, 190)),
                                        ItemKind::Alias => ("ALIAS", theme::rgb(20, 140, 150)),
                                    };
                                    let mut job = LayoutJob::default();
                                    job.append(tag, 0.0, TextFormat { font_id: FontId::monospace(10.0), color, ..Default::default() });
                                    job.append(
                                        &it.label,
                                        8.0,
                                        TextFormat { font_id: FontId::monospace(13.0), color: theme::TEXT_PRIMARY(), ..Default::default() },
                                    );
                                    let r = ui.add(egui::SelectableLabel::new(i == ac.selected, job));
                                    if i == ac.selected && ac.scroll_to_selected {
                                        r.scroll_to_me(None);
                                    }
                                    if r.clicked() {
                                        accept_idx = Some(i);
                                    }
                                }
                            });
                        });
                    ui.label(
                        egui::RichText::new(tr("↑↓ elegir · Enter/Tab insertar · Esc cerrar"))
                            .size(10.0)
                            .color(theme::TEXT_MUTED()),
                    );
                });
            });
        ac.scroll_to_selected = false;
        ac.popup_rect = Some(area.response.rect);
        if let Some(i) = accept_idx {
            ac.selected = i;
            ac.accept(&ctx, id, text);
            ctx.memory_mut(|m| m.request_focus(id));
            ctx.request_repaint();
        }
    } else {
        ac.popup_rect = None;
    }
    (resp, need)
}

// ---------------------------------------------------------------------------
// Syntax colours
// ---------------------------------------------------------------------------

/// Kind of a piece of SQL text, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    Plain,
    Keyword,
    Type,
    Function,
    Str,
    Number,
    Comment,
    Quoted,
    Variable,
}

/// Reserved words coloured as keywords (besides the statements of the lists above).
const MORE_KEYWORDS: &[&str] = &[
    "ADD", "ALL", "ALTER", "ANY", "BY", "CHECK", "COLUMN", "CONSTRAINT", "CREATE", "DATABASE",
    "DECLARE", "DELETE", "DELIMITER", "DO", "DROP", "DUPLICATE", "EACH", "ELSEIF", "ENGINE", "ESCAPE",
    "EVENT", "FALSE", "FETCH", "FIRST", "FOR", "FULL", "FUNCTION", "IF", "IGNORE", "INDEX", "INNER",
    "INSERT", "INTERVAL", "INTO", "IS", "ITERATE", "KEY", "LAST", "LEAVE", "LEFT", "LOOP", "MODIFY",
    "NATURAL", "NO", "OF", "OUTER", "OVER", "PARTITION", "PROCEDURE", "RECURSIVE", "RENAME",
    "REPEAT", "REPLACE", "RETURN", "RETURNS", "RIGHT", "ROW", "ROWS", "SCHEMA", "SHOW", "TABLE",
    "TEMPORARY", "TO", "TRIGGER", "TRUE", "UNIQUE", "UNSIGNED", "UNTIL", "USE", "VIEW", "WHILE",
    "WINDOW", "AFTER", "BEFORE", "CASCADE", "RESTRICT", "ACTION", "COMMENT", "CHARSET",
    "CHARACTER", "COLLATE", "AUTO_INCREMENT", "ZEROFILL", "DEFINER", "INVOKER", "SECURITY",
    "LANGUAGE", "OWNER", "SEQUENCE", "EXTENSION", "IDENTITY", "GENERATED", "ALWAYS", "STORED",
    "VIRTUAL", "SIGNAL", "SQLSTATE", "HANDLER", "CONTINUE", "EXIT", "CURSOR", "OPEN", "CLOSE",
];

/// Data types, coloured apart.
const TYPES: &[&str] = &[
    "INT", "INTEGER", "TINYINT", "SMALLINT", "MEDIUMINT", "BIGINT", "DECIMAL", "NUMERIC", "FLOAT",
    "DOUBLE", "REAL", "BIT", "BOOL", "BOOLEAN", "CHAR", "VARCHAR", "TEXT", "TINYTEXT", "MEDIUMTEXT",
    "LONGTEXT", "BINARY", "VARBINARY", "BLOB", "TINYBLOB", "MEDIUMBLOB", "LONGBLOB", "ENUM",
    "DATE", "TIME", "DATETIME", "TIMESTAMP", "YEAR", "JSON", "JSONB", "UUID", "SERIAL", "BIGSERIAL",
    "SMALLSERIAL", "BYTEA", "VARYING", "PRECISION", "TIMESTAMPTZ", "INET", "CIDR", "MONEY", "XML",
    "GEOMETRY", "POINT",
];

/// Functions of the word lists: coloured as functions when called.
const FUNCTIONS: &[&str] = &[
    "COUNT", "SUM", "AVG", "MIN", "MAX", "COALESCE", "CAST", "NOW", "CONCAT", "IFNULL",
    "DATE_FORMAT", "GROUP_CONCAT", "STRING_AGG", "ARRAY_AGG", "GENERATE_SERIES",
];

fn keyword_set() -> &'static HashSet<String> {
    static SET: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        COMMON_SQL
            .iter()
            .chain(MYSQL_SQL)
            .chain(PG_SQL)
            .flat_map(|w| w.split(' '))
            .chain(MORE_KEYWORDS.iter().copied())
            .map(|w| w.to_ascii_uppercase())
            .filter(|w| !TYPES.contains(&w.as_str()) && !FUNCTIONS.contains(&w.as_str()))
            .collect()
    })
}

/// Splits SQL text into coloured spans (byte ranges).
fn sql_spans(text: &str) -> Vec<(std::ops::Range<usize>, Span)> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out: Vec<(std::ops::Range<usize>, Span)> = Vec::new();
    let push = |r: std::ops::Range<usize>, k: Span, out: &mut Vec<(std::ops::Range<usize>, Span)>| {
        if r.is_empty() {
            return;
        }
        match out.last_mut() {
            Some((last, lk)) if *lk == k && last.end == r.start => last.end = r.end,
            _ => out.push((r, k)),
        }
    };
    let words = keyword_set();
    let mut i = 0;
    while i < n {
        let c = b[i];
        let next = b.get(i + 1).copied();
        let start = i;
        let kind = match c {
            b'-' if next == Some(b'-') => {
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
                Span::Comment
            }
            b'#' => {
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
                Span::Comment
            }
            b'/' if next == Some(b'*') => {
                i += 2;
                while i < n && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(n);
                Span::Comment
            }
            b'\'' | b'"' | b'`' => {
                i += 1;
                loop {
                    if i >= n {
                        break;
                    }
                    if b[i] == b'\\' && c == b'\'' {
                        i += 2;
                        continue;
                    }
                    if b[i] == c {
                        if b.get(i + 1) == Some(&c) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                i = i.min(n);
                if c == b'\'' {
                    Span::Str
                } else {
                    Span::Quoted
                }
            }
            b'@' | b'$' if next.is_some_and(|x| x.is_ascii_alphanumeric() || x == b'_' || x == b'@') => {
                i += 1;
                while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'@' || b[i] == b'.') {
                    i += 1;
                }
                Span::Variable
            }
            b'0'..=b'9' => {
                let prev_word = start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_');
                while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                    i += 1;
                }
                if prev_word {
                    Span::Plain
                } else {
                    Span::Number
                }
            }
            _ if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 => {
                while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80) {
                    i += 1;
                }
                let w = &text[start..i];
                let after_dot = start > 0 && b[start - 1] == b'.';
                let mut j = i;
                while j < n && b[j] == b' ' {
                    j += 1;
                }
                let call = j < n && b[j] == b'(';
                let upper = w.to_ascii_uppercase();
                if after_dot || (i < n && b[i] == b'.') {
                    Span::Plain
                } else if TYPES.contains(&upper.as_str()) {
                    Span::Type
                } else if words.contains(&upper) {
                    Span::Keyword
                } else if call {
                    Span::Function
                } else {
                    Span::Plain
                }
            }
            _ => {
                // One character (whole UTF-8 sequence).
                i += text[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
                Span::Plain
            }
        };
        if i == start {
            i += 1;
        }
        push(start..i, kind, &mut out);
    }
    out
}

fn span_color(k: Span, dark: bool) -> egui::Color32 {
    use egui::Color32 as C;
    match (k, dark) {
        (Span::Plain, _) => theme::TEXT_PRIMARY(),
        (Span::Keyword, false) => C::from_rgb(0, 70, 190),
        (Span::Keyword, true) => C::from_rgb(110, 165, 250),
        (Span::Type, false) => C::from_rgb(0, 128, 128),
        (Span::Type, true) => C::from_rgb(80, 200, 190),
        (Span::Function, false) => C::from_rgb(140, 60, 170),
        (Span::Function, true) => C::from_rgb(205, 140, 230),
        (Span::Str, false) => C::from_rgb(178, 34, 34),
        (Span::Str, true) => C::from_rgb(235, 140, 110),
        (Span::Number, false) => C::from_rgb(20, 130, 40),
        (Span::Number, true) => C::from_rgb(150, 210, 120),
        (Span::Comment, false) => C::from_rgb(130, 130, 130),
        (Span::Comment, true) => C::from_rgb(125, 132, 140),
        (Span::Quoted, false) => C::from_rgb(150, 90, 0),
        (Span::Quoted, true) => C::from_rgb(225, 185, 100),
        (Span::Variable, false) => C::from_rgb(170, 60, 110),
        (Span::Variable, true) => C::from_rgb(235, 130, 175),
    }
}

/// Coloured layout of the SQL text.
fn highlight(text: &str, font: &FontId, dark: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (r, k) in sql_spans(text) {
        job.append(
            &text[r],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: span_color(k, dark),
                italics: k == Span::Comment,
                ..Default::default()
            },
        );
    }
    job
}

/// [`highlight`] kept between frames for unchanged text (big scripts).
fn highlight_cached(ctx: &egui::Context, text: &str, font: &FontId, dark: bool) -> LayoutJob {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    font.size.to_bits().hash(&mut h);
    dark.hash(&mut h);
    let key = h.finish();
    let id = Id::new("sql_highlight_cache");
    if let Some((k, job)) = ctx.data(|d| d.get_temp::<(u64, std::sync::Arc<LayoutJob>)>(id)) {
        if k == key {
            return (*job).clone();
        }
    }
    let job = highlight(text, font, dark);
    ctx.data_mut(|d| d.insert_temp(id, (key, std::sync::Arc::new(job.clone()))));
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn aliases_and_tables() {
        let m = table_refs(&chars("SELECT u.id FROM users u, items JOIN orders AS o ON o.uid = u.id WHERE 1"));
        assert_eq!(m.get("u").map(String::as_str), Some("users"));
        assert_eq!(m.get("o").map(String::as_str), Some("orders"));
        assert_eq!(m.get("items").map(String::as_str), Some("items"));
        assert!(!m.contains_key("where"));
        let m = table_refs(&chars("UPDATE `shop`.`clients` c SET c.name = 1"));
        assert_eq!(m.get("c").map(String::as_str), Some("shop.clients"));
        assert_eq!(m.get("clients").map(String::as_str), Some("shop.clients"));
    }

    #[test]
    fn literals_and_comments() {
        let s = chars("SELECT 'abc' FROM t -- com\nWHERE");
        assert!(!in_literal_or_comment(&s, 7));
        assert!(in_literal_or_comment(&s, 10));
        assert!(!in_literal_or_comment(&s, 18));
        assert!(in_literal_or_comment(&s, 24));
        assert!(!in_literal_or_comment(&s, s.len()));
    }

    #[test]
    fn qualifier() {
        let s = chars("SELECT `my tab`.");
        assert_eq!(qualifier_before(&s, s.len() - 1).map(|q| q.0), Some("my tab".to_string()));
        let s = chars("x sales.orders.");
        assert_eq!(qualifier_before(&s, s.len() - 1).map(|q| q.0), Some("sales.orders".to_string()));
    }

    #[test]
    fn suggestions() {
        let kw = build_keywords(vec!["UPDATEXML".into(), "update".into()], false);
        let mut schema = SchemaCache { tables: vec!["users".into(), "user_roles".into()], ..Default::default() };
        schema.columns.insert("users".into(), Some(vec!["id".into(), "name".into()]));
        let dbs = vec!["intranet".to_string()];
        let src = Sources {
            keywords: &kw,
            db: "intranet",
            databases: &dbs,
            schemas: HashMap::from([("intranet".to_string(), &schema)]),
            dialect: Dialect::My,
        };
        let mut ac = SqlAutocomplete::default();

        ac.refresh("upd", 3, true, &src);
        assert!(ac.open);
        assert_eq!(ac.items[0].insert, "update");

        let t = "SELECT * FROM us";
        ac.refresh(t, t.len(), true, &src);
        assert_eq!(ac.items[0].kind as u8, ItemKind::Table as u8);

        let t = "SELECT u. FROM users u";
        ac.refresh(t, 9, true, &src);
        assert_eq!(ac.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["id", "name"]);

        let t = "SELECT * FROM roles.";
        let need = ac.refresh(t, t.len(), true, &src);
        assert!(need.is_none() && !ac.open);

        let t = "SELECT * FROM user_roles.";
        let need = ac.refresh(t, t.len(), true, &src);
        assert_eq!(need, Some(Need::Columns("intranet".into(), "user_roles".into())));
        assert!(ac.open && ac.note.is_some());
    }

    #[test]
    fn databases_and_aliases() {
        let kw = build_keywords(Vec::new(), false);
        let mut intranet = SchemaCache { tables: vec!["intranet".into(), "permisos".into()], ..Default::default() };
        intranet.columns.insert("intranet".into(), Some(vec!["config".into(), "id".into()]));
        let mut personal = SchemaCache { tables: vec!["empleados".into()], ..Default::default() };
        personal.columns.insert("empleados".into(), Some(vec!["legajo".into(), "nombre".into()]));
        let dbs = vec!["intranet".to_string(), "personal".to_string(), "ventas".to_string()];
        let mut src = Sources {
            keywords: &kw,
            db: "intranet",
            databases: &dbs,
            schemas: HashMap::from([("intranet".to_string(), &intranet)]),
            dialect: Dialect::My,
        };
        let mut ac = SqlAutocomplete::default();

        // "pers" after JOIN: the database, then SQL words; "per" also the table "permisos".
        let t = "SELECT * FROM intranet AS i INNER JOIN per";
        ac.refresh(t, t.len(), true, &src);
        let kinds: Vec<(u8, &str)> = ac.items.iter().map(|i| (i.kind as u8, i.label.as_str())).collect();
        assert!(kinds.contains(&(ItemKind::Table as u8, "permisos")));
        assert!(kinds.contains(&(ItemKind::Database as u8, "personal")));

        // Alias offered as a word, and "i." gives the columns of its table.
        let t = "SELECT i FROM intranet AS i";
        ac.refresh(t, 8, true, &src);
        assert_eq!(ac.items[0].kind as u8, ItemKind::Alias as u8);
        assert_eq!(ac.items[0].insert, "i");
        let t = "SELECT i.conf FROM intranet AS i";
        ac.refresh(t, 13, true, &src);
        assert_eq!(ac.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["config"]);

        // "personal." asks for that database's tables, then lists them.
        let t = "SELECT * FROM personal.";
        assert_eq!(ac.refresh(t, t.len(), true, &src), Some(Need::Tables("personal".into())));
        assert!(ac.open && ac.note.is_some());
        src.schemas.insert("personal".into(), &personal);
        ac.refresh(t, t.len(), false, &src);
        assert_eq!(ac.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["empleados"]);

        // Alias of db.table: columns of the other database's table.
        let t = "SELECT e. FROM personal.empleados e";
        ac.refresh(t, 9, true, &src);
        assert_eq!(ac.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["legajo", "nombre"]);
    }

    #[test]
    fn syntax_spans() {
        let t = "SELECT `a`, count(*) FROM t WHERE x = 'it''s' AND n > 10 -- fin\nLIMIT 5";
        let spans = sql_spans(t);
        let kind_of = |w: &str| spans.iter().find(|(r, _)| &t[r.clone()] == w).map(|(_, k)| *k);
        assert_eq!(kind_of("SELECT"), Some(Span::Keyword));
        assert_eq!(kind_of("`a`"), Some(Span::Quoted));
        assert_eq!(kind_of("count"), Some(Span::Function));
        assert_eq!(kind_of("'it''s'"), Some(Span::Str));
        assert_eq!(kind_of("10"), Some(Span::Number));
        assert_eq!(kind_of("-- fin"), Some(Span::Comment));
        // Every byte covered once, in order.
        let mut pos = 0;
        for (r, _) in &spans {
            assert_eq!(r.start, pos);
            pos = r.end;
        }
        assert_eq!(pos, t.len());
    }
}

/// Tab / Shift+Tab in the code editor `id` (call it before showing the
/// editor, while it has the keyboard): indent or outdent the lines of the
/// selection instead of replacing it with a tab.
pub fn indent_keys(ui: &mut egui::Ui, id: Id, text: &mut String) {
    let ctx = ui.ctx().clone();
    let (tab, back) = ui.input_mut(|i| {
        (i.consume_key(Modifiers::NONE, Key::Tab), i.consume_key(Modifiers::SHIFT, Key::Tab))
    });
    if !(tab || back) {
        return;
    }
    let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
    let n = text.chars().count();
    let (a, b) = state
        .cursor
        .char_range()
        .map(|r| (r.primary.index, r.secondary.index))
        .unwrap_or((n, n));
    let ((s, e), flip) = (if a <= b { (a, b) } else { (b, a) }, a > b);
    let (ns, ne) = indent_lines(text, s.min(n), e.min(n), back);
    let (p, q) = if flip { (ne, ns) } else { (ns, ne) };
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(p), CCursor::new(q))));
    state.store(&ctx, id);
}

/// Indent unit of the SQL editor.
const INDENT: &str = "    ";

/// Tab / Shift+Tab over the char range `s..e` of `text`. Without a selection
/// Tab inserts an indent at the cursor; with one, every line it touches gets
/// one more indent. Shift+Tab takes one indent (or a tab) off the start of
/// each line touched. Returns the new range, in chars.
fn indent_lines(text: &mut String, s: usize, e: usize, back: bool) -> (usize, usize) {
    let byte = |t: &str, c: usize| t.char_indices().nth(c).map_or(t.len(), |(b, _)| b);
    if !back && s == e {
        let at = byte(text, s);
        text.insert_str(at, INDENT);
        let w = INDENT.len();
        return (s + w, s + w);
    }
    let (bs, be) = (byte(text, s), byte(text, e));
    // A selection that ends right at the start of a line leaves that line alone.
    let be_eff = if be > bs && text[..be].ends_with('\n') { be - 1 } else { be };
    let first = text[..bs].rfind('\n').map_or(0, |i| i + 1);
    let mut starts = vec![first];
    for (i, ch) in text[first..be_eff].char_indices() {
        if ch == '\n' {
            starts.push(first + i + 1);
        }
    }
    // Chars added (+) or removed (-) on each line, applied from the end.
    let mut deltas: Vec<(usize, isize)> = Vec::new();
    for &ls in starts.iter().rev() {
        if back {
            let rest = &text[ls..];
            let k = if rest.starts_with('\t') {
                1
            } else {
                rest.chars().take(INDENT.len()).take_while(|c| *c == ' ').count()
            };
            if k > 0 {
                text.replace_range(ls..ls + k, "");
                deltas.push((ls, -(k as isize)));
            }
        } else {
            text.insert_str(ls, INDENT);
            deltas.push((ls, INDENT.len() as isize));
        }
    }
    // Move both ends of the range by what changed before them (indents are ASCII,
    // so byte offsets of line starts map one to one onto char counts here).
    let shift = |b: usize| -> isize {
        deltas
            .iter()
            .filter(|(ls, _)| *ls < b || (*ls == b && !back))
            .map(|&(ls, d)| if d < 0 { -(d.unsigned_abs().min(b - ls) as isize) } else { d })
            .sum()
    };
    let ns = (s as isize + shift(bs)).max(0) as usize;
    let ne = (e as isize + shift(be)).max(0) as usize;
    // A cursor with no selection stays on its line after Shift+Tab.
    (ns.min(ne), ne.max(ns))
}

#[cfg(test)]
mod indent_tests {
    use super::indent_lines;

    #[test]
    fn tab_inserts_at_cursor() {
        let mut t = "SELECT 1".to_string();
        assert_eq!(indent_lines(&mut t, 0, 0, false), (4, 4));
        assert_eq!(t, "    SELECT 1");
    }

    #[test]
    fn tab_indents_selected_lines() {
        let mut t = "a\nb\nc".to_string();
        let r = indent_lines(&mut t, 0, 5, false);
        assert_eq!(t, "    a\n    b\n    c");
        assert_eq!(r, (4, 17));
    }

    #[test]
    fn shift_tab_outdents() {
        let mut t = "    a\n  b\nc".to_string();
        let r = indent_lines(&mut t, 0, 12, true);
        assert_eq!(t, "a\nb\nc");
        assert_eq!(r, (0, 6));
    }

    #[test]
    fn shift_tab_without_selection() {
        let mut t = "x\n    abc".to_string();
        assert_eq!(indent_lines(&mut t, 8, 8, true), (4, 4));
        assert_eq!(t, "x\nabc");
    }
}
