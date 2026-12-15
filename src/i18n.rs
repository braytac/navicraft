//! Interface language.
//!
//! Texts are written in Spanish in the code and wrapped in [`tr`] (or
//! [`tf!`](crate::tf) when they carry values). Every other language is one
//! catalog in `locales/`, embedded in the binary: pairs of lines, the
//! Spanish text and below it, after `> `, its translation. A text missing
//! from a catalog is shown in Spanish.
//!
//! Only the interface is translated: messages from database servers, SSH
//! or the system are shown exactly as they arrive.
//!
//! To add a language: a new `locales/xx.txt`, a variant in [`Lang`] and
//! its entry in [`Lang::ALL`] and [`catalog_text`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Es, Lang::En];

    /// Code saved in the settings and given to `--lang`.
    pub fn code(self) -> &'static str {
        match self {
            Lang::Es => "es",
            Lang::En => "en",
        }
    }

    /// Name of the language in itself, for the language selector.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::Es => "Español",
            Lang::En => "English",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        let c = code.trim().to_ascii_lowercase();
        let primary = c.split(['_', '-', '.', '@']).next().unwrap_or("");
        Lang::ALL.into_iter().find(|l| l.code() == primary)
    }
}

/// Catalog file of a language (Spanish is the source and has none).
fn catalog_text(lang: Lang) -> Option<&'static str> {
    match lang {
        Lang::Es => None,
        Lang::En => Some(include_str!("../locales/en.txt")),
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn lang() -> Lang {
    Lang::ALL[CURRENT.load(Ordering::Relaxed) as usize % Lang::ALL.len()]
}

pub fn set_lang(lang: Lang) {
    let i = Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0);
    CURRENT.store(i as u8, Ordering::Relaxed);
}

/// Language from a setting: "es", "en", or "auto" / empty for the system's.
pub fn resolve(setting: &str) -> Lang {
    Lang::from_code(setting).unwrap_or_else(system_lang)
}

/// Language of the operating system: Spanish when the system is in
/// Spanish, English otherwise.
pub fn system_lang() -> Lang {
    match system_locale().as_deref().and_then(Lang::from_code) {
        Some(l) => l,
        None => Lang::En,
    }
}

/// Locale name of the system ("es_AR.UTF-8", "en-US"...), if it can be read.
fn system_locale() -> Option<String> {
    // POSIX variables, in their order of precedence (also on macOS when set).
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim();
            if !v.is_empty() && v != "C" && v != "POSIX" && !v.starts_with("C.") {
                return Some(v.to_string());
            }
        }
    }
    if let Ok(v) = std::env::var("LANGUAGE") {
        if let Some(first) = v.split(':').find(|s| !s.is_empty()) {
            return Some(first.to_string());
        }
    }
    platform_locale()
}

#[cfg(target_os = "windows")]
fn platform_locale() -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // Primary language of the LANGID: 0x0a Spanish, 0x09 English.
    let id = unsafe { GetUserDefaultUILanguage() } & 0x3ff;
    Some(match id {
        0x0a => "es",
        0x09 => "en",
        _ => "other",
    }
    .to_string())
}

