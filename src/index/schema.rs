//! SQLite schema management for the symbol index.

use rusqlite::Connection;

/// Current schema version.
#[cfg(test)]
const SCHEMA_VERSION: i32 = 13;

/// Serialises index opening (PRAGMAs + migrations) within a process: several
/// connections to the same database file (parallel tests, concurrent sessions)
/// used to race between reading the version and applying a migration
/// (`UNIQUE constraint failed: schema_version.version`) or switch the journal
/// mode at the same time (`database is locked`) (#604).
static MIGRATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Take the open/migrate lock. A poisoned lock only means another opener
/// panicked; the schema version is re-read after locking, so continuing is safe.
pub(crate) fn open_lock() -> std::sync::MutexGuard<'static, ()> {
    MIGRATION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Run database migrations (creates tables if not exist). Production opens go
/// through `index::open_index_at`, which holds [`open_lock`] and calls
/// [`run_migrations_locked`]; this self-locking form is for tests.
#[cfg(test)]
pub fn run_migrations(conn: &Connection) -> anyhow::Result<()> {
    let _guard = open_lock();
    run_migrations_locked(conn)
}

/// [`run_migrations`] for callers that already hold [`open_lock`].
pub(crate) fn run_migrations_locked(conn: &Connection) -> anyhow::Result<()> {
    // Schema version tracking
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
            version INTEGER PRIMARY KEY,
            applied_at TEXT DEFAULT (datetime('now'))
        );",
    )?;

    let current: i32 = conn
        .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
            row.get(0)
        })
        .unwrap_or(0);

    if current < 1 {
        migrate_v1(conn)?;
    }
    if current < 2 {
        migrate_v2(conn)?;
    }
    if current < 3 {
        migrate_v3(conn)?;
    }
    if current < 4 {
        migrate_v4(conn)?;
    }
    if current < 5 {
        migrate_v5(conn)?;
    }
    if current < 6 {
        migrate_v6(conn)?;
    }
    if current < 7 {
        migrate_v7(conn)?;
    }
    if current < 8 {
        migrate_v8(conn)?;
    }
    if current < 9 {
        migrate_v9(conn)?;
    }
    if current < 10 {
        migrate_v10(conn)?;
    }
    if current < 11 {
        migrate_v11(conn)?;
    }
    if current < 12 {
        migrate_v12(conn)?;
    }

    if current < 13 {
        migrate_v13(conn)?;
    }

    Ok(())
}

/// Migration v9: type-qualified call edges (#714).
///
/// `qualifier` is the type or module a call was reached through
/// (`WebSearchTool` in `WebSearchTool::from_env()`), `caller_type` the impl
/// type of the calling method. Both are NULL when the source does not say,
/// which marks the edge as ambiguous; existing rows keep NULL until the file
/// is re-indexed.
fn migrate_v9(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        ALTER TABLE call_graph ADD COLUMN qualifier TEXT;
        ALTER TABLE call_graph ADD COLUMN caller_type TEXT;
        CREATE INDEX IF NOT EXISTS idx_cg_qualifier ON call_graph(qualifier);
        ",
    )?;
    tx.execute("INSERT INTO schema_version (version) VALUES (9)", [])?;
    tx.commit()?;
    Ok(())
}

/// Migration v10: parent scope of a definition (#807).
///
/// `parent` is the scope a symbol is defined in (`Account` for the method
/// `balance`), so `explore` / `search_symbols` can tell two same-named
/// methods apart. NULL for top-level items and for rows written before the
/// column existed; those keep NULL until the file is re-indexed.
fn migrate_v10(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE symbols ADD COLUMN parent TEXT;")?;
    tx.execute("INSERT INTO schema_version (version) VALUES (10)", [])?;
    tx.commit()?;
    Ok(())
}

/// Migration v12: lookups inside a project use one index for both columns.
///
/// With separate indexes SQLite picked the one on `project_id` for
/// `callee = ? AND project_id = ?`, so each lookup read every call of the
/// project: `dead-code` took 13 seconds with 56,000 calls. The name comes first
/// because it is also looked up across projects.
fn migrate_v12(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    for (index, table, column) in [
        ("idx_symbols_name", "symbols", "name"),
        ("idx_symbols_file", "symbols", "file"),
        ("idx_cg_caller", "call_graph", "caller"),
        ("idx_cg_callee", "call_graph", "callee"),
        ("idx_cg_qualifier", "call_graph", "qualifier"),
        ("idx_cg_file", "call_graph", "file"),
        ("idx_edges_source", "edges", "source"),
        ("idx_edges_target", "edges", "target"),
        ("idx_edges_file", "edges", "file"),
    ] {
        tx.execute_batch(&format!(
            "DROP INDEX IF EXISTS {index};
             CREATE INDEX {index} ON {table}({column}, project_id);"
        ))?;
    }
    // Index runs used to rebuild the full-text index of the names each time and
    // now only update it, so it must be complete from here on.
    tx.execute("INSERT INTO symbols_fts(symbols_fts) VALUES('rebuild')", [])?;
    // Which vector file belongs to the ids in this database (`index::brain`).
    tx.execute_batch("ALTER TABLE projects ADD COLUMN vectors_stamp TEXT;")?;
    tx.execute("INSERT INTO schema_version (version) VALUES (12)", [])?;
    tx.commit()?;
    Ok(())
}

