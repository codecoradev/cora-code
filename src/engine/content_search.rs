//! Raw file-content search (grep-style) over a project directory.
//!
//! `cora explore` / `cora.search_symbols` match symbol *names*; this module
//! greps the raw bytes: literal strings, config keys, SQL fragments, TODOs.
//! The walker mirrors `walk_project` (.gitignore at all levels, hidden files
//! skipped) plus hard excludes for build/vendor directories, so roughly the
//! same files a review scan reads are searchable.

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use regex::{Regex, RegexBuilder};

use crate::engine::path_match::PathMatcher;
use crate::error::CoraError;
use ignore::WalkBuilder;

/// One raw-content hit: project-relative path, 1-based line, raw line text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentMatch {
    pub file: String,
    pub line: u32,
    pub text: String,
}

/// Options for [`search`].
#[derive(Debug, Clone)]
pub struct ContentSearchOpts {
    /// Compile `pattern` as a regex instead of matching it literally.
    pub is_regex: bool,
    /// Match case-insensitively (grep `-i`).
    pub ignore_case: bool,
    /// Include globs (project-relative paths); empty = all files.
    pub include_globs: Vec<String>,
    /// Hard cap on returned matches; scanning stops early once reached.
    pub max_results: usize,
}

impl Default for ContentSearchOpts {
    fn default() -> Self {
        Self {
            is_regex: false,
            ignore_case: false,
            include_globs: Vec::new(),
            max_results: 200,
        }
    }
}

/// Directories that are never descended into, even when not gitignored.
const EXCLUDED_DIRS: &[&str] = &[".git", "target", "node_modules"];

/// Files larger than this are skipped.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Files scanned per rayon batch. Batches are consumed in walker (sorted)
/// order, so truncation to `max_results` stays deterministic while the bulk
/// of each batch is still scanned in parallel.
const SCAN_BATCH: usize = 64;

/// Search file contents under `root`, ordered by file path, then line.
///
/// Literal by default (`is_regex` opts into regex); case-insensitive when
/// `ignore_case` is set. Non-UTF-8 (binary) files, unreadable files, files
/// over 1 MiB and ignored paths are skipped.
pub fn search(
    root: &Path,
    pattern: &str,
    opts: &ContentSearchOpts,
) -> Result<Vec<ContentMatch>, CoraError> {
    let source = if opts.is_regex {
        pattern.to_string()
    } else {
        regex::escape(pattern)
    };
    let re = RegexBuilder::new(&source)
        .case_insensitive(opts.ignore_case)
        .build()
        .map_err(|e| CoraError::InvalidPattern(format!("{pattern}: {e}")))?;

    let include_globs = PathMatcher::new(&opts.include_globs);

    // Candidate paths in deterministic (sorted) order; scanning batches are
    // taken from this order so the result never depends on thread scheduling.
    let mut paths: Vec<PathBuf> = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(true) // skip dotfiles, as walk_project does
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .require_git(false)
        .sort_by_file_name(std::cmp::Ord::cmp)
        .filter_entry(|e| {
            e.depth() == 0
                || !(e.file_type().is_some_and(|t| t.is_dir())
                    && e.file_name()
                        .to_str()
                        .is_some_and(|n| EXCLUDED_DIRS.contains(&n)))
        })
        .build();

    for entry in walker {
        let Ok(entry) = entry else {
            continue;
        };
        // Same symlink rule as walk_project: never read through links.
        if entry.file_type().is_some_and(|t| t.is_dir()) || entry.path_is_symlink() {
            continue;
        }
        let relative = entry.path().strip_prefix(root).unwrap_or(entry.path());
        let relative = relative.to_string_lossy();
        if !include_globs.is_empty() && !include_globs.is_match(&relative) {
            continue;
        }
        paths.push(entry.path().to_path_buf());
    }

    let mut remaining = opts.max_results;
    let mut out = Vec::new();
    for batch in paths.chunks(SCAN_BATCH) {
        if remaining == 0 {
            break;
        }
        let mut batch_matches: Vec<ContentMatch> = batch
            .par_iter()
            .flat_map_iter(|path| scan_file(path, root, &re, remaining))
            .collect();
        // Sort before truncating: (file, line) is a total order, so the cap
        // always keeps the same matches regardless of scan scheduling.
        batch_matches.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
        if batch_matches.len() > remaining {
            batch_matches.truncate(remaining);
        }
        remaining -= batch_matches.len();
        out.append(&mut batch_matches);
    }
    Ok(out)
}

