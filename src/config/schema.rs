use crate::engine::Severity;
use crate::engine::bundling::types::BundlingConfig;
use crate::engine::rules::types::RulesConfig;
use crate::error::CoraError;
use serde::{Deserialize, Serialize};

/// Runtime configuration — merged from defaults + .cora.yaml + CLI flags.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Provider configuration.
    pub provider: ProviderConfig,
    /// Focus areas for review.
    pub focus: Vec<String>,
    /// Custom review rules.
    pub rules: Vec<String>,
    /// Ignore configuration.
    pub ignore: IgnoreConfig,
    /// Hook configuration.
    pub hook: HookConfig,
    /// Quality gate configuration.
    pub quality_gate: crate::engine::quality_gate::QualityGateConfig,
    /// Output configuration.
    pub output: OutputConfig,
    /// Response format for LLM API calls ("none" or "`json_object`").
    pub response_format: String,
    /// Optional custom system prompt that replaces the default for review.
    pub review_system_prompt_override: Option<String>,
    /// Optional custom system prompt file path for review.
    pub review_system_prompt_file: Option<String>,
    /// Optional custom system prompt that replaces the default for scan.
    pub scan_system_prompt_override: Option<String>,
    /// Optional custom system prompt file path for scan.
    pub scan_system_prompt_file: Option<String>,
    /// `scan.keep_generated`: keep dead-code findings in generated files
    /// (default `false` = they are suppressed, #856).
    pub scan_keep_generated: bool,
    /// `scan.block_on_partial`: an agent-judged scan with partial coverage
    /// blocks instead of returning `should_block: null` (default `false`, #856).
    /// Read by `scan_should_block` in `mcp/agent_tools.rs`, which computes
    /// `scan_finalize`'s `should_block` verdict.
    pub scan_block_on_partial: bool,
    /// LLM temperature for deterministic output.
    pub temperature: f32,
    /// Max tokens for LLM responses.
    pub max_tokens: u32,
    /// JSON parameter name for max tokens (e.g. "max_tokens" or "max_output_tokens").
    pub max_tokens_param: String,
    /// `reasoning_effort` request field (`none`, `minimal`, `low`, `medium`,
    /// `high`, ...). Unset = provider default (#718).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// HTTP timeout in seconds for LLM requests.
    pub timeout: u64,
    /// Cache TTL in minutes for review caching.
    pub cache_ttl: u64,
    /// Static analysis context injection for reviews.
    pub static_analysis: StaticAnalysisConfig,
    /// Strip comments from added diff lines before the LLM sees them
    /// (ALIBI defense, arXiv:2607.24964).
    pub sanitize_comments: bool,
    /// Rule engine configuration.
    pub rules_config: RulesConfig,
    /// Context chain configuration — cross-file dependency extraction.
    pub context_chain: crate::engine::context::types::ContextConfig,
    /// File bundling configuration for scan/review grouping.
    pub bundling: BundlingConfig,
    /// Debt tracking configuration.
    pub debt: crate::engine::debt_tracker::DebtConfig,
    /// Active quality profile (resolved from .cora.yaml).
    pub profile: Option<crate::engine::profiles::Profile>,
    /// Analysis configuration — dead-code detection, entry-point patterns.
    #[serde(default, skip_serializing_if = "is_default")]
    pub analysis: AnalysisConfig,
    /// Brain Mode configuration — embedding backend selection.
    #[serde(default, skip_serializing_if = "is_default")]
    pub brain: BrainConfig,
    /// Large-diff handling for `cora review`: request budget, excluded
    /// paths, incomplete-review policy (#720).
    #[serde(default, skip_serializing_if = "is_default")]
    pub review: ReviewConfig,
    /// Enable background update check on startup (default: true).
    #[serde(default = "default_update_check", skip_serializing_if = "is_true")]
    pub update_check: bool,
}

/// Default value for `update_check` config field.
fn default_update_check() -> bool {
    true
}

/// serde helper: skip serializing when value is `true` (the default).
fn is_true(b: &bool) -> bool {
    *b
}

/// Provider configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub provider: String,
    pub model: String,
    pub base_url: String,
}

fn default_true() -> bool {
    true
}

/// Files cora leaves out of review, scan and the index unless told otherwise:
/// dependencies, generated output, minified files, lockfiles. They are the main
/// source of noise and of untrusted text in a prompt.
///
/// Only names that are almost always third-party or generated are in it. Since
/// #818 the common generated-code suffixes and the vendored and build directory
/// names (`venv`, `build`, `out`, `bin`, `obj`, `packages`) are built-ins too,
/// at any depth. Names that are still often a project's own code (`coverage`,
/// `docs/_build`) are left out on purpose: a pattern that hides real code is
/// worse than one that lets noise through (checked against real repositories:
/// coveragepy's `coverage/` is its whole source). Those directories are
/// normally in `.gitignore`, which scan and index follow. `ignore.defaults:
/// false` turns the list off, `ignore.keep` turns single entries off,
/// `ignore.files` adds to it.
pub const BUILTIN_IGNORE: &[&str] = &[
    // The original four, kept for configs and tests that name them.
    "node_modules/**",
    "dist/**",
    "target/**",
    ".git/**",
    // Dependencies, at any depth (monorepos, vendored front-end libraries).
    "**/node_modules/**",
    "**/vendor/**",
    "**/bower_components/**",
    "**/__pycache__/**",
    "**/site-packages/**",
    "**/.venv/**",
    "**/venv/**",
    "**/Pods/**",
    "**/Carthage/**",
    "**/packages/**",
    // Framework caches.
    "**/.next/**",
    "**/.nuxt/**",
    "**/.gradle/**",
    // Generated code, at any depth (#818): protobuf (Go, C++, Python, JSON),
    // C# and TypeScript generators.
    "**/*.pb.go",
    "**/*_pb2.py",
    "**/*.pb.cc",
    "**/*.pb.h",
    "**/*.g.cs",
    "**/*.generated.*",
    "**/*_pb.json",
    // Dart protobuf output (#833), gated on a pubspec marker at the project
    // root (see config::markers).
    "**/*.pb.dart",
    "**/*.pbgrpc.dart",
    "**/*.pbenum.dart",
    "**/*.pbjson.dart",
    // Build outputs, at any depth (#818).
    "**/build/**",
    "**/out/**",
    "**/bin/**",
    "**/obj/**",
    "**/.tox/**",
    "**/*.egg-info/**",
    // Dart/Flutter build artifacts and generated plugin state (#833); always
    // on — harmless no-ops where no Flutter project is in the tree.
    "**/.dart_tool/**",
    "**/ephemeral/**",
    // Minified files and source maps.
    "**/*.min.js",
    "**/*.min.css",
    "**/*.js.map",
    "**/*.css.map",
    // Lockfiles.
    "**/package-lock.json",
    "**/yarn.lock",
    "**/pnpm-lock.yaml",
    "**/bun.lockb",
    "**/Cargo.lock",
    "**/poetry.lock",
    "**/Pipfile.lock",
    "**/Gemfile.lock",
    "**/composer.lock",
    "**/go.sum",
    "**/flake.lock",
    // Flutter's generated plugin lockfiles (#833); its own template
    // .gitignore already excludes them.
    "**/.flutter-plugins",
    "**/.flutter-plugins-dependencies",
];

/// Ignore configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IgnoreConfig {
    /// Files out of scope for review, scan and the index: the built-ins
    /// ([`BUILTIN_IGNORE`], unless `defaults` is off) plus the user's patterns.
    pub files: Vec<String>,
    /// Whether [`BUILTIN_IGNORE`] is part of `files` (`ignore.defaults`, default true).
    #[serde(default = "default_true")]
    pub defaults: bool,
    pub rules: Vec<String>,
    /// Rules silenced only for some paths (`ignore.rules` object entries, #680).
    #[serde(default)]
    pub scoped: Vec<ScopedIgnore>,
}

/// One `ignore.rules` entry in object form: silence `rule` only under `files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedIgnore {
    /// Rule id or title fragment, matched like a plain `ignore.rules` string.
    pub rule: String,
    /// Glob patterns (same syntax as `ignore.files`) the silencing is limited to.
    pub files: Vec<String>,
    /// Why the rule is silenced here (documentation for reviewers; optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// An `ignore.rules` entry: a plain string (whole project) or a scoped object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IgnoreRuleEntry {
    Plain(String),
    Scoped(ScopedIgnore),
}

/// Default size of one review request, in diff characters (#720).
///
/// Reviews of about 1,000 diff lines (roughly 45 KB) were reliable in the
/// field while about 1,850 lines (roughly 85 KB) hit `finish_reason=length`
/// on reasoning models, so the default stays inside the known-good zone.
pub const DEFAULT_MAX_CHUNK_CHARS: usize = 48_000;

/// Smallest accepted `review.max_chunk_chars`.
pub const MIN_MAX_CHUNK_CHARS: usize = 2_000;

/// Default for `review.chunk_concurrency`: review chunks one after another.
pub const DEFAULT_CHUNK_CONCURRENCY: usize = 1;

/// Smallest accepted `review.chunk_concurrency`.
pub const MIN_CHUNK_CONCURRENCY: usize = 1;

/// Largest accepted `review.chunk_concurrency` (#811): enough parallelism to
/// hide per-request latency, not enough to trip provider rate limits.
pub const MAX_CHUNK_CONCURRENCY: usize = 4;

