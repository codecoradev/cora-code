//! The deterministic half of a review: every check that needs no LLM.
//!
//! [`run`] takes one input (parsed diff chunks, the config, the index bridge)
//! and returns a [`DeterministicReport`] with the findings of each scanner
//! family plus the helpers the orchestrator needs: the context text for the
//! LLM prompt ([`DeterministicReport::context`]) and the merge of the findings
//! into a list of issues ([`DeterministicReport::merge_into`]).
//!
//! It always operates on the ORIGINAL (unsanitized) diff chunks — only the LLM
//! sees sanitized text (ALIBI defense, arXiv:2607.24964). It never calls the
//! LLM and never touches the network, so it can be tested end to end with an
//! in-memory [`IndexBridge`].
//!
//! Family order is part of the output contract (context text and merge order):
//! rules, secrets, security, index unused imports, index dead code, index
//! breaking changes.

use rayon::prelude::*;

use crate::config::schema::Config;
use crate::engine::ReviewIssue;
use crate::engine::comment_sanitizer::{self, SanitizeReport};
use crate::engine::diff_parser::FileChunk;
use crate::engine::index_bridge::IndexBridge;
use crate::engine::rules::{self, types::RuleFinding};
use crate::engine::scan_input::ScanFile;
use crate::engine::{index_scanner, secrets_scanner, security_scanner};

/// Max findings per family listed in the LLM prompt context.
const PROMPT_FINDINGS_PER_FAMILY: usize = 20;

/// Findings of every deterministic scanner family, in contract order.
#[derive(Debug, Default)]
pub struct DeterministicReport {
    pub rules: Vec<RuleFinding>,
    pub secrets: Vec<RuleFinding>,
    pub security: Vec<RuleFinding>,
    pub index_unused: Vec<RuleFinding>,
    pub index_dead: Vec<RuleFinding>,
    pub index_breaking: Vec<RuleFinding>,
    /// Unverified-claim flags found in added comments (not findings).
    pub claims: SanitizeReport,
    /// Dead-code findings dropped because they sit in generated files
    /// (`scan.keep_generated: false`, #856). 0 when nothing was suppressed.
    pub suppressed_generated_dead: usize,
}

/// Exclusion patterns for review-time index scanners: the exact set the
/// indexer uses (`ignore.files` + `index_skip_files`), so review and index
/// never disagree about which files are out of scope.
pub fn skip_patterns(config: &Config) -> Vec<String> {
    crate::index::skip_patterns_from_config(Some(config)).unwrap_or_default()
}

/// Switch test awareness off when `rules_engine.include_tests` is set (#663).
fn scan_files_for<'a>(
    files: Vec<crate::engine::scan_input::ScanFile<'a>>,
    config: &Config,
) -> Vec<crate::engine::scan_input::ScanFile<'a>> {
    if config.rules_config.include_tests {
        files
            .into_iter()
            .map(crate::engine::scan_input::ScanFile::ignoring_tests)
            .collect()
    } else {
        files
    }
}

/// Run every deterministic check on a parsed diff.
///
/// `full` is the whole-diff context when `chunks` is a chunk of a larger
/// diff (see [`index_scanner::FullDiffScanContext`]) — `None` when `chunks`
/// is already the whole change (#867).
pub fn run(
    chunks: &[FileChunk],
    config: &Config,
    bridge: &IndexBridge,
    full: Option<&index_scanner::FullDiffScanContext>,
) -> DeterministicReport {
    // Scanners run uncapped: `rules_engine.max_findings` is enforced by
    // `postprocess` AFTER suppression, so suppressed findings never consume
    // slots and truncation can be reported (#624).
    let max = usize::MAX;
    let skip = skip_patterns(config);
    let uncapped_rules = crate::engine::rules::types::RulesConfig {
        max_findings: 0,
        ..config.rules_config.clone()
    };
    let files = scan_files_for(crate::engine::scan_input::from_chunks(chunks), config);
    // Generated files are excluded from the dead-code family only (#856);
    // secrets, injection and complexity still scan them.
    let dead = index_scanner::scan_dead_code_in_review(
        bridge,
        chunks,
        max,
        &skip,
        config.scan_keep_generated,
        &config.analysis.entry_point_patterns,
    );

    DeterministicReport {
        rules: rules::run_rules_in(&files, &uncapped_rules),
        secrets: secrets_scanner::scan_secrets_in(&files, max),
        security: security_scanner::scan_security_in(&files, max),
        index_unused: index_scanner::scan_unused_imports(bridge, chunks, max, &skip),
        index_dead: dead.findings,
        index_breaking: index_scanner::scan_breaking_changes(bridge, chunks, max, &skip, full),
        claims: comment_sanitizer::flag_claims(chunks),
        suppressed_generated_dead: dead.suppressed_generated,
    }
}

