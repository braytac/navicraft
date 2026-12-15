//! Users and roles of a MySQL / MariaDB server: listing, details and the SQL to save them.

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::db::{self, Backend};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    MariaDb,
    MySql,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Account {
    pub name: String,
    pub host: String,
    pub is_role: bool,
    pub plugin: String,
    pub locked: bool,
}

impl Account {
    pub fn label(&self) -> String {
        label_of(&self.name, &self.host)
    }
    pub fn sql(&self) -> String {
        acct_sql(&self.name, &self.host, self.is_role)
    }
}

pub fn label_of(name: &str, host: &str) -> String {
    if host.is_empty() {
        name.to_string()
    } else {
        format!("{name}@{host}")
    }
}

fn lit(s: &str) -> String {
    db::quote_sql_string(s)
}

fn ident(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

/// Account as written in SQL: `'user'@'host'`, or `` `role` `` for MariaDB roles.
pub fn acct_sql(name: &str, host: &str, is_role: bool) -> String {
    if is_role && host.is_empty() {
        ident(name)
    } else {
        format!("{}@{}", lit(name), lit(host))
    }
}

#[derive(Debug, Clone, Default)]
pub struct AccountList {
    pub accounts: Vec<Account>,
    pub roles_supported: bool,
    pub flavor: Option<Flavor>,
}

impl AccountList {
    pub fn flavor(&self) -> Flavor {
        self.flavor.unwrap_or(Flavor::MySql)
    }
}

pub fn list_accounts(b: &Backend) -> Result<AccountList, String> {
    let (cols, rows) = db::query_rows(b, None, "SELECT * FROM mysql.user")
        .map_err(|e| tf!("No se pudo leer mysql.user: {}", e))?;
    let idx = |n: &str| cols.iter().position(|c| c.eq_ignore_ascii_case(n));
    let (i_user, i_host) = (idx("User"), idx("Host"));
    let i_plugin = idx("plugin");
    let i_role = idx("is_role");
    let i_locked = idx("account_locked");
    let i_expired = idx("password_expired");
    let i_auth = idx("authentication_string");
    let get = |r: &Vec<Option<String>>, i: Option<usize>| {
        i.and_then(|i| r.get(i).cloned().flatten()).unwrap_or_default()
    };
    let flavor = if i_role.is_some() { Flavor::MariaDb } else { Flavor::MySql };
    let roles_supported = i_role.is_some()
        || db::query_rows(b, None, "SELECT 1 FROM mysql.role_edges LIMIT 0").is_ok();
    let mut accounts = Vec::new();
    for r in &rows {
        let locked = get(r, i_locked).eq_ignore_ascii_case("Y");
        let is_role = match i_role {
            Some(_) => get(r, i_role).eq_ignore_ascii_case("Y"),
            None => {
                roles_supported
                    && locked
                    && get(r, i_expired).eq_ignore_ascii_case("Y")
                    && get(r, i_auth).is_empty()
            }
        };
        accounts.push(Account {
            name: get(r, i_user),
            host: get(r, i_host),
            is_role,
            plugin: get(r, i_plugin),
            locked,
        });
    }
    accounts.sort_by(|a, b| {
        (a.name.to_lowercase(), a.host.to_lowercase()).cmp(&(b.name.to_lowercase(), b.host.to_lowercase()))
    });
    Ok(AccountList { accounts, roles_supported, flavor: Some(flavor) })
}

/// Privilege lists shown in the editor (upper case, as used in SQL).
pub fn server_privs(f: Flavor) -> Vec<&'static str> {
    let mut v = vec![
        "ALTER", "ALTER ROUTINE", "CREATE", "CREATE ROUTINE", "CREATE TABLESPACE",
        "CREATE TEMPORARY TABLES", "CREATE USER", "CREATE VIEW", "DELETE", "DROP", "EVENT",
        "EXECUTE", "FILE", "GRANT OPTION", "INDEX", "INSERT", "LOCK TABLES", "PROCESS",
        "REFERENCES", "RELOAD", "REPLICATION CLIENT", "REPLICATION SLAVE", "SELECT",
        "SHOW DATABASES", "SHOW VIEW", "SHUTDOWN", "SUPER", "TRIGGER", "UPDATE",
    ];
    match f {
        Flavor::MariaDb => v.push("DELETE HISTORY"),
        Flavor::MySql => v.extend(["CREATE ROLE", "DROP ROLE"]),
    }
    v.sort();
    v
}

