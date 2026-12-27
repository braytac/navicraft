//! Export of tables and query results to files (txt, csv, json, xml, html, sql
//! and xlsx), with the progress report shared with the SQL dump.

use crate::db::{self, Backend, Dialect};
use crate::i18n::{n_, tr};
#[allow(unused_imports)]
use crate::tf;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Progress report
// ---------------------------------------------------------------------------

/// Counters and log of a running export or dump, read by its dialog.
#[derive(Default)]
pub struct Progress {
    pub total: AtomicU64,
    /// Rows read from the source.
    pub processed: AtomicU64,
    /// Rows written to the file.
    pub written: AtomicU64,
    pub errors: AtomicU64,
    /// Objects of a backup, and how many are done.
    pub objects: AtomicU64,
    pub objects_done: AtomicU64,
    pub cancel: AtomicBool,
    pub log: Arc<Mutex<Vec<String>>>,
    /// Start, and total time once finished.
    clock: Mutex<(Option<Instant>, Option<Duration>)>,
}

/// Marks an error line of a log.
pub const ERROR_MARK: &str = "  ERROR: ";

impl Progress {
    /// Progress that writes to a log owned by another dialog.
    pub fn with_log(log: Arc<Mutex<Vec<String>>>) -> Self {
        Self { log, ..Default::default() }
    }
    pub fn start(&self) {
        for c in [&self.total, &self.processed, &self.written, &self.errors, &self.objects, &self.objects_done] {
            c.store(0, Ordering::Relaxed);
        }
        self.cancel.store(false, Ordering::Relaxed);
        if let Ok(mut l) = self.log.lock() {
            l.clear();
        }
        if let Ok(mut c) = self.clock.lock() {
            *c = (Some(Instant::now()), None);
        }
    }
    pub fn stop(&self) {
        if let Ok(mut c) = self.clock.lock() {
            c.1 = c.0.map(|s| s.elapsed());
        }
    }
    pub fn elapsed(&self) -> Duration {
        match self.clock.lock().map(|c| *c) {
            Ok((_, Some(d))) => d,
            Ok((Some(s), None)) => s.elapsed(),
            _ => Duration::ZERO,
        }
    }
    pub fn log(&self, m: String) {
        if let Ok(mut l) = self.log.lock() {
            l.push(m);
        }
    }
    pub fn error(&self, m: &str) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        self.log(format!("{ERROR_MARK}{m}"));
    }
    /// One row read and written. Fails when the user asked to stop.
    pub fn row(&self) -> Result<(), String> {
        self.processed.fetch_add(1, Ordering::Relaxed);
        self.written.fetch_add(1, Ordering::Relaxed);
        self.check()
    }
    pub fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(tr("Cancelado por el usuario.").into())
        } else {
            Ok(())
        }
    }
    pub fn get(c: &AtomicU64) -> u64 {
        c.load(Ordering::Relaxed)
    }
}

/// "00:00.010": minutes, seconds and milliseconds.
pub fn clock_text(d: Duration) -> String {
    let ms = d.as_millis();
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

/// Local date and time.
pub fn now_text(format: &str) -> String {
    chrono::Local::now().format(format).to_string()
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum ExportFormat {
    Txt,
    #[default]
    Csv,
    Json,
    Xml,
    Html,
    Sql,
    Xlsx,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 7] = [
        ExportFormat::Txt,
        ExportFormat::Csv,
        ExportFormat::Json,
        ExportFormat::Xml,
        ExportFormat::Html,
        ExportFormat::Sql,
        ExportFormat::Xlsx,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Txt => tr("Archivo de texto (*.txt)"),
            ExportFormat::Csv => tr("Archivo CSV (*.csv)"),
            ExportFormat::Json => tr("Archivo JSON (*.json)"),
            ExportFormat::Xml => tr("Archivo XML (*.xml)"),
            ExportFormat::Html => tr("Archivo HTML (*.htm;*.html)"),
            ExportFormat::Sql => tr("Archivo de secuencia de comandos SQL (*.sql)"),
            ExportFormat::Xlsx => tr("Archivo de Excel (2007 o posterior) (*.xlsx)"),
        }
    }
    /// Extensions; the first one is the default.
    pub fn exts(self) -> &'static [&'static str] {
        match self {
            ExportFormat::Txt => &["txt", "tsv"],
            ExportFormat::Csv => &["csv"],
            ExportFormat::Json => &["json"],
            ExportFormat::Xml => &["xml"],
            ExportFormat::Html => &["html", "htm"],
            ExportFormat::Sql => &["sql"],
            ExportFormat::Xlsx => &["xlsx"],
        }
    }
    pub fn ext(self) -> &'static str {
        self.exts()[0]
    }
    pub fn is_delimited(self) -> bool {
        matches!(self, ExportFormat::Txt | ExportFormat::Csv)
    }
    /// A second export can go after the first one in the same file.
    pub fn can_append(self) -> bool {
        self.is_delimited() || self == ExportFormat::Sql
    }
    /// Encodings its readers understand (Excel files have their own).
    pub fn encodings(self) -> &'static [Encoding] {
        match self {
            ExportFormat::Xlsx => &[],
            ExportFormat::Json => &[Encoding::Utf8, Encoding::Utf8Bom],
            ExportFormat::Sql => &[Encoding::Utf8, Encoding::Windows1252],
            _ => &[Encoding::Utf8, Encoding::Utf8Bom, Encoding::Utf16Le, Encoding::Windows1252],
        }
    }
    /// Dates, numbers and zeros can be written in another style. SQL and Excel
    /// keep the real values.
    pub fn has_data_format(self) -> bool {
        !matches!(self, ExportFormat::Sql | ExportFormat::Xlsx)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Windows1252,
}

impl Encoding {
    pub const ALL: [(Encoding, &'static str); 4] = [
        (Encoding::Utf8, "65001 (UTF-8)"),
        (Encoding::Utf8Bom, "65001 (UTF-8 BOM)"),
        (Encoding::Utf16Le, "1200 (UTF-16 LE)"),
        (Encoding::Windows1252, "1252 (Windows / Latin-1)"),
    ];
    fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 | Encoding::Utf8Bom => "UTF-8",
            Encoding::Utf16Le => "UTF-16",
            Encoding::Windows1252 => "windows-1252",
        }
    }
    fn bom(self) -> &'static [u8] {
        match self {
            Encoding::Utf8Bom => &[0xEF, 0xBB, 0xBF],
            Encoding::Utf16Le => &[0xFF, 0xFE],
            _ => &[],
        }
    }
    /// Appends `s` encoded; returns how many characters had no equivalent.
    fn encode(self, s: &str, out: &mut Vec<u8>) -> u64 {
        match self {
            Encoding::Utf8 | Encoding::Utf8Bom => out.extend_from_slice(s.as_bytes()),
            Encoding::Utf16Le => s.encode_utf16().for_each(|u| out.extend_from_slice(&u.to_le_bytes())),
            Encoding::Windows1252 => {
                let mut lost = 0;
                for c in s.chars() {
                    let code = c as u32;
                    let b = if code < 0x80 || (0xA0..=0xFF).contains(&code) {
                        code as u8
                    } else if let Some(i) = CP1252_HIGH.iter().position(|&h| h == code) {
                        0x80 + i as u8
                    } else {
                        lost += 1;
                        b'?'
                    };
                    out.push(b);
                }
                return lost;
            }
        }
        0
    }
}

