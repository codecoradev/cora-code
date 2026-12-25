use crate::error::CoraError;
use tracing::{debug, instrument};

use crate::config::schema::Config;
use crate::engine::index_bridge::IndexBridge;
use crate::engine::index_scanner;
use crate::engine::judge::{HttpJudge, Judge, JudgeChoice, NoJudge, Packet, admit};
use crate::engine::llm;
use crate::engine::postprocess::{Source, postprocess_report};
use crate::engine::types::{LLMConfig, ReviewResponse};

/// Load a custom system prompt from a file path.
/// Returns the file content, or None if the file doesn't exist, can't be read,
/// or is outside the project root (path traversal guard).
fn load_system_prompt_file(path: &str) -> Option<String> {
    let Ok(canonical) = std::fs::canonicalize(path) else {
        tracing::debug!(path = path, "system_prompt_file does not exist");
        return None;
    };
    let project_root = std::env::current_dir().ok()?;
    let project_root = std::fs::canonicalize(&project_root).ok()?;

    if !canonical.starts_with(&project_root) {
        tracing::warn!(
            path = path,
            "system_prompt_file is outside project root, ignoring (potential path traversal)"
        );
        return None;
    }

    match std::fs::read_to_string(&canonical) {
        Ok(content) => Some(content),
        Err(e) => {
            tracing::warn!(
                path = path,
                error = %e,
                "failed to read system_prompt_file, using default prompt"
            );
            None
        }
    }
}

/// Resolve the effective system prompt: inline override > file override > None (use default).
pub fn resolve_system_prompt(inline: Option<&str>, file_path: Option<&str>) -> Option<String> {
    if let Some(prompt) = inline {
        Some(prompt.to_string())
    } else if let Some(path) = file_path {
        load_system_prompt_file(path)
    } else {
        None
    }
}

/// Run a code review on the given diff string with optional streaming and cache control.
///
/// When `stream` is true, LLM tokens are printed to stdout in real-time.
/// When `use_cache` is false, the cache is bypassed.
#[instrument(skip_all)]
pub async fn review_diff_with_cache(
    config: &Config,
    llm_config: &LLMConfig,
    diff: &str,
    stream: bool,
    use_cache: bool,
    quiet: bool,
    memory_context: Option<&str>,
) -> std::result::Result<ReviewResponse, CoraError> {
    review_diff_inner(
        config,
        llm_config,
        diff,
        None,
        stream,
        use_cache,
        quiet,
        memory_context,
    )
    .await
}

/// [`review_diff_with_cache`] for whichever judge the run chose: the LLM (with
/// cache and streaming), or no judge at all, which returns the deterministic
/// findings only.
#[instrument(skip_all)]
#[allow(clippy::too_many_arguments)]
pub async fn review_diff_with_judge(
    config: &Config,
    judge: &JudgeChoice,
    diff: &str,
    full: Option<&index_scanner::FullDiffScanContext>,
    stream: bool,
    use_cache: bool,
    quiet: bool,
    memory_context: Option<&str>,
) -> std::result::Result<ReviewResponse, CoraError> {
    match judge {
        JudgeChoice::Llm(llm_config) => {
            review_diff_inner(
                config,
                llm_config,
                diff,
                full,
                stream,
                use_cache,
                quiet,
                memory_context,
            )
            .await
        }
        JudgeChoice::Deterministic => {
            if diff.trim().is_empty() {
                return Ok(empty_response());
            }
            // No judge: nothing reads the context, so the index is only read, not
            // refreshed (a `--no-llm` run keeps its speed and its findings).
            let index_bridge = crate::engine::index_bridge::IndexBridge::open_cwd();
            let packet = prepare_deterministic(config, diff, &index_bridge, full);
            review_with(&NoJudge, config, packet).await
        }
    }
}