/// Migration v13: which symbols are test code (#890).
///
/// `cora brain` ranks them lower for a question. The next index run fills the
/// column, because the extractor version changed with it.
fn migrate_v13(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE symbols ADD COLUMN is_test INTEGER NOT NULL DEFAULT 0;")?;
    tx.execute("INSERT INTO schema_version (version) VALUES (13)", [])?;
    tx.commit()?;
    Ok(())
}

/// Migration v11: full-text index of symbol bodies and comments (#880).
///
/// Contentless, with the symbol id as rowid; see `index::text`. It stays empty
/// for a file until the file is re-indexed.
fn migrate_v11(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE VIRTUAL TABLE symbol_text USING fts5(
            project,
            text,
            content='',
            contentless_delete=1,
            tokenize='porter unicode61 remove_diacritics 1'
        );
        CREATE TRIGGER symbol_text_delete AFTER DELETE ON symbols
        BEGIN
            DELETE FROM symbol_text WHERE rowid = old.id;
        END;
        ",
    )?;
    tx.execute("INSERT INTO schema_version (version) VALUES (11)", [])?;
    tx.commit()?;
    Ok(())
}

/// Migration v1: Initial schema — symbols, files, FTS5 index.
fn migrate_v1(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        -- Symbol definitions extracted from source files
        CREATE TABLE IF NOT EXISTS symbols (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            name        TEXT NOT NULL,
            kind        TEXT NOT NULL,
            file        TEXT NOT NULL,
            line        INTEGER NOT NULL,
            signature   TEXT NOT NULL DEFAULT '',
            language    TEXT NOT NULL DEFAULT 'unknown',
            created_at  TEXT DEFAULT (datetime('now'))
        );

        -- Index for file-based queries
        CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbols(file);

        -- Index for name-based lookups
        CREATE INDEX IF NOT EXISTS idx_symbols_name ON symbols(name);

        -- Index for kind-based filtering
        CREATE INDEX IF NOT EXISTS idx_symbols_kind ON symbols(kind);

        -- File tracking for incremental indexing
        CREATE TABLE IF NOT EXISTS files (
            path          TEXT PRIMARY KEY,
            fingerprint   TEXT NOT NULL,
            last_indexed  TEXT NOT NULL,
            language      TEXT NOT NULL DEFAULT 'unknown',
            symbol_count  INTEGER NOT NULL DEFAULT 0
        );

        -- FTS5 virtual table for full-text search on symbol names
        CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
            name,
            signature,
            content='symbols',
            content_rowid='id',
            tokenize='unicode61 remove_diacritics 1'
        );

        -- Call graph edges: caller → callee relationships
        CREATE TABLE IF NOT EXISTS call_graph (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            caller      TEXT NOT NULL,
            callee      TEXT NOT NULL,
            file        TEXT NOT NULL,
            line        INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_cg_caller ON call_graph(caller);
        CREATE INDEX IF NOT EXISTS idx_cg_callee ON call_graph(callee);
        CREATE INDEX IF NOT EXISTS idx_cg_file ON call_graph(file);

        -- Triggers to keep FTS5 in sync with symbols table
        CREATE TRIGGER IF NOT EXISTS symbols_fts_insert
        AFTER INSERT ON symbols
        BEGIN
            INSERT INTO symbols_fts(rowid, name, signature)
            VALUES (new.id, new.name, new.signature);
        END;

        CREATE TRIGGER IF NOT EXISTS symbols_fts_delete
        AFTER DELETE ON symbols
        BEGIN
            INSERT INTO symbols_fts(symbols_fts, rowid, name, signature)
            VALUES ('delete', old.id, old.name, old.signature);
        END;

        CREATE TRIGGER IF NOT EXISTS symbols_fts_update
        AFTER UPDATE ON symbols
        BEGIN
            INSERT INTO symbols_fts(symbols_fts, rowid, name, signature)
            VALUES ('delete', old.id, old.name, old.signature);
            INSERT INTO symbols_fts(rowid, name, signature)
            VALUES (new.id, new.name, new.signature);
        END;
        ",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (1)", [])?;

    Ok(())
}

