//! Full-text index of the code itself: the body of a symbol and the comment
//! above it (#880). `symbols_fts` only knows names, signatures and paths, so a
//! question about what a function does found nothing there.
//!
//! The table is contentless: it stores the terms and their positions, not the
//! source. A row has the id of its symbol.

use std::collections::HashSet;

use rusqlite::Connection;

use super::extract::ExtractedDef;
use super::symbols::split_camel_case;

/// Text kept per symbol; longer ones are data tables and generated code.
const MAX_TEXT_BYTES: usize = 32 * 1024;

/// Most words of a question that are searched for.
const MAX_QUERY_TERMS: usize = 24;

/// The text of each symbol, in the order of `symbols`: from the comments and
/// attributes above it up to those of the next symbol. The first symbol of a
/// file also gets what stands before it, such as the module comment.
pub(crate) fn symbol_texts(content: &str, symbols: &[ExtractedDef]) -> Vec<String> {
    let lines: Vec<&str> = content.lines().collect();
    let start_of = |def: &ExtractedDef| {
        let mut start = (def.line as usize).saturating_sub(1).min(lines.len());
        while start > 0 && is_leading(lines[start - 1]) {
            start -= 1;
        }
        start
    };
    let mut starts: Vec<usize> = symbols.iter().map(start_of).collect();
    let mut ordered = starts.clone();
    ordered.sort_unstable();
    ordered.dedup();
    if let Some(first) = ordered.first().copied() {
        ordered[0] = 0;
        for s in &mut starts {
            if *s == first {
                *s = 0;
            }
        }
    }
    starts
        .iter()
        .map(|start| {
            let next = ordered.partition_point(|s| s <= start);
            let end = ordered.get(next).copied().unwrap_or(lines.len());
            searchable(&lines[*start..end])
        })
        .collect()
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
            break;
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
}
