//! Clap command-line definitions: `Cli`, `Command` and every per-command args struct.
//! Split out of `main.rs` (#848); dispatch stays in `main.rs`.

use clap::{Parser, Subcommand};

use crate::commands::findings::FindingsAction;
use crate::index::queries::DEFAULT_AFFECTED_DEPTH;

/// Cora — AI Code Review CLI with BYOK (Bring Your Own Key)
///
/// Review diffs and scan projects using any OpenAI-compatible LLM.
/// Configure via .cora.yaml, CLI flags, or environment variables.
///
/// No API key? `cora review --no-llm` / `cora scan --no-llm` run the
/// deterministic checks only, and an AI coding agent can do the AI review
/// itself through the MCP server (`cora mcp`, see `cora mcp --help`).
#[derive(Parser, Debug)]
#[clap(
    name = "cora",
    version,
    about = "CLI-first AI code review — BYOK, diff/scan/branch, pre-commit hooks",
    long_version = concat!(env!("CARGO_PKG_VERSION"), "\n", env!("CARGO_PKG_REPOSITORY"))
)]
pub struct Cli {
    /// Global options
    #[command(flatten)]
    pub global: GlobalOptions,

    /// Subcommand
    #[command(subcommand)]
    pub command: Command,
}

#[derive(clap::Args, Debug, Clone)]
pub struct GlobalOptions {
    /// Path to config file (default: auto-discover .cora.yaml)
    #[clap(long, global = true, env = "CORA_CONFIG")]
    pub config: Option<String>,

    /// Output format of `review` and `scan`: pretty, json, compact, sarif.
    /// For commands that have `--json`, `json` means the same as `--json`.
    #[clap(long, global = true, value_parser = ["pretty", "json", "compact", "sarif"], env = "CORA_FORMAT")]
    pub format: Option<String>,

    /// Disable colored output
    #[clap(long, global = true, env = "CORA_NO_COLOR")]
    pub no_color: bool,

    /// LLM provider name (e.g. openai, anthropic, ollama)
    #[clap(long, global = true, env = "CORA_PROVIDER", hide_env_values = true)]
    pub provider: Option<String>,

    /// LLM model name (e.g. gpt-4o-mini, claude-3-haiku)
    #[clap(long, global = true, env = "CORA_MODEL", hide_env_values = true)]
    pub model: Option<String>,

    /// API base URL
    #[clap(long, global = true, env = "CORA_BASE_URL", hide_env_values = true)]
    pub base_url: Option<String>,

    /// API key (or set `CORA_API_KEY` env var for CI, or use `cora auth login`)
    #[clap(long, global = true, env = "CORA_API_KEY", hide_env_values = true)]
    pub api_key: Option<String>,

    /// Enable verbose logging
    #[clap(long, global = true)]
    pub verbose: bool,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Build or update the symbol index for code intelligence
    Index {
        /// Show index statistics instead of building
        #[clap(long)]
        stats: bool,

        /// Prune deleted files from index
        #[clap(long)]
        prune: bool,

        /// Rebuild index from scratch (drop existing)
        #[clap(long)]
        rebuild: bool,

        /// Watch for file changes and auto-update index
        #[clap(long)]
        watch: bool,

        /// Verbose output
        #[clap(long, short)]
        verbose: bool,
    },