/// Scan one file for `re`, stopping after `cap` matches.
fn scan_file(path: &Path, root: &Path, re: &Regex, cap: usize) -> Vec<ContentMatch> {
    if cap == 0 {
        return Vec::new();
    }
    if std::fs::metadata(path)
        .map(|m| m.len())
        .unwrap_or(MAX_FILE_BYTES + 1)
        > MAX_FILE_BYTES
    {
        return Vec::new();
    }
    // read_to_string doubles as binary detection: non-UTF-8 files are skipped.
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(relative) = path.strip_prefix(root) else {
        return Vec::new();
    };
    let file = relative.to_string_lossy().into_owned();
    let mut matches = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        if re.is_match(line) {
            matches.push(ContentMatch {
                file: file.clone(),
                line: (idx + 1) as u32,
                text: line.to_string(),
            });
            if matches.len() >= cap {
                break;
            }
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Fixture without `target/` in .gitignore, so the hard excludes (not
    /// gitignore alone) have to keep build/vendor dirs out of the results.
    fn fixture() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".gitignore"), "secret.txt\n").unwrap();
        let write = |rel: &str, body: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        };
        write("src/main.rs", "fn main() {\n    let TODO = 1;\n}\n");
        write("src/lib.rs", "// TODO: fix\nfn helper() {}\n");
        write("docs/notes.md", "- TODO write docs\n- done\n");
        write("secret.txt", "TODO in ignored file\n");
        write("target/debug/out.txt", "TODO in build output\n");
        write("node_modules/pkg/index.js", "// TODO in vendor\n");
        dir
    }

    #[test]
    fn literal_matches_are_ordered_by_file_then_line() {
        let dir = fixture();
        let hits = search(dir.path(), "TODO", &ContentSearchOpts::default()).unwrap();
        let paths: Vec<(&str, u32)> = hits.iter().map(|m| (m.file.as_str(), m.line)).collect();
        assert_eq!(
            paths,
            vec![("docs/notes.md", 1), ("src/lib.rs", 1), ("src/main.rs", 2)]
        );
        assert_eq!(hits[0].text, "- TODO write docs");
    }

    #[test]
    fn regex_mode_matches_literal_mode_does_not() {
        let dir = fixture();
        let regex_opts = ContentSearchOpts {
            is_regex: true,
            ..ContentSearchOpts::default()
        };
        let hits = search(dir.path(), "T.DO", &regex_opts).unwrap();
        assert_eq!(hits.len(), 3);
        let literal = search(dir.path(), "T.DO", &ContentSearchOpts::default()).unwrap();
        assert!(literal.is_empty());
    }

    #[test]
    fn case_insensitive_is_opt_in() {
        let dir = fixture();
        let insensitive = search(
            dir.path(),
            "todo",
            &ContentSearchOpts {
                ignore_case: true,
                ..ContentSearchOpts::default()
            },
        )
        .unwrap();
        assert_eq!(insensitive.len(), 3);
        assert!(
            search(dir.path(), "todo", &ContentSearchOpts::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn max_results_caps_deterministically() {
        let dir = fixture();
        let opts = ContentSearchOpts {
            max_results: 2,
            ..ContentSearchOpts::default()
        };
        let first = search(dir.path(), "TODO", &opts).unwrap();
        let again = search(dir.path(), "TODO", &opts).unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first, again);
        assert_eq!(first[0].file, "docs/notes.md");
    }

    #[test]
    fn ignored_and_build_vendor_dirs_never_appear() {
        let dir = fixture();
        let hits = search(dir.path(), "TODO", &ContentSearchOpts::default()).unwrap();
        assert_eq!(hits.len(), 3);
        for m in &hits {
            assert!(!m.file.starts_with("target/"));
            assert!(!m.file.starts_with("node_modules/"));
            assert_ne!(m.file, "secret.txt");
        }
    }

    #[test]
    fn include_glob_filters_files() {
        let dir = fixture();
        let opts = ContentSearchOpts {
            include_globs: vec!["*.md".to_string()],
            ..ContentSearchOpts::default()
        };
        let hits = search(dir.path(), "TODO", &opts).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].file, "docs/notes.md");
    }

    #[test]
    fn invalid_regex_is_an_error() {
        let dir = fixture();
        let opts = ContentSearchOpts {
            is_regex: true,
            ..ContentSearchOpts::default()
        };
        assert!(search(dir.path(), "[", &opts).is_err());
    }
}
