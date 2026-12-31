//! Symbol index engine — persistent SQLite-backed symbol store.
//!
//! Build, query, and maintain a symbol index for code intelligence.
//! Uses regex-based extraction (same approach as `engine/context/extraction.rs`)
//! stored in SQLite with FTS5 for fast full-text search.

pub mod arch;
#[cfg(feature = "tree-sitter")]
mod ast;
/// Comment-node spans for the scanners (`engine::comment_context`): the only
/// ast items used outside the index.
#[cfg(feature = "tree-sitter")]
pub use ast::{get_language, parse};
pub mod brain;
#[cfg(feature = "tree-sitter")]
mod callee;
mod dead_filters;
mod edge;
mod extract;
pub mod graph;
pub(crate) mod imports;
#[cfg(feature = "tree-sitter")]
mod matcher;
mod mentions;
pub mod queries;
pub mod schema;
pub mod session;
pub mod std_names;
mod symbols;
mod text;
pub mod vector;

use std::collections::HashMap;
use std::path::Path;

use rayon::prelude::*;
use rusqlite::Connection;
#[cfg(test)]
use sha2::{Digest, Sha256};
use tracing::{debug, info};

pub use symbols::{SearchOutcome, SearchResult, SymbolKind, SymbolQuery};

/// Open or create the **global** symbol index database.
///
/// All projects share a single SQLite database at `~/.codecora/cora-code/cora.db`.
/// Project isolation is handled via the `project_id` foreign key.
pub fn open_global_index() -> anyhow::Result<Connection> {
    crate::data_dir::ensure_data_dir()?;
    open_index_at(&crate::data_dir::graph_db_path())
}

/// Open (creating if absent) the index database at `db_path`, apply the
/// standard PRAGMAs and run migrations.
///
/// This is the single place that opens an index connection; the production path
/// goes through [`open_global_index`], tests may point it at a temp file.
pub fn open_index_at(db_path: &Path) -> anyhow::Result<Connection> {
    let mut conn = Connection::open(db_path)?;
    // One opener at a time: PRAGMA journal_mode and migrations on the same file
    // must not interleave, neither between threads (#604) nor processes (#876).
    let _guard = schema::open_lock();
    let _file_guard = lock_open_file(db_path)?;
    apply_pragmas(&mut conn)?;
    schema::run_migrations_locked(&conn)?;

    debug!("Opened index at {}", db_path.display());
    Ok(conn)
}

/// Exclusive lock on `<db>.lock` between processes, released when the file is
/// dropped. An error when it stays taken for as long as [`wait_for_writer`]
/// allows: opening anyway would run migrations next to the holder's. `None` when
/// the file system has no locks, which leaves only SQLite's own.
fn lock_open_file(db_path: &Path) -> anyhow::Result<Option<std::fs::File>> {
    let mut path = db_path.as_os_str().to_owned();
    path.push(".lock");
    let unavailable = |e: std::io::Error| {
        debug!("could not lock {}: {e}", Path::new(&path).display());
        Ok(None)
    };
    let file = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) => return unavailable(e),
    };
    let mut tries = 0;
    while let Err(e) = fs2::FileExt::try_lock_exclusive(&file) {
        if e.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
            return unavailable(e);
        }
        anyhow::ensure!(
            wait_for_writer(tries),
            "another cora process is still opening the index; try again when it is done"
        );
        tries += 1;
    }
    Ok(Some(file))
}

/// How often a blocked process looks again, and how often in all: 10 seconds, so
/// that queries, reviews and git hooks never hang behind an index run.
const WRITER_POLL: std::time::Duration = std::time::Duration::from_millis(50);
const WRITER_TRIES: i32 = 10 * 20;
/// The same while [`wait_long_for_writers`] is on: 5 minutes.
const LONG_WRITER_TRIES: i32 = 5 * 60 * 20;