/// Large-diff handling for `cora review` (#720).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewConfig {
    /// Globs of files removed from the reviewed diff. Unlike `ignore.files`
    /// (which scopes the symbol index and context chain), these files are
    /// never sent to the model and never produce a finding. They are listed in
    /// the review output.
    pub exclude: Vec<String>,
    /// A diff larger than this many characters is split into chunks that are
    /// reviewed one by one and merged. A single file larger than this is split
    /// at hunk boundaries. Applies in CI mode too.
    pub max_chunk_chars: usize,
    /// Exit non-zero when the review did not cover the whole diff (a chunk
    /// failed, or the model call failed). Default `true`; set `false` to keep
    /// the old "warn and pass" behaviour.
    pub fail_on_incomplete: bool,
    /// How many chunks of a large diff are reviewed at the same time (#811).
    /// `1` (the default) reviews them one after another; at most 4 run in
    /// parallel. Findings, summaries and exit codes are identical either way.
    /// The same knob caps how many `cora scan` LLM batches run at once (#846).
    pub chunk_concurrency: usize,
    /// Damp test and fixture files in chunk assembly (#829): when a large diff
    /// is split, files under `tests/`, `**/fixtures/**`, `*_test.*` and the
    /// like are still reviewed but ordered after product code, so the chunks
    /// that matter are reviewed first. Default `true`; `false` reviews the
    /// diff in its original order.
    pub test_tree_damping: bool,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            exclude: Vec::new(),
            max_chunk_chars: DEFAULT_MAX_CHUNK_CHARS,
            fail_on_incomplete: true,
            chunk_concurrency: DEFAULT_CHUNK_CONCURRENCY,
            test_tree_damping: true,
        }
    }
}

/// Hook configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookConfig {
    pub mode: String,
    pub min_severity: String,
    pub max_diff_size: usize,
    pub on_violation: String, // "warn" | "disallow"
    /// Opt-in deterministic pre-gate for the pre-commit hook (#812): run
    /// `cora review --staged --ci --no-llm --severity major` before the
    /// intelligent review and deny the commit on blocking deterministic
    /// findings, skipping the LLM. Default `false` — the intelligent review
    /// is never skipped unless this is turned on. The hook script resolves
    /// it at runtime (`.cora.yaml`) or via `CORA_DETERMINISTIC_FAST_FAIL=1`.
    #[serde(default)]
    pub deterministic_fast_fail: bool,
}

/// Output configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputConfig {
    pub format: String,
    pub color: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: ProviderConfig {
                provider: "openai".to_string(),
                model: "gpt-4o-mini".to_string(),
                base_url: "https://api.openai.com/v1".to_string(),
            },
            focus: vec![
                "security".into(),
                "performance".into(),
                "bugs".into(),
                "best_practice".into(),
            ],
            rules: vec![],
            ignore: IgnoreConfig {
                files: BUILTIN_IGNORE.iter().map(|s| (*s).to_string()).collect(),
                defaults: true,
                rules: vec![],
                scoped: vec![],
            },
            hook: HookConfig {
                mode: "warn".to_string(),
                min_severity: "major".to_string(),
                max_diff_size: 5 * 1024 * 1024,
                on_violation: "warn".to_string(),
                deterministic_fast_fail: false,
            },
            quality_gate: crate::engine::quality_gate::QualityGateConfig::default(),
            output: OutputConfig {
                format: "pretty".to_string(),
                color: true,
            },
            response_format: "none".to_string(),
            review_system_prompt_override: None,
            review_system_prompt_file: None,
            sanitize_comments: false,
            scan_system_prompt_override: None,
            scan_system_prompt_file: None,
            scan_keep_generated: false,
            scan_block_on_partial: false,
            temperature: 0.0,
            max_tokens: 8192, // #536: reasoning models need headroom above chain-of-thought
            max_tokens_param: "auto".to_string(),
            reasoning_effort: None,
            timeout: 600,
            cache_ttl: 1440, // 24h in minutes
            static_analysis: StaticAnalysisConfig::default(),
            rules_config: RulesConfig::default(),
            context_chain: crate::engine::context::types::ContextConfig::default(),
            bundling: BundlingConfig::default(),
            debt: crate::engine::debt_tracker::DebtConfig::default(),
            profile: None,
            analysis: AnalysisConfig::default(),
            brain: BrainConfig::default(),
            review: ReviewConfig::default(),
            update_check: true,
        }
    }
}

/// Validate an LLM `base_url`: it must be `https://`, or `http://` only for a
/// loopback host (`localhost`, `127.0.0.1`, `[::1]`). The API key is sent as a
/// Bearer token to this URL, so plaintext to a remote host is refused.
/// An empty string is accepted (means "use the default").
pub fn check_base_url(url: &str) -> std::result::Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Ok(());
    }
    if url.starts_with("https://") {
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        // Drop any userinfo so `http://localhost@evil.com` is judged by `evil.com`.
        let hostport = authority.rsplit('@').next().unwrap_or("");
        let host = if let Some(v6) = hostport.strip_prefix('[') {
            v6.split(']').next().unwrap_or("")
        } else {
            hostport.split(':').next().unwrap_or("")
        };
        if matches!(
            host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "::1"
        ) && !authority.contains('@')
        {
            return Ok(());
        }
        return Err(format!(
            "plain http:// is only allowed for loopback hosts (localhost, 127.0.0.1, [::1]); use https:// (got: {url})"
        ));
    }
    Err(format!(
        "must be an https:// URL (http:// allowed for loopback only), got: {url}"
    ))
}

impl HookConfig {
    /// Parse the `min_severity` string into a Severity enum.
    pub fn min_severity_level(&self) -> Severity {
        Severity::from_str_lossy(&self.min_severity)
    }
}

impl Config {
    /// Validate semantic constraints on resolved config values (#94).
    ///
    /// Catches typos and out-of-range values that would otherwise propagate
    /// silently to runtime (e.g. `temperature: 5.0`, an unsupported output
    /// format, or a misspelled `max_tokens_param`). Called after merging all
    /// config sources in `loader::load_config`.
    pub fn validate(&self) -> std::result::Result<(), CoraError> {
        let mut errs: Vec<String> = Vec::new();

        // ── provider ──
        if self.provider.provider.trim().is_empty() {
            errs.push("provider.provider must not be empty".into());
        }
        if let Err(e) = check_base_url(&self.provider.base_url) {
            errs.push(format!("provider.base_url: {e}"));
        }

        if let Some(e) = &self.reasoning_effort {
            if e.is_empty() || e.chars().any(char::is_whitespace) {
                errs.push(format!(
                    "llm.reasoning_effort must be one word such as none, minimal, low, medium or high, got: {e:?}"
                ));
            }
        }

        // ── review ──
        if self.review.max_chunk_chars < MIN_MAX_CHUNK_CHARS {
            errs.push(format!(
                "review.max_chunk_chars must be at least {MIN_MAX_CHUNK_CHARS}, got: {}",
                self.review.max_chunk_chars
            ));
        }
        if self.review.chunk_concurrency < MIN_CHUNK_CONCURRENCY
            || self.review.chunk_concurrency > MAX_CHUNK_CONCURRENCY
        {
            errs.push(format!(
                "review.chunk_concurrency must be between {MIN_CHUNK_CONCURRENCY} and \
                 {MAX_CHUNK_CONCURRENCY}, got: {}",
                self.review.chunk_concurrency
            ));
        }

        // ── llm ──
        if !(0.0..=2.0).contains(&self.temperature) {
            errs.push(format!(
                "llm.temperature must be between 0.0 and 2.0, got: {}",
                self.temperature
            ));
        }
        if self.max_tokens == 0 {
            errs.push("llm.max_tokens must be at least 1".into());
        }
        if self.timeout == 0 {
            errs.push("llm.timeout must be at least 1 second".into());
        }
        const VALID_TOKEN_PARAMS: &[&str] = &[
            "auto",
            "max_tokens",
            "max_output_tokens",
            "max_completion_tokens",
        ];
        if !VALID_TOKEN_PARAMS.contains(&self.max_tokens_param.as_str()) {
            errs.push(format!(
                "llm.max_tokens_param must be one of {:?}, got: {}",
                VALID_TOKEN_PARAMS, self.max_tokens_param
            ));
        }

        // ── response format ──
        const VALID_RESPONSE_FORMATS: &[&str] = &["none", "json_object"];
        if !VALID_RESPONSE_FORMATS.contains(&self.response_format.as_str()) {
            errs.push(format!(
                "review.response_format must be one of {:?}, got: {}",
                VALID_RESPONSE_FORMATS, self.response_format
            ));
        }

        // ── output ──
        const VALID_OUTPUT_FORMATS: &[&str] = &["pretty", "json", "compact", "sarif"];
        if !VALID_OUTPUT_FORMATS.contains(&self.output.format.as_str()) {
            errs.push(format!(
                "output.format must be one of {:?}, got: {}",
                VALID_OUTPUT_FORMATS, self.output.format
            ));
        }

        // ── hook ──
        const VALID_HOOK_MODES: &[&str] = &["warn", "block"];
        if !VALID_HOOK_MODES.contains(&self.hook.mode.as_str()) {
            errs.push(format!(
                "hook.mode must be one of {:?}, got: {}",
                VALID_HOOK_MODES, self.hook.mode
            ));
        }
        const VALID_VIOLATION: &[&str] = &["warn", "disallow"];
        if !VALID_VIOLATION.contains(&self.hook.on_violation.as_str()) {
            errs.push(format!(
                "hook.on_violation must be one of {:?}, got: {}",
                VALID_VIOLATION, self.hook.on_violation
            ));
        }
        const VALID_SEVERITIES: &[&str] = &["critical", "major", "minor", "info"];
        if !VALID_SEVERITIES.contains(&self.hook.min_severity.to_lowercase().as_str()) {
            errs.push(format!(
                "hook.min_severity must be one of {:?}, got: {}",
                VALID_SEVERITIES, self.hook.min_severity
            ));
        }

        // ── scoped ignore rules (#680) ──
        for (i, s) in self.ignore.scoped.iter().enumerate() {
            if s.rule.trim().is_empty() {
                errs.push(format!("ignore.rules[{i}]: rule must not be empty"));
            }
            if s.files.is_empty() {
                errs.push(format!(
                    "ignore.rules ({}): files is empty, so the rule would apply nowhere; list globs or use the plain string form",
                    s.rule
                ));
            }
        }

        // ── custom rules (#684) ──
        errs.extend(crate::engine::rules::validate_custom_rules(
            &self.rules_config.custom_rules,
        ));

        // ── profile (#81) ──
        if let Some(profile) = &self.profile {
            if let Err(pe) = profile.validate() {
                errs.push(pe);
            }
        }

        if errs.is_empty() {
            Ok(())
        } else {
            Err(CoraError::ConfigParse(format!(
                "invalid configuration:\n  - {}",
                errs.join("\n  - ")
            )))
        }
    }
}