pub fn db_privs(f: Flavor) -> Vec<&'static str> {
    let mut v = vec![
        "ALTER", "ALTER ROUTINE", "CREATE", "CREATE ROUTINE", "CREATE TEMPORARY TABLES",
        "CREATE VIEW", "DELETE", "DROP", "EVENT", "EXECUTE", "GRANT OPTION", "INDEX", "INSERT",
        "LOCK TABLES", "REFERENCES", "SELECT", "SHOW VIEW", "TRIGGER", "UPDATE",
    ];
    if f == Flavor::MariaDb {
        v.push("DELETE HISTORY");
    }
    v.sort();
    v
}

pub fn table_privs(f: Flavor) -> Vec<&'static str> {
    let mut v = vec![
        "ALTER", "CREATE", "CREATE VIEW", "DELETE", "DROP", "GRANT OPTION", "INDEX", "INSERT",
        "REFERENCES", "SELECT", "SHOW VIEW", "TRIGGER", "UPDATE",
    ];
    if f == Flavor::MariaDb {
        v.push("DELETE HISTORY");
    }
    v.sort();
    v
}

/// "ALTER ROUTINE" -> "Alter Routine".
pub fn priv_title(p: &str) -> String {
    p.split(' ')
        .map(|w| {
            let lw = w.to_lowercase();
            let mut c = lw.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Privileges on one database (`table` empty) or one table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObjPriv {
    pub db: String,
    pub table: String,
    pub privs: BTreeSet<String>,
}

impl ObjPriv {
    pub fn label(&self) -> String {
        if self.table.is_empty() {
            format!("{}.*", self.db)
        } else {
            format!("{}.{}", self.db, self.table)
        }
    }
    fn on_sql(&self) -> String {
        if self.table.is_empty() {
            format!("{}.*", ident(&self.db))
        } else {
            format!("{}.{}", ident(&self.db), ident(&self.table))
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountDetails {
    pub name: String,
    pub host: String,
    pub is_role: bool,
    pub plugin: String,
    pub max_queries: String,
    pub max_updates: String,
    pub max_connections: String,
    pub max_user_connections: String,
    /// "" (none), "ANY", "X509" or "SPECIFIED".
    pub ssl_type: String,
    pub ssl_cipher: String,
    pub x509_issuer: String,
    pub x509_subject: String,
    pub server_privs: BTreeSet<String>,
    /// Global privileges not shown in the list (kept as they are).
    pub other_privs: BTreeSet<String>,
    pub object_privs: Vec<ObjPriv>,
    /// Roles granted to this account (labels).
    pub member_of: BTreeSet<String>,
    /// Accounts this role is granted to (labels, roles only).
    pub members: BTreeSet<String>,
}

impl AccountDetails {
    pub fn new_user() -> Self {
        Self {
            host: "%".into(),
            max_queries: "0".into(),
            max_updates: "0".into(),
            max_connections: "0".into(),
            max_user_connections: "0".into(),
            ..Default::default()
        }
    }
    pub fn new_role(f: Flavor) -> Self {
        Self {
            is_role: true,
            host: if f == Flavor::MySql { "%".into() } else { String::new() },
            ..Self::new_user()
        }
    }
    pub fn label(&self) -> String {
        label_of(&self.name, &self.host)
    }
    pub fn sql(&self) -> String {
        acct_sql(&self.name, &self.host, self.is_role)
    }
}

/// Finds `kw` outside quotes, backticks and parentheses.
fn find_kw(s: &str, kw: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let kwb = kw.as_bytes();
    let (mut q, mut depth) = (0u8, 0i32);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if q != 0 {
            if c == q {
                q = 0;
            } else if c == b'\\' {
                i += 1;
            }
        } else {
            match c {
                b'`' | b'\'' | b'"' => q = c,
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {
                    if depth == 0
                        && i + kwb.len() <= bytes.len()
                        && bytes[i..i + kwb.len()].eq_ignore_ascii_case(kwb)
                    {
                        return Some(i);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Splits on commas outside quotes / parentheses.
fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut q, mut depth) = (None::<char>, 0i32);
    for c in s.chars() {
        match q {
            Some(qc) => {
                cur.push(c);
                if c == qc {
                    q = None;
                }
            }
            None => match c {
                '`' | '\'' | '"' => {
                    q = Some(c);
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
                _ if c == sep && depth == 0 => out.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            },
        }
    }
    out.push(cur);
    out.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 {
        let f = s.chars().next().unwrap();
        if (f == '`' || f == '\'' || f == '"') && s.ends_with(f) {
            let inner = &s[1..s.len() - 1];
            let dbl = format!("{f}{f}");
            return inner.replace(&dbl, &f.to_string()).replace("\\'", "'");
        }
    }
    s.to_string()
}

/// `'u'@'h'` or `` `role` `` -> label.
fn account_label(s: &str) -> String {
    let parts = split_top(s, '@');
    match parts.as_slice() {
        [n] => unquote(n),
        [n, h, ..] => label_of(&unquote(n), &unquote(h)),
        _ => String::new(),
    }
}

/// Fills privileges and role memberships from `SHOW GRANTS` lines.
fn apply_grants(d: &mut AccountDetails, lines: &[String], f: Flavor) {
    let known: BTreeSet<&str> = server_privs(f).into_iter().collect();
    let mut objs: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for line in lines {
        let l = line.trim();
        if l.len() < 6 || !l[..6].eq_ignore_ascii_case("GRANT ") {
            continue;
        }
        let body = &l[6..];
        let Some(to) = find_kw(body, " TO ") else { continue };
        let tail = body[to..].to_ascii_uppercase();
        let grant_opt = tail.contains("WITH GRANT OPTION");
        let head = &body[..to];
        let Some(on) = find_kw(head, " ON ") else {
            for r in split_top(head, ',') {
                d.member_of.insert(account_label(&r));
            }
            continue;
        };
        let privs_txt = head[..on].trim();
        let mut obj = head[on + 4..].trim().to_string();
        let up = obj.to_ascii_uppercase();
        if up.starts_with("FUNCTION ") || up.starts_with("PROCEDURE ") || up.starts_with("PACKAGE ") {
            continue;
        }
        if up.starts_with("TABLE ") {
            obj = obj[6..].trim().to_string();
        }
        let privs: Vec<String> = split_top(privs_txt, ',')
            .into_iter()
            .filter(|p| !p.contains('('))
            .map(|p| p.to_ascii_uppercase())
            .collect();
        if privs.iter().any(|p| p == "PROXY") {
            continue;
        }
        let parts = split_top(&obj, '.');
        let (dbn, tbl) = match parts.as_slice() {
            [a, b] => (unquote(a), unquote(b)),
            _ => continue,
        };
        let global = dbn == "*" && tbl == "*";
        let level_all: Vec<&str> = if global {
            server_privs(f)
        } else if tbl == "*" {
            db_privs(f)
        } else {
            table_privs(f)
        };
        let mut set = BTreeSet::new();
        for p in privs {
            match p.as_str() {
                "USAGE" => {}
                "ALL" | "ALL PRIVILEGES" => {
                    set.extend(level_all.iter().filter(|x| **x != "GRANT OPTION").map(|x| x.to_string()));
                }
                _ => {
                    set.insert(p);
                }
            }
        }
        if grant_opt {
            set.insert("GRANT OPTION".into());
        }
        if global {
            for p in set {
                if known.contains(p.as_str()) {
                    d.server_privs.insert(p);
                } else {
                    d.other_privs.insert(p);
                }
            }
        } else {
            let key = (dbn, if tbl == "*" { String::new() } else { tbl });
            objs.entry(key).or_default().extend(set);
        }
    }
    d.object_privs = objs
        .into_iter()
        .filter(|(_, p)| !p.is_empty())
        .map(|((db, table), privs)| ObjPriv { db, table, privs })
        .collect();
}

pub fn fetch_details(b: &Backend, acc: &Account, f: Flavor) -> Result<AccountDetails, String> {
    let mut d = AccountDetails {
        name: acc.name.clone(),
        host: acc.host.clone(),
        is_role: acc.is_role,
        plugin: acc.plugin.clone(),
        ..AccountDetails::new_user()
    };
    let where_ = format!("WHERE User = {} AND Host = {}", lit(&acc.name), lit(&acc.host));
    if let Ok((_, rows)) = db::query_rows(
        b,
        None,
        &format!(
            "SELECT max_questions, max_updates, max_connections, max_user_connections, ssl_type, \
             CAST(ssl_cipher AS CHAR), CAST(x509_issuer AS CHAR), CAST(x509_subject AS CHAR) \
             FROM mysql.user {where_}"
        ),
    ) {
        if let Some(r) = rows.first() {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            d.max_queries = g(0);
            d.max_updates = g(1);
            d.max_connections = g(2);
            d.max_user_connections = g(3);
            d.ssl_type = g(4);
            d.ssl_cipher = g(5);
            d.x509_issuer = g(6);
            d.x509_subject = g(7);
        }
    }
    for v in [&mut d.max_queries, &mut d.max_updates, &mut d.max_connections, &mut d.max_user_connections] {
        if v.trim().is_empty() {
            *v = "0".into();
        }
    }
    let (_, rows) = db::query_rows(b, None, &format!("SHOW GRANTS FOR {}", acc.sql()))
        .map_err(|e| tf!("No se pudieron leer los permisos de {}: {}", acc.label(), e))?;
    let lines: Vec<String> = rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect();
    apply_grants(&mut d, &lines, f);
    if acc.is_role {
        let q = match f {
            Flavor::MariaDb => format!("SELECT User, Host FROM mysql.roles_mapping WHERE Role = {}", lit(&acc.name)),
            Flavor::MySql => format!(
                "SELECT TO_USER, TO_HOST FROM mysql.role_edges WHERE FROM_USER = {} AND FROM_HOST = {}",
                lit(&acc.name),
                lit(&acc.host)
            ),
        };
        if let Ok((_, rows)) = db::query_rows(b, None, &q) {
            for r in rows {
                let n = r.first().cloned().flatten().unwrap_or_default();
                let h = r.get(1).cloned().flatten().unwrap_or_default();
                // MariaDB lists the creator with admin option too; it still is a member.
                d.members.insert(label_of(&n, &h));
            }
        }
    }
    Ok(d)
}

fn auth_clause(f: Flavor, plugin: &str, pw: &str) -> Option<String> {
    let plugin = plugin.trim();
    if plugin.is_empty() {
        return (!pw.is_empty()).then(|| format!("IDENTIFIED BY {}", lit(pw)));
    }
    Some(match f {
        Flavor::MariaDb => {
            if pw.is_empty() {
                format!("IDENTIFIED VIA {plugin}")
            } else if plugin == "mysql_native_password" || plugin == "ed25519" {
                format!("IDENTIFIED VIA {plugin} USING PASSWORD({})", lit(pw))
            } else {
                format!("IDENTIFIED VIA {plugin} USING {}", lit(pw))
            }
        }
        Flavor::MySql => {
            if pw.is_empty() {
                format!("IDENTIFIED WITH {plugin}")
            } else {
                format!("IDENTIFIED WITH {plugin} BY {}", lit(pw))
            }
        }
    })
}

fn priv_diff(old: &BTreeSet<String>, new: &BTreeSet<String>, on: &str, acct: &str) -> Vec<String> {
    let mut out = Vec::new();
    let revoke: Vec<&str> = old.difference(new).map(|s| s.as_str()).collect();
    if !revoke.is_empty() {
        out.push(format!("REVOKE {} ON {on} FROM {acct}", revoke.join(", ")));
    }
    let add: Vec<&str> = new.difference(old).map(|s| s.as_str()).collect();
    let add_go = add.contains(&"GRANT OPTION");
    let add_plain: Vec<&str> = add.iter().copied().filter(|p| *p != "GRANT OPTION").collect();
    if !add_plain.is_empty() || add_go {
        let list = if add_plain.is_empty() { "USAGE".to_string() } else { add_plain.join(", ") };
        let wgo = if add_go { " WITH GRANT OPTION" } else { "" };
        out.push(format!("GRANT {list} ON {on} TO {acct}{wgo}"));
    }
    out
}

fn limit(v: &str, what: &str) -> Result<u64, String> {
    let t = v.trim();
    if t.is_empty() {
        return Ok(0);
    }
    t.parse::<u64>().map_err(|_| tf!("«{}» debe ser un número entero.", what))
}

fn require_clause(d: &AccountDetails) -> String {
    match d.ssl_type.to_ascii_uppercase().as_str() {
        "ANY" => "REQUIRE SSL".into(),
        "X509" => "REQUIRE X509".into(),
        "SPECIFIED" => {
            let mut parts = Vec::new();
            if !d.ssl_cipher.trim().is_empty() {
                parts.push(format!("CIPHER {}", lit(d.ssl_cipher.trim())));
            }
            if !d.x509_issuer.trim().is_empty() {
                parts.push(format!("ISSUER {}", lit(d.x509_issuer.trim())));
            }
            if !d.x509_subject.trim().is_empty() {
                parts.push(format!("SUBJECT {}", lit(d.x509_subject.trim())));
            }
            if parts.is_empty() {
                "REQUIRE SSL".into()
            } else {
                format!("REQUIRE {}", parts.join(" AND "))
            }
        }
        _ => "REQUIRE NONE".into(),
    }
}

/// SQL that turns `orig` (None = new account) into `new`.
pub fn build_sql(
    orig: Option<&AccountDetails>,
    new: &AccountDetails,
    password: &str,
    f: Flavor,
    all: &[Account],
) -> Result<Vec<String>, String> {
    if new.name.trim().is_empty() && orig.map_or(true, |o| !o.name.is_empty()) {
        return Err(if new.is_role { tr("Indica el nombre del rol.") } else { tr("Indica el nombre de usuario.") }.into());
    }
    let mut out = Vec::new();
    let acct = new.sql();
    let empty = AccountDetails::default();
    let base = orig.unwrap_or(&empty);
    match orig {
        None if new.is_role => out.push(format!("CREATE ROLE {acct}")),
        None => {
            let mut s = format!("CREATE USER {acct}");
            if let Some(a) = auth_clause(f, &new.plugin, password) {
                s.push(' ');
                s.push_str(&a);
            }
            out.push(s);
        }
        Some(o) => {
            if !new.is_role && (o.name != new.name || o.host != new.host) {
                out.push(format!("RENAME USER {} TO {acct}", o.sql()));
            }
            if !new.is_role && (!password.is_empty() || o.plugin.trim() != new.plugin.trim()) {
                if let Some(a) = auth_clause(f, &new.plugin, password) {
                    out.push(format!("ALTER USER {acct} {a}"));
                }
            }
        }
    }
    if !new.is_role {
        let nums = [
            limit(&new.max_queries, tr("Máximas Consultas por hora"))?,
            limit(&new.max_updates, tr("Máximas actualizaciones por hora"))?,
            limit(&new.max_connections, tr("Máximas conexiones por hora"))?,
            limit(&new.max_user_connections, tr("Máximas conexiones de usuario"))?,
        ];
        let old_nums = [
            limit(&base.max_queries, "").unwrap_or(0),
            limit(&base.max_updates, "").unwrap_or(0),
            limit(&base.max_connections, "").unwrap_or(0),
            limit(&base.max_user_connections, "").unwrap_or(0),
        ];
        if nums != old_nums {
            out.push(format!(
                "ALTER USER {acct} WITH MAX_QUERIES_PER_HOUR {} MAX_UPDATES_PER_HOUR {} \
                 MAX_CONNECTIONS_PER_HOUR {} MAX_USER_CONNECTIONS {}",
                nums[0], nums[1], nums[2], nums[3]
            ));
        }
        let req = require_clause(new);
        if req != require_clause(base) {
            out.push(format!("ALTER USER {acct} {req}"));
        }
    }
    out.extend(priv_diff(&base.server_privs, &new.server_privs, "*.*", &acct));
    let key = |o: &ObjPriv| (o.db.clone(), o.table.clone());
    let mut keys: Vec<(String, String)> = base.object_privs.iter().map(key).collect();
    for o in &new.object_privs {
        if !keys.contains(&key(o)) {
            keys.push(key(o));
        }
    }
    let none = BTreeSet::new();
    for k in keys {
        let find = |v: &[ObjPriv]| v.iter().find(|o| key(o) == k).cloned();
        let o = find(&base.object_privs);
        let n = find(&new.object_privs);
        let on = o.as_ref().or(n.as_ref()).map(|x| x.on_sql()).unwrap_or_default();
        out.extend(priv_diff(
            o.as_ref().map(|x| &x.privs).unwrap_or(&none),
            n.as_ref().map(|x| &x.privs).unwrap_or(&none),
            &on,
            &acct,
        ));
    }
    let sql_of = |label: &str| -> String {
        all.iter()
            .find(|a| a.label() == label)
            .map(|a| a.sql())
            .unwrap_or_else(|| ident(label))
    };
    for r in new.member_of.difference(&base.member_of) {
        out.push(format!("GRANT {} TO {acct}", sql_of(r)));
    }
    for r in base.member_of.difference(&new.member_of) {
        out.push(format!("REVOKE {} FROM {acct}", sql_of(r)));
    }
    if new.is_role {
        for m in new.members.difference(&base.members) {
            out.push(format!("GRANT {acct} TO {}", sql_of(m)));
        }
        for m in base.members.difference(&new.members) {
            out.push(format!("REVOKE {acct} FROM {}", sql_of(m)));
        }
    }
    Ok(out)
}

pub fn drop_sql(acc: &Account) -> String {
    if acc.is_role {
        format!("DROP ROLE {}", acc.sql())
    } else {
        format!("DROP USER {}", acc.sql())
    }
}
