use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use colored::Colorize;
use tracing::debug;

use super::review::incomplete_exit_code;
use crate::config::schema::{Config, MAX_CHUNK_CONCURRENCY, MIN_CHUNK_CONCURRENCY};
use crate::engine::ReviewIssue;
use crate::engine::finalize::{self, HistoryEntry, ShapeOptions};
use crate::engine::judge::{
    DETERMINISTIC_ONLY, HttpScanJudge, JudgeChoice, ScanBatch, ScanJudge, admit,
};
use crate::engine::postprocess::{Source, dropped_warning, postprocess_report};
use crate::engine::scanner::{FileEntry, batch_files, format_batch_for_prompt, walk_project};
use crate::engine::types::TokenUsage;
use crate::formatters::{OutputFormat, formatter_for};

/// Default maximum files per LLM batch when `--batch-files` is not specified.
/// Lower this to work around provider token limits or rate-limit errors.
pub(crate) const DEFAULT_MAX_FILES_PER_BATCH: usize = 20;

/// Character budget per batch (roughly 4 characters per token). Used by the
/// scanner to split large file sets into review-sized chunks that fit within
/// typical model context windows.
pub(crate) const DEFAULT_BATCH_CHAR_BUDGET: usize = 60_000;

/// Scan command options.
pub struct ScanOptions {
    /// Root directory to scan.
    pub path: Option<String>,
    /// Include glob patterns.
    pub include: Vec<String>,
    /// Exclude glob patterns.
    pub exclude: Vec<String>,
    /// Additional file extensions to include.
    pub extensions: Vec<String>,
    /// Only scan files changed since last scan.
    pub incremental: bool,
    /// Focus areas for review (overrides config).
    pub focus: Vec<String>,
    /// Maximum files per LLM batch (0 = use default 20).
    pub batch_files: usize,
    /// Whether to continue scanning when a batch fails to parse.
    /// When true (default), a failed batch is skipped with a warning and the
    /// rest of the scan continues, but the scan does not pass (#916). When false, a failed batch aborts the run.
    pub continue_on_batch_error: bool,
    /// Hide findings below this severity (`info`, `minor`, `major`,
    /// `critical`) in every output format and in the summary count. Blocking
    /// is still decided by `hook.min_severity`.
    pub min_severity: Option<String>,
}

