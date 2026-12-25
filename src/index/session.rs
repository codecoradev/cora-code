//! Index session — the one place that owns
//! config → embedding backend → vector store → skip patterns → project root →
//! incremental index → stats.
//!
//! Every entry point that writes or searches the index (`cora index`,
//! `index --watch`, `cora watch`, `cora serve`, `cora brain`, the MCP brain
//! tool) goes through this module instead of re-assembling the same steps by
//! hand. The project root and database come from
//! [`IndexBridge`](crate::engine::index_bridge::IndexBridge).
//!
//! # Config policy
//!
//! [`ConfigSource`] chooses how config is loaded:
//! - [`ConfigSource::Full`]: the normal CLI stack (global config, explicit
//!   `--config` path or discovered `.cora.yaml`).
//! - [`ConfigSource::ProjectOnly`]: MCP stance (#563). Only the project's
//!   `.cora.yaml`, merged over defaults. No env, no global config, no API keys.
//!
//! Both feed the *same* [`configure`] step, so the embedding backend
//! (`brain.embedding`), vector store/bits and skip patterns are applied
//! identically. `resolve_backend` only consumes the `brain.embedding` string
//! (a local model choice, not a secret and not a network endpoint), so running
//! it with project-only config does not widen the MCP trust surface.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use rusqlite::Connection;

use super::{IndexStats, IndexSummary};
use crate::config::schema::Config;
use crate::embed::Backend;
use crate::engine::index_bridge::IndexBridge;

/// How an entry point loads config.
#[derive(Debug, Clone, Copy)]
pub enum ConfigSource<'a> {
    /// Global config + explicit `--config` path (or discovered `.cora.yaml`).
    Full(Option<&'a str>),
    /// Project `.cora.yaml` only (MCP: no env/global/secrets).
    ProjectOnly,
    /// [`Self::ProjectOnly`] discovered from `start` instead of the cwd.
    ProjectOnlyAt(&'a Path),
}

/// Load config per `source`. `None` when it cannot be loaded (callers fall
/// back to defaults, as every entry point did before).
pub fn load_config(source: ConfigSource<'_>) -> Option<Config> {
    match source {
        ConfigSource::Full(path) => {
            crate::config::loader::load_config(path, None, None, None, None, false).ok()
        }
        ConfigSource::ProjectOnly => std::env::current_dir()
            .ok()
            .and_then(|cwd| load_project_only(&cwd)),
        ConfigSource::ProjectOnlyAt(start) => load_project_only(start),
    }
}

/// Project-only config found by walking up from `start` (no env/global).
pub fn load_project_only(start: &Path) -> Option<Config> {
    crate::config::loader::load_project_only(start).ok()
}

/// Result of [`configure`]: what was applied to the process.
#[derive(Debug, Clone)]
#[cfg_attr(not(test), allow(dead_code))] // `brain_mode` and `backend` are the test seam
pub struct Configured {
    /// `brain.embedding` string that was handed to `resolve_backend`.
    pub brain_mode: String,
    /// Backend now active (process-wide; the first resolution wins).
    pub backend: Backend,
    /// Index exclusion patterns (`None` when no config could be loaded).
    pub skip_patterns: Option<Vec<String>>,
}

/// Apply config to process-global state (embedding backend, vector store) and
/// derive the skip patterns. The only caller of `resolve_backend` for index
/// and brain code paths.
pub fn configure(config: Option<&Config>) -> Configured {
    let brain_mode = config
        .map(|c| c.brain.embedding.resolver_value().to_string())
        .unwrap_or_else(|| "auto".to_string());
    warn_removed_embedding_modes(config);
    let backend = crate::embed::resolve_backend(&brain_mode);
    warn_removed_vector_options(config);
    Configured {
        brain_mode,
        backend,
        skip_patterns: super::skip_patterns_from_config(config),
    }
}

/// `brain.vector_store` and `brain.vector_bits` no longer do anything (vectors are
/// one vecq file per project, #750): say so once instead of silently ignoring them.
fn warn_removed_vector_options(config: Option<&Config>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Some(c) = config else { return };
    let set: Vec<&str> = [
        ("vector_store", &c.brain.vector_store),
        ("vector_bits", &c.brain.vector_bits),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(k, _)| k)
    .collect();
    if !set.is_empty() {
        ONCE.call_once(|| {
            eprintln!(
                "warning: brain.{} in your config no longer has any effect: vectors are stored as one quantized file per project. Remove it.",
                set.join(" and brain.")
            );
        });
    }
}

/// `brain.embedding: hashing|pretrained` were removed (#751): the code model is
/// used instead (or no vectors when it is not available). Say so once.
fn warn_removed_embedding_modes(config: Option<&Config>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Some(c) = config else { return };
    if c.brain.embedding.is_removed() {
        ONCE.call_once(|| {
            eprintln!(
                "warning: brain.embedding: {} was removed; the code embedding model is used instead \
                 (set `off` to disable embeddings). Update your config.",
                c.brain.embedding
            );
        });
    }
}

/// Load + [`configure`] for read-only brain search (CLI `brain`, MCP brain).
pub fn configure_for_search(source: ConfigSource<'_>) -> Configured {
    configure(load_config(source).as_ref())
}

/// What [`refresh_for_context`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRefresh {
    /// Symbols the project has in the index now.
    pub symbols: usize,
    /// Files parsed again in this run (0 when nothing changed).
    pub files_updated: usize,
    /// Whether the code embedding model is active (the vector signal is on).
    pub model: bool,
}

