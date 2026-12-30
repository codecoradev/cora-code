//! Brain Mode — hybrid search combining FTS5 + a code embedding model + graph proximity.
//!
//! RRF fusion (k=10) merges 4 signal sources into ranked results.
//! Pattern adopted from uteke `doc_search_hybrid()`.
//!
//! Vectors are stored one vecq file per project and model (`index::vector`), rebuilt
//! from the project's symbols after every index run that changed them.

use crate::embed::{
    Backend, active_backend, active_dims, active_provider_name, embed_batch_dispatch,
    embed_code_dispatch,
};
use crate::index::symbols::SymbolQuery;
use crate::index::vector::{self, Loaded, ProjectVectors};
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

/// RRF constant. Smaller than the usual 60, so that a first place counts for more.
const RRF_K: f32 = 10.0;

/// The text of a symbol answers a question better than its name and signature
/// do, so it counts twice. This and [`RRF_K`] were chosen by measurement (#880):
/// more weight ranks questions a little better and plain symbol names worse.
const TEXT_WEIGHT: f32 = 2.0;

/// What is left of the score of test code. The name of a test is a sentence about
/// behaviour, so it often fits a question better than the code it tests (#890).
const TEST_FACTOR: f32 = 0.5;

/// Fewest words that can describe one test. One or two are in many names.
const NAMING_TERMS: usize = 3;

/// Share of the scores of the next best matches in the same file that is added
/// to a match: several matches in one file support each other (#890).
const FILE_SUPPORT: f32 = 0.4;

/// How many other matches of a file count for [`FILE_SUPPORT`].
const FILE_MATCHES: usize = 3;

/// Matches taken from each signal for a question, whatever the caller's limit:
/// the first results must not depend on how many are asked for.
const QUESTION_FETCH: usize = 100;

/// A brain search result with provenance information.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BrainResult {
    pub symbol_id: i64,
    pub name: String,
    pub kind: String,
    pub file: String,
    pub line: i64,
    pub signature: String,
    /// Fused RRF score (higher = better).
    pub score: f32,
    /// Which signals contributed: fts, vector, graph, text.
    pub signals: Vec<String>,
}

/// Why the vector signal did or did not contribute to a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorState {
    /// The index answered with at least one symbol of this project.
    Used,
    /// The index answered, but nothing of this project was near the query.
    NoHits,
    /// No vector index is loaded, or it is empty (`cora index` builds it).
    IndexEmpty,
    /// The index was built with other dimensions than the active embedding.
    DimsMismatch,
    /// The code embedding model is not available (or `brain.embedding: off`):
    /// the vector signal is off, the other signals answer alone.
    Off,
}

/// How a brain search was answered: which signals found how much.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BrainDiagnostics {
    /// Search terms the question was reduced to (natural-language mode).
    pub terms: Vec<String>,
    pub fts_hits: usize,
    pub vector_hits: usize,
    pub graph_hits: usize,
    /// Matches in function bodies and comments (questions only).
    pub text_hits: usize,
    pub vector: VectorState,
    /// Embedding tier the project was indexed with (`static` is text-only).
    pub embedding_tier: Option<String>,
}

impl BrainDiagnostics {
    /// Human-readable warnings about a signal that cannot be trusted.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.vector {
            VectorState::IndexEmpty => out.push(
                "vector index is empty or not loaded: results come from keyword, text and \
                 graph signals only (run `cora index`)"
                    .to_string(),
            ),
            VectorState::DimsMismatch => out.push(
                "vector index was built with other dimensions than the active embedding: \
                 vector signal skipped (run `cora index --rebuild`)"
                    .to_string(),
            ),
            VectorState::Off => out.push(
                "vector signal is off (the code embedding model is not available): results come \
                 from keyword, text and graph signals only. Run `cora index` with network access once \
                 to download the model, or see CORA_EMBED_MODEL_DIR"
                    .to_string(),
            ),
            _ => {}
        }
        if self.fts_hits == 0 && self.text_hits == 0 && self.vector_hits > 0 {
            out.push("no keyword matches: every result comes from the vector signal".to_string());
        }
        out
    }
}

/// Results of a brain search plus how they were found.
#[derive(Debug, Clone)]
pub struct BrainReport {
    pub results: Vec<BrainResult>,
    pub diagnostics: BrainDiagnostics,
}

/// Words that carry no symbol name in a question.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how",
    "i", "in", "is", "it", "its", "of", "on", "or", "that", "the", "this", "to", "was", "what",
    "when", "where", "which", "who", "why", "with",
];

/// Most terms a question is reduced to.
const MAX_TERMS: usize = 8;

/// Reduce a natural-language question to the words that can name a symbol:
/// lowercased, stop words dropped, and each `snake_case` word kept whole and
/// split (`web_search` -> `web_search`, `web`, `search`). Falls back to the
/// whole query when nothing is left.
pub fn question_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let push = |t: String, terms: &mut Vec<String>| {
        if t.len() >= 2 && !STOP_WORDS.contains(&t.as_str()) && !terms.contains(&t) {
            terms.push(t);
        }
    };
    for raw in query.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let word = raw.trim_matches('_').to_lowercase();
        if word.is_empty() {
            continue;
        }
        push(word.clone(), &mut terms);
        if word.contains('_') {
            for part in word.split('_') {
                push(part.to_string(), &mut terms);
            }
        }
    }
    terms.truncate(MAX_TERMS);
    if terms.is_empty() {
        let whole = query.trim().to_string();
        if !whole.is_empty() {
            terms.push(whole);
        }
    }
    terms
}