/// Serde-compatible schema for the `.cora.yaml` configuration file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CoraFile {
    #[serde(
        default,
        deserialize_with = "deserialize_provider_section",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider: Option<ProviderSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignore: Option<IgnoreSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook: Option<HookSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quality_gate: Option<crate::engine::quality_gate::QualityGateConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<OutputSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan: Option<ScanSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm: Option<LlmSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules_engine: Option<RulesSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundling: Option<BundlingSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debt: Option<crate::engine::debt_tracker::DebtConfig>,
    #[serde(default)]
    pub profile: Option<crate::engine::profiles::ProfileRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis: Option<AnalysisConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brain: Option<BrainSection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ProviderSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

fn deserialize_provider_section<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<ProviderSection>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ProviderField {
        Section(ProviderSection),
        Name(String),
    }

    match Option::<ProviderField>::deserialize(deserializer)? {
        Some(ProviderField::Section(section)) => Ok(Some(section)),
        Some(ProviderField::Name(provider)) => Ok(Some(ProviderSection {
            provider: Some(provider),
            ..Default::default()
        })),
        None => Ok(None),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct IgnoreSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    /// `false` turns the built-in ignores ([`BUILTIN_IGNORE`]) off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defaults: Option<bool>,
    /// Built-in patterns to turn off one by one (written exactly as in
    /// [`BUILTIN_IGNORE`]), for example `"**/Cargo.lock"` to review lockfiles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<IgnoreRuleEntry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct HookSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_diff_size: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_violation: Option<String>,
    /// Opt-in deterministic pre-gate for the pre-commit hook (#812), default
    /// `false`: deny early on blocking deterministic findings and skip the
    /// intelligent review. The hook script also honors the
    /// `CORA_DETERMINISTIC_FAST_FAIL=1` environment variable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deterministic_fast_fail: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct OutputSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<bool>,
}

/// Review-specific configuration section.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReviewSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt_file: Option<String>,
    /// Static analysis context injection (e.g., clippy output).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub static_analysis: Option<StaticAnalysisConfig>,
    /// Strip comments from added diff lines before the LLM sees them
    /// (ALIBI defense, arXiv:2607.24964).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sanitize_comments: Option<bool>,
    /// Context chain configuration (cross-file dependency extraction).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_chain: Option<crate::engine::context::types::ContextConfig>,
    /// Globs of files removed from the reviewed diff (#720).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<String>>,
    /// Maximum diff characters per review request; larger diffs are chunked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_chunk_chars: Option<usize>,
    /// Exit non-zero when the review did not cover the whole diff.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_on_incomplete: Option<bool>,
    /// How many chunks of a large diff are reviewed in parallel (1–4) (#811).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk_concurrency: Option<usize>,
    /// Damp test and fixture files in chunk assembly (#829); default `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_tree_damping: Option<bool>,
}

/// Static analysis configuration — inject linter/compiler output as review context.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StaticAnalysisConfig {
    /// Automatically run `cargo clippy` and inject output as context.
    /// Adds ~2-5 seconds to review time.
    #[serde(default, skip_serializing_if = "is_default")]
    pub auto_clippy: bool,
    /// Path to a file containing pre-computed static analysis output (e.g., clippy JSON).
    /// If set, this file's content is injected instead of running auto_clippy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clippy_output_file: Option<String>,
}

/// Analysis configuration — controls dead-code detection and symbol search.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AnalysisConfig {
    /// Custom entry-point method patterns to exclude from dead-code detection.
    /// Supports glob-like patterns: `prefix*`, `*suffix`, `*substring*`.
    /// Example: `["*Handler", "resolve_*", "*Middleware"]`
    #[serde(default, skip_serializing_if = "is_default")]
    pub entry_point_patterns: Vec<String>,
}

/// Brain Mode configuration — the code embedding model for vector search.
///
/// By default (`auto`), cora uses the `potion-code-16M-v2` code model
/// (downloaded once on first use). When the model is not available the vector
/// signal is off and search uses keywords and the call graph; `off` chooses
/// that on purpose.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct BrainConfig {
    /// Removed (#750): vectors are one vecq file per project. Still parsed so an
    /// old `.cora.yaml` loads; a non-empty value only produces a warning.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vector_store: String,
    /// Removed (#750), see [`Self::vector_store`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vector_bits: String,
    /// Embedding selection.
    ///
    /// - `"auto"` (default) — the potion-code-16M-v2 code model (downloaded
    ///   once); the vector signal is off while it is not available
    /// - `"off"` — never use embeddings
    ///
    /// `potion`, `hashing` and `pretrained` (removed, #751) still load, mean
    /// `auto` and print one warning (`hashing`, `pretrained`).
    #[serde(default, skip_serializing_if = "is_default")]
    pub embedding: BrainEmbeddingMode,
}

/// `.cora.yaml` `brain:` section — mirrors the subset of [`BrainConfig`]
/// that is meaningful in a config file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrainSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector_store: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector_bits: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding: Option<BrainEmbeddingMode>,
}

/// Embedding mode for Brain Mode.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BrainEmbeddingMode {
    /// The code model, downloaded once on first use.
    #[default]
    #[serde(alias = "potion")]
    Auto,
    /// No embeddings: keyword and graph search only.
    Off,
    /// Removed (#751): behaves as `auto` and warns.
    #[serde(skip_serializing)]
    Hashing,
    /// Removed (#751): behaves as `auto` and warns.
    #[serde(skip_serializing)]
    Pretrained,
}

impl BrainEmbeddingMode {
    /// The value handed to the embedding resolver (`auto` or `off`).
    pub fn resolver_value(&self) -> &'static str {
        match self {
            Self::Off => "off",
            _ => "auto",
        }
    }

    /// Whether this is a removed value.
    pub fn is_removed(&self) -> bool {
        matches!(self, Self::Hashing | Self::Pretrained)
    }
}

impl std::fmt::Display for BrainEmbeddingMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => write!(f, "auto"),
            Self::Off => write!(f, "off"),
            Self::Hashing => write!(f, "hashing"),
            Self::Pretrained => write!(f, "pretrained"),
        }
    }
}

impl std::str::FromStr for BrainEmbeddingMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "auto" | "potion" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            "hashing" => Ok(Self::Hashing),
            "pretrained" => Ok(Self::Pretrained),
            other => Err(format!(
                "unknown brain.embedding value '{other}' — expected auto or off"
            )),
        }
    }
}

fn is_default<T: Default + PartialEq>(val: &T) -> bool {
    *val == T::default()
}

/// Scan-specific configuration section.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ScanSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt_file: Option<String>,
    /// Keep dead-code findings in generated files (`.g.dart`, `GENERATED CODE`
    /// headers, ...). Default `false`: they are suppressed and counted (#856).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_generated: Option<bool>,
    /// Make an agent-judged scan with partial coverage block instead of
    /// reporting `should_block: null`. Default `false` (#856).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_on_partial: Option<bool>,
}

/// LLM-specific configuration section (temperature, `max_tokens`, timeout, `cache_ttl`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LlmSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Name of the max tokens parameter to use in API requests.
    /// Supported values: `"auto"` (detect from provider), `"max_tokens"`,
    /// `"max_output_tokens"`, `"max_completion_tokens"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens_param: Option<String>,
    /// `reasoning_effort` to send with each request (`none`, `minimal`,
    /// `low`, `medium`, `high`, ...). Lowering it keeps a reasoning model from
    /// spending the output budget on thinking (#718).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_ttl: Option<u64>,
}

fn default_rules_enabled() -> bool {
    true
}

fn default_max_findings() -> usize {
    50
}

/// `rules_engine.max_findings`: an explicit `null` means unlimited (stored as 0).
fn deserialize_max_findings<'de, D>(d: D) -> std::result::Result<usize, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<usize>::deserialize(d)?.unwrap_or(0))
}

/// Rule engine configuration section for `.cora.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RulesSection {
    /// Built-in rule engine switch. Defaults to `true` (the same as having no
    /// `rules_engine` section at all), so tuning another key such as
    /// `max_findings` does not silently turn the built-in rules off (#638).
    #[serde(default = "default_rules_enabled", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Cap on deterministic findings shown per run. `0` or `null` = unlimited (#624).
    #[serde(
        default = "default_max_findings",
        deserialize_with = "deserialize_max_findings"
    )]
    pub max_findings: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<crate::engine::rules::types::CustomRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub index_skip_files: Vec<String>,
    /// Scan test code like any other code (default `false`, see
    /// `RulesConfig::include_tests`, #663).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_tests: bool,
    /// Run the `qual-clone` hint for Rust `.clone()` calls (off by default, #683).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clone_hints: bool,
}