impl ContextRefresh {
    /// One line for a log: what the context is made of.
    pub fn describe(&self) -> String {
        let updated = if self.files_updated > 0 {
            format!(", {} file(s) updated", self.files_updated)
        } else {
            String::new()
        };
        let model = if self.model {
            "code model on"
        } else {
            "code model off: keyword and call-graph context only"
        };
        format!("Code index: {} symbols{updated}; {model}", self.symbols)
    }
}

/// How long a review or scan waits for another writer before it uses the index
/// as it is.
const CONTEXT_LOCK_WAIT: Duration = Duration::from_secs(10);

/// Bring the index (and the vectors) of the project containing `start` up to
/// date before a review or scan reads it (`context_chain.auto_index`). `None`
/// when disabled or when it could not be done; the caller then reads whatever
/// index exists, as before.
pub fn refresh_for_context(start: &Path, config: &Config) -> Option<ContextRefresh> {
    if !(config.context_chain.use_brain && config.context_chain.auto_index) {
        return None;
    }
    let run = || -> Result<ContextRefresh> {
        let bridge = IndexBridge::open_or_create(start)?;
        let session = IndexSession::from_bridge(bridge, Some(config))?;
        session.conn.busy_timeout(CONTEXT_LOCK_WAIT)?;
        let stats = session.index(false)?;
        let summary = session.summary()?;
        Ok(ContextRefresh {
            symbols: summary.total_symbols,
            files_updated: stats.files_indexed,
            model: crate::embed::active_backend() == Backend::Potion,
        })
    };
    match run() {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!("could not refresh the code index: {e:#}");
            None
        }
    }
}

/// Queries this close together share one check for changed files.
const QUERY_REFRESH_INTERVAL: Duration = Duration::from_millis(500);

/// How long a query waits for another writer, per attempt, before it answers
/// from the index as it is.
const QUERY_LOCK_WAIT: Duration = Duration::from_secs(2);

