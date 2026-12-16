//! Read-only connections: which SQL statements may run.
//!
//! A connection opened "Solo lectura" accepts statements that only read
//! (SELECT, SHOW, EXPLAIN, DESCRIBE...). Everything else is refused before
//! it reaches the server, with a clear message. On top of this check the
//! query editor runs scripts in a read-only session (see
//! `db::execute_sql_ro`), so the server also refuses changes the check can't
//! see, such as a function with side effects called from a SELECT.

use crate::db::{split_sql_statements, Dialect};

/// Words of a statement outside strings, quoted names and comments,
/// upper-cased. `/*! ... */` comments of MySQL are code and are kept.
fn words(st: &str) -> Vec<String> {
    let chars: Vec<char> = st.chars().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur).to_ascii_uppercase());
        }
    };
    while i < n {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        // Strings and quoted identifiers: skipped (a quoted name counts as one word).
        if c == '\'' || c == '"' || c == '`' {
            flush(&mut cur, &mut out);
            let q = c;
            i += 1;
            while i < n {
                if chars[i] == '\\' && q == '\'' {
                    i += 2;
                    continue;
                }
                if chars[i] == q {
                    if chars.get(i + 1) == Some(&q) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
            if q != '\'' {
                out.push("\"NAME\"".into());
            }
            continue;
        }
        // PostgreSQL dollar quoting: $$...$$ or $tag$...$tag$.
        if c == '$' {
            let mut j = i + 1;
            while j < n && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j < n && chars[j] == '$' && (j == i + 1 || !chars[i + 1].is_ascii_digit()) {
                flush(&mut cur, &mut out);
                let tag: String = chars[i..=j].iter().collect();
                let rest: String = chars[j + 1..].iter().collect();
                match rest.find(&tag) {
                    Some(p) => i = j + 1 + rest[..p].chars().count() + tag.chars().count(),
                    None => i = n,
                }
                continue;
            }
        }
        let dash = c == '-' && next == Some('-');
        if dash || c == '#' {
            flush(&mut cur, &mut out);
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            flush(&mut cur, &mut out);
            if chars.get(i + 2) == Some(&'!') {
                // Executable comment: skip "/*!" and the version number.
                i += 3;
                while i < n && chars[i].is_ascii_digit() {
                    i += 1;
                }
                continue;
            }
            i += 2;
            while i < n && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        if c == '*' && next == Some('/') {
            // End of an executable comment.
            flush(&mut cur, &mut out);
            i += 2;
            continue;
        }
        if c.is_alphanumeric() || c == '_' || c == '@' {
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
            if c == '(' || c == ')' {
                out.push(c.to_string());
            }
        }
        i += 1;
    }
    flush(&mut cur, &mut out);
    out
}

/// Words that change data or structure when they lead a (sub)statement.
const WRITE_WORDS: [&str; 7] = ["INSERT", "UPDATE", "DELETE", "REPLACE", "MERGE", "UPSERT", "TRUNCATE"];

/// Why a statement is refused on a read-only connection, or None when it
/// only reads. The text is the statement's leading keyword(s).
fn refused(st: &str, d: Dialect) -> Option<String> {
    let w = words(st);
    let first = w.iter().find(|x| *x != "(")?.clone();
    let has = |k: &str| w.iter().any(|x| x == k);
    let has_pair = |a: &str, b: &str| w.windows(2).any(|p| p[0] == a && p[1] == b);
    let deny = || Some(first.clone());
    match first.as_str() {
        "SELECT" | "VALUES" | "TABLE" => {
            // SELECT ... INTO OUTFILE / DUMPFILE writes a file on the server;
            // PostgreSQL's SELECT ... INTO creates a table.
            if has_pair("INTO", "OUTFILE") || has_pair("INTO", "DUMPFILE") {
                return Some("SELECT ... INTO OUTFILE".into());
            }
            if d == Dialect::Pg && has("INTO") {
                return Some("SELECT ... INTO".into());
            }
            None
        }
        "WITH" => {
            // Data-modifying CTEs (PostgreSQL) and WITH ... UPDATE/DELETE (MySQL 8).
            if let Some(k) = w.iter().find(|x| WRITE_WORDS.contains(&x.as_str())) {
                return Some(format!("WITH ... {k}"));
            }
            if d == Dialect::Pg && has("INTO") {
                return Some("WITH ... INTO".into());
            }
            None
        }
        "SHOW" | "DESCRIBE" | "DESC" | "HELP" | "USE" | "CHECKSUM" => None,
        // EXPLAIN ANALYZE runs the statement (PostgreSQL), so look at what it explains.
        "EXPLAIN" => {
            let k = w.iter().find(|x| WRITE_WORDS.contains(&x.as_str()) || *x == "CREATE");
            match k {
                Some(k) if has("ANALYZE") || has("ANALYSE") => Some(format!("EXPLAIN ANALYZE {k}")),
                _ => None,
            }
        }
        "CHECK" => {
            // CHECK TABLE only reads, except FOR UPGRADE (may mark the table).
            if has("UPGRADE") {
                deny()
            } else {
                None
            }
        }
        // Transactions: harmless, unless one asks to write.
        "BEGIN" | "START" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "END" | "ABORT" => {
            if has_pair("READ", "WRITE") {
                Some(format!("{first} ... READ WRITE"))
            } else {
                None
            }
        }
        "SET" => {
            // Session variables are fine; not those that would undo the
            // read-only mode or change the server or accounts.
            let bad = ["GLOBAL", "PERSIST", "PERSIST_ONLY", "PASSWORD", "ROLE", "TRANSACTION", "CHARACTERISTICS"];
            if let Some(k) = w.iter().find(|x| bad.contains(&x.as_str())) {
                return Some(format!("SET {k}"));
            }
            if w.iter().any(|x| x.contains("READ_ONLY") || x.starts_with("@@GLOBAL")) {
                return Some("SET read_only".into());
            }
            None
        }
        "PREPARE" | "EXECUTE" | "DEALLOCATE" | "FETCH" | "CLOSE" | "MOVE" | "DECLARE" | "DISCARD" | "LISTEN"
        | "UNLISTEN" | "RESET" => {
            // Cursors and prepared statements: a PREPARE/DECLARE of a write is refused.
            if let Some(k) = w.iter().skip(1).find(|x| WRITE_WORDS.contains(&x.as_str())) {
                return Some(format!("{first} ... {k}"));
            }
            if first == "EXECUTE" && d == Dialect::My {
                // The prepared text isn't known here.
                return deny();
            }
            None
        }
        _ => deny(),
    }
}

/// First statement of `sql` that a read-only connection refuses, as its
/// leading keyword(s). None when the whole script only reads.
pub fn first_write(sql: &str, d: Dialect) -> Option<String> {
    split_sql_statements(sql).iter().find_map(|st| refused(st, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn my(s: &str) -> Option<String> {
        first_write(s, Dialect::My)
    }
    fn pg(s: &str) -> Option<String> {
        first_write(s, Dialect::Pg)
    }

    #[test]
    fn reads_pass() {
        for s in [
            "SELECT * FROM t WHERE a = 'DELETE FROM x'",
            "  -- comment\n/* c */ select 1",
            "SHOW TABLES; DESCRIBE t; EXPLAIN SELECT 1",
            "(SELECT 1) UNION (SELECT 2)",
            "WITH c AS (SELECT 1) SELECT * FROM c",
            "SELECT a INTO @x FROM t",
            "SET NAMES utf8mb4; SET @a = 1; USE db",
            "BEGIN; SELECT 1; ROLLBACK",
            "SELECT * FROM t FOR UPDATE",
            "SELECT `update` FROM `delete`",
            "/*!40101 SET NAMES utf8 */",
            "CHECK TABLE t",
        ] {
            assert_eq!(my(s), None, "{s}");
        }
        assert_eq!(pg("SELECT $$ DROP TABLE x $$"), None);
        assert_eq!(pg("EXPLAIN DELETE FROM t"), None);
    }

    #[test]
    fn writes_refused() {
        assert_eq!(my("SELECT 1; INSERT INTO t VALUES (1)").as_deref(), Some("INSERT"));
        assert_eq!(my("update t set a=1").as_deref(), Some("UPDATE"));
        assert_eq!(my("DROP TABLE t").as_deref(), Some("DROP"));
        assert_eq!(my("ALTER TABLE t ADD c INT").as_deref(), Some("ALTER"));
        assert_eq!(my("TRUNCATE t").as_deref(), Some("TRUNCATE"));
        assert_eq!(my("CALL p()").as_deref(), Some("CALL"));
        assert_eq!(my("CREATE TABLE x (a int)").as_deref(), Some("CREATE"));
        assert_eq!(my("SELECT * FROM t INTO OUTFILE '/tmp/x'").as_deref(), Some("SELECT ... INTO OUTFILE"));
        assert_eq!(my("SET GLOBAL max_connections = 1").as_deref(), Some("SET GLOBAL"));
        assert_eq!(my("SET SESSION TRANSACTION READ WRITE").as_deref(), Some("SET TRANSACTION"));
        assert_eq!(my("SET @@session.transaction_read_only = 0").as_deref(), Some("SET read_only"));
        assert_eq!(my("START TRANSACTION READ WRITE").as_deref(), Some("START ... READ WRITE"));
        assert_eq!(my("WITH c AS (SELECT 1) DELETE FROM t").as_deref(), Some("WITH ... DELETE"));
        assert_eq!(my("/*!40000 ALTER TABLE t DISABLE KEYS */").as_deref(), Some("ALTER"));
        assert_eq!(my("OPTIMIZE TABLE t").as_deref(), Some("OPTIMIZE"));
        assert_eq!(pg("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d").as_deref(), Some("WITH ... DELETE"));
        assert_eq!(pg("SELECT * INTO nueva FROM t").as_deref(), Some("SELECT ... INTO"));
        assert_eq!(pg("EXPLAIN ANALYZE DELETE FROM t").as_deref(), Some("EXPLAIN ANALYZE DELETE"));
        assert_eq!(pg("DO $$ BEGIN END $$").as_deref(), Some("DO"));
        assert_eq!(pg("VACUUM t").as_deref(), Some("VACUUM"));
    }
}