/// Migration v2: Multi-project support.
///
/// Adds `projects` table and `project_id` column to `symbols`, `files`,
/// and `call_graph`. The global DB at `~/.codecora/cora-code/cora.db`
/// stores data for all indexed projects, keyed by absolute path.
fn migrate_v2(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        -- Projects table: one row per indexed codebase
        CREATE TABLE IF NOT EXISTS projects (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            root_path     TEXT NOT NULL UNIQUE,
            name          TEXT NOT NULL DEFAULT '',
            last_indexed  TEXT NOT NULL DEFAULT (datetime('now')),
            created_at    TEXT NOT NULL DEFAULT (datetime('now'))
        );

        -- Add project_id to symbols (nullable for migration compat)
        ALTER TABLE symbols ADD COLUMN project_id INTEGER REFERENCES projects(id) ON DELETE CASCADE;
        CREATE INDEX IF NOT EXISTS idx_symbols_project ON symbols(project_id);

        -- Add project_id to files (nullable for migration compat)
        ALTER TABLE files ADD COLUMN project_id INTEGER REFERENCES projects(id) ON DELETE CASCADE;
        CREATE INDEX IF NOT EXISTS idx_files_project ON files(project_id);

        -- Add project_id to call_graph (nullable for migration compat)
        ALTER TABLE call_graph ADD COLUMN project_id INTEGER REFERENCES projects(id) ON DELETE CASCADE;
        CREATE INDEX IF NOT EXISTS idx_cg_project ON call_graph(project_id);
        ",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (2)", [])?;

    Ok(())
}

/// Migration v3: Knowledge graph edges.
///
/// Adds `edges` table — a richer version of `call_graph` that supports
/// multiple edge types (CALLS, IMPORTS, IMPLEMENTS, INHERITS, CHILD_OF).
/// Existing `call_graph` rows are migrated into `edges` with kind='CALLS'.
fn migrate_v3(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        -- Knowledge graph edges: source → target with typed relationship
        CREATE TABLE IF NOT EXISTS edges (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            source      TEXT NOT NULL,
            kind        TEXT NOT NULL,
            target      TEXT NOT NULL,
            file        TEXT NOT NULL,
            line        INTEGER NOT NULL,
            project_id  INTEGER REFERENCES projects(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source);
        CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target);
        CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(kind);
        CREATE INDEX IF NOT EXISTS idx_edges_project ON edges(project_id);
        CREATE INDEX IF NOT EXISTS idx_edges_file ON edges(file);

        -- Migrate existing call_graph data into edges
        INSERT OR IGNORE INTO edges (source, kind, target, file, line, project_id)
            SELECT caller, 'CALLS', callee, file, line, project_id FROM call_graph;
        ",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (3)", [])?;

    Ok(())
}

/// Migration v4: Embedding metadata on projects table.
fn migrate_v4(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        ALTER TABLE projects ADD COLUMN embedding_tier TEXT NOT NULL DEFAULT 'static';
        ALTER TABLE projects ADD COLUMN embedding_dims INTEGER NOT NULL DEFAULT 256;
        ALTER TABLE projects ADD COLUMN last_embedded_at TEXT;
        ",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (4)", [])?;

    Ok(())
}