/// ` (1 critical, 2 major, 306 info)`, or an empty string when there are no
/// findings, so a long list of info findings cannot hide a critical one.
fn severity_breakdown(issues: &[crate::engine::ReviewIssue]) -> String {
    use crate::engine::types::Severity;
    let parts: Vec<String> = [
        Severity::Critical,
        Severity::Major,
        Severity::Minor,
        Severity::Info,
    ]
    .into_iter()
    .filter_map(|sev| {
        let n = issues.iter().filter(|i| i.severity == sev).count();
        (n > 0).then(|| format!("{n} {}", sev.label().to_lowercase()))
    })
    .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

/// Execute the scan command.
///
/// Walks the project directory, filters files, batches them, calls the LLM,
/// and formats the output.
#[allow(clippy::too_many_lines)]
pub async fn execute_scan(
    config: &Config,
    judge: &JudgeChoice,
    opts: &ScanOptions,
    format: OutputFormat,
) -> Result<i32> {
    let root = match &opts.path {
        Some(p) => Path::new(p).to_path_buf(),
        None => std::env::current_dir()?,
    };

    if !root.is_dir() {
        anyhow::bail!("scan path '{}' is not a directory", root.display());
    }

    // Scanned paths are relative to `root`, which need not be the working
    // directory (`--path`): rules that look at the project layout use it (#682).
    let mut rooted = config.clone();
    rooted.rules_config.project_root = Some(root.canonicalize().unwrap_or_else(|_| root.clone()));
    let config = &rooted;

    // Merge include/exclude with config ignore patterns
    let include = opts.include.clone();
    let mut exclude = config.ignore.files.clone();
    exclude.extend(opts.exclude.clone());

    // Merge focus areas: CLI --focus overrides config
    let effective_focus = if opts.focus.is_empty() {
        config.focus.clone()
    } else {
        opts.focus.clone()
    };

    debug!(root = %root.display(), "starting scan");

    // 1. Walk and collect files
    let mut files = walk_project(&root, &include, &exclude, &opts.extensions)?;

    // 1b. Incremental: filter out unchanged files
    if opts.incremental {
        let before_count = files.len();
        retain_changed(&root, &mut files, matches!(judge, JudgeChoice::Llm(_)))?;
        let skipped = before_count - files.len();
        if skipped > 0 {
            eprintln!(
                "  {} skipped (unchanged since last scan)",
                skipped.to_string().dimmed()
            );
        }
    }

    if files.is_empty() {
        eprintln!("{}", "No files to scan.".yellow());
        return Ok(0);
    }

    eprintln!("🔍 {} files to review…", files.len().to_string().cyan());

    // 2. Calculate total lines
    let total_lines: usize = files.iter().map(|f| f.lines).sum();

    // 2b. Run index-powered deterministic scans (unused imports, dead code)
    // These work even without LLM and add findings to the final report.
    let root_abs = root.canonicalize().unwrap_or_else(|_| root.clone());
    // With a judge, bring the index up to date first: the judge's context below
    // reads it, and on a fresh checkout it is empty (#765). Without one nothing
    // reads that context, so the index is only read (a `--no-llm` run keeps its
    // speed and its findings).
    let index_bridge = if matches!(judge, JudgeChoice::Llm(_)) {
        crate::engine::index_bridge::IndexBridge::open_refreshed(&root_abs, config, false)
    } else {
        crate::engine::index_bridge::IndexBridge::open(&root_abs)
    };
    let index = index_findings(config, &index_bridge, &files);
    let index_findings = index.findings;
    if !index_findings.is_empty() {
        eprintln!(
            "  {} index-based findings (unused imports, dead code)",
            index_findings.len().to_string().cyan()
        );
    }
    if index.suppressed_generated_dead > 0 {
        eprintln!(
            "  {}",
            crate::engine::index_scanner::suppression_note(index.suppressed_generated_dead)
                .unwrap_or_default()
                .yellow()
        );
    }

    // 3. Batch files
    let max_files_per_batch = if opts.batch_files > 0 {
        opts.batch_files
    } else {
        DEFAULT_MAX_FILES_PER_BATCH
    };
    // Batches and brain context go to the judge only: without one, making them
    // took longer than the checks themselves (#898).
    let has_judge = matches!(judge, JudgeChoice::Llm(_));
    let batches = if has_judge {
        batch_files(&files, DEFAULT_BATCH_CHAR_BUDGET, max_files_per_batch)
    } else {
        Vec::new()
    };
    debug!(
        batches = batches.len(),
        max_files = max_files_per_batch,
        "batched files"
    );

    // 4. Build brain context once for the entire scan (if use_brain enabled).
    //    Extracts defined symbols from the file list and queries the symbol
    //    index for impact analysis, affected tests, and related patterns.
    let brain_ctx = if has_judge && config.context_chain.use_brain {
        crate::engine::review::build_scan_brain_context(
            &files,
            config.context_chain.impact_depth,
            &index_bridge,
        )
    } else {
        None
    };

    // 5. Judge the batches and collect issues (no LLM: deterministic only)
    let BatchRun {
        issues: mut all_issues,
        tokens: total_tokens,
        failed,
    } = match judge {
        JudgeChoice::Llm(llm_config) => {
            judge_batches(
                &HttpScanJudge { llm_config },
                config,
                &batches,
                &effective_focus,
                brain_ctx.as_deref(),
                opts.continue_on_batch_error,
            )
            .await?
        }
        JudgeChoice::Deterministic => BatchRun {
            issues: Vec::new(),
            tokens: None,
            failed: FailedBatches::default(),
        },
    };

    // 5. Merge deterministic + index findings with the LLM findings, then
    //    apply ignore.rules and inline cora-ignore markers. Deterministic
    //    findings survive an LLM failure (#595).
    all_issues.extend(index_findings);
    let (mut all_issues, dropped) = finalize_issues(config, &files, all_issues);
    if let Some(w) = dropped_warning(dropped, config) {
        eprintln!("{}", w.yellow());
    }
    // Scan lists every finding; only `hook.min_severity` decides blocking.
    let shaped = finalize::shape_issues(
        &mut all_issues,
        config,
        &ShapeOptions {
            min_severity: config.hook.min_severity_level(),
            filter: false,
            gate: false,
            ci: false,
        },
    );
    let should_block = shaped.should_block;
    // `--min-severity` only changes what is shown, never the blocking decision.
    if let Some(min) = opts.min_severity.as_deref() {
        let min = crate::engine::types::Severity::from_str_lossy(min);
        all_issues.retain(|i| i.severity <= min);
    }
    let issue_count = all_issues.len();
    let by_severity = severity_breakdown(&all_issues);

    // A clean deterministic result is not an AI scan: say so in the summary.
    let no_judge_note = if matches!(judge, JudgeChoice::Deterministic) {
        format!(" {DETERMINISTIC_ONLY}")
    } else {
        String::new()
    };

    // Nor is one that lost batches (#916).
    let incomplete_note = if failed.count > 0 {
        format!(
            " Incomplete: {} of {} batches failed ({} files not reviewed by the model).",
            failed.count,
            batches.len(),
            failed.files.len()
        )
    } else {
        String::new()
    };

    let response = crate::engine::ScanResponse {
        issues: all_issues,
        files_scanned: files.len(),
        lines_scanned: total_lines,
        summary: format!(
            "Scanned {} files ({} lines), found {} issues{}{}.",
            files.len(),
            total_lines,
            issue_count,
            by_severity,
            if dropped > 0 {
                format!(
                    " ({dropped} more deterministic findings not shown, rules.max_findings cap)"
                )
            } else {
                String::new()
            }
        ) + &no_judge_note
            + &incomplete_note,
        tokens_used: total_tokens,
        should_block,
    };

    let formatter = formatter_for(format);
    let output = formatter.format_scan(&response)?;
    println!("{output}");

    // 6. Save scan cache for incremental mode. The files of a failed batch stay
    //    out, so that the next scan reviews them (#916).
    if opts.incremental {
        files.retain(|f| !failed.files.contains(&f.path));
        record_scanned(&root, &files, has_judge)?;
        debug!(cached = files.len(), "saved scan cache");
    }

    // 7. Save scan findings to cora.db (best-effort)
    finalize::save_history(
        config,
        &HistoryEntry {
            command: "scan",
            summary: &response.summary,
            files_scanned: response.files_scanned,
            lines_scanned: response.lines_scanned,
            tokens: response.tokens_used.as_ref(),
        },
        &response.issues,
        &shaped,
    );

    Ok(incomplete_exit_code(
        shaped.exit_code,
        failed.count > 0,
        config.review.fail_on_incomplete,
    ))
}

/// Index-backed deterministic findings (unused imports, dead code) for `files`.
///
/// Uncapped: the cap is enforced after suppression in `postprocess` (#624).
/// Uses the same merged exclusion set as `cora index` (#521).
pub(crate) fn index_findings(
    config: &Config,
    bridge: &crate::engine::index_bridge::IndexBridge,
    files: &[FileEntry],
) -> crate::engine::index_scanner::ProjectIndexFindings {
    let mut index_skip = config.ignore.files.clone();
    index_skip.extend(config.rules_config.index_skip_files.iter().cloned());
    index_skip.dedup();
    // Dead code in generated files is suppressed unless `scan.keep_generated`
    // is set; the count comes back so the caller can say so (#856).
    crate::engine::index_scanner::scan_project_index(
        bridge,
        files,
        usize::MAX,
        &index_skip,
        config.scan_keep_generated,
        &config.analysis.entry_point_patterns,
    )
}

/// Findings and token usage gathered from all scan batches.
struct BatchRun {
    issues: Vec<ReviewIssue>,
    tokens: Option<TokenUsage>,
    failed: FailedBatches,
}

/// The batches the judge did not answer, and their files.
#[derive(Default)]
struct FailedBatches {
    count: usize,
    files: HashSet<String>,
}

/// How many scan batches may run at the same time (#846): the review
/// concurrency knob, clamped to `MIN_CHUNK_CONCURRENCY`..=`MAX_CHUNK_CONCURRENCY`.
/// Clamped, not validated, because a programmatically-built config never runs
/// `Config::validate`; a `0` would dispatch empty waves and never finish.
fn batch_concurrency(config: &Config) -> usize {
    config
        .review
        .chunk_concurrency
        .clamp(MIN_CHUNK_CONCURRENCY, MAX_CHUNK_CONCURRENCY)
}

/// Ask `judge` about every batch. Up to [`batch_concurrency`] batches (#846)
/// run at the same time. The per-request transport retry (#831) applies
/// inside each batch's own call, and one batch's failure never cancels its
/// in-flight siblings. A batch that fails is skipped with a warning
/// (`continue_on_error`) or aborts the scan. Every batch's answer passes
/// [`admit`] first: it is untrusted (#644).
async fn judge_batches<J: ScanJudge>(
    judge: &J,
    config: &Config,
    batches: &[Vec<FileEntry>],
    focus: &[String],
    brain_context: Option<&str>,
    continue_on_error: bool,
) -> Result<BatchRun> {
    let parallel = batch_concurrency(config);
    let total = batches.len();
    let mut all_issues = Vec::new();
    let mut total_tokens: Option<TokenUsage> = None;
    let mut failed = FailedBatches::default();

    // Bounded waves, like the chunked review path (#811): at most `parallel`
    // LLM calls in flight, while every merge happens here on the main task
    // after a whole wave has completed, in wave (batch) order. A run's output
    // therefore depends only on the per-batch results, never on how their
    // calls interleaved — and with the default `1` each wave is a single
    // batch, which is exactly the sequential loop this replaced, progress
    // lines included.
    let mut wave_start = 0usize;
    while wave_start < total {
        let wave = &batches[wave_start..(wave_start + parallel).min(total)];

        for i in wave_start..wave_start + wave.len() {
            let batch_label = if total > 1 {
                format!(" (batch {}/{})", i + 1, total)
            } else {
                String::new()
            };
            eprintln!("  Reviewing{batch_label}…");
        }

        // The batch reviews of one wave run concurrently; their results are
        // handled below in batch order, not completion order, so the merge
        // stays deterministic. Prompts are formatted here on the main task,
        // before the calls go out.
        let outcomes = futures_util::future::join_all(wave.iter().map(|batch| {
            let files_content = format_batch_for_prompt(batch);
            async move {
                judge
                    .judge_batch(config, &files_content, focus, brain_context)
                    .await
            }
        }))
        .await;

        for (offset, outcome) in outcomes.into_iter().enumerate() {
            let batch = &wave[offset];
            let batch_idx = wave_start + offset;

            match outcome {
                Ok(ScanBatch { issues, tokens }) => {
                    // The `Reviewing` lines already mark where a sequential
                    // run is; the completion line only earns its place when
                    // batches finish out of order.
                    if parallel > 1 {
                        eprintln!(
                            "  {} (batch {}/{})",
                            "Reviewed".green(),
                            batch_idx + 1,
                            total
                        );
                    }
                    // Only files of this batch, bounded text, no deterministic markers.
                    let batch_paths: Vec<String> = batch.iter().map(|f| f.path.clone()).collect();
                    all_issues.extend(admit(issues, &batch_paths, &Source::Files(batch)));
                    total_tokens = match (total_tokens, tokens) {
                        (Some(mut acc), Some(t)) => {
                            acc.input_tokens += t.input_tokens;
                            acc.output_tokens += t.output_tokens;
                            acc.estimated_cost_usd += t.estimated_cost_usd;
                            Some(acc)
                        }
                        (None, Some(t)) => Some(t),
                        (acc, None) => acc,
                    };
                }
                Err(err) => {
                    let file_list: Vec<String> = batch.iter().map(|f| f.path.clone()).collect();
                    let err_string = err.to_string();

                    // Always log the failure at warn level so it shows even without --verbose.
                    tracing::warn!(
                        batch = batch_idx + 1,
                        total_batches = batches.len(),
                        files = ?file_list,
                        error = %err_string,
                        "batch scan failed"
                    );

                    if !continue_on_error {
                        eprintln!(
                            "  {} batch {}/{}: {}",
                            "failed".red().bold(),
                            batch_idx + 1,
                            batches.len(),
                            err_string
                        );
                        // The wave's siblings already ran (join_all waits for
                        // all of them); their findings are discarded with the
                        // aborted scan.
                        return Err(err.into());
                    }

                    eprintln!(
                        "  {} batch {}/{} — skipping ({} files): {}",
                        "warn".yellow().bold(),
                        batch_idx + 1,
                        batches.len(),
                        file_list.len(),
                        err_string
                    );
                    failed.count += 1;
                    failed.files.extend(file_list);
                }
            }
        }

        wave_start += wave.len();
    }

    if failed.count > 0 {
        eprintln!(
            "  {} of {} batches failed and were skipped.",
            failed.count.to_string().yellow(),
            batches.len()
        );
    }

    Ok(BatchRun {
        issues: all_issues,
        tokens: total_tokens,
        failed,
    })
}

/// Run the deterministic scanners (rules, secrets, security) over whole files and
/// merge them with `issues` (LLM + index findings); then drop findings matched
/// by `ignore.rules` and by inline `cora-ignore:` markers. Reuses the review
/// pipeline's scanners, merge, and filters (#595).
pub(crate) fn finalize_issues(
    config: &Config,
    files: &[FileEntry],
    issues: Vec<ReviewIssue>,
) -> (Vec<ReviewIssue>, usize) {
    let report = postprocess_report(issues, &Source::Files(files), config);
    (report.issues, report.dropped)
}

/// Incremental mode: drop files whose content hash matches the scan cache. For a
/// scan `with_judge` only a file that a judge has read counts (#933).
pub(crate) fn retain_changed(
    root: &std::path::Path,
    files: &mut Vec<FileEntry>,
    with_judge: bool,
) -> Result<()> {
    let cache = ScanCache::load();
    let root_abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    files.retain(|f| {
        let Some(hash) = file_content_hash(&root_abs.join(&f.path)) else {
            return true; // can't read file, rescan it
        };
        match cache.get(&root_abs, &f.path, with_judge) {
            Some(cached_hash) if *cached_hash == hash => {
                debug!(file = %f.path, "skipping unchanged file (incremental)");
                false
            }
            _ => true,
        }
    });
    Ok(())
}

/// Incremental mode: remember the hashes of the files just scanned, `with_judge`
/// or by the deterministic checks alone.
pub(crate) fn record_scanned(
    root: &std::path::Path,
    files: &[FileEntry],
    with_judge: bool,
) -> Result<()> {
    let root_abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    ScanCache::update(|cache| {
        for f in files {
            // Of the text that was scanned: the file may have changed since.
            let hash = content_hash(f.content.as_bytes());
            cache.set(&root_abs, &f.path, &hash, with_judge);
        }
    })
}

/// Compute a short SHA256 hash of a file's content for incremental scanning.
/// Returns None if the file cannot be read (caller should rescan it).
fn file_content_hash(path: &std::path::Path) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| content_hash(&bytes))
}