static LONG_WAIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Let this process queue behind other writers instead of failing. For commands
/// whose job is to write the index: another project's run holds the lock for as
/// long as its write takes (#876).
pub(crate) fn wait_long_for_writers(on: bool) {
    LONG_WAIT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// SQLite busy handler: `tries` is the number of earlier calls for this lock.
fn wait_for_writer(tries: i32) -> bool {
    let long = LONG_WAIT.load(std::sync::atomic::Ordering::Relaxed);
    if long && tries == 20 {
        eprintln!("Waiting for another cora process that is writing the index...");
    }
    std::thread::sleep(WRITER_POLL);
    tries
        < if long {
            LONG_WRITER_TRIES
        } else {
            WRITER_TRIES
        }
}

/// Start a write transaction. It takes the write lock right away: a transaction
/// that reads first and writes later fails without waiting when another
/// connection wrote in between.
pub(crate) fn write_transaction(conn: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

/// The one PRAGMA set every read-write index connection uses.
pub fn apply_pragmas(conn: &mut Connection) -> anyhow::Result<()> {
    // First: wait for a competing connection instead of failing with
    // "database is locked" while switching the journal mode.
    conn.busy_handler(Some(wait_for_writer))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA foreign_keys=ON;\
         PRAGMA synchronous=NORMAL;\
         PRAGMA cache_size=-65536;\
         PRAGMA mmap_size=268435456;\
         PRAGMA temp_store=MEMORY;",
    )?;
    Ok(())
}

/// Resolve the `project_id` for a given root path, creating the project row if needed.
pub fn ensure_project(conn: &Connection, root: &Path) -> anyhow::Result<i64> {
    let root_str = root.to_string_lossy().to_string();
    schema::get_or_create_project(conn, &root_str)
}

/// Detect the project root by walking up from `start` looking for marker files.
///
/// Resolution order:
/// 1. `.cora.yaml` — explicit user override, always wins immediately.
/// 2. A `Cargo.toml` declaring a `[workspace]` section — a Rust workspace root
///    beats a nested member crate's plain `Cargo.toml`, so indexing from inside
///    `crates/*` and resolving from the repo root land on the same project (#522).
/// 3. The first plain marker (`Cargo.toml`, `package.json`, `.git`) as fallback.
///
/// The walk never climbs past a git repository boundary, so an unrelated
/// `[workspace]` outside the repo cannot hijack resolution.
pub fn resolve_project_root(start: &Path) -> Option<std::path::PathBuf> {
    let dir = if start.is_file() {
        start.parent()?
    } else {
        start
    };

    let mut current = dir.to_path_buf();
    let mut fallback: Option<std::path::PathBuf> = None;
    loop {
        // 1. Explicit cora config wins immediately.
        if current.join(".cora.yaml").is_file() {
            debug!(root = %current.display(), marker = ".cora.yaml", "detected project root");
            return Some(current);
        }

        // 2. Cargo workspace root beats a nested member crate manifest.
        let cargo_toml = current.join("Cargo.toml");
        if cargo_toml.is_file()
            && std::fs::read_to_string(&cargo_toml)
                .map(|s| s.contains("[workspace"))
                .unwrap_or(false)
        {
            debug!(root = %current.display(), marker = "[workspace] Cargo.toml", "detected project root");
            return Some(current);
        }

        // 3. First plain marker is the fallback (original behavior).
        if fallback.is_none() {
            const MARKERS: &[&str] = &["Cargo.toml", "package.json", ".git"];
            for marker in MARKERS {
                if current.join(marker).exists() {
                    fallback = Some(current.clone());
                    break;
                }
            }
        }

        // Repo boundary: stop AFTER giving this directory its own chance to
        // match above (a repo root can legitimately be the workspace root).
        if current.join(".git").exists() {
            break;
        }
        match current.parent() {
            Some(parent) if parent != current => current = parent.to_path_buf(),
            _ => break,
        }
    }

    if let Some(root) = &fallback {
        debug!(root = %root.display(), "detected project root");
    }
    fallback
}

#[cfg(test)]
/// Index a single file: extract symbols and store in the database.
/// Test-only — production uses `index_project_with_id` with batch fingerprinting.
pub fn index_file(
    conn: &Connection,
    project_id: i64,
    file_path: &str,
    content: &str,
    language: &str,
) -> anyhow::Result<usize> {
    let fingerprint = file_fingerprint(content);
    let extracted = extract::extract_all(content, language, file_path);

    let tx = write_transaction(conn)?;
    let count = index_file_in_tx(
        &tx,
        project_id,
        file_path,
        &fingerprint,
        language,
        &extracted,
        &text::symbol_sources(content, file_path, &extracted.symbols),
    )?;

    tx.commit()?;

    debug!(
        "Indexed {file_path}: {count} symbols, {} call edges ({language})",
        extracted.calls.len()
    );
    Ok(count)
}

/// Write extracted data for a single file within an existing transaction.
/// Does NOT commit — caller is responsible for `tx.commit()`.
fn index_file_in_tx(
    tx: &rusqlite::Transaction,
    project_id: i64,
    file_path: &str,
    fingerprint: &str,
    language: &str,
    extracted: &extract::ExtractedAll,
    sources: &[text::SymbolSource],
) -> anyhow::Result<usize> {
    // Delete existing symbols for this file within this project
    tx.execute(
        "DELETE FROM symbols WHERE file = ?1 AND project_id = ?2",
        rusqlite::params![file_path, project_id],
    )?;

    // Upsert file fingerprint
    tx.execute(
        "INSERT INTO files (path, fingerprint, last_indexed, language, symbol_count, project_id)
         VALUES (?1, ?2, datetime('now'), ?3, ?4, ?5)
         ON CONFLICT(project_id, path) DO UPDATE SET
           fingerprint = excluded.fingerprint,
           last_indexed = excluded.last_indexed,
           language = excluded.language,
           symbol_count = excluded.symbol_count",
        rusqlite::params![
            file_path,
            fingerprint,
            language,
            extracted.symbols.len() as i64,
            project_id
        ],
    )?;

    // Batch INSERT symbols using prepared statement
    let count = extracted.symbols.len();
    if !extracted.symbols.is_empty() {
        let mut stmt = tx.prepare(
            "INSERT INTO symbols (name, kind, file, line, signature, language, project_id, parent, is_test)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        let mut text_stmt =
            tx.prepare("INSERT INTO symbol_text (rowid, project, text) VALUES (?1, ?2, ?3)")?;
        let project = text::project_key(project_id);
        for (sym, source) in extracted.symbols.iter().zip(sources) {
            stmt.execute(rusqlite::params![
                sym.name,
                sym.kind.as_str(),
                sym.file,
                sym.line as i64,
                sym.signature,
                language,
                project_id,
                sym.parent,
                source.is_test,
            ])?;
            if !source.text.is_empty() {
                text_stmt.execute(rusqlite::params![
                    tx.last_insert_rowid(),
                    project,
                    source.text
                ])?;
            }
        }
    }

    // Clear and insert call graph edges
    tx.execute(
        "DELETE FROM call_graph WHERE file = ?1 AND project_id = ?2",
        rusqlite::params![file_path, project_id],
    )?;
    if !extracted.calls.is_empty() {
        let mut stmt = tx.prepare(
            "INSERT INTO call_graph (caller, callee, file, line, project_id, qualifier, caller_type) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
        )?;
        for site in &extracted.calls {
            stmt.execute(rusqlite::params![
                site.caller,
                site.callee,
                site.file,
                site.line as i64,
                project_id,
                site.qualifier,
                site.caller_type,
            ])?;
        }
    }

    // Clear and insert knowledge graph edges (tree-sitter only)
    #[cfg(feature = "tree-sitter")]
    {
        tx.execute(
            "DELETE FROM edges WHERE file = ?1 AND project_id = ?2",
            rusqlite::params![file_path, project_id],
        )?;
        if !extracted.kg_edges.is_empty() {
            let mut stmt = tx.prepare(
                "INSERT INTO edges (source, kind, target, file, line, project_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            )?;
            for e in &extracted.kg_edges {
                stmt.execute(rusqlite::params![
                    e.source,
                    e.kind.as_str(),
                    e.target,
                    e.file,
                    e.line as i64,
                    project_id,
                ])?;
            }
        }
    }

    Ok(count)
}

/// Load all file fingerprints for a project in a single query.
/// Returns `HashMap<file_path, fingerprint>` — O(1) lookup per file
/// instead of N individual DB roundtrips.
fn load_all_fingerprints(
    conn: &Connection,
    project_id: i64,
) -> anyhow::Result<HashMap<String, String>> {
    let mut stmt = conn.prepare("SELECT path, fingerprint FROM files WHERE project_id = ?1")?;
    let map: HashMap<String, String> = stmt
        .query_map([project_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(map)
}

/// Exclusion patterns for indexing = review's `ignore.files` plus
/// `index.skip_files`, so every index entry point (index, watch, serve) honors
/// the same ignores (#521). `None` when no config could be loaded.
pub fn skip_patterns_from_config(
    config: Option<&crate::config::schema::Config>,
) -> Option<Vec<String>> {
    config.map(|c| {
        let mut pats = c.ignore.files.clone();
        pats.extend(c.rules_config.index_skip_files.iter().cloned());
        pats.dedup();
        pats
    })
}

/// Index a project directory with NO skip patterns, respecting .gitignore.
/// Test-only: production entry points must go through
/// `index_project_with_skip` with the resolved config.
#[cfg(test)]
pub fn index_project(conn: &Connection, root: &Path, verbose: bool) -> anyhow::Result<IndexStats> {
    index_project_with_id(conn, ensure_project(conn, root)?, root, verbose, None, None)
}

/// Index a project directory, honoring skip patterns (glob `*`/`**`, matched
/// against paths relative to the project root).
///
/// Patterns do two things:
/// 1. Files matching are EXCLUDED from indexing entirely (#521), so index
///    consumers like dead-code and review's index scanners never see them.
/// 2. The pattern list is hashed into the DB; a change forces a full
///    re-index so previously indexed-but-now-excluded files get purged.
pub fn index_project_with_skip(
    conn: &Connection,
    root: &Path,
    verbose: bool,
    skip_patterns: Option<&[String]>,
) -> anyhow::Result<IndexStats> {
    index_project_filtered(conn, root, verbose, skip_patterns, None)
}

/// [`index_project_with_skip`] restricted to files for which `include`
/// (called with the root-relative path) returns true. Files that fail the
/// predicate are neither read nor re-indexed, but still count as present on
/// disk, so their stored rows are not pruned. `None` means every file.
pub fn index_project_filtered(
    conn: &Connection,
    root: &Path,
    verbose: bool,
    skip_patterns: Option<&[String]>,
    include: Option<&dyn Fn(&str) -> bool>,
) -> anyhow::Result<IndexStats> {
    let project_id = ensure_project(conn, root)?;

    // Config hash invalidation: if skip_patterns changed, clear fingerprints
    if let Some(patterns) = skip_patterns {
        let new_hash = schema::compute_index_config_hash(patterns);
        let stored_hash = |conn: &Connection| -> Option<String> {
            conn.query_row(
                "SELECT index_config_hash FROM projects WHERE id = ?1",
                rusqlite::params![project_id],
                |row| row.get(0),
            )
            .ok()
            .flatten()
        };

        if stored_hash(conn).as_deref() != Some(&new_hash) {
            let tx = write_transaction(conn)?;
            // Another process may have done this while we waited for the lock;
            // clearing again would throw its work away.
            if stored_hash(&tx).as_deref() != Some(&new_hash) {
                if verbose {
                    eprintln!("  ↻ Config changed — invalidating fingerprints for full re-index");
                }
                // Clear the fingerprints to force a re-index, and the symbols and
                // edges so they are rebuilt from scratch.
                for table in ["files", "symbols", "edges", "call_graph"] {
                    tx.execute(
                        &format!("DELETE FROM {table} WHERE project_id = ?1"),
                        rusqlite::params![project_id],
                    )?;
                }
                brain::mark_outdated(&tx, project_id)?;
                tx.execute(
                    "UPDATE projects SET index_config_hash = ?1 WHERE id = ?2",
                    rusqlite::params![new_hash, project_id],
                )?;
            }
            tx.commit()?;
        }
    }

    index_project_with_id(conn, project_id, root, verbose, skip_patterns, include)
}

/// What one source file adds to the index.
struct ExtractedFile<'a> {
    path: &'a str,
    language: &'a str,
    fingerprint: &'a str,
    extracted: extract::ExtractedAll,
    /// Per symbol, in the order of `extracted.symbols`.
    sources: Vec<text::SymbolSource>,
}

/// Internal: index a project with an already-resolved `project_id`.
fn index_project_with_id(
    conn: &Connection,
    project_id: i64,
    root: &Path,
    verbose: bool,
    skip_patterns: Option<&[String]>,
    include: Option<&dyn Fn(&str) -> bool>,
) -> anyhow::Result<IndexStats> {
    let mut stats = IndexStats::default();
    let skip_matcher = skip_patterns.map(crate::engine::path_match::PathMatcher::new);
    // Every indexable file seen on disk this run (post language + skip
    // filters). Anything stored for the project but absent here is stale.
    let mut walked: std::collections::HashSet<String> = std::collections::HashSet::new();

    // Collect files to index
    let mut files_to_index: Vec<(String, String, String, String)> = Vec::new(); // (rel_str, content, language, cheap_fp)

    // Batch-load all fingerprints in ONE query — eliminates N per-file DB roundtrips.
    let stored_fingerprints = load_all_fingerprints(conn, project_id).unwrap_or_default();

    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .build();

    for entry in walker {
        let entry = entry?;
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }

        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel_str = rel.to_string_lossy().to_string();

        let language = crate::engine::diff_parser::detect_language(&rel_str);
        if language == "unknown" || language == "text" {
            continue;
        }

        // Config-driven exclusion (#521): honor ignore.files /
        // index_skip_files so dead-code, review index scanners, and brain
        // never see these files.
        if skip_matcher.as_ref().is_some_and(|m| m.is_match(&rel_str)) {
            stats.files_excluded += 1;
            continue;
        }

        stats.files_scanned += 1;
        walked.insert(rel_str.clone());

        // Caller-supplied restriction (watch --filter / changed files only).
        if include.is_some_and(|f| !f(&rel_str)) {
            continue;
        }

        // Compute mtime:size fingerprint — cheap, no file read needed.
        // metadata() is a stat() call, ~microseconds per file.
        let metadata = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let size = metadata.len();
        let cheap_fp = format!("v{EXTRACTOR_VERSION}:{mtime}:{size}");

        // O(1) hashmap lookup — skip file entirely if unchanged
        if let Some(stored) = stored_fingerprints.get(&rel_str) {
            if *stored == cheap_fp {
                stats.files_skipped += 1;
                continue;
            }
        }

        // Only read file content when we know it changed
        let content = match crate::engine::scanner::read_text(path) {
            Ok(c) => c,
            Err(_) => {
                // Not readable as text (any more): symbols stored for an
                // earlier version are pruned below instead of staying stale.
                walked.remove(&rel_str);
                continue;
            }
        };

        files_to_index.push((rel_str, content, language.to_string(), cheap_fp));
    }

    if !files_to_index.is_empty() {
        // ── Phase 1: Parallel extraction (CPU-bound tree-sitter + regex) ───
        // Rayon par_iter distributes file parsing across all CPU cores.
        // extract_all is CPU-bound (~4ms/file) and fully thread-safe.
        let t_extract = std::time::Instant::now();
        let extracted_files: Vec<ExtractedFile> = files_to_index
            .par_iter()
            .map(|(rel_str, content, language, cheap_fp)| {
                let mut extracted = extract::extract_all(content, language, rel_str);
                // Detect HTTP route edges and append to kg_edges
                extracted
                    .kg_edges
                    .extend(extract::detect_routes(content, language, rel_str));
                ExtractedFile {
                    sources: text::symbol_sources(content, rel_str, &extracted.symbols),
                    extracted,
                    path: rel_str,
                    language,
                    fingerprint: cheap_fp,
                }
            })
            .collect();
        let extract_ms = t_extract.elapsed().as_millis();

        // ── Phase 2: Serial SQLite writes (single transaction) ─────────
        let t_db = std::time::Instant::now();
        let tx = write_transaction(conn)?;

        // The names of the new symbols are added to the full-text index in one
        // statement below: a trigger per row writes far more.
        tx.execute_batch("DROP TRIGGER IF EXISTS symbols_fts_insert;")?;
        let last_id: i64 =
            tx.query_row("SELECT COALESCE(MAX(id), 0) FROM symbols", [], |r| r.get(0))?;

        for f in &extracted_files {
            match index_file_in_tx(
                &tx,
                project_id,
                f.path,
                f.fingerprint,
                f.language,
                &f.extracted,
                &f.sources,
            ) {
                Ok(n) => {
                    stats.files_indexed += 1;
                    stats.symbols_indexed += n;
                }
                Err(e) => {
                    stats.errors += 1;
                    if verbose {
                        eprintln!("  ⚠ Failed to index {}: {e}", f.path);
                    }
                }
            }
        }

        tx.execute(
            "INSERT INTO symbols_fts(rowid, name, signature, file)
             SELECT id, name, signature, file FROM symbols WHERE id > ?1",
            [last_id],
        )?;
        tx.execute_batch(
            "CREATE TRIGGER symbols_fts_insert AFTER INSERT ON symbols
             BEGIN
                 INSERT INTO symbols_fts(rowid, name, signature, file)
                 VALUES (new.id, new.name, new.signature, new.file);
             END;",
        )?;

        brain::mark_outdated(&tx, project_id)?;
        tx.commit()?;
        tracing::debug!(
            "extract={}ms (rayon), db={}ms, files={}",
            extract_ms,
            t_db.elapsed().as_millis(),
            files_to_index.len()
        );
    }

    // Drop rows for files deleted, gitignored, or newly excluded since the
    // last run so symbols/call graph/edges never outlive their source file.
    let stale: Vec<String> = stored_fingerprints
        .keys()
        .filter(|p| !walked.contains(*p))
        .cloned()
        .collect();
    stats.files_pruned = prune_paths(conn, project_id, &stale)?;

    // Update project's last_indexed timestamp. Only informational, so another
    // writer holding the lock must not fail the run or skip the embedding step.
    if let Err(e) = conn.execute(
        "UPDATE projects SET last_indexed = datetime('now') WHERE id = ?1",
        rusqlite::params![project_id],
    ) {
        tracing::debug!("could not store last_indexed: {e}");
    }

    info!(
        "Index complete: {} files scanned, {} indexed, {} symbols, {} errors",
        stats.files_scanned, stats.files_indexed, stats.symbols_indexed, stats.errors
    );

    // Embed symbols into vector index for brain search — when files changed,
    // or when the stored index cannot serve keyed search after reload
    // (legacy pre-0.3.0 vecq file, vecq #542: if all files are unchanged this
    // would be the only chance to re-embed — without it the vector signal
    // stays dead until a file actually changes).
    // A change of embedding model (for example the first run after the code
    // model became the default) also needs a re-embed, files unchanged or not.
    if stats.files_indexed > 0
        || stats.files_pruned > 0
        || brain::project_needs_embedding(conn, project_id)
    {
        match brain::embed_project(conn, project_id) {
            Ok(n) => {
                stats.embedded_symbols = Some(n);
                info!("Brain: embedded {n} symbols");
            }
            Err(e) => {
                if verbose {
                    eprintln!("  ⚠ Embedding failed (non-fatal): {e}");
                }
                tracing::warn!("Embedding failed: {e}");
            }
        }
    }

    Ok(stats)
}

/// Search the symbol index using FTS5 full-text search, scoped to a project.
pub fn search(
    conn: &Connection,
    project_id: i64,
    query: &SymbolQuery,
) -> anyhow::Result<Vec<SearchResult>> {
    symbols::search(conn, project_id, query)
}

/// Search the symbol index and report the number of matches before `limit`.
pub fn search_with_total(
    conn: &Connection,
    project_id: i64,
    query: &SymbolQuery,
) -> anyhow::Result<SearchOutcome> {
    symbols::search_with_total(conn, project_id, query)
}

/// Get index statistics for a specific project.
pub fn index_stats(conn: &Connection, project_id: i64) -> anyhow::Result<IndexSummary> {
    let total_symbols: i64 = conn.query_row(
        "SELECT COUNT(*) FROM symbols WHERE project_id = ?1",
        rusqlite::params![project_id],
        |row| row.get(0),
    )?;
    let total_files: i64 = conn.query_row(
        "SELECT COUNT(*) FROM files WHERE project_id = ?1",
        rusqlite::params![project_id],
        |row| row.get(0),
    )?;
    let db_size: i64 = {
        let page_size: i64 = conn
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap_or(4096);
        let page_count: i64 = conn
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap_or(0);
        page_size * page_count
    };

    let mut kind_counts: HashMap<String, usize> = HashMap::new();
    let mut stmt =
        conn.prepare("SELECT kind, COUNT(*) FROM symbols WHERE project_id = ?1 GROUP BY kind")?;
    let rows = stmt.query_map(rusqlite::params![project_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
    })?;
    for row in rows {
        let (kind, count) = row?;
        kind_counts.insert(kind, count);
    }

    let mut lang_counts: HashMap<String, usize> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT language, COUNT(*) FROM symbols WHERE project_id = ?1 GROUP BY language",
    )?;
    let rows = stmt.query_map(rusqlite::params![project_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
    })?;
    for row in rows {
        let (lang, count) = row?;
        lang_counts.insert(lang, count);
    }

    Ok(IndexSummary {
        total_symbols: total_symbols as usize,
        total_files: total_files as usize,
        db_size_bytes: db_size as u64,
        symbols_by_kind: kind_counts,
        symbols_by_language: lang_counts,
    })
}

/// Remove symbols for files that no longer exist on disk, scoped to a project.
pub fn prune_deleted(conn: &Connection, project_id: i64, root: &Path) -> anyhow::Result<usize> {
    let mut stmt = conn.prepare("SELECT path FROM files WHERE project_id = ?1")?;
    let paths: Vec<String> = stmt
        .query_map(rusqlite::params![project_id], |row| row.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .collect();

    let to_prune: Vec<String> = paths
        .into_iter()
        .filter(|path| !root.join(path).exists())
        .collect();

    prune_paths(conn, project_id, &to_prune)
}

/// Delete all index data (symbols, call graph, edges, file row) for the given
/// project-relative paths in a single transaction. Returns the number of files.
fn prune_paths(conn: &Connection, project_id: i64, paths: &[String]) -> anyhow::Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }

    let tx = write_transaction(conn)?;
    for path in paths {
        for table in ["symbols", "call_graph", "edges"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE file = ?1 AND project_id = ?2"),
                rusqlite::params![path, project_id],
            )?;
        }
        tx.execute(
            "DELETE FROM files WHERE path = ?1 AND project_id = ?2",
            rusqlite::params![path, project_id],
        )?;
    }
    brain::mark_outdated(&tx, project_id)?;
    tx.commit()?;

    info!("Pruned {} deleted files from index", paths.len());
    Ok(paths.len())
}