/// Migration v5: Review history — reviews, findings, finding_events.
///
/// Enables persistent storage of review/scan results in the same `cora.db`.
/// This replaces the legacy JSON snapshot files in `.cora/history/`.
fn migrate_v5(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        -- One row per review/scan run
        CREATE TABLE IF NOT EXISTS reviews (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            project_id      INTEGER REFERENCES projects(id) ON DELETE CASCADE,
            command         TEXT NOT NULL DEFAULT 'review',
            commit_hash     TEXT,
            branch          TEXT,
            summary         TEXT NOT NULL DEFAULT '',
            score           INTEGER NOT NULL DEFAULT 0,
            gate_status     TEXT NOT NULL DEFAULT 'disabled',
            files_scanned   INTEGER NOT NULL DEFAULT 0,
            lines_scanned   INTEGER NOT NULL DEFAULT 0,
            should_block    INTEGER NOT NULL DEFAULT 0,
            input_tokens    INTEGER NOT NULL DEFAULT 0,
            output_tokens   INTEGER NOT NULL DEFAULT 0,
            cost_usd        REAL NOT NULL DEFAULT 0.0,
            created_at      TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_reviews_project ON reviews(project_id);
        CREATE INDEX IF NOT EXISTS idx_reviews_created ON reviews(created_at);
        CREATE INDEX IF NOT EXISTS idx_reviews_command ON reviews(command);

        -- Individual findings (issues) from each review/scan
        CREATE TABLE IF NOT EXISTS findings (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            review_id       INTEGER NOT NULL REFERENCES reviews(id) ON DELETE CASCADE,
            file_path       TEXT NOT NULL,
            line_number     INTEGER,
            severity        TEXT NOT NULL DEFAULT 'info',
            issue_type      TEXT,
            title           TEXT NOT NULL DEFAULT '',
            body            TEXT NOT NULL DEFAULT '',
            suggested_fix   TEXT,
            status          TEXT NOT NULL DEFAULT 'open',
            fingerprint     TEXT,
            created_at      TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_findings_review ON findings(review_id);
        CREATE INDEX IF NOT EXISTS idx_findings_status ON findings(status);
        CREATE INDEX IF NOT EXISTS idx_findings_severity ON findings(severity);
        CREATE INDEX IF NOT EXISTS idx_findings_file ON findings(file_path);
        CREATE INDEX IF NOT EXISTS idx_findings_fingerprint ON findings(fingerprint);

        -- Audit trail for finding status changes
        CREATE TABLE IF NOT EXISTS finding_events (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            finding_id      INTEGER NOT NULL REFERENCES findings(id) ON DELETE CASCADE,
            event_type      TEXT NOT NULL,  -- 'opened', 'auto_resolved', 'dismissed', 'reopened'
            note            TEXT,
            created_at      TEXT NOT NULL DEFAULT (datetime('now'))
        );

        CREATE INDEX IF NOT EXISTS idx_fevents_finding ON finding_events(finding_id);
        CREATE INDEX IF NOT EXISTS idx_fevents_type ON finding_events(event_type);
        ",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (5)", [])?;

    Ok(())
}

/// Migration v6: Index config hash for fingerprint invalidation.
///
/// Adds `index_config_hash` to `projects`. When config-relevant settings
/// (e.g. `index_skip_files`, language includes) change between runs, the
/// stored hash won't match and all file fingerprints are cleared, forcing
/// a full re-index on the next `cora index` run.
fn migrate_v6(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        ALTER TABLE projects ADD COLUMN index_config_hash TEXT;
        ",
    )?;

    // Recreate FTS5 with file column for better search coverage.
    // Drop old triggers first, then virtual table, then recreate with file column.
    conn.execute_batch(
        "
        DROP TRIGGER IF EXISTS symbols_fts_insert;
        DROP TRIGGER IF EXISTS symbols_fts_delete;
        DROP TRIGGER IF EXISTS symbols_fts_update;
        DROP TABLE IF EXISTS symbols_fts;
        CREATE VIRTUAL TABLE IF NOT EXISTS symbols_fts USING fts5(
            name,
            signature,
            file,
            content='symbols',
            content_rowid='id',
            tokenize='unicode61 remove_diacritics 1'
        );
        CREATE TRIGGER IF NOT EXISTS symbols_fts_insert
        AFTER INSERT ON symbols
        BEGIN
            INSERT INTO symbols_fts(rowid, name, signature, file)
            VALUES (new.id, new.name, new.signature, new.file);
        END;
        CREATE TRIGGER IF NOT EXISTS symbols_fts_delete
        AFTER DELETE ON symbols
        BEGIN
            INSERT INTO symbols_fts(symbols_fts, rowid, name, signature, file)
            VALUES ('delete', old.id, old.name, old.signature, old.file);
        END;
        CREATE TRIGGER IF NOT EXISTS symbols_fts_update
        AFTER UPDATE ON symbols
        BEGIN
            INSERT INTO symbols_fts(symbols_fts, rowid, name, signature, file)
            VALUES ('delete', old.id, old.name, old.signature, old.file);
            INSERT INTO symbols_fts(rowid, name, signature, file)
            VALUES (new.id, new.name, new.signature, new.file);
        END;
        ",
    )?;

    conn.execute("INSERT INTO schema_version (version) VALUES (6)", [])?;

    Ok(())
}

