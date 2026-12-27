//! Backups of a MySQL / MariaDB database: create, list, extract as SQL, restore.
//!
//! A backup is a plain TAR with a gzip file per piece, so a damaged or
//! foreign one can be opened with the usual tools:
//!
//! ```text
//! <uuid>.data.00000.sql.gz   rows of a table: (1, 'x')<0x1E><LF>(2, NULL)...
//! <uuid>.meta.json.gz        one object: name, type, DDL, columns, triggers
//! meta.json                  index: engine, database, times, comment, objects
//! ```
//!
//! Rows are SQL values without their INSERT, so how to insert them is chosen
//! when they are read back. Each file carries the SHA-1 of its `.gz`. The
//! names and fields are those of Navicat's `.nb3`, which can be read too;
//! `Generator`, `SqlMode`, `Collation`, `TimeZone` and `NextValue` are ours.

use crate::db::{self, backtick_ident, col_str, Backend, DumpSource};
use crate::export::Progress;
use crate::i18n::tr;
use crate::tf;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use mysql::prelude::Queryable;
use mysql::{Pool, PooledConn, Row, Value};
use serde::{Deserialize, Deserializer, Serialize};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const EXT: &str = "ncbk";
/// Navicat's own backups: read, never written.
pub const NAVICAT_EXT: &str = "nb3";
const META_VERSION: &str = "30101";
/// Uncompressed size after which the rows of a table go on in another file.
const CHUNK: usize = 16 << 20;
const ROW_END: &[u8] = b"\x1e\n";
const ROWS_PER_INSERT: usize = 500;
/// Mode of the sessions that load rows: an id of 0 stays 0.
const LOAD_MODE: &str = "'NO_AUTO_VALUE_ON_ZERO'";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Table,
    View,
    /// Functions and procedures.
    Function,
    Sequence,
    Event,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Table, Kind::View, Kind::Function, Kind::Sequence, Kind::Event];

    fn key(self) -> &'static str {
        match self {
            Kind::Table => "Table",
            Kind::View => "View",
            Kind::Function => "Function",
            Kind::Sequence => "Sequence",
            Kind::Event => "Event",
        }
    }
    fn parse(s: &str) -> Option<Kind> {
        if s.eq_ignore_ascii_case("Procedure") {
            return Some(Kind::Function);
        }
        Kind::ALL.into_iter().find(|k| k.key().eq_ignore_ascii_case(s))
    }
    pub fn plural(self) -> &'static str {
        match self {
            Kind::Table => tr("Tablas"),
            Kind::View => tr("Vistas"),
            Kind::Function => tr("Funciones"),
            Kind::Sequence => tr("Secuencias"),
            Kind::Event => tr("Eventos"),
        }
    }
}

// ---------------------------------------------------------------------------
// JSON of the archive
// ---------------------------------------------------------------------------

/// Text, whatever the type in the file is (Navicat writes numbers as text).
fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s,
        v => v.to_string(),
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct FileRef {
    pub filename: String,
    pub checksum: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct MetaObject {
    #[serde(rename = "UUID")]
    pub uuid: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub name: String,
    #[serde(deserialize_with = "text", skip_serializing_if = "String::is_empty")]
    pub rows: String,
    pub metadata: FileRef,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Meta {
    #[serde(deserialize_with = "text")]
    pub meta_version: String,
    #[serde(deserialize_with = "text")]
    pub generator: String,
    #[serde(deserialize_with = "text")]
    pub database_type: String,
    #[serde(deserialize_with = "text")]
    pub service_provider: String,
    #[serde(deserialize_with = "text")]
    pub catalog: String,
    #[serde(deserialize_with = "text")]
    pub schema: String,
    #[serde(deserialize_with = "text")]
    pub start_time: String,
    #[serde(deserialize_with = "text")]
    pub end_time: String,
    #[serde(deserialize_with = "text")]
    pub encryption: String,
    #[serde(deserialize_with = "text")]
    pub comment: String,
    pub objects: Vec<MetaObject>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct ObjectMeta {
    #[serde(deserialize_with = "text")]
    meta_version: String,
    name: String,
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "DDL", deserialize_with = "text")]
    ddl: String,
    #[serde(rename = "SubDDL")]
    sub_ddl: Vec<serde_json::Value>,
    #[serde(deserialize_with = "text")]
    auto_increment: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fields: Vec<String>,
    #[serde(rename = "TriggerDDL")]
    trigger_ddl: Vec<TriggerMeta>,
    #[serde(rename = "IndexDDL")]
    index_ddl: Vec<serde_json::Value>,
    data: Vec<FileRef>,
    #[serde(flatten)]
    context: Context,
    /// Next value of a sequence.
    #[serde(deserialize_with = "text", skip_serializing_if = "String::is_empty")]
    next_value: String,
}

/// Session in which an object was created: the server keeps it with the
/// object and uses it each time it runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Context {
    #[serde(skip_serializing_if = "Option::is_none")]
    sql_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    collation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_zone: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum TriggerMeta {
    Full {
        #[serde(rename = "Name")]
        name: String,
        #[serde(rename = "DDL")]
        ddl: String,
        #[serde(flatten)]
        context: Context,
    },
    Plain(String),
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// Where backups are kept when the settings do not say otherwise.
pub fn default_root() -> PathBuf {
    dirs::data_dir().map(|d| d.join("navicraft")).unwrap_or_else(crate::settings::app_dir).join("backups")
}

/// Folder of the backups of a database. `root`: the one of the settings.
pub fn folder(root: &str, conn_id: &str, db: &str) -> PathBuf {
    let root = if root.trim().is_empty() { default_root() } else { PathBuf::from(root.trim()) };
    root.join(crate::models::safe_segment(conn_id)).join(crate::models::safe_segment(db))
}

#[derive(Debug, Clone)]
pub struct BackupInfo {
    /// File name; without extension when it is ours.
    pub name: String,
    pub path: PathBuf,
    pub modified: String,
    pub size: u64,
    pub comment: String,
}

pub fn list(dir: &Path) -> Vec<BackupInfo> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        let Some(ext) = path.extension().and_then(|x| x.to_str()).filter(|x| [EXT, NAVICAT_EXT].contains(x)) else {
            continue;
        };
        let Ok(m) = e.metadata() else { continue };
        let name = if ext == EXT { path.file_stem() } else { path.file_name() };
        let modified = m.modified().map(chrono::DateTime::<chrono::Local>::from);
        out.push(BackupInfo {
            name: name.unwrap_or_default().to_string_lossy().into_owned(),
            modified: modified.map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default(),
            size: m.len(),
            comment: match Archive::open(&path) {
                Ok(a) => crate::export::one_line(&a.meta.comment),
                Err(_) => tr("(archivo dañado o incompleto)").into(),
            },
            path,
        });
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(b.name.cmp(&a.name)));
    out
}

/// New name of a backup, in its folder. Never replaces another one.
pub fn rename(path: &Path, to: &str) -> Result<String, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or(EXT);
    let to = crate::models::safe_segment(to.trim().trim_end_matches(&format!(".{ext}")));
    let dest = path.with_file_name(format!("{to}.{ext}"));
    if dest.exists() {
        return Err(tf!("Ya existe una copia de seguridad «{}».", to));
    }
    std::fs::rename(path, &dest).map_err(|e| tf!("No se pudo renombrar la copia de seguridad: {}", e))?;
    Ok(if ext == EXT { to } else { format!("{to}.{ext}") })
}

/// File name of a new backup. `pattern` knows %Y %m %d %H %M %S.
pub fn file_name(pattern: &str) -> String {
    let now = chrono::Local::now();
    let mut name = pattern.trim().to_string();
    for code in ["%Y", "%m", "%d", "%H", "%M", "%S"] {
        name = name.replace(code, &now.format(code).to_string());
    }
    crate::models::safe_segment(&name)
}

/// `dir/name.ncbk`, with a number added when it is taken.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.join(format!("{name}.{EXT}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{name}_{n}.{EXT}"));
        n += 1;
    }
    path
}

pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..=1023 => tf!("{} bytes", bytes),
        1024..=1_048_575 => format!("{:.0} KB", bytes as f64 / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.2} GB", bytes as f64 / 1_073_741_824.0),
    }
}

