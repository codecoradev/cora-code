//! Full-text index of the code itself: the body of a symbol and the comment
//! above it (#880). `symbols_fts` only knows names, signatures and paths, so a
//! question about what a function does found nothing there.
//!
//! The table is contentless: it stores the terms and their positions, not the
//! source. A row has the id of its symbol.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::Connection;

use super::extract::ExtractedDef;
use super::symbols::split_camel_case;
use crate::engine::test_context::{hunk_header_is_test_module, is_test_attribute};

/// Text kept per symbol; longer ones are data tables and generated code.
const MAX_TEXT_BYTES: usize = 32 * 1024;

/// Most words of a question that are searched for.
const MAX_QUERY_TERMS: usize = 24;

/// The text of each symbol, in the order of `symbols`: from the comments and
/// attributes above it up to those of the next symbol. The first symbol of a
/// file also gets what stands before it, such as the module comment. Of several
/// symbols on one line only the first gets text: in minified code each would
/// store the whole line again.
fn symbol_texts(content: &str, symbols: &[ExtractedDef]) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let line_of = |def: &ExtractedDef| (def.line as usize).saturating_sub(1).min(lines.len());
    let own: BTreeSet<usize> = symbols.iter().map(line_of).collect();

    let mut starts: Vec<usize> = Vec::with_capacity(own.len());
    let mut previous = 0;
    for line in &own {
        let first = starts.is_empty();
        starts.push(if first {
            0
        } else {
            leading_start(&lines, *line, previous + 1)
        });
        previous = *line;
    }
    let ends = starts.iter().skip(1).copied().chain([lines.len()]);
    let mut texts: HashMap<usize, String> = own
        .iter()
        .zip(starts.iter().zip(ends))
        .map(|(line, (start, end))| (*line, searchable(&lines[*start..end])))
        .collect();
    symbols
        .iter()
        .map(|def| texts.remove(&line_of(def)).unwrap_or_default())
        .collect()
}

/// What the index stores about a symbol besides its definition.
pub(crate) struct SymbolSource {
    /// Searchable text, see [`symbol_texts`].
    pub text: String,
    pub is_test: bool,
}

/// The [`SymbolSource`] of each symbol, in the order of `symbols`.
pub(crate) fn symbol_sources(
    content: &str,
    path: &str,
    symbols: &[ExtractedDef],
) -> Vec<SymbolSource> {
    symbol_texts(content, symbols)
        .into_iter()
        .zip(test_symbols(content, path, symbols))
        .map(|(text, is_test)| SymbolSource { text, is_test })
        .collect()
}

/// Whether each symbol is test code: in a test file, or in a test module or
/// function of a Rust file.
fn test_symbols(content: &str, path: &str, symbols: &[ExtractedDef]) -> Vec<bool> {
    if crate::index::dead_filters::is_test_path(path) {
        return vec![true; symbols.len()];
    }
    if !path.ends_with(".rs") || !content.contains("test") {
        return vec![false; symbols.len()];
    }
    let lines = test_lines(content);
    symbols
        .iter()
        .map(|s| lines.get(s.line as usize - 1).copied().unwrap_or(false))
        .collect()
}

/// For each line of a Rust file, whether it belongs to an item that is test code
/// by its attribute, or to a module called `tests`.
fn test_lines(content: &str) -> Vec<bool> {
    let code = RustCode::read(content);
    let mut marked = vec![false; code.starts_in_code.len()];
    let mut marks = code.marks.iter().peekable();
    let mut next = 0;
    for (start, line) in content.lines().enumerate() {
        let line = line.split(" //").next().unwrap_or("").trim();
        if start < next
            || !code.starts_in_code[start]
            || !(is_test_attribute(line) || hunk_header_is_test_module(line))
        {
            continue;
        }
        // The item goes on to its closing brace or its semicolon, or to the end
        // of the block it is in.
        while marks.next_if(|m| m.0 < start).is_some() {}
        let mut depth = 0;
        let mut end = marked.len();
        for (at, mark) in marks.by_ref() {
            match mark {
                b'{' | b'(' | b'[' => depth += 1,
                b';' => {}
                _ => depth -= 1,
            }
            if depth < 0 || (depth == 0 && matches!(mark, b'}' | b';')) {
                end = at + 1;
                break;
            }
        }
        marked[start..end].fill(true);
        next = end;
    }
    marked
}

/// The brackets and semicolons of Rust source, without those in strings,
/// character literals and comments.
struct RustCode {
    /// Line (from 0) and character.
    marks: Vec<(usize, u8)>,
    /// Per line, whether it starts outside a string and a comment.
    starts_in_code: Vec<bool>,
}

