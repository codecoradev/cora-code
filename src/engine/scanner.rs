use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::Path;

use crate::engine::path_match::PathMatcher;
use crate::error::CoraError;
use ignore::WalkBuilder;
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use tracing::debug;

/// A file to be scanned, with its relative path and content.
#[derive(Debug, Clone)]
pub struct FileEntry {
    /// Relative path from the project root.
    pub path: String,
    /// The file content.
    pub content: String,
    /// Number of lines.
    pub lines: usize,
}

/// File extensions to include in scans by default (source code).
const DEFAULT_EXTENSIONS: &[&str] = &[
    "rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "kt", "rb", "c", "cpp", "h", "hpp", "cs",
    "php", "swift", "scala", "vue", "svelte", "sh", "bash", "zsh", "ps1", "toml", "yaml", "yml",
    "json", "sql", "graphql", "proto", "md", "rst", "txt", "html", "css", "scss", "less",
];

/// Walk a project directory, respecting .gitignore, and collect scannable files.
///
/// Uses `include` and `exclude` glob patterns to filter results.
/// The `ignore` crate handles .gitignore (including nested), .git/info/exclude,
/// and hidden-file filtering automatically.
#[allow(clippy::unnecessary_wraps, clippy::format_push_string)]
pub fn walk_project(
    root: &Path,
    include_patterns: &[String],
    exclude_patterns: &[String],
    extra_extensions: &[String],
) -> std::result::Result<Vec<FileEntry>, CoraError> {
    debug!(
        root = %root.display(),
        "walking project directory"
    );

    // Build extension set
    let mut extensions: BTreeSet<String> = DEFAULT_EXTENSIONS
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
    for ext in extra_extensions {
        extensions.insert(ext.trim_start_matches('.').to_lowercase());
    }

    let include_globs = PathMatcher::new(include_patterns);
    let exclude_globs = PathMatcher::new(exclude_patterns);

    let mut entries = Vec::new();

    let spinner = ProgressBar::new_spinner();
    // Hide spinner when stderr is not a terminal (piped/redirected)
    if std::io::stderr().is_terminal() {
        spinner.enable_steady_tick(std::time::Duration::from_millis(80));
        spinner.set_style(
            ProgressStyle::with_template("{spinner:.cyan} {msg}")
                .unwrap()
                .tick_chars("⠁⠂⠄⡀⢀⠠⠐⠈ "),
        );
        spinner.set_message("Scanning files…");
    } else {
        spinner.set_draw_target(ProgressDrawTarget::hidden());
    }

    let walker = WalkBuilder::new(root)
        .hidden(true) // respect hidden files (skip dotfiles)
        .git_ignore(true) // respect .gitignore at all levels
        .git_global(true) // respect core.excludesFile
        .git_exclude(true) // respect .git/info/exclude
        .require_git(false) // apply gitignore rules even outside git repos
        // readdir order differs per filesystem; sort so the walk (and the
        // `files_fingerprint` built from it) is the same everywhere.
        .sort_by_file_name(std::cmp::Ord::cmp)
        .build();

    for result in walker {
        let entry = match result {
            Ok(e) => e,
            Err(err) => {
                debug!(error = %err, "error during directory walk");
                continue;
            }
        };

        let path = entry.path();

        // Skip directories
        if path.is_dir() {
            continue;
        }

        // Skip symlinks: a link inside the project can point anywhere (a
        // hostile repo's `id -> ~/.ssh/id_rsa`), and its target would be read
        // into the scan and sent to a model.
        if entry.path_is_symlink() {
            debug!(file = %path.display(), "skipping symlink");
            continue;
        }

        // Get relative path (entry.depth() ensures it's under root)
        let relative = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();

        // Check exclude patterns
        if exclude_globs.is_match(&relative) {
            continue;
        }

        // Check include patterns (if any specified)
        if !include_globs.is_empty() && !include_globs.is_match(&relative) {
            continue;
        }

        // Check extension
        let has_extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| extensions.contains(&e.to_lowercase()));
        if has_extension == Some(false) {
            continue;
        }

        // Read file content (skip binary / unreadable)
        let content = match read_text(path) {
            Ok(c) => c,
            Err(e) => {
                debug!(file = %relative, error = %e, "skipping unreadable file");
                continue;
            }
        };

        // Skip empty files
        if content.trim().is_empty() {
            continue;
        }

        // Skip very large files (> 200KB)
        if content.len() > 200_000 {
            debug!(file = %relative, "skipping large file");
            continue;
        }

        let lines = content.lines().count();
        entries.push(FileEntry {
            path: relative,
            content,
            lines,
        });
    }

    spinner.finish_and_clear();
    debug!(files = entries.len(), "found scannable files");

    Ok(entries)
}

/// The text of the file at `path`. Bytes that are not UTF-8 are replaced, because
/// one Latin-1 character in a comment must not hide a file (#940); a file with a
/// NUL byte is binary, as for git.
pub(crate) fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(e) if e.as_bytes().contains(&0) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "binary file",
        )),
        Err(e) => Ok(String::from_utf8_lossy(e.as_bytes()).into_owned()),
    }
}

/// Extensions that are program code (the rest of the defaults are docs/data).
const SOURCE_EXTENSIONS: &[&str] = &[
    "rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "kt", "rb", "c", "cpp", "h", "hpp", "cs",
    "php", "swift", "scala", "vue", "svelte", "sh", "bash", "zsh", "ps1", "sql",
];

/// Value-first order: source files before docs/data/lockfiles, then shallower
/// directories first, then by path so the result is deterministic.
pub fn order_source_first(files: &mut [FileEntry]) {
    files.sort_by_cached_key(|f| {
        let p = Path::new(&f.path);
        let is_source = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| SOURCE_EXTENSIONS.contains(&e.to_lowercase().as_str()));
        (!is_source, p.components().count(), f.path.clone())
    });
}

/// Split files into batches to avoid exceeding LLM token limits.
pub fn batch_files(files: &[FileEntry], max_chars: usize, max_files: usize) -> Vec<Vec<FileEntry>> {
    let mut batches = Vec::new();
    let mut current_batch = Vec::new();
    let mut current_size: usize = 0;

    for file in files {
        let file_size = file.content.len() + file.path.len() + 20; // + header overhead

        if (current_batch.len() >= max_files || current_size + file_size > max_chars)
            && !current_batch.is_empty()
        {
            batches.push(std::mem::take(&mut current_batch));
            current_size = 0;
        }

        current_size += file_size;
        current_batch.push(file.clone());
    }

    if !current_batch.is_empty() {
        batches.push(current_batch);
    }

    batches
}

/// Format a batch of files for the LLM prompt.
#[allow(clippy::format_push_string)]
pub fn format_batch_for_prompt(files: &[FileEntry]) -> String {
    let mut output = String::new();

    for file in files {
        output.push_str(&format!("=== {} ===\n", file.path));
        for (i, line) in file.content.lines().enumerate() {
            output.push_str(&format!("{:>5} | {}\n", i + 1, line));
        }
        output.push('\n');
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed_into_the_scan() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("creds"), "SECRETLINE password\n").unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("real.py"), "print(1)\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("creds"), root.path().join("leak.py"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path().join("creds"), root.path().join("creds"))
            .unwrap();
        let files = walk_project(root.path(), &[], &[], &[]).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, vec!["real.py"]);
        assert!(files.iter().all(|f| !f.content.contains("SECRETLINE")));
    }
}