#[cfg(test)]
/// Compute a SHA-256 fingerprint for file content (test-only).
fn file_fingerprint(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Version of what the extractors record. It is part of every file fingerprint,
/// so bumping it makes the next `cora index` re-extract every file once, including
/// files that did not change (#803). Bump it whenever an extractor starts to
/// record symbols or edges it did not record before, or stops recording wrong ones.
///
/// History: 2 records function values passed as arguments and the functions named in
/// serde attributes as calls (#802). 3 records the parent scope of each definition
/// (#807). 4 records the contents of Rust `mod name { .. }` blocks and the default
/// methods of traits (#877). 5 records calls and methods for every AST language, and
/// reads `.cs`, `.tsx` and C++ headers with their own grammar (#878). 7 records which
/// symbols are test code (#890). 8 records the routes of Python and JavaScript files
/// and no longer records other Go calls as routes (#904).
const EXTRACTOR_VERSION: u32 = 8;

/// Statistics from an index build run.
#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    pub files_scanned: usize,
    pub files_indexed: usize,
    pub files_skipped: usize,
    /// Files excluded by config skip patterns (ignore.files / index.skip_files).
    pub files_excluded: usize,
    /// Stale files (deleted / ignored / newly excluded) removed from the index.
    pub files_pruned: usize,
    pub symbols_indexed: usize,
    pub errors: usize,
    pub embedded_symbols: Option<usize>,
}

