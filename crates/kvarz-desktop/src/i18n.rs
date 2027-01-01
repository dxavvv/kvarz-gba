//! Interface translations.
//!
//! The key is the English text: the source code stays readable, and a missing
//! translation simply shows up in English. The table lives in `lang/strings.tsv`
//! (columns: `en zh es fr it pt de nl sv pl ja ko ru tr`) and is loaded once on first use.
//!
//! * [`t`]: text without parameters, returns `&'static str` (usable wherever
//!   a literal would be).
//! * [`tf`]: text with parameters `{0}`, `{1}`, … (word order differs between languages,
//!   so we number them instead of using `{}`).
//!
//! The current language is a global atomic: set from the GUI thread and also read by the emulation
//! thread (messages such as "State saved…").

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
#[cfg(not(test))]
use std::sync::atomic::{AtomicU8, Ordering};

/// Built-in translation table.
const TABLE: &str = include_str!("../lang/strings.tsv");

/// Supported languages. Order = order of the columns in the table = order in the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Lang {
    #[default]
    En,
    Zh,
    Es,
    Fr,
    It,
    Pt,
    De,
    Nl,
    Sv,
    Pl,
    Ja,
    Ko,
    Ru,
    Tr,
}

impl Lang {
    pub const ALL: [Lang; 14] = [
        Lang::En,
        Lang::Zh,
        Lang::Es,
        Lang::Fr,
        Lang::It,
        Lang::Pt,
        Lang::De,
        Lang::Nl,
        Lang::Sv,
        Lang::Pl,
        Lang::Ja,
        Lang::Ko,
        Lang::Ru,
        Lang::Tr,
    ];

    /// ISO 639-1 code; saved in the settings and accepted by `--lang`.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::It => "it",
            Lang::Pt => "pt",
            Lang::De => "de",
            Lang::Nl => "nl",
            Lang::Sv => "sv",
            Lang::Pl => "pl",
            Lang::Ja => "ja",
            Lang::Ko => "ko",
            Lang::Ru => "ru",
            Lang::Tr => "tr",
        }
    }

    /// The language's name in the language itself (as in language switches on websites).
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Zh => "中文",
            Lang::Es => "Español",
            Lang::Fr => "Français",
            Lang::It => "Italiano",
            Lang::Pt => "Português",
            Lang::De => "Deutsch",
            Lang::Nl => "Nederlands",
            Lang::Sv => "Svenska",
            Lang::Pl => "Polski",
            Lang::Ja => "日本語",
            Lang::Ko => "한국어",
            Lang::Ru => "Русский",
            Lang::Tr => "Türkçe",
        }
    }

    /// Recognises a language code; ignores case and region (`pt-BR`, `zh_CN` → `pt`, `zh`).
    pub fn from_code(code: &str) -> Option<Lang> {
        let base = code
            .trim()
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        Lang::ALL.into_iter().find(|l| l.code() == base)
    }

    fn column(self) -> usize {
        Lang::ALL.iter().position(|l| *l == self).unwrap_or(0)
    }

    fn from_u8(n: u8) -> Lang {
        Lang::ALL.get(n as usize).copied().unwrap_or_default()
    }
}

#[cfg(not(test))]
static CURRENT: AtomicU8 = AtomicU8::new(0);

// In tests the language is separate for each thread: tests run in parallel and must not
// switch each other's language (the other tests assume English).
#[cfg(test)]
thread_local! {
    static CURRENT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Switches the interface language (from the next frame all texts are in the new one).
pub fn set(lang: Lang) {
    #[cfg(not(test))]
    CURRENT.store(lang.column() as u8, Ordering::Relaxed);
    #[cfg(test)]
    CURRENT.with(|c| c.set(lang.column() as u8));
}

/// The current interface language.
pub fn get() -> Lang {
    #[cfg(not(test))]
    let n = CURRENT.load(Ordering::Relaxed);
    #[cfg(test)]
    let n = CURRENT.with(|c| c.get());
    Lang::from_u8(n)
}

/// Turns the two characters `\n` from the TSV file into a real line break. Text without them stays
/// a slice of the built-in table; with them it is leaked once (loaded once per process).
fn unescape(cell: &'static str) -> &'static str {
    if cell.contains("\\n") {
        Box::leak(cell.replace("\\n", "\n").into_boxed_str())
    } else {
        cell
    }
}

type Rows = HashMap<&'static str, Vec<&'static str>>;

/// Splits the table into rows: key (column `en`) → cells of all languages.
/// Also returns the error of the first incorrect line (used in tests).
fn parse(table: &'static str) -> Result<Rows, String> {
    let mut rows = Rows::new();
    let mut header_seen = false;
    for (n, line) in table.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let cells: Vec<&'static str> = line.split('\t').map(unescape).collect();
        if cells.len() != Lang::ALL.len() {
            return Err(format!(
                "line {}: {} columns instead of {}",
                n + 1,
                cells.len(),
                Lang::ALL.len()
            ));
        }
        if !header_seen {
            header_seen = true;
            let codes: Vec<&str> = Lang::ALL.iter().map(|l| l.code()).collect();
            if cells != codes {
                return Err(format!("line {}: bad header {cells:?}", n + 1));
            }
            continue;
        }
        if rows.insert(cells[0], cells).is_some() {
            return Err(format!("line {}: repeated key", n + 1));
        }
    }
    Ok(rows)
}

fn rows() -> &'static Rows {
    static ROWS: OnceLock<Rows> = OnceLock::new();
    ROWS.get_or_init(|| parse(TABLE).unwrap_or_default())
}

