//! `cora grep` — raw-content search (grep-style) over the working directory.
//!
//! Literal by default, `--regex` opts into regular expressions. Hits are
//! printed rg-compatible as `file:line:text`, one per line; a summary goes to
//! stderr when stderr is a terminal.

use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Instant;

use crate::engine::content_search::{self, ContentSearchOpts};

/// Options for `cora grep`, straight from the CLI flags.
pub struct GrepOptions {
    pub pattern: String,
    pub is_regex: bool,
    pub ignore_case: bool,
    pub globs: Vec<String>,
    pub max_results: usize,
}

/// Run the search. Exit 0 with matches, 1 without (grep convention).
pub fn run(opts: &GrepOptions) -> anyhow::Result<i32> {
    let root = PathBuf::from(".");
    let started = Instant::now();
    let search_opts = ContentSearchOpts {
        is_regex: opts.is_regex,
        ignore_case: opts.ignore_case,
        include_globs: opts.globs.clone(),
        max_results: opts.max_results,
    };
    let matches = content_search::search(&root, &opts.pattern, &search_opts)?;

    let files: BTreeSet<&str> = matches.iter().map(|m| m.file.as_str()).collect();
    for m in &matches {
        println!("{}:{}:{}", m.file, m.line, m.text);
    }
    if std::io::stderr().is_terminal() {
        eprintln!(
            "{} matches in {} files ({:.2}s)",
            matches.len(),
            files.len(),
            started.elapsed().as_secs_f64()
        );
    }
    Ok(i32::from(matches.is_empty()))
}