/// Bring the index of the project containing `start` up to date before a query
/// reads it (#879). Returns a note for the caller when the answer may be based
/// on an outdated or missing index, `None` when it is current or when there is
/// no index database at all (the query itself reports that).
///
/// Only a project that was indexed before is refreshed: building the first
/// index can take long, so that stays an explicit `cora index`. The same goes
/// for an index built with other ignore patterns (the global config or
/// `--config`, which `config` does not have here): indexing with different ones
/// would rebuild it and change which files it covers.
pub fn refresh_for_query(start: &Path, config: &Config) -> Option<String> {
    static LAST: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);

    let bridge = IndexBridge::open_strict(start).ok()?;
    let root = bridge.root().to_path_buf();
    let indexed = bridge.parts().is_some_and(|(conn, id)| {
        conn.query_row(
            "SELECT index_config_hash IS NOT NULL
                 OR EXISTS(SELECT 1 FROM files WHERE project_id = ?1)
             FROM projects WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap_or(false)
    });
    if !indexed {
        return Some(format!(
            "Note: {} is not in the index yet. Run `cora index` there first.",
            root.display()
        ));
    }
    if !config.context_chain.auto_index {
        return Some(
            "Note: `context_chain.auto_index` is off, so this answer comes from the last \
             `cora index` run and may miss later changes."
                .to_string(),
        );
    }

    let patterns = super::skip_patterns_from_config(Some(config)).unwrap_or_default();
    let same_patterns = bridge.parts().is_some_and(|(conn, id)| {
        conn.query_row(
            "SELECT index_config_hash FROM projects WHERE id = ?1",
            [id],
            |r| r.get::<_, Option<String>>(0),
        )
        .is_ok_and(|h| h == Some(super::schema::compute_index_config_hash(&patterns)))
    });
    if !same_patterns {
        return Some(
            "Note: the index was built with other ignore settings than this project's `.cora.yaml` \
             gives, so it was not refreshed and may miss later changes. Run `cora index` to update it."
                .to_string(),
        );
    }

    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let last = last.get_or_insert_default();
    if last
        .get(&root)
        .is_some_and(|t| t.elapsed() < QUERY_REFRESH_INTERVAL)
    {
        return None;
    }
    let update = |bridge| {
        let session = IndexSession::from_bridge(bridge, Some(config))?;
        session.conn.busy_timeout(QUERY_LOCK_WAIT)?;
        session.index(false)
    };
    // Another cora process may be writing at the same moment (#876). By the
    // second attempt it has usually done the work.
    let result = update(bridge).or_else(|_| update(IndexBridge::open_strict(start)?));
    match result {
        Ok(stats) if stats.errors > 0 => Some(format!(
            "Note: {} changed file(s) could not be indexed, so this answer may miss them.",
            stats.errors
        )),
        Ok(_) => {
            last.insert(root, Instant::now());
            None
        }
        Err(e) => Some(format!(
            "Note: the index could not be refreshed ({e:#}), so this answer may be out of date."
        )),
    }
}

/// An open, configured index for one project.
pub struct IndexSession {
    conn: Connection,
    project_id: i64,
    root: PathBuf,
    skip_patterns: Option<Vec<String>>,
}

impl IndexSession {
    /// Open (creating if needed) the global index for the project containing
    /// the current directory and configure the process. For the commands that
    /// write the index: they wait for another writer to finish.
    pub fn open(source: ConfigSource<'_>) -> Result<Self> {
        super::wait_long_for_writers(true);
        Self::open_at(&std::env::current_dir()?, source)
    }

    /// [`Self::open`] for the project containing `start`.
    pub fn open_at(start: &Path, source: ConfigSource<'_>) -> Result<Self> {
        let bridge = IndexBridge::open_or_create(start)?;
        Self::from_bridge(bridge, load_config(source).as_ref())
    }

    /// [`Self::open_at`] against an explicit database file instead of the
    /// process-global data dir (tests: a per-test temp DB, #610).
    #[cfg(test)]
    pub fn open_at_db(db_path: &Path, start: &Path, source: ConfigSource<'_>) -> Result<Self> {
        let bridge = IndexBridge::open_or_create_at(db_path, start)?;
        Self::from_bridge(bridge, load_config(source).as_ref())
    }