/// Translates a text to the current language. No translation, or English → returns the key.
pub fn t(key: &'static str) -> &'static str {
    let lang = get();
    if lang == Lang::En {
        return key;
    }
    match rows().get(key).and_then(|cells| cells.get(lang.column())) {
        Some(s) if !s.is_empty() => s,
        _ => key,
    }
}

/// Translates a text and fills in the parameters: `{0}` → `args[0]`, `{1}` → `args[1]`, …
pub fn tf(key: &'static str, args: &[&dyn Display]) -> String {
    fill(t(key), args)
}

fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{'
            && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
        {
            let mut look = chars.clone();
            look.next();
            if look.next() == Some('}') {
                if let Some(a) = args.get(d as usize) {
                    out += &a.to_string();
                }
                chars = look;
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// The set of parameter numbers `{N}` used in a text (for the test of translation consistency).
#[cfg(test)]
fn placeholders(s: &str) -> Vec<u32> {
    let b: Vec<char> = s.chars().collect();
    let mut found = Vec::new();
    for i in 0..b.len() {
        if b[i] == '{'
            && let Some(d) = b.get(i + 1).and_then(|c| c.to_digit(10))
            && b.get(i + 2) == Some(&'}')
        {
            found.push(d);
        }
    }
    found.sort_unstable();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_well_formed() {
        let rows = parse(TABLE).expect("the translation table is invalid");
        assert!(rows.len() > 100, "suspiciously few texts: {}", rows.len());
        for (key, cells) in &rows {
            assert!(!key.is_empty());
            for (lang, cell) in Lang::ALL.iter().zip(cells) {
                assert!(
                    !cell.trim().is_empty(),
                    "empty cell {:?} for \"{key}\"",
                    lang.code()
                );
                assert_eq!(
                    cell.trim(),
                    *cell,
                    "spaces at the edges ({}): \"{key}\"",
                    lang.code()
                );
            }
        }
    }

    #[test]
    fn placeholders_match_english() {
        let rows = parse(TABLE).unwrap();
        for (key, cells) in &rows {
            let want = placeholders(key);
            for (lang, cell) in Lang::ALL.iter().zip(cells) {
                assert_eq!(
                    placeholders(cell),
                    want,
                    "wrong parameters {{N}} in {} for \"{key}\"",
                    lang.code()
                );
            }
        }
    }

    /// Every text `t("…")` / `tf("…", …)` used in the code must have a row in the table.
    #[test]
    fn every_used_key_is_in_the_table() {
        let rows = parse(TABLE).unwrap();
        let sources = SOURCES;
        let mut used = 0;
        for src in sources {
            for key in used_keys(src) {
                used += 1;
                assert!(
                    rows.contains_key(key.as_str()),
                    "missing from the table: \"{key}\""
                );
            }
        }
        assert!(used > 100, "the key parser found too few: {used}");
    }

    /// And the other way round: a row in the table that nobody uses is dead weight.
    #[test]
    fn no_unused_rows() {
        let rows = parse(TABLE).unwrap();
        let sources = SOURCES;
        let used: std::collections::HashSet<String> =
            sources.iter().flat_map(|s| used_keys(s)).collect();
        for key in rows.keys() {
            assert!(used.contains(*key), "unused row: \"{key}\"");
        }
    }

    /// Source files in which we look for calls `t("…")` / `tf("…")`.
    const SOURCES: [&str; 11] = [
        include_str!("app.rs"),
        include_str!("debug.rs"),
        include_str!("keymap.rs"),
        include_str!("emu.rs"),
        include_str!("rom.rs"),
        include_str!("mic.rs"),
        include_str!("audio.rs"),
        include_str!("widgets.rs"),
        include_str!("record.rs"),
        include_str!("main.rs"),
        include_str!("patch.rs"),
    ];

    /// Extracts the literals from calls `t("…")` and `tf("…", …)` (skipping test sections).
    fn used_keys(src: &str) -> Vec<String> {
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        let chars: Vec<char> = code.chars().collect();
        let mut keys = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let name_len = if chars[i] == 't' && chars.get(i + 1) == Some(&'f') {
                2
            } else {
                1
            };
            // There may be a line break after `(` (rustfmt), so we skip white space.
            let mut open = i + name_len + 1;
            while chars.get(open).is_some_and(|c| c.is_whitespace()) {
                open += 1;
            }
            let starts_call = chars[i] == 't'
                && (i == 0 || !(chars[i - 1].is_alphanumeric() || "_.:'\"".contains(chars[i - 1])))
                && chars.get(i + name_len) == Some(&'(')
                && chars.get(open) == Some(&'"');
            if starts_call {
                let mut j = open + 1;
                let mut key = String::new();
                while j < chars.len() && chars[j] != '"' {
                    if chars[j] == '\\' {
                        j += 1;
                        match chars[j] {
                            'n' => key.push('\n'),
                            other => key.push(other),
                        }
                    } else {
                        key.push(chars[j]);
                    }
                    j += 1;
                }
                keys.push(key);
                i = j;
            }
            i += 1;
        }
        keys
    }

    #[test]
    fn key_scanner_works() {
        let src = r#"a.t("no"); set("no"); t("yes {0}"); tf("two", &[]); x = t("a\nb"); tf(
   "split",
);"#;
        assert_eq!(used_keys(src), vec!["yes {0}", "two", "a\nb", "split"]);
    }

    #[test]
    fn english_returns_the_key_and_unknown_keys_fall_back() {
        set(Lang::En);
        assert_eq!(t("File"), "File");
        set(Lang::Pl);
        assert_eq!(
            t("this text surely has no translation"),
            "this text surely has no translation"
        );
        set(Lang::En);
    }

    #[test]
    fn translation_switches_with_the_language() {
        set(Lang::Pl);
        assert_eq!(t("File"), "Plik");
        set(Lang::De);
        assert_eq!(t("File"), "Datei");
        set(Lang::Zh);
        assert_eq!(t("File"), "文件");
        set(Lang::Ja);
        assert_eq!(t("File"), "ファイル");
        set(Lang::Ko);
        assert_eq!(t("File"), "파일");
        set(Lang::Ru);
        assert_eq!(t("File"), "Файл");
        set(Lang::Tr);
        assert_eq!(t("File"), "Dosya");
        set(Lang::En);
        assert_eq!(get(), Lang::En);
    }

    #[test]
    fn placeholders_are_filled_in_any_order() {
        assert_eq!(fill("{1} before {0}", &[&"a", &7]), "7 before a");
        assert_eq!(fill("no params", &[]), "no params");
        assert_eq!(fill("{0}{0}", &[&"x"]), "xx");
        // A "{" without a digit or a missing argument must not spoil the text or panic.
        assert_eq!(fill("{ok} {3}!", &[&1]), "{ok} !");
    }

    #[test]
    fn language_codes_round_trip() {
        for l in Lang::ALL {
            assert_eq!(Lang::from_code(l.code()), Some(l));
            assert_eq!(Lang::from_code(&l.code().to_uppercase()), Some(l));
            assert!(!l.native_name().is_empty());
        }
        assert_eq!(Lang::from_code("pt-BR"), Some(Lang::Pt));
        assert_eq!(Lang::from_code("zh_CN"), Some(Lang::Zh));
        assert_eq!(Lang::from_code("ja-JP"), Some(Lang::Ja));
        assert_eq!(Lang::from_code("xx"), None);
        assert_eq!(Lang::from_code(""), None);
    }

    #[test]
    fn newline_escape_is_expanded() {
        let header = "en\tzh\tes\tfr\tit\tpt\tde\tnl\tsv\tpl\tja\tko\tru\ttr\n";
        let table: &'static str = Box::leak(
            format!("{header}a\\nb\t1\t2\t3\t4\t5\t6\t7\t8\t9\t10\t11\t12\t13\n").into_boxed_str(),
        );
        let rows = parse(table).unwrap();
        assert!(rows.contains_key("a\nb"));
    }
}