/// File bundling configuration section for `.cora.yaml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct BundlingSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_chars_per_group: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_files_per_group: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<crate::engine::bundling::GroupingStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coalesce_by_directory: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coalesce_by_language: Option<bool>,
}

impl CoraFile {
    pub fn from_str(content: &str) -> std::result::Result<Self, CoraError> {
        serde_yaml_ng::from_str(content).map_err(|e| CoraError::ConfigParse(e.to_string()))
    }

    /// Merge this file config into a `Config`, overwriting only fields that are present.
    #[allow(clippy::assigning_clones)]
    pub fn merge_into(&self, config: &mut Config) -> Result<(), CoraError> {
        if let Some(v) = &self.model {
            config.provider.model.clone_from(v);
        }
        if let Some(v) = &self.base_url {
            config.provider.base_url.clone_from(v);
        }
        if let Some(p) = &self.provider {
            if let Some(v) = &p.provider {
                config.provider.provider.clone_from(v);

                // Resolve preset defaults (base_url, model) when provider is a known preset
                // and the corresponding field wasn't explicitly set in the config file.
                if let Some(preset) = crate::config::providers::PRESETS
                    .iter()
                    .find(|pr| pr.name == v)
                {
                    if p.base_url.is_none() && self.base_url.is_none() {
                        config.provider.base_url = preset.default_base_url.to_string();
                    }
                    if p.model.is_none() && self.model.is_none() {
                        config.provider.model = preset.default_model.to_string();
                    }
                }
            }
            if let Some(v) = &p.model {
                config.provider.model.clone_from(v);
            }
            if let Some(v) = &p.base_url {
                config.provider.base_url.clone_from(v);
            }
        }
        if let Some(v) = &self.focus {
            config.focus.clone_from(v);
        }
        if let Some(v) = &self.rules {
            config.rules.clone_from(v);
        }
        if let Some(ig) = &self.ignore {
            if ig.defaults == Some(false) {
                config.ignore.defaults = false;
                config
                    .ignore
                    .files
                    .retain(|f| !BUILTIN_IGNORE.contains(&f.as_str()));
            }
            if let Some(keep) = &ig.keep {
                config.ignore.files.retain(|f| !keep.contains(f));
            }
            if let Some(v) = &ig.files {
                // Merge user-specified ignore patterns with defaults.
                // Previously this used clone_from, which OVERWROTE the default
                // patterns (node_modules/**, target/**, dist/**, .git/**).
                // When a user set any custom ignore file, all defaults were
                // silently lost — causing build artifacts and dependencies to
                // leak into review context, scan walks, and resolver output.
                // Deduplicate to avoid redundant entries.
                for f in v {
                    if !config.ignore.files.contains(f) {
                        config.ignore.files.push(f.clone());
                    }
                }
            }
            if let Some(entries) = &ig.rules {
                // ignore.rules defaults to empty, so replacing is safe here.
                config.ignore.rules.clear();
                config.ignore.scoped.clear();
                for entry in entries {
                    match entry {
                        IgnoreRuleEntry::Plain(rule) => config.ignore.rules.push(rule.clone()),
                        IgnoreRuleEntry::Scoped(s) => config.ignore.scoped.push(s.clone()),
                    }
                }
            }
        }
        if let Some(h) = &self.hook {
            if let Some(v) = &h.mode {
                config.hook.mode.clone_from(v);
            }
            if let Some(v) = &h.min_severity {
                config.hook.min_severity.clone_from(v);
            }
            if let Some(v) = h.max_diff_size {
                config.hook.max_diff_size = v;
            }
            if let Some(v) = &h.on_violation {
                config.hook.on_violation.clone_from(v);
            }
            if let Some(v) = h.deterministic_fast_fail {
                config.hook.deterministic_fast_fail = v;
            }
        }
        if let Some(qg) = &self.quality_gate {
            config.quality_gate = qg.clone();
        }
        if let Some(o) = &self.output {
            if let Some(v) = &o.format {
                config.output.format.clone_from(v);
            }
            if let Some(v) = o.color {
                config.output.color = v;
            }
        }
        if let Some(r) = &self.review {
            if let Some(v) = &r.response_format {
                config.response_format.clone_from(v);
            }
            if let Some(v) = &r.system_prompt {
                config.review_system_prompt_override = Some(v.clone());
            }
            if let Some(v) = &r.system_prompt_file {
                config.review_system_prompt_file = Some(v.clone());
            }
            if let Some(sa) = &r.static_analysis {
                config.static_analysis.clone_from(sa);
            }
            if let Some(v) = r.sanitize_comments {
                config.sanitize_comments = v;
            }
            if let Some(cc) = &r.context_chain {
                config.context_chain.clone_from(cc);
            }
            if let Some(v) = &r.exclude {
                config.review.exclude.clone_from(v);
            }
            if let Some(v) = r.max_chunk_chars {
                config.review.max_chunk_chars = v;
            }
            if let Some(v) = r.fail_on_incomplete {
                config.review.fail_on_incomplete = v;
            }
            if let Some(v) = r.chunk_concurrency {
                config.review.chunk_concurrency = v;
            }
            if let Some(v) = r.test_tree_damping {
                config.review.test_tree_damping = v;
            }
        }
        if let Some(s) = &self.scan {
            if let Some(v) = &s.system_prompt {
                config.scan_system_prompt_override = Some(v.clone());
            }
            if let Some(v) = &s.system_prompt_file {
                config.scan_system_prompt_file = Some(v.clone());
            }
            if let Some(v) = s.keep_generated {
                config.scan_keep_generated = v;
            }
            if let Some(v) = s.block_on_partial {
                config.scan_block_on_partial = v;
            }
        }
        if let Some(llm) = &self.llm {
            if let Some(v) = llm.temperature {
                config.temperature = v;
            }
            if let Some(v) = llm.max_tokens {
                config.max_tokens = v;
            }
            if let Some(v) = llm.timeout {
                config.timeout = v;
            }
            if let Some(v) = llm.cache_ttl {
                config.cache_ttl = v;
            }
            if let Some(ref v) = llm.max_tokens_param {
                config.max_tokens_param = v.clone();
            }
            if let Some(ref v) = llm.reasoning_effort {
                config.reasoning_effort = Some(v.trim().to_string());
            }
        }
        if let Some(re) = &self.rules_engine {
            config.rules_config.enabled = re.enabled;
            config.rules_config.max_findings = re.max_findings;
            config.rules_config.include_tests = re.include_tests;
            config.rules_config.clone_hints = re.clone_hints;
            if !re.custom.is_empty() {
                config.rules_config.custom_rules = re.custom.clone();
            }
            if !re.index_skip_files.is_empty() {
                // Merge user-specified skip patterns with defaults.
                // Previously this used clone, which OVERWROTE the default
                // skip files (*.config.ts, *.config.js, etc.). When a user
                // set any custom skip file, all defaults were silently lost,
                // causing false positives on bundler/framework entry points.
                for f in &re.index_skip_files {
                    if !config.rules_config.index_skip_files.contains(f) {
                        config.rules_config.index_skip_files.push(f.clone());
                    }
                }
            }
        }
        if let Some(b) = &self.bundling {
            if let Some(v) = b.max_chars_per_group {
                config.bundling.max_chars_per_group = v;
            }
            if let Some(v) = b.max_files_per_group {
                config.bundling.max_files_per_group = v;
            }
            if let Some(v) = b.strategy {
                config.bundling.strategy = v;
            }
            if let Some(v) = b.coalesce_by_directory {
                config.bundling.coalesce_by_directory = v;
            }
            if let Some(v) = b.coalesce_by_language {
                config.bundling.coalesce_by_language = v;
            }
        }
        // Merge debt tracking config
        if let Some(debt) = &self.debt {
            config.debt.enabled = debt.enabled;
            if debt.history_dir.is_some() {
                config.debt.history_dir.clone_from(&debt.history_dir);
            }
            config.debt.retention_days = debt.retention_days;
            config.debt.max_stored_findings = debt.max_stored_findings;
        }
        // Resolve profile — load built-in or custom, merge into config
        if let Some(profile_ref) = &self.profile {
            match crate::engine::profiles::resolve_profile(profile_ref) {
                Ok(profile) => {
                    config.profile = Some(profile);
                }
                Err(e) => {
                    // Fail fast — invalid profile means review policy is broken.
                    // Better to error than silently run without the intended policy.
                    return Err(CoraError::ConfigParse(format!(
                        "invalid profile in config: {e}"
                    )));
                }
            }
        }
        // Merge analysis config
        if let Some(analysis) = &self.analysis {
            if !analysis.entry_point_patterns.is_empty() {
                config
                    .analysis
                    .entry_point_patterns
                    .clone_from(&analysis.entry_point_patterns);
            }
        }
        // Merge brain config (Brain Mode vector store / embedding backend).
        // Field-wise like the other sections: unset fields keep Config defaults.
        if let Some(brain) = &self.brain {
            if let Some(v) = &brain.vector_store {
                config.brain.vector_store.clone_from(v);
            }
            if let Some(v) = &brain.vector_bits {
                config.brain.vector_bits.clone_from(v);
            }
            if let Some(v) = &brain.embedding {
                config.brain.embedding = v.clone();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    // ─── Config::default() ───

    #[test]
    fn config_default_provider() {
        let cfg = Config::default();
        assert_eq!(cfg.provider.provider, "openai");
        assert_eq!(cfg.provider.model, "gpt-4o-mini");
        assert_eq!(cfg.provider.base_url, "https://api.openai.com/v1");
    }

    #[test]
    fn config_default_focus() {
        let cfg = Config::default();
        assert_eq!(
            cfg.focus,
            vec!["security", "performance", "bugs", "best_practice"]
        );
    }

    #[test]
    fn config_default_rules_empty() {
        let cfg = Config::default();
        assert!(cfg.rules.is_empty());
    }

    #[test]
    fn config_default_ignore_files() {
        let cfg = Config::default();
        assert!(cfg.ignore.files.contains(&"node_modules/**".to_string()));
        assert!(cfg.ignore.files.contains(&"dist/**".to_string()));
        assert!(cfg.ignore.files.contains(&"target/**".to_string()));
        assert!(cfg.ignore.files.contains(&".git/**".to_string()));
    }

    #[test]
    fn config_default_hook() {
        let cfg = Config::default();
        assert_eq!(cfg.hook.mode, "warn");
        assert_eq!(cfg.hook.min_severity, "major");
        assert_eq!(cfg.hook.max_diff_size, 5 * 1024 * 1024);
        assert_eq!(cfg.hook.on_violation, "warn");
    }

    #[test]
    fn config_default_output() {
        let cfg = Config::default();
        assert_eq!(cfg.output.format, "pretty");
        assert!(cfg.output.color);
    }

    // ─── CoraFile::merge_into ───

    #[test]
    fn merge_empty_cora_file_leaves_defaults() {
        let mut cfg = Config::default();
        let cora = CoraFile::default();
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.provider.provider, "openai");
        assert_eq!(cfg.provider.model, "gpt-4o-mini");
        assert_eq!(cfg.output.format, "pretty");
    }

    #[test]
    fn the_removed_vector_options_default_to_empty() {
        let cfg = Config::default();
        assert!(cfg.brain.vector_store.is_empty());
        assert!(cfg.brain.vector_bits.is_empty());
    }

    /// An old `.cora.yaml` that still sets the removed options keeps loading;
    /// the values are only kept so the session can warn about them.
    #[test]
    fn an_old_config_with_the_removed_vector_options_still_loads() {
        let mut cfg = Config::default();
        let cora = CoraFile::from_str(
            r"
brain:
  vector_store: vecq
  vector_bits: '6'
  embedding: auto
",
        )
        .unwrap();

        cora.merge_into(&mut cfg).unwrap();

        assert_eq!(cfg.brain.vector_store, "vecq");
        assert_eq!(cfg.brain.vector_bits, "6");
    }

    #[test]
    fn merge_provider_overrides() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            provider: Some(ProviderSection {
                provider: Some("anthropic".to_string()),
                model: Some("claude-3-haiku".to_string()),
                base_url: Some("https://api.anthropic.com/v1".to_string()),
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.provider.provider, "anthropic");
        assert_eq!(cfg.provider.model, "claude-3-haiku");
        assert_eq!(cfg.provider.base_url, "https://api.anthropic.com/v1");
    }

    #[test]
    fn merge_top_level_provider_shortcuts() {
        let mut cfg = Config::default();
        let cora = CoraFile::from_str(
            r"
provider: openai
model: glm-5.1
base_url: https://api.z.ai/api/coding/paas/v4
",
        )
        .unwrap();

        cora.merge_into(&mut cfg).unwrap();

        assert_eq!(cfg.provider.provider, "openai");
        assert_eq!(cfg.provider.model, "glm-5.1");
        assert_eq!(cfg.provider.base_url, "https://api.z.ai/api/coding/paas/v4");
    }

    #[test]
    fn merge_partial_provider() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            provider: Some(ProviderSection {
                provider: Some("ollama".to_string()),
                model: None,
                base_url: None,
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.provider.provider, "ollama");
        assert_eq!(cfg.provider.model, "llama3.1"); // resolved from ollama preset
        assert_eq!(cfg.provider.base_url, "http://localhost:11434/v1"); // resolved from ollama preset
    }

    #[test]
    fn merge_shortcut_provider_resolves_preset() {
        let mut cfg = Config::default();
        let cora = CoraFile::from_str(
            r"
provider: zai
",
        )
        .unwrap();

        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.provider.provider, "zai");
        assert_eq!(cfg.provider.model, "glm-5.1"); // resolved from zai preset
        assert_eq!(cfg.provider.base_url, "https://api.z.ai/api/coding/paas/v4"); // resolved from zai preset
    }

    #[test]
    fn merge_focus() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            focus: Some(vec!["security".to_string(), "bugs".to_string()]),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.focus, vec!["security", "bugs"]);
    }

    #[test]
    fn merge_rules() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            rules: Some(vec!["no unwrap".to_string()]),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.rules, vec!["no unwrap"]);
    }

    #[test]
    fn merge_ignore() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            ignore: Some(IgnoreSection {
                defaults: None,
                keep: None,
                files: Some(vec!["vendor/**".to_string()]),
                rules: Some(vec![IgnoreRuleEntry::Plain("skip-rule-1".to_string())]),
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        // User-specified ignore file should be present.
        assert!(
            cfg.ignore.files.contains(&"vendor/**".to_string()),
            "user ignore file should be merged in"
        );
        // Default ignore files must be preserved (not overwritten).
        assert!(
            cfg.ignore.files.contains(&"node_modules/**".to_string()),
            "default node_modules/** must be preserved"
        );
        assert!(
            cfg.ignore.files.contains(&"target/**".to_string()),
            "default target/** must be preserved"
        );
        assert!(
            cfg.ignore.files.contains(&"dist/**".to_string()),
            "default dist/** must be preserved"
        );
        assert!(
            cfg.ignore.files.contains(&".git/**".to_string()),
            "default .git/** must be preserved"
        );
        // ignore.rules defaults to empty, so clone is a full replacement.
        assert_eq!(cfg.ignore.rules, vec!["skip-rule-1"]);
    }

    /// Names that are still often a project's own code must never be built-in
    /// ignores: a pattern that hides real code is worse than noise (coveragepy's
    /// `coverage/` package is its whole source). `venv`, `build`, `out`, `bin`,
    /// `obj` and `packages` joined the list with #818; everything else stays out.
    #[test]
    fn built_in_ignores_never_name_directories_that_often_hold_real_code() {
        for pattern in BUILTIN_IGNORE {
            for risky in ["coverage", "src", "lib", "test", "docs", "scripts"] {
                assert!(
                    !pattern.split('/').any(|segment| segment == risky),
                    "built-in ignore `{pattern}` names `{risky}`, which is often real source"
                );
            }
            assert!(
                pattern.ends_with("/**") || pattern.starts_with("**/"),
                "`{pattern}` is neither a directory nor an any-depth file pattern"
            );
        }
    }

    /// A source path must never be swallowed by the #818 patterns: `gen/api.go`
    /// (no `.pb` suffix) and `docs/` (opt-in) stay visible.
    #[test]
    fn builtin_818_patterns_ignore_generated_vendored_and_build_paths() {
        let paths: Vec<String> = BUILTIN_IGNORE.iter().map(|s| (*s).to_string()).collect();
        let matcher = crate::engine::path_match::PathMatcher::new(&paths);
        for path in [
            // Generated code.
            "gen/api.pb.go",
            "internal/pb/hello_pb2.py",
            "proto/foo.pb.cc",
            "proto/foo.pb.h",
            "Ref/Model.g.cs",
            "web/app.generated.ts",
            "schema/user_pb.json",
            // Dart/Flutter (#833).
            ".dart_tool/package_config.json",
            "windows/flutter/ephemeral/inputs.json",
            ".flutter-plugins",
            ".flutter-plugins-dependencies",
            "lib/api.pb.dart",
            // Vendored and dependency trees.
            "third_party/grpc/vendor/x/y.go",
            "venv/lib/site.py",
            ".venv/lib/python3.12/site.py",
            "__pycache__/mod.cpython-312.pyc",
            "ios/Pods/Alamofire/Source.swift",
            "Carthage/Checkouts/Alamofire/Source.swift",
            "packages/app/lib/main.dart",
            ".gradle/8.0/checksums.lock",
            // Build outputs.
            "build/out.rs",
            "out/prod.js",
            "bin/app",
            "obj/Debug/app.cs",
            ".tox/py312/lib/site.py",
            "cora.egg-info/PKG-INFO",
        ] {
            assert!(
                matcher.is_match(path),
                "`{path}` must be ignored by default"
            );
        }
        for path in [
            "src/main.rs",
            "internal/service/user.go",
            "cmd/cora/main.go",
            "gen/api.go",
            "docs/guide.md",
        ] {
            assert!(
                !matcher.is_match(path),
                "`{path}` is real source and must not be ignored by default"
            );
        }
    }

    #[test]
    fn ignore_keep_removes_single_built_ins_and_defaults_false_removes_all() {
        let mut config = Config::default();
        assert!(config.ignore.files.contains(&"**/Cargo.lock".to_string()));
        let cora = CoraFile {
            ignore: Some(IgnoreSection {
                files: Some(vec!["mine/**".into()]),
                defaults: None,
                keep: Some(vec!["**/Cargo.lock".into(), "**/build/**".into()]),
                rules: None,
            }),
            ..Default::default()
        };
        cora.merge_into(&mut config).unwrap();
        assert!(!config.ignore.files.contains(&"**/Cargo.lock".to_string()));
        // A #818 built-in is un-ignored the same way: the repo keeps winning.
        assert!(!config.ignore.files.contains(&"**/build/**".to_string()));
        assert!(config.ignore.files.contains(&"**/out/**".to_string()));
        assert!(config.ignore.files.contains(&"**/yarn.lock".to_string()));
        assert!(config.ignore.files.contains(&"mine/**".to_string()));

        let mut config = Config::default();
        let cora = CoraFile {
            ignore: Some(IgnoreSection {
                files: Some(vec!["only/**".into()]),
                defaults: Some(false),
                keep: None,
                rules: None,
            }),
            ..Default::default()
        };
        cora.merge_into(&mut config).unwrap();
        assert_eq!(config.ignore.files, vec!["only/**".to_string()]);
        assert!(!config.ignore.defaults);
    }

    #[test]
    fn merge_ignore_files_dedup() {
        // User lists a pattern that's already a default — should not duplicate.
        let mut cfg = Config::default();
        let cora = CoraFile {
            ignore: Some(IgnoreSection {
                defaults: None,
                keep: None,
                files: Some(vec![
                    "node_modules/**".to_string(), // already a default
                    "my-vendor/**".to_string(),
                ]),
                rules: None,
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        let nm_count = cfg
            .ignore
            .files
            .iter()
            .filter(|f| *f == "node_modules/**")
            .count();
        assert_eq!(nm_count, 1, "duplicate entry should be deduplicated");
    }

    #[test]
    fn rules_engine_section_without_enabled_keeps_rules_on() {
        // #638: `rules_engine: { max_findings: 0 }` must not disable built-in rules.
        let cora: CoraFile = serde_yaml_ng::from_str("rules_engine:\n  max_findings: 0\n").unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert!(cfg.rules_config.enabled);
        assert_eq!(cfg.rules_config.max_findings, 0);
    }

    #[test]
    fn rules_engine_enabled_false_still_disables_and_round_trips() {
        let cora: CoraFile =
            serde_yaml_ng::from_str("rules_engine:\n  enabled: false\n  max_findings: 7\n")
                .unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert!(!cfg.rules_config.enabled);
        let out = serde_yaml_ng::to_string(&cora).unwrap();
        let again: CoraFile = serde_yaml_ng::from_str(&out).unwrap();
        assert!(
            !again.rules_engine.unwrap().enabled,
            "false must survive a round trip"
        );
    }

    #[test]
    fn merge_index_skip_files_preserves_defaults() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            rules_engine: Some(RulesSection {
                enabled: true,
                max_findings: 10,
                custom: Vec::new(),
                index_skip_files: vec!["my-generated/**".to_string()],
                include_tests: false,
                clone_hints: false,
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        // User pattern should be present.
        assert!(
            cfg.rules_config
                .index_skip_files
                .contains(&"my-generated/**".to_string()),
            "user skip pattern should be merged in"
        );
        // Default skip patterns must be preserved.
        assert!(
            cfg.rules_config
                .index_skip_files
                .iter()
                .any(|f| f == "*.config.ts"),
            "default *.config.ts must be preserved"
        );
        assert!(
            cfg.rules_config
                .index_skip_files
                .iter()
                .any(|f| f == "*.config.js"),
            "default *.config.js must be preserved"
        );
    }

    #[test]
    fn merge_hook() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            hook: Some(HookSection {
                mode: Some("block".to_string()),
                min_severity: Some("critical".to_string()),
                max_diff_size: Some(1024),
                on_violation: Some("disallow".to_string()),
                deterministic_fast_fail: Some(true),
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.hook.mode, "block");
        assert_eq!(cfg.hook.min_severity, "critical");
        assert_eq!(cfg.hook.max_diff_size, 1024);
        assert_eq!(cfg.hook.on_violation, "disallow");
        assert!(cfg.hook.deterministic_fast_fail);
    }

    #[test]
    fn deterministic_fast_fail_defaults_off_and_overlay_turns_it_on() {
        // Default: the intelligent review is never skipped (#812).
        assert!(!Config::default().hook.deterministic_fast_fail);
        // An absent key leaves the default; an explicit true turns it on.
        let mut cfg = Config::default();
        CoraFile::from_str("hook:\n  deterministic_fast_fail: true\n")
            .unwrap()
            .merge_into(&mut cfg)
            .unwrap();
        assert!(cfg.hook.deterministic_fast_fail);
        // An explicit false stays off.
        let mut cfg = Config::default();
        CoraFile::from_str("hook:\n  deterministic_fast_fail: false\n")
            .unwrap()
            .merge_into(&mut cfg)
            .unwrap();
        assert!(!cfg.hook.deterministic_fast_fail);
    }

    #[test]
    fn merge_output() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            output: Some(OutputSection {
                format: Some("json".to_string()),
                color: Some(false),
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.output.format, "json");
        assert!(!cfg.output.color);
    }

    // ─── CoraFile::from_str (YAML parsing) ───

    #[test]
    fn parse_cora_file_empty() {
        let cora = CoraFile::from_str("").unwrap();
        assert!(cora.provider.is_none());
        assert!(cora.focus.is_none());
    }

    #[test]
    fn parse_cora_file_full() {
        let yaml = r"
provider:
  provider: anthropic
  model: claude-3-haiku
  base_url: https://api.anthropic.com/v1
focus:
  - security
  - bugs
rules:
  - no unwrap
ignore:
  files:
    - vendor/**
hook:
  mode: block
  min_severity: critical
output:
  format: json
  color: false
";
        let cora = CoraFile::from_str(yaml).unwrap();
        assert_eq!(
            cora.provider.as_ref().unwrap().provider.as_deref(),
            Some("anthropic")
        );
        assert_eq!(cora.focus.as_ref().unwrap().len(), 2);
        assert_eq!(cora.rules.as_ref().unwrap().len(), 1);
        assert_eq!(
            cora.output.as_ref().unwrap().format.as_deref(),
            Some("json")
        );
        assert_eq!(cora.output.as_ref().unwrap().color, Some(false));
    }

    // ─── HookConfig::min_severity_level ───

    #[test]
    fn hook_min_severity_level() {
        let cfg = HookConfig {
            mode: "warn".to_string(),
            min_severity: "critical".to_string(),
            max_diff_size: 1024,
            on_violation: "warn".to_string(),
            deterministic_fast_fail: false,
        };
        assert_eq!(cfg.min_severity_level(), Severity::Critical);
    }

    #[test]
    fn hook_min_severity_level_unknown() {
        let cfg = HookConfig {
            mode: "warn".to_string(),
            min_severity: "whatever".to_string(),
            max_diff_size: 1024,
            on_violation: "warn".to_string(),
            deterministic_fast_fail: false,
        };
        assert_eq!(cfg.min_severity_level(), Severity::Info);
    }

    // ─── CoraFile serde round-trip ───

    #[test]
    fn cora_file_yaml_roundtrip() {
        let cora = CoraFile {
            provider: Some(ProviderSection {
                provider: Some("ollama".to_string()),
                model: Some("llama3".to_string()),
                base_url: Some("http://localhost:11434".to_string()),
            }),
            focus: Some(vec!["security".to_string()]),
            ..Default::default()
        };
        let yaml = serde_yaml_ng::to_string(&cora).unwrap();
        let back: CoraFile = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(
            back.provider.as_ref().unwrap().provider.as_deref(),
            Some("ollama")
        );
        assert_eq!(back.focus.as_ref().unwrap().len(), 1);
    }

    // ─── Config serde round-trip ───

    #[test]
    fn config_json_roundtrip() {
        let cfg = Config::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.provider.provider, cfg.provider.provider);
        assert_eq!(back.output.format, cfg.output.format);
    }

    // ─── Config::default() new fields ───

    #[test]
    fn config_default_response_format_none() {
        let cfg = Config::default();
        assert_eq!(cfg.response_format, "none");
    }

    #[test]
    fn config_default_system_prompt_overrides_none() {
        let cfg = Config::default();
        assert!(cfg.review_system_prompt_override.is_none());
        assert!(cfg.review_system_prompt_file.is_none());
        assert!(cfg.scan_system_prompt_override.is_none());
        assert!(cfg.scan_system_prompt_file.is_none());
    }

    // ─── ReviewSection parsing and merge ───

    #[test]
    fn parse_review_section_with_response_format() {
        let yaml = r"
review:
  response_format: json_object
";
        let cora = CoraFile::from_str(yaml).unwrap();
        assert_eq!(
            cora.review.as_ref().unwrap().response_format.as_deref(),
            Some("json_object")
        );
    }

    #[test]
    fn parse_review_section_with_system_prompt() {
        let yaml = r"
review:
  system_prompt: |
    You are a security-focused reviewer.
  system_prompt_file: .cora/prompts/review.md
";
        let cora = CoraFile::from_str(yaml).unwrap();
        assert_eq!(
            cora.review.as_ref().unwrap().system_prompt.as_deref(),
            Some("You are a security-focused reviewer.\n")
        );
        assert_eq!(
            cora.review.as_ref().unwrap().system_prompt_file.as_deref(),
            Some(".cora/prompts/review.md")
        );
    }

    #[test]
    fn merge_review_response_format() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            review: Some(ReviewSection {
                response_format: Some("json_object".to_string()),
                system_prompt: None,
                system_prompt_file: None,
                static_analysis: None,
                sanitize_comments: None,
                context_chain: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.response_format, "json_object");
    }

    #[test]
    fn merge_review_system_prompt() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            review: Some(ReviewSection {
                response_format: None,
                system_prompt: Some("Custom prompt here.".to_string()),
                system_prompt_file: None,
                static_analysis: None,
                sanitize_comments: None,
                context_chain: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(
            cfg.review_system_prompt_override.as_deref(),
            Some("Custom prompt here.")
        );
    }

    #[test]
    fn merge_review_system_prompt_file() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            review: Some(ReviewSection {
                response_format: None,
                system_prompt: None,
                system_prompt_file: Some("prompts/review.md".to_string()),
                static_analysis: None,
                sanitize_comments: None,
                context_chain: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(
            cfg.review_system_prompt_file.as_deref(),
            Some("prompts/review.md")
        );
    }

    // ─── ScanSection parsing and merge ───

    #[test]
    fn parse_scan_section_with_system_prompt() {
        let yaml = r"
scan:
  system_prompt: |
    You are a performance-focused scanner.
";
        let cora = CoraFile::from_str(yaml).unwrap();
        assert_eq!(
            cora.scan.as_ref().unwrap().system_prompt.as_deref(),
            Some("You are a performance-focused scanner.\n")
        );
    }

    #[test]
    fn merge_scan_system_prompt() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            scan: Some(ScanSection {
                system_prompt: Some("Performance only.".to_string()),
                system_prompt_file: None,
                keep_generated: None,
                block_on_partial: None,
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(
            cfg.scan_system_prompt_override.as_deref(),
            Some("Performance only.")
        );
    }

    // ─── #856: scan.keep_generated / scan.block_on_partial ───

    #[test]
    fn scan_generated_defaults_are_off() {
        let cfg = Config::default();
        assert!(!cfg.scan_keep_generated, "suppression is on by default");
        assert!(
            !cfg.scan_block_on_partial,
            "partial coverage stays null by default"
        );
    }

    #[test]
    fn parse_and_merge_scan_generated_knobs() {
        let yaml = "scan:\n  keep_generated: true\n  block_on_partial: true\n";
        let cora = CoraFile::from_str(yaml).unwrap();
        let scan = cora.scan.as_ref().unwrap();
        assert_eq!(
            (scan.keep_generated, scan.block_on_partial),
            (Some(true), Some(true))
        );
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert!(cfg.scan_keep_generated && cfg.scan_block_on_partial);
    }

    #[test]
    fn scan_section_defaults_keep_the_knobs_unset() {
        let scan: ScanSection = serde_yaml_ng::from_str("system_prompt: x\n").unwrap();
        assert!(scan.keep_generated.is_none() && scan.block_on_partial.is_none());
    }

    // ─── Full .cora.yaml with review and scan sections ───

    #[test]
    fn parse_cora_file_with_review_and_scan() {
        let yaml = r"
review:
  response_format: json_object
  system_prompt: |
    Security only.
scan:
  system_prompt: |
    Performance only.
  system_prompt_file: scan.md
";
        let cora = CoraFile::from_str(yaml).unwrap();
        let review = cora.review.unwrap();
        assert_eq!(review.response_format.as_deref(), Some("json_object"));
        assert_eq!(review.system_prompt.as_deref(), Some("Security only.\n"));
        let scan = cora.scan.unwrap();
        assert_eq!(scan.system_prompt.as_deref(), Some("Performance only.\n"));
        assert_eq!(scan.system_prompt_file.as_deref(), Some("scan.md"));
    }

    // ─── LLM section parsing and merge ───

    #[test]
    fn config_default_temperature_is_zero() {
        let cfg = Config::default();
        assert_eq!(cfg.temperature, 0.0);
    }

    #[test]
    fn config_default_max_tokens() {
        let cfg = Config::default();
        assert_eq!(cfg.max_tokens, 8192);
    }

    #[test]
    fn config_default_timeout() {
        let cfg = Config::default();
        assert_eq!(cfg.timeout, 600);
    }

    #[test]
    fn config_default_cache_ttl() {
        let cfg = Config::default();
        assert_eq!(cfg.cache_ttl, 1440);
    }

    #[test]
    fn parse_llm_section() {
        let yaml = r"
llm:
  temperature: 0.5
  max_tokens: 8192
  timeout: 60
  cache_ttl: 720
";
        let cora = CoraFile::from_str(yaml).unwrap();
        let llm = cora.llm.unwrap();
        assert_eq!(llm.temperature, Some(0.5));
        assert_eq!(llm.max_tokens, Some(8192));
        assert_eq!(llm.timeout, Some(60));
        assert_eq!(llm.cache_ttl, Some(720));
    }

    #[test]
    fn parse_llm_section_partial() {
        let yaml = r"
llm:
  temperature: 0.3
";
        let cora = CoraFile::from_str(yaml).unwrap();
        let llm = cora.llm.unwrap();
        assert_eq!(llm.temperature, Some(0.3));
        assert_eq!(llm.max_tokens, None);
        assert_eq!(llm.timeout, None);
        assert_eq!(llm.cache_ttl, None);
    }

    #[test]
    fn merge_llm_temperature() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            llm: Some(LlmSection {
                temperature: Some(0.7),
                max_tokens: None,
                max_tokens_param: None,
                timeout: None,
                cache_ttl: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.temperature, 0.7);
        // Other LLM fields should remain at defaults
        assert_eq!(cfg.max_tokens, 8192);
        assert_eq!(cfg.timeout, 600);
        assert_eq!(cfg.cache_ttl, 1440);
    }

    #[test]
    fn merge_llm_max_tokens() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            llm: Some(LlmSection {
                temperature: None,
                max_tokens: Some(2048),
                max_tokens_param: None,
                timeout: None,
                cache_ttl: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.max_tokens, 2048);
    }

    #[test]
    fn merge_llm_timeout() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            llm: Some(LlmSection {
                temperature: None,
                max_tokens: None,
                max_tokens_param: None,
                timeout: Some(300),
                cache_ttl: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.timeout, 300);
    }

    #[test]
    fn merge_llm_all_fields() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            llm: Some(LlmSection {
                temperature: Some(1.0),
                max_tokens: Some(16384),
                max_tokens_param: None,
                timeout: Some(240),
                cache_ttl: Some(2880),
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.temperature, 1.0);
        assert_eq!(cfg.max_tokens, 16384);
        assert_eq!(cfg.timeout, 240);
        assert_eq!(cfg.cache_ttl, 2880);
    }

    // ─── Config error on malformed YAML ───

    #[test]
    fn cora_file_malformed_yaml_returns_error() {
        let yaml = r"
provider:
  provider: openai
  model: gpt-4
  this is not valid yaml: [
";
        let result = CoraFile::from_str(yaml);
        assert!(result.is_err(), "malformed YAML should return an error");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("config parse error"),
            "error message should mention parse failure: {err}"
        );
    }

    #[test]
    fn cora_file_empty_yaml_is_ok() {
        let cora = CoraFile::from_str("").unwrap();
        assert!(cora.llm.is_none());
        assert!(cora.provider.is_none());
    }

    #[test]
    fn cora_file_yaml_roundtrip_with_llm() {
        let cora = CoraFile {
            llm: Some(LlmSection {
                temperature: Some(0.5),
                max_tokens: Some(8192),
                max_tokens_param: None,
                timeout: Some(60),
                cache_ttl: None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let yaml = serde_yaml_ng::to_string(&cora).unwrap();
        let back: CoraFile = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back.llm.as_ref().unwrap().temperature, Some(0.5));
        assert_eq!(back.llm.as_ref().unwrap().max_tokens, Some(8192));
    }

    // ─── BundlingSection parsing and merge ───

    #[test]
    fn config_default_bundling() {
        let cfg = Config::default();
        assert_eq!(cfg.bundling.max_chars_per_group, 60_000);
        assert_eq!(cfg.bundling.max_files_per_group, 20);
        assert_eq!(
            cfg.bundling.strategy,
            crate::engine::bundling::GroupingStrategy::Smart
        );
        assert!(cfg.bundling.coalesce_by_directory);
        assert!(cfg.bundling.coalesce_by_language);
    }

    #[test]
    fn parse_bundling_section_full() {
        let yaml = r"
bundling:
  max_chars_per_group: 30000
  max_files_per_group: 10
  strategy: flat
  coalesce_by_directory: false
  coalesce_by_language: false
";
        let cora = CoraFile::from_str(yaml).unwrap();
        let b = cora.bundling.unwrap();
        assert_eq!(b.max_chars_per_group, Some(30_000));
        assert_eq!(b.max_files_per_group, Some(10));
        assert_eq!(
            b.strategy,
            Some(crate::engine::bundling::GroupingStrategy::Flat)
        );
        assert_eq!(b.coalesce_by_directory, Some(false));
        assert_eq!(b.coalesce_by_language, Some(false));
    }

    #[test]
    fn parse_bundling_section_partial() {
        let yaml = r"
bundling:
  max_chars_per_group: 40000
  strategy: flat
";
        let cora = CoraFile::from_str(yaml).unwrap();
        let b = cora.bundling.unwrap();
        assert_eq!(b.max_chars_per_group, Some(40_000));
        assert_eq!(b.max_files_per_group, None);
        assert_eq!(
            b.strategy,
            Some(crate::engine::bundling::GroupingStrategy::Flat)
        );
        assert_eq!(b.coalesce_by_directory, None);
        assert_eq!(b.coalesce_by_language, None);
    }

    #[test]
    fn merge_bundling_all_fields() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            bundling: Some(BundlingSection {
                max_chars_per_group: Some(30_000),
                max_files_per_group: Some(10),
                strategy: Some(crate::engine::bundling::GroupingStrategy::Flat),
                coalesce_by_directory: Some(false),
                coalesce_by_language: Some(false),
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.bundling.max_chars_per_group, 30_000);
        assert_eq!(cfg.bundling.max_files_per_group, 10);
        assert_eq!(
            cfg.bundling.strategy,
            crate::engine::bundling::GroupingStrategy::Flat
        );
        assert!(!cfg.bundling.coalesce_by_directory);
        assert!(!cfg.bundling.coalesce_by_language);
    }

    #[test]
    fn merge_bundling_partial() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            bundling: Some(BundlingSection {
                max_chars_per_group: Some(40_000),
                max_files_per_group: None,
                strategy: None,
                coalesce_by_directory: None,
                coalesce_by_language: Some(false),
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.bundling.max_chars_per_group, 40_000);
        assert_eq!(cfg.bundling.max_files_per_group, 20); // default unchanged
        assert_eq!(
            cfg.bundling.strategy,
            crate::engine::bundling::GroupingStrategy::Smart
        ); // default unchanged
        assert!(cfg.bundling.coalesce_by_directory); // default unchanged
        assert!(!cfg.bundling.coalesce_by_language);
    }

    #[test]
    fn merge_bundling_absent_leaves_defaults() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.bundling.max_chars_per_group, 60_000);
        assert_eq!(cfg.bundling.max_files_per_group, 20);
    }

    #[test]
    fn bundling_section_yaml_roundtrip() {
        let section = BundlingSection {
            max_chars_per_group: Some(50_000),
            max_files_per_group: Some(15),
            strategy: Some(crate::engine::bundling::GroupingStrategy::Smart),
            coalesce_by_directory: Some(true),
            coalesce_by_language: Some(false),
        };
        let yaml = serde_yaml_ng::to_string(&section).unwrap();
        let back: BundlingSection = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back.max_chars_per_group, Some(50_000));
        assert_eq!(back.max_files_per_group, Some(15));
        assert_eq!(
            back.strategy,
            Some(crate::engine::bundling::GroupingStrategy::Smart)
        );
    }

    // ─── max_tokens_param ───

    #[test]
    fn config_default_max_tokens_param() {
        let cfg = Config::default();
        assert_eq!(cfg.max_tokens_param, "auto");
    }

    #[test]
    fn merge_llm_max_tokens_param_explicit() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            llm: Some(LlmSection {
                max_tokens_param: Some("max_output_tokens".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.max_tokens_param, "max_output_tokens");
    }

    #[test]
    fn merge_llm_max_tokens_param_absent_leaves_default() {
        let mut cfg = Config::default();
        let cora = CoraFile {
            llm: Some(LlmSection {
                temperature: Some(0.5),
                ..Default::default()
            }),
            ..Default::default()
        };
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.max_tokens_param, "auto");
    }

    #[test]
    fn llm_section_yaml_roundtrip_with_max_tokens_param() {
        let section = LlmSection {
            temperature: Some(0.7),
            max_tokens: Some(8192),
            max_tokens_param: Some("max_output_tokens".to_string()),
            timeout: Some(300),
            cache_ttl: Some(60),
            ..Default::default()
        };
        let yaml = serde_yaml_ng::to_string(&section).unwrap();
        let back: LlmSection = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back.max_tokens_param, Some("max_output_tokens".to_string()));
        assert_eq!(back.max_tokens, Some(8192));
    }

    // ─── #94: Config::validate ───

    #[test]
    fn validate_accepts_default_config() {
        assert!(Config::default().validate().is_ok());
    }

    #[test]
    fn validate_rejects_out_of_range_temperature() {
        let cfg = Config {
            temperature: 5.0,
            ..Default::default()
        };
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("temperature"), "err: {err}");
    }

    #[test]
    fn validate_rejects_invalid_output_format() {
        let mut cfg = Config::default();
        cfg.output.format = "prety".to_string(); // typo
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("output.format"), "err: {err}");
    }

    #[test]
    fn validate_rejects_invalid_max_tokens_param() {
        let cfg = Config {
            max_tokens_param: "tokens".to_string(),
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_invalid_base_url() {
        let mut cfg = Config::default();
        cfg.provider.base_url = "api.openai.com".to_string(); // missing scheme
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("base_url"), "err: {err}");
    }

    #[test]
    fn base_url_requires_https_except_loopback() {
        for ok in [
            "",
            "https://api.openai.com/v1",
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080",
            "http://[::1]:8080/v1",
        ] {
            assert!(check_base_url(ok).is_ok(), "should accept {ok}");
        }
        for bad in [
            "http://evil.example.com/v1",
            "http://localhost@evil.example.com/v1",
            "http://localhost.evil.example.com",
            "ws://localhost:1",
            "unix:/tmp/x.sock",
            "api.openai.com",
        ] {
            assert!(check_base_url(bad).is_err(), "should reject {bad}");
        }
        let mut cfg = Config::default();
        cfg.provider.base_url = "http://evil.example.com/v1".to_string();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_aggregates_multiple_errors() {
        let cfg = Config {
            temperature: 9.0,
            timeout: 0,
            ..Default::default()
        };
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("temperature"), "err: {err}");
        assert!(err.contains("timeout"), "err: {err}");
    }

    // ─── #80: deny_unknown_fields ───

    #[test]
    fn deny_unknown_fields_rejects_top_level_typo() {
        let yaml = "\nquailty_gate:\n  enabled: true\n";
        let result = CoraFile::from_str(yaml);
        assert!(result.is_err(), "misspelled top-level key must be rejected");
    }

    #[test]
    fn deny_unknown_fields_rejects_section_typo() {
        let yaml = "\nllm:\n  temprature: 0.5\n";
        let result = CoraFile::from_str(yaml);
        assert!(result.is_err(), "misspelled section key must be rejected");
    }

    #[test]
    fn deny_unknown_fields_allows_valid_keys() {
        let yaml = "\nllm:\n  temperature: 0.5\n  max_tokens: 8192\n";
        assert!(CoraFile::from_str(yaml).is_ok());
    }

    #[test]
    fn ignore_rules_accept_strings_and_scoped_objects() {
        let yaml = r#"
ignore:
  rules:
    - "Hardcoded password or secret"
    - rule: bug-println
      files: ["crates/cli/**", "evals/**"]
    - rule: bug-expect
      files: ["**/subprocess.rs"]
      reason: "expects state a local invariant"
"#;
        let cora: CoraFile = serde_yaml_ng::from_str(yaml).unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.ignore.rules, vec!["Hardcoded password or secret"]);
        assert_eq!(cfg.ignore.scoped.len(), 2);
        assert_eq!(cfg.ignore.scoped[0].rule, "bug-println");
        assert_eq!(
            cfg.ignore.scoped[0].files,
            vec!["crates/cli/**", "evals/**"]
        );
        assert_eq!(
            cfg.ignore.scoped[1].reason.as_deref(),
            Some("expects state a local invariant")
        );
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_scoped_ignore_without_files_is_a_config_error() {
        let mut cfg = Config::default();
        cfg.ignore.scoped.push(ScopedIgnore {
            rule: "bug-println".into(),
            files: vec![],
            reason: None,
        });
        let err = cfg.validate().unwrap_err().to_string();
        assert!(
            err.contains("bug-println") && err.contains("files is empty"),
            "{err}"
        );
    }

    // ─── #720: review.* large-diff settings ───

    #[test]
    fn review_defaults_chunk_and_fail_closed() {
        let cfg = Config::default();
        assert_eq!(cfg.review.max_chunk_chars, DEFAULT_MAX_CHUNK_CHARS);
        assert!(cfg.review.fail_on_incomplete);
        assert!(cfg.review.exclude.is_empty());
    }

    #[test]
    fn review_section_merges_into_config() {
        let cora: CoraFile = serde_yaml_ng::from_str(
            "review:\n  exclude: [\"CHANGELOG.md\", \"docs/**\"]\n  max_chunk_chars: 20000\n  fail_on_incomplete: false\n",
        )
        .unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.review.exclude, vec!["CHANGELOG.md", "docs/**"]);
        assert_eq!(cfg.review.max_chunk_chars, 20_000);
        assert!(!cfg.review.fail_on_incomplete);
    }

    #[test]
    fn validate_rejects_tiny_chunk_budget() {
        let mut cfg = Config::default();
        cfg.review.max_chunk_chars = 10;
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("review.max_chunk_chars"), "err: {err}");
    }

    // ─── #811: review.chunk_concurrency ───

    #[test]
    fn chunk_concurrency_defaults_to_sequential() {
        let cfg = Config::default();
        assert_eq!(cfg.review.chunk_concurrency, DEFAULT_CHUNK_CONCURRENCY);
        assert_eq!(cfg.review.chunk_concurrency, 1);
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn chunk_concurrency_merges_from_yaml() {
        let cora: CoraFile = serde_yaml_ng::from_str("review:\n  chunk_concurrency: 4\n").unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.review.chunk_concurrency, 4);
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn validate_rejects_chunk_concurrency_outside_1_to_4() {
        for bad in [0usize, 5, 100] {
            let mut cfg = Config::default();
            cfg.review.chunk_concurrency = bad;
            let err = cfg.validate().unwrap_err().to_string();
            assert!(err.contains("review.chunk_concurrency"), "{bad}: {err}");
        }
        for good in [1usize, 2, 3, 4] {
            let mut cfg = Config::default();
            cfg.review.chunk_concurrency = good;
            assert!(cfg.validate().is_ok(), "{good}");
        }
    }

    // ─── #829: review.test_tree_damping ───

    #[test]
    fn test_tree_damping_defaults_on_and_opts_out() {
        assert!(Config::default().review.test_tree_damping);
        let cora: CoraFile =
            serde_yaml_ng::from_str("review:\n  test_tree_damping: false\n").unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert!(!cfg.review.test_tree_damping);
        let cora: CoraFile =
            serde_yaml_ng::from_str("review:\n  test_tree_damping: true\n").unwrap();
        let mut cfg = Config::default();
        cora.merge_into(&mut cfg).unwrap();
        assert!(cfg.review.test_tree_damping);
    }

    // ─── #718: llm.reasoning_effort ───

    #[test]
    fn reasoning_effort_merges_and_validates() {
        let cora: CoraFile = serde_yaml_ng::from_str("llm:\n  reasoning_effort: low\n").unwrap();
        let mut cfg = Config::default();
        assert!(cfg.reasoning_effort.is_none());
        cora.merge_into(&mut cfg).unwrap();
        assert_eq!(cfg.reasoning_effort.as_deref(), Some("low"));
        assert!(cfg.validate().is_ok());
        cfg.reasoning_effort = Some("very low".into());
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("llm.reasoning_effort"), "err: {err}");
    }
}