impl RustCode {
    fn read(content: &str) -> Self {
        let bytes = content.as_bytes();
        let mut marks = Vec::new();
        let mut starts_in_code = vec![true];
        let mut at = 0;
        while at < bytes.len() {
            let rest = &content[at..];
            let skipped = match bytes[at] {
                b'\n' => {
                    starts_in_code.push(true);
                    1
                }
                mark @ (b'{' | b'}' | b'(' | b')' | b'[' | b']' | b';') => {
                    marks.push((starts_in_code.len() - 1, mark));
                    1
                }
                b'/' if rest.starts_with("//") => rest.find('\n').unwrap_or(rest.len()),
                b'/' if rest.starts_with("/*") => block_comment(rest.as_bytes()),
                b'"' => string(rest.as_bytes()),
                b'\'' => character(rest),
                byte if byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii() => {
                    let word = |c: char| c == '_' || c.is_alphanumeric();
                    let end = rest.find(|c| !word(c)).unwrap_or(rest.len());
                    let raw = matches!(&rest[..end], "r" | "br" | "cr");
                    let raw = raw.then(|| raw_string(&rest[end..])).flatten();
                    // A character that is no part of a word is skipped whole.
                    let one = rest.chars().next().map_or(1, char::len_utf8);
                    raw.map_or(end.max(one), |len| end + len)
                }
                _ => 1,
            };
            // Line breaks inside what was skipped as one token.
            let end = (at + skipped).min(bytes.len());
            if skipped > 1 {
                let breaks = bytes[at..end].iter().filter(|b| **b == b'\n').count();
                starts_in_code.extend(std::iter::repeat_n(false, breaks));
            }
            at = end;
        }
        Self {
            marks,
            starts_in_code,
        }
    }
}

/// Length of the block comment at the start of `text`; they can be nested.
fn block_comment(text: &[u8]) -> usize {
    let mut depth = 0;
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else if text[at..].starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    text.len()
}