/// The first 8 bytes of the SHA256, as hex.
#[allow(clippy::format_collect)]
fn content_hash(bytes: &[u8]) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(bytes);
    hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Cache of file content hashes for incremental scanning.
/// Stored as JSON in `scan-cache.json` in the data directory.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct ScanCache {
    /// Files that the deterministic checks have covered. Up to 0.24.1 this was the
    /// only list, so an entry does not tell whether a judge has read the file.
    projects: FileHashes,
    /// Files that a judge has read as well (#933).
    #[serde(default)]
    judged: FileHashes,
}

/// Key: canonical root path, Value: { `file_path`: hash }
type FileHashes = std::collections::HashMap<String, std::collections::HashMap<String, String>>;

impl ScanCache {
    fn cache_path() -> std::path::PathBuf {
        crate::data_dir::cora_data_dir().join("scan-cache.json")
    }

    /// The file up to 0.24.1. It is read until the first save in the new place.
    fn legacy_path() -> Option<std::path::PathBuf> {
        if std::env::var_os(crate::data_dir::CODECORA_HOME_ENV).is_some() {
            return None;
        }
        Some(dirs::home_dir()?.join(".cora").join("scan-cache.json"))
    }

    /// The stored records. Without a readable file every file is scanned again,
    /// which is safe.
    fn load() -> Self {
        let mut paths = std::iter::once(Self::cache_path()).chain(Self::legacy_path());
        let Some(path) = paths.find(|p| p.is_file()) else {
            return Self::default();
        };
        std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|text| Ok(serde_json::from_str(&text)?))
            .unwrap_or_else(|e| {
                tracing::warn!(
                    "cannot read the scan cache {}, so every file counts as changed: {e:#}",
                    path.display()
                );
                Self::default()
            })
    }

    /// Change the stored records. The lock keeps the records of a scan that ends
    /// at the same time (#949); readers need none, the file is replaced at once.
    fn update(change: impl FnOnce(&mut Self)) -> Result<()> {
        let path = Self::cache_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        fs2::FileExt::lock_exclusive(&lock).context("lock the scan cache")?;
        let mut cache = Self::load();
        change(&mut cache);
        crate::commands::agents::write_atomic(&path, &serde_json::to_string_pretty(&cache)?)
    }

    fn get(&self, root: &std::path::Path, file: &str, with_judge: bool) -> Option<&String> {
        let hashes = if with_judge {
            &self.judged
        } else {
            &self.projects
        };
        hashes.get(root.to_string_lossy().as_ref())?.get(file)
    }

    fn set(&mut self, root: &std::path::Path, file: &str, hash: &str, with_judge: bool) {
        let insert = |hashes: &mut FileHashes| {
            hashes
                .entry(root.to_string_lossy().to_string())
                .or_default()
                .insert(file.to_string(), hash.to_string());
        };
        // The deterministic checks run in every scan.
        insert(&mut self.projects);
        if with_judge {
            insert(&mut self.judged);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, content: &str) -> FileEntry {
        FileEntry {
            path: path.to_string(),
            content: content.to_string(),
            lines: content.lines().count(),
        }
    }

    fn secret_file(extra: &str) -> FileEntry {
        entry(
            "src/app.py",
            &format!("import os\npassword = \"hunter2hunter2\"{extra}\nprint(1)\n"),
        )
    }

    fn titles(issues: &[ReviewIssue]) -> Vec<&str> {
        issues.iter().map(|i| i.title.as_str()).collect()
    }

    fn secret_title() -> String {
        let out = finalize_issues(&Config::default(), &[secret_file("")], Vec::new()).0;
        out.iter()
            .find(|i| i.line == Some(2))
            .unwrap_or_else(|| panic!("no finding on line 2: {:?}", titles(&out)))
            .title
            .clone()
    }

    #[test]
    fn finds_hardcoded_secret_without_llm() {
        let out = finalize_issues(&Config::default(), &[secret_file("")], Vec::new()).0;
        assert!(
            out.iter()
                .any(|i| i.file == "src/app.py" && i.line == Some(2)),
            "got {:?}",
            titles(&out)
        );
    }

    #[test]
    fn inline_marker_suppresses_secret() {
        let title = secret_title();
        let file = secret_file(&format!("  # cora-ignore: {title}"));
        let out = finalize_issues(&Config::default(), &[file], Vec::new()).0;
        assert!(
            !out.iter().any(|i| i.line == Some(2)),
            "got {:?}",
            titles(&out)
        );
    }

    #[test]
    fn ignore_rules_suppress_secret() {
        let mut config = Config::default();
        config.ignore.rules = vec![secret_title()];
        let out = finalize_issues(&config, &[secret_file("")], Vec::new()).0;
        assert!(
            !out.iter().any(|i| i.line == Some(2)),
            "got {:?}",
            titles(&out)
        );
    }

    #[tokio::test]
    async fn llm_failure_still_reports_deterministic_findings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.py"), "password = \"hunter2hunter2\"\n").unwrap();
        // Nothing listens on port 1: the LLM call fails fast, no real network.
        let llm = crate::engine::LLMConfig {
            base_url: "http://127.0.0.1:1".to_string(),
            api_key: "test".to_string(),
            timeout: 2,
            ..Default::default()
        };
        let mut config = Config::default();
        config.hook.mode = "block".to_string();
        let opts = ScanOptions {
            path: Some(dir.path().to_string_lossy().to_string()),
            include: vec![],
            exclude: vec![],
            extensions: vec![],
            incremental: false,
            focus: vec![],
            batch_files: 0,
            continue_on_batch_error: true,
            min_severity: None,
        };
        let code = execute_scan(&config, &JudgeChoice::Llm(llm), &opts, OutputFormat::Json)
            .await
            .unwrap();
        assert_eq!(code, 2, "deterministic finding must survive LLM failure");
    }

    // ─── #645: scan runs the rules engine, and has a judge seam ───

    #[test]
    fn builtin_rules_fire_in_scan() {
        let file = entry("src/lib.rs", "fn main() {\n    // TODO: handle this\n}\n");
        let out = finalize_issues(&Config::default(), &[file], Vec::new()).0;
        assert!(
            out.iter().any(|i| i.rule_id.as_deref() == Some("bug-todo")),
            "rules engine must run in scan, got {:?}",
            titles(&out)
        );
    }

    #[test]
    fn disabled_rules_engine_stays_off_in_scan() {
        let mut config = Config::default();
        config.rules_config.enabled = false;
        let file = entry("src/lib.rs", "// TODO: later\n");
        let out = finalize_issues(&config, &[file], Vec::new()).0;
        assert!(!out.iter().any(|i| i.rule_id.as_deref() == Some("bug-todo")));
    }

    struct FakeScanJudge(Result<Vec<ReviewIssue>, String>);

    impl ScanJudge for FakeScanJudge {
        async fn judge_batch(
            &self,
            _config: &Config,
            _files_content: &str,
            _focus: &[String],
            _brain_context: Option<&str>,
        ) -> std::result::Result<ScanBatch, crate::error::CoraError> {
            match &self.0 {
                Ok(issues) => Ok(ScanBatch {
                    issues: issues.clone(),
                    tokens: None,
                }),
                Err(msg) => Err(crate::error::CoraError::LlmParse(msg.clone())),
            }
        }
    }

    fn judged(file: &str, line: u32) -> ReviewIssue {
        ReviewIssue::new(
            file,
            Some(line),
            crate::engine::Severity::Major,
            "judge finding",
        )
        .with_type("bug")
        .with_body("body")
    }

    fn one_batch() -> Vec<Vec<FileEntry>> {
        vec![vec![entry("a.rs", "fn a() {}\nfn b() {}\n")]]
    }

    #[tokio::test]
    async fn judge_findings_for_the_batch_are_admitted() {
        let judge = FakeScanJudge(Ok(vec![judged("a.rs", 1), judged("elsewhere.rs", 1)]));
        let run = judge_batches(&judge, &Config::default(), &one_batch(), &[], None, true)
            .await
            .unwrap();
        assert_eq!(run.issues.len(), 1, "foreign file must be dropped");
        assert_eq!(run.issues[0].file, "a.rs");
    }

    #[tokio::test]
    async fn failed_batch_is_skipped_when_continuing() {
        let judge = FakeScanJudge(Err("bad json".to_string()));
        let run = judge_batches(&judge, &Config::default(), &one_batch(), &[], None, true)
            .await
            .unwrap();
        assert!(run.issues.is_empty());
    }

    #[tokio::test]
    async fn failed_batch_aborts_without_continue() {
        let judge = FakeScanJudge(Err("bad json".to_string()));
        let err = judge_batches(&judge, &Config::default(), &one_batch(), &[], None, false).await;
        assert!(err.is_err());
    }

    #[tokio::test]
    async fn no_judge_scans_deterministically_only() {
        let run = judge_batches(
            &crate::engine::judge::NoJudge,
            &Config::default(),
            &one_batch(),
            &[],
            None,
            true,
        )
        .await
        .unwrap();
        assert!(run.issues.is_empty());
    }

    #[tokio::test]
    async fn deterministic_scan_needs_no_llm_and_still_blocks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.py"), "password = \"hunter2hunter2\"\n").unwrap();
        let mut config = Config::default();
        config.hook.mode = "block".to_string();
        let opts = ScanOptions {
            path: Some(dir.path().to_string_lossy().to_string()),
            include: vec![],
            exclude: vec![],
            extensions: vec![],
            incremental: false,
            focus: vec![],
            batch_files: 0,
            continue_on_batch_error: true,
            min_severity: None,
        };
        let code = execute_scan(
            &config,
            &JudgeChoice::Deterministic,
            &opts,
            OutputFormat::Json,
        )
        .await
        .unwrap();
        assert_eq!(code, 2);
    }

    // ─── #846: scan batches run up to `review.chunk_concurrency` at a time ───

    /// The path of a batch's first file, as `format_batch_for_prompt` writes
    /// it (`=== path ===`). The mocks key their findings and sleeps on it.
    fn first_file(files_content: &str) -> String {
        files_content
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("=== "))
            .and_then(|line| line.strip_suffix(" ==="))
            .unwrap_or_default()
            .to_string()
    }

    fn files_of(issues: &[ReviewIssue]) -> Vec<&str> {
        issues.iter().map(|i| i.file.as_str()).collect()
    }

    /// Like [`judged`], but attached to `file` so `admit` keeps the finding.
    fn judged_in(file: &str) -> ReviewIssue {
        ReviewIssue::new(
            file,
            Some(1),
            crate::engine::Severity::Major,
            "judge finding",
        )
        .with_type("bug")
        .with_body("body")
    }

    fn three_batches() -> Vec<Vec<FileEntry>> {
        vec![
            vec![entry("a.rs", "fn a() {}\n"), entry("b.rs", "fn b() {}\n")],
            vec![entry("c.rs", "fn c() {}\n")],
            vec![entry("e.rs", "fn e() {}\n")],
        ]
    }

    /// Mock judge returning one finding per batch — the batch's first file,
    /// so `admit` keeps it — after a per-file sleep (a: 150ms, c: 20ms,
    /// e: 60ms, else 10ms). The sleeps make a concurrent wave complete out of
    /// batch order. Records call order, completion order and peak in-flight.
    struct MockScanJudge {
        started: std::sync::Mutex<Vec<String>>,
        completed: std::sync::Mutex<Vec<String>>,
        in_flight: std::sync::atomic::AtomicUsize,
        max_in_flight: std::sync::atomic::AtomicUsize,
    }

    impl MockScanJudge {
        fn new() -> Self {
            Self {
                started: std::sync::Mutex::new(Vec::new()),
                completed: std::sync::Mutex::new(Vec::new()),
                in_flight: std::sync::atomic::AtomicUsize::new(0),
                max_in_flight: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        /// Gaps wide enough that timer jitter cannot invert the order.
        fn delay_for(file: &str) -> std::time::Duration {
            match file {
                "a.rs" => std::time::Duration::from_millis(150),
                "c.rs" => std::time::Duration::from_millis(20),
                "e.rs" => std::time::Duration::from_millis(60),
                _ => std::time::Duration::from_millis(10),
            }
        }

        fn peak(&self) -> usize {
            self.max_in_flight.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn started_files(&self) -> Vec<String> {
            self.started.lock().unwrap().clone()
        }

        fn completed_files(&self) -> Vec<String> {
            self.completed.lock().unwrap().clone()
        }
    }

    impl ScanJudge for MockScanJudge {
        async fn judge_batch(
            &self,
            _config: &Config,
            files_content: &str,
            _focus: &[String],
            _brain_context: Option<&str>,
        ) -> std::result::Result<ScanBatch, crate::error::CoraError> {
            let file = first_file(files_content);
            self.started.lock().unwrap().push(file.clone());
            let now = self
                .in_flight
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            self.max_in_flight
                .fetch_max(now, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(Self::delay_for(&file)).await;
            self.in_flight
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            self.completed.lock().unwrap().push(file.clone());
            Ok(ScanBatch {
                issues: vec![judged_in(&file)],
                tokens: None,
            })
        }
    }

    /// Mock judge that fails one batch — the one containing `fail_on` —
    /// immediately, while every other batch sleeps first: a cancelled sibling
    /// would produce no finding.
    struct FailingScanJudge {
        fail_on: &'static str,
    }

    impl ScanJudge for FailingScanJudge {
        async fn judge_batch(
            &self,
            _config: &Config,
            files_content: &str,
            _focus: &[String],
            _brain_context: Option<&str>,
        ) -> std::result::Result<ScanBatch, crate::error::CoraError> {
            if files_content.contains(self.fail_on) {
                return Err(crate::error::CoraError::LlmParse("bad json".to_string()));
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let file = first_file(files_content);
            Ok(ScanBatch {
                issues: vec![judged_in(&file)],
                tokens: None,
            })
        }
    }

    #[test]
    fn batch_concurrency_clamps_to_1_to_4() {
        assert_eq!(batch_concurrency(&Config::default()), 1);
        for (raw, want) in [(0, 1), (1, 1), (3, 3), (4, 4), (9, 4), (100, 4)] {
            let mut config = Config::default();
            config.review.chunk_concurrency = raw;
            assert_eq!(batch_concurrency(&config), want, "raw {raw}");
        }
    }

    #[tokio::test]
    async fn concurrency_one_is_the_sequential_loop() {
        let judge = MockScanJudge::new();
        let mut config = Config::default();
        config.review.chunk_concurrency = 1;
        let run = judge_batches(&judge, &config, &three_batches(), &[], None, true)
            .await
            .unwrap();
        // Findings and per-batch calls appear in batch order, one batch at a
        // time — exactly today's sequential behaviour.
        assert_eq!(files_of(&run.issues), vec!["a.rs", "c.rs", "e.rs"]);
        assert_eq!(judge.started_files(), vec!["a.rs", "c.rs", "e.rs"]);
        assert_eq!(judge.completed_files(), vec!["a.rs", "c.rs", "e.rs"]);
        assert_eq!(judge.peak(), 1);
    }

    #[tokio::test]
    async fn concurrency_two_runs_two_waves() {
        let judge = MockScanJudge::new();
        let mut config = Config::default();
        config.review.chunk_concurrency = 2;
        let run = judge_batches(&judge, &config, &three_batches(), &[], None, true)
            .await
            .unwrap();
        assert_eq!(files_of(&run.issues), vec!["a.rs", "c.rs", "e.rs"]);
        // Wave 1 starts a and c together, wave 2 starts e alone.
        assert_eq!(judge.started_files(), vec!["a.rs", "c.rs", "e.rs"]);
        assert_eq!(judge.peak(), 2);
    }

    #[tokio::test]
    async fn concurrency_four_merges_in_batch_order() {
        let judge = MockScanJudge::new();
        let mut config = Config::default();
        config.review.chunk_concurrency = 4;
        let run = judge_batches(&judge, &config, &three_batches(), &[], None, true)
            .await
            .unwrap();
        // One wave: all three batches run at once and complete c, e, a —
        // yet the findings merge in batch order.
        assert_eq!(judge.peak(), 3);
        assert_eq!(judge.completed_files(), vec!["c.rs", "e.rs", "a.rs"]);
        assert_eq!(files_of(&run.issues), vec!["a.rs", "c.rs", "e.rs"]);
    }

    #[tokio::test]
    async fn failed_batch_does_not_cancel_concurrent_siblings() {
        let judge = FailingScanJudge { fail_on: "c.rs" };
        let mut config = Config::default();
        config.review.chunk_concurrency = 4;
        // All four batches are one wave; the second fails instantly while the
        // others are still sleeping.
        let batches = vec![
            vec![entry("a.rs", "fn a() {}\n")],
            vec![entry("c.rs", "fn c() {}\n")],
            vec![entry("e.rs", "fn e() {}\n")],
            vec![entry("g.rs", "fn g() {}\n")],
        ];
        let run = judge_batches(&judge, &config, &batches, &[], None, true)
            .await
            .unwrap();
        // The failing batch is skipped; the siblings of its wave are not
        // cancelled and their findings survive, in batch order.
        assert_eq!(files_of(&run.issues), vec!["a.rs", "e.rs", "g.rs"]);
        assert_eq!(run.failed.count, 1);
        assert_eq!(run.failed.files, HashSet::from(["c.rs".to_string()]));
    }

    #[tokio::test]
    async fn failed_batch_aborts_a_concurrent_run() {
        let judge = FailingScanJudge { fail_on: "c.rs" };
        let mut config = Config::default();
        config.review.chunk_concurrency = 4;
        let batches = vec![
            vec![entry("a.rs", "fn a() {}\n")],
            vec![entry("c.rs", "fn c() {}\n")],
            vec![entry("e.rs", "fn e() {}\n")],
        ];
        let err = judge_batches(&judge, &config, &batches, &[], None, false).await;
        assert!(err.is_err());
    }

    /// #893: `cora scan` reported every inline test as dead, because only
    /// `cora dead-code` told the query where the sources are. All three surfaces
    /// must give the same answer.
    #[cfg(feature = "tree-sitter")]
    #[test]
    fn scan_and_review_agree_with_the_dead_code_command() {
        let src = "\
fn orphan() {}

fn plugin_start_up() {}

fn kept() {} // cora: keep

trait Shape {
    fn area(&self) -> u8 {
        0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn adds_up() {}
}
";
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), src).unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::index::schema::run_migrations(&conn).unwrap();
        let pid = crate::index::ensure_project(&conn, dir.path()).unwrap();
        crate::index::index_file(&conn, pid, "src/main.rs", src, "rs").unwrap();

        let mut config = crate::config::schema::Config::default();
        config.analysis.entry_point_patterns = vec!["plugin_*".to_string()];
        let command = crate::index::queries::find_dead_code(
            &conn,
            pid,
            &config,
            crate::index::queries::DeadCodeFlags::default(),
        )
        .unwrap();
        let command: Vec<_> = command.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(command, ["orphan"]);

        let bridge = crate::engine::index_bridge::IndexBridge::from_connection(conn, dir.path())
            .expect("bridge");
        let title = "[index-dead-code] Potentially dead code: orphan";
        let entry = crate::engine::scanner::FileEntry {
            path: "src/main.rs".to_string(),
            content: src.to_string(),
            lines: src.lines().count(),
        };
        let scan = index_findings(&config, &bridge, &[entry]).findings;
        let scan: Vec<_> = scan.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(scan, [title]);

        let diff = "\
diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -0,0 +1,1 @@
+fn orphan() {}
";
        let chunks = crate::engine::diff_parser::parse_diff(diff);
        let review = crate::engine::deterministic::run(&chunks, &config, &bridge, None).index_dead;
        let review: Vec<_> = review.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(review, [title]);
    }
}