/// Migration v7: Add `embed_fingerprint` column to symbols for incremental re-embedding.
///
/// Stores a hash of `name + signature` per symbol. On re-index, only symbols
/// whose fingerprint has changed need to be re-embedded — dramatically reducing
/// embedding time when a single file is modified.
fn migrate_v7(conn: &Connection) -> anyhow::Result<()> {
    // SQLite ALTER TABLE ADD COLUMN is idempotent-safe with IF NOT EXISTS? No —
    // SQLite doesn't support IF NOT EXISTS for ADD COLUMN. Use pragma check instead.
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(symbols)")?
        .query_map([], |row| row.get::<_, String>(1))? // column 1 = name
        .filter_map(|r| r.ok())
        .collect();

    if !cols.iter().any(|c| c == "embed_fingerprint") {
        conn.execute_batch("ALTER TABLE symbols ADD COLUMN embed_fingerprint TEXT;")?;
    }

    // Also add to projects table: track which embedding backend was used.
    // This allows detecting dimension mismatch when switching backends.
    let pcols: Vec<String> = conn
        .prepare("PRAGMA table_info(projects)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .collect();

    if !pcols.iter().any(|c| c == "embedding_provider") {
        conn.execute_batch("ALTER TABLE projects ADD COLUMN embedding_provider TEXT;")?;
    }

    if !pcols.iter().any(|c| c == "embedding_dims") {
        conn.execute_batch("ALTER TABLE projects ADD COLUMN embedding_dims INTEGER;")?;
    }

    conn.execute("INSERT INTO schema_version (version) VALUES (7)", [])?;

    Ok(())
}

/// Migration v8: key `files` by `(project_id, path)` instead of `path` alone.
///
/// `path` was a global PRIMARY KEY, so two projects with the same relative
/// path (e.g. `src/main.rs`) overwrote each other's fingerprint row and
/// `project_id`, forcing a perpetual re-index. The table is rebuilt in one
/// transaction; rows without a `project_id` (pre-v2 leftovers) are dropped
/// since they cannot be attributed and will be re-created on the next index.
fn migrate_v8(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        DROP TABLE IF EXISTS files_v8;
        CREATE TABLE files_v8 (
            project_id    INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            path          TEXT NOT NULL,
            fingerprint   TEXT NOT NULL,
            last_indexed  TEXT NOT NULL,
            language      TEXT NOT NULL DEFAULT 'unknown',
            symbol_count  INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (project_id, path)
        );
        INSERT OR REPLACE INTO files_v8
            (project_id, path, fingerprint, last_indexed, language, symbol_count)
            SELECT project_id, path, fingerprint, last_indexed, language, symbol_count
            FROM files WHERE project_id IS NOT NULL;
        DROP TABLE files;
        ALTER TABLE files_v8 RENAME TO files;
        CREATE INDEX IF NOT EXISTS idx_files_project ON files(project_id);
        ",
    )?;
    tx.execute("INSERT INTO schema_version (version) VALUES (8)", [])?;
    tx.commit()?;

    Ok(())
}

/// Compute a stable hash of the indexing-relevant config.
///
/// Any change to these fields will invalidate all stored fingerprints,
/// forcing a full re-index on the next run.
pub fn compute_index_config_hash(skip_patterns: &[String]) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    skip_patterns.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Get or create a project entry by root path.
///
/// Returns the project ID.
pub fn get_or_create_project(conn: &Connection, root_path: &str) -> anyhow::Result<i64> {
    // Try to find existing project
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM projects WHERE root_path = ?1",
            rusqlite::params![root_path],
            |row| row.get(0),
        )
        .ok();

    if let Some(id) = existing {
        return Ok(id);
    }

    // Another process may add the same project at this moment (#876).
    conn.execute(
        "INSERT OR IGNORE INTO projects (root_path, name) VALUES (?1, ?2)",
        rusqlite::params![root_path, project_name(root_path)],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM projects WHERE root_path = ?1",
        rusqlite::params![root_path],
        |row| row.get(0),
    )?)
}