/// Run the deterministic checks that need no index over whole files (`cora
/// scan`, MCP snippet check): rules, secrets, security. Every line counts as
/// added. The index-backed families (unused imports, dead code) come from
/// `index_scanner::scan_project_index`, which needs a project bridge and is
/// merged by the caller.
pub fn run_files(
    files: &[crate::engine::scanner::FileEntry],
    config: &Config,
) -> DeterministicReport {
    let scan_files = scan_files_for(crate::engine::scan_input::from_entries(files), config);
    let uncapped_rules = crate::engine::rules::types::RulesConfig {
        max_findings: 0,
        ..config.rules_config.clone()
    };
    // The same order as one call of the scanner with all files.
    let mut secrets = scan_all(&scan_files, secrets_scanner::scan_secrets_in);
    secrets.sort_by_key(|f| f.severity);
    let mut security = scan_all(&scan_files, security_scanner::scan_security_in);
    security.sort_by_key(|f| std::cmp::Reverse(f.severity));
    tracing::debug!(
        secrets = secrets.len(),
        security = security.len(),
        "secrets and security scan complete"
    );
    DeterministicReport {
        rules: rules::run_rules_in(&scan_files, &uncapped_rules),
        secrets,
        security,
        ..DeterministicReport::default()
    }
}

/// Run a scanner without a limit over many files, one file per task. The
/// findings are in file order; each scanner has its own final order.
fn scan_all(
    files: &[ScanFile<'_>],
    scan: fn(&[ScanFile<'_>], usize) -> Vec<RuleFinding>,
) -> Vec<RuleFinding> {
    files
        .par_iter()
        .flat_map_iter(|f| scan(std::slice::from_ref(f), usize::MAX))
        .collect()
}

impl DeterministicReport {
    fn families(&self) -> [&Vec<RuleFinding>; 6] {
        [
            &self.rules,
            &self.secrets,
            &self.security,
            &self.index_unused,
            &self.index_dead,
            &self.index_breaking,
        ]
    }

    /// Total number of findings across all families.
    pub fn len(&self) -> usize {
        self.families().iter().map(|f| f.len()).sum()
    }

    /// True when no scanner produced a finding.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Context text for the LLM prompt, or `None` when there is nothing to say.
    ///
    /// Sections, in order: optional static-analysis output, the unverified
    /// claim warning, then one formatted block per non-empty family; joined
    /// with a blank line.
    pub fn context(&self, static_context: Option<&str>) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(sa) = static_context {
            parts.push(sa.to_string());
        }
        if let Some(warning) = comment_sanitizer::format_claim_warning(&self.claims) {
            parts.push(warning);
        }
        for family in self.families() {
            // Scanners run uncapped (the user-facing cap is applied after
            // suppression in `postprocess`), so bound what is sent to the model:
            // families are severity-sorted, keep the worst PROMPT_FINDINGS_PER_FAMILY.
            let shown = &family[..family.len().min(PROMPT_FINDINGS_PER_FAMILY)];
            let mut text = rules::format_rule_context(shown);
            if !text.is_empty() {
                if family.len() > shown.len() {
                    text.push_str(&format!(
                        "({} more findings of this kind not listed here)\n",
                        family.len() - shown.len()
                    ));
                }
                parts.push(text);
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    }

    /// Merge every finding into `issues` (family order), skipping findings at a
    /// file:line the existing issues already cover.
    pub fn merge_into(self, issues: Vec<ReviewIssue>) -> Vec<ReviewIssue> {
        let mut merged = issues;
        for family in [
            self.rules,
            self.secrets,
            self.security,
            self.index_unused,
            self.index_dead,
            self.index_breaking,
        ] {
            if !family.is_empty() {
                merged = rules::merge_rule_findings(merged, family);
            }
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::diff_parser::parse_diff;

    /// In-memory index: an unused import and an uncalled function in
    /// `src/app.js`, plus a caller of `important_api`. The directory holds the
    /// source file the import check reads.
    fn fixture_bridge() -> (IndexBridge, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/app.js"),
            "import leftpad from 'leftpad';\nfunction orphan_helper() {}\n",
        )
        .unwrap();
        let conn = rusqlite::Connection::open_in_memory().expect("db");
        crate::index::schema::run_migrations(&conn).expect("migrations");
        let pid = crate::index::ensure_project(&conn, root).expect("project");
        conn.execute(
            "INSERT INTO edges (source, kind, target, file, line, project_id) \
             VALUES ('src/app.js', 'IMPORTS', 'leftpad', 'src/app.js', 1, ?1)",
            [pid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, signature, language, project_id) \
             VALUES ('orphan_helper', 'function', 'src/app.js', 7, 'function orphan_helper()', 'javascript', ?1)",
            [pid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO call_graph (caller, callee, file, line, project_id) \
             VALUES ('main_caller', 'important_api', 'src/main.js', 3, ?1)",
            [pid],
        )
        .unwrap();
        let bridge = IndexBridge::from_connection(conn, root).expect("bridge");
        (bridge, dir)
    }

    /// Files are scanned one by one; the findings are ordered over all of them.
    #[test]
    fn findings_of_several_files_are_ordered_by_severity() {
        let entry = |path: &str, content: &str| crate::engine::scanner::FileEntry {
            path: path.to_string(),
            content: content.to_string(),
            lines: content.lines().count(),
        };
        let weak = "import hashlib\nh = hashlib.md5(data)\n";
        // In two parts, so a review of this file does not report the sample itself.
        let bad = concat!("eval", "(request.args['x'])\n");
        let files = [
            entry("a.py", weak),
            entry("b.py", bad),
            entry("c.py", weak),
            entry("d.py", bad),
        ];
        let report = run_files(&files, &Config::default());
        let all = crate::engine::scan_input::from_entries(&files);
        let key = |f: &RuleFinding| (f.rule_id.clone(), f.file.clone(), f.line, f.severity);
        let one_call = security_scanner::scan_security_in(&all, usize::MAX);
        let got: Vec<_> = report.security.iter().map(key).collect();
        assert_eq!(got, one_call.iter().map(key).collect::<Vec<_>>());
        let severities: std::collections::HashSet<_> =
            got.iter().map(|k| format!("{:?}", k.3)).collect();
        assert!(
            severities.len() > 1,
            "the files differ in severity: {got:?}"
        );
    }

    const DIFF: &str = "\
diff --git a/src/app.js b/src/app.js
--- a/src/app.js
+++ b/src/app.js
@@ -1,2 +1,6 @@
 import leftpad from 'leftpad';
+const key = 'AKIAIOSFODNN7EXAMPLE';
+const digest = hashlib.md5(data);
+// TODO revisit
+function orphan_helper() {}
diff --git a/src/api.js b/src/api.js
--- a/src/api.js
+++ b/src/api.js
@@ -1,2 +1 @@
-export function important_api() {}
 export const kept = 1;
";

    #[test]
    fn runs_every_family_without_an_llm() {
        let chunks = parse_diff(DIFF);
        let report = run(&chunks, &Config::default(), &fixture_bridge().0, None);

        assert!(!report.secrets.is_empty(), "secrets scanner");
        assert!(!report.security.is_empty(), "security scanner");
        assert!(!report.rules.is_empty(), "rule engine");
        assert_eq!(report.index_unused.len(), 1);
        assert_eq!(report.index_unused[0].rule_id, "index-unused-import");
        assert_eq!(report.index_dead.len(), 1);
        assert!(report.index_dead[0].title.contains("orphan_helper"));
        assert_eq!(report.index_breaking.len(), 1);
        assert!(report.index_breaking[0].title.contains("important_api"));
        assert_eq!(report.index_breaking[0].file, "src/api.js");
        assert!(!report.is_empty());
        assert_eq!(
            report.len(),
            report.rules.len()
                + report.secrets.len()
                + report.security.len()
                + report.index_unused.len()
                + report.index_dead.len()
                + report.index_breaking.len()
        );
    }

    #[test]
    fn prompt_context_is_bounded_per_family() {
        let report = DeterministicReport {
            secrets: (1..=(PROMPT_FINDINGS_PER_FAMILY as u32 + 7))
                .map(|line| RuleFinding {
                    rule_id: "secrets/x".to_string(),
                    file: "a.rs".to_string(),
                    line,
                    severity: crate::engine::Severity::Critical,
                    title: "t".to_string(),
                    body: "b".to_string(),
                })
                .collect(),
            ..Default::default()
        };
        let ctx = report.context(None).expect("context");
        assert_eq!(ctx.matches("secrets/x").count(), PROMPT_FINDINGS_PER_FAMILY);
        assert!(ctx.contains("(7 more findings of this kind not listed here)"));
    }

    #[test]
    fn context_is_ordered_and_optional() {
        let chunks = parse_diff(DIFF);
        let report = run(&chunks, &Config::default(), &fixture_bridge().0, None);

        let ctx = report.context(Some("STATIC")).expect("context");
        assert!(ctx.starts_with("STATIC\n\n"));
        let pos = |needle: &str| {
            ctx.find(needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        assert!(pos("index-unused-import") < pos("index-dead-code"));
        assert!(pos("index-dead-code") < pos("index-breaking-change"));
        assert_eq!(
            ctx,
            [
                "STATIC".to_string(),
                rules::format_rule_context(&report.rules),
                rules::format_rule_context(&report.secrets),
                rules::format_rule_context(&report.security),
                rules::format_rule_context(&report.index_unused),
                rules::format_rule_context(&report.index_dead),
                rules::format_rule_context(&report.index_breaking),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
        );

        let empty = run(
            &parse_diff(""),
            &Config::default(),
            &IndexBridge::unavailable(),
            None,
        );
        assert!(empty.is_empty());
        assert_eq!(empty.context(None), None);
        assert_eq!(
            empty.context(Some("only static")).as_deref(),
            Some("only static")
        );
    }

    #[test]
    fn no_index_degrades_to_pattern_scanners_only() {
        let chunks = parse_diff(DIFF);
        let report = run(
            &chunks,
            &Config::default(),
            &IndexBridge::unavailable(),
            None,
        );
        assert!(!report.secrets.is_empty());
        assert!(report.index_unused.is_empty());
        assert!(report.index_dead.is_empty());
        assert!(report.index_breaking.is_empty());
    }

    #[test]
    fn config_ignore_files_apply_to_index_scans() {
        let chunks = parse_diff(DIFF);
        let mut config = Config::default();
        config.ignore.files.push("src/**".to_string());
        let report = run(&chunks, &config, &fixture_bridge().0, None);
        assert!(report.index_unused.is_empty());
        assert!(report.index_dead.is_empty());
        assert!(report.index_breaking.is_empty());
        // Pattern scanners still see the diff: ignore.files only scopes the index.
        assert!(!report.secrets.is_empty());
    }

    #[test]
    fn merge_into_keeps_issues_first_and_skips_covered_locations() {
        let chunks = parse_diff(DIFF);
        let report = run(&chunks, &Config::default(), &fixture_bridge().0, None);
        let total = report.len();
        let first = report.secrets[0].clone();
        let llm = vec![ReviewIssue::new(
            first.file.clone(),
            Some(first.line),
            crate::engine::Severity::Major,
            "Hardcoded secret committed to the repository",
        )];
        let merged = report.merge_into(llm);
        assert_eq!(
            merged[0].title,
            "Hardcoded secret committed to the repository"
        );
        assert!(merged.len() < total + 1, "covered location is skipped");
        assert!(merged.len() > 1);
    }
}