#[cfg(target_os = "macos")]
fn platform_locale() -> Option<String> {
    // GUI apps get no LANG: ask for the first preferred language.
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .find(|s| s.len() >= 2)
        .map(str::to_string)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn platform_locale() -> Option<String> {
    None
}

/// Parses a catalog: Spanish line, then `> translation`. Blank lines and
/// lines starting with `#` are skipped; `\n` and `\t` are escapes.
fn parse_catalog(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut source: Option<String> = None;
    for line in text.lines() {
        if let Some(t) = line.strip_prefix("> ").or_else(|| line.strip_prefix('>')) {
            if let Some(s) = source.take() {
                map.insert(s, unescape(t));
            }
        } else if line.trim().is_empty() || line.starts_with('#') {
            continue;
        } else {
            source = Some(unescape(line));
        }
    }
    map
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn catalog(lang: Lang) -> Option<&'static HashMap<String, String>> {
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
    let cell = match lang {
        Lang::Es => return None,
        Lang::En => &EN,
    };
    Some(cell.get_or_init(|| catalog_text(lang).map(parse_catalog).unwrap_or_default()))
}

/// Interface text in the current language.
pub fn tr(es: &'static str) -> &'static str {
    match catalog(lang()) {
        Some(map) => map.get(es).map(String::as_str).unwrap_or(es),
        None => es,
    }
}

/// Marks a text for translation where a function can't be called (constants):
/// it is translated later with [`tr`] where it is shown.
pub const fn n_(es: &'static str) -> &'static str {
    es
}

/// Fills a translated template: `{}` takes the next value, `{0}` / `{1}`...
/// a value by position (so a translation can reorder them), `{{` / `}}`
/// are literal braces.
pub fn fill(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut next = 0;
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut idx = String::new();
                for d in chars.by_ref() {
                    if d == '}' {
                        break;
                    }
                    idx.push(d);
                }
                let i = if idx.is_empty() {
                    next += 1;
                    next - 1
                } else {
                    idx.parse().unwrap_or(usize::MAX)
                };
                if let Some(a) = args.get(i) {
                    out.push_str(&a.to_string());
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// `tf!(template, values...)`: translated template filled with its values,
/// e.g. a template "Registro {} de {}" with two numbers.
#[macro_export]
macro_rules! tf {
    ($es:literal $(, $arg:expr)* $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($es), &[$(&$arg as &dyn std::fmt::Display),*])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        assert_eq!(fill("Registro {} de {}", &[&3, &10]), "Registro 3 de 10");
        assert_eq!(fill("{1} of {0}", &[&"a", &"b"]), "b of a");
        assert_eq!(fill("{{x}} {}", &[&1]), "{x} 1");
    }

    #[test]
    fn locale_codes() {
        assert_eq!(Lang::from_code("es_AR.UTF-8"), Some(Lang::Es));
        assert_eq!(Lang::from_code("en-US"), Some(Lang::En));
        assert_eq!(Lang::from_code("de_DE"), None);
        assert_eq!(resolve("es"), Lang::Es);
    }

    #[test]
    fn catalog_lines() {
        let m = parse_catalog("# c\nCancelar\n> Cancel\n\nLínea\\notra\n> Line\\nother\n");
        assert_eq!(m.get("Cancelar").map(String::as_str), Some("Cancel"));
        assert_eq!(m.get("Línea\notra").map(String::as_str), Some("Line\nother"));
    }

    /// Texts given to tr, tf! and n_ in the sources.
    fn source_texts() -> Vec<(String, String)> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut found = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for marker in ["tr(\"", "tf!(\"", "n_(\""] {
                let mut rest = text.as_str();
                while let Some(i) = rest.find(marker) {
                    // Skip identifiers that merely end with the marker (attr(", ...).
                    let before = &rest[..i];
                    let ident_before = before.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_');
                    let start = i + marker.len();
                    let mut s = String::new();
                    let mut chars = rest[start..].char_indices();
                    let mut end = start;
                    while let Some((j, c)) = chars.next() {
                        match c {
                            '\\' => match chars.next() {
                                Some((_, 'n')) => s.push('\n'),
                                Some((_, 't')) => s.push('\t'),
                                Some((_, '\n')) => {
                                    // Line continuation: skip the next line's indentation.
                                    while let Some((_, w)) = chars.clone().next() {
                                        if w.is_whitespace() {
                                            chars.next();
                                        } else {
                                            break;
                                        }
                                    }
                                }
                                Some((_, o)) => s.push(o),
                                None => {}
                            },
                            '"' => {
                                end = start + j + 1;
                                break;
                            }
                            _ => s.push(c),
                        }
                    }
                    if !ident_before {
                        found.push((f.display().to_string(), s));
                    }
                    rest = &rest[end.max(start)..];
                }
            }
        }
        found
    }

    #[test]
    fn english_catalog_is_complete() {
        let map = parse_catalog(catalog_text(Lang::En).unwrap());
        let missing: Vec<String> = source_texts()
            .into_iter()
            .filter(|(_, s)| !map.contains_key(s))
            .map(|(f, s)| format!("{f}: {s:?}"))
            .collect();
        assert!(missing.is_empty(), "Sin traducción al inglés ({}):\n{}", missing.len(), missing.join("\n"));
    }

    /// Entries no longer used by the code only make the binary bigger.
    /// Texts kept in constants (`CANCELLED`) are listed by the scan too,
    /// because they are marked where they are declared.
    #[test]
    fn english_catalog_has_no_stale_entries() {
        let used: std::collections::HashSet<String> = source_texts().into_iter().map(|(_, s)| s).collect();
        let mut stale: Vec<String> = parse_catalog(catalog_text(Lang::En).unwrap())
            .into_keys()
            .filter(|k| !used.contains(k))
            .collect();
        stale.sort();
        assert!(stale.is_empty(), "Entradas sin uso en locales/en.txt ({}):\n{:#?}", stale.len(), stale);
    }
}