fn empty_response() -> ReviewResponse {
    ReviewResponse {
        issues: vec![],
        summary: "No changes to review.".to_string(),
        tokens_used: None,
        should_block: false,
        dropped_findings: 0,
        judge_failure: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn review_diff_inner(
    config: &Config,
    llm_config: &LLMConfig,
    diff: &str,
    full: Option<&index_scanner::FullDiffScanContext>,
    stream: bool,
    use_cache: bool,
    quiet: bool,
    memory_context: Option<&str>,
) -> std::result::Result<ReviewResponse, CoraError> {
    debug!(
        diff_len = diff.len(),
        stream = stream,
        "starting diff review"
    );

    if diff.trim().is_empty() {
        return Ok(empty_response());
    }

    // Index bridge: one project handle, rooted via resolve_project_root, shared
    // by every index-backed step so a run from a subdirectory agrees with
    // `cora index` (#566).
    // The index is brought up to date first (`context_chain.auto_index`), so a
    // fresh CI checkout gets code intelligence and the code model is used (#765).
    let index_bridge = crate::engine::index_bridge::IndexBridge::open_cwd_refreshed(config, quiet);

    let packet = prepare(config, diff, memory_context, &index_bridge, full);
    let judge = HttpJudge {
        llm_config,
        stream,
        quiet,
        cache_ttl: use_cache.then_some(config.cache_ttl),
    };
    review_with(&judge, config, packet).await
}

/// What every judge needs regardless of prompts: the files in the diff, the
/// parsed diff, and the deterministic findings. No prompt text is built and no
/// external tool (clippy) is run.
struct Analysis {
    valid_files: Vec<String>,
    chunks: Vec<crate::engine::diff_parser::FileChunk>,
    project_root: std::path::PathBuf,
    deterministic: crate::engine::deterministic::DeterministicReport,
}

/// The diff without the files the built-in ignores cover (dependencies, build
/// output, minified files, lockfiles; `ignore.defaults`), and the paths removed.
/// Nothing about them reaches the scanners or the judge. Applying it twice is
/// harmless.
pub fn drop_builtin_ignored(config: &Config, diff: &str) -> (String, Vec<String>) {
    if !config.ignore.defaults {
        return (diff.to_string(), Vec::new());
    }
    // The built-ins still in force: `ignore.keep` removed some from the list.
    let patterns: Vec<String> = config
        .ignore
        .files
        .iter()
        .filter(|f| crate::config::schema::BUILTIN_IGNORE.contains(&f.as_str()))
        .cloned()
        .collect();
    let out = crate::engine::chunker::exclude_paths(
        diff,
        &crate::engine::path_match::PathMatcher::new(&patterns),
    );
    (out.diff, out.excluded)
}

fn analyze(
    config: &Config,
    diff: &str,
    index_bridge: &IndexBridge,
    full: Option<&index_scanner::FullDiffScanContext>,
) -> Analysis {
    let (filtered, _) = drop_builtin_ignored(config, diff);
    let diff = filtered.as_str();
    let valid_files = llm::extract_file_paths_from_diff(diff);
    let chunks = crate::engine::diff_parser::parse_diff(diff);

    let project_root = if index_bridge.root().as_os_str().is_empty() {
        std::env::current_dir().unwrap_or_default()
    } else {
        index_bridge.root().to_path_buf()
    };

    // All deterministic checks (rules, secrets, security, index scans) on the
    // ORIGINAL diff — no LLM involved.
    let deterministic = crate::engine::deterministic::run(&chunks, config, index_bridge, full);
    if !deterministic.claims.suspicious_claims.is_empty() && !config.sanitize_comments {
        debug!(
            claims = deterministic.claims.suspicious_claims.len(),
            "Untrusted verification claims flagged in added comments"
        );
    }
    Analysis {
        valid_files,
        chunks,
        project_root,
        deterministic,
    }
}

/// [`prepare`] without the prompts, for a judge that never reads them
/// ([`NoJudge`], and `cora.review_finalize`, which only needs the
/// deterministic half). Skips static analysis (it can spawn `cargo clippy`),
/// the context chain and the brain queries.
pub fn prepare_deterministic(
    config: &Config,
    diff: &str,
    index_bridge: &IndexBridge,
    full: Option<&index_scanner::FullDiffScanContext>,
) -> Packet {
    let a = analyze(config, diff, index_bridge, full);
    Packet {
        prompts: llm::ReviewPrompts::default(),
        valid_files: a.valid_files,
        chunks: a.chunks,
        deterministic: a.deterministic,
    }
}

/// Step 1 of a review: turn `diff` into a [`Packet`].
///
/// Runs every deterministic check, assembles the prompt context, and records
/// what the finishing step needs. Deterministic scanners always operate on the
/// ORIGINAL unsanitized diff; only the text a judge sees is sanitized (ALIBI
/// defense, arXiv:2607.24964). No judge is involved and nothing touches the
/// network.
pub fn prepare(
    config: &Config,
    diff: &str,
    memory_context: Option<&str>,
    index_bridge: &IndexBridge,
    full: Option<&index_scanner::FullDiffScanContext>,
) -> Packet {
    let (filtered, _) = drop_builtin_ignored(config, diff);
    let diff = filtered.as_str();
    let Analysis {
        valid_files,
        chunks: diff_chunks,
        project_root,
        deterministic,
    } = analyze(config, diff, index_bridge, full);

    // Resolve custom system prompt for review
    let system_prompt = resolve_system_prompt(
        config.review_system_prompt_override.as_deref(),
        config.review_system_prompt_file.as_deref(),
    );

    // Collect static analysis context (clippy output, etc.)
    let static_context =
        crate::engine::static_analysis::collect_static_context(diff, &config.static_analysis);

    let diff_text = if config.sanitize_comments {
        let mut sanitized_chunks = crate::engine::diff_parser::parse_diff(diff);
        let full_report = crate::engine::comment_sanitizer::sanitize_chunks(&mut sanitized_chunks);
        let rendered = crate::engine::comment_sanitizer::render_sanitized_diff(&sanitized_chunks);
        debug!(
            sanitized = full_report.lines_sanitized,
            claims = full_report.suspicious_claims.len(),
            "ALIBI comment defense applied"
        );
        if rendered.is_empty() {
            diff.to_string()
        } else {
            rendered
        }
    } else {
        diff.to_string()
    };

    // Context = static analysis + claim warning + one block per scanner family.
    let combined_context = deterministic.context(static_context.as_deref());

    // Build context chain (cross-file dependency extraction)
    // NOTE: pass ignore.files (e.g. target/**, node_modules/**) so the resolver
    // never injects build-artifact code — not ignore.rules (finding-type strings).
    let context_chain = crate::engine::context::build_context_chain(
        &diff_chunks,
        &config.context_chain,
        &project_root,
        &config.ignore.files,
    );

    let final_context = if !context_chain.text.is_empty() {
        match combined_context {
            Some(ctx) => Some(format!(
                "{ctx}\n\n## Cross-file Context\n{context_chain_text}",
                context_chain_text = context_chain.text
            )),
            None => Some(format!("## Cross-file Context\n{}", context_chain.text)),
        }
    } else {
        combined_context
    };

    // Inject language-specific context (reuses parsed diff_chunks)
    let lang_context =
        crate::engine::language_analyzer::build_language_context_from_chunks(&diff_chunks);
    let final_context = if !lang_context.is_empty() {
        match final_context {
            Some(ctx) => Some(format!("{lang_context}\n\n{ctx}")),
            None => Some(lang_context),
        }
    } else {
        final_context
    };

    // Inject profile instructions into the context
    let final_context = match (&config.profile, final_context) {
        (Some(profile), Some(ctx)) => {
            let profile_prompt = crate::engine::profiles::build_profile_prompt(profile);
            Some(format!("## Quality Profile\n{profile_prompt}\n\n{ctx}"))
        }
        (Some(profile), None) => {
            let profile_prompt = crate::engine::profiles::build_profile_prompt(profile);
            Some(format!("## Quality Profile\n{profile_prompt}"))
        }
        (None, ctx) => ctx,
    };

    // Inject memory context from Uteke (if --memory flag was used)
    let final_context = match (memory_context, final_context) {
        (Some(mem), Some(ctx)) => Some(format!("{mem}\n\n{ctx}")),
        (Some(mem), None) => Some(mem.to_string()),
        (None, ctx) => ctx,
    };

    // ── Brain enrichment phase (Tier 1) ──────────────────────────────────
    // When use_brain is enabled and an index exists, enrich the review prompt
    // with impact analysis, affected tests, and semantic pattern search.
    let context = if config.context_chain.use_brain {
        match build_brain_context(
            &diff_chunks,
            config.context_chain.impact_depth,
            index_bridge,
        ) {
            Some(brain_ctx) if !brain_ctx.is_empty() => {
                // The brain context shares `max_context_tokens` with the
                // cross-file context, and keeps a quarter when that used it all.
                let budget = config.context_chain.max_context_tokens.saturating_mul(4);
                let left = budget.saturating_sub(context_chain.text.len());
                let brain_ctx =
                    crate::engine::enclosing::cut_at_line(brain_ctx, left.max(budget / 4));
                debug!(
                    brain_context_len = brain_ctx.len(),
                    "brain enrichment applied"
                );
                match final_context {
                    Some(ctx) => Some(format!(
                        "{ctx}\n\n## Code Intelligence (Brain)\n{brain_ctx}"
                    )),
                    None => Some(format!("## Code Intelligence (Brain)\n{brain_ctx}")),
                }
            }
            _ => final_context,
        }
    } else {
        final_context
    };

    let prompts = llm::review_prompts(
        &diff_text,
        &config.focus,
        &config.rules,
        system_prompt.as_deref(),
        context.as_deref(),
    );

    Packet {
        prompts,
        valid_files,
        chunks: diff_chunks,
        deterministic,
    }
}

/// Steps 2 and 3 of a review: ask `judge` for findings, then merge the
/// deterministic findings, guard file paths, post-process, and decide
/// `should_block`.
///
/// If the judge fails but the deterministic scanners found something, that is
/// returned instead of an error (it must not be silently swallowed).
pub async fn review_with<J: Judge>(
    judge: &J,
    config: &Config,
    packet: Packet,
) -> std::result::Result<ReviewResponse, CoraError> {
    let judged = judge.judge(config, &packet).await;
    let Packet {
        valid_files,
        chunks,
        deterministic,
        ..
    } = packet;

    let mut response = match judged {
        Ok(mut resp) => {
            // The judge's answer is untrusted: bound it before it meets the
            // deterministic findings (#644).
            resp.issues = admit(resp.issues, &valid_files, &Source::Diff(&chunks));
            resp
        }
        Err(e) => {
            // Judge failed — return deterministic findings only
            if !deterministic.is_empty() {
                let n_rules = deterministic.rules.len();
                let n_secrets = deterministic.secrets.len();
                let n_security = deterministic.security.len();
                let n_index_unused = deterministic.index_unused.len();
                let n_index_dead = deterministic.index_dead.len();
                let n_index_breaking = deterministic.index_breaking.len();
                debug!(
                    error = %e,
                    rule_findings = n_rules,
                    secrets_findings = n_secrets,
                    security_findings = n_security,
                    index_unused = n_index_unused,
                    index_dead = n_index_dead,
                    index_breaking = n_index_breaking,
                    "LLM call failed, returning deterministic findings only"
                );
                let all_deterministic = deterministic.merge_into(vec![]);
                let mut fallback = ReviewResponse {
                    issues: all_deterministic,
                    summary: format!(
                        "LLM review failed: {e}. Showing {n_rules} rule + {n_secrets} secrets + {n_security} security + {n_index_unused} unused imports + {n_index_dead} dead code + {n_index_breaking} breaking changes. {}",
                        crate::engine::judge::DETERMINISTIC_ONLY
                    ),
                    tokens_used: None,
                    should_block: false,
                    dropped_findings: 0,
                    judge_failure: Some(e.to_string()),
                };
                let pp = postprocess_report(fallback.issues, &Source::Diff(&chunks), config);
                fallback.issues = pp.issues;
                fallback.dropped_findings = pp.dropped;
                fallback.should_block = crate::engine::finalize::blocks(
                    &fallback.issues,
                    config.hook.min_severity_level(),
                );
                return Ok(fallback);
            }
            return Err(e);
        }
    };

    // Merge deterministic findings (rules, secrets, security, index) with the judge's issues
    response.issues = deterministic.merge_into(response.issues);

    // Filter out issues with invalid file paths (hallucination guard)
    if !valid_files.is_empty() {
        let before = response.issues.len();
        response
            .issues
            .retain(|issue| is_valid_file_path(&issue.file, &valid_files));
        let filtered = before - response.issues.len();
        if filtered > 0 {
            debug!(
                filtered,
                remaining = response.issues.len(),
                "filtered issues with invalid file paths"
            );
        }
    }

    // Shared post-processing (LLM secret FP cross-check, Markdown code blocks,
    // ignore.rules, inline `cora-ignore:`, context-line filter), see
    // `engine::postprocess`.
    let pp = postprocess_report(response.issues, &Source::Diff(&chunks), config);
    response.issues = pp.issues;
    response.dropped_findings = pp.dropped;

    response.should_block =
        crate::engine::finalize::blocks(&response.issues, config.hook.min_severity_level());

    debug!(
        issues = response.issues.len(),
        should_block = response.should_block,
        "review complete"
    );

    Ok(response)
}

/// Check if a file path from an LLM issue matches any of the valid diff file paths.
/// Uses exact match only — the LLM should report paths exactly as they appear in the diff.
fn is_valid_file_path(issue_file: &str, valid_files: &[String]) -> bool {
    valid_files.iter().any(|f| f == issue_file)
}

/// Build brain-enriched context from the symbol index.
///
/// Queries the index for:
/// 1. **Impact analysis** — blast radius of changed symbols (who depends on them)
/// 2. **Affected tests** — test files that exercise the changed code
/// 3. **Brain search** — semantically related patterns across the codebase
///
/// Returns `None` if no index is available or no results found.
pub(crate) fn build_brain_context(
    diff_chunks: &[crate::engine::diff_parser::FileChunk],
    impact_depth: u32,
    bridge: &crate::engine::index_bridge::IndexBridge,
) -> Option<String> {
    let (conn, project_id) = bridge.parts()?;

    // Extract defined symbols from the diff
    let defs = crate::engine::context::extraction::extract_definitions_from_diff(diff_chunks);
    if defs.is_empty() {
        return None;
    }

    let mut sections = Vec::new();

    // ── 1. Impact Analysis ─────────────────────────────────────────────
    let mut impact_lines: Vec<String> = Vec::new();
    for def in &defs {
        if def.name.len() < 2 {
            continue;
        }
        if let Ok(nodes) =
            crate::index::graph::impact_analysis(conn, project_id, &def.name, impact_depth)
        {
            if !nodes.is_empty() {
                impact_lines.push(format!(
                    "- `{}`: {} downstream caller(s)",
                    def.name,
                    nodes.len()
                ));
                // Show top callers (deduplicated by file)
                let mut seen_files = std::collections::HashSet::new();
                for node in nodes.iter().take(5) {
                    if seen_files.insert(node.file.clone()) {
                        impact_lines.push(format!(
                            "  - depth {}: {} ({}:{})",
                            node.depth, node.symbol, node.file, node.line
                        ));
                    }
                }
                if nodes.len() > 5 {
                    impact_lines.push(format!("  - ... and {} more", nodes.len() - 5));
                }
            }
        }
    }
    if !impact_lines.is_empty() {
        sections.push(format!(
            "### Impact Analysis (Blast Radius)\n{}",
            impact_lines.join("\n")
        ));
    }

    // ── 2. Affected Tests ───────────────────────────────────────────────
    let mut test_files: std::collections::HashSet<String> = std::collections::HashSet::new();
    for def in &defs {
        if def.name.len() < 2 {
            continue;
        }
        // Walk impact nodes, collect files containing "test" or "spec"
        if let Ok(nodes) = crate::index::graph::impact_analysis(
            conn, project_id, &def.name, 1, // depth 1 is enough for test detection
        ) {
            for node in &nodes {
                let lower = node.file.to_lowercase();
                if lower.contains("test") || lower.contains("spec") || lower.contains("_test") {
                    test_files.insert(node.file.clone());
                }
            }
        }
        // Also search FTS5 for test symbols matching this function name
        if let Ok(results) =
            crate::index::brain::brain_search(conn, project_id, &format!("test {}", def.name), 3)
        {
            for r in results {
                let lower = r.file.to_lowercase();
                if lower.contains("test") || lower.contains("spec") || lower.contains("_test") {
                    test_files.insert(r.file);
                }
            }
        }
    }
    if !test_files.is_empty() {
        let mut test_list: Vec<_> = test_files.into_iter().collect();
        test_list.sort();
        sections.push(format!(
            "### Potentially Affected Tests\n{}",
            test_list
                .iter()
                .map(|f| format!("- `{f}`"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }

    // ── 3. Related code by meaning ───────────────────────────────────────
    // Search by what each changed definition *is* (its indexed name and
    // signature, the text the code model embedded), so a differently named
    // function that does the same thing, or the convention a sibling follows,
    // is found. Only the changed symbol itself is left out.
    let mut brain_lines: Vec<String> = Vec::new();
    let mut seen_brain: std::collections::HashSet<String> = std::collections::HashSet::new();
    for def in defs.iter().take(5) {
        // limit to 5 symbols to avoid excessive token cost
        if def.name.len() < 2 {
            continue;
        }
        let query = meaning_query(conn, project_id, &def.name, &def.file);
        if let Ok(report) = crate::index::brain::brain_search_report(
            conn,
            project_id,
            &query,
            4,
            crate::index::brain::QueryKind::Signature,
        ) {
            for r in report.results {
                if r.name == def.name && r.file == def.file {
                    continue;
                }
                if seen_brain.insert(format!("{}:{}", r.file, r.line)) {
                    brain_lines.push(format!(
                        "- `{}` in {}:{} (signals: {})",
                        r.name,
                        r.file,
                        r.line,
                        r.signals.join("+")
                    ));
                }
                if brain_lines.len() >= 15 {
                    break;
                }
            }
        }
    }
    if !brain_lines.is_empty() {
        sections.push(format!(
            "### Related Code (by meaning)\n{}",
            brain_lines.join("\n")
        ));
    }

    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

/// Text that stands for a symbol in a meaning search: what the index embeds for
/// it (`name signature`), or just the name when the index has no signature.
fn meaning_query(conn: &rusqlite::Connection, project_id: i64, name: &str, file: &str) -> String {
    let signature: Option<String> = conn
        .query_row(
            "SELECT signature FROM symbols WHERE project_id = ?1 AND name = ?2 AND file = ?3 \
             ORDER BY line LIMIT 1",
            rusqlite::params![project_id, name, file],
            |row| row.get(0),
        )
        .ok();
    match signature {
        Some(sig) if !sig.is_empty() && sig != name => format!("{name} {sig}"),
        _ => name.to_string(),
    }
}

/// A symbol of a scanned file, as the index knows it.
struct FileSymbol {
    name: String,
    file: String,
    line: i64,
}

/// Build brain context for `cora scan` from a list of files: the files' real
/// symbols from the index, the high-impact ones among them, the tests that call
/// them, and related code elsewhere found by meaning (the code model).
///
/// Returns `None` if no index is available or no results found.
pub(crate) fn build_scan_brain_context(
    files: &[crate::engine::scanner::FileEntry],
    impact_depth: u32,
    bridge: &crate::engine::index_bridge::IndexBridge,
) -> Option<String> {
    let (conn, project_id) = bridge.parts()?;
    let mut sections = Vec::new();

    // ── Symbols of the scanned files (capped: first 10 files, 8 each) ───
    let mut unique_symbols: Vec<FileSymbol> = Vec::new();
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for file in files.iter().take(10) {
        let Ok(mut stmt) = conn.prepare(
            "SELECT name, file, line FROM symbols WHERE project_id = ?1 AND file = ?2 \
             ORDER BY line LIMIT 8",
        ) else {
            continue;
        };
        let rows = stmt.query_map(rusqlite::params![project_id, file.path], |row| {
            Ok(FileSymbol {
                name: row.get(0)?,
                file: row.get(1)?,
                line: row.get(2)?,
            })
        });
        if let Ok(rows) = rows {
            for s in rows.flatten() {
                if s.name.len() >= 2 && seen_names.insert(s.name.clone()) {
                    unique_symbols.push(s);
                }
            }
        }
    }

    // ── 1. Impact Analysis ───────────────────────────────────────────
    let mut impact_lines: Vec<String> = Vec::new();
    let mut by_impact: Vec<(usize, &FileSymbol)> = Vec::new();
    for r in &unique_symbols {
        if let Ok(nodes) =
            crate::index::graph::impact_analysis(conn, project_id, &r.name, impact_depth)
        {
            if nodes.len() > 2 {
                impact_lines.push(format!(
                    "- `{}` ({}:{}): {} downstream caller(s)",
                    r.name,
                    r.file,
                    r.line,
                    nodes.len()
                ));
            }
            by_impact.push((nodes.len(), r));
        }
    }
    if !impact_lines.is_empty() {
        sections.push(format!(
            "### High-Impact Symbols\n{}\n  Consider extra scrutiny for these high-call-count symbols.",
            impact_lines.join("\n")
        ));
    }

    // ── 2. Affected Tests ────────────────────────────────────────────
    let mut test_files: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in &unique_symbols {
        if let Ok(nodes) = crate::index::graph::impact_analysis(conn, project_id, &r.name, 1) {
            for node in &nodes {
                let lower = node.file.to_lowercase();
                if lower.contains("test") || lower.contains("spec") || lower.contains("_test") {
                    test_files.insert(node.file.clone());
                }
            }
        }
    }
    if !test_files.is_empty() {
        let mut test_list: Vec<_> = test_files.into_iter().collect();
        test_list.sort();
        sections.push(format!(
            "### Potentially Affected Tests\n{}",
            test_list
                .iter()
                .map(|f| format!("- `{f}`"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }

    // ── 3. Related code by meaning ───────────────────────────────────
    // For the symbols other code depends on most (then the first ones), find
    // code elsewhere that does a similar thing, outside the scanned files.
    by_impact.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    let scanned: std::collections::HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut related: Vec<String> = Vec::new();
    let mut seen_related: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (_, sym) in by_impact.iter().take(6) {
        let query = meaning_query(conn, project_id, &sym.name, &sym.file);
        if let Ok(report) = crate::index::brain::brain_search_report(
            conn,
            project_id,
            &query,
            4,
            crate::index::brain::QueryKind::Signature,
        ) {
            for r in report.results {
                if scanned.contains(r.file.as_str()) {
                    continue;
                }
                if seen_related.insert(format!("{}:{}", r.file, r.line)) {
                    related.push(format!(
                        "- `{}` in {}:{} is similar to `{}` (signals: {})",
                        r.name,
                        r.file,
                        r.line,
                        sym.name,
                        r.signals.join("+")
                    ));
                }
                if related.len() >= 12 {
                    break;
                }
            }
        }
    }
    if !related.is_empty() {
        sections.push(format!(
            "### Related Code (by meaning)\n{}",
            related.join("\n")
        ));
    }

    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prompt_inline_takes_priority() {
        let result = resolve_system_prompt(Some("inline prompt"), Some("file.md"));
        assert_eq!(result.as_deref(), Some("inline prompt"));
    }

    #[test]
    fn resolve_prompt_file_fallback() {
        // Use a file within the project root so the path traversal guard allows it
        let test_file = std::path::PathBuf::from(".cora-test-prompt.tmp");
        std::fs::write(&test_file, "file prompt content").unwrap();
        let result = resolve_system_prompt(None, Some(".cora-test-prompt.tmp"));
        assert_eq!(result.as_deref(), Some("file prompt content"));
        let _ = std::fs::remove_file(&test_file);
    }

    #[test]
    fn resolve_prompt_none_when_both_missing() {
        let result = resolve_system_prompt(None, None);
        assert!(result.is_none());
    }

    #[test]
    fn resolve_prompt_none_when_file_missing() {
        let result = resolve_system_prompt(None, Some("/nonexistent/prompt.md"));
        assert!(result.is_none());
    }

    #[test]
    fn reject_path_traversal_outside_project() {
        // /etc/passwd exists but is outside project root — should be rejected
        let result = resolve_system_prompt(None, Some("/etc/passwd"));
        assert!(
            result.is_none(),
            "system_prompt_file outside project root should be rejected"
        );
    }

    // ─── #649: the judge seam ───

    use crate::engine::judge::NoJudge;
    use crate::engine::types::{ReviewIssue, Severity};

    /// Test judge: returns canned issues or a canned error.
    struct FakeJudge(Result<Vec<ReviewIssue>, String>);

    impl Judge for FakeJudge {
        async fn judge(
            &self,
            _config: &Config,
            _packet: &Packet,
        ) -> std::result::Result<ReviewResponse, CoraError> {
            match &self.0 {
                Ok(issues) => Ok(ReviewResponse {
                    issues: issues.clone(),
                    summary: "fake".to_string(),
                    tokens_used: None,
                    should_block: false,
                    dropped_findings: 0,
                    judge_failure: None,
                }),
                Err(msg) => Err(CoraError::LlmParse(msg.clone())),
            }
        }
    }

    const SECRET_DIFF: &str = "diff --git a/app.py b/app.py\n\
new file mode 100644\n\
--- /dev/null\n\
+++ b/app.py\n\
@@ -0,0 +1,2 @@\n\
+import os\n\
+password = \"hunter2hunter2\"\n";

    const CLEAN_DIFF: &str = "diff --git a/app.py b/app.py\n\
new file mode 100644\n\
--- /dev/null\n\
+++ b/app.py\n\
@@ -0,0 +1,2 @@\n\
+def add(a, b):\n\
+    return a + b\n";

    fn packet(diff: &str, config: &Config) -> Packet {
        prepare(config, diff, None, &IndexBridge::unavailable(), None)
    }

    fn judged(file: &str, line: u32, severity: Severity) -> ReviewIssue {
        ReviewIssue::new(file, Some(line), severity, "judge finding")
            .with_type("bug")
            .with_body("body")
    }

    fn run<J: Judge>(
        judge: &J,
        config: &Config,
        packet: Packet,
    ) -> std::result::Result<ReviewResponse, CoraError> {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(review_with(judge, config, packet))
    }

    #[test]
    fn prepare_records_valid_files_and_deterministic_findings() {
        let config = Config::default();
        let p = packet(SECRET_DIFF, &config);
        assert_eq!(p.valid_files, vec!["app.py".to_string()]);
        assert!(!p.deterministic.is_empty(), "secret should be detected");
        assert!(p.prompts.user.contains("hunter2hunter2"));
        assert!(p.prompts.system.contains("UNTRUSTED DATA"));
    }

    #[test]
    fn judge_findings_are_merged_with_deterministic_ones() {
        let config = Config::default();
        let judge = FakeJudge(Ok(vec![judged("app.py", 1, Severity::Minor)]));
        let resp = run(&judge, &config, packet(SECRET_DIFF, &config)).expect("review");
        assert!(resp.issues.iter().any(|i| i.title == "judge finding"));
        assert!(
            resp.issues.iter().any(|i| i.rule_id.is_some()),
            "deterministic finding must survive the merge"
        );
    }

    #[test]
    fn findings_for_files_outside_the_diff_are_dropped() {
        let config = Config::default();
        let judge = FakeJudge(Ok(vec![judged(
            "src/not_in_diff.rs",
            3,
            Severity::Critical,
        )]));
        let resp = run(&judge, &config, packet(CLEAN_DIFF, &config)).expect("review");
        assert!(resp.issues.is_empty());
        assert!(!resp.should_block);
    }

    #[test]
    fn should_block_follows_hook_min_severity() {
        let mut config = Config::default();
        config.hook.min_severity = "major".to_string();
        let minor = FakeJudge(Ok(vec![judged("app.py", 1, Severity::Minor)]));
        let resp = run(&minor, &config, packet(CLEAN_DIFF, &config)).expect("review");
        assert!(!resp.should_block);

        let major = FakeJudge(Ok(vec![judged("app.py", 1, Severity::Major)]));
        let resp = run(&major, &config, packet(CLEAN_DIFF, &config)).expect("review");
        assert!(resp.should_block);
    }

    #[test]
    fn judge_failure_keeps_deterministic_findings() {
        let config = Config::default();
        let judge = FakeJudge(Err("boom".to_string()));
        let resp = run(&judge, &config, packet(SECRET_DIFF, &config)).expect("fallback");
        assert!(resp.summary.contains("LLM review failed"));
        assert!(
            resp.judge_failure.is_some(),
            "a judge fallback must be marked as incomplete (#720)"
        );
        assert!(resp.issues.iter().any(|i| i.rule_id.is_some()));
    }

    #[test]
    fn judge_failure_without_deterministic_findings_is_an_error() {
        let config = Config::default();
        let judge = FakeJudge(Err("boom".to_string()));
        assert!(run(&judge, &config, packet(CLEAN_DIFF, &config)).is_err());
    }

    #[test]
    fn no_judge_returns_deterministic_findings_only() {
        let config = Config::default();
        let resp = run(&NoJudge, &config, packet(SECRET_DIFF, &config)).expect("review");
        assert!(!resp.issues.is_empty());
        assert!(resp.issues.iter().all(|i| i.rule_id.is_some()));
        assert!(resp.summary.contains("Deterministic"));
        assert!(resp.tokens_used.is_none());
    }

    // ─── #644: the cache key is the exact judge input ───

    fn cache_text(config: &Config, diff: &str) -> String {
        crate::engine::judge::HttpJudge::cache_text(&packet(diff, config).prompts)
    }

    #[test]
    fn cache_text_is_stable_for_identical_input() {
        let config = Config::default();
        assert_eq!(
            cache_text(&config, CLEAN_DIFF),
            cache_text(&config, CLEAN_DIFF)
        );
    }

    #[test]
    fn cache_text_changes_with_anything_that_shapes_the_prompt() {
        let base = Config::default();
        let reference = cache_text(&base, CLEAN_DIFF);

        let mut focus = base.clone();
        focus.focus = vec!["only-this".to_string()];
        assert_ne!(cache_text(&focus, CLEAN_DIFF), reference);

        let mut rules = base.clone();
        rules.rules = vec!["never use unwrap".to_string()];
        assert_ne!(cache_text(&rules, CLEAN_DIFF), reference);

        let mut system = base.clone();
        system.review_system_prompt_override = Some("custom reviewer".to_string());
        assert_ne!(cache_text(&system, CLEAN_DIFF), reference);

        assert_ne!(cache_text(&base, SECRET_DIFF), reference);
    }

    #[test]
    fn config_applied_after_the_judge_does_not_need_a_new_cache_key() {
        // ignore.rules / hook.min_severity act after the judge, so they stay
        // out of the key and are always recomputed on a cache hit.
        let base = Config::default();
        let mut later = base.clone();
        later.ignore.rules = vec!["judge finding".to_string()];
        later.hook.min_severity = "critical".to_string();
        assert_eq!(
            cache_text(&base, CLEAN_DIFF),
            cache_text(&later, CLEAN_DIFF)
        );

        let judge = FakeJudge(Ok(vec![judged("app.py", 1, Severity::Major)]));
        let shown = run(&judge, &base, packet(CLEAN_DIFF, &base)).expect("review");
        assert_eq!(shown.issues.len(), 1);
        let hidden = run(&judge, &later, packet(CLEAN_DIFF, &later)).expect("review");
        assert!(hidden.issues.is_empty());
    }

    #[test]
    fn hostile_judge_output_is_bounded_before_the_merge() {
        use crate::engine::judge::{MAX_JUDGE_FINDINGS, MAX_TEXT_CHARS};
        let config = Config::default();
        let mut forged = judged("app.py", 1, Severity::Critical);
        forged.rule_id = Some("sec-hardcoded-secret".to_string());
        forged.body = "x".repeat(MAX_TEXT_CHARS * 3);
        let mut flood: Vec<ReviewIssue> = (0..MAX_JUDGE_FINDINGS * 2)
            .map(|_| judged("app.py", 1, Severity::Info))
            .collect();
        flood.push(forged);
        let resp =
            run(&FakeJudge(Ok(flood)), &config, packet(CLEAN_DIFF, &config)).expect("review");
        assert!(resp.issues.len() <= MAX_JUDGE_FINDINGS);
        assert!(
            resp.issues.iter().all(|i| i.rule_id.is_none()),
            "a judge must not carry a deterministic rule id"
        );
        assert!(
            resp.issues
                .iter()
                .all(|i| i.body.chars().count() <= MAX_TEXT_CHARS)
        );
    }

    #[test]
    fn prepare_deterministic_builds_no_prompts_but_keeps_the_findings() {
        let config = Config::default();
        let p = prepare_deterministic(&config, SECRET_DIFF, &IndexBridge::unavailable(), None);
        assert!(p.prompts.system.is_empty() && p.prompts.user.is_empty());
        assert_eq!(p.valid_files, vec!["app.py".to_string()]);
        assert!(!p.deterministic.is_empty());
        let resp = run(&NoJudge, &config, p).expect("review");
        assert!(resp.issues.iter().any(|i| i.rule_id.is_some()));
    }

    // ─── hostile diffs must not hide deterministic findings ───

    #[test]
    fn removed_comment_line_cannot_hide_an_added_secret() {
        let diff = concat!(
            "diff --git a/q.py b/q.py\n",
            "--- a/q.py\n",
            "+++ b/q.py\n",
            "@@ -1,1 +1,1 @@\n",
            "--- old note\n",
            "+password = \"hunter2hunter2\"\n",
        );
        let config = Config::default();
        let p = prepare_deterministic(&config, diff, &IndexBridge::unavailable(), None);
        let resp = run(&NoJudge, &config, p).expect("review");
        assert!(
            resp.issues
                .iter()
                .any(|i| i.rule_id.is_some() && i.file == "q.py"),
            "the secret must be reported, got {:?}",
            resp.issues.iter().map(|i| &i.title).collect::<Vec<_>>()
        );
    }

    #[test]
    fn added_fake_header_cannot_move_findings_to_an_excluded_path() {
        let diff = concat!(
            "diff --git a/app.py b/app.py\n",
            "--- a/app.py\n",
            "+++ b/app.py\n",
            "@@ -1,1 +1,3 @@\n",
            " x = 1\n",
            "+++ b/tests/fixture.py\n",
            "+password = \"hunter2hunter2\"\n",
        );
        let config = Config::default();
        let p = prepare_deterministic(&config, diff, &IndexBridge::unavailable(), None);
        let resp = run(&NoJudge, &config, p).expect("review");
        assert!(resp.issues.iter().any(|i| i.file == "app.py"));
        assert!(resp.issues.iter().all(|i| i.file != "tests/fixture.py"));
    }

    #[test]
    fn judge_info_issues_cannot_downgrade_deterministic_findings() {
        let config = Config::default();
        let judge = FakeJudge(Ok(vec![judged("app.py", 2, Severity::Info)]));
        let mut weak = judged("app.py", 2, Severity::Info);
        weak.title = "password naming nit".to_string();
        weak.issue_type = Some("security".to_string());
        let judge2 = FakeJudge(Ok(vec![weak]));
        drop(judge);
        let resp = run(&judge2, &config, packet(SECRET_DIFF, &config)).expect("review");
        let on_line: Vec<_> = resp.issues.iter().filter(|i| i.line == Some(2)).collect();
        assert!(!on_line.is_empty());
        assert!(
            on_line.iter().any(|i| i.severity == Severity::Critical),
            "the CRITICAL secret finding must survive an info-level judge issue"
        );
        assert!(resp.should_block || config.hook.min_severity_level() != Severity::Major);
    }

    #[test]
    fn judge_failure_fallback_is_marked_deterministic_only() {
        // Only deterministic findings remain, so SARIF must say no judge ran.
        let config = Config::default();
        let judge = FakeJudge(Err("boom".to_string()));
        let resp = run(&judge, &config, packet(SECRET_DIFF, &config)).expect("fallback");
        assert!(
            resp.summary
                .contains(crate::engine::judge::DETERMINISTIC_ONLY)
        );
    }
}