/// Code points of bytes 0x80..0x9F in Windows-1252 (0 = not assigned).
const CP1252_HIGH: [u32; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0, 0,
    0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum RecordDelim {
    #[default]
    Lf,
    CrLf,
    Cr,
}

impl RecordDelim {
    pub const ALL: [(RecordDelim, &'static str); 3] =
        [(RecordDelim::Lf, "LF"), (RecordDelim::CrLf, "CRLF"), (RecordDelim::Cr, "CR")];
    fn text(self) -> &'static str {
        match self {
            RecordDelim::Lf => "\n",
            RecordDelim::CrLf => "\r\n",
            RecordDelim::Cr => "\r",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum DateOrder {
    #[default]
    Ymd,
    Dmy,
    Mdy,
    Ydm,
}

impl DateOrder {
    pub const ALL: [(DateOrder, &'static str); 4] = [
        (DateOrder::Dmy, "DMY"),
        (DateOrder::Mdy, "MDY"),
        (DateOrder::Ymd, "YMD"),
        (DateOrder::Ydm, "YDM"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum BinaryText {
    #[default]
    Base64,
    Hex,
    Omit,
}

impl BinaryText {
    pub const ALL: [(BinaryText, &'static str); 3] = [
        (BinaryText::Base64, "Base64"),
        (BinaryText::Hex, n_("Hexadecimal")),
        (BinaryText::Omit, n_("Omitir (vacío)")),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum JsonStyle {
    #[default]
    Pretty,
    Compact,
    Lines,
}

impl JsonStyle {
    pub const ALL: [(JsonStyle, &'static str); 3] = [
        (JsonStyle::Pretty, n_("Con sangría")),
        (JsonStyle::Compact, n_("Compacto")),
        (JsonStyle::Lines, n_("Un objeto por línea (JSON Lines)")),
    ];
}

/// Date formats offered for the file name suffix: label and `chrono` format.
pub const TIMESTAMPS: [(&str, &str); 4] = [
    ("YYYYMMDD", "%Y%m%d"),
    ("YYYY-MM-DD", "%Y-%m-%d"),
    ("YYYYMMDDHHMMSS", "%Y%m%d%H%M%S"),
    ("YYYY-MM-DD_HH-MM-SS", "%Y-%m-%d_%H-%M-%S"),
];

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportOptions {
    pub encoding: Encoding,
    pub add_timestamp: bool,
    /// Index in `TIMESTAMPS`.
    pub timestamp: usize,
    pub append: bool,
    pub continue_on_error: bool,
    pub header: bool,
    pub record_delim: RecordDelim,
    pub field_delim: char,
    /// `None`: values are written bare.
    pub qualifier: Option<char>,
    /// Qualify every value, not only those that need it.
    pub qualify_all: bool,
    pub null_text: String,
    pub blank_if_zero: bool,
    pub zero_pad_dates: bool,
    pub date_order: DateOrder,
    pub date_delim: String,
    pub time_delim: String,
    pub decimal: String,
    pub binary: BinaryText,
    pub json_style: JsonStyle,
    pub xml_root: String,
    pub xml_record: String,
    /// Fields as attributes of the record instead of child elements.
    pub xml_attributes: bool,
    pub html_style: bool,
    pub rows_per_insert: usize,
    pub transaction: bool,
    /// MySQL: fixed SQL_MODE while the script loads.
    pub sql_mode: bool,
    /// MySQL: TIMESTAMP values in UTC.
    pub utc: bool,
    /// Dates as real Excel dates instead of text.
    pub excel_dates: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            encoding: Encoding::Utf8,
            add_timestamp: false,
            timestamp: 0,
            append: false,
            continue_on_error: true,
            header: true,
            record_delim: RecordDelim::Lf,
            field_delim: ',',
            qualifier: Some('"'),
            qualify_all: true,
            null_text: String::new(),
            blank_if_zero: false,
            zero_pad_dates: true,
            date_order: DateOrder::Ymd,
            date_delim: "-".into(),
            time_delim: ":".into(),
            decimal: ".".into(),
            binary: BinaryText::Base64,
            json_style: JsonStyle::Pretty,
            xml_root: "RECORDS".into(),
            xml_record: "RECORD".into(),
            xml_attributes: false,
            html_style: true,
            rows_per_insert: 1,
            transaction: true,
            sql_mode: false,
            utc: false,
            excel_dates: true,
        }
    }
}

/// Path with the extension (when missing) and the date suffix, if asked for.
pub fn final_path(path: &str, fmt: ExportFormat, o: &ExportOptions) -> PathBuf {
    let mut p = PathBuf::from(path.trim());
    // "ventas.2026" is a name, not a file with extension "2026".
    let known = p.extension().is_some_and(|e| fmt.exts().iter().any(|x| e.eq_ignore_ascii_case(x)));
    let ext = match p.extension() {
        Some(e) if known => e.to_string_lossy().to_string(),
        _ => fmt.ext().to_string(),
    };
    let stem = if known { p.file_stem() } else { p.file_name() };
    let mut name = stem.map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if o.add_timestamp {
        name = format!("{name}_{}", now_text(TIMESTAMPS[o.timestamp.min(TIMESTAMPS.len() - 1)].1));
    }
    p.set_file_name(format!("{name}.{ext}"));
    p
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// What a column holds, to write its values the right way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColKind {
    Num,
    Bool,
    Date,
    DateTime,
    Time,
    /// Read from the server as hexadecimal digits.
    Bin,
    Text,
}

pub fn kind_of(d: Dialect, col_type: &str) -> ColKind {
    let t = col_type.to_ascii_lowercase();
    if t.ends_with("[]") {
        return ColKind::Text;
    }
    let base = t.split(['(', ' ']).next().unwrap_or("");
    match (d, base) {
        (Dialect::Ms, "timestamp" | "rowversion" | "image") => ColKind::Bin,
        (Dialect::Ms, "money" | "smallmoney") => ColKind::Num,
        (Dialect::My | Dialect::Ms, "bit") => ColKind::Num,
        (Dialect::My, "year" | "mediumint") => ColKind::Num,
        (
            Dialect::My,
            "blob" | "tinyblob" | "mediumblob" | "longblob" | "geometry" | "point" | "linestring" | "polygon"
            | "multipoint" | "multilinestring" | "multipolygon" | "geometrycollection" | "geomcollection" | "vector",
        ) => ColKind::Bin,
        (Dialect::My | Dialect::Ms, "binary" | "varbinary") => ColKind::Bin,
        (Dialect::Pg, "bytea") => ColKind::Bin,
        (Dialect::Pg, "boolean") => ColKind::Bool,
        (
            _,
            "tinyint" | "smallint" | "int" | "integer" | "bigint" | "decimal" | "numeric" | "float" | "double" | "real",
        ) => ColKind::Num,
        (_, "date") => ColKind::Date,
        (_, "datetime" | "timestamp" | "datetime2" | "smalldatetime" | "datetimeoffset") => ColKind::DateTime,
        (_, "time") => ColKind::Time,
        _ => ColKind::Text,
    }
}

/// How a column is read, so that its text is complete and exact.
fn read_expr(d: Dialect, col_type: &str, kind: ColKind, quoted: &str, fmt: ExportFormat) -> String {
    let base = col_type.to_ascii_lowercase();
    let base = base.split('(').next().unwrap_or("").trim();
    match (d, kind) {
        (Dialect::My, ColKind::Bin) => format!("HEX({quoted})"),
        (Dialect::Pg, ColKind::Bin) => format!("encode({quoted}, 'hex')"),
        (Dialect::Ms, ColKind::Bin) => format!("CONVERT(varchar(max), CAST({quoted} AS varbinary(max)), 2)"),
        (Dialect::Ms, ColKind::Num) if matches!(base, "float" | "real") => format!("CONVERT(varchar(30), {quoted}, 3)"),
        // Style 126 is read the same way under any language of the server.
        (Dialect::Ms, ColKind::DateTime) if fmt == ExportFormat::Sql => format!("CONVERT(nvarchar(40), {quoted}, 126)"),
        (Dialect::Ms, _) if matches!(base, "xml" | "sql_variant" | "hierarchyid" | "geometry" | "geography") => {
            format!("CAST({quoted} AS nvarchar(max))")
        }
        _ => quoted.to_string(),
    }
}

/// A number JSON and SQL accept as it is.
fn is_number(s: &str) -> bool {
    s.starts_with(|c: char| c == '-' || c.is_ascii_digit())
        && s.ends_with(|c: char| c.is_ascii_digit())
        && serde_json::from_str::<serde_json::Number>(s).is_ok()
}

/// `YYYY-MM-DD`, optionally followed by the time.
fn split_date(s: &str) -> Option<([&str; 3], &str)> {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' || !digits(0..4) || !digits(5..7) || !digits(8..10) {
        return None;
    }
    let rest = &s[10..];
    (rest.is_empty() || rest.starts_with([' ', 'T'])).then(|| ([&s[0..4], &s[5..7], &s[8..10]], rest))
}

/// Kinds of the columns of rows already loaded, whose types are not known.
fn guess_kinds(cols: usize, rows: &[Vec<Option<String>>]) -> Vec<ColKind> {
    (0..cols)
        .map(|i| {
            let mut vals = rows.iter().filter_map(|r| r.get(i).and_then(|v| v.as_deref())).peekable();
            if vals.peek().is_none() {
                return ColKind::Text;
            }
            let (mut num, mut date, mut datetime) = (true, true, true);
            for v in vals {
                num = num && is_number(v) && !v.contains(['e', 'E']);
                match split_date(v) {
                    Some((_, rest)) => {
                        date = date && rest.is_empty();
                        datetime = datetime && (rest.is_empty() || rest.contains(':'));
                    }
                    None => (date, datetime) = (false, false),
                }
                if !num && !datetime {
                    return ColKind::Text;
                }
            }
            if num {
                ColKind::Num
            } else if date {
                ColKind::Date
            } else {
                ColKind::DateTime
            }
        })
        .collect()
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    let nibble = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
    hex.as_bytes().chunks_exact(2).map(|p| nibble(p[0]) << 4 | nibble(p[1])).collect()
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn time_text(s: &str, o: &ExportOptions) -> String {
    if o.time_delim == ":" {
        return s.to_string();
    }
    // Only the time itself: a zone such as "+03:00" is kept.
    let from = s.find(':').unwrap_or(0);
    let end = s[from..].find(['+', '-']).map(|i| i + from).unwrap_or(s.len());
    format!("{}{}", s[..end].replace(':', &o.time_delim), &s[end..])
}

/// Text of a value in the style chosen for dates, numbers and binary data.
/// `None`: nothing is written (blank).
fn styled(kind: ColKind, s: &str, o: &ExportOptions) -> Option<String> {
    Some(match kind {
        ColKind::Num => {
            if o.blank_if_zero && s.parse::<f64>().is_ok_and(|n| n == 0.0) {
                return None;
            }
            if o.decimal == "." { s.to_string() } else { s.replace('.', &o.decimal) }
        }
        ColKind::Date | ColKind::DateTime => {
            let Some(([y, m, d], rest)) = split_date(s) else { return Some(s.to_string()) };
            let part = |x: &str| {
                if o.zero_pad_dates { x.to_string() } else { x.parse::<u32>().map(|n| n.to_string()).unwrap_or_default() }
            };
            let (y, m, d) = (y.to_string(), part(m), part(d));
            let p = match o.date_order {
                DateOrder::Ymd => [y, m, d],
                DateOrder::Dmy => [d, m, y],
                DateOrder::Mdy => [m, d, y],
                DateOrder::Ydm => [y, d, m],
            };
            format!("{}{}", p.join(&o.date_delim), time_text(rest, o))
        }
        ColKind::Time => time_text(s, o),
        ColKind::Bin => return binary_text(s, o.binary),
        ColKind::Bool | ColKind::Text => s.to_string(),
    })
}

fn binary_text(hex: &str, how: BinaryText) -> Option<String> {
    match how {
        BinaryText::Base64 => Some(base64(&hex_bytes(hex))),
        BinaryText::Hex => Some(if hex.is_empty() { String::new() } else { format!("0x{}", hex.to_uppercase()) }),
        BinaryText::Omit => None,
    }
}

fn sql_value(d: Dialect, kind: ColKind, v: Option<&str>) -> String {
    match (kind, v) {
        (_, None) => "NULL".into(),
        (ColKind::Num, Some(s)) if is_number(s) => s.to_string(),
        (ColKind::Bin, Some(hex)) => match d {
            Dialect::Pg => format!("'\\x{hex}'"),
            Dialect::My if hex.is_empty() => "''".into(),
            _ => format!("0x{hex}"),
        },
        (_, Some(s)) => d.lit(Some(s)),
    }
}

/// Characters XML 1.0 does not allow at all, not even escaped.
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

fn markup(s: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().filter(|&c| xml_char(c)) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' | '\r' | '\t' if attribute => out.push_str(&format!("&#{};", c as u32)),
            // A bare CR would be read back as LF.
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
    out
}

/// A valid XML name made from a column name.
fn xml_name(s: &str) -> String {
    let mut out: String =
        s.trim().chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' }).collect();
    if !out.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        out.insert(0, '_');
    }
    out
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

pub struct Column {
    pub name: String,
    pub kind: ColKind,
}

/// Target of the INSERT statements of a .sql file.
struct SqlTarget {
    dialect: Dialect,
    table: String,
    identity: bool,
    comment: String,
    /// Statements before and after the records.
    guard: (String, String),
}

struct Excel {
    sheet: rust_xlsxwriter::Worksheet,
    row: u32,
    widths: Vec<usize>,
    path: PathBuf,
    date: rust_xlsxwriter::Format,
    datetime: rust_xlsxwriter::Format,
}

enum Sink {
    Text(BufWriter<File>),
    Excel(Box<Excel>),
}

/// Longest text of an Excel cell, in UTF-16 units.
const EXCEL_CELL: usize = 32_767;

struct Writer<'a> {
    sink: Sink,
    fmt: ExportFormat,
    o: &'a ExportOptions,
    cols: &'a [Column],
    /// Names of the columns ready to be written (JSON strings, XML tags).
    names: Vec<String>,
    sql: SqlTarget,
    /// Rows waiting for their INSERT.
    pending: Vec<String>,
    first: bool,
    buf: Vec<u8>,
    /// Characters that do not exist in the encoding, and texts cut to fit Excel.
    lost: u64,
    cut: u64,
}

impl<'a> Writer<'a> {
    fn create(
        path: &Path,
        fmt: ExportFormat,
        o: &'a ExportOptions,
        cols: &'a [Column],
        sheet: &str,
        sql: SqlTarget,
    ) -> Result<Self, String> {
        let cant = |e: std::io::Error| tf!("No se pudo crear {}: {}", path.display(), e);
        let mut had_content = false;
        let sink = if fmt == ExportFormat::Xlsx {
            let mut ws = rust_xlsxwriter::Worksheet::new();
            let name: String = sheet.chars().filter(|c| !"[]:*?/\\'".contains(*c)).take(31).collect();
            if !name.is_empty() {
                let _ = ws.set_name(&name);
            }
            Sink::Excel(Box::new(Excel {
                sheet: ws,
                row: 0,
                widths: vec![6; cols.len()],
                path: path.to_path_buf(),
                date: rust_xlsxwriter::Format::new().set_num_format("yyyy-mm-dd"),
                datetime: rust_xlsxwriter::Format::new().set_num_format("yyyy-mm-dd hh:mm:ss"),
            }))
        } else if o.append && fmt.can_append() {
            let f = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(cant)?;
            had_content = f.metadata().is_ok_and(|m| m.len() > 0);
            Sink::Text(BufWriter::new(f))
        } else {
            Sink::Text(BufWriter::new(File::create(path).map_err(cant)?))
        };
        let names = cols
            .iter()
            .map(|c| match fmt {
                ExportFormat::Json => serde_json::to_string(&c.name).unwrap_or_default(),
                ExportFormat::Xml => xml_name(&c.name),
                _ => c.name.clone(),
            })
            .collect();
        let mut w =
            Writer { sink, fmt, o, cols, names, sql, pending: Vec::new(), first: true, buf: Vec::new(), lost: 0, cut: 0 };
        w.begin(had_content)?;
        Ok(w)
    }

    fn put(&mut self, s: &str) -> Result<(), String> {
        if let Sink::Text(out) = &mut self.sink {
            self.buf.clear();
            self.lost += self.o.encoding.encode(s, &mut self.buf);
            out.write_all(&self.buf).map_err(|e| tf!("Error escribiendo: {}", e))?;
        }
        Ok(())
    }

    fn begin(&mut self, had_content: bool) -> Result<(), String> {
        if let (Sink::Text(out), false) = (&mut self.sink, had_content) {
            out.write_all(self.o.encoding.bom()).map_err(|e| tf!("Error escribiendo: {}", e))?;
        }
        let o = self.o;
        match self.fmt {
            ExportFormat::Txt | ExportFormat::Csv => {
                if o.header && !had_content {
                    let h: Vec<String> = self.names.iter().map(|n| self.field(Some(n))).collect();
                    self.put(&(h.join(&o.field_delim.to_string()) + o.record_delim.text()))?;
                }
            }
            ExportFormat::Json => {
                if o.json_style != JsonStyle::Lines {
                    self.put("[")?;
                }
            }
            ExportFormat::Xml => {
                let enc = match o.encoding {
                    Encoding::Utf8 | Encoding::Utf8Bom => String::new(),
                    e => format!(" encoding=\"{}\"", e.name()),
                };
                self.put(&format!("<?xml version=\"1.0\"{enc} standalone=\"yes\"?>\n<{}>\n", xml_name(&o.xml_root)))?;
            }
            ExportFormat::Html => {
                self.put(&format!("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"{}\">\n", o.encoding.name()))?;
                if o.html_style {
                    self.put(HTML_STYLE)?;
                }
                self.put("</head>\n<body>\n<table>\n")?;
                if o.header {
                    let h: String = self.names.iter().map(|n| format!("<th>{}</th>", markup(n, false))).collect();
                    self.put(&format!("<tr>{h}</tr>\n"))?;
                }
            }
            ExportFormat::Sql => {
                let mut head = if had_content { String::from("\n") } else { String::new() };
                head.push_str(&self.sql.comment);
                if self.sql.dialect == Dialect::My {
                    head.push_str(match o.encoding {
                        Encoding::Windows1252 => "SET NAMES latin1;\n",
                        _ => "SET NAMES utf8mb4;\n",
                    });
                    head.push_str(&self.sql.guard.0);
                }
                if self.sql.identity && self.sql.dialect == Dialect::Ms {
                    head.push_str(&format!("SET IDENTITY_INSERT {} ON;\n", self.sql.table));
                }
                if o.transaction {
                    head.push_str(if self.sql.dialect == Dialect::Ms { "BEGIN TRANSACTION;\n" } else { "BEGIN;\n" });
                }
                self.put(&head)?;
            }
            ExportFormat::Xlsx => {
                if let (Sink::Excel(x), true) = (&mut self.sink, o.header) {
                    let bold = rust_xlsxwriter::Format::new().set_bold();
                    for (i, n) in self.names.iter().enumerate() {
                        x.widths[i] = x.widths[i].max(n.chars().count().min(60));
                        x.sheet
                            .write_string_with_format(0, i as u16, n, &bold)
                            .map_err(|e| tf!("Error escribiendo Excel: {}", e))?;
                    }
                    x.row = 1;
                }
            }
        }
        Ok(())
    }

    /// One field of a txt / csv file; `None` = NULL or blank, never qualified.
    fn field(&self, v: Option<&str>) -> String {
        let Some(s) = v else { return String::new() };
        match self.o.qualifier {
            Some(q) => {
                let special = s.is_empty() || s.contains([q, self.o.field_delim, '\n', '\r']);
                if self.o.qualify_all || special {
                    let q2 = q.to_string();
                    format!("{q}{}{q}", s.replace(q, &(q2.clone() + &q2)))
                } else {
                    s.to_string()
                }
            }
            // Without a qualifier a line break would start another record.
            None => s.replace("\r\n", " ").replace(['\n', '\r'], " "),
        }
    }

    fn json_value(&self, kind: ColKind, v: Option<&str>) -> String {
        let Some(s) = v else { return "null".into() };
        match kind {
            ColKind::Num if is_number(s) => {
                if self.o.blank_if_zero && styled(kind, s, self.o).is_none() { "null".into() } else { s.into() }
            }
            ColKind::Bool => if s.starts_with('t') { "true" } else { "false" }.into(),
            _ => match styled(kind, s, self.o) {
                Some(t) => serde_json::to_string(&t).unwrap_or_default(),
                None => "null".into(),
            },
        }
    }

    fn row(&mut self, cells: &[Option<String>]) -> Result<(), String> {
        let o = self.o;
        let cols = self.cols;
        let vals = || cols.iter().enumerate().map(|(i, c)| (c.kind, cells.get(i).and_then(|v| v.as_deref())));
        match self.fmt {
            ExportFormat::Txt | ExportFormat::Csv => {
                let line: Vec<String> = vals()
                    .map(|(k, v)| match v {
                        None => o.null_text.clone(),
                        Some(s) => self.field(styled(k, s, o).as_deref()),
                    })
                    .collect();
                self.put(&(line.join(&o.field_delim.to_string()) + o.record_delim.text()))?;
            }
            ExportFormat::Json => {
                let (open, sep, close, between) = match o.json_style {
                    JsonStyle::Pretty => ("\n  {\n    ", ",\n    ", "\n  }", ","),
                    JsonStyle::Compact => ("\n{", ",", "}", ","),
                    JsonStyle::Lines => ("{", ",", "}\n", ""),
                };
                let colon = if o.json_style == JsonStyle::Pretty { ": " } else { ":" };
                let parts: Vec<String> =
                    vals().zip(&self.names).map(|((k, v), n)| format!("{n}{colon}{}", self.json_value(k, v))).collect();
                let lead = if self.first { "" } else { between };
                self.put(&format!("{lead}{open}{}{close}", parts.join(sep)))?;
            }
            ExportFormat::Xml => {
                let rec = xml_name(&o.xml_record);
                let mut s = format!("\t<{rec}");
                if o.xml_attributes {
                    for ((k, v), n) in vals().zip(&self.names) {
                        if let Some(t) = v.and_then(|x| styled(k, x, o)) {
                            s.push_str(&format!(" {n}=\"{}\"", markup(&t, true)));
                        }
                    }
                    s.push_str("/>\n");
                } else {
                    s.push_str(">\n");
                    for ((k, v), n) in vals().zip(&self.names) {
                        match v.and_then(|x| styled(k, x, o)) {
                            Some(t) => s.push_str(&format!("\t\t<{n}>{}</{n}>\n", markup(&t, false))),
                            None => s.push_str(&format!("\t\t<{n}/>\n")),
                        }
                    }
                    s.push_str(&format!("\t</{rec}>\n"));
                }
                self.put(&s)?;
            }
            ExportFormat::Html => {
                let tds: String = vals()
                    .map(|(k, v)| match v {
                        None => format!("<td>{}</td>", markup(&o.null_text, false)),
                        Some(s) => format!("<td>{}</td>", markup(&styled(k, s, o).unwrap_or_default(), false)),
                    })
                    .collect();
                self.put(&format!("<tr>{tds}</tr>\n"))?;
            }
            ExportFormat::Sql => {
                let d = self.sql.dialect;
                let v: Vec<String> = vals().map(|(k, v)| sql_value(d, k, v)).collect();
                self.pending.push(format!("({})", v.join(", ")));
                // SQL Server takes up to 1000 rows per INSERT.
                if self.pending.len() >= o.rows_per_insert.clamp(1, 1000) {
                    self.flush_insert()?;
                }
            }
            ExportFormat::Xlsx => self.excel_row(cells)?,
        }
        self.first = false;
        Ok(())
    }

    fn flush_insert(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let rows = std::mem::take(&mut self.pending);
        let d = self.sql.dialect;
        let cols: Vec<String> = self.names.iter().map(|c| d.q(c)).collect();
        let over = if self.sql.identity && d == Dialect::Pg { " OVERRIDING SYSTEM VALUE" } else { "" };
        let gap = if rows.len() > 1 { "\n  " } else { " " };
        let sql =
            format!("INSERT INTO {} ({}){over} VALUES{gap}{};\n", self.sql.table, cols.join(", "), rows.join(",\n  "));
        self.put(&sql)
    }

    fn excel_row(&mut self, cells: &[Option<String>]) -> Result<(), String> {
        let Sink::Excel(x) = &mut self.sink else { return Ok(()) };
        if x.row >= 1_048_576 {
            return Err(tr("Excel admite como máximo 1.048.576 filas por hoja.").into());
        }
        let row = x.row;
        for (i, c) in self.cols.iter().enumerate() {
            let col = i as u16;
            let text = match cells.get(i).and_then(|v| v.as_deref()) {
                None => self.o.null_text.clone(),
                Some(s) => {
                    x.widths[i] = x.widths[i].max(s.chars().take(60).count());
                    // Excel keeps 15 digits: longer numbers stay as text.
                    let short = s.bytes().filter(u8::is_ascii_digit).count() <= 15;
                    if c.kind == ColKind::Num && short && is_number(s) {
                        if let Ok(n) = s.parse::<f64>() {
                            x.sheet.write_number(row, col, n).map_err(|e| tf!("Error escribiendo Excel: {}", e))?;
                            continue;
                        }
                    }
                    if self.o.excel_dates && matches!(c.kind, ColKind::Date | ColKind::DateTime) {
                        // Dates Excel cannot hold (before 1900, with zone) stay as text.
                        if let Ok(dt) = rust_xlsxwriter::ExcelDateTime::parse_from_str(s) {
                            let f = if c.kind == ColKind::Date { &x.date } else { &x.datetime };
                            if x.sheet.write_datetime_with_format(row, col, &dt, f).is_ok() {
                                continue;
                            }
                        }
                    }
                    match c.kind {
                        ColKind::Bin => binary_text(s, self.o.binary).unwrap_or_default(),
                        _ => s.to_string(),
                    }
                }
            };
            if text.is_empty() {
                continue;
            }
            let mut units = 0;
            let fits = text.char_indices().find(|(_, ch)| {
                units += ch.len_utf16();
                units > EXCEL_CELL
            });
            let text = match fits {
                Some((end, _)) => {
                    self.cut += 1;
                    &text[..end]
                }
                None => &text[..],
            };
            x.sheet.write_string(row, col, text).map_err(|e| tf!("Error escribiendo Excel: {}", e))?;
        }
        x.row += 1;
        Ok(())
    }

    /// Closes the file; returns warnings about values that could not be kept whole.
    fn finish(mut self) -> Result<Vec<String>, String> {
        let o = self.o;
        match self.fmt {
            ExportFormat::Json if o.json_style != JsonStyle::Lines => {
                self.put(if self.first { "]" } else { "\n]" })?;
            }
            ExportFormat::Xml => self.put(&format!("</{}>\n", xml_name(&o.xml_root)))?,
            ExportFormat::Html => self.put("</table>\n</body>\n</html>\n")?,
            ExportFormat::Sql => {
                self.flush_insert()?;
                if o.transaction {
                    self.put("COMMIT;\n")?;
                }
                if self.sql.identity && self.sql.dialect == Dialect::Ms {
                    let s = format!("SET IDENTITY_INSERT {} OFF;\n", self.sql.table);
                    self.put(&s)?;
                }
                if self.sql.dialect == Dialect::My {
                    let s = std::mem::take(&mut self.sql.guard.1);
                    self.put(&s)?;
                }
            }
            _ => {}
        }
        let mut warnings = Vec::new();
        if self.lost > 0 {
            warnings.push(tf!("{} carácter(es) no existen en la codificación elegida y se escribieron como «?».", self.lost));
        }
        if self.cut > 0 {
            warnings.push(tf!("{} valor(es) recortados al máximo de una celda de Excel (32.767 caracteres).", self.cut));
        }
        match self.sink {
            Sink::Text(mut out) => out.flush().map_err(|e| tf!("Error escribiendo: {}", e))?,
            Sink::Excel(mut x) => {
                for (i, w) in x.widths.iter().enumerate() {
                    let _ = x.sheet.set_column_width(i as u16, *w as f64 + 2.0);
                }
                let mut book = rust_xlsxwriter::Workbook::new();
                book.push_worksheet(x.sheet);
                book.save(&x.path).map_err(|e| tf!("No se pudo guardar {}: {}", x.path.display(), e))?;
            }
        }
        Ok(warnings)
    }
}

const HTML_STYLE: &str = "<style>\ntable{\nborder-collapse: collapse;\nwidth: 100%;\n}\nth, td{\ntext-align: left;\n\
padding: 8px;\n}\ntr:nth-child(even){\nbackground-color: #fafafa;\n}\nth{\nbackground-color: #7799AA;\ncolor: white;\n}\n</style>\n";

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

pub struct Source {
    pub table: String,
    /// Columns to export; `None` = all.
    pub columns: Option<Vec<String>>,
    pub path: PathBuf,
    pub where_clause: String,
    pub order_by: String,
}

pub struct ExportJob {
    pub sources: Vec<Source>,
    pub format: ExportFormat,
    pub opts: ExportOptions,
}

fn where_sql(s: &Source) -> String {
    match s.where_clause.trim() {
        "" => String::new(),
        w => format!(" WHERE {w}"),
    }
}

/// Exports one or several tables (or views), each to its file.
pub fn export_tables(b: &Backend, db_name: &str, job: &ExportJob, p: &Progress) -> Result<String, String> {
    log_start(job.format, p);
    let d = b.dialect();
    let mut total = 0u64;
    for s in &job.sources {
        p.check()?;
        let sql = format!("SELECT COUNT(*) FROM {}{}", d.table(db_name, &s.table), where_sql(s));
        // A table that cannot be counted reports its error when it is read.
        if let Ok((_, r)) = db::query_rows(b, Some(db_name), &sql) {
            total += r.first().and_then(|r| r.first()).and_then(|v| v.as_ref()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        }
    }
    p.total.store(total, Ordering::Relaxed);
    let mut done = 0;
    for s in &job.sources {
        p.log(tf!("[EXP] Exportando tabla [{}]", s.table));
        p.log(tf!("[EXP] Exportar a - {}", s.path.display()));
        match export_table(b, db_name, s, job, p) {
            Ok(()) => done += 1,
            Err(e) => {
                p.error(&e);
                p.check()?;
                if !job.opts.continue_on_error {
                    return Err(e);
                }
            }
        }
    }
    let rows = Progress::get(&p.written);
    if done < job.sources.len() {
        return Err(tf!("Exportadas {} de {} tabla(s); las demás fallaron (ver registro).", done, job.sources.len()));
    }
    p.log(tr("[EXP] Finalizado correctamente").into());
    Ok(match &job.sources[..] {
        [s] => tf!("Exportados {} registro(s) a {}", rows, s.path.display()),
        _ => tf!("Exportados {} registro(s) de {} tabla(s)", rows, done),
    })
}

fn log_start(fmt: ExportFormat, p: &Progress) {
    p.log(tr("[EXP] Inicio de la exportación").into());
    p.log(tf!("[EXP] Formato - {}", fmt.label()));
    p.log(tr("[EXP] Obteniendo y exportando datos...").into());
}

fn export_table(b: &Backend, db_name: &str, s: &Source, job: &ExportJob, p: &Progress) -> Result<(), String> {
    let d = b.dialect();
    let sql_file = job.format == ExportFormat::Sql;
    let design = db::fetch_table_design(b, db_name, &s.table)?;
    let mut cols = Vec::new();
    let mut reads = Vec::new();
    let mut identity = false;
    for c in &design.columns {
        if s.columns.as_ref().is_some_and(|l| !l.contains(&c.name)) {
            continue;
        }
        let ty = c.col_type.to_ascii_lowercase();
        // Computed by the server: they cannot be inserted.
        let computed = c.extra.starts_with("AS ")
            || c.extra.to_ascii_uppercase().contains(" GENERATED")
            || c.extra.starts_with("GENERATED ALWAYS")
            || (d == Dialect::Ms && (ty == "timestamp" || ty == "rowversion"));
        if sql_file && computed {
            continue;
        }
        identity |= c.extra == "auto_increment";
        let kind = kind_of(d, &c.col_type);
        reads.push(read_expr(d, &c.col_type, kind, &d.q(&c.name), job.format));
        cols.push(Column { name: c.name.clone(), kind });
    }
    if cols.is_empty() {
        return Err(tr("No hay ninguna columna elegida para exportar.").into());
    }
    let order = if !s.order_by.trim().is_empty() {
        format!(" ORDER BY {}", s.order_by.trim())
    } else {
        // By primary key: the order is stable while the table is read.
        let pk: Vec<String> = design.columns.iter().filter(|c| c.key == "PRI").map(|c| d.q(&c.name)).collect();
        if pk.is_empty() { String::new() } else { format!(" ORDER BY {}", pk.join(", ")) }
    };
    let sql = format!("SELECT {} FROM {}{}{order}", reads.join(", "), d.table(db_name, &s.table), where_sql(s));
    // Name without the database, so the script runs on any of them.
    let target = match d {
        Dialect::My => d.q(&s.table),
        Dialect::Ms => d.table("", &s.table),
        Dialect::Pg => match s.table.split_once('.') {
            Some((a, t)) => format!("{}.{}", d.q(a), d.q(t)),
            None => d.q(&s.table),
        },
    };
    let sql_target = SqlTarget {
        dialect: d,
        table: target,
        identity,
        comment: format!("-- {}\n", one_line(&tf!("Registros de {} · navicraft", s.table))),
        guard: db::session_guard(job.opts.sql_mode, job.opts.utc, false),
    };
    let sheet = s.table.rsplit('.').next().unwrap_or(&s.table);
    // The file is created with the first row (or an empty result), so a query
    // that fails does not wipe the file of a previous export.
    let mut target = Some(sql_target);
    let mut writer: Option<Writer> = None;
    let cols = &cols;
    let mut open = || Writer::create(&s.path, job.format, &job.opts, cols, sheet, target.take().expect("one writer"));
    db::stream_rows(b, db_name, &sql, !order.is_empty(), sql_file && job.opts.utc, &mut |r| {
        if writer.is_none() {
            writer = Some(open()?);
        }
        if let Some(w) = writer.as_mut() {
            w.row(&r)?;
        }
        p.row()
    })?;
    let w = match writer {
        Some(w) => w,
        None => open()?,
    };
    for m in w.finish()? {
        p.log(format!("  {m}"));
    }
    Ok(())
}

pub fn one_line(s: &str) -> String {
    s.replace(['\n', '\r'], " ")
}

/// Rows of a query result, as shown.
pub type LoadedRows = (Vec<String>, Vec<Vec<Option<String>>>);

/// Writes rows already loaded (a query result) to the file of the only source.
pub fn export_loaded(d: Dialect, data: &LoadedRows, job: &ExportJob, p: &Progress) -> Result<String, String> {
    let (names, rows) = data;
    let Some(s) = job.sources.first() else { return Err(tr("No hay ninguna columna elegida para exportar.").into()) };
    log_start(job.format, p);
    p.log(tf!("[EXP] Exportar a - {}", s.path.display()));
    p.total.store(rows.len() as u64, Ordering::Relaxed);
    let picked: Vec<usize> =
        (0..names.len()).filter(|&i| s.columns.as_ref().map_or(true, |l| l.contains(&names[i]))).collect();
    if picked.is_empty() {
        return Err(tr("No hay ninguna columna elegida para exportar.").into());
    }
    let kinds = guess_kinds(names.len(), rows);
    let cols: Vec<Column> = picked.iter().map(|&i| Column { name: names[i].clone(), kind: kinds[i] }).collect();
    // The rows were read in the time zone of the connection: they are not UTC.
    let guard = db::session_guard(job.opts.sql_mode, false, false);
    let target = SqlTarget { dialect: d, table: d.q(&s.table), identity: false, comment: String::new(), guard };
    let run = || -> Result<(), String> {
        let mut w = Writer::create(&s.path, job.format, &job.opts, &cols, &s.table, target)?;
        for r in rows {
            let cells: Vec<Option<String>> = picked.iter().map(|&i| r.get(i).cloned().flatten()).collect();
            w.row(&cells)?;
            p.row()?;
        }
        for m in w.finish()? {
            p.log(format!("  {m}"));
        }
        Ok(())
    };
    if let Err(e) = run() {
        p.error(&e);
        return Err(e);
    }
    p.log(tr("[EXP] Finalizado correctamente").into());
    Ok(tf!("Exportados {} registro(s) a {}", rows.len(), s.path.display()))
}

// ---------------------------------------------------------------------------
// Saved profiles
// ---------------------------------------------------------------------------

/// Format and options saved under a name.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub format: ExportFormat,
    pub opts: ExportOptions,
}

pub type Profiles = std::collections::BTreeMap<String, Profile>;

fn profiles_path() -> PathBuf {
    crate::settings::app_dir().join("export_profiles.json")
}

pub fn load_profiles() -> Profiles {
    std::fs::read_to_string(profiles_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_profiles(p: &Profiles) -> Result<(), String> {
    let path = profiles_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| tf!("No se pudo guardar el perfil: {}", e))
}

/// Opens a file or folder with the program the system has for it.
pub fn open_external(path: &Path) {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let path = path.to_path_buf();
    // Waited for on its own thread: it may last as long as the program.
    std::thread::spawn(move || {
        let _ = std::process::Command::new(program).arg(path).status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> LoadedRows {
        let row = |a: &str, b: &str, c: Option<&str>| vec![Some(a.to_string()), Some(b.to_string()), c.map(str::to_string)];
        (
            vec!["id".into(), "tipo".into(), "corto".into()],
            vec![row("1", "Validos", None), row("2", "Blancos", Some("blancos"))],
        )
    }

    fn export(data: &LoadedRows, format: ExportFormat, opts: ExportOptions) -> Vec<u8> {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("navicraft_export_{}_{n}.{}", std::process::id(), format.ext()));
        let source = Source {
            table: "t".into(),
            columns: None,
            path: path.clone(),
            where_clause: String::new(),
            order_by: String::new(),
        };
        export_loaded(Dialect::My, data, &ExportJob { sources: vec![source], format, opts }, &Progress::default()).unwrap();
        let out = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        out
    }

    fn text(data: &LoadedRows, format: ExportFormat, opts: ExportOptions) -> String {
        String::from_utf8(export(data, format, opts)).unwrap()
    }

    #[test]
    fn formats() {
        let d = ExportOptions::default;
        let s = sample();
        assert_eq!(text(&s, ExportFormat::Csv, d()), "\"id\",\"tipo\",\"corto\"\n\"1\",\"Validos\",\n\"2\",\"Blancos\",\"blancos\"\n");
        assert_eq!(
            text(&s, ExportFormat::Txt, ExportOptions { field_delim: '\t', qualify_all: false, record_delim: RecordDelim::CrLf, ..d() }),
            "id\ttipo\tcorto\r\n1\tValidos\t\r\n2\tBlancos\tblancos\r\n"
        );
        assert_eq!(
            text(&s, ExportFormat::Json, d()),
            "[\n  {\n    \"id\": 1,\n    \"tipo\": \"Validos\",\n    \"corto\": null\n  },\n  {\n    \"id\": 2,\n    \"tipo\": \"Blancos\",\n    \"corto\": \"blancos\"\n  }\n]"
        );
        assert_eq!(
            text(&s, ExportFormat::Xml, d()),
            "<?xml version=\"1.0\" standalone=\"yes\"?>\n<RECORDS>\n\t<RECORD>\n\t\t<id>1</id>\n\t\t<tipo>Validos</tipo>\n\t\t<corto/>\n\t</RECORD>\n\
             \t<RECORD>\n\t\t<id>2</id>\n\t\t<tipo>Blancos</tipo>\n\t\t<corto>blancos</corto>\n\t</RECORD>\n</RECORDS>\n"
        );
        assert!(text(&s, ExportFormat::Html, d()).ends_with(
            "<tr><th>id</th><th>tipo</th><th>corto</th></tr>\n<tr><td>1</td><td>Validos</td><td></td></tr>\n\
             <tr><td>2</td><td>Blancos</td><td>blancos</td></tr>\n</table>\n</body>\n</html>\n"
        ));
        assert_eq!(
            text(&s, ExportFormat::Sql, d()),
            "SET NAMES utf8mb4;\nBEGIN;\nINSERT INTO `t` (`id`, `tipo`, `corto`) VALUES (1, 'Validos', NULL);\n\
             INSERT INTO `t` (`id`, `tipo`, `corto`) VALUES (2, 'Blancos', 'blancos');\nCOMMIT;\n"
        );
    }

    #[test]
    fn empty_result_is_valid() {
        let s = (vec!["a".to_string()], vec![]);
        assert_eq!(text(&s, ExportFormat::Json, ExportOptions::default()), "[]");
    }

    #[test]
    fn hostile_text() {
        let s = (vec!["1 col".to_string()], vec![vec![Some("a\0<b>\"\r\nñ".to_string())]]);
        let d = ExportOptions::default;
        assert!(text(&s, ExportFormat::Xml, d()).contains("<_1_col>a&lt;b&gt;\"&#13;\nñ</_1_col>"));
        let j: serde_json::Value = serde_json::from_str(&text(&s, ExportFormat::Json, d())).unwrap();
        assert_eq!(j[0]["1 col"], "a\0<b>\"\r\nñ");
        assert!(text(&s, ExportFormat::Csv, d()).contains("\"a\0<b>\"\"\r\nñ\""));
        assert!(text(&s, ExportFormat::Sql, d()).contains(r#"'a\0<b>"\r\nñ'"#));
    }

    #[test]
    fn excel_reads_back() {
        use calamine::Reader;
        let long = "x".repeat(40_000);
        let s = (
            vec!["n".to_string(), "codigo".to_string(), "f".to_string()],
            vec![
                vec![Some("12.5".into()), Some("007".into()), Some("2026-12-26".into())],
                vec![Some("3".into()), Some(long), None],
            ],
        );
        let bytes = export(&s, ExportFormat::Xlsx, ExportOptions::default());
        let mut wb: calamine::Xlsx<_> = calamine::open_workbook_from_rs(std::io::Cursor::new(bytes)).unwrap();
        let r = wb.worksheet_range("t").unwrap();
        assert_eq!(r.get_value((1, 0)), Some(&calamine::Data::Float(12.5)));
        assert_eq!(r.get_value((1, 1)), Some(&calamine::Data::String("007".into())));
        assert!(matches!(r.get_value((1, 2)), Some(calamine::Data::DateTime(_))));
        assert_eq!(r.get_value((2, 1)).unwrap().to_string().len(), EXCEL_CELL);
    }

    #[test]
    fn data_format() {
        let o = ExportOptions {
            date_order: DateOrder::Dmy,
            date_delim: "/".into(),
            time_delim: ".".into(),
            zero_pad_dates: false,
            decimal: ",".into(),
            blank_if_zero: true,
            ..Default::default()
        };
        assert_eq!(styled(ColKind::DateTime, "2026-02-01 03:04:05+03:00", &o).unwrap(), "1/2/2026 03.04.05+03:00");
        assert_eq!(styled(ColKind::Num, "10.5", &o).unwrap(), "10,5");
        assert_eq!(styled(ColKind::Num, "0.00", &o), None);
        assert_eq!(styled(ColKind::Text, "0", &o).unwrap(), "0");
        assert_eq!(styled(ColKind::Bin, "00FF10", &o).unwrap(), "AP8Q");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn encodings() {
        let mut out = Vec::new();
        assert_eq!(Encoding::Windows1252.encode("ñ€ﬁ", &mut out), 1);
        assert_eq!(out, [0xF1, 0x80, b'?']);
        out.clear();
        Encoding::Utf16Le.encode("ñ", &mut out);
        assert_eq!(out, [0xF1, 0x00]);
    }

    #[test]
    fn kinds_and_numbers() {
        assert_eq!(kind_of(Dialect::My, "int(11) unsigned"), ColKind::Num);
        assert_eq!(kind_of(Dialect::My, "timestamp"), ColKind::DateTime);
        assert_eq!(kind_of(Dialect::Ms, "timestamp"), ColKind::Bin);
        assert_eq!(kind_of(Dialect::Pg, "timestamp without time zone"), ColKind::DateTime);
        assert_eq!(kind_of(Dialect::Pg, "integer[]"), ColKind::Text);
        assert_eq!(kind_of(Dialect::Pg, "double precision"), ColKind::Num);
        assert!(is_number("-0.5") && is_number("12345678901234567890123"));
        assert!(!is_number("007") && !is_number("NaN") && !is_number(" 1") && !is_number("1\n"));
    }

    #[test]
    fn paths() {
        let o = ExportOptions::default();
        assert_eq!(final_path("/tmp/a", ExportFormat::Csv, &o), PathBuf::from("/tmp/a.csv"));
        assert_eq!(final_path("/tmp/a.HTM", ExportFormat::Html, &o), PathBuf::from("/tmp/a.HTM"));
        assert_eq!(final_path("/tmp/ventas.2026", ExportFormat::Json, &o), PathBuf::from("/tmp/ventas.2026.json"));
    }

    /// Dump and exports against a real server, checked with its own client:
    /// `NAVICRAFT_TEST_MY=host:port:user:password cargo test my_export_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn my_export_live() {
        let Ok(spec) = std::env::var("NAVICRAFT_TEST_MY") else { return };
        let mut it = spec.splitn(4, ':');
        let (host, port, user, pass) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let cfg = crate::models::ConnectionConfig {
            engine: crate::models::DbEngine::MySql,
            host: host.into(),
            port: port.parse().unwrap(),
            username: user.into(),
            password: pass.into(),
            ..Default::default()
        };
        let (conn, _) = db::connect_and_list_databases(&cfg).expect("connect");
        let b = &conn.pool;
        for d in ["navi_src", "navi_dst"] {
            db::run_statements(b, None, &[format!("DROP DATABASE IF EXISTS {d}"), format!("CREATE DATABASE {d} CHARACTER SET utf8mb4")]).unwrap();
        }
        let long_blob = "AB".repeat(100);
        let setup = [
            "CREATE TABLE ocr (id int(5) unsigned zerofill AUTO_INCREMENT PRIMARY KEY, contenido longtext, foto blob, f datetime, d decimal(10,2), \
             b bit(3), codigo varchar(10), doble decimal(10,2) GENERATED ALWAYS AS (d * 2) STORED, viejo varchar(20) CHARACTER SET latin1)"
                .to_string(),
            format!("INSERT INTO ocr (contenido, foto, f, d, b, codigo, viejo) VALUES \
             (CONCAT('An\u{fb01}teatro Argen', CHAR(0), 'na\\r\\n\\'q\\' \\\\ ', CHAR(26), '😀'), 0x{long_blob}, '2026-12-26 10:20:30', -1.50, b'101', '007', 'ñandú'), \
             (NULL, '', NULL, 0, NULL, '', NULL)"),
            "CREATE VIEW vista AS SELECT id, contenido FROM ocr".to_string(),
        ];
        db::run_statements(b, Some("navi_src"), &setup).unwrap();
        let sum = "SELECT id, HEX(contenido), HEX(foto), f, d, b+0, codigo, doble, HEX(viejo) FROM ocr ORDER BY id";
        let before = db::query_rows(b, Some("navi_src"), sum).unwrap().1;
        let dir = std::env::temp_dir().join(format!("navicraft_live_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The client is told another character set: the file has to declare its own.
        let load = |file: &Path| {
            let out = std::process::Command::new("mariadb")
                .args(["--no-defaults", "--default-character-set=latin1", "-h", host, "-P", port, "-u", user, &format!("-p{pass}"), "navi_dst"])
                .stdin(File::open(file).unwrap())
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let file = dir.join("dump.sql");
        let p = Progress::default();
        let src = db::DumpSource { server: "a */ b".into(), host: host.into(), version: conn.server_version.clone() };
        db::dump_sql(b, "navi_src", Some(&["ocr".to_string()]), true, &file, &src, &Default::default(), &p).unwrap();
        println!("{}\n{:#?}", std::fs::read_to_string(&file).unwrap(), p.log.lock().unwrap());
        load(&file);
        assert_eq!(db::query_rows(b, Some("navi_dst"), sum).unwrap().1, before);
        let r = db::execute_sql(b, Some("navi_dst"), &std::fs::read_to_string(&file).unwrap());
        assert!(!r.is_error, "{}", r.message);
        assert_eq!(db::query_rows(b, Some("navi_dst"), sum).unwrap().1, before);

        for format in ExportFormat::ALL {
            let source = |t: &str| Source {
                table: t.into(),
                columns: None,
                path: dir.join(format!("{t}.{}", format.ext())),
                where_clause: String::new(),
                order_by: String::new(),
            };
            let job = ExportJob {
                sources: vec![source("no_existe"), source("ocr"), source("vista")],
                format,
                opts: ExportOptions::default(),
            };
            let p = Progress::default();
            assert!(export_tables(b, "navi_src", &job, &p).is_err());
            assert_eq!((Progress::get(&p.errors), Progress::get(&p.written)), (1, 4));
            assert!(!job.sources[0].path.exists());
            if !matches!(format, ExportFormat::Xlsx) {
                println!("--- {format:?}\n{}", std::fs::read_to_string(&job.sources[1].path).unwrap());
            }
        }
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("ocr.json")).unwrap()).unwrap();
        assert_eq!(j[0]["foto"], base64(&[0xAB; 100]));
        db::run_statements(b, Some("navi_dst"), &["DELETE FROM ocr".into()]).unwrap();
        load(&dir.join("ocr.sql"));
        assert_eq!(db::query_rows(b, Some("navi_dst"), sum).unwrap().1, before);

        // Stopping a long result does not wait for the rest of it.
        let t = Instant::now();
        let e = db::stream_rows(b, "navi_src", "SELECT REPEAT('x', 1000) FROM seq_1_to_20000000", false, false, &mut |_| Err("stop".into()));
        assert_eq!(e, Err("stop".into()));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
        db::run_statements(b, None, &["DROP DATABASE navi_src".into(), "DROP DATABASE navi_dst".into()]).unwrap();
    }

    /// Exports of the other engines, tables and views, reloading the .sql:
    /// `NAVICRAFT_TEST_PG=...` / `NAVICRAFT_TEST_MSSQL=host:port:user:password cargo test other_engines_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn other_engines_live() {
        use crate::models::DbEngine;
        for (var, engine) in [("NAVICRAFT_TEST_PG", DbEngine::Postgres), ("NAVICRAFT_TEST_MSSQL", DbEngine::SqlServer)] {
            let Ok(spec) = std::env::var(var) else { continue };
            let mut it = spec.splitn(4, ':');
            let (host, port, user, pass) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
            let cfg = crate::models::ConnectionConfig {
                engine,
                host: host.into(),
                port: port.parse().unwrap(),
                username: user.into(),
                password: pass.into(),
                initial_db: if engine == DbEngine::Postgres { "postgres".into() } else { String::new() },
                ..Default::default()
            };
            let (conn, _) = db::connect_and_list_databases(&cfg).expect("connect");
            let b = &conn.pool;
            let _ = db::run_statements(b, None, &["DROP DATABASE IF EXISTS navi_exp".into()]);
            db::run_statements(b, None, &["CREATE DATABASE navi_exp".into()]).unwrap();
            let setup: &[&str] = if engine == DbEngine::Postgres {
                &[
                    "CREATE SCHEMA ventas",
                    "CREATE TABLE ventas.t (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, n numeric(10,2), ok boolean, f timestamp, foto bytea, tx text, doble int GENERATED ALWAYS AS (1 + 1) STORED)",
                    "INSERT INTO ventas.t (n, ok, f, foto, tx) SELECT 1.5, true, '2026-12-26 10:20:30', '\\x00ff10', 'ñ''q' FROM generate_series(1, 2500)",
                    "INSERT INTO ventas.t (n) VALUES (NULL)",
                    "CREATE VIEW ventas.v AS SELECT id, n, foto FROM ventas.t",
                ]
            } else {
                &[
                    "CREATE SCHEMA ventas",
                    "CREATE TABLE ventas.t (id int IDENTITY PRIMARY KEY, n decimal(10,2), ok bit, f datetime, foto varbinary(max), tx nvarchar(max), doble AS (id * 2), rv rowversion)",
                    "INSERT INTO ventas.t (n, ok, f, foto, tx) SELECT TOP 2500 1.5, 1, '2026-12-26T10:20:30', 0x00FF10, N'ñ''q' FROM sys.all_columns a CROSS JOIN sys.all_columns b",
                    "INSERT INTO ventas.t (n) VALUES (NULL)",
                    "CREATE VIEW ventas.v AS SELECT id, n, foto FROM ventas.t",
                ]
            };
            for s in setup {
                db::run_statements(b, Some("navi_exp"), &[s.to_string()]).unwrap();
            }
            let sum = "SELECT id, n, ok, f, foto, tx FROM ventas.t ORDER BY id";
            let before = db::query_rows(b, Some("navi_exp"), sum).unwrap().1;
            let dir = std::env::temp_dir().join(format!("navicraft_live2_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            for format in ExportFormat::ALL {
                let source = |t: &str| Source {
                    table: t.into(),
                    columns: None,
                    path: dir.join(format!("{t}.{}", format.ext())),
                    where_clause: String::new(),
                    order_by: String::new(),
                };
                let job = ExportJob {
                    sources: vec![source("ventas.t"), source("ventas.v")],
                    format,
                    opts: ExportOptions { rows_per_insert: 500, ..Default::default() },
                };
                let p = Progress::default();
                let r = export_tables(b, "navi_exp", &job, &p);
                assert!(r.is_ok(), "{engine:?} {format:?} {:#?}", p.log.lock().unwrap());
                assert_eq!(Progress::get(&p.written), 5002);
                if format != ExportFormat::Xlsx {
                    let text = std::fs::read_to_string(&job.sources[0].path).unwrap();
                    println!("--- {engine:?} {format:?}\n{}", text.chars().take(420).collect::<String>());
                }
            }
            db::run_statements(b, Some("navi_exp"), &["DELETE FROM ventas.t".into()]).unwrap();
            let r = db::execute_sql(b, Some("navi_exp"), &std::fs::read_to_string(dir.join("ventas.t.sql")).unwrap());
            assert!(!r.is_error, "{}", r.message);
            assert_eq!(db::query_rows(b, Some("navi_exp"), sum).unwrap().1, before);
            let _ = std::fs::remove_dir_all(&dir);
            db::forget_db(b, "navi_exp");
            let _ = db::run_statements(b, None, &["DROP DATABASE navi_exp".into()]);
        }
    }

    /// Extras of a dump, loaded on a session set up to break the plain one
    /// (same variable as `my_export_live`).
    #[test]
    #[ignore]
    fn my_dump_options_live() {
        let Ok(spec) = std::env::var("NAVICRAFT_TEST_MY") else { return };
        let mut it = spec.splitn(4, ':');
        let (host, port, user, pass) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let cfg = crate::models::ConnectionConfig {
            engine: crate::models::DbEngine::MySql,
            host: host.into(),
            port: port.parse().unwrap(),
            username: user.into(),
            password: pass.into(),
            ..Default::default()
        };
        let (conn, _) = db::connect_and_list_databases(&cfg).expect("connect");
        let b = &conn.pool;
        for d in ["navi_osrc", "navi_odst"] {
            db::run_statements(b, None, &[format!("DROP DATABASE IF EXISTS {d}"), format!("CREATE DATABASE {d} CHARACTER SET utf8mb4")]).unwrap();
        }
        let mut s = db::Session::open(b, Some("navi_osrc")).unwrap();
        for q in [
            "SET sql_mode='NO_AUTO_VALUE_ON_ZERO'",
            "CREATE TABLE t (id int AUTO_INCREMENT PRIMARY KEY, ts timestamp NULL, f datetime, x text) COLLATE utf8mb4_uca1400_ai_ci",
            "INSERT INTO t VALUES (0, '2026-12-26 10:00:00', '0000-00-00', CONCAT('a', CHAR(0), 'b\\n\\'c\\\\')), (1, NULL, NULL, NULL), (2, NULL, NULL, 'z')",
        ] {
            s.exec(q).unwrap();
        }
        let sum = "SELECT id, UNIX_TIMESTAMP(ts), f, HEX(x) FROM t ORDER BY id";
        let rows = |d: &str| db::query_rows(b, Some(d), sum).unwrap().1;
        let dir = std::env::temp_dir().join(format!("navicraft_live3_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let load = |file: &Path| {
            let init = "SET sql_mode='NO_BACKSLASH_ESCAPES,STRICT_TRANS_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE', time_zone='-07:00'";
            std::process::Command::new("mariadb")
                .args(["--no-defaults", "-h", host, "-P", port, "-u", user, &format!("-p{pass}"), &format!("--init-command={init}"), "navi_odst"])
                .stdin(File::open(file).unwrap())
                .output()
                .unwrap()
                .status
                .success()
        };
        let dump = |name: &str, opts: db::DumpOptions| {
            let file = dir.join(name);
            db::dump_sql(b, "navi_osrc", Some(&["t".to_string()]), true, &file, &Default::default(), &opts, &Progress::default()).unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            (file, text)
        };
        let (plain, text) = dump("plain.sql", Default::default());
        assert!(!text.contains("@OLD_") && text.contains("DROP TABLE") && text.contains("uca1400"));
        assert_eq!(text.matches("INSERT INTO").count(), 3);
        assert!(!load(&plain));

        let mut all = db::DumpOptions { portable_collations: true, no_unique_checks: true, multi_rows: true, ..Default::default() };
        all.check_recommended();
        let (full, text) = dump("full.sql", all.clone());
        println!("{text}");
        assert_eq!(text.matches("INSERT INTO").count(), 1);
        assert!(!text.contains("uca1400"));
        assert!(load(&full));
        assert_eq!(rows("navi_odst"), rows("navi_osrc"));

        // Existing tables, and what they hold, survive.
        db::run_statements(b, Some("navi_odst"), &["DELETE FROM t".into(), "INSERT INTO t (id) VALUES (99)".into()]).unwrap();
        let (keep, _) = dump("keep.sql", db::DumpOptions { keep_tables: true, ..all });
        assert!(load(&keep));
        assert_eq!(rows("navi_odst").len(), 4);

        // The .sql of the export wizard.
        db::run_statements(b, Some("navi_odst"), &["DELETE FROM t".into()]).unwrap();
        let path = dir.join("wizard.sql");
        let source = Source { table: "t".into(), columns: None, path: path.clone(), where_clause: String::new(), order_by: String::new() };
        let opts = ExportOptions { sql_mode: true, utc: true, ..Default::default() };
        export_tables(b, "navi_osrc", &ExportJob { sources: vec![source], format: ExportFormat::Sql, opts }, &Progress::default()).unwrap();
        assert!(load(&path));
        assert_eq!(rows("navi_odst"), rows("navi_osrc"));
        let _ = std::fs::remove_dir_all(&dir);
        db::run_statements(b, None, &["DROP DATABASE navi_osrc".into(), "DROP DATABASE navi_odst".into()]).unwrap();
    }
}
