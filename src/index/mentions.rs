//! Which names a project mentions outside their definition (#907).
//!
//! The call graph holds calls. Outside Rust it does not see a function that is
//! passed as a value, exported in an object or named in a configuration file, so
//! dead-code detection looks the name up in the text of the indexed files, as
//! [`super::imports`] does for imports. Only names without a caller get here.

use super::dead_filters::current_line;
use rayon::prelude::*;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Files above this size are data or bundles, not code that names a function.
const MAX_FILE_BYTES: u64 = 1_000_000;

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The part of a symbol name that is one word in the source (`empty?` -> `empty`).
pub(crate) fn word(name: &str) -> &str {
    name.trim_matches(|c| !is_word(c))
}

/// The [`word`]s of the `names` that some indexed file mentions on a line that
/// does not define them. Comment lines do not count, nor do Markdown and Rust files.
pub(crate) fn mentioned<'a>(
    conn: &Connection,
    project_id: i64,
    root: &Path,
    names: impl Iterator<Item = &'a str>,
) -> rusqlite::Result<HashSet<&'a str>> {
    let names: HashSet<&'a str> = names.collect();
    let words: HashSet<&'a str> = names.iter().map(|n| word(n)).collect();
    if names.is_empty() {
        return Ok(HashSet::new());
    }

    let mut definitions: HashMap<String, Vec<(u32, &str)>> = HashMap::new();
    let mut stmt =
        conn.prepare("SELECT file, line FROM symbols WHERE project_id = ?1 AND name = ?2")?;
    for name in &names {
        let rows = stmt.query_map(rusqlite::params![project_id, name], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
        })?;
        for row in rows {
            let (file, line) = row?;
            definitions
                .entry(file)
                .or_default()
                .push((line, word(name)));
        }
    }

    let files: Vec<String> = conn
        .prepare("SELECT path FROM files WHERE project_id = ?1 AND language NOT IN ('rs', 'md')")?
        .query_map([project_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;

    let none = Vec::new();
    Ok(files
        .par_iter()
        .flat_map_iter(|file| {
            let defined = definitions.get(file).unwrap_or(&none);
            words_used(&root.join(file), file, defined, &words)
        })
        .collect())
}

/// Those of `words` that the file at `path` mentions outside `defined`.
fn words_used<'n>(
    path: &Path,
    file: &str,
    defined: &[(u32, &str)],
    words: &HashSet<&'n str>,
) -> HashSet<&'n str> {
    let mut used = HashSet::new();
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_FILE_BYTES) {
        return used;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return used;
    };
    let lines: Vec<&str> = text.lines().collect();
    let defined: HashSet<(u32, &str)> = defined
        .iter()
        .map(|&(line, name)| (current_line(&lines, line, name), name))
        .collect();
    let comments = comment_starts(file.rsplit('.').next().unwrap_or(""));
    for (number, line) in (1..).zip(&lines) {
        let start = line.trim_start();
        if comments.iter().any(|c| start.starts_with(c)) {
            continue;
        }
        for w in line.split(|c| !is_word(c)) {
            if let Some(known) = words.get(w)
                && !defined.contains(&(number, w))
            {
                used.insert(*known);
            }
        }
    }
    used
}

/// What a comment line starts with. `*` continues a block comment.
fn comment_starts(ext: &str) -> &'static [&'static str] {
    match ext {
        "py" | "rb" | "sh" | "bash" | "yml" | "yaml" | "toml" => &["#"],
        "sql" | "lua" => &["--"],
        _ => &["//", "/*", "* "],
    }
}