    /// Build a session from an already-open bridge and loaded config.
    pub fn from_bridge(bridge: IndexBridge, config: Option<&Config>) -> Result<Self> {
        let (conn, project_id, root) = bridge.into_strict_parts()?;
        let configured = configure(config);
        Ok(Self {
            conn,
            project_id,
            root,
            skip_patterns: configured.skip_patterns,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn skip_patterns(&self) -> Option<&[String]> {
        self.skip_patterns.as_deref()
    }

    /// Incremental index with the session's skip patterns.
    pub fn index(&self, verbose: bool) -> Result<IndexStats> {
        super::index_project_with_skip(&self.conn, &self.root, verbose, self.skip_patterns())
    }

    /// Incremental index limited to files `include` accepts (root-relative
    /// path). Skip patterns still apply; unrelated stored rows are kept.
    pub fn index_matching(
        &self,
        verbose: bool,
        include: &dyn Fn(&str) -> bool,
    ) -> Result<IndexStats> {
        super::index_project_filtered(
            &self.conn,
            &self.root,
            verbose,
            self.skip_patterns(),
            Some(include),
        )
    }

    /// Stored totals for this project.
    pub fn summary(&self) -> Result<IndexSummary> {
        super::index_stats(&self.conn, self.project_id)
    }

    /// Remove index rows for files that no longer exist. Returns the count.
    pub fn prune(&self) -> Result<usize> {
        super::prune_deleted(&self.conn, self.project_id, &self.root)
    }

    /// Drop everything stored for this project and re-register it.
    pub fn rebuild(&mut self) -> Result<()> {
        self.project_id = super::schema::reset_project(
            &self.conn,
            self.project_id,
            &self.root.to_string_lossy(),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project(cora_yaml: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join(".cora.yaml"), cora_yaml).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "pub fn alpha() {}\n").unwrap();
        fs::create_dir_all(root.join("gen")).unwrap();
        fs::write(root.join("gen/b.rs"), "pub fn beta() {}\n").unwrap();
        fs::create_dir_all(root.join("vendor")).unwrap();
        fs::write(root.join("vendor/c.rs"), "pub fn gamma() {}\n").unwrap();
        (dir, root)
    }

    const YAML: &str = "brain:\n  embedding: off\nignore:\n  files:\n    - \"gen/**\"\nrules_engine:\n  index_skip_files:\n    - \"vendor/**\"\n";

    fn memory_bridge(root: &Path) -> IndexBridge {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::index::schema::run_migrations(&conn).unwrap();
        IndexBridge::from_connection(conn, root).unwrap()
    }

    #[test]
    fn project_only_config_merges_skip_sources_and_resolves_backend() {
        let (_d, root) = project(YAML);
        let config = load_project_only(&root).expect("config");
        let configured = configure(Some(&config));
        assert_eq!(configured.brain_mode, "off");
        assert_eq!(configured.backend, Backend::Off);
        let pats = configured.skip_patterns.unwrap();
        assert!(pats.contains(&"gen/**".to_string()), "{pats:?}");
        assert!(pats.contains(&"vendor/**".to_string()), "{pats:?}");
    }

    #[test]
    fn search_setup_resolves_backend_from_project_config() {
        // The MCP brain tool calls configure_for_search(ProjectOnly): the
        // backend string must come from the project's .cora.yaml.
        let (_d, root) = project(YAML);
        let configured = configure_for_search(ConfigSource::ProjectOnlyAt(&root));
        assert_eq!(configured.brain_mode, "off");
        assert_eq!(configured.backend, Backend::Off);
    }

    #[test]
    fn explicit_config_path_is_honored_by_full_source() {
        // `cora --config X serve` threads X through ConfigSource::Full.
        let (_d, root) = project("brain:\n  embedding: off\n");
        let other = root.join("other.yaml");
        fs::write(&other, "ignore:\n  files:\n    - \"only-in-explicit/**\"\n").unwrap();
        let config = load_config(ConfigSource::Full(other.to_str())).expect("config");
        let pats = crate::index::skip_patterns_from_config(Some(&config)).unwrap();
        assert!(
            pats.contains(&"only-in-explicit/**".to_string()),
            "{pats:?}"
        );
    }

    #[test]
    fn session_indexes_incrementally_and_excludes_skipped() {
        let (_d, root) = project(YAML);
        let config = load_project_only(&root);
        let session = IndexSession::from_bridge(memory_bridge(&root), config.as_ref()).unwrap();
        assert_eq!(session.root(), root.as_path());

        let first = session.index(false).unwrap();
        assert_eq!(first.files_indexed, 1, "only src/a.rs: {first:?}");
        assert!(first.files_excluded >= 2, "{first:?}");
        assert_eq!(session.summary().unwrap().total_files, 1);

        // Second run: nothing changed.
        let second = session.index(false).unwrap();
        assert_eq!(second.files_indexed, 0, "{second:?}");
        assert!(second.files_skipped >= 1, "{second:?}");

        // Change a file: only it is re-indexed.
        fs::write(
            root.join("src/a.rs"),
            "pub fn alpha() {}\npub fn alpha2() {}\n",
        )
        .unwrap();
        let third = session.index(false).unwrap();
        assert_eq!(third.files_indexed, 1, "{third:?}");
    }

    #[test]
    fn a_query_refresh_sees_new_changed_and_deleted_files() {
        let (_d, root) = project(YAML);
        let config = load_project_only(&root).unwrap();
        let names = || -> Vec<String> {
            let bridge = IndexBridge::open_strict(&root).unwrap();
            let (conn, id) = bridge.parts().unwrap();
            let mut stmt = conn
                .prepare("SELECT name FROM symbols WHERE project_id = ?1 ORDER BY name")
                .unwrap();
            let rows = stmt.query_map([id], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        // All unit tests share one database, so another test can hold its lock
        // longer than a query waits; then the query says so and is asked again.
        let refresh = || {
            let mut note = None;
            for _ in 0..20 {
                std::thread::sleep(QUERY_REFRESH_INTERVAL);
                note = refresh_for_query(&root, &config);
                if !note.as_ref().is_some_and(|n| n.contains("locked")) {
                    break;
                }
                eprintln!("{note:?}");
            }
            note
        };

        IndexBridge::open_or_create(&root).unwrap();
        let note = refresh().expect("a project that was never indexed");
        assert!(note.contains("Run `cora index`"), "{note}");
        assert!(names().is_empty());

        IndexSession::open_at(&root, ConfigSource::ProjectOnlyAt(&root))
            .unwrap()
            .index(false)
            .unwrap();
        assert_eq!(names(), ["alpha"]);

        // A project without any file left is still an indexed one.
        fs::remove_file(root.join("src/a.rs")).unwrap();
        assert_eq!(refresh(), None);
        assert!(names().is_empty());
        fs::write(root.join("src/a.rs"), "pub fn alpha() {}\n").unwrap();
        assert_eq!(refresh(), None);
        assert_eq!(names(), ["alpha"]);

        fs::write(root.join("src/new.rs"), "pub fn brand_new() {}\n").unwrap();
        assert_eq!(refresh(), None);
        assert_eq!(names(), ["alpha", "brand_new"]);

        // Same size, and likely the same second: only the sub-second time differs.
        fs::write(root.join("src/new.rs"), "pub fn brand_old() {}\n").unwrap();
        assert_eq!(refresh(), None);
        assert_eq!(names(), ["alpha", "brand_old"]);

        fs::remove_file(root.join("src/new.rs")).unwrap();
        assert_eq!(refresh(), None);
        assert_eq!(names(), ["alpha"]);

        // An indexed file that can no longer be read as text leaves no old symbols.
        fs::write(root.join("src/new.rs"), "pub fn brand_new() {}\n").unwrap();
        assert_eq!(refresh(), None);
        fs::write(root.join("src/new.rs"), b"// \xff\npub fn other() {}\n").unwrap();
        assert_eq!(refresh(), None);
        assert_eq!(names(), ["alpha"]);

        // Other ignore patterns than the index has: say so, do not rebuild it.
        let mut other = config.clone();
        other.ignore.files.push("src/a.rs".to_string());
        std::thread::sleep(QUERY_REFRESH_INTERVAL);
        let note = refresh_for_query(&root, &other).expect("other ignore patterns");
        assert!(note.contains("ignore settings"), "{note}");
        assert_eq!(names(), ["alpha"]);

        let mut off = config.clone();
        off.context_chain.auto_index = false;
        fs::write(root.join("src/late.rs"), "pub fn late() {}\n").unwrap();
        let note = refresh_for_query(&root, &off).expect("auto_index is off");
        assert!(note.contains("auto_index"), "{note}");
        assert_eq!(names(), ["alpha"]);
    }

    #[test]
    fn rebuild_resets_project_and_prune_counts_deleted() {
        let (_d, root) = project(YAML);
        let config = load_project_only(&root);
        let mut session = IndexSession::from_bridge(memory_bridge(&root), config.as_ref()).unwrap();
        session.index(false).unwrap();
        fs::remove_file(root.join("src/a.rs")).unwrap();
        assert_eq!(session.prune().unwrap(), 1);

        session.index(false).unwrap();
        session.rebuild().unwrap();
        assert_eq!(session.summary().unwrap().total_files, 0);
    }

    #[test]
    fn scanners_and_indexing_share_one_skip_source() {
        let (_d, root) = project(YAML);
        let config = load_project_only(&root).unwrap();
        let session = IndexSession::from_bridge(memory_bridge(&root), Some(&config)).unwrap();
        let review_patterns = crate::engine::deterministic::skip_patterns(&config);
        assert_eq!(Some(review_patterns.as_slice()), session.skip_patterns());
        let matcher = crate::engine::path_match::PathMatcher::new(&review_patterns);
        assert!(matcher.is_match("gen/b.rs"));
        assert!(matcher.is_match("vendor/c.rs"));
    }
}