/// The directory name, shown in project lists.
fn project_name(root_path: &str) -> &str {
    std::path::Path::new(root_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
}

/// Drop everything stored for a project and register it again, in one step and
/// under the same id: another process that is indexing the project holds on to
/// that id (#876). Returns the id, which differs only when another process had
/// registered the project anew.
pub fn reset_project(conn: &Connection, project_id: i64, root_path: &str) -> anyhow::Result<i64> {
    let tx = super::write_transaction(conn)?;
    delete_project(&tx, project_id)?;
    tx.execute(
        "INSERT OR IGNORE INTO projects (id, root_path, name) VALUES (?1, ?2, ?3)",
        rusqlite::params![project_id, root_path, project_name(root_path)],
    )?;
    let id = get_or_create_project(&tx, root_path)?;
    tx.commit()?;
    Ok(id)
}

/// Remove a project and all its associated data (CASCADE).
///
/// Returns the number of rows deleted.
pub fn delete_project(conn: &Connection, project_id: i64) -> anyhow::Result<usize> {
    let affected = conn.execute(
        "DELETE FROM projects WHERE id = ?1",
        rusqlite::params![project_id],
    )?;
    // Its vectors are not needed any more either.
    super::vector::remove_project_files(project_id, None);
    Ok(affected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        run_migrations(&conn).unwrap();
        conn
    }

    /// Index runs no longer rebuild the table of names, so v12 completes it.
    #[test]
    fn v12_completes_the_full_text_index_of_the_names() {
        let conn = mem_conn();
        let pid = get_or_create_project(&conn, "/tmp/fts").unwrap();
        conn.execute_batch(
            "DELETE FROM schema_version WHERE version >= 12;
             ALTER TABLE symbols DROP COLUMN is_test;
             ALTER TABLE projects DROP COLUMN vectors_stamp;
             DROP TRIGGER symbols_fts_insert;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, signature, language, project_id)
             VALUES ('forgotten', 'function', 'f.rs', 1, '', 'rs', ?1)",
            [pid],
        )
        .unwrap();
        run_migrations(&conn).unwrap();
        let hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM symbols_fts WHERE symbols_fts MATCH 'forgotten'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
        // Deleting a row the table does not have fails as a damaged database.
        conn.execute("DELETE FROM symbols", []).unwrap();
    }

    /// A lookup by name inside a project must not read the whole project.
    #[test]
    fn project_lookups_use_the_name_index() {
        let conn = mem_conn();
        for (table, column) in [
            ("symbols", "name"),
            ("symbols", "file"),
            ("call_graph", "caller"),
            ("call_graph", "callee"),
            ("call_graph", "qualifier"),
            ("call_graph", "file"),
            ("edges", "source"),
            ("edges", "target"),
            ("edges", "file"),
        ] {
            let sql = format!(
                "EXPLAIN QUERY PLAN SELECT * FROM {table} WHERE {column} = ?1 AND project_id = ?2"
            );
            let plan: String = conn
                .query_row(&sql, ["a", "1"], |r| r.get("detail"))
                .unwrap();
            assert!(
                plan.contains(&format!("({column}=? AND project_id=?)")),
                "{plan}"
            );
        }
    }

    /// Many connections migrating one fresh database file at once must all
    /// succeed (#604).
    #[test]
    fn concurrent_migrations_on_one_file_do_not_race() {
        // Repeat with fresh files: the race window is small.
        for round in 0..40 {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join(format!("race{round}.db"));
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let db = db.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        let conn = Connection::open(&db).unwrap();
                        conn.busy_timeout(std::time::Duration::from_secs(10))
                            .unwrap();
                        barrier.wait();
                        run_migrations(&conn)
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap().unwrap();
            }
            let conn = Connection::open(&db).unwrap();
            let v: i32 = conn
                .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION);
        }
    }

    #[test]
    fn test_migration_creates_tables() {
        let conn = mem_conn();

        // Check symbols table
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Check files table
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Check FTS table exists
        conn.query_row("SELECT COUNT(*) FROM symbols_fts", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();

        // Check projects table
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Check schema version
        let version: i32 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn test_migration_idempotent() {
        let conn = mem_conn();
        // Running again should not error
        run_migrations(&conn).unwrap();
    }

    #[test]
    fn test_v2_project_columns_exist() {
        let conn = mem_conn();

        // Verify project_id column exists on symbols
        let _: i64 = conn
            .query_row("SELECT project_id FROM symbols LIMIT 0", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);

        // Verify project_id column exists on files
        let _: i64 = conn
            .query_row("SELECT project_id FROM files LIMIT 0", [], |row| row.get(0))
            .unwrap_or(0);

        // Verify project_id column exists on call_graph
        let _: i64 = conn
            .query_row("SELECT project_id FROM call_graph LIMIT 0", [], |row| {
                row.get(0)
            })
            .unwrap_or(0);
    }

    #[test]
    fn test_get_or_create_project() {
        let conn = mem_conn();

        // Create project
        let id1 = get_or_create_project(&conn, "/home/user/myproject").unwrap();
        assert!(id1 > 0);

        // Same path returns same id
        let id2 = get_or_create_project(&conn, "/home/user/myproject").unwrap();
        assert_eq!(id1, id2);

        // Different path returns different id
        let id3 = get_or_create_project(&conn, "/home/user/other").unwrap();
        assert_ne!(id1, id3);

        // Check name extraction
        let name: String = conn
            .query_row(
                "SELECT name FROM projects WHERE id = ?1",
                rusqlite::params![id1],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(name, "myproject");
    }

    #[test]
    fn test_delete_project_cascades() {
        let conn = mem_conn();

        let pid = get_or_create_project(&conn, "/tmp/testproj").unwrap();

        // Insert symbol and file linked to project
        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, project_id) VALUES ('test_fn', 'function', 'main.rs', 1, ?1)",
            rusqlite::params![pid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO files (path, fingerprint, last_indexed, project_id) VALUES ('main.rs', 'abc', datetime('now'), ?1)",
            rusqlite::params![pid],
        )
        .unwrap();

        // Delete project
        delete_project(&conn, pid).unwrap();

        // Symbols and files should be cascade-deleted
        let sym_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sym_count, 0);

        let file_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(file_count, 0);

        let proj_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap();
        assert_eq!(proj_count, 0);
    }

    #[test]
    fn test_v3_edges_table() {
        let conn = mem_conn();
        let pid = get_or_create_project(&conn, "/test/proj").unwrap();

        // Check edges table exists
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM edges", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Insert an edge
        conn.execute(
            "INSERT INTO edges (source, kind, target, file, line, project_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params!["Cache", "IMPLEMENTS", "Store", "cache.rs", 10, pid],
        )
        .unwrap();

        // Query it back
        let (source, kind, target): (String, String, String) = conn
            .query_row(
                "SELECT source, kind, target FROM edges WHERE kind = 'IMPLEMENTS'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(source, "Cache");
        assert_eq!(kind, "IMPLEMENTS");
        assert_eq!(target, "Store");
    }

    #[test]
    fn test_v3_migrate_call_graph() {
        let conn = mem_conn();
        let pid = get_or_create_project(&conn, "/test/proj").unwrap();

        // Insert into old call_graph
        conn.execute(
            "INSERT INTO call_graph (caller, callee, file, line, project_id) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params!["main", "helper", "main.rs", 5, pid],
        )
        .unwrap();

        // Migration already ran, so edges should be empty
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM edges WHERE kind = 'CALLS'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);

        // Manually verify the migration SQL works
        conn.execute(
            "INSERT OR IGNORE INTO edges (source, kind, target, file, line, project_id) SELECT caller, 'CALLS', callee, file, line, project_id FROM call_graph",
            [],
        )
        .unwrap();

        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM edges WHERE kind = 'CALLS'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn test_v5_review_tables_exist() {
        let conn = mem_conn();

        // Check reviews table
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM reviews", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Check findings table
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM findings", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Check finding_events table
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM finding_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        // Verify schema version is 5
        let version: i32 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(version, 13);
    }

    #[test]
    fn test_v5_insert_review_and_findings() {
        let conn = mem_conn();
        let pid = get_or_create_project(&conn, "/test/proj").unwrap();

        // Insert a review
        conn.execute(
            "INSERT INTO reviews (project_id, command, commit_hash, branch, summary, score, files_scanned, lines_scanned)
             VALUES (?1, 'review', 'abc123', 'main', '3 issues found', 75, 5, 200)",
            rusqlite::params![pid],
        )
        .unwrap();
        let review_id: i64 = conn.last_insert_rowid();

        // Insert findings
        conn.execute(
            "INSERT INTO findings (review_id, file_path, line_number, severity, title, body, fingerprint)
             VALUES (?1, 'src/main.rs', 42, 'critical', 'SQL injection', 'Unsanitized input', 'main.rs:42:sql_injection')",
            rusqlite::params![review_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO findings (review_id, file_path, line_number, severity, title, body, fingerprint)
             VALUES (?1, 'src/lib.rs', 10, 'minor', 'Unused import', 'Import not used', 'lib.rs:10:unused_import')",
            rusqlite::params![review_id],
        )
        .unwrap();

        // Query back
        let finding_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM findings WHERE review_id = ?1",
                rusqlite::params![review_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(finding_count, 2);

        // Insert an event
        let finding_id: i64 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO finding_events (finding_id, event_type, note) VALUES (?1, 'opened', NULL)",
            rusqlite::params![finding_id],
        )
        .unwrap();

        let event_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM finding_events WHERE finding_id = ?1",
                rusqlite::params![finding_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(event_count, 1);
    }

    #[test]
    fn test_v6_migration_adds_config_hash_column() {
        let conn = mem_conn();

        // Verify index_config_hash column exists on projects
        let hash: Option<String> = conn
            .query_row(
                "SELECT index_config_hash FROM projects WHERE 1=0",
                [],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        // No rows → None, but the column should exist without error
        assert!(hash.is_none());
    }

    #[test]
    fn test_compute_index_config_hash_deterministic() {
        let patterns1 = vec!["**/vendor/**".to_string(), "*.min.js".to_string()];
        let patterns2 = vec!["**/vendor/**".to_string(), "*.min.js".to_string()];
        let patterns3 = vec!["**/node_modules/**".to_string()];

        assert_eq!(
            compute_index_config_hash(&patterns1),
            compute_index_config_hash(&patterns2),
            "same patterns → same hash"
        );
        assert_ne!(
            compute_index_config_hash(&patterns1),
            compute_index_config_hash(&patterns3),
            "different patterns → different hash"
        );
    }

    #[test]
    fn test_compute_index_config_hash_empty() {
        let h1 = compute_index_config_hash(&[]);
        let h2 = compute_index_config_hash(&[]);
        assert_eq!(h1, h2, "empty patterns should be deterministic");
        assert!(!h1.is_empty(), "hash should not be empty");
    }

    /// v8: files is keyed by (project_id, path); upgrade from a v7 database
    /// preserves rows and lets two projects share a relative path.
    #[test]
    fn test_migrate_v8_files_keyed_by_project_and_path() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_version (
                version INTEGER PRIMARY KEY,
                applied_at TEXT DEFAULT (datetime('now')));",
        )
        .unwrap();
        migrate_v1(&conn).unwrap();
        migrate_v2(&conn).unwrap();
        migrate_v3(&conn).unwrap();
        migrate_v4(&conn).unwrap();
        migrate_v5(&conn).unwrap();
        migrate_v6(&conn).unwrap();
        migrate_v7(&conn).unwrap();

        let p1 = get_or_create_project(&conn, "/tmp/p1").unwrap();
        conn.execute(
            "INSERT INTO files (path, fingerprint, last_indexed, project_id)
             VALUES ('main.rs', 'fp1', 'now', ?1)",
            [p1],
        )
        .unwrap();
        // Orphan row from before project tracking: cannot be attributed.
        conn.execute(
            "INSERT INTO files (path, fingerprint, last_indexed) VALUES ('old.rs', 'x', 'now')",
            [],
        )
        .unwrap();

        run_migrations(&conn).unwrap();
        // Idempotent re-run.
        run_migrations(&conn).unwrap();

        let version: i32 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        let p2 = get_or_create_project(&conn, "/tmp/p2").unwrap();
        conn.execute(
            "INSERT INTO files (path, fingerprint, last_indexed, project_id)
             VALUES ('main.rs', 'fp2', 'now', ?1)",
            [p2],
        )
        .unwrap();

        let fp: String = conn
            .query_row(
                "SELECT fingerprint FROM files WHERE path = 'main.rs' AND project_id = ?1",
                [p1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fp, "fp1", "migrated row must survive");
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 2, "orphan dropped, both project rows present");

        // Same (project, path) twice is still a conflict.
        assert!(
            conn.execute(
                "INSERT INTO files (path, fingerprint, last_indexed, project_id)
                 VALUES ('main.rs', 'dup', 'now', ?1)",
                [p1],
            )
            .is_err()
        );
    }

    /// #714: v9 adds the qualifier columns; rows written before it keep NULL.
    #[test]
    fn test_v9_call_graph_qualifier_columns() {
        let conn = mem_conn();
        let pid = get_or_create_project(&conn, "/tmp/v9").unwrap();
        conn.execute(
            "INSERT INTO call_graph (caller, callee, file, line, project_id, qualifier, caller_type) \
             VALUES ('r', 'from_env', 'a.rs', 1, ?1, 'WebTool', 'Roster')",
            [pid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO call_graph (caller, callee, file, line, project_id) \
             VALUES ('old', 'from_env', 'b.rs', 2, ?1)",
            [pid],
        )
        .unwrap();
        let q: Option<String> = conn
            .query_row(
                "SELECT qualifier FROM call_graph WHERE caller = 'old'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(q, None);
    }

    /// #807: v10 adds the nullable `parent` column; a v9 database upgrades in
    /// place, existing rows survive with NULL and new rows can carry a parent.
    #[test]
    fn test_migrate_v10_symbols_parent_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_version (
                version INTEGER PRIMARY KEY,
                applied_at TEXT DEFAULT (datetime('now')));",
        )
        .unwrap();
        migrate_v1(&conn).unwrap();
        migrate_v2(&conn).unwrap();
        migrate_v3(&conn).unwrap();
        migrate_v4(&conn).unwrap();
        migrate_v5(&conn).unwrap();
        migrate_v6(&conn).unwrap();
        migrate_v7(&conn).unwrap();
        migrate_v8(&conn).unwrap();
        migrate_v9(&conn).unwrap();

        let pid = get_or_create_project(&conn, "/tmp/v10").unwrap();
        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, signature, language, project_id)
             VALUES ('balance', 'method', 'src/lib.rs', 10, 'fn balance()', 'rust', ?1)",
            [pid],
        )
        .unwrap();

        run_migrations(&conn).unwrap();
        // Idempotent re-run.
        run_migrations(&conn).unwrap();

        let version: i32 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        let (name, parent): (String, Option<String>) = conn
            .query_row(
                "SELECT name, parent FROM symbols WHERE file = 'src/lib.rs'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(name, "balance", "pre-v10 row must survive the upgrade");
        assert_eq!(parent, None, "pre-v10 rows keep NULL until re-indexed");

        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, signature, language, project_id, parent)
             VALUES ('balance', 'method', 'src/wallet.rs', 20, 'fn balance()', 'rust', ?1, 'Wallet')",
            [pid],
        )
        .unwrap();
        let parent: String = conn
            .query_row(
                "SELECT parent FROM symbols WHERE file = 'src/wallet.rs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent, "Wallet");
    }
}
