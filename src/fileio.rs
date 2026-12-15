//! Reading and writing table data as plain text (txt), CSV and Excel (xlsx).

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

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

/// Streaming writer for exported rows.
pub enum TableWriter {
    Text {
        out: BufWriter<File>,
        delim: char,
        quote: bool,
    },
    Xlsx {
        book: rust_xlsxwriter::Workbook,
        sheet: rust_xlsxwriter::Worksheet,
        row: u32,
        path: PathBuf,
        widths: Vec<usize>,
    },
}

fn needs_quotes(s: &str, delim: char) -> bool {
    s.contains(delim) || s.contains('"') || s.contains('\n') || s.contains('\r')
}

fn looks_numeric(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t.len() > 15 || t != s {
        return None;
    }
    let digits = t.trim_start_matches('-');
    if digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.") {
        return None;
    }
    if !t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
        return None;
    }
    t.parse::<f64>().ok()
}

impl TableWriter {
    pub fn create(path: &Path, fmt: FileFormat, delim: char, quote: bool, sheet_name: &str) -> Result<Self, String> {
        match fmt {
            FileFormat::Xlsx => {
                let mut sheet = rust_xlsxwriter::Worksheet::new();
                let name: String = sheet_name
                    .chars()
                    .filter(|c| !"[]:*?/\\".contains(*c))
                    .take(31)
                    .collect();
                if !name.is_empty() {
                    let _ = sheet.set_name(&name);
                }
                Ok(TableWriter::Xlsx {
                    book: rust_xlsxwriter::Workbook::new(),
                    sheet,
                    row: 0,
                    path: path.to_path_buf(),
                    widths: Vec::new(),
                })
            }
            _ => {
                let f = File::create(path).map_err(|e| tf!("No se pudo crear {}: {}", path.display(), e))?;
                Ok(TableWriter::Text {
                    out: BufWriter::new(f),
                    delim,
                    quote,
                })
            }
        }
    }

    pub fn write_row(&mut self, cells: &[Option<String>], header: bool, null_text: &str) -> Result<(), String> {
        match self {
            TableWriter::Text { out, delim, quote } => {
                let parts: Vec<String> = cells
                    .iter()
                    .map(|c| {
                        let s = c.as_deref().unwrap_or(null_text);
                        if *quote && needs_quotes(s, *delim) {
                            format!("\"{}\"", s.replace('"', "\"\""))
                        } else if !*quote {
                            s.replace(['\n', '\r'], " ")
                        } else {
                            s.to_string()
                        }
                    })
                    .collect();
                writeln!(out, "{}", parts.join(&delim.to_string()))
                    .map_err(|e| tf!("Error escribiendo: {}", e))
            }
            TableWriter::Xlsx { sheet, row, widths, .. } => {
                if *row >= 1_048_576 {
                    return Err(tr("Excel admite como máximo 1.048.576 filas por hoja.").into());
                }
                let bold = rust_xlsxwriter::Format::new().set_bold();
                for (i, c) in cells.iter().enumerate() {
                    let col = i as u16;
                    let s = c.as_deref().unwrap_or(null_text);
                    if widths.len() <= i {
                        widths.resize(i + 1, 6);
                    }
                    widths[i] = widths[i].max(s.chars().count().min(60));
                    let r = if header {
                        sheet.write_string_with_format(*row, col, s, &bold).map(|_| ())
                    } else if let (Some(n), Some(_)) = (looks_numeric(s), c.as_ref()) {
                        sheet.write_number(*row, col, n).map(|_| ())
                    } else if !s.is_empty() {
                        sheet.write_string(*row, col, s).map(|_| ())
                    } else {
                        Ok(())
                    };
                    r.map_err(|e| tf!("Error escribiendo Excel: {}", e))?;
                }
                *row += 1;
                Ok(())
            }
        }
    }

    pub fn finish(self) -> Result<(), String> {
        match self {
            TableWriter::Text { mut out, .. } => out.flush().map_err(|e| tf!("Error escribiendo: {}", e)),
            TableWriter::Xlsx {
                mut book,
                mut sheet,
                path,
                widths,
                ..
            } => {
                for (i, w) in widths.iter().enumerate() {
                    let _ = sheet.set_column_width(i as u16, (*w as f64 + 2.0).min(62.0));
                }
                book.push_worksheet(sheet);
                book.save(&path).map_err(|e| tf!("No se pudo guardar {}: {}", path.display(), e))
            }
        }
    }
}