/// Seconds since 1970 as local date and time.
pub fn time_text(secs: &str) -> String {
    let t = secs.parse::<i64>().ok().and_then(|s| chrono::DateTime::from_timestamp(s, 0));
    t.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// Unique name for the files of one object.
fn new_uuid(name: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let now = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let seed = format!("{name}\0{now}\0{}\0{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let h = hex(&Sha1::digest(seed.as_bytes())).to_lowercase();
    format!("{}-{}-8{}-a{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

fn gzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut e = GzEncoder::new(Vec::new(), flate2::Compression::new(4));
    e.write_all(data).and_then(|_| e.finish()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// TAR
// ---------------------------------------------------------------------------

const BLOCK: usize = 512;

fn tar_header(name: &str, size: usize, mtime: i64) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    let mut put = |at: usize, s: &str| h[at..at + s.len()].copy_from_slice(s.as_bytes());
    put(0, name);
    put(100, "0000600\0");
    put(108, "0000000\0");
    put(116, "0000000\0");
    put(124, &format!("{size:011o}\0"));
    put(136, &format!("{:011o}\0", mtime.max(0)));
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\x0000");
    let sum: u32 = h.iter().map(|b| *b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

/// Writes to `<dest>.part`, renamed once complete: an interrupted backup
/// never looks like a good one.
struct ArchiveWriter {
    file: BufWriter<File>,
    part: PathBuf,
    dest: PathBuf,
    mtime: i64,
    done: bool,
}

impl ArchiveWriter {
    fn create(dest: &Path) -> Result<Self, String> {
        let err = |e: std::io::Error| tf!("No se pudo crear {}: {}", dest.display(), e);
        let mut dirs = std::fs::DirBuilder::new();
        let mut open = std::fs::OpenOptions::new();
        // The data of the database: only for its owner.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            dirs.mode(0o700);
            open.mode(0o600);
        }
        dirs.recursive(true).create(dest.parent().unwrap_or(Path::new("."))).map_err(err)?;
        let mut part = dest.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        let file = open.write(true).create(true).truncate(true).open(&part).map_err(err)?;
        Ok(Self {
            file: BufWriter::new(file),
            part,
            dest: dest.to_path_buf(),
            mtime: chrono::Utc::now().timestamp(),
            done: false,
        })
    }

    fn add(&mut self, name: &str, data: &[u8]) -> Result<FileRef, String> {
        let pad = data.len().next_multiple_of(BLOCK) - data.len();
        self.file
            .write_all(&tar_header(name, data.len(), self.mtime))
            .and_then(|_| self.file.write_all(data))
            .and_then(|_| self.file.write_all(&[0u8; BLOCK][..pad]))
            .map_err(|e| tf!("Error escribiendo la copia de seguridad: {}", e))?;
        Ok(FileRef { filename: name.into(), checksum: hex(&Sha1::digest(data)) })
    }

    fn finish(mut self) -> Result<(), String> {
        self.file
            .write_all(&[0u8; BLOCK * 2])
            .and_then(|_| self.file.flush())
            .and_then(|_| self.file.get_ref().sync_all())
            .and_then(|_| std::fs::rename(&self.part, &self.dest))
            .map_err(|e| tf!("Error escribiendo la copia de seguridad: {}", e))?;
        self.done = true;
        Ok(())
    }
}

impl Drop for ArchiveWriter {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

/// A backup opened for reading.
pub struct Archive {
    pub path: PathBuf,
    pub meta: Meta,
    /// Position and size of each file.
    entries: HashMap<String, (u64, u64)>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let bad = || tf!("{} no es una copia de seguridad válida, o está incompleta.", path.display());
        let io = |e: std::io::Error| tf!("No se pudo leer {}: {}", path.display(), e);
        let mut f = File::open(path).map_err(io)?;
        let len = f.metadata().map_err(io)?.len();
        let mut entries = HashMap::new();
        let mut at = 0u64;
        let mut h = [0u8; BLOCK];
        while at + BLOCK as u64 <= len {
            f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut h)).map_err(io)?;
            if h.iter().all(|b| *b == 0) {
                break;
            }
            let octal = |r: std::ops::Range<usize>| {
                let s: String = h[r].iter().map(|b| *b as char).filter(|c| c.is_digit(8)).collect();
                u64::from_str_radix(&s, 8).ok()
            };
            let sum: u64 = h.iter().enumerate().map(|(i, b)| if (148..156).contains(&i) { 32 } else { *b as u64 }).sum();
            if octal(148..156) != Some(sum) {
                return Err(bad());
            }
            // Sizes of 8 GB or more are binary.
            let size = if h[124] & 0x80 != 0 {
                h[128..136].iter().fold(0u64, |n, b| n << 8 | *b as u64)
            } else {
                octal(124..136).ok_or_else(bad)?
            };
            let start = at + BLOCK as u64;
            let end = start.checked_add(size).filter(|e| *e <= len).ok_or_else(bad)?;
            if matches!(h[156], b'0' | 0) {
                let name = &h[..h[..100].iter().position(|b| *b == 0).unwrap_or(100)];
                entries.insert(String::from_utf8_lossy(name).into_owned(), (start, size));
            }
            at = end.next_multiple_of(BLOCK as u64);
        }
        let mut a = Self { path: path.to_path_buf(), meta: Meta::default(), entries };
        let mut json = Vec::new();
        a.raw("meta.json").map_err(|_| bad())?.read_to_end(&mut json).map_err(io)?;
        a.meta = serde_json::from_slice(&json).map_err(|_| bad())?;
        Ok(a)
    }

    /// Why this backup cannot be restored or extracted, if so.
    pub fn check_supported(&self) -> Result<(), String> {
        let m = &self.meta;
        if !(m.encryption.is_empty() || m.encryption.eq_ignore_ascii_case("None")) {
            return Err(tr("La copia de seguridad está cifrada: navicraft no puede leerla.").into());
        }
        if m.meta_version.parse::<u32>().map(|v| v / 10_000) != Ok(3) {
            return Err(tf!("Versión de copia de seguridad desconocida: {}", m.meta_version));
        }
        if !["MYSQL", "MARIADB"].contains(&m.database_type.to_uppercase().as_str()) {
            return Err(tf!("La copia de seguridad es de {}: solo se admiten las de MySQL y MariaDB.", m.database_type));
        }
        Ok(())
    }

    /// (kind, name, rows) of what it holds.
    pub fn objects(&self) -> Vec<(Kind, String, u64)> {
        let one = |o: &MetaObject| Some((Kind::parse(&o.kind)?, o.name.clone(), o.rows.parse().unwrap_or(0)));
        self.meta.objects.iter().filter_map(one).collect()
    }

    fn raw(&self, name: &str) -> Result<std::io::Take<File>, String> {
        let (at, size) = *self
            .entries
            .get(name)
            .ok_or_else(|| tf!("A la copia de seguridad le falta el archivo {}.", name))?;
        let mut f = File::open(&self.path).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
        Ok(f.take(size))
    }

    /// Reads a file whole to compare its checksum.
    fn verify(&self, r: &FileRef, p: &Progress) -> Result<(), String> {
        let mut f = self.raw(&r.filename)?;
        let mut h = Sha1::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            p.check()?;
            match f.read(&mut buf).map_err(|e| e.to_string())? {
                0 => break,
                n => h.update(&buf[..n]),
            }
        }
        if !hex(&h.finalize()).eq_ignore_ascii_case(&r.checksum) {
            return Err(tf!("La copia de seguridad está dañada: no coincide la suma de {}.", r.filename));
        }
        Ok(())
    }

    fn object(&self, o: &MetaObject, p: &Progress) -> Result<ObjectMeta, String> {
        self.verify(&o.metadata, p)?;
        let mut json = Vec::new();
        self.reader(&o.metadata)?.read_to_end(&mut json).map_err(|e| e.to_string())?;
        serde_json::from_slice(&json).map_err(|e| tf!("No se pudo leer la definición de «{}»: {}", o.name, e))
    }

    fn reader(&self, r: &FileRef) -> Result<Box<dyn BufRead>, String> {
        let f = BufReader::new(self.raw(&r.filename)?);
        Ok(if r.filename.ends_with(".gz") { Box::new(BufReader::new(MultiGzDecoder::new(f))) } else { Box::new(f) })
    }
}

/// Next row of a data file, without its end mark.
fn next_row(r: &mut dyn BufRead, row: &mut Vec<u8>) -> Result<bool, String> {
    row.clear();
    loop {
        let n = r.read_until(b'\n', row).map_err(|e| tf!("Error leyendo la copia de seguridad: {}", e))?;
        if row.ends_with(ROW_END) {
            row.truncate(row.len() - ROW_END.len());
            return Ok(true);
        }
        if n == 0 {
            return Ok(!row.is_empty());
        }
    }
}

// ---------------------------------------------------------------------------
// Create
// ---------------------------------------------------------------------------

/// Objects a backup can hold, by kind.
pub fn list_objects(b: &Backend, db: &str) -> Result<Vec<(Kind, String)>, String> {
    let q = db::quote_sql_string(db);
    let mut out = Vec::new();
    for (kind, sql) in [
        (None, format!("SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES WHERE TABLE_SCHEMA = {q} ORDER BY TABLE_NAME")),
        (
            Some(Kind::Function),
            format!(
                "SELECT ROUTINE_NAME, ROUTINE_TYPE FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = {q} \
                 AND ROUTINE_TYPE IN ('FUNCTION', 'PROCEDURE') ORDER BY ROUTINE_NAME, ROUTINE_TYPE"
            ),
        ),
        (Some(Kind::Event), format!("SELECT EVENT_NAME, '' FROM information_schema.EVENTS WHERE EVENT_SCHEMA = {q} ORDER BY EVENT_NAME")),
    ] {
        for r in db::query_rows(b, None, &sql)?.1 {
            let mut r = r.into_iter().flatten();
            let (name, sub) = (r.next().unwrap_or_default(), r.next().unwrap_or_default());
            let kind = kind.unwrap_or(match sub.as_str() {
                "VIEW" | "SYSTEM VIEW" => Kind::View,
                "SEQUENCE" => Kind::Sequence,
                _ => Kind::Table,
            });
            // A function and a procedure may share the name: one entry, both kept.
            if out.last() != Some(&(kind, name.clone())) {
                out.push((kind, name));
            }
        }
    }
    out.sort_by_key(|(k, _)| Kind::ALL.iter().position(|x| x == k));
    Ok(out)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupOptions {
    /// LOCK TABLES ... READ while they are read (any storage engine).
    pub lock: bool,
    /// One consistent snapshot, without locking (InnoDB).
    pub single: bool,
    pub custom_name: bool,
    pub name: String,
}

impl BackupOptions {
    pub fn new() -> Self {
        Self { single: true, name: tr("Copia de seguridad_%Y%m%d%H%M%S").into(), ..Default::default() }
    }
}

pub struct BackupJob {
    pub db: String,
    pub objects: Vec<(Kind, String)>,
    pub comment: String,
    pub path: PathBuf,
    pub opts: BackupOptions,
}

/// Removes the database written before the name of a trigger or an event and
/// its table: the object goes with its backup to whatever database.
fn unqualified_header(ddl: &str, db: &str) -> String {
    let upper = ddl.to_ascii_uppercase();
    let end = ["FOR EACH ROW", "ON SCHEDULE"].iter().filter_map(|m| upper.find(m)).min().unwrap_or(0);
    format!("{}{}", ddl[..end].replace(&format!("{}.", backtick_ident(db)), ""), &ddl[end..])
}

fn show_create(conn: &mut PooledConn, kind: &str, name: &str) -> Result<Row, String> {
    let e = |e: String| tf!("Error leyendo la definición de `{}`: {}", name, e);
    conn.query_first(format!("SHOW CREATE {kind} {}", backtick_ident(name)))
        .map_err(|x| e(x.to_string()))?
        .ok_or_else(|| tf!("No se encontró `{}`", name))
}

/// Columns of SHOW CREATE by name: their position changes with the kind.
fn named(row: &Row, name: &str) -> Option<String> {
    let i = row.columns_ref().iter().position(|c| c.name_str().eq_ignore_ascii_case(name))?;
    Some(col_str(row, i))
}

fn definition(row: &Row, name: &str, column: &str) -> Result<(String, Context), String> {
    let ddl = named(row, column).unwrap_or_default();
    if ddl.trim().is_empty() {
        return Err(tf!("El servidor no devolvió la definición de `{}` (¿faltan privilegios?)", name));
    }
    let context = Context {
        sql_mode: named(row, "sql_mode"),
        collation: named(row, "collation_connection").filter(|c| !c.is_empty()),
        time_zone: named(row, "time_zone").filter(|c| !c.is_empty()),
    };
    Ok((ddl, context))
}

/// Copies the objects of a database to a new archive. A definition that
/// cannot be read is reported and left out; a table that cannot, stops it.
pub fn create(b: &Backend, job: &BackupJob, p: &Progress) -> Result<String, String> {
    let Backend::My(pool) = b else {
        return Err(tr("Las copias de seguridad solo están disponibles para MySQL y MariaDB.").into());
    };
    p.log(tf!("[BAK] Inicio de la copia de seguridad ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    let mut out = ArchiveWriter::create(&job.path)?;
    let mut conn = pool.get_conn().map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    let res = create_in(pool, &mut conn, job, &mut out, p);
    // Never hand back to the pool a connection that holds locks.
    if job.opts.lock {
        let _ = conn.query_drop("UNLOCK TABLES");
    }
    res?;
    out.finish()?;
    let errors = Progress::get(&p.errors);
    let (done, rows) = (Progress::get(&p.objects_done), Progress::get(&p.written));
    p.log(tf!("[BAK] Finalizado ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    Ok(if errors > 0 {
        tf!("Copia de seguridad con {} objeto(s) y {} registro(s). ATENCIÓN: {} objeto(s) no se pudieron copiar.", done, rows, errors)
    } else {
        tf!("Copia de seguridad de {} objeto(s) y {} registro(s) guardada en {}", done, rows, job.path.display())
    })
}

fn create_in(pool: &Pool, conn: &mut PooledConn, job: &BackupJob, out: &mut ArchiveWriter, p: &Progress) -> Result<(), String> {
    let start = chrono::Utc::now().timestamp();
    let sql = |e: mysql::Error| e.to_string();
    let quoted_db = db::quote_sql_string(&job.db);
    conn.query_drop(format!("USE {}", backtick_ident(&job.db))).map_err(|e| tf!("No se pudo usar `{}`: {}", job.db, e))?;
    db::set_names_utf8(conn)?;
    conn.query_drop("SET SESSION sql_mode = '', time_zone = '+00:00', sql_quote_show_create = 1").map_err(sql)?;
    p.objects.store(job.objects.len() as u64, Ordering::Relaxed);
    let of = |k: Kind| job.objects.iter().filter(move |(x, _)| *x == k).map(|(_, n)| n.as_str());
    let base = |kind: Kind, name: &str, ddl: String, context: Context| ObjectMeta {
        meta_version: META_VERSION.into(),
        name: name.into(),
        kind: kind.key().into(),
        ddl,
        context,
        ..Default::default()
    };

    // Definitions first: once tables are locked nothing else can be read.
    p.log(tr("[BAK] Leyendo las definiciones").into());
    let mut others: Vec<(Kind, ObjectMeta)> = Vec::new();
    let mut routines: Vec<(String, String)> = Vec::new();
    if of(Kind::Function).next().is_some() {
        routines = conn
            .query(format!(
                "SELECT ROUTINE_TYPE, ROUTINE_NAME FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = {quoted_db} \
                 AND ROUTINE_TYPE IN ('FUNCTION', 'PROCEDURE') ORDER BY ROUTINE_NAME, ROUTINE_TYPE"
            ))
            .map_err(sql)?;
    }
    for (kind, name) in job.objects.iter().filter(|(k, _)| matches!(k, Kind::View | Kind::Function | Kind::Event)) {
        p.check()?;
        let shows: Vec<(String, String)> = match kind {
            Kind::View => vec![("VIEW".into(), "Create View".into())],
            Kind::Event => vec![("EVENT".into(), "Create Event".into())],
            _ => routines
                .iter()
                .filter(|(_, n)| n == name)
                .map(|(t, _)| (t.clone(), if t == "FUNCTION" { "Create Function".into() } else { "Create Procedure".into() }))
                .collect(),
        };
        if shows.is_empty() {
            p.error(&tf!("No se encontró `{}`", name));
        }
        for (what, column) in shows {
            match show_create(conn, &what, name).and_then(|r| definition(&r, name, &column)) {
                Ok((ddl, context)) => {
                    let ddl = if *kind == Kind::Event { unqualified_header(&ddl, &job.db) } else { ddl };
                    others.push((*kind, base(*kind, name, ddl, context)));
                }
                Err(e) => p.error(&e),
            }
        }
    }
    let tables: Vec<&str> = of(Kind::Table).collect();
    let wanted: HashSet<&str> = tables.iter().copied().collect();
    let mut triggers: HashMap<String, Vec<TriggerMeta>> = HashMap::new();
    let found: Vec<(String, String)> = conn
        .query(format!(
            "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = {quoted_db} \
             ORDER BY EVENT_OBJECT_TABLE, ACTION_TIMING, EVENT_MANIPULATION, ACTION_ORDER"
        ))
        .map_err(sql)?;
    for (name, table) in found.into_iter().filter(|(_, t)| wanted.contains(t.as_str())) {
        match show_create(conn, "TRIGGER", &name).and_then(|r| definition(&r, &name, "SQL Original Statement")) {
            Ok((ddl, context)) => {
                let ddl = unqualified_header(&ddl, &job.db);
                triggers.entry(table).or_default().push(TriggerMeta::Full { name, ddl, context });
            }
            Err(e) => p.error(&e),
        }
    }

    if job.opts.lock && !tables.is_empty() {
        p.log(tr("[BAK] Bloqueando las tablas").into());
        let list: Vec<String> = tables.iter().map(|t| format!("{} READ", backtick_ident(t))).collect();
        conn.query_drop(format!("LOCK TABLES {}", list.join(", "))).map_err(|e| tf!("No se pudieron bloquear las tablas: {}", e))?;
    } else if job.opts.single {
        conn.query_drop("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .and_then(|_| conn.query_drop("START TRANSACTION WITH CONSISTENT SNAPSHOT"))
            .map_err(|e| tf!("No se pudo iniciar la transacción: {}", e))?;
    }
    for t in &tables {
        p.check()?;
        let n: Option<u64> = conn
            .query_first(format!("SELECT COUNT(*) FROM {}", backtick_ident(t)))
            .map_err(|e| tf!("Error leyendo `{}`: {}", t, e))?;
        p.total.fetch_add(n.unwrap_or(0), Ordering::Relaxed);
    }

    let mut index = Vec::new();
    for table in &tables {
        p.check()?;
        p.log(tf!("[BAK] Copiando la tabla `{}`", table));
        let ddl = col_str(&show_create(conn, "TABLE", table)?, 1)
            .replace(&format!("nextval({}.", backtick_ident(&job.db)), "nextval(");
        let mut m = base(Kind::Table, table, ddl, Context::default());
        m.trigger_ddl = triggers.remove(*table).unwrap_or_default();
        let uuid = new_uuid(table);
        let rows = copy_rows(pool, conn, table, &uuid, &mut m, out, p)?;
        add_object(out, &mut index, Kind::Table, uuid, m, Some(rows))?;
        p.objects_done.fetch_add(1, Ordering::Relaxed);
    }
    if job.opts.lock {
        conn.query_drop("UNLOCK TABLES").map_err(sql)?;
    } else if job.opts.single {
        conn.query_drop("COMMIT").map_err(sql)?;
    }

    let mut last: Option<(Kind, String)> = None;
    let mut done = |kind: Kind, name: &str| {
        // A function and a procedure of the same name are one selected object.
        if last.as_ref() != Some(&(kind, name.to_string())) {
            last = Some((kind, name.to_string()));
            p.objects_done.fetch_add(1, Ordering::Relaxed);
        }
    };
    for (kind, m) in others {
        p.log(match kind {
            Kind::View => tf!("[BAK] Copiando la vista `{}`", m.name),
            Kind::Event => tf!("[BAK] Copiando el evento `{}`", m.name),
            _ => tf!("[BAK] Copiando la función `{}`", m.name),
        });
        let name = m.name.clone();
        add_object(out, &mut index, kind, new_uuid(&name), m, None)?;
        done(kind, &name);
    }
    // After the rows: a value read before could already be used by them.
    for name in of(Kind::Sequence) {
        p.check()?;
        p.log(tf!("[BAK] Copiando la secuencia `{}`", name));
        let ddl = col_str(&show_create(conn, "SEQUENCE", name)?, 1);
        let mut m = base(Kind::Sequence, name, ddl, Context::default());
        m.next_value = conn
            .query_first::<String, _>(format!("SELECT next_not_cached_value FROM {}", backtick_ident(name)))
            .map_err(|e| tf!("Error leyendo `{}`: {}", name, e))?
            .unwrap_or_default();
        add_object(out, &mut index, Kind::Sequence, new_uuid(name), m, None)?;
        done(Kind::Sequence, name);
    }

    let version: String = conn.query_first("SELECT VERSION()").map_err(sql)?.unwrap_or_default();
    let meta = Meta {
        meta_version: META_VERSION.into(),
        generator: format!("NaviCraft {}", env!("CARGO_PKG_VERSION")),
        database_type: if version.to_lowercase().contains("mariadb") { "MARIADB".into() } else { "MYSQL".into() },
        schema: job.db.clone(),
        start_time: start.to_string(),
        end_time: chrono::Utc::now().timestamp().to_string(),
        encryption: "None".into(),
        comment: job.comment.clone(),
        objects: index,
        ..Default::default()
    };
    out.add("meta.json", &serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?)?;
    Ok(())
}

fn add_object(
    out: &mut ArchiveWriter,
    index: &mut Vec<MetaObject>,
    kind: Kind,
    uuid: String,
    m: ObjectMeta,
    rows: Option<u64>,
) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(&m).map_err(|e| e.to_string())?;
    let metadata = out.add(&format!("{uuid}.meta.json.gz"), &gzip(&json)?)?;
    let rows = rows.map(|r| r.to_string()).unwrap_or_default();
    index.push(MetaObject { uuid, kind: kind.key().into(), name: m.name, rows, metadata });
    Ok(())
}

fn copy_rows(
    pool: &Pool,
    conn: &mut PooledConn,
    table: &str,
    uuid: &str,
    m: &mut ObjectMeta,
    out: &mut ArchiveWriter,
    p: &Progress,
) -> Result<u64, String> {
    let quoted = backtick_ident(table);
    let columns: Vec<Row> = conn.query(format!("SHOW COLUMNS FROM {quoted}")).map_err(|e| tf!("Error leyendo columnas: {}", e))?;
    let mut exprs = Vec::new();
    for c in &columns {
        // Generated columns cannot be inserted.
        let extra = col_str(c, 5).to_ascii_uppercase();
        if extra.contains(" GENERATED") || extra.starts_with("VIRTUAL") || extra.starts_with("PERSISTENT") {
            continue;
        }
        let name = col_str(c, 0);
        let q = backtick_ident(&name);
        // The server shows a FLOAT with 6 digits; as DOUBLE it comes exact.
        let float = col_str(c, 1).to_ascii_lowercase().starts_with("float");
        exprs.push(if float { format!("{q} + 0e0 AS {q}") } else { q });
        m.fields.push(name);
    }
    if exprs.is_empty() {
        return Ok(0);
    }
    let id = conn.connection_id();
    let mut buf: Vec<u8> = Vec::new();
    let mut rows = 0;
    let read = |e: mysql::Error| tf!("Error leyendo `{}`: {}", table, e);
    let mut flush = |buf: &mut Vec<u8>, m: &mut ObjectMeta| -> Result<(), String> {
        if !buf.is_empty() {
            m.data.push(out.add(&format!("{uuid}.data.{:05}.sql.gz", m.data.len()), &gzip(buf)?)?);
            buf.clear();
        }
        Ok(())
    };
    for row in conn.query_iter(format!("SELECT {} FROM {quoted}", exprs.join(", "))).map_err(read)? {
        let row = row.map_err(read)?;
        if !buf.is_empty() {
            buf.extend_from_slice(ROW_END);
        }
        buf.push(b'(');
        for (i, c) in row.columns_ref().iter().enumerate() {
            if i > 0 {
                buf.extend_from_slice(b", ");
            }
            buf.extend_from_slice(db::dump_literal(row.as_ref(i).unwrap_or(&Value::NULL), c.column_type()).as_bytes());
        }
        buf.push(b')');
        rows += 1;
        let next = if buf.len() >= CHUNK { flush(&mut buf, m) } else { Ok(()) };
        if let Err(e) = next.and_then(|_| p.row()) {
            db::kill_query(pool, id);
            return Err(e);
        }
    }
    flush(&mut buf, m)?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Read back: extract as a script, or restore
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplayOptions {
    pub continue_on_error: bool,
    pub create_tables: bool,
    pub triggers: bool,
    pub overwrite_tables: bool,
    pub records: bool,
    pub lock: bool,
    pub transaction: bool,
    pub empty: bool,
    pub extended: bool,
    pub overwrite_views: bool,
    pub overwrite_functions: bool,
    pub overwrite_sequences: bool,
    pub overwrite_events: bool,
    /// The objects belong to whoever creates them.
    pub strip_definer: bool,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            continue_on_error: true,
            create_tables: true,
            triggers: true,
            overwrite_tables: true,
            records: true,
            lock: true,
            transaction: true,
            empty: true,
            extended: true,
            overwrite_views: true,
            overwrite_functions: true,
            overwrite_sequences: true,
            overwrite_events: true,
            strip_definer: false,
        }
    }
}

/// Where the statements of a backup go.
trait Sink {
    fn title(&mut self, text: &str) -> Result<(), String>;
    /// `body`: the statement may hold `;` inside.
    fn run(&mut self, sql: &str, body: bool) -> Result<(), String>;
    /// Whether it makes sense to go on after an error.
    fn usable(&mut self) -> bool;
    /// The database already has this object (`what`: VIEW, FUNCTION...).
    fn exists(&mut self, _what: &str, _name: &str) -> bool {
        false
    }
    fn table_has_triggers(&mut self, _table: &str) -> bool {
        false
    }
}

struct Script(BufWriter<File>);

impl Sink for Script {
    fn title(&mut self, text: &str) -> Result<(), String> {
        let line = "-- ----------------------------";
        writeln!(self.0, "\n{line}\n-- {}\n{line}", crate::export::one_line(text)).map_err(write_error)
    }
    fn run(&mut self, sql: &str, body: bool) -> Result<(), String> {
        if body {
            let d = ["$$", "//", ";;", "$$$$", "@@@@"].into_iter().find(|d| !sql.contains(d)).unwrap_or("$$");
            writeln!(self.0, "DELIMITER {d}\n{sql}{d}\nDELIMITER ;").map_err(write_error)
        } else {
            writeln!(self.0, "{sql};").map_err(write_error)
        }
    }
    fn usable(&mut self) -> bool {
        false
    }
}

fn write_error(e: std::io::Error) -> String {
    tf!("Error escribiendo el archivo: {}", e)
}

struct Server {
    conn: PooledConn,
    db: String,
}

impl Sink for Server {
    fn title(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn run(&mut self, sql: &str, _: bool) -> Result<(), String> {
        self.conn.query_drop(sql).map_err(|e| format!("{e} · SQL: {}", crate::export::one_line(&sql.chars().take(200).collect::<String>())))
    }
    fn usable(&mut self) -> bool {
        self.conn.query_drop("DO 0").is_ok()
    }
    fn exists(&mut self, what: &str, name: &str) -> bool {
        let sql = match what {
            "FUNCTION" | "PROCEDURE" => {
                format!("SELECT 1 FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = ? AND ROUTINE_NAME = ? AND ROUTINE_TYPE = '{what}'")
            }
            "EVENT" => "SELECT 1 FROM information_schema.EVENTS WHERE EVENT_SCHEMA = ? AND EVENT_NAME = ?".into(),
            "TRIGGER" => "SELECT 1 FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = ? AND TRIGGER_NAME = ?".into(),
            _ => "SELECT 1 FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?".to_string(),
        };
        matches!(self.conn.exec_first::<u8, _, _>(sql, (&self.db, name)), Ok(Some(_)))
    }
    fn table_has_triggers(&mut self, table: &str) -> bool {
        let sql = "SELECT 1 FROM information_schema.TRIGGERS WHERE EVENT_OBJECT_SCHEMA = ? AND EVENT_OBJECT_TABLE = ? LIMIT 1";
        matches!(self.conn.exec_first::<u8, _, _>(sql, (&self.db, table)), Ok(Some(_)))
    }
}

/// FUNCTION or PROCEDURE, from its CREATE.
fn routine_kind(ddl: &str) -> &'static str {
    let plain = db::strip_definer_clause(ddl).to_ascii_uppercase();
    let word = plain.split_whitespace().find(|w| ["FUNCTION", "PROCEDURE"].contains(w));
    if word == Some("PROCEDURE") { "PROCEDURE" } else { "FUNCTION" }
}

struct Replay<'a> {
    archive: &'a Archive,
    opts: &'a ReplayOptions,
    sink: &'a mut dyn Sink,
    p: &'a Progress,
    tag: &'static str,
    /// Database the objects go to, when it is known.
    target: Option<&'a str>,
}

impl Replay<'_> {
    fn log(&self, m: String) {
        self.p.log(format!("[{}] {m}", self.tag));
    }

    /// Reports an error and goes on, or stops, as the options say.
    fn fail(&mut self, e: String) -> Result<(), String> {
        self.p.check()?;
        if self.opts.continue_on_error && self.sink.usable() {
            self.p.error(&e);
            return Ok(());
        }
        Err(e)
    }

    fn all(&mut self, selected: &[(Kind, String)]) -> Result<(), String> {
        let wanted: HashSet<(Kind, &str)> = selected.iter().map(|(k, n)| (*k, n.as_str())).collect();
        let chosen: Vec<(Kind, &MetaObject)> = self
            .archive
            .meta
            .objects
            .iter()
            .filter_map(|o| Some((Kind::parse(&o.kind)?, o)))
            .filter(|(k, o)| wanted.contains(&(*k, o.name.as_str())))
            .collect();
        self.p.objects.store(chosen.len() as u64, Ordering::Relaxed);
        // Everything is checked before the first change: a damaged backup
        // must not leave a database half replaced.
        self.log(tr("Verificando la copia de seguridad").into());
        let mut objects: Vec<(Kind, &MetaObject, ObjectMeta)> = Vec::new();
        for (k, o) in chosen {
            let m = self.archive.object(o, self.p)?;
            if self.opts.records {
                for d in &m.data {
                    self.archive.verify(d, self.p)?;
                }
                self.p.total.fetch_add(o.rows.parse().unwrap_or(0), Ordering::Relaxed);
            }
            let (src, ddl) = (format!("{}.", backtick_ident(&self.archive.meta.schema)), &m.ddl);
            if self.target.is_some_and(|t| t != self.archive.meta.schema) && ddl.contains(&src) {
                self.log(tf!("AVISO: «{}» menciona la base de datos original `{}`", o.name, self.archive.meta.schema));
            }
            objects.push((k, o, m));
        }

        let (guard, restore) = db::session_guard(true, true, false);
        let script = |s: &mut dyn Sink, text: &str| -> Result<(), String> {
            text.lines().try_for_each(|l| s.run(l.trim_end_matches(';'), false))
        };
        script(self.sink, &format!("SET NAMES utf8mb4\n{guard}SET FOREIGN_KEY_CHECKS = 0"))?;

        let mut triggers = Vec::new();
        for (_, _, m) in objects.iter().filter(|x| x.0 == Kind::Sequence) {
            self.sequence(m)?;
            self.done();
        }
        for (_, o, m) in objects.iter().filter(|x| x.0 == Kind::Table) {
            if self.table(m, o.rows.parse().ok())? && self.opts.create_tables && self.opts.triggers {
                triggers.extend(m.trigger_ddl.iter().cloned());
            }
            self.done();
        }
        for (_, _, m) in objects.iter().filter(|x| x.0 == Kind::Function) {
            let what = routine_kind(&m.ddl);
            self.log(tf!("Creando la función `{}`", m.name));
            self.stored(what, &m.name, &m.ddl, &m.context, self.opts.overwrite_functions)?;
            self.done();
        }
        let views: Vec<_> = objects.iter().filter(|x| x.0 == Kind::View).collect();
        let order = db::order_views(views.iter().map(|x| (x.2.name.clone(), x.2.ddl.clone())).collect());
        for (name, ddl) in order {
            let context = views.iter().find(|x| x.2.name == name).map(|x| x.2.context.clone()).unwrap_or_default();
            self.log(tf!("Creando la vista `{}`", name));
            self.view(&name, &ddl, &context)?;
            self.done();
        }
        // Once the rows are in: they must not fire while loading.
        for t in triggers {
            let (name, ddl, context) = match t {
                TriggerMeta::Full { name, ddl, context } => (name, ddl, context),
                TriggerMeta::Plain(ddl) => (db::parse_object_name(&ddl, "TRIGGER").unwrap_or_default(), ddl, Context::default()),
            };
            self.log(tf!("Creando el trigger `{}`", name));
            // Replaced tables lost theirs; the others keep the ones they have.
            self.stored("TRIGGER", &name, &ddl, &context, false)?;
        }
        for (_, _, m) in objects.iter().filter(|x| x.0 == Kind::Event) {
            self.log(tf!("Creando el evento `{}`", m.name));
            self.stored("EVENT", &m.name, &m.ddl, &m.context, self.opts.overwrite_events)?;
            self.done();
        }
        script(self.sink, &format!("SET FOREIGN_KEY_CHECKS = 1\n{restore}"))
    }

    fn done(&self) {
        self.p.objects_done.fetch_add(1, Ordering::Relaxed);
    }

    /// Runs statements up to the first that fails; false = one did.
    fn steps(&mut self, steps: &[(String, bool)]) -> Result<bool, String> {
        for (sql, body) in steps {
            self.p.check()?;
            if let Err(e) = self.sink.run(sql, *body) {
                self.fail(e)?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn kept(&mut self, what: &str, name: &str) -> bool {
        let yes = self.sink.exists(what, name);
        if yes {
            self.log(tf!("«{}» ya existe: se conserva", name));
        }
        yes
    }

    fn definer(&self, ddl: &str) -> String {
        let ddl = ddl.trim().trim_end_matches(';').trim_end();
        if self.opts.strip_definer { db::strip_definer_clause(ddl) } else { ddl.to_string() }
    }

    fn sequence(&mut self, m: &ObjectMeta) -> Result<(), String> {
        self.log(tf!("Creando la secuencia `{}`", m.name));
        let q = backtick_ident(&m.name);
        let mut steps = Vec::new();
        if self.opts.overwrite_sequences {
            steps.push((format!("DROP SEQUENCE IF EXISTS {q}"), false));
        } else if self.kept("SEQUENCE", &m.name) {
            return Ok(());
        }
        self.sink.title(&tf!("Secuencia {}", m.name))?;
        steps.push((self.definer(&m.ddl), false));
        if m.next_value.parse::<i128>().is_ok() {
            steps.push((format!("SELECT SETVAL({q}, {}, 0)", m.next_value), false));
        }
        self.steps(&steps).map(|_| ())
    }

    fn view(&mut self, name: &str, ddl: &str, context: &Context) -> Result<(), String> {
        let mut ddl = self.definer(ddl);
        if self.opts.overwrite_views {
            if !ddl.to_ascii_uppercase().starts_with("CREATE OR REPLACE") {
                ddl = ddl.replacen("CREATE ", "CREATE OR REPLACE ", 1);
            }
        } else if self.kept("VIEW", name) {
            return Ok(());
        }
        self.sink.title(&tf!("Vista {}", name))?;
        let context = Context { sql_mode: Some(LOAD_MODE.trim_matches('\'').into()), ..context.clone() };
        self.in_context(&context, vec![(ddl, false)])
    }

    /// Routine, trigger or event.
    fn stored(&mut self, what: &str, name: &str, ddl: &str, context: &Context, overwrite: bool) -> Result<(), String> {
        let mut steps = Vec::new();
        if overwrite {
            steps.push((format!("DROP {what} IF EXISTS {}", backtick_ident(name)), false));
        } else if self.kept(what, name) {
            return Ok(());
        }
        self.sink.title(&match what {
            "TRIGGER" => tf!("Trigger {}", name),
            "EVENT" => tf!("Evento {}", name),
            "PROCEDURE" => tf!("Procedimiento {}", name),
            _ => tf!("Función {}", name),
        })?;
        steps.push((self.definer(ddl), true));
        self.in_context(context, steps)
    }

    /// Runs the steps in the session the object was created with.
    fn in_context(&mut self, c: &Context, steps: Vec<(String, bool)>) -> Result<(), String> {
        let mode = match &c.sql_mode {
            // Unknown to MySQL 8, and without effect on stored code.
            Some(m) => {
                let modes: Vec<&str> = m.split(',').filter(|m| *m != "NO_AUTO_CREATE_USER").collect();
                db::quote_sql_string(&modes.join(","))
            }
            None => "@@GLOBAL.SQL_MODE".into(),
        };
        let other_mode = mode != LOAD_MODE;
        let mut before = Vec::new();
        if other_mode {
            before.push(format!("SET SQL_MODE = {mode}"));
        }
        if let Some(x) = &c.collation {
            before.push(format!("SET COLLATION_CONNECTION = {}", db::quote_sql_string(x)));
        }
        if let Some(x) = &c.time_zone {
            before.push(format!("SET TIME_ZONE = {}", db::quote_sql_string(x)));
        }
        let mut res = Ok(());
        for s in before {
            res = match self.sink.run(&s, false) {
                Ok(()) => Ok(()),
                Err(e) => self.fail(e),
            };
            if res.is_err() {
                break;
            }
        }
        if res.is_ok() {
            res = self.steps(&steps).map(|_| ());
        }
        let mut after = Vec::new();
        if other_mode {
            after.push(format!("SET SQL_MODE = {LOAD_MODE}"));
        }
        if c.collation.is_some() {
            after.push("SET NAMES utf8mb4".into());
        }
        if c.time_zone.is_some() {
            after.push("SET TIME_ZONE = '+00:00'".into());
        }
        res.and_then(|_| after.iter().try_for_each(|s| self.sink.run(s, false)))
    }

    /// Structure and rows. False = the table could not be created.
    fn table(&mut self, m: &ObjectMeta, expected: Option<u64>) -> Result<bool, String> {
        let o = self.opts;
        let q = backtick_ident(&m.name);
        let replaced = o.create_tables && o.overwrite_tables;
        if o.create_tables {
            self.log(tf!("Creando la tabla `{}`", m.name));
            self.sink.title(&tf!("Estructura de la tabla {}", m.name))?;
            let ddl = self.definer(&m.ddl);
            let steps = if o.overwrite_tables {
                vec![(format!("DROP TABLE IF EXISTS {q}"), false), (ddl, false)]
            } else {
                vec![(ddl.replacen("CREATE TABLE ", "CREATE TABLE IF NOT EXISTS ", 1), false)]
            };
            if !self.steps(&steps)? {
                return Ok(false);
            }
            if !(m.index_ddl.is_empty() && m.sub_ddl.is_empty()) {
                self.p.error(&tf!("«{}»: la copia tiene índices u otras definiciones aparte que no se aplicaron", m.name));
            }
        }
        if !o.records {
            return Ok(true);
        }
        self.log(tf!("Cargando los registros de `{}`", m.name));
        self.sink.title(&tf!("Registros de {}", m.name))?;
        if !replaced && self.sink.table_has_triggers(&m.name) {
            self.log(tf!("AVISO: `{}` tiene triggers, que se ejecutan al cargar los registros", m.name));
        }
        // LOCK TABLES ends a transaction, and BEGIN releases the locks:
        // together they need autocommit off instead.
        let (mut head, mut tail) = (Vec::new(), Vec::new());
        // A default taken from a sequence would need the sequence locked too.
        let lock = o.lock && !m.ddl.to_ascii_lowercase().contains("nextval(");
        match (lock, o.transaction) {
            (true, true) => {
                head.extend(["SET AUTOCOMMIT = 0".to_string(), format!("LOCK TABLES {q} WRITE")]);
                tail.extend(["COMMIT", "UNLOCK TABLES", "SET AUTOCOMMIT = 1"]);
            }
            (true, false) => {
                head.push(format!("LOCK TABLES {q} WRITE"));
                tail.push("UNLOCK TABLES");
            }
            (false, true) => {
                head.push("START TRANSACTION".into());
                tail.push("COMMIT");
            }
            _ => {}
        }
        if o.empty && !replaced {
            head.push(format!("DELETE FROM {q}"));
        }
        let head: Vec<(String, bool)> = head.into_iter().map(|s| (s, false)).collect();
        let res = match self.steps(&head) {
            Ok(true) => self.rows(m, &q, expected),
            Ok(false) => Ok(()),
            Err(e) => Err(e),
        };
        if res.is_err() {
            // Best effort: the error that matters is the first one.
            for s in ["ROLLBACK", "UNLOCK TABLES", "SET AUTOCOMMIT = 1"] {
                let _ = self.sink.run(s, false);
            }
            return res.map(|_| false);
        }
        let tail: Vec<(String, bool)> = tail.into_iter().map(|s| (s.to_string(), false)).collect();
        self.steps(&tail)?;
        Ok(true)
    }

    fn rows(&mut self, m: &ObjectMeta, quoted: &str, expected: Option<u64>) -> Result<(), String> {
        let cols: Vec<String> = m.fields.iter().map(|f| backtick_ident(f)).collect();
        let cols = if cols.is_empty() { String::new() } else { format!(" ({})", cols.join(", ")) };
        let prefix = format!("INSERT INTO {quoted}{cols} VALUES");
        let per_insert = if self.opts.extended { ROWS_PER_INSERT } else { 1 };
        let (mut batch, mut n, mut read) = (String::new(), 0, 0u64);
        let mut row = Vec::new();
        for d in &m.data {
            let mut r = self.archive.reader(d)?;
            while next_row(r.as_mut(), &mut row)? {
                let text = std::str::from_utf8(&row).map_err(|_| tf!("Los registros de «{}» no son texto UTF-8.", m.name))?;
                if n > 0 && (n >= per_insert || batch.len() + text.len() > db::INSERT_BYTES) {
                    self.insert(&prefix, &mut batch, &mut n)?;
                }
                batch.push_str(match (n, per_insert) {
                    (0, 1) => " ",
                    (0, _) => "\n  ",
                    _ => ",\n  ",
                });
                batch.push_str(text);
                n += 1;
                read += 1;
                self.p.processed.fetch_add(1, Ordering::Relaxed);
                self.p.check()?;
            }
        }
        self.insert(&prefix, &mut batch, &mut n)?;
        if expected.is_some_and(|e| e != read) {
            self.fail(tf!("«{}»: la copia debía tener {} registro(s) y se leyeron {}", m.name, expected.unwrap_or(0), read))?;
        }
        Ok(())
    }

    fn insert(&mut self, prefix: &str, batch: &mut String, n: &mut usize) -> Result<(), String> {
        if *n > 0 {
            match self.sink.run(&format!("{prefix}{batch}"), false) {
                Ok(()) => {
                    self.p.written.fetch_add(*n as u64, Ordering::Relaxed);
                }
                Err(e) => self.fail(tf!("{} registro(s) sin cargar: {}", *n, e))?,
            }
        }
        batch.clear();
        *n = 0;
        Ok(())
    }
}

/// Writes the chosen objects of a backup as an SQL script.
pub fn extract(
    path: &Path,
    selected: &[(Kind, String)],
    opts: &ReplayOptions,
    source: &DumpSource,
    out: &Path,
    p: &Progress,
) -> Result<String, String> {
    p.log(tf!("[EXT] Inicio de la extracción ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    let archive = Archive::open(path)?;
    archive.check_supported()?;
    let file = File::create(out).map_err(|e| tf!("No se pudo crear {}: {}", out.display(), e))?;
    let mut sink = Script(BufWriter::new(file));
    write!(sink.0, "{}", db::dump_header(source, &archive.meta.schema)).map_err(write_error)?;
    Replay { archive: &archive, opts, sink: &mut sink, p, tag: "EXT", target: None }.all(selected)?;
    sink.0.flush().map_err(write_error)?;
    p.log(tf!("[EXT] Finalizado ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    Ok(tf!("{} objeto(s) y {} registro(s) extraídos en {}", Progress::get(&p.objects_done), Progress::get(&p.written), out.display()))
}

/// Puts the chosen objects of a backup in a database. `safety`: backup of
/// what is there, made first; without it nothing is touched.
pub fn restore(
    b: &Backend,
    db_name: &str,
    path: &Path,
    selected: &[(Kind, String)],
    opts: &ReplayOptions,
    safety: Option<BackupJob>,
    p: &Progress,
) -> Result<String, String> {
    let Backend::My(pool) = b else {
        return Err(tr("Las copias de seguridad solo están disponibles para MySQL y MariaDB.").into());
    };
    let archive = Archive::open(path)?;
    archive.check_supported()?;
    if let Some(job) = &safety {
        create(b, job, p)?;
        if Progress::get(&p.errors) > 0 {
            return Err(tr("No se restauró nada: la copia previa quedó incompleta (ver los errores).").into());
        }
        p.log(tf!("[RST] Copia previa guardada en {}", job.path.display()));
        for c in [&p.total, &p.processed, &p.written, &p.objects, &p.objects_done] {
            c.store(0, Ordering::Relaxed);
        }
    }
    p.log(tf!("[RST] Inicio de la restauración ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    let mut conn = pool.get_conn().map_err(|e| tf!("Error obteniendo conexión: {}", e))?;
    conn.query_drop(format!("USE {}", backtick_ident(db_name))).map_err(|e| tf!("No se pudo usar `{}`: {}", db_name, e))?;
    let mut sink = Server { conn, db: db_name.into() };
    Replay { archive: &archive, opts, sink: &mut sink, p, tag: "RST", target: Some(db_name) }.all(selected)?;
    p.log(tf!("[RST] Finalizado ({})", crate::export::now_text("%Y-%m-%d %H:%M:%S")));
    let (objects, rows, errors) = (Progress::get(&p.objects_done), Progress::get(&p.written), Progress::get(&p.errors));
    if errors > 0 {
        return Err(tf!("Restauración con {} error(es): {} objeto(s) procesados y {} registro(s) cargados.", errors, objects, rows));
    }
    Ok(tf!("Restaurados {} objeto(s) y {} registro(s) en `{}`.", objects, rows, db_name))
}

// ---------------------------------------------------------------------------
// Saved profiles
// ---------------------------------------------------------------------------

/// Choices of a "Nueva copia de seguridad", by name.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub comment: String,
    pub opts: BackupOptions,
    /// Chosen objects of each kind; a kind that is missing is copied whole,
    /// with whatever it has by then.
    pub partial: Vec<(Kind, Vec<String>)>,
}

pub type Profiles = std::collections::BTreeMap<String, Profile>;

fn profiles_path(dir: &Path) -> PathBuf {
    dir.join("profiles.json")
}

pub fn load_profiles(dir: &Path) -> Profiles {
    std::fs::read_to_string(profiles_path(dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_profiles(dir: &Path, p: &Profiles) -> Result<(), String> {
    let path = profiles_path(dir);
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&path, serde_json::to_string_pretty(p).unwrap_or_default()))
        .map_err(|e| tf!("No se pudo guardar {}: {}", path.display(), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("navicraft_bak_{}_{name}", std::process::id()))
    }

    #[test]
    fn archive_round_trip() {
        let dir = tmp("tar");
        let path = dir.join("a.ncbk");
        let mut w = ArchiveWriter::create(&path).unwrap();
        let rows = gzip(b"(1, 'a')\x1e\n(2, 'b\nc')\x1e\n(3, NULL)").unwrap();
        let r = w.add("x.data.00000.sql.gz", &rows).unwrap();
        let meta = Meta { meta_version: META_VERSION.into(), database_type: "MARIADB".into(), comment: "ñandú".into(), ..Default::default() };
        w.add("meta.json", &serde_json::to_vec(&meta).unwrap()).unwrap();
        assert!(!path.exists());
        w.finish().unwrap();
        let a = Archive::open(&path).unwrap();
        assert_eq!(a.meta.comment, "ñandú");
        a.check_supported().unwrap();
        a.verify(&r, &Progress::default()).unwrap();
        let (mut data, mut row, mut all) = (a.reader(&r).unwrap(), Vec::new(), Vec::new());
        while next_row(data.as_mut(), &mut row).unwrap() {
            all.push(String::from_utf8(row.clone()).unwrap());
        }
        assert_eq!(all, ["(1, 'a')", "(2, 'b\nc')", "(3, NULL)"]);

        // One byte changed, and a file cut short.
        let good = std::fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[BLOCK + 20] ^= 1;
        std::fs::write(&path, &bad).unwrap();
        assert!(Archive::open(&path).unwrap().verify(&r, &Progress::default()).is_err());
        for cut in [0, 100, BLOCK + 5, good.len() - BLOCK * 3] {
            std::fs::write(&path, &good[..cut]).unwrap();
            assert!(Archive::open(&path).is_err(), "{cut}");
        }
        // Dropped half way: nothing is left.
        drop(ArchiveWriter::create(&dir.join("b.ncbk")).unwrap());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_and_headers() {
        assert_eq!(file_name("a/b"), "a_b");
        assert_eq!(file_name("%Y%m%d%H%M%S").len(), 14);
        assert_eq!(
            unqualified_header("CREATE TRIGGER `d`.`t` AFTER INSERT ON `d`.`x` FOR EACH ROW INSERT INTO `d`.`y` VALUES (1)", "d"),
            "CREATE TRIGGER `t` AFTER INSERT ON `x` FOR EACH ROW INSERT INTO `d`.`y` VALUES (1)"
        );
        assert_eq!(routine_kind("CREATE DEFINER=`a`@`%` PROCEDURE `FUNCTION`()"), "PROCEDURE");
        assert_eq!(routine_kind("CREATE AGGREGATE FUNCTION f()"), "FUNCTION");
    }

    /// `NAVICRAFT_TEST_MY=host:port:user:password`, a MariaDB to write in.
    #[test]
    #[ignore]
    fn my_backup_live() {
        let Ok(spec) = std::env::var("NAVICRAFT_TEST_MY") else { return };
        let v: Vec<&str> = spec.splitn(4, ':').collect();
        let cfg = crate::models::ConnectionConfig {
            engine: crate::models::DbEngine::MySql,
            host: v[0].into(),
            port: v[1].parse().unwrap(),
            username: v[2].into(),
            password: v[3].into(),
            ..Default::default()
        };
        let (conn, _) = db::connect_and_list_databases(&cfg).expect("connect");
        let b = &conn.pool;
        let fresh = |d: &str| {
            db::run_statements(b, None, &[format!("DROP DATABASE IF EXISTS {d}"), format!("CREATE DATABASE {d} CHARACTER SET utf8mb4 COLLATE utf8mb4_spanish_ci")]).unwrap()
        };
        fresh("navi_bsrc");
        let mut s = db::Session::open(b, Some("navi_bsrc")).unwrap();
        for q in [
            "SET NAMES utf8mb4 COLLATE utf8mb4_spanish_ci",
            "SET sql_mode='NO_AUTO_VALUE_ON_ZERO', foreign_key_checks=0, time_zone='-03:00'",
            "CREATE SEQUENCE seq START WITH 50 INCREMENT BY 5",
            "CREATE TABLE raro (id int AUTO_INCREMENT PRIMARY KEY, t text, b blob, bi bit(10), f float, d double, n decimal(20,5), z datetime, ts timestamp NULL DEFAULT '2020-01-01 00:00:00', j json, g geometry, gen double AS (d + 1) STORED, inv int INVISIBLE DEFAULT 7, e enum('a','b'), y year, tm time(3))",
            "INSERT INTO raro (id, t, b, bi, f, d, n, z, ts, j, g, inv, e, y, tm) VALUES              (0, CONCAT('a', CHAR(0), 'b\\n\\'c\\\\', CHAR(26), CHAR(30), CHAR(10), '\u{1F600}'), UNHEX('00FF1E0A27'), 5, 0.1, 1e300, -12345.67891, '0000-00-00', '2026-12-26 10:00:00', '{\"a\": [1]}', ST_GeomFromText('POINT(1 2)'), 9, 'b', 2026, '-10:00:00.123'),              (1, '', '', 0, 16777217, 0.1, 0, '2026-01-01', NULL, NULL, NULL, 7, 'a', 1901, NULL), (9, NULL, NULL, NULL, 3.14159274, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
            "CREATE TABLE latin (x varchar(50) CHARACTER SET latin1) ENGINE=MyISAM",
            "INSERT INTO latin VALUES ('ñandú €')",
            "CREATE TABLE `con ``raro`` ñ` (`a b` int DEFAULT 1, s bigint DEFAULT nextval(seq))",
            "INSERT INTO `con ``raro`` ñ` (`a b`) VALUES (3), (4)",
            "CREATE TABLE hija (id int PRIMARY KEY, p int, CONSTRAINT fk1 FOREIGN KEY (p) REFERENCES padre (id)) ENGINE=InnoDB",
            "CREATE TABLE padre (id int PRIMARY KEY, h int, CONSTRAINT fk2 FOREIGN KEY (h) REFERENCES hija (id)) ENGINE=InnoDB",
            "INSERT INTO padre VALUES (1, 1)", "INSERT INTO hija VALUES (1, 1)",
            "CREATE TABLE vacia (a int)",
            "CREATE TABLE grande (id int PRIMARY KEY, x longtext)",
            "INSERT INTO grande SELECT seq, REPEAT(MD5(seq), 100) FROM seq_1_to_7000",
            "INSERT INTO grande VALUES (8000, REPEAT('ñ', 2000000))",
            "CREATE TABLE auditoria (m varchar(50))",
            "CREATE TRIGGER `navi_bsrc`.`tr1` AFTER INSERT ON `navi_bsrc`.`padre` FOR EACH ROW BEGIN INSERT INTO auditoria VALUES (CONCAT('uno', ';', NEW.id)); END",
            "CREATE TRIGGER tr2 AFTER INSERT ON padre FOR EACH ROW FOLLOWS tr1 INSERT INTO auditoria VALUES ('dos')",
            "CREATE FUNCTION doble(a INT) RETURNS INT DETERMINISTIC BEGIN DECLARE r INT; SET r = a * 2; RETURN r; END",
            "SET sql_mode='ANSI_QUOTES,PIPES_AS_CONCAT'",
            "CREATE PROCEDURE doble(IN a INT) BEGIN SELECT 'x' || a; SELECT \"id\" FROM \"padre\"; END",
            "SET sql_mode=''",
            "CREATE VIEW z_base AS SELECT id, doble(id) AS d FROM padre",
            "CREATE VIEW a_vista AS SELECT * FROM z_base WHERE d <> 'ñ'",
            "CREATE EVENT ev ON SCHEDULE EVERY 1 DAY STARTS '2030-01-01 05:00:00' DISABLE COMMENT 'c' DO BEGIN DELETE FROM vacia; END",
        ] {
            s.exec(q).unwrap_or_else(|e| panic!("{e}"));
        }
        drop(s);

        // Everything that must survive: rows, and definitions as the server shows them.
        let state = |d: &str| -> Vec<String> {
            let mut s = db::Session::open(b, Some(d)).unwrap();
            for q in ["SET NAMES utf8mb4", "SET time_zone='+00:00', sql_mode=''"] {
                s.exec(q).unwrap();
            }
            let mut out = Vec::new();
            let mut ask = |sql: &str| {
                let rows = s.query(sql).unwrap_or_else(|e| panic!("{d}: {sql}: {e}")).1;
                out.push(format!("{sql}: {rows:?}").replace(d, "DB"));
            };
            ask("SELECT id, HEX(t), HEX(b), HEX(bi), f + 0e0, d, n, z, UNIX_TIMESTAMP(ts), j, HEX(g), gen, inv, e, y, tm FROM raro ORDER BY id");
            ask("SELECT x, HEX(x) FROM latin");
            ask("SELECT * FROM `con ``raro`` ñ` ORDER BY 1");
            ask("SELECT * FROM hija");
            ask("SELECT * FROM padre");
            ask("SELECT COUNT(*), SUM(CRC32(x)), MAX(LENGTH(x)) FROM grande");
            ask("SELECT * FROM auditoria");
            ask("SELECT next_not_cached_value FROM seq");
            for t in ["raro", "latin", "`con ``raro`` ñ`", "hija", "padre", "vacia", "grande", "auditoria"] {
                ask(&format!("SHOW CREATE TABLE {t}"));
            }
            for t in ["VIEW z_base", "VIEW a_vista", "FUNCTION doble", "PROCEDURE doble", "EVENT ev", "SEQUENCE seq"] {
                ask(&format!("SHOW CREATE {t}"));
            }
            ask("SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE, ACTION_ORDER, ACTION_STATEMENT, SQL_MODE, COLLATION_CONNECTION FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE() ORDER BY 1");
            out
        };
        let same = |a: &[String], b: &[String]| a.iter().zip(b).for_each(|(a, b)| assert_eq!(a, b));
        let before = state("navi_bsrc");
        let dir = tmp("live");
        let all = list_objects(b, "navi_bsrc").unwrap();
        assert_eq!(all.len(), 8 + 2 + 1 + 1 + 1, "{all:?}");
        let backup = |name: &str, opts: BackupOptions, p: &Progress| {
            let path = dir.join(format!("{name}.{EXT}"));
            create(b, &BackupJob { db: "navi_bsrc".into(), objects: all.clone(), comment: "hola\nchau".into(), path: path.clone(), opts }, p).map(|m| (path, m))
        };
        let logs = |p: &Progress| p.log.lock().unwrap().join("\n");
        for (name, opts) in [("single", BackupOptions::new()), ("lock", BackupOptions { lock: true, ..Default::default() }), ("plain", Default::default())] {
            let p = Progress::default();
            let (path, m) = backup(name, opts, &p).unwrap();
            assert_eq!(Progress::get(&p.errors), 0, "{}", logs(&p));
            assert_eq!(Progress::get(&p.objects_done), 13);
            println!("{m}");
            assert!(std::process::Command::new("tar").arg("tf").arg(&path).output().unwrap().status.success());
            let a = Archive::open(&path).unwrap();
            assert!(a.entries.keys().filter(|k| k.contains(".data.")).count() == 7);
            same(&before, &state("navi_bsrc"));
        }
        let single = dir.join("single.ncbk");
        assert_eq!(list(&dir).len(), 3);
        assert_eq!(list(&dir)[0].comment, "hola chau");

        // Over another database, over itself, and with each way of loading.
        let base = ReplayOptions { continue_on_error: false, ..Default::default() };
        let run = |d: &str, o: &ReplayOptions, sel: &[(Kind, String)], safety: Option<BackupJob>| {
            let p = Progress::default();
            let r = restore(b, d, &single, sel, o, safety, &p);
            (r, logs(&p))
        };
        for (lock, transaction, extended) in [(true, true, true), (false, true, true), (true, false, true), (false, false, false)] {
            fresh("navi_bdst");
            let o = ReplayOptions { lock, transaction, extended, ..base.clone() };
            let (r, log) = run("navi_bdst", &o, &all, None);
            r.unwrap_or_else(|e| panic!("{e}\n{log}"));
            same(&before, &state("navi_bdst"));
        }
        let safe = dir.join("previa.ncbk");
        let job = BackupJob { db: "navi_bdst".into(), objects: list_objects(b, "navi_bdst").unwrap(), comment: String::new(), path: safe.clone(), opts: BackupOptions::new() };
        db::run_statements(b, Some("navi_bdst"), &["DELETE FROM latin".into(), "DROP VIEW a_vista".into(), "ALTER TABLE vacia ADD q int".into()]).unwrap();
        run("navi_bdst", &base, &all, Some(job)).0.unwrap_err(); // a_vista is gone: incomplete copy, nothing done
        assert_eq!(db::query_rows(b, Some("navi_bdst"), "SELECT COUNT(*) FROM latin").unwrap().1[0][0].as_deref(), Some("0"));
        let job = BackupJob { db: "navi_bdst".into(), objects: list_objects(b, "navi_bdst").unwrap(), comment: String::new(), path: safe.clone(), opts: BackupOptions::new() };
        run("navi_bdst", &base, &all, Some(job)).0.unwrap();
        same(&before, &state("navi_bdst"));
        assert!(Archive::open(&safe).is_ok());

        // Nothing overwritten: what is there stays.
        let keep = ReplayOptions { overwrite_tables: false, records: false, overwrite_views: false, overwrite_functions: false, overwrite_sequences: false, overwrite_events: false, ..base.clone() };
        db::run_statements(b, Some("navi_bdst"), &["DELETE FROM latin".into()]).unwrap();
        run("navi_bdst", &keep, &all, None).0.unwrap();
        // Only rows, into tables that exist, emptied first.
        let rows_only = ReplayOptions { create_tables: false, ..base.clone() };
        run("navi_bdst", &rows_only, &[(Kind::Table, "latin".into())], None).0.unwrap();
        same(&before, &state("navi_bdst"));
        // A failure undoes the rows of the table when it is a transaction.
        let dup = ReplayOptions { create_tables: false, empty: false, ..base.clone() };
        assert!(run("navi_bdst", &dup, &[(Kind::Table, "hija".into())], None).0.is_err());
        let (r, log) = run("navi_bdst", &ReplayOptions { continue_on_error: true, ..dup }, &all, None);
        assert!(r.unwrap_err().contains("error") && log.contains("Creando el evento"));

        // The script, loaded by the client in an unfriendly session.
        fresh("navi_bdst");
        let sql = dir.join("x.sql");
        extract(&single, &all, &base, &Default::default(), &sql, &Progress::default()).unwrap();
        let out = std::process::Command::new("mariadb")
            .args(["--no-defaults", "--max-allowed-packet=64M", "-h", v[0], "-P", v[1], "-u", v[2], &format!("-p{}", v[3])])
            .arg("--init-command=SET sql_mode='NO_BACKSLASH_ESCAPES,STRICT_TRANS_TABLES,NO_ZERO_DATE', time_zone='-07:00'")
            .arg("navi_bdst")
            .stdin(File::open(&sql).unwrap())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        same(&before, &state("navi_bdst"));

        // Cancelled: no file. Damaged: refused before touching anything.
        let p = Progress::default();
        p.cancel.store(true, Ordering::Relaxed);
        assert!(backup("cancelada", BackupOptions::new(), &p).is_err());
        assert!(!dir.join("cancelada.ncbk").exists() && !dir.join("cancelada.ncbk.part").exists());
        let mut bytes = std::fs::read(&single).unwrap();
        let a = Archive::open(&single).unwrap();
        let at = a.entries.iter().find(|(k, _)| k.contains(".data.")).unwrap().1 .0 as usize;
        bytes[at + 12] ^= 0xFF;
        std::fs::write(&single, bytes).unwrap();
        assert!(run("navi_bdst", &Default::default(), &all, None).0.unwrap_err().contains("dañada"));
        same(&before, &state("navi_bdst"));

        // A backup made by Navicat itself.
        if let Ok(nb3) = std::env::var("NAVICRAFT_TEST_NB3") {
            let a = Archive::open(Path::new(&nb3)).unwrap();
            let sel: Vec<_> = a.objects().into_iter().map(|(k, n, _)| (k, n)).collect();
            let tables: Vec<_> = sel.iter().filter(|x| x.0 != Kind::View).cloned().collect();
            fresh("navi_bdst");
            let p = Progress::default();
            let r = restore(b, "navi_bdst", Path::new(&nb3), &tables, &base, None, &p);
            println!("NB3 {r:?}");
            r.unwrap();
            println!("NB3 {:?}", extract(Path::new(&nb3), &sel, &base, &Default::default(), &sql, &Progress::default()).map(|_| sel.len()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        db::run_statements(b, None, &["DROP DATABASE navi_bsrc".into(), "DROP DATABASE navi_bdst".into()]).unwrap();
    }
}