/// Length of the string at the start of `text`.
fn string(text: &[u8]) -> usize {
    let mut at = 1;
    while at < text.len() {
        match text[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    text.len()
}

/// Length of the raw string whose `#"..."#` part starts `text`, if it is one.
fn raw_string(text: &str) -> Option<usize> {
    let hashes = text.len() - text.trim_start_matches('#').len();
    let body = text[hashes..].strip_prefix('"')?;
    let end = format!("\"{}", "#".repeat(hashes));
    let len = body.find(&end).map_or(body.len(), |at| at + end.len());
    Some(hashes + 1 + len)
}

/// Length of the character literal at the start of `text`, or of the quote alone
/// when it starts a lifetime.
fn character(text: &str) -> usize {
    let mut chars = text.char_indices().skip(1);
    match chars.next() {
        // After the escaped character: it can be a quote itself.
        Some((_, '\\')) => text
            .get(3..)
            .and_then(|rest| rest.find('\''))
            .map_or(1, |at| 3 + at + 1),
        Some(_) => match chars.next() {
            Some((at, '\'')) => at + 1,
            _ => 1,
        },
        None => 1,
    }
}

/// First line of the comments and attributes directly above `line`, not before
/// `floor`, the line after the previous symbol's own.
fn leading_start(lines: &[&str], line: usize, floor: usize) -> usize {
    let mut start = line;
    while start > floor {
        let above = lines[start - 1];
        let line_comment = ["//", "#", "--"]
            .iter()
            .any(|p| above.trim_start().starts_with(p));
        if above.trim_end().ends_with("*/") && !line_comment {
            // The lines inside a block comment may look like anything.
            let opens = |i: &usize| lines[*i].trim_start().starts_with("/*");
            match (floor..start).rev().find(opens) {
                Some(open) => start = open,
                None => break,
            }
        } else if is_leading(above) {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

/// A comment, attribute or decorator line, which belongs to the symbol below it.
fn is_leading(line: &str) -> bool {
    let line = line.trim_start();
    ["//", "#", "/*", "*", "@", "--"]
        .iter()
        .any(|p| line.starts_with(p))
}

/// The lines plus the parts of each camelCase word; the tokenizer splits
/// `snake_case` itself.
fn searchable(lines: &[&str]) -> String {
    let mut text = String::new();
    for line in lines {
        if text.len() + line.len() > MAX_TEXT_BYTES {
            continue;
        }
        text.push_str(line);
        text.push('\n');
    }
    let mut parts = String::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let split = split_camel_case(word);
        if split.len() > 1 {
            for part in split {
                parts.push_str(&part);
                parts.push(' ');
            }
        }
    }
    text.push_str(&parts);
    text
}

/// Symbols of a project whose text has the most telling words of `question`,
/// best first, as `(symbol id, score)` with a higher score being better.
pub(crate) fn search(
    conn: &Connection,
    project_id: i64,
    question: &str,
    stop_words: &[&str],
    limit: usize,
) -> rusqlite::Result<Vec<(i64, f64)>> {
    let mut seen = HashSet::new();
    let terms: Vec<String> = question
        .split(|c: char| !c.is_alphanumeric())
        .flat_map(|w| {
            let mut words = split_camel_case(w);
            words.push(w.to_string());
            words
        })
        .map(|w| w.to_lowercase())
        .filter(|w| w.chars().count() > 1 && !stop_words.contains(&w.as_str()))
        .filter(|w| seen.insert(w.clone()))
        .take(MAX_QUERY_TERMS)
        .map(|w| format!("\"{w}\""))
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT rowid, bm25(symbol_text, 0.0, 1.0) AS score FROM symbol_text
         WHERE symbol_text MATCH ?1 ORDER BY score, rowid LIMIT ?2",
    )?;
    let query = format!(
        "project : \"{}\" AND text : ({})",
        project_key(project_id),
        terms.join(" OR ")
    );
    let rows = stmt.query_map(rusqlite::params![query, limit as i64], |r| {
        Ok((r.get(0)?, -r.get::<_, f64>(1)?))
    })?;
    rows.collect()
}

/// Token that limits a search to one project inside the full-text index.
pub(crate) fn project_key(project_id: i64) -> String {
    format!("p{project_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(content: &str) -> Vec<(String, String)> {
        let defs = crate::index::extract::extract_all(content, "rs", "a.rs").symbols;
        let texts = symbol_texts(content, &defs);
        defs.into_iter().map(|d| d.name).zip(texts).collect()
    }

    #[test]
    fn test_code_is_known_by_its_file_or_its_module() {
        let source = r###"fn code() {}
#[cfg(test)] use std::fmt;
fn below_a_use() {}
#[cfg(test)]
const LIMIT: usize =
    3;
fn below_a_const() {}
#[test]
#[ignore]
fn alone() {}
impl X {
    #[cfg(test)]
    fn method(&self)
    where
        Self: Sized,
    {
    }
    fn plain(&self) {
        #[cfg(test)]
        self.run(|| {
            1
        });
        match self {
            #[cfg(test)]
            A => {
                2
            },
            B => 3,
        }
    }
    fn below_an_arm(&self) {}
}
#[cfg(test)]
use std::{
    fs, io,
};
fn below_a_group() {}
#[cfg(test)]
static MADE: Made = Made::new(|| {
    let quote = '"'; let brace = '{'; let escaped = '\\''; // r#"
});
fn below_a_static() {}
#[test] // on its own
#[should_panic(
    expected = "}"
)]
fn with_reason<'a>() {
} // with_reason
fn below_a_comment() {
    let template = r##"
mod tests {{
"##;
    /* a comment /* in a comment */
mod tests {
    */
}
fn below_a_template() {}
#[cfg(all(test, unix))]
mod unix_only {
    fn unix_helper() {}
}
mod tests {
    const T: &str = r#"
{
}
fn in_a_string() {
"#;
    const D: &str = "\
diff --git a b
fn in_a_diff() {}
";
    fn helper() {}
}
fn after() {}
"###;
        let marked = |path: &str| -> Vec<String> {
            let defs = crate::index::extract::extract_all(source, "rs", path).symbols;
            let tests = test_symbols(source, path, &defs);
            let marked = defs.into_iter().zip(tests).filter(|d| d.1);
            marked.map(|d| d.0.name).collect()
        };
        let got = marked("src/a.rs");
        for test in [
            "alone",
            "with_reason",
            "method",
            "unix_only",
            "unix_helper",
            "tests",
            "helper",
        ] {
            assert!(got.iter().any(|n| n == test), "{test}: {got:?}");
        }
        for code in [
            "code",
            "below_a_use",
            "below_a_const",
            "X",
            "plain",
            "below_an_arm",
            "below_a_group",
            "below_a_static",
            "below_a_comment",
            "below_a_template",
            "after",
        ] {
            assert!(!got.iter().any(|n| n == code), "{code}: {got:?}");
        }
        assert!(marked("tests/a.rs").iter().any(|n| n == "code"));
        let js = "function f() {}\n";
        let defs = crate::index::extract::extract_all(js, "js", "a.js").symbols;
        assert_eq!(test_symbols(js, "a.js", &defs), [false]);
        assert_eq!(test_symbols(js, "a.test.js", &defs), [true]);
    }

    #[test]
    fn a_file_that_ends_inside_a_test_item_is_read_to_its_end() {
        assert_eq!(test_lines("#[test]"), [true]);
        assert_eq!(test_lines("mod tests {\n    fn a() {"), [true, true]);
        assert!(!test_lines("").contains(&true));
    }

    #[test]
    fn a_symbol_owns_the_comment_above_it_and_its_body() {
        let got = texts(
            "//! About the module.\n\nuse a::b;\n\n/// First thing.\nfn one() {\n    fetchUrl();\n}\n\n// Second thing.\n#[inline]\nfn two() {\n    inner_call();\n}\n",
        );
        let [(one, a), (two, b)] = got.as_slice() else {
            panic!("{got:?}");
        };
        assert_eq!((one.as_str(), two.as_str()), ("one", "two"));
        for want in ["About the module", "First thing", "fetchUrl", "fetch Url"] {
            assert!(a.contains(want), "{want}: {a}");
        }
        assert!(!a.contains("Second"), "{a}");
        assert!(b.starts_with("// Second thing."), "{b}");
        assert!(b.contains("inner_call"), "{b}");
    }

    #[test]
    fn a_huge_or_odd_symbol_is_cut_and_never_panics() {
        let line = "é".repeat(500);
        let body = format!("fn big() {{\n{}}}\n", format!("// {line}\n").repeat(100));
        let got = texts(&body);
        assert!(got[0].1.len() <= 2 * MAX_TEXT_BYTES);
        // A line number past the end of the file (macro or bad parse).
        let mut defs = crate::index::extract::extract_all("fn a() {}\n", "rs", "a.rs").symbols;
        defs[0].line = 99;
        assert_eq!(symbol_texts("fn a() {}\n", &defs).len(), 1);
        assert_eq!(symbol_texts("", &defs), [""]);
    }

    #[test]
    fn symbols_on_one_line_store_it_once() {
        let line = (0..50).map(|i| format!("fn f{i}() {{}} "));
        let source = format!("// shared\n{}\nfn last() {{}}\n", line.collect::<String>());
        // Built by hand: the extractor without tree-sitter finds one per line.
        let mut def = crate::index::extract::extract_all("fn f() {}\n", "rs", "a.rs").symbols;
        let mut defs = vec![def.remove(0); 51];
        defs[..50].iter_mut().for_each(|d| d.line = 2);
        defs[50].line = 3;
        let got = symbol_texts(&source, &defs);
        assert_eq!(got.len(), 51);
        let with_text: Vec<_> = got.iter().filter(|t| !t.is_empty()).collect();
        assert_eq!(with_text.len(), 2, "{with_text:?}");
        assert_eq!(with_text[1], "fn last() {}\n");
    }

    #[test]
    fn a_block_comment_without_stars_belongs_to_the_symbol_below() {
        let got = texts("fn a() {}\n\n/* The giraffe\n   protocol\n */\nfn b() {}\n");
        assert!(!got[0].1.contains("giraffe"), "{got:?}");
        assert!(got[1].1.starts_with("/* The giraffe"), "{got:?}");
        // Glob patterns in comments are not comment marks.
        let got = texts("fn a() {\n    // lib/*\n    one();\n}\n// under **/\nfn b() {}\n");
        assert!(got[0].1.contains("one()"), "{got:?}");
        assert!(got[1].1.starts_with("// under"), "{got:?}");
        // (JavaScript: in Rust this would open a nested comment.)
        let js = "function a() {}\n/* All of\n   src/*.js here\n */\nfunction b() {}\n";
        let defs = crate::index::extract::extract_all(js, "js", "a.js").symbols;
        let got = symbol_texts(js, &defs);
        assert!(got[1].starts_with("/* All of"), "{got:?}");
        // A comment at the end of a line of code is not the next symbol's.
        let got = texts("fn a() {\n    one(); /* x */\n}\nfn b() {}\n");
        assert_eq!(got[1].1, "fn b() {}\n");
    }

    #[test]
    fn a_long_line_does_not_drop_the_rest() {
        let long = "x".repeat(MAX_TEXT_BYTES);
        let got = texts(&format!(
            "fn a() {{\n    let s = \"{long}\";\n    call_me();\n}}\n"
        ));
        assert!(got[0].1.contains("call_me"));
    }
}