    /// Search the symbol index for code intelligence
    Explore {
        /// Search query (symbol name or keyword)
        query: Option<String>,

        /// Filter by symbol kind (function, struct, enum, trait, etc.)
        #[clap(long)]
        kind: Option<String>,

        /// Filter by file path prefix
        #[clap(long)]
        file: Option<String>,

        /// Filter by language
        #[clap(long)]
        language: Option<String>,

        /// Maximum results
        #[clap(long, default_value = "50")]
        limit: usize,

        /// Also match words in signatures / doc text (default: symbol names only)
        #[clap(long)]
        docs: bool,

        /// Do not add meaning-based matches to a multi-word query
        #[clap(long)]
        no_semantic: bool,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Find all callers of a symbol (who calls this?)
    Callers {
        /// Symbol to search for: `name`, `Type::name` or a type name
        symbol: String,

        /// Maximum results
        #[clap(long, default_value = "50")]
        limit: usize,

        /// Leave out ambiguous calls (receiver type unknown) for a
        /// `Type::name` query
        #[clap(long)]
        strict: bool,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Analyze the impact of changing a symbol (what breaks?)
    Impact {
        /// Symbol name to analyze
        symbol: String,

        /// Traversal depth (how many levels up the call graph)
        #[clap(long, default_value = "3")]
        depth: u32,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Trace execution paths through the codebase
    Trace {
        /// Symbol to start tracing from: `name` or `Type::name`
        symbol: String,

        /// Trace direction: outgoing (callees) or incoming (callers)
        #[clap(long, value_parser = ["outgoing", "incoming"], default_value = "outgoing")]
        direction: String,

        /// Traversal depth (max hops)
        #[clap(long, default_value = "3")]
        depth: u32,

        /// Leave out ambiguous calls (receiver or caller type unknown) once a
        /// node has a known type
        #[clap(long)]
        strict: bool,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Show architecture overview (crates, modules, calls between them)
    Arch {
        /// Module path components shown per module (e.g. 2 -> index::graph)
        #[clap(long, default_value = "2")]
        depth: usize,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Hybrid search: FTS5 + vector + graph → RRF fusion
    Brain {
        /// Search query
        query: Vec<String>,

        /// Maximum results (default: 20)
        #[clap(long, default_value = "20")]
        limit: usize,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Search raw file contents (grep-style): literal strings, config keys,
    /// TODOs. Prints `file:line:text` per hit; exits 1 when nothing matches.
    Grep {
        /// Pattern to search for (literal text unless --regex)
        pattern: String,

        /// Interpret the pattern as a regular expression
        #[clap(long)]
        regex: bool,

        /// Match case-insensitively
        #[clap(short = 'i', long)]
        ignore_case: bool,

        /// Only search files matching this glob (repeatable)
        #[clap(long = "glob")]
        glob: Vec<String>,

        /// Stop after this many matches
        #[clap(long, default_value = "200")]
        max_results: usize,
    },

    /// Find tests affected by changed files
    Affected {
        /// Changed files (space-separated). If empty, reads from git diff.
        files: Vec<String>,

        /// Read changed files from stdin (pipe from git diff --name-only)
        #[clap(long)]
        stdin: bool,

        /// Test file glob pattern (default: *test*, *spec*)
        #[clap(long)]
        filter: Option<String>,

        /// Max call-graph hops from a changed symbol to a test
        #[clap(long, default_value_t = DEFAULT_AFFECTED_DEPTH)]
        depth: u32,

        /// Max test files to print (the JSON output is never truncated)
        #[clap(long, default_value = "50")]
        limit: usize,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Review staged changes, generate commit message, and commit
    Commit {
        /// YOLO mode — auto-commit without prompts
        #[clap(long)]
        yolo: bool,

        /// Commit even if the review blocks the commit or the model review failed
        #[clap(long)]
        force: bool,

        /// Skip review, only generate commit message
        #[clap(long)]
        no_review: bool,

        /// Always open editor to edit message
        #[clap(long)]
        edit: bool,

        /// Stream LLM response in real-time
        #[clap(long)]
        stream: bool,

        /// Suppress all output except the result
        #[clap(long, short)]
        quiet: bool,
    },

    /// Review a git diff (staged, unpushed, or branch)
    ///
    /// Needs an LLM (BYOK). Without an API key, or with --no-llm, only the
    /// deterministic checks run. To review with your AI coding agent instead
    /// (no key in cora), see `cora mcp --help`.
    Review {
        /// Review staged changes (git diff --cached)
        #[clap(long)]
        staged: bool,

        /// Review unpushed changes (HEAD vs @{u})
        #[clap(long)]
        unpushed: bool,

        /// Review changes vs a base branch
        #[clap(long)]
        base: Option<String>,

        /// Review changes from a git commit ref (e.g. HEAD, HEAD~3..HEAD, abc123)
        #[clap(long)]
        commit: Option<String>,

        /// Read diff from a file instead of git
        #[clap(long)]
        diff_file: Option<String>,

        /// Review unstaged changes (working tree)
        #[clap(long)]
        unstaged: bool,

        /// Override max diff size in chars (default: 50000 from config)
        #[clap(long, name = "CHARS")]
        max_diff_size: Option<usize>,

        /// Stream LLM response tokens in real-time
        #[clap(long)]
        stream: bool,

        /// Disable auto-chunking for large diffs (auto-chunk is enabled by default)
        #[clap(long)]
        no_auto_chunk: bool,

        /// Output structured NDJSON progress events to stderr
        #[clap(long)]
        progress: bool,

        /// Suppress all output except the formatted review result
        #[clap(long, short)]
        quiet: bool,

        /// Write formatted output to a file instead of stdout
        #[clap(long, value_name = "PATH")]
        output_file: Option<String>,

        /// Filter results by minimum severity (info, minor, major, critical)
        #[clap(long, value_parser = ["info", "minor", "major", "critical"])]
        severity: Option<String>,

        /// Disable review caching
        #[clap(long)]
        no_cache: bool,

        /// CI mode: skip diff size limit, exit 2 if any findings
        #[clap(long)]
        ci: bool,

        /// Upload SARIF output to GitHub Code Scanning after review
        /// (implies --format sarif)
        #[clap(long)]
        upload: bool,

        /// GitHub repository for upload (default: from git remote origin)
        #[clap(long, env = "GITHUB_REPOSITORY")]
        repo: Option<String>,

        /// GitHub ref for upload (default: current branch)
        #[clap(long, env = "GITHUB_REF")]
        ref_name: Option<String>,

        /// Commit that was analysed, as a full SHA (default: HEAD)
        #[clap(long, env = "GITHUB_SHA")]
        commit_sha: Option<String>,

        /// GitHub token for upload (default: `GITHUB_TOKEN` env var)
        #[clap(long, env = "GITHUB_TOKEN", hide_env_values = true)]
        token: Option<String>,

        /// Recall project patterns from Uteke before review (requires `uteke` CLI)
        #[clap(long)]
        memory: bool,

        /// Save review findings to Uteke after review (implies --memory)
        #[clap(long)]
        learn: bool,

        /// Deterministic checks only: never call an LLM (also the automatic
        /// behavior when no API key is configured)
        #[clap(long)]
        no_llm: bool,
    },

    /// Scan a project directory for issues
    ///
    /// Needs an LLM (BYOK). Without an API key, or with --no-llm, only the
    /// deterministic checks run. To scan with your AI coding agent instead
    /// (no key in cora), see `cora mcp --help`.
    Scan {
        /// Root directory to scan (default: current directory)
        #[clap(long)]
        path: Option<String>,

        /// Include glob patterns (e.g. "src/**/*.rs")
        #[clap(long)]
        include: Vec<String>,

        /// Exclude glob patterns (e.g. "vendor/**")
        #[clap(long)]
        exclude: Vec<String>,

        /// Additional file extensions to scan
        #[clap(long)]
        extensions: Vec<String>,

        /// Only scan files changed since last scan (records are in the data directory)
        #[clap(long)]
        incremental: bool,

        /// Focus areas for review (overrides config)
        #[clap(long)]
        focus: Vec<String>,

        /// Maximum files per LLM batch (default: 20). Lower this to work around
        /// provider token limits or rate-limit errors on large scans.
        #[clap(long, value_name = "N", default_value_t = 20)]
        batch_files: usize,

        /// Abort the entire scan when a batch fails to parse instead of
        /// skipping it, continuing, and exiting 1 at the end (the default).
        #[clap(long)]
        no_continue_on_batch_error: bool,

        /// Hide findings below this severity in the output and the summary
        /// count (blocking is still decided by `hook.min_severity`)
        #[clap(long, value_name = "LEVEL", value_parser = ["info", "minor", "major", "critical"])]
        min_severity: Option<String>,

        /// Deterministic checks only: never call an LLM (also the automatic
        /// behavior when no API key is configured). Also `--rules-only`.
        #[clap(long, visible_alias = "rules-only")]
        no_llm: bool,
    },

    /// Manage quality profiles (preset rule sets)
    Profile {
        #[command(subcommand)]
        action: ProfileAction,
    },

    /// Upload a SARIF file to GitHub Code Scanning
    UploadSarif {
        /// Path to SARIF file to upload (default: reads from stdin)
        file: Option<String>,

        /// GitHub repository (default: from git remote origin)
        #[clap(long, env = "GITHUB_REPOSITORY")]
        repo: Option<String>,

        /// GitHub ref (default: current branch)
        #[clap(long, env = "GITHUB_REF")]
        ref_name: Option<String>,

        /// Commit that was analysed, as a full SHA (default: HEAD)
        #[clap(long, env = "GITHUB_SHA")]
        commit_sha: Option<String>,

        /// GitHub token (default: `GITHUB_TOKEN` env var)
        #[clap(long, env = "GITHUB_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },

    /// Create a .cora.yaml config file and install pre-commit hook
    Init {
        /// Overwrite existing config file
        #[clap(long)]
        force: bool,

        /// Skip pre-commit hook installation
        #[clap(long)]
        no_hook: bool,
    },

    /// Manage pre-commit git hooks
    Hook {
        #[command(subcommand)]
        action: HookAction,
    },

    /// Manage API key authentication
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },

    /// View or set configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// List detected/available LLM providers
    Providers,

    /// Generate shell completion scripts
    Completion {
        /// Shell name: bash, zsh, fish, or powershell
        shell: String,
    },

    /// Start MCP server (Model Context Protocol for AI agents)
    ///
    /// Includes agent-as-reviewer tools: `cora.review_prepare` +
    /// `cora.review_finalize` (a diff) and `cora.scan_prepare` +
    /// `cora.scan_finalize` (a project). The calling agent judges with its own
    /// model, so no LLM or API key is configured in cora. Register the server
    /// with your agent via `cora install` (for Claude Code:
    /// `claude mcp add cora -- cora mcp`). Results are advisory, not a CI
    /// gate. See docs/usage.md, "Review with your agent".
    Mcp,

    /// Manage review findings (list, dismiss, reopen, stats)
    Findings {
        #[command(subcommand)]
        action: FindingsAction,
    },

    /// Show tech debt report from review history
    Debt {
        /// Output as JSON
        #[clap(long)]
        json: bool,

        /// Show quality score trend graph
        #[clap(long)]
        trend: bool,

        /// Only show data since a date (YYYY-MM-DD) or git tag
        #[clap(long)]
        since: Option<String>,

        /// Filter by branch name
        #[clap(long)]
        branch: Option<String>,

        /// Output shields.io badge JSON
        #[clap(long)]
        badge: bool,

        /// Show estimated debt fix time
        #[clap(long)]
        estimate: bool,
    },
    /// Watch for file changes and auto-reindex (standalone real-time watcher)
    Watch {
        /// Debounce window in milliseconds (default: 500)
        #[clap(long, default_value = "500")]
        debounce: u64,
        /// Only trigger on git-tracked files
        #[clap(long)]
        git_only: bool,
        /// Glob filter pattern (e.g. 'src/**/*.rs')
        #[clap(long)]
        filter: Option<String>,
    },
    /// Auto-detect and configure AI coding agents for Cora MCP
    ///
    /// Also installs the /cora-review skill for Claude Code
    /// (~/.claude/skills/cora-review). Claude Code itself is registered with
    /// `claude mcp add cora -- cora mcp`.
    Install {
        /// List detected agents without installing
        #[clap(long)]
        list: bool,
        /// Specific agents to install (comma-separated, e.g. "cline,cursor")
        #[clap(long)]
        agents: Option<String>,
        /// Dry run — show what would be changed
        #[clap(long)]
        dry_run: bool,
        /// Overwrite existing cora entry
        #[clap(long)]
        force: bool,
        /// Accepted for compatibility: `cora install` never asks questions
        #[clap(long, short)]
        yes: bool,
        /// Remove cora MCP entry from detected agents (uninstall)
        #[clap(long)]
        remove: bool,
        /// Validate agent configs after install/remove
        #[clap(long)]
        validate: bool,
        /// Do not touch instruction files (CLAUDE.md, AGENTS.md)
        #[clap(long)]
        no_instructions: bool,
    },

    /// Detect dead code — functions/methods with no callers
    DeadCode {
        /// Include tests in results: #[test] fns, #[cfg(test)] modules, files
        /// in tests directories or *_tests.rs, and test_* / *_test names.
        #[clap(long)]
        include_tests: bool,
        /// Include public API surface (pub items of a lib crate, export
        /// items) in results. By default they are skipped: they are consumed
        /// externally, so missing internal callers does not make them dead.
        #[clap(long, alias = "include-pub")]
        include_public: bool,
        /// Minimum lines of code (filter out tiny functions)
        #[clap(long)]
        min_lines: Option<u32>,
        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Query the code graph with simple patterns (e.g. "main -> *", "* -> authenticate")
    Query {
        /// Graph query pattern (e.g. "main -> *", "* -> main", "main")
        query: String,
        /// Maximum results
        #[clap(long, default_value = "50")]
        limit: usize,
        /// Include std/core method names (unwrap, clone, iter, ...) hidden by default
        #[clap(long)]
        include_std: bool,
        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// List detected HTTP routes (Axum, Actix, Express, FastAPI, Flask, Go)
    Routes {
        /// Filter by HTTP method (e.g. GET, POST). Case-insensitive.
        #[clap(long)]
        method: Option<String>,
        /// Filter by path prefix (e.g. /api)
        #[clap(long)]
        prefix: Option<String>,
        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Start MCP server with auto-reindex on startup
    Serve,

    /// Check for updates and self-upgrade the cora binary
    Upgrade {
        /// Skip confirmation prompt (useful for CI/automation)
        #[clap(long)]
        yes: bool,

        /// Only check if an update is available, do not download
        #[clap(long)]
        check: bool,
    },
}

impl Command {
    /// `--format json` for the commands that print JSON with their own `--json`
    /// flag (#928). `review` and `scan` read the format from the config.
    pub fn print_json(&mut self) {
        if let Self::Explore { json, .. }
        | Self::Callers { json, .. }
        | Self::Impact { json, .. }
        | Self::Trace { json, .. }
        | Self::Arch { json, .. }
        | Self::Brain { json, .. }
        | Self::Affected { json, .. }
        | Self::Debt { json, .. }
        | Self::DeadCode { json, .. }
        | Self::Query { json, .. }
        | Self::Routes { json, .. }
        | Self::Findings {
            action: FindingsAction::List { json, .. } | FindingsAction::Stats { json, .. },
        } = self
        {
            *json = true;
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum HookAction {
    /// Install the pre-commit hook
    Install,
    /// Uninstall the pre-commit hook
    Uninstall,
    /// Check whether the staged diff was already reviewed (agent or CLI)
    ///
    /// Exit codes: 0 validated or nothing reviewable staged, 10 validated but
    /// the verdict blocks, 11 not validated. `cora.review_finalize` and
    /// `cora review --staged` record the validation; the pre-commit hook asks
    /// this first and falls back to a full review.
    Verify {
        /// Print nothing, only set the exit code
        #[clap(long, short)]
        quiet: bool,
    },
    /// Claude Code PreToolUse guard: deny `git commit` unless the staged diff is validated
    ///
    /// Reads the hook JSON on stdin. Configure it in Claude Code settings as a
    /// PreToolUse hook with matcher `Bash` and command `cora hook claude-guard`.
    /// Denies `git commit --no-verify` and commits of an unreviewed staged diff;
    /// allows everything else.
    ClaudeGuard,
    /// Agent prompt hook: print code context (matching symbols) for the prompt
    ///
    /// Reads the hook JSON on stdin (or `--prompt`). Never fails, never
    /// downloads the model, stays silent for prompts that are not about code
    /// and for projects that are not indexed. Used by `cora install` for Claude
    /// Code (`UserPromptSubmit`), Hermes (`pre_llm_call`) and the pi / omp /
    /// opencode extensions.
    Context {
        /// Output format: plain (Claude Code, extensions) or hermes (JSON)
        #[clap(long, default_value = "plain")]
        agent: String,
        /// The prompt, instead of reading it from stdin
        #[clap(long)]
        prompt: Option<String>,
        /// Maximum size of the printed block, in characters
        #[clap(long, default_value = "1500")]
        max_chars: usize,
        /// Maximum number of symbols
        #[clap(long, default_value = "5")]
        limit: usize,
        /// Time budget in seconds; nothing is printed when it is exceeded
        #[clap(long, default_value = "6")]
        budget: u64,
    },
    /// Agent session-start hook: print a short reminder that code search exists
    Session {
        /// Output format: plain or hermes (JSON)
        #[clap(long, default_value = "plain")]
        agent: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum AuthAction {
    /// Save an API key to local config
    Login {
        /// Provider name (e.g. openai, zai, anthropic, ollama) — skips interactive selection
        #[clap(long)]
        provider: Option<String>,
        /// API key — skips interactive prompt
        #[clap(long)]
        api_key: Option<String>,
        /// Model name (e.g. glm-5.1, gpt-4o-mini) — used with --provider
        #[clap(long)]
        model: Option<String>,
        /// Base URL — used with --provider for custom endpoints
        #[clap(long)]
        base_url: Option<String>,
        /// Skip confirmation when overwriting existing key
        #[clap(long)]
        force: bool,
    },
    /// Check if an API key is configured
    Status,
    /// Remove the stored API key
    Remove,
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Show the current resolved configuration
    Show {
        /// Show only global config (~/.cora/config.yaml)
        #[clap(long, conflicts_with = "project")]
        global: bool,
        /// Show only project config (.cora.yaml)
        #[clap(long, conflicts_with = "global")]
        project: bool,
    },
    /// Set a configuration value (keys: model, provider, `base_url`, format, severity)
    Set {
        /// Configuration key to set
        key: String,
        /// Value to assign
        value: String,
        /// Write to global config (~/.cora/config.yaml) instead of project .cora.yaml
        #[clap(long)]
        global: bool,
    },
    /// Validate the current configuration and report status
    Validate {
        /// Also run each custom rule over the project and report how many
        /// lines it matched (a rule with 0 matches is flagged)
        #[clap(long)]
        dry_run: bool,
        /// Directory for `--dry-run` (default: current directory)
        #[clap(long, requires = "dry_run")]
        path: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ProfileAction {
    /// List available quality profiles
    List,
    /// Show details of a specific profile
    Show {
        /// Profile name (e.g. security-first, rust-strict)
        name: String,
    },
    /// Validate a custom profile YAML file
    Validate {
        /// Path to the profile YAML file
        path: String,
    },
}

#[cfg(test)]
mod format_json_tests {
    use super::*;
    use clap::CommandFactory;

    /// Check `cmd` and its subcommands; the number of `--json` flags found.
    fn visit(cmd: &clap::Command, path: &[&str]) -> usize {
        let mut seen = 0;
        for sub in cmd.get_subcommands() {
            let mut args = [path, &[sub.get_name()]].concat();
            seen += visit(sub, &args);
            if sub.get_arguments().any(|a| a.get_id() == "json") {
                args.extend(sub.get_positionals().map(|_| "x"));
                let mut cli = Cli::parse_from(&args);
                cli.command.print_json();
                let parsed = format!("{:?}", cli.command);
                assert!(parsed.contains("json: true"), "{args:?}: {parsed}");
                seen += 1;
            }
        }
        seen
    }

    /// #928: a command that gets a `--json` flag follows `--format json` too.
    #[test]
    fn format_json_reaches_every_command_with_a_json_flag() {
        let seen = visit(&Cli::command(), &["cora"]);
        assert!(seen >= 13, "{seen}");
    }
}
