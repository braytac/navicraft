//! Reading table data from plain text (txt), CSV and Excel (xlsx).

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileFormat {
    Txt,
    Csv,
    Xlsx,
}

impl FileFormat {
    pub const ALL: [FileFormat; 3] = [FileFormat::Txt, FileFormat::Csv, FileFormat::Xlsx];

    pub fn label(self) -> &'static str {
        match self {
            FileFormat::Txt => tr("Archivo de texto (*.txt)"),
            FileFormat::Csv => tr("Archivo CSV (*.csv)"),
            FileFormat::Xlsx => tr("Archivo Excel (*.xlsx)"),
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            FileFormat::Txt => "txt",
            FileFormat::Csv => "csv",
            FileFormat::Xlsx => "xlsx",
        }
    }
    pub fn default_delimiter(self) -> char {
        match self {
            FileFormat::Txt => '\t',
            _ => ',',
        }
    }
    pub fn from_path(p: &str) -> Option<FileFormat> {
        let l = p.to_ascii_lowercase();
        if l.ends_with(".xlsx") || l.ends_with(".xls") || l.ends_with(".ods") {
            Some(FileFormat::Xlsx)
        } else if l.ends_with(".csv") {
            Some(FileFormat::Csv)
        } else if l.ends_with(".txt") || l.ends_with(".tsv") {
            Some(FileFormat::Txt)
        } else {
            None
        }
    }
}

/// Delimiters offered in the wizards.
pub const DELIMITERS: [(char, &str); 5] = [
    ('\t', crate::i18n::n_("Tabulación")),
    (',', crate::i18n::n_("Coma (,)")),
    (';', crate::i18n::n_("Punto y coma (;)")),
    ('|', crate::i18n::n_("Barra vertical (|)")),
    (' ', crate::i18n::n_("Espacio")),
];

#[derive(Clone)]
pub struct ReadOptions {
    pub delimiter: char,
    pub quote: bool,
    pub header: bool,
    pub sheet: String,
}

/// Parsed file: headers (generated when the file has none) and rows.
pub struct FileTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

pub fn parse_delimited(text: &str, delim: char, quote: bool) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_q = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_q {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_q = false;
                }
            } else {
                field.push(c);
            }
        } else if quote && c == '"' && field.is_empty() {
            in_q = true;
        } else if c == delim {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            if !(row.len() == 1 && row[0].is_empty()) {
                out.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        out.push(row);
    }
    out
}

pub fn sheet_names(path: &Path) -> Result<Vec<String>, String> {
    use calamine::Reader;
    let wb = calamine::open_workbook_auto(path).map_err(|e| tf!("No se pudo abrir el libro: {}", e))?;
    Ok(wb.sheet_names().to_vec())
}

fn days_to_date(days: i64) -> (i64, u32, u32) {
    // civil date from days since 1970-01-01
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn excel_serial_to_text(v: f64) -> String {
    let days = v.floor() as i64;
    let secs = ((v - v.floor()) * 86_400.0).round() as i64;
    let (y, m, d) = days_to_date(days - 25_569);
    if secs == 0 {
        format!("{y:04}-{m:02}-{d:02}")
    } else if days == 0 {
        format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
            secs / 3600,
            secs / 60 % 60,
            secs % 60
        )
    }
}

fn cell_text(c: &calamine::Data) -> String {
    use calamine::Data;
    match c {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{}", *f as i64)
            } else {
                f.to_string()
            }
        }
        Data::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        Data::DateTime(dt) => excel_serial_to_text(dt.as_f64()),
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.replace('T', " "),
        Data::Error(e) => format!("#{e:?}"),
    }
}

pub fn read_file(path: &Path, fmt: FileFormat, opt: &ReadOptions) -> Result<FileTable, String> {
    let mut grid: Vec<Vec<String>> = match fmt {
        FileFormat::Xlsx => {
            use calamine::Reader;
            let mut wb = calamine::open_workbook_auto(path)
                .map_err(|e| tf!("No se pudo abrir el libro: {}", e))?;
            let sheet = if opt.sheet.is_empty() {
                wb.sheet_names().first().cloned().unwrap_or_default()
            } else {
                opt.sheet.clone()
            };
            let range = wb
                .worksheet_range(&sheet)
                .map_err(|e| tf!("No se pudo leer la hoja \"{}\": {}", sheet, e))?;
            range.rows().map(|r| r.iter().map(cell_text).collect()).collect()
        }
        _ => {
            let bytes = std::fs::read(path).map_err(|e| tf!("No se pudo leer {}: {}", path.display(), e))?;
            let text = match String::from_utf8(bytes) {
                Ok(s) => s,
                // fallback: Latin-1
                Err(e) => e.into_bytes().iter().map(|b| *b as char).collect(),
            };
            parse_delimited(&text, opt.delimiter, opt.quote)
        }
    };
    let width = grid.iter().map(|r| r.len()).max().unwrap_or(0);
    for r in grid.iter_mut() {
        r.resize(width, String::new());
    }
    let headers = if opt.header && !grid.is_empty() {
        let h = grid.remove(0);
        h.into_iter()
            .enumerate()
            .map(|(i, s)| if s.trim().is_empty() { format!("columna{}", i + 1) } else { s.trim().to_string() })
            .collect()
    } else {
        (1..=width).map(|i| format!("columna{i}")).collect()
    };
    Ok(FileTable { headers, rows: grid })
}