/// Summary of the current index state.
#[derive(Debug, Clone)]
pub struct IndexSummary {
    pub total_symbols: usize,
    pub total_files: usize,
    pub db_size_bytes: u64,
    pub symbols_by_kind: HashMap<String, usize>,
    pub symbols_by_language: HashMap<String, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        schema::run_migrations(&conn).unwrap();
        conn
    }

    /// Create a test project and return its project_id.
    fn test_project(conn: &Connection) -> i64 {
        schema::get_or_create_project(conn, "/tmp/test-project").unwrap()
    }

    /// The step that updates the vectors can be skipped (another process has the
    /// lock), so the change of the symbols itself has to leave a note.
    #[test]
    fn a_change_of_symbols_marks_the_vectors_as_outdated() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        schema::run_migrations(&conn).unwrap();
        let pid = ensure_project(&conn, dir.path()).unwrap();
        let run = || {
            conn.execute("UPDATE projects SET vectors_stamp = 'x'", [])
                .unwrap();
            index_project_with_id(&conn, pid, dir.path(), false, None, None).unwrap();
            let stamp: String = conn
                .query_row("SELECT vectors_stamp FROM projects", [], |r| r.get(0))
                .unwrap();
            stamp
        };
        std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
        assert_eq!(run(), "outdated:x");
        assert_eq!(run(), "x", "nothing changed");
        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        assert_eq!(run(), "outdated:x");
        brain::mark_outdated(&conn, pid).unwrap();
        let once: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM projects WHERE vectors_stamp = 'outdated:x'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(once, 1, "marked twice is marked once");
    }

    #[test]
    fn test_open_and_migrate() {
        let conn = mem_conn();
        // Tables should exist
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn test_index_rust_file() {
        let conn = mem_conn();
        let project_id = test_project(&conn);
        let code = r#"
use std::collections::HashMap;

pub struct Cache {
    inner: HashMap<String, String>,
}

impl Cache {
    pub fn new() -> Self {
        Self { inner: HashMap::new() }
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        self.inner.get(key)
    }
}
"#;
        let count = index_file(&conn, project_id, "src/cache.rs", code, "rs").unwrap();
        assert!(count > 0, "Should extract symbols from Rust code");
    }

    #[test]
    fn test_search() {
        let conn = mem_conn();
        let project_id = test_project(&conn);
        let code = r#"
pub fn authenticate(token: &str) -> bool {
    false
}

pub struct AuthService {
    secret: String,
}
"#;
        index_file(&conn, project_id, "src/auth.rs", code, "rs").unwrap();

        let query = SymbolQuery::text("authenticate");
        let results = search(&conn, project_id, &query).unwrap();
        assert!(!results.is_empty());
        assert!(results[0].symbol.name.contains("authenticate"));
    }

    /// #807: two same-named methods on different types carry their parent
    /// scope, so `explore` output tells `Account#balance` from `Wallet#balance`.
    /// Parent scope needs the tree-sitter extractor; the regex fallback
    /// cannot compute it (see the "Check" job).
    #[cfg(feature = "tree-sitter")]
    #[test]
    fn test_same_named_methods_differ_by_parent() {
        let conn = mem_conn();
        let project_id = test_project(&conn);
        let code = r#"
pub struct Account {
    cents: i64,
}

pub struct Wallet {
    cents: i64,
}

impl Account {
    pub fn balance(&self) -> i64 {
        self.cents
    }
}

impl Wallet {
    pub fn balance(&self) -> i64 {
        self.cents
    }
}
"#;
        index_file(&conn, project_id, "src/ledger.rs", code, "rs").unwrap();

        let results = search(&conn, project_id, &SymbolQuery::text("balance")).unwrap();
        let mut display_names: Vec<String> = results
            .iter()
            .filter(|r| r.symbol.name == "balance")
            .map(|r| r.symbol.qualified_name())
            .collect();
        display_names.sort();
        assert_eq!(
            display_names,
            vec!["Account#balance".to_string(), "Wallet#balance".to_string()],
            "same-named methods on different types must be told apart by parent"
        );
    }

    #[test]
    fn test_index_stats() {
        let conn = mem_conn();
        let project_id = test_project(&conn);
        index_file(&conn, project_id, "a.rs", "fn foo() {}", "rs").unwrap();
        index_file(&conn, project_id, "b.rs", "struct Bar {}", "rs").unwrap();

        let stats = index_stats(&conn, project_id).unwrap();
        assert!(stats.total_symbols >= 2);
        assert_eq!(stats.total_files, 2);
        assert!(stats.symbols_by_kind.contains_key("function"));
        assert!(stats.symbols_by_kind.contains_key("struct"));
    }

    #[test]
    fn test_prune_deleted() {
        let conn = mem_conn();
        let project_id = test_project(&conn);
        index_file(&conn, project_id, "gone.rs", "fn removed() {}", "rs").unwrap();

        // Create temp dir to use as root
        let tmp = tempfile::tempdir().unwrap();
        // gone.rs doesn't exist in temp dir → should be pruned
        let deleted = prune_deleted(&conn, project_id, tmp.path()).unwrap();
        assert_eq!(deleted, 1);

        let stats = index_stats(&conn, project_id).unwrap();
        assert_eq!(stats.total_symbols, 0);
    }

    /// Regression (#521): skip patterns must EXCLUDE files from indexing
    /// (previously they only invalidated fingerprints), so dead-code and
    /// review's index scanners stop reporting matches from ignored dirs.
    #[test]
    fn test_skip_patterns_exclude_files_from_index() {
        let conn = mem_conn();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir(root.join("examples")).unwrap();
        std::fs::write(
            root.join("examples").join("demo.py"),
            "def client_method():\n    pass\n",
        )
        .unwrap();
        std::fs::write(root.join("core.py"), "def core_fn():\n    pass\n").unwrap();

        // First run: no patterns → everything indexed.
        let stats = index_project_with_skip(&conn, &root, false, Some(&[])).unwrap();
        assert_eq!(stats.files_scanned, 2);
        assert_eq!(stats.files_excluded, 0);

        // Second run WITH a pattern: examples/ excluded via full re-index…
        let pats = vec!["examples/**".to_string()];
        let stats = index_project_with_skip(&conn, &root, false, Some(&pats)).unwrap();
        assert_eq!(stats.files_excluded, 1);
        assert!(stats.files_indexed > 0, "remaining files get re-indexed");

        let pid = ensure_project(&conn, &root).unwrap();
        let summary = index_stats(&conn, pid).unwrap();
        assert_eq!(
            summary.total_files, 1,
            "only core.py remains indexed after exclusion"
        );
    }

    #[test]
    fn test_reindex_replaces_symbols() {
        let conn = mem_conn();
        let project_id = test_project(&conn);
        index_file(&conn, project_id, "test.rs", "fn old_name() {}", "rs").unwrap();
        index_file(&conn, project_id, "test.rs", "fn new_name() {}", "rs").unwrap();

        let stats = index_stats(&conn, project_id).unwrap();
        // Should have 1 symbol (replaced, not 2)
        assert_eq!(stats.total_symbols, 1);
    }

    #[test]
    fn test_resolve_project_root_finds_cargo_toml() {
        // CWD of the test process is the crate root — Cargo.toml exists here.
        let cwd = std::env::current_dir().unwrap();
        let root = resolve_project_root(&cwd);
        assert!(root.is_some(), "should find project root from CWD");
        let root = root.unwrap();
        assert!(
            root.join("Cargo.toml").exists(),
            "resolved root should contain Cargo.toml"
        );
    }

    #[test]
    fn test_resolve_project_root_finds_cora_yaml() {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(root.join(".cora.yaml"), "version: 1\n").unwrap();
        let subdir = root.join("src").join("deep").join("nested");
        std::fs::create_dir_all(&subdir).unwrap();
        let resolved = resolve_project_root(&subdir);
        assert_eq!(resolved, Some(root));
    }

    #[test]
    fn test_resolve_project_root_returns_none_in_tmp() {
        // /tmp itself should have no markers (or at least a very deep /tmp subdirectory
        // that we create and then check).
        let tmp = tempfile::TempDir::new().unwrap();
        // Create a deep directory with no markers.
        let deep = tmp.path().join("a").join("b").join("c");
        std::fs::create_dir_all(&deep).unwrap();
        // Walk up from `deep` — tempfile dirs are under /tmp which typically has no
        // Cargo.toml/.cora.yaml/.git. If it does find one we just skip this assertion.
        let resolved = resolve_project_root(&deep);
        // #861: TMPDIR is not always a clean /tmp — agent sandboxes and dev
        // machines put it under directories that ARE project roots (e.g. a
        // package.json at the sandbox root), which the old /tmp-only guard
        // never saw. Skip when ANY ancestor of the tmp dir carries a marker;
        // the None path stays asserted on clean machines.
        const MARKERS: &[&str] = &[".cora.yaml", "Cargo.toml", "package.json", ".git"];
        let polluted = tmp
            .path()
            .ancestors()
            .any(|dir| MARKERS.iter().any(|m| dir.join(m).exists()));
        if !polluted {
            assert!(
                resolved.is_none(),
                "should not find project root in empty tmp dir, got {resolved:?}"
            );
        }
    }

    /// Regression (#522): running `cora index` from inside a workspace member
    /// crate must resolve to the WORKSPACE root (the member's plain
    /// `Cargo.toml` is not the project root), so CLI and MCP agree on one
    /// project_id instead of silently creating two.
    #[test]
    fn test_resolve_project_root_prefers_workspace_root() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        let member = ws.join("crates").join("app");
        std::fs::create_dir_all(&member).unwrap();

        std::fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
        std::fs::write(member.join("src.rs"), "fn main() {}\n").unwrap();

        let resolved = resolve_project_root(&member);
        assert_eq!(
            resolved.as_deref(),
            Some(ws.as_path()),
            "workspace root should win over a member crate's plain Cargo.toml"
        );
    }

    /// An explicit `.cora.yaml` anywhere along the walk always wins — it is a
    /// deliberate user override of project-root detection.
    #[test]
    fn test_resolve_project_root_cora_yaml_wins_over_workspace() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        let member = ws.join("crates").join("app");
        std::fs::create_dir_all(&member).unwrap();

        std::fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        std::fs::write(ws.join(".cora.yaml"), "version: 1\n").unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
        std::fs::write(member.join(".cora.yaml"), "version: 1\n").unwrap();

        let resolved = resolve_project_root(&member);
        assert_eq!(resolved.as_deref(), Some(member.as_path()));
    }

    /// Root detection must not climb above a git repository boundary: an
    /// unrelated `[workspace]` Cargo.toml outside the repo must never hijack
    /// resolution.
    #[test]
    fn test_resolve_project_root_stops_at_git_boundary() {
        let tmp = tempfile::TempDir::new().unwrap();
        let outer_ws = tmp.path().join("outer");
        let repo = outer_ws.join("myrepo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();

        std::fs::write(
            outer_ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"*\"]\n",
        )
        .unwrap();
        // Repo itself has no markers other than .git and one plain file dir.
        let deep = repo.join("src");
        std::fs::create_dir_all(&deep).unwrap();

        let resolved = resolve_project_root(&deep);
        assert_eq!(
            resolved.as_deref(),
            Some(repo.as_path()),
            ".git must stop the upward walk"
        );
    }

    /// #803: the stored fingerprint names the extractor version, so an extractor
    /// that records more (or different) edges is applied to files that did not change.
    #[test]
    fn test_fingerprint_carries_the_extractor_version() {
        let conn = mem_conn();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(root.join("lib.rs"), "pub fn alpha() {}\n").unwrap();
        index_project(&conn, &root, false).unwrap();
        let stored: String = conn
            .query_row("SELECT fingerprint FROM files LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert!(
            stored.starts_with(&format!("v{EXTRACTOR_VERSION}:")),
            "fingerprint {stored:?} must start with the extractor version"
        );
    }

    #[test]
    fn test_index_from_an_older_extractor_is_re_extracted_once() {
        let conn = mem_conn();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(root.join("lib.rs"), "pub fn alpha() {}\n").unwrap();
        index_project(&conn, &root, false).unwrap();
        // An index written by the previous extractor version: a v2 fingerprint
        // after the bump to 3 must re-extract, parent data was not stored yet.
        conn.execute(
            "UPDATE files SET fingerprint = ?1",
            rusqlite::params![format!("v{}:0:0", EXTRACTOR_VERSION - 1)],
        )
        .unwrap();
        let again = index_project(&conn, &root, false).unwrap();
        assert_eq!(
            again.files_indexed, 1,
            "an old-format fingerprint must be re-extracted"
        );
        assert_eq!(again.files_skipped, 0);
        let third = index_project(&conn, &root, false).unwrap();
        assert_eq!(third.files_skipped, 1, "and then skipped as before");
        assert_eq!(third.files_indexed, 0);
    }

    /// Regression (#522): an incremental no-op re-index (all fingerprints
    /// match) must keep reporting the STORED symbol count — DB state must
    /// survive untouched re-runs.
    #[test]
    fn test_incremental_index_preserves_counts() {
        let conn = mem_conn();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::write(root.join("lib.rs"), "pub fn alpha() {} pub fn beta() {}\n").unwrap();

        let first = index_project(&conn, &root, false).unwrap();
        assert_eq!(first.files_indexed, 1);
        assert!(first.symbols_indexed > 0);

        // Second run: everything unchanged → skipped, nothing wiped.
        let second = index_project(&conn, &root, false).unwrap();
        assert_eq!(second.files_skipped, 1);
        assert_eq!(second.files_indexed, 0);

        let summary = index_stats(&conn, ensure_project(&conn, &root).unwrap()).unwrap();
        assert_eq!(
            summary.total_symbols as usize, first.symbols_indexed,
            "stored symbols must survive an incremental no-op re-run"
        );
        assert_eq!(summary.total_files, 1);
    }

    /// Regression: `files` was keyed by `path` alone, so two projects with
    /// the same relative path overwrote each other's row (fingerprint +
    /// project_id) and both re-indexed forever.
    #[test]
    fn test_same_relative_path_in_two_projects() {
        let conn = mem_conn();
        let mut roots = Vec::new();
        for body in ["pub fn alpha() {}\n", "pub fn beta() {}\n"] {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::write(tmp.path().join("lib.rs"), body).unwrap();
            roots.push(tmp);
        }

        for tmp in &roots {
            let s = index_project(&conn, tmp.path(), false).unwrap();
            assert_eq!(s.files_indexed, 1);
        }
        // Both projects must now be fully up to date.
        for tmp in &roots {
            let s = index_project(&conn, tmp.path(), false).unwrap();
            assert_eq!(s.files_indexed, 0, "unchanged project must not re-index");
            assert_eq!(s.files_skipped, 1);
            let pid = ensure_project(&conn, tmp.path()).unwrap();
            assert_eq!(index_stats(&conn, pid).unwrap().total_files, 1);
        }
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE path = 'lib.rs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 2);
    }

    fn count_for_file(conn: &Connection, table: &str, project_id: i64, file: &str) -> i64 {
        let col = if table == "files" { "path" } else { "file" };
        conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE {col} = ?1 AND project_id = ?2"),
            rusqlite::params![file, project_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// Regression: stale files were only pruned via `--prune`; a normal index
    /// run must drop symbols, call_graph, edges and the file row.
    #[test]
    fn test_index_run_auto_prunes_deleted_files() {
        let conn = mem_conn();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("keep.rs"), "pub fn keep() { helper(); }\n").unwrap();
        std::fs::write(root.join("gone.rs"), "pub fn gone() { helper(); }\n").unwrap();

        index_project(&conn, root, false).unwrap();
        let pid = ensure_project(&conn, root).unwrap();
        // Seed the rows directly, so the check does not depend on which extractor the
        // build has (Tree-sitter or regex records calls differently).
        for f in ["keep.rs", "gone.rs"] {
            conn.execute(
                "INSERT INTO edges (source, kind, target, file, line, project_id)
                 VALUES ('a', 'CALLS', 'b', ?1, 1, ?2)",
                rusqlite::params![f, pid],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO call_graph (caller, callee, file, line, project_id)
                 VALUES ('a', 'b', ?1, 1, ?2)",
                rusqlite::params![f, pid],
            )
            .unwrap();
        }
        assert!(count_for_file(&conn, "symbols", pid, "gone.rs") > 0);
        assert!(count_for_file(&conn, "call_graph", pid, "gone.rs") > 0);

        std::fs::remove_file(root.join("gone.rs")).unwrap();
        let stats = index_project(&conn, root, false).unwrap();
        assert_eq!(stats.files_pruned, 1);

        for table in ["symbols", "call_graph", "edges", "files"] {
            assert_eq!(count_for_file(&conn, table, pid, "gone.rs"), 0, "{table}");
        }
        assert!(count_for_file(&conn, "symbols", pid, "keep.rs") > 0);
        assert_eq!(count_for_file(&conn, "edges", pid, "keep.rs"), 1);
    }

    /// `prune_deleted` (the `--prune` path) must also clear `edges`.
    #[test]
    fn test_prune_deleted_clears_edges() {
        let conn = mem_conn();
        let pid = test_project(&conn);
        index_file(&conn, pid, "gone.rs", "fn removed() {}", "rs").unwrap();
        conn.execute(
            "INSERT INTO edges (source, kind, target, file, line, project_id)
             VALUES ('a', 'CALLS', 'b', 'gone.rs', 1, ?1)",
            [pid],
        )
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(prune_deleted(&conn, pid, tmp.path()).unwrap(), 1);
        assert_eq!(count_for_file(&conn, "edges", pid, "gone.rs"), 0);
    }

    /// Regression: serve/watch called the no-skip entry point, undoing
    /// `ignore.files` / `index.skip_files`. Patterns come from one shared
    /// resolver and the skip-aware entry point must keep excluded files out.
    #[test]
    fn test_skip_patterns_from_config_and_exclusion() {
        let mut config = crate::config::schema::Config::default();
        config.ignore.files = vec!["examples/**".to_string()];
        config.rules_config.index_skip_files = vec!["vendor/**".to_string()];
        let pats = skip_patterns_from_config(Some(&config)).unwrap();
        assert!(pats.contains(&"examples/**".to_string()));
        assert!(pats.contains(&"vendor/**".to_string()));
        assert!(skip_patterns_from_config(None).is_none());

        let conn = mem_conn();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("examples")).unwrap();
        std::fs::write(
            root.join("examples").join("demo.py"),
            "def demo():\n    pass\n",
        )
        .unwrap();
        std::fs::write(root.join("core.py"), "def core_fn():\n    pass\n").unwrap();

        let stats = index_project_with_skip(&conn, root, false, Some(&pats)).unwrap();
        assert_eq!(stats.files_excluded, 1);
        let pid = ensure_project(&conn, root).unwrap();
        assert_eq!(count_for_file(&conn, "files", pid, "examples/demo.py"), 0);
        assert_eq!(count_for_file(&conn, "files", pid, "core.py"), 1);
    }
}