/// Vector file of a project for the active model.
fn project_vector_path(project_id: i64) -> std::path::PathBuf {
    vector::project_file(project_id, active_backend().tag())
}

/// Identifies a vector file and the model it was made with.
fn vectors_stamp(file: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(crate::embed::model_fingerprint());
    hash.update(file);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Before the stamp of a file that lacks the latest symbols.
const OUTDATED: &str = "outdated:";

/// Note in the transaction that changes symbols that the vector file no longer
/// has them all, so a later run catches up when this one cannot.
pub(super) fn mark_outdated(conn: &Connection, project_id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE projects SET vectors_stamp = ?2 || vectors_stamp
         WHERE id = ?1 AND substr(vectors_stamp, 1, length(?2)) != ?2",
        rusqlite::params![project_id, OUTDATED],
    )?;
    Ok(())
}

/// Bring the project's vector file in line with its symbols and replace it.
///
/// Only new symbols are embedded, and vectors of symbols that no longer exist
/// are removed; nothing is shared with other projects. Returns the number of
/// symbols of the project.
pub fn embed_project(conn: &Connection, project_id: i64) -> Result<usize> {
    if active_backend() == Backend::Off {
        // No model, no vectors: drop what an earlier model left so nothing stale is read.
        vector::forget(&project_vector_path(project_id));
        vector::remove_project_files(project_id, None);
        vector::remove_legacy_shared_index();
        return Ok(0);
    }
    let path = project_vector_path(project_id);
    // One process at a time from reading the symbols to replacing the file:
    // otherwise the one that read first can replace a newer file with its own.
    let tx = super::write_transaction(conn)?;
    let mut stmt =
        tx.prepare("SELECT id, name, signature FROM symbols WHERE project_id = ?1 ORDER BY id")?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map(rusqlite::params![project_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .filter_map(|r| r.ok())
        .collect();

    if rows.is_empty() {
        // A project without symbols has no vectors.
        vector::forget(&path);
        let _ = std::fs::remove_file(&path);
        return Ok(0);
    }

    let embed = |positions: &[usize]| {
        let texts: Vec<String> = positions
            .iter()
            .map(|i| {
                let (_, name, signature) = &rows[*i];
                if signature.is_empty() || signature == name {
                    name.clone()
                } else {
                    format!("{name} {signature}")
                }
            })
            .collect();
        embed_batch_dispatch(&texts)
    };
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let dims = active_dims();
    let count = rows.len();
    // The file is only updated when it is the one this database knows, written
    // with this model. It is not after a change of model, when `cora.db` was
    // deleted or restored, or after a crash: its ids may then mean other symbols.
    let stamp: Option<String> = tx.query_row(
        "SELECT vectors_stamp FROM projects WHERE id = ?1",
        rusqlite::params![project_id],
        |row| row.get(0),
    )?;
    let stamp = stamp.as_deref().map(|s| s.trim_start_matches(OUTDATED));
    let old = std::fs::read(&path)
        .ok()
        .filter(|bytes| stamp == Some(vectors_stamp(bytes).as_str()));

    let t_write = std::time::Instant::now();
    let saved = ProjectVectors::refresh(old.as_deref(), dims, &ids, embed)
        .save(&path)
        .context("save the project's vectors")?;
    vector::forget(&path);
    let write_ms = t_write.elapsed().as_millis();

    // The file of a model this project no longer uses, and the former shared
    // index (nothing reads it any more), are dead weight.
    vector::remove_project_files(project_id, Some(active_backend().tag()));
    vector::remove_legacy_shared_index();

    let provider = active_provider_name();
    let tier = active_backend().tier();
    tx.execute(
        "UPDATE projects SET embedding_tier = ?3, embedding_dims = ?1, \
         embedding_provider = ?4, last_embedded_at = datetime('now'), vectors_stamp = ?5 WHERE id = ?2",
        // rusqlite 0.41 binds only i64; dims and limits are small.
        rusqlite::params![
            i64::try_from(dims).unwrap_or(i64::MAX),
            project_id,
            tier,
            provider,
            vectors_stamp(&saved)
        ],
    )?;
    drop(stmt);
    tx.commit()?;

    tracing::info!(
        "Embedded {count} symbols for project {project_id} ({write_ms} ms, provider={provider}, dims={dims})",
    );
    Ok(count)
}

/// Hybrid brain search: FTS5 + vector KNN + graph proximity → RRF fusion. A
/// question ([`brain_search_report`]) also searches the text of the symbols.
pub fn brain_search(
    conn: &Connection,
    project_id: i64,
    query: &str,
    limit: usize,
) -> Result<Vec<BrainResult>> {
    Ok(brain_search_report(conn, project_id, query, limit, QueryKind::Name)?.results)
}

/// What the text of a brain search is, which decides how it is searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    /// Words of one symbol name: a match needs all of them. That finds nothing
    /// for a sentence and left only the (noisy) vector signal (#717).
    Name,
    /// The name and signature of a symbol, to find similar ones. It is reduced
    /// to its content words, and a symbol matching more of them ranks higher.
    Signature,
    /// A question: like [`Self::Signature`], and the text of the symbols is
    /// searched too. A signature must not do that, its `pub`, `fn` and `str`
    /// are in every body.
    Question,
}

/// `brain_search` that also reports which signals found what.
pub fn brain_search_report(
    conn: &Connection,
    project_id: i64,
    query: &str,
    limit: usize,
    kind: QueryKind,
) -> Result<BrainReport> {
    let limit = limit.min(50);
    let natural = kind != QueryKind::Name;
    // One word is a name to look up, and must be found as it is.
    let question = kind == QueryKind::Question && query.split_whitespace().nth(1).is_some();
    let fetch_limit = if question { QUESTION_FETCH } else { limit * 2 };

    let terms = if natural {
        question_terms(query)
    } else {
        Vec::new()
    };
    let fts_hits = if question {
        fts5_question_search(conn, project_id, &terms, fetch_limit)
    } else if natural {
        fts5_terms_search(conn, project_id, query, &terms, fetch_limit)
    } else {
        fts5_search(conn, project_id, query, fetch_limit)
    };
    let (vec_hits, vector_state) = vector_search_state(project_id, query, fetch_limit);
    let graph_hits = graph_proximity_search(conn, project_id, &fts_hits, fetch_limit);
    let text_hits = if kind == QueryKind::Question {
        crate::index::text::search(conn, project_id, query, STOP_WORDS, fetch_limit).unwrap_or_else(
            |e| {
                tracing::warn!("text search error: {e}");
                Vec::new()
            },
        )
    } else {
        Vec::new()
    };

    let embedding_tier: Option<String> = conn
        .query_row(
            "SELECT embedding_tier FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )
        .ok();
    // ── RRF Fusion ──────────────────────────────────────────────────────
    let signals: [(&str, f32, Vec<i64>); 4] = [
        ("fts", 1.0, fts_hits.iter().map(|h| h.0).collect()),
        ("vector", 1.0, vec_hits.iter().map(|h| h.0).collect()),
        ("graph", 1.0, graph_hits.iter().map(|h| h.0).collect()),
        ("text", TEXT_WEIGHT, text_hits.iter().map(|h| h.0).collect()),
    ];
    let mut fused: HashMap<i64, (f32, Vec<String>)> = HashMap::new();
    for (name, weight, hits) in &signals {
        for (rank, id) in hits.iter().enumerate() {
            let entry = fused.entry(*id).or_default();
            entry.0 += weight / (RRF_K + (rank as f32 + 1.0));
            entry.1.push((*name).to_string());
        }
    }

    if question {
        weigh_by_file(conn, &mut fused, &terms, is_about_tests(query));
    }

    let mut ranked: Vec<_> = fused.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.0
            .partial_cmp(&a.1.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked.truncate(limit);

    // Batch fetch all symbol rows in a single query (was N+1 individual queries)
    let results = batch_get_symbols(conn, &ranked);

    Ok(BrainReport {
        results,
        diagnostics: BrainDiagnostics {
            terms,
            fts_hits: fts_hits.len(),
            vector_hits: vec_hits.len(),
            graph_hits: graph_hits.len(),
            text_hits: text_hits.len(),
            vector: vector_state,
            embedding_tier,
        },
    })
}

// ── Signal sources ───────────────────────────────────────────────────────

/// FTS5 keyword search → (symbol_id, rank_score) pairs.
fn fts5_search(conn: &Connection, project_id: i64, query: &str, limit: usize) -> Vec<(i64, f64)> {
    let mut hits = fts5_matches(conn, project_id, &SymbolQuery::text(query));
    hits.truncate(limit);
    hits
}

fn fts5_matches(conn: &Connection, project_id: i64, query: &SymbolQuery) -> Vec<(i64, f64)> {
    match crate::index::search(conn, project_id, query) {
        Ok(results) => results
            .into_iter()
            .map(|r| (r.symbol.id, r.score))
            .collect(),
        Err(e) => {
            tracing::warn!("FTS5 search error: {e}");
            Vec::new()
        }
    }
}

/// Whether a question asks for tests.
fn is_about_tests(query: &str) -> bool {
    query.split(|c: char| !c.is_alphanumeric()).any(|word| {
        matches!(
            word.to_lowercase().as_str(),
            "test" | "tests" | "tested" | "testing" | "unittest" | "unittests" | "pytest"
        )
    })
}

/// Adjust the scores for a question: test code counts less, and matches in one
/// file support each other. A test counts in full when the question is about
/// tests or when its name has all of at least [`NAMING_TERMS`] words, so it can be
/// found by its name.
fn weigh_by_file(
    conn: &Connection,
    fused: &mut HashMap<i64, (f32, Vec<String>)>,
    terms: &[String],
    about_tests: bool,
) {
    let Ok(mut stmt) = conn.prepare("SELECT file, is_test, name FROM symbols WHERE id = ?1") else {
        return;
    };
    let mut files: HashMap<String, Vec<(i64, f32)>> = HashMap::new();
    for (id, (score, _)) in fused.iter() {
        let row = stmt.query_row([id], |r| {
            Ok((r.get(0)?, r.get::<_, bool>(1)?, r.get::<_, String>(2)?))
        });
        let Ok((file, is_test, name)) = row else {
            continue;
        };
        let named = || {
            let name = name.to_lowercase();
            terms.len() >= NAMING_TERMS && terms.iter().all(|t| name.contains(t.as_str()))
        };
        let factor = if is_test && !about_tests && !named() {
            TEST_FACTOR
        } else {
            1.0
        };
        files.entry(file).or_default().push((*id, score * factor));
    }
    for matches in files.values_mut() {
        matches.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for (at, (id, score)) in matches.iter().enumerate() {
            let others = matches.iter().enumerate().filter(|(other, _)| *other != at);
            let support: f32 = others.take(FILE_MATCHES).map(|(_, m)| m.1).sum();
            if let Some(entry) = fused.get_mut(id) {
                entry.0 = score + FILE_SUPPORT * support;
            }
        }
    }
}

/// FTS5 search for the words of a question. A symbol is ranked by the words it
/// matches, a rare word counting more than one that is in many names, then by
/// its best rank for any of them.
fn fts5_question_search(
    conn: &Connection,
    project_id: i64,
    terms: &[String],
    limit: usize,
) -> Vec<(i64, f64)> {
    let count = "SELECT COUNT(*) FROM symbols WHERE project_id = ?1";
    let symbols: i64 = conn
        .query_row(count, [project_id], |r| r.get(0))
        .unwrap_or(0);
    // id -> (weight of the words matched, best position, best score)
    let mut found: HashMap<i64, (f64, usize, f64)> = HashMap::new();
    for term in terms {
        // All of them: their number says how rare the word is.
        let query = SymbolQuery {
            limit: usize::MAX,
            ..SymbolQuery::text(term)
        };
        let hits = fts5_matches(conn, project_id, &query);
        let rarity = (symbols as f64 / (hits.len() as f64 + 1.0)).ln().max(0.1);
        for (pos, (id, score)) in hits.into_iter().enumerate() {
            let e = found.entry(id).or_insert((0.0, pos, score));
            e.0 += rarity;
            if pos < e.1 {
                (e.1, e.2) = (pos, score);
            }
        }
    }
    let mut ranked: Vec<_> = found.into_iter().collect();
    ranked.sort_by(|(a_id, a), (b_id, b)| {
        b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a_id.cmp(b_id))
    });
    ranked.truncate(limit);
    ranked.into_iter().map(|(id, m)| (id, m.2)).collect()
}

/// FTS5 search for a signature: the whole query first (all words in one name),
/// then each content word on its own. A symbol is ranked by how many of the
/// words it matches, then by its best rank for any of them.
fn fts5_terms_search(
    conn: &Connection,
    project_id: i64,
    query: &str,
    terms: &[String],
    limit: usize,
) -> Vec<(i64, f64)> {
    // id -> (terms matched, best position, best score)
    let mut found: HashMap<i64, (usize, usize, f64)> = HashMap::new();
    if terms.len() > 1 {
        for (pos, (id, score)) in fts5_search(conn, project_id, query, limit)
            .into_iter()
            .enumerate()
        {
            found.insert(id, (terms.len(), pos, score));
        }
    }
    for term in terms {
        for (pos, (id, score)) in fts5_search(conn, project_id, term, limit)
            .into_iter()
            .enumerate()
        {
            let e = found.entry(id).or_insert((0, pos, score));
            if e.0 < terms.len() {
                e.0 += 1;
            }
            if pos < e.1 {
                e.1 = pos;
                e.2 = score;
            }
        }
    }
    let mut ranked: Vec<(i64, (usize, usize, f64))> = found.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.0
            .cmp(&a.1.0)
            .then_with(|| a.1.1.cmp(&b.1.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(id, (_, _, score))| (id, score))
        .collect()
}

/// True when the project's vector file is missing or is not the one written for
/// the present symbols with the active model: it must be updated even if no
/// source file changed since the last `cora index`, for example on the first run
/// after the model changed or after a run that could not write it.
pub fn project_needs_embedding(conn: &Connection, project_id: i64) -> bool {
    if active_backend() == Backend::Off {
        return false;
    }
    let stamp: Option<String> = conn
        .query_row(
            "SELECT vectors_stamp FROM projects WHERE id = ?1",
            rusqlite::params![project_id],
            |row| row.get(0),
        )
        .unwrap_or_default();
    match std::fs::read(project_vector_path(project_id)) {
        Ok(bytes) => stamp != Some(vectors_stamp(&bytes)),
        // Without symbols there is nothing to embed.
        Err(_) => conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM symbols WHERE project_id = ?1)",
                rusqlite::params![project_id],
                |row| row.get(0),
            )
            .unwrap_or(true),
    }
}

/// Meaning-based matches for a multi-word query, to complete a keyword search
/// that found too little: the question is searched with the full hybrid
/// ([`brain_search_report`] in natural-language mode) and symbols the keyword
/// search already returned (`exclude`) are left out. Returns at most `room`
/// results, optionally restricted to a symbol kind and a file path prefix.
pub fn semantic_matches(
    conn: &Connection,
    project_id: i64,
    text: &str,
    exclude: &HashSet<i64>,
    kind: Option<&str>,
    file_prefix: Option<&str>,
    room: usize,
) -> Vec<BrainResult> {
    if room == 0 || text.split_whitespace().count() < 2 {
        return Vec::new();
    }
    let Ok(report) = brain_search_report(conn, project_id, text, 50, QueryKind::Question) else {
        return Vec::new();
    };
    report
        .results
        .into_iter()
        .filter(|r| !exclude.contains(&r.symbol_id))
        .filter(|r| kind.is_none_or(|k| r.kind == k))
        .filter(|r| file_prefix.is_none_or(|p| r.file.starts_with(p)))
        .take(room)
        .collect()
}

/// Nearest symbols of the project by meaning → (symbol_id, cosine_similarity)
/// pairs, with how the vector signal fared. Loads only this project's vector
/// file (cached per process, reloaded when the file changes).
fn vector_search_state(
    project_id: i64,
    query: &str,
    limit: usize,
) -> (Vec<(i64, f32)>, VectorState) {
    if active_backend() == Backend::Off {
        return (Vec::new(), VectorState::Off);
    }
    let dims = active_dims();
    let vectors = match vector::load_cached(&project_vector_path(project_id), dims) {
        Loaded::Ready(v) if v.len() > 0 => v,
        Loaded::Ready(_) | Loaded::Missing => return (Vec::new(), VectorState::IndexEmpty),
        Loaded::Unreadable(why) => {
            tracing::warn!(
                "vector file of project {project_id} is unreadable ({why}); run `cora index` to rebuild it"
            );
            return (Vec::new(), VectorState::IndexEmpty);
        }
        Loaded::DimsMismatch { file, wanted } => {
            tracing::warn!(
                "vector file of project {project_id} has {file} dimensions, the model has {wanted}; run `cora index` to rebuild it"
            );
            return (Vec::new(), VectorState::DimsMismatch);
        }
    };

    let vec = embed_code_dispatch(query);
    if vec.len() != vectors.dim() {
        return (Vec::new(), VectorState::DimsMismatch);
    }

    let hits = vectors.search(&vec, limit);
    let state = if hits.is_empty() {
        VectorState::NoHits
    } else {
        VectorState::Used
    };
    (hits, state)
}

/// Graph proximity from top FTS result → (symbol_id, proximity) pairs.
fn graph_proximity_search(
    conn: &Connection,
    project_id: i64,
    fts_results: &[(i64, f64)],
    limit: usize,
) -> Vec<(i64, f32)> {
    if fts_results.is_empty() {
        return Vec::new();
    }

    let top_id = fts_results[0].0;
    let top_name: String = match conn.query_row(
        "SELECT name FROM symbols WHERE id = ?1",
        rusqlite::params![top_id],
        |row| row.get(0),
    ) {
        Ok(n) => n,
        Err(_) => return Vec::new(),
    };

    let Ok(mut stmt) = conn.prepare(
        // The names on both ends of the edges of the top match, then their
        // symbols: joining the two tables on `OR` compares every pair.
        "WITH near AS (
             SELECT source, target FROM edges WHERE source = ?1 AND project_id = ?2
             UNION
             SELECT source, target FROM edges WHERE target = ?1 AND project_id = ?2)
         SELECT id FROM symbols
         WHERE name IN (SELECT source FROM near UNION SELECT target FROM near)
         AND project_id = ?2 AND id != ?3
         ORDER BY id
         LIMIT ?4",
    ) else {
        return Vec::new();
    };

    let ids: Vec<(i64, f32)> = stmt
        .query_map(
            rusqlite::params![
                top_name,
                project_id,
                top_id,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |row| row.get(0),
        )
        .ok()
        .map(|rows| {
            rows.filter_map(|r| r.ok())
                .enumerate()
                .map(|(i, id)| (id, 1.0 / (i as f32 + 2.0)))
                .collect()
        })
        .unwrap_or_default();

    ids
}

/// Fetch multiple symbol rows in a single `WHERE id IN (...)` query.
/// Replaces the N+1 `get_symbol_by_id` pattern.
fn batch_get_symbols(conn: &Connection, ranked: &[(i64, (f32, Vec<String>))]) -> Vec<BrainResult> {
    if ranked.is_empty() {
        return Vec::new();
    }

    // Build placeholder string: ?, ?, ?, ...
    let placeholders = ranked.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    let sql = format!(
        "SELECT id, name, kind, file, line, signature \
         FROM symbols WHERE id IN ({placeholders})"
    );

    let ids: Vec<i64> = ranked.iter().map(|(id, _)| *id).collect();
    let params: Vec<&dyn rusqlite::types::ToSql> = ids
        .iter()
        .map(|id| id as &dyn rusqlite::types::ToSql)
        .collect();

    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("batch_get_symbols prepare error: {e}");
            return Vec::new();
        }
    };

    // Build a lookup map: symbol_id → (score, signals)
    let mut score_map: HashMap<i64, (f32, Vec<String>)> = HashMap::with_capacity(ranked.len());
    for (id, (score, signals)) in ranked {
        score_map.insert(*id, (*score, signals.clone()));
    }

    let results: Vec<BrainResult> = stmt
        .query_map(params.as_slice(), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .ok()
        .map(|rows| {
            rows.filter_map(|r| r.ok())
                .filter_map(|(id, name, kind, file, line, signature)| {
                    score_map.remove(&id).map(|(score, mut signals)| {
                        signals.sort();
                        signals.dedup();
                        BrainResult {
                            symbol_id: id,
                            name,
                            kind,
                            file,
                            line,
                            signature,
                            score,
                            signals,
                        }
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    // `IN (...)` returns rows in table order, not in rank order: restore the
    // fused ranking, best first, ties by symbol id so the order is stable.
    let mut results = results;
    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.symbol_id.cmp(&b.symbol_id))
    });
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (Connection, i64) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::index::schema::run_migrations(&conn).unwrap();
        let pid = crate::index::schema::get_or_create_project(&conn, "/tmp/brain-fixture").unwrap();
        (conn, pid)
    }

    /// A small project shaped like the web-search question of #717: the
    /// symbols that answer it, and short unrelated ones that matched before.
    fn fixture() -> (Connection, i64) {
        let (conn, pid) = db();
        let src = r#"
pub fn web_search(query: &str) -> String { pick_backend(query) }
pub fn pick_backend(query: &str) -> String { read_env(query) }
pub fn read_env(name: &str) -> String { name.to_string() }
pub fn commit() {}
pub fn is_at_eof() -> bool { true }
pub fn tzif() {}
"#;
        crate::index::index_file(&conn, pid, "src/net.rs", src, "rs").unwrap();
        (conn, pid)
    }

    #[test]
    fn neighbours_in_the_graph_come_from_the_same_project() {
        let (conn, a) = db();
        let b = crate::index::schema::get_or_create_project(&conn, "/tmp/other").unwrap();
        for (name, project) in [("top", a), ("near", a), ("far", a), ("near", b), ("up", a)] {
            conn.execute(
                "INSERT INTO symbols (name, kind, file, line, signature, language, project_id)
                 VALUES (?1, 'function', 'f.rs', 1, '', 'rs', ?2)",
                rusqlite::params![name, project],
            )
            .unwrap();
        }
        for (source, target, project) in [("top", "near", a), ("up", "top", a), ("top", "far", b)] {
            conn.execute(
                "INSERT INTO edges (source, kind, target, file, line, project_id)
                 VALUES (?1, 'USES', ?2, 'f.rs', 1, ?3)",
                rusqlite::params![source, target, project],
            )
            .unwrap();
        }
        let found = graph_proximity_search(&conn, a, &[(1, 1.0)], 10);
        let ids: Vec<i64> = found.iter().map(|f| f.0).collect();
        assert_eq!(ids, [2, 5]);
    }

    #[test]
    fn a_question_is_reduced_to_its_content_words() {
        let t = question_terms("how does web_search pick its backend and read env");
        assert_eq!(
            t,
            [
                "web_search",
                "web",
                "search",
                "pick",
                "backend",
                "read",
                "env"
            ]
        );
    }

    /// The fused ranking survives the symbol lookup: results come back best
    /// first, not in table order.
    #[test]
    fn results_are_returned_best_first() {
        let (conn, pid) = fixture();
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM symbols WHERE project_id = ?1 ORDER BY id")
            .unwrap()
            .query_map([pid], |r| r.get(0))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        // Ranked against table order: the last symbol scores highest.
        let ranked: Vec<(i64, (f32, Vec<String>))> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, (i as f32, vec!["fts".to_string()])))
            .collect();
        let out = batch_get_symbols(&conn, &ranked);
        let scores: Vec<f32> = out.iter().map(|r| r.score).collect();
        assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?}");
        assert_eq!(out[0].symbol_id, *ids.last().unwrap());
    }

    #[test]
    fn a_query_of_only_stop_words_keeps_the_whole_query() {
        assert_eq!(question_terms("how is it"), ["how is it"]);
        assert!(question_terms("   ").is_empty());
    }

    /// Regression set (#717): the question that returned only unrelated
    /// vector hits now finds the symbols that answer it through keywords.
    #[test]
    fn the_web_search_question_finds_its_answer_by_keyword() {
        let (conn, pid) = fixture();
        let q = "how does web_search pick its backend and read env";
        let report = brain_search_report(&conn, pid, q, 5, QueryKind::Question).unwrap();
        // Only the keyword signal is under test: a vector index on disk (the
        // developer's own) may add hits that carry no `fts` signal.
        let got: Vec<&str> = report
            .results
            .iter()
            .filter(|r| r.signals.iter().any(|s| s == "fts"))
            .map(|r| r.name.as_str())
            .collect();
        assert!(got.len() >= 3, "{got:?}");
        // The function the question names and the one it asks about lead;
        // which of the two is first depends on the graph signal.
        assert!(
            got[..2].contains(&"web_search") && got[..2].contains(&"pick_backend"),
            "{got:?}"
        );
        assert!(
            got.contains(&"pick_backend") && got.contains(&"read_env"),
            "{got:?}"
        );
        for noise in ["commit", "is_at_eof", "tzif"] {
            assert!(
                !got.contains(&noise),
                "{noise} must not match by keyword: {got:?}"
            );
        }
        assert!(report.diagnostics.fts_hits >= 3);
    }

    /// #880: the words of a question that are only in a comment or a body.
    #[test]
    fn a_question_finds_a_function_by_its_body_and_comment() {
        let (conn, pid) = db();
        let other = conn
            .query_row(
                "INSERT INTO projects (root_path, name) VALUES ('/o', 'o') RETURNING id",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        let source = "fn alpha() {\n    parkingMeter();\n}\n\n/// Retries when the server is overloaded.\nfn beta() {}\n";
        crate::index::index_file(&conn, pid, "a.rs", source, "rs").unwrap();
        crate::index::index_file(&conn, other, "a.rs", source, "rs").unwrap();
        let find = |q: &str| -> Vec<String> {
            let report = brain_search_report(&conn, pid, q, 5, QueryKind::Question).unwrap();
            let by_text = |r: &BrainResult| r.signals.iter().any(|s| s == "text");
            let hits = report.results.into_iter().filter(by_text);
            hits.map(|r| r.name).collect()
        };
        assert_eq!(find("what happens on a server overload"), ["beta"]);
        assert_eq!(find("where is the parking handled"), ["alpha"]);

        // A changed file and a deleted project take their text along.
        crate::index::index_file(&conn, pid, "a.rs", "fn alpha() {}\n", "rs").unwrap();
        assert!(find("server overload parking").is_empty());
        crate::index::schema::delete_project(&conn, other).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM symbol_text", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1);
    }

    fn best(conn: &Connection, pid: i64, q: &str, limit: usize) -> Vec<String> {
        let report = brain_search_report(conn, pid, q, limit, QueryKind::Question).unwrap();
        // Without the matches that only a vector file of the developer adds.
        let by_words = |r: &BrainResult| r.signals.iter().any(|s| s == "fts" || s == "text");
        let hits = report.results.into_iter().filter(by_words);
        hits.map(|r| r.name).collect()
    }

    /// #890: the name of a test says what happens, like the question does.
    #[test]
    fn a_question_ranks_the_code_before_its_test() {
        let (conn, pid) = db();
        let code = "fn retry() {\n    // The server is overloaded.\n}\n";
        let test = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn an_overloaded_server_is_asked_again() {}\n}\n";
        crate::index::index_file(&conn, pid, "src/net.rs", &format!("{code}{test}"), "rs").unwrap();
        crate::index::index_file(
            &conn,
            pid,
            "tests/net.rs",
            "fn overloaded_server_in_a_test_file() {}\n",
            "rs",
        )
        .unwrap();
        let got = best(&conn, pid, "what if the server is overloaded", 5);
        assert_eq!(got[0], "retry", "{got:?}");
        let got = best(&conn, pid, "is it overloaded", 5);
        assert_eq!(got[0], "retry", "one word does not name a test: {got:?}");
        // A question about tests and the name of a test still find the test.
        let got = best(&conn, pid, "test for an overloaded server", 5);
        assert_ne!(got[0], "retry", "{got:?}");
        let name = "an_overloaded_server_is_asked_again";
        assert_eq!(best(&conn, pid, name, 5)[0], name);
        assert_eq!(best(&conn, pid, &name.replace('_', " "), 5)[0], name);
    }

    #[test]
    fn a_question_about_tests_is_known_by_its_words() {
        for q in [
            "which tests cover it",
            "Test the cache",
            "run test_cache",
            "one two three four five six seven eight nine ten unit tests",
        ] {
            assert!(is_about_tests(q), "{q}");
        }
        for q in ["the latest version", "testament of a contest", ""] {
            assert!(!is_about_tests(q), "{q}");
        }
    }

    #[test]
    fn matches_in_one_file_support_each_other() {
        let mut fused: HashMap<i64, (f32, Vec<String>)> = HashMap::new();
        let (conn, pid) = db();
        for (id, file, is_test, score) in [
            (1, "one.rs", false, 1.0),
            (2, "many.rs", false, 0.9),
            (3, "many.rs", false, 0.5),
            (4, "many.rs", true, 0.8),
            (5, "many.rs", false, 0.3),
            (6, "many.rs", false, 0.2),
        ] {
            conn.execute(
                "INSERT INTO symbols (id, name, kind, file, line, project_id, is_test)
                 VALUES (?1, 'f', 'function', ?2, 1, ?3, ?4)",
                rusqlite::params![id, file, pid, is_test],
            )
            .unwrap();
            fused.insert(id, (score, vec![]));
        }
        let mut about_tests = fused.clone();
        weigh_by_file(&conn, &mut fused, &["x".to_string()], false);
        weigh_by_file(&conn, &mut about_tests, &["x".to_string()], true);
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-5, "{got} != {want}");
        near(fused[&1].0, 1.0);
        // The next three: 0.5, the test at half of 0.8, and 0.3.
        near(fused[&2].0, 0.9 + 0.4 * 1.2);
        near(fused[&4].0, 0.4 + 0.4 * 1.7);
        near(about_tests[&2].0, 0.9 + 0.4 * 1.6);
        near(about_tests[&4].0, 0.8 + 0.4 * 1.7);
    }

    #[test]
    fn a_rare_word_counts_more_than_common_ones() {
        let (conn, pid) = db();
        let mut source = String::from("fn quota() {}\nfn read_file() {}\n");
        for i in 0..40 {
            source.push_str(&format!("fn read_{i}() {{}}\nfn file_{i}() {{}}\n"));
        }
        crate::index::index_file(&conn, pid, "a.rs", &source, "rs").unwrap();
        let terms = ["read", "file", "quota"].map(String::from);
        let id = |name: &str| -> i64 {
            conn.query_row("SELECT id FROM symbols WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .unwrap()
        };
        let got = fts5_question_search(&conn, pid, &terms, 3);
        assert_eq!(got[0].0, id("quota"));
        assert_eq!(got[1].0, id("read_file"), "two words before one");
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn the_first_results_do_not_depend_on_the_limit() {
        let (conn, pid) = db();
        let add = |file: String, source: String| {
            crate::index::index_file(&conn, pid, &file, &source, "rs").unwrap();
        };
        // Four are better by name, four others by body: the one that is good in
        // both is only seen when enough matches of each are looked at.
        for i in 0..4 {
            add(format!("n{i}.rs"), format!("fn profile_{i}() {{}}\n"));
            let body = "zebra ".repeat(20);
            add(
                format!("b{i}.rs"),
                format!("fn f{i}() {{\n    // {body}\n}}\n"),
            );
        }
        let both = "fn a_much_longer_profile_name() {\n    // a zebra among many other words\n}\n";
        add("both.rs".into(), both.into());
        let q = "zebra profile";
        let all = best(&conn, pid, q, 50);
        assert_eq!(all[0], "a_much_longer_profile_name", "{all:?}");
        for limit in [1, 2, 5] {
            assert_eq!(best(&conn, pid, q, limit), all[..limit], "limit {limit}");
        }
    }

    /// The plain mode needs every word in one name, so the same sentence finds
    /// nothing by keyword; that is the failure the natural mode fixes.
    #[test]
    fn plain_mode_finds_nothing_for_a_sentence() {
        let (conn, pid) = fixture();
        let q = "how does web_search pick its backend and read env";
        let plain = brain_search_report(&conn, pid, q, 5, QueryKind::Name).unwrap();
        assert_eq!(plain.diagnostics.fts_hits, 0);
    }

    #[test]
    fn an_empty_or_mismatched_vector_index_is_reported() {
        let base = BrainDiagnostics {
            terms: vec![],
            fts_hits: 2,
            vector_hits: 0,
            graph_hits: 0,
            text_hits: 0,
            vector: VectorState::IndexEmpty,
            embedding_tier: None,
        };
        assert!(
            base.warnings()
                .iter()
                .any(|w| w.contains("vector index is empty"))
        );
        let mismatch = BrainDiagnostics {
            vector: VectorState::DimsMismatch,
            ..base.clone()
        };
        assert!(
            mismatch
                .warnings()
                .iter()
                .any(|w| w.contains("other dimensions"))
        );
        let healthy = BrainDiagnostics {
            vector: VectorState::Used,
            vector_hits: 3,
            embedding_tier: Some("potion".to_string()),
            ..base
        };
        assert!(healthy.warnings().is_empty());
    }

    /// A search reports its diagnostics whatever state the vector index is in.
    #[test]
    fn a_search_reports_the_signals_that_answered() {
        let (conn, pid) = fixture();
        let report = brain_search_report(&conn, pid, "web_search", 5, QueryKind::Question).unwrap();
        assert!(report.diagnostics.fts_hits >= 1);
        assert_eq!(report.diagnostics.terms[0], "web_search");
    }

    #[test]
    fn vector_only_results_are_warned_about() {
        let diag = BrainDiagnostics {
            terms: vec![],
            fts_hits: 0,
            vector_hits: 4,
            graph_hits: 0,
            text_hits: 0,
            vector: VectorState::Used,
            embedding_tier: Some("potion".to_string()),
        };
        assert!(
            diag.warnings()
                .iter()
                .any(|m| m.contains("every result comes from the vector"))
        );
    }

    /// Without the model there is no vector signal, and the user is told why.
    #[test]
    fn a_missing_model_turns_the_vector_signal_off_with_a_clear_message() {
        let diag = BrainDiagnostics {
            terms: vec![],
            fts_hits: 3,
            vector_hits: 0,
            graph_hits: 0,
            text_hits: 0,
            vector: VectorState::Off,
            embedding_tier: None,
        };
        let w = diag.warnings();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("vector signal is off") && w[0].contains("CORA_EMBED_MODEL_DIR"));
    }
}
