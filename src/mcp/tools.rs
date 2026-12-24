//! MCP tool handlers — implement the actual tool logic.
//!
//! Each handler takes JSON params and returns a ToolResult.

use std::sync::LazyLock;

use crate::engine::postprocess::{Source, postprocess_report};
use crate::engine::profiles;
use crate::engine::rules;
use crate::engine::scanner::FileEntry;
use crate::engine::security_scanner;

use super::protocol::{Tool, ToolResult};

/// Shared Tokio runtime for MCP tool handlers — created once, reused across calls.
static MCP_RUNTIME: LazyLock<tokio::runtime::Runtime> =
    LazyLock::new(|| tokio::runtime::Runtime::new().expect("Failed to create MCP tokio runtime"));

/// Run `future` to completion from a tool handler.
///
/// The MCP server runs inside `#[tokio::main]`, so a handler is already on a
/// runtime thread; calling `MCP_RUNTIME.block_on` directly there panics
/// ("Cannot start a runtime from within a runtime") and kills the server.
/// `block_in_place` hands the thread over first. Outside a runtime (unit
/// tests) it blocks directly.
///
/// Limitation: `block_in_place` panics on a `current_thread` runtime. The
/// server is multi-thread (`#[tokio::main]` with `rt-multi-thread`), so this
/// holds in production; a `#[tokio::test]` calling a handler that reaches
/// here must use `flavor = "multi_thread"`. (A thread hand-off would need the
/// future to be `Send`, which the pipeline's futures are not.)
pub(super) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::block_in_place(|| MCP_RUNTIME.block_on(future)),
        Err(_) => MCP_RUNTIME.block_on(future),
    }
}

/// List all available MCP tools.
pub fn list_tools() -> Vec<Tool> {
    vec![
        // ─── Review & Security ───
        Tool {
            name: "cora.list_rules".to_string(),
            description: "List all active review rules, quality profiles, and security patterns for this project.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        Tool {
            name: "cora.check_snippet".to_string(),
            description: "Check a code snippet against cora's deterministic checks (built-in and custom rules, secrets, security patterns). No LLM call.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "Code snippet to check" },
                    "language": { "type": "string", "description": "Language of the snippet (e.g., 'rs', 'py', 'go')" }
                },
                "required": ["code"]
            }),
        },
        // ─── Config ───
        Tool {
            name: "cora.get_quality_gate".to_string(),
            description: "Get the current quality gate configuration and thresholds.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        Tool {
            name: "cora.get_config".to_string(),
            description: "Get the effective cora configuration for this project (without secrets).".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "section": { "type": "string", "description": "Config section to get (e.g., 'quality_gate', 'provider', 'rules')" }
                },
                "required": []
            }),
        },
        Tool {
            name: "cora.list_profiles".to_string(),
            description: "List all available quality profiles (built-in and custom).".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        // ─── Code Intelligence ───
        Tool {
            name: "cora.search_symbols".to_string(),
            description: "Search the symbol index by symbol name or keyword. Returns matching symbols with file location, kind, and signature. For a question in words (\"where do we retry a failed request\"), use cora.brain_search instead. Requires `cora index` to be run first.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query (symbol name or keyword)" },
                    "kind": { "type": "string", "description": "Filter by kind: function, struct, enum, trait, method, constant, module" },
                    "file": { "type": "string", "description": "Filter by file path prefix" },
                    "language": { "type": "string", "description": "Filter by language (rs, py, ts, go, etc.)" },
                    "limit": { "type": "integer", "description": "Max results (default 50)", "default": 50 }
                },
                "required": ["query"]
            }),
        },
        Tool {
            name: "cora.find_callers".to_string(),
            description: "Find all callers of a symbol (who calls this function/method?). Uses reverse call graph traversal.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "Symbol name to find callers for" },
                    "limit": { "type": "integer", "description": "Max results (default 50)", "default": 50 }
                },
                "required": ["symbol"]
            }),
        },
        Tool {
            name: "cora.find_impact".to_string(),
            description: "Analyze the blast radius of changing a symbol. Returns all affected symbols up to the specified depth.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "symbol": { "type": "string", "description": "Symbol name to analyze" },
                    "depth": { "type": "integer", "description": "Traversal depth (default 3)", "default": 3 }
                },
                "required": ["symbol"]
            }),
        },
        Tool {
            name: "cora.find_affected_tests".to_string(),
            description: "Find test files affected by source code changes. Uses call graph + naming conventions.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Changed source files"
                    }
                },
                "required": ["files"]
            }),
        },
        Tool {
            name: "cora.index_status".to_string(),
            description: "Check if a symbol index exists and get statistics (total symbols, files, languages).".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        // ─── Review Pipeline (Phase 2) ───
        Tool {
            name: "cora.review_diff".to_string(),
            description: "Review a git diff using cora's full pipeline (deterministic rules + LLM). Returns issues, quality gate status, and severity breakdown. Note: makes an LLM API call and requires API key.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "diff": { "type": "string", "description": "Git diff text to review" },
                    "min_severity": { "type": "string", "description": "Minimum severity to report: info, minor, major, critical (default: info)" }
                },
                "required": ["diff"]
            }),
        },
        Tool {
            name: "cora.get_debt".to_string(),
            description: "Get tech debt report from review history. Returns quality score, finding counts, severity breakdown, and trend.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        // ─── Context Enrichment (Phase 3) ───
        Tool {
            name: "cora.get_project_info".to_string(),
            description: "Get project context: repository name, current branch, cora version, and whether a symbol index exists.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        },
        Tool {
            name: "cora.get_memory".to_string(),
            description: "Recall project memories from Uteke (if installed). Returns relevant memories from previous reviews and code patterns.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Recall query (e.g., 'auth patterns', 'review history')" }
                },
                "required": ["query"]
            }),
        },
        // Brain Mode (Phase 3)
        Tool {
            name: "cora.brain_search".to_string(),
            description: "Search code by meaning. Ask in words (\"how does the review store prune old findings\", \"parse the severity from the model reply\"): keyword search, a code embedding model and graph proximity are fused into one ranking. Use cora.search_symbols when you already know the symbol name.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query (code concept, symbol name, or description)" },
                    "limit": { "type": "integer", "description": "Max results (default: 20)" }
                },
                "required": ["query"]
            }),
        },
        // ─── Raw Content Search ───
        Tool {
            name: "cora.content_search".to_string(),
            description: "Search raw file contents (grep-style): literal strings, config keys, SQL fragments, TODOs — anything not tied to a symbol name. Literal by default; set is_regex for a regular expression. Matches are ordered by file, then line. Complements cora.search_symbols (names) and cora.brain_search (meaning).".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Text to search for (literal unless is_regex)" },
                    "is_regex": { "type": "boolean", "description": "Interpret pattern as a regular expression (default false)", "default": false },
                    "glob": { "type": "string", "description": "Only search files matching this glob (e.g. \"*.rs\")" },
                    "limit": { "type": "integer", "description": "Max results (default 50, cap 500)", "default": 50 },
                    "case_sensitive": { "type": "boolean", "description": "Match case-sensitively (default false)", "default": false }
                },
                "required": ["pattern"]
            }),
        },
        // ─── Agent Install ───
        Tool {
            name: "cora.install".to_string(),
            description: "Detect installed AI coding agents and configure Cora as an MCP server. List detected agents or install configuration.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "list": { "type": "boolean", "description": "List detected agents without installing" },
                    "agents": { "type": "string", "description": "Specific agents to install (comma-separated)" },
                    "dry_run": { "type": "boolean", "description": "Show what would be changed without writing" },
                    "confirm": { "type": "boolean", "description": "Required to actually write agent config files (unless list or dry_run is set)" }
                },
                "required": []
            }),
        },
        // ─── Dead Code Detection ───
        Tool {
            name: "cora.dead_code".to_string(),
            description: "Find potentially dead code — functions/methods with no callers in the codebase. Public API surface (pub/export) is skipped by default.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "include_tests": { "type": "boolean", "description": "Include test functions in results" },
                    "include_pub_api": { "type": "boolean", "description": "Include public API surface (pub/export items); skipped by default since they are consumed externally" },
                    "min_lines": { "type": "integer", "description": "Minimum lines of code to report" }
                },
                "required": []
            }),
        },
        // ─── Graph Query DSL ───
        Tool {
            name: "cora.query".to_string(),
            description: "Query the code graph with simple patterns (e.g. 'main -> *', '* -> authenticate', 'MyStruct'). Returns matching symbols and edges.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Graph query pattern (e.g. 'main -> *', '* -> main')" },
                    "limit": { "type": "integer", "description": "Max results (default: 50)" }
                },
                "required": ["query"]
            }),
        },
    ]
    .into_iter()
    // Agent-as-reviewer tools (#647): no LLM configured in cora.
    .chain(super::agent_tools::tools())
    .collect()
}

/// Tools that answer from the symbol index and do not refresh it themselves.
const INDEX_QUERY_TOOLS: &[&str] = &[
    "cora.search_symbols",
    "cora.find_callers",
    "cora.find_impact",
    "cora.find_affected_tests",
    "cora.index_status",
    "cora.brain_search",
    "cora.dead_code",
    "cora.query",
];

/// Dispatch a tool call. An index query first picks up changed files, and its
/// result ends with a note when that was not possible (#879).
pub fn handle_tool_call(name: &str, params: &serde_json::Value) -> ToolResult {
    let note = INDEX_QUERY_TOOLS
        .contains(&name)
        .then(refresh_index)
        .flatten();
    let mut result = dispatch(name, params);
    if let Some(note) = note {
        result.content.extend(ToolResult::text(note).content);
    }
    result
}

fn refresh_index() -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    // Project config only: no env, no global config, no API keys (#563).
    match load_project_config() {
        Ok(config) => crate::index::session::refresh_for_query(&cwd, &config),
        Err(e) => Some(format!(
            "Note: the index was not refreshed because the project config could not be read ({e:#})."
        )),
    }
}

fn dispatch(name: &str, params: &serde_json::Value) -> ToolResult {
    match name {
        // Review & Security
        "cora.list_rules" => handle_list_rules(),
        "cora.check_snippet" => handle_check_snippet(params),
        // Config
        "cora.get_quality_gate" => handle_get_quality_gate(),
        "cora.get_config" => handle_get_config(params),
        "cora.list_profiles" => handle_list_profiles(),
        // Code Intelligence
        "cora.search_symbols" => handle_search_symbols(params),
        "cora.find_callers" => handle_find_callers(params),
        "cora.find_impact" => handle_find_impact(params),
        "cora.find_affected_tests" => handle_find_affected_tests(params),
        "cora.index_status" => handle_index_status(),
        // Review Pipeline (Phase 2)
        "cora.review_diff" => handle_review_diff(params),
        "cora.get_debt" => handle_get_debt(),
        // Context Enrichment (Phase 3)
        "cora.get_project_info" => handle_get_project_info(),
        "cora.get_memory" => handle_get_memory(params),
        // Brain Mode (Phase 3)
        "cora.brain_search" => handle_brain_search(params),
        "cora.content_search" => handle_content_search(params),
        // Agent Install
        "cora.install" => handle_install(params),
        // Dead Code Detection
        "cora.dead_code" => handle_dead_code(params),
        // Graph Query DSL
        "cora.query" => handle_query(params),
        // Agent-as-reviewer (#647)
        "cora.review_prepare" => super::agent_tools::review_prepare(params),
        "cora.review_finalize" => super::agent_tools::review_finalize(params),
        "cora.scan_prepare" => super::agent_tools::scan_prepare(params),
        "cora.scan_finalize" => super::agent_tools::scan_finalize(params),
        _ => ToolResult::error(format!("Unknown tool: {name}")),
    }
}

fn handle_list_rules() -> ToolResult {
    let mut sections = Vec::new();

    // Built-in rule engine rules
    sections.push("## Rule Engine".to_string());
    let builtin_rules = rules::builtin::builtin_rules();
    for rule in &builtin_rules {
        sections.push(format!(
            "- **{}**: {} (severity: {:?})",
            rule.id, rule.message, rule.severity
        ));
    }

    // Secret patterns
    sections.push("\n## Secret Patterns".to_string());
    sections.push(format!(
        "{} built-in secret detection patterns (AWS, GitHub, OpenAI, Anthropic, etc.)",
        "12"
    ));

    // Security patterns
    sections.push("\n## Security Patterns".to_string());
    sections.push("11 static security patterns:".to_string());
    for pattern in security_scanner::PATTERNS {
        sections.push(format!(
            "- **{}**: {} ({:?})",
            pattern.id, pattern.name, pattern.severity
        ));
    }

    ToolResult::text(sections.join("\n"))
}

fn handle_check_snippet(params: &serde_json::Value) -> ToolResult {
    let code = match params.get("code").and_then(|v| v.as_str()) {
        Some(c) => c,
        None => return ToolResult::error("Missing required parameter: code"),
    };

    let lang = params
        .get("language")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    // Same project config the other tools use, so `ignore.rules` and
    // `rules_engine.max_findings` apply exactly as in `cora scan` (#610).
    let config = match load_project_config() {
        Ok(c) => c,
        Err(e) => return ToolResult::error(format!("Failed to load config: {e}")),
    };

    check_snippet_with(code, lang, &config)
}

/// Check `code` through the shared post-processing pipeline (scanners,
/// `ignore.rules`, inline `cora-ignore:` markers, finding cap) as a synthetic
/// file `snippet.<lang>`, so path-aware classification sees the snippet's
/// language/extension.
fn check_snippet_with(
    code: &str,
    lang: &str,
    config: &crate::config::schema::Config,
) -> ToolResult {
    // The language becomes a file extension: keep it a single safe path segment.
    let ext: String = lang
        .trim_start_matches('.')
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let entry = FileEntry {
        path: format!("snippet.{ext}"),
        content: code.to_string(),
        lines: code.lines().count(),
    };

    let report = postprocess_report(
        Vec::new(),
        &Source::Files(std::slice::from_ref(&entry)),
        config,
    );

    if report.issues.is_empty() {
        return ToolResult::text("✅ No issues found in snippet by deterministic scanners.");
    }

    let mut lines = vec![format!("Found {} issue(s):\n", report.issues.len())];
    for f in &report.issues {
        lines.push(format!(
            "- **{}** ({}): {} — {}",
            f.rule_id.as_deref().unwrap_or(""),
            f.severity.label(),
            f.title,
            f.body
        ));
    }
    if report.dropped > 0 {
        lines.push(format!(
            "\n{} more deterministic finding(s) not shown (rules.max_findings = {}; critical and major are never hidden; raise it or set 0/null to show all)",
            report.dropped, config.rules_config.max_findings
        ));
    }
    ToolResult::text(lines.join("\n"))
}

fn handle_get_quality_gate() -> ToolResult {
    match load_project_config() {
        Ok(config) => {
            let qg = &config.quality_gate;
            let output = format!(
                "## Quality Gate\n- **Enabled**: {}\n- **Thresholds**:\n  - max_critical: {}\n  - max_major: {}\n  - max_minor: {}\n  - max_security: {}\n- **Categories**: {}",
                qg.enabled,
                qg.thresholds.max_critical,
                qg.thresholds.max_major,
                qg.thresholds.max_minor,
                qg.thresholds.max_security,
                qg.categories.len(),
            );
            ToolResult::text(output)
        }
        Err(e) => ToolResult::error(format!("Failed to load config: {e}")),
    }
}

fn handle_get_config(params: &serde_json::Value) -> ToolResult {
    let section = params.get("section").and_then(|v| v.as_str());

    match load_project_config() {
        Ok(config) => {
            let output = match section {
                Some("provider") => {
                    format!(
                        "Provider: {} ({})",
                        config.provider.provider, config.provider.model
                    )
                }
                Some("quality_gate") => format!(
                    "Enabled: {}, max_critical: {}, max_security: {}",
                    config.quality_gate.enabled,
                    config.quality_gate.thresholds.max_critical,
                    config.quality_gate.thresholds.max_security,
                ),
                Some("rules") => format!("{} custom rules configured", config.rules.len()),
                Some("focus") => format!("Focus areas: {}", config.focus.join(", ")),
                _ => {
                    // Return safe overview (no secrets)
                    serde_json::to_string_pretty(&serde_json::json!({
                        "provider": config.provider.provider,
                        "model": config.provider.model,
                        "focus": config.focus,
                        "quality_gate_enabled": config.quality_gate.enabled,
                        "rules_count": config.rules.len(),
                    }))
                    .unwrap_or_else(|_| "Failed to serialize config".to_string())
                }
            };
            ToolResult::text(output)
        }
        Err(e) => ToolResult::error(format!("Failed to load config: {e}")),
    }
}

fn handle_list_profiles() -> ToolResult {
    let mut lines = vec!["## Available Quality Profiles\n".to_string()];

    for name in profiles::BUILTIN_PROFILES {
        if let Some(p) = profiles::load_builtin(name) {
            lines.push(format!(
                "### {}\n{}\nFocus areas: {}\n",
                p.name,
                p.description,
                p.focus_areas
                    .iter()
                    .map(|a| a.id.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
    }

    ToolResult::text(lines.join("\n"))
}

// ─── Code Intelligence Handlers ───

/// Open the global index database and resolve project_id for the project root.
/// Uses project root detection (walks up from CWD looking for markers).
/// Returns helpful error if not found.
fn open_index_db() -> anyhow::Result<(rusqlite::Connection, i64)> {
    use crate::engine::index_bridge::{IndexBridge, NoIndexError};
    match IndexBridge::open_strict_cwd() {
        Ok(bridge) => {
            let (conn, project_id, _root) = bridge.into_strict_parts()?;
            Ok((conn, project_id))
        }
        Err(e) if e.downcast_ref::<NoIndexError>().is_some() => {
            anyhow::bail!("No symbol index found. Run 'cora index' first to build the index.")
        }
        Err(e) => Err(e),
    }
}

fn handle_search_symbols(params: &serde_json::Value) -> ToolResult {
    let query_text = match params.get("query").and_then(|v| v.as_str()) {
        Some(q) => q,
        None => return ToolResult::error("Missing required parameter: query"),
    };

    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    let kind = params
        .get("kind")
        .and_then(|v| v.as_str())
        .map(crate::index::SymbolKind::from_str);
    let file_prefix = params
        .get("file")
        .and_then(|v| v.as_str())
        .map(String::from);
    let language = params
        .get("language")
        .and_then(|v| v.as_str())
        .map(String::from);
    let limit = clamped_u64(params, "limit", 50, MAX_LIMIT) as usize;

    let query = crate::index::SymbolQuery {
        text: Some(query_text.to_string()),
        kind,
        file_prefix,
        language,
        limit,
        // Keep the MCP tool's historical behaviour: match name and signature.
        include_docs: true,
    };

    match crate::index::search(&conn, project_id, &query) {
        Ok(results) => {
            if results.is_empty() {
                return ToolResult::text(format!("No symbols found matching '{query_text}'."));
            }
            let json: Vec<serde_json::Value> = results
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "name": r.symbol.name,
                        "kind": r.symbol.kind.as_str(),
                        "file": r.symbol.file,
                        "line": r.symbol.line,
                        "signature": r.symbol.signature,
                        "language": r.symbol.language,
                        "parent": r.symbol.parent,
                        "score": r.score,
                    })
                })
                .collect();
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Search failed: {e}")),
    }
}

fn handle_find_callers(params: &serde_json::Value) -> ToolResult {
    let symbol = match params.get("symbol").and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return ToolResult::error("Missing required parameter: symbol"),
    };
    let limit = clamped_u64(params, "limit", 50, MAX_LIMIT) as usize;

    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    match crate::index::graph::find_callers(&conn, project_id, symbol, limit) {
        Ok(callers) => {
            if callers.is_empty() {
                return ToolResult::text(format!("No callers found for '{symbol}'."));
            }
            let json: Vec<serde_json::Value> = callers
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "caller": c.caller,
                        "file": c.file,
                        "line": c.line,
                    })
                })
                .collect();
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Find callers failed: {e}")),
    }
}

fn handle_find_impact(params: &serde_json::Value) -> ToolResult {
    let symbol = match params.get("symbol").and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return ToolResult::error("Missing required parameter: symbol"),
    };
    let depth = clamped_u64(params, "depth", 3, MAX_DEPTH) as u32;

    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    match crate::index::graph::impact_analysis(&conn, project_id, symbol, depth) {
        Ok(impact) => {
            if impact.is_empty() {
                return ToolResult::text(format!("No impact found for '{symbol}'."));
            }
            let json: Vec<serde_json::Value> = impact
                .iter()
                .map(|n| {
                    serde_json::json!({
                        "symbol": n.symbol,
                        "file": n.file,
                        "line": n.line,
                        "depth": n.depth,
                    })
                })
                .collect();
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Impact analysis failed: {e}")),
    }
}

/// Upper bounds for caller-supplied numeric parameters.
const MAX_LIMIT: u64 = 500;
const MAX_DEPTH: u64 = 10;
const MAX_MIN_LINES: u64 = 100_000;
/// Max size of a diff accepted by `cora.review_diff` (bytes).
pub(super) const MAX_DIFF_BYTES: usize = 1024 * 1024;

/// Read an unsigned integer param, defaulting when absent and clamping to `max`.
fn clamped_u64(params: &serde_json::Value, key: &str, default: u64, max: u64) -> u64 {
    params
        .get(key)
        .and_then(|v| v.as_u64())
        .unwrap_or(default)
        .min(max)
}

fn handle_find_affected_tests(params: &serde_json::Value) -> ToolResult {
    let files: Vec<String> = match params.get("files").and_then(|v| v.as_array()) {
        Some(arr) => arr
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        None => {
            return ToolResult::error("Missing required parameter: files (array of file paths)");
        }
    };
    if files.is_empty() {
        return ToolResult::error("Parameter 'files' must not be empty");
    }
    if let Err(e) = crate::index::queries::validate_changed_files(&files) {
        return ToolResult::error(e.to_string());
    }

    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    let sorted = match crate::index::queries::find_affected_tests(
        &conn,
        project_id,
        &files,
        &crate::index::queries::AffectedOptions::default(),
    ) {
        Ok(s) => s,
        Err(e) => return ToolResult::error(format!("DB error: {e}")),
    };

    let json = serde_json::json!({
        "affected_tests": sorted,
        "count": sorted.len(),
    });
    ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
}

fn handle_index_status() -> ToolResult {
    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    match crate::index::index_stats(&conn, project_id) {
        Ok(stats) => {
            let mut json = serde_json::json!({
                "exists": true,
                "total_symbols": stats.total_symbols,
                "total_files": stats.total_files,
                "db_size_bytes": stats.db_size_bytes,
                "symbols_by_kind": stats.symbols_by_kind,
                "symbols_by_language": stats.symbols_by_language,
            });
            if let Some(hint) = project_root_mismatch_hint(&conn, project_id, stats.total_symbols) {
                json["hint"] = serde_json::json!(hint);
            }
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Failed to get stats: {e}")),
    }
}

/// Surface a silent project-root mismatch (#522): the resolved project has no
/// indexed symbols while other indexed projects in the same global DB do —
/// usually because CLI and MCP resolved different project roots.
fn project_root_mismatch_hint(
    conn: &rusqlite::Connection,
    project_id: i64,
    total_symbols: usize,
) -> Option<String> {
    if total_symbols > 0 {
        return None;
    }

    let mut stmt = conn
        .prepare(
            "SELECT p.root_path, COUNT(s.id)
             FROM projects p
             JOIN symbols s ON s.project_id = p.id
             WHERE p.id != ?1
             GROUP BY p.id
             ORDER BY COUNT(s.id) DESC
             LIMIT 3",
        )
        .ok()?;
    let rows: Vec<(String, i64)> = stmt
        .query_map([project_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .ok()?
        .filter_map(|r| r.ok())
        .collect();

    if rows.is_empty() {
        return None;
    }

    let list: Vec<String> = rows
        .iter()
        .map(|(root, n)| format!("{root} ({n} symbols)"))
        .collect();
    Some(format!(
        "This project root has 0 indexed symbols, but the global index holds data for \
         other roots: {}. Likely a project-root mismatch between where 'cora index' ran \
         and where this session resolved the root. Run 'cora index' at your project root.",
        list.join(", ")
    ))
}

// ─── Review Pipeline Handlers (Phase 2) ───

fn handle_review_diff(params: &serde_json::Value) -> ToolResult {
    let diff = match params.get("diff").and_then(|v| v.as_str()) {
        Some(d) => d,
        None => return ToolResult::error("Missing required parameter: diff"),
    };
    if diff.trim().is_empty() {
        return ToolResult::error("Diff is empty");
    }
    if diff.len() > MAX_DIFF_BYTES {
        return ToolResult::error(format!(
            "Diff is too large ({} bytes); maximum is {MAX_DIFF_BYTES} bytes",
            diff.len()
        ));
    }

    // Load config + build LLM config
    let config = match load_project_config() {
        Ok(c) => c,
        Err(e) => return ToolResult::error(format!("Failed to load config: {e}")),
    };

    let llm_config = match crate::config::loader::build_llm_config(&config, None) {
        Ok(c) => c,
        Err(e) => {
            return ToolResult::error(format!(
                "Failed to build LLM config: {e}. Is API key set? Use 'cora auth login'."
            ));
        }
    };

    // Run review synchronously using the shared runtime
    let result = block_on(crate::engine::review::review_diff_with_cache(
        &config,
        &llm_config,
        diff,
        false, // no stream
        true,  // use cache
        true,  // quiet
        None,  // no memory
    ));

    match result {
        Ok(mut response) => {
            // Honor `min_severity` (default: info = everything), then gate on
            // what is reported. `should_block` still follows the project's
            // `hook.min_severity`.
            let min_severity = params
                .get("min_severity")
                .and_then(|v| v.as_str())
                .map_or(crate::engine::Severity::Info, |s| {
                    crate::engine::Severity::from_str_lossy(s)
                });
            // Blocking and the gate look at ALL findings under the project's
            // hook.min_severity; the caller's min_severity only trims the list.
            let shaped = crate::engine::finalize::shape(
                &mut response,
                &config,
                &crate::engine::finalize::ShapeOptions {
                    min_severity: config.hook.min_severity_level(),
                    filter: false,
                    gate: true,
                    ci: false,
                },
            );
            let should_block = shaped.should_block;
            response.issues.retain(|i| i.severity <= min_severity);
            let json = serde_json::json!({
                "summary": response.summary,
                "total_issues": response.issues.len(),
                "should_block": should_block,
                "not_shown": response.dropped_findings,
                "issues": response.issues.iter().map(|i| serde_json::json!({
                    "title": i.title,
                    "severity": i.severity.label(),
                    "file": i.file,
                    "line": i.line,
                    "type": i.issue_type,
                    "body": i.body,
                })).collect::<Vec<_>>(),
                "gate": match &shaped.gate {
                    Some(gate) => serde_json::json!({
                        "status": format!("{:?}", gate.status),
                        "total_findings": gate.total_findings,
                    }),
                    None => serde_json::json!({"enabled": false}),
                },
            });
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Review failed: {e}")),
    }
}

fn handle_get_debt() -> ToolResult {
    // Same source as `cora debt`: the review history in cora.db (#724).
    let cwd = std::env::current_dir().unwrap_or_default();
    let snapshots = crate::engine::debt_tracker::load_snapshots_from_db(&cwd.to_string_lossy());
    debt_report_result(&snapshots)
}

/// The `cora.get_debt` answer for already loaded review history.
fn debt_report_result(snapshots: &[crate::engine::debt_tracker::DebtSnapshot]) -> ToolResult {
    if snapshots.is_empty() {
        return ToolResult::text(
            "No review history found. Run 'cora review' or 'cora commit' to generate history.",
        );
    }

    let report = crate::engine::debt_tracker::aggregate(snapshots);

    let json = serde_json::json!({
        "quality_score": report.quality_score_avg,
        "quality_score_change": report.quality_score_change,
        "trend": report.trend,
        "total_reviews": report.reviews_analyzed,
        "total_findings": report.total_findings,
        "change_from_previous": report.change_from_previous,
        "findings": report.findings,
        "categories": report.categories.iter().map(|c| serde_json::json!({
            "name": c.name,
            "count": c.count,
            "change": c.change,
            "trend": c.trend,
        })).collect::<Vec<_>>(),
        "period_start": report.period_start.map(|t| t.to_rfc3339()),
        "period_end": report.period_end.map(|t| t.to_rfc3339()),
    });
    ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
}

// ─── Context Enrichment Handlers (Phase 3) ───

fn handle_get_project_info() -> ToolResult {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => return ToolResult::error(format!("Failed to get cwd: {e}")),
    };

    let repo_name = cwd
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let branch = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout)
                    .ok()
                    .map(|s| s.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "unknown".to_string());

    let index_exists = crate::data_dir::graph_db_path().exists();

    let json = serde_json::json!({
        "repository": repo_name,
        "branch": branch,
        "cora_version": env!("CARGO_PKG_VERSION"),
        "index_exists": index_exists,
        "working_dir": cwd.to_string_lossy(),
    });
    ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
}

fn handle_get_memory(params: &serde_json::Value) -> ToolResult {
    let query = match params.get("query").and_then(|v| v.as_str()) {
        Some(q) => q,
        None => return ToolResult::error("Missing required parameter: query"),
    };

    // Check if uteke is available
    if which::which("uteke").is_err() {
        return ToolResult::text(
            "Uteke is not installed. Memory features require 'uteke' CLI. Install from https://github.com/codecoradev/uteke",
        );
    }

    // Determine project name from git
    let project = std::process::Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8(o.stdout).ok().and_then(|s| {
                s.trim()
                    .rsplit('/')
                    .next()
                    .map(|s| s.trim_end_matches(".git").to_string())
            })
        })
        .unwrap_or_else(|| "unknown".to_string());

    let mut backend = crate::engine::memory::MemoryBackend::default();
    backend.detect();

    if !backend.is_available() {
        return ToolResult::text(
            "Uteke detected but not accessible. Run 'uteke doctor' to diagnose.",
        );
    }

    let memories = backend.recall_context(&project);

    if memories.is_empty() {
        return ToolResult::text(format!(
            "No memories found for '{query}' in namespace 'cora'."
        ));
    }

    // Filter memories by query relevance (simple contains check)
    let query_lower = query.to_lowercase();
    let filtered: Vec<&String> = memories
        .iter()
        .filter(|m| m.to_lowercase().contains(&query_lower))
        .collect();

    let results = if filtered.is_empty() {
        memories.iter().take(5).collect()
    } else {
        filtered
    };

    let json: Vec<serde_json::Value> = results
        .iter()
        .enumerate()
        .map(|(i, m)| {
            serde_json::json!({
                "index": i + 1,
                "content": m,
            })
        })
        .collect();

    ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
}

// ─── Brain Mode Handlers (Phase 3) ───

fn handle_brain_search(params: &serde_json::Value) -> ToolResult {
    let query = match params.get("query").and_then(|v| v.as_str()) {
        Some(q) => q,
        None => return ToolResult::error("Missing required parameter: query"),
    };
    let limit = clamped_u64(params, "limit", 20, MAX_LIMIT) as usize;

    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    // Same session step as `cora brain` (backend + vector store), but with
    // project-only config: no env/global/API keys (#563).
    crate::index::session::configure_for_search(crate::index::session::ConfigSource::ProjectOnly);
    match crate::index::brain::brain_search_report(
        &conn,
        project_id,
        query,
        limit,
        crate::index::brain::QueryKind::Question,
    ) {
        Ok(report) => {
            let results = report.results;
            if results.is_empty() {
                return ToolResult::text(format!("No results found for '{query}'."));
            }
            let json: Vec<serde_json::Value> = results
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "name": r.name,
                        "kind": r.kind,
                        "file": r.file,
                        "line": r.line,
                        "signature": r.signature,
                        "score": r.score,
                        "signals": r.signals,
                    })
                })
                .collect();
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Brain search failed: {e}")),
    }
}

// ─── Raw Content Search Handler ───

/// `cora.content_search` — grep-style raw content search rooted at the
/// server's working directory (no index required).
fn handle_content_search(params: &serde_json::Value) -> ToolResult {
    let root = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(e) => return ToolResult::error(format!("Cannot determine project directory: {e}")),
    };
    content_search_in(&root, params)
}

/// The search against an explicit root (unit-testable variant of
/// [`handle_content_search`]).
fn content_search_in(root: &std::path::Path, params: &serde_json::Value) -> ToolResult {
    let pattern = match params.get("pattern").and_then(|v| v.as_str()) {
        Some(p) => p,
        None => return ToolResult::error("Missing required parameter: pattern"),
    };
    let opts = crate::engine::content_search::ContentSearchOpts {
        is_regex: params
            .get("is_regex")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        ignore_case: !params
            .get("case_sensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        include_globs: params
            .get("glob")
            .and_then(|v| v.as_str())
            .map(|g| vec![g.to_string()])
            .unwrap_or_default(),
        max_results: clamped_u64(params, "limit", 50, MAX_LIMIT) as usize,
    };
    match crate::engine::content_search::search(root, pattern, &opts) {
        Ok(matches) => {
            if matches.is_empty() {
                return ToolResult::text(format!("No matches found for '{pattern}'."));
            }
            let json: Vec<serde_json::Value> = matches
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "file": m.file,
                        "line": m.line,
                        "text": m.text,
                    })
                })
                .collect();
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Content search failed: {e}")),
    }
}

// ─── Agent Install Handler ───

fn handle_install(params: &serde_json::Value) -> ToolResult {
    let list = params
        .get("list")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let agents = params
        .get("agents")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let dry_run = params
        .get("dry_run")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let confirm = params
        .get("confirm")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Validate requested agents against the known set.
    if let Some(list_str) = &agents {
        let known = crate::commands::install::known_agent_names();
        for name in list_str.split(',').map(str::trim) {
            if !known.contains(&name) {
                return ToolResult::error(format!(
                    "Unknown agent '{name}'. Known agents: {}",
                    known.join(", ")
                ));
            }
        }
    }

    // Writing agent config files is a side effect on the user's machine:
    // require explicit confirmation unless this is read-only (list/dry_run).
    if !list && !dry_run && !confirm {
        return ToolResult::error(
            "Refusing to modify agent configs without explicit confirmation. \
             Re-run with `dry_run: true` to preview, or `confirm: true` to write.",
        );
    }

    let opts = crate::commands::install::InstallOptions {
        list,
        agents,
        dry_run,
        force: false,
        remove: false,
        validate: false,
    };

    match crate::commands::install::execute_install(&opts) {
        Ok(msg) => ToolResult::text(msg),
        Err(e) => ToolResult::error(format!("Install failed: {e:#}")),
    }
}

// ─── Dead Code Detection Handler ───

fn handle_dead_code(params: &serde_json::Value) -> ToolResult {
    let (conn, project_id) = match open_index_db() {
        Ok((c, pid)) => (c, pid),
        Err(e) => return ToolResult::error(e.to_string()),
    };

    let include_tests = params
        .get("include_tests")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let include_pub_api = params
        .get("include_pub_api")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let min_lines = params
        .get("min_lines")
        .and_then(|v| v.as_u64())
        .map(|v| v.min(MAX_MIN_LINES) as u32);

    // Project-level `.cora.yaml` only (no env/global/secrets); entry-point
    // patterns are plain names, not secrets, so they are honored like the CLI.
    let config = load_project_config().unwrap_or_default();
    let flags = crate::index::queries::DeadCodeFlags {
        include_tests,
        include_pub_api,
        min_lines,
        project_root: std::env::current_dir().ok(),
    };

    match crate::index::queries::find_dead_code(&conn, project_id, &config, flags) {
        Ok(results) => {
            if results.is_empty() {
                return ToolResult::text("No dead code found.");
            }
            let json: Vec<serde_json::Value> = results
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "name": r.name,
                        "kind": r.kind,
                        "file": r.file,
                        "line": r.line,
                        "reason": r.reason,
                    })
                })
                .collect();
            ToolResult::text(serde_json::to_string_pretty(&json).unwrap_or_default())
        }
        Err(e) => ToolResult::error(format!("Dead code detection failed: {e}")),
    }
}

// ─── Graph Query DSL Handler ───

fn handle_query(params: &serde_json::Value) -> ToolResult {
    let query = match params.get("query").and_then(|v| v.as_str()) {
        Some(q) => q,
        None => return ToolResult::error("Missing required parameter: query"),
    };
    let limit = clamped_u64(params, "limit", 50, MAX_LIMIT) as usize;

    match crate::commands::query::execute_query_cli(query, true, limit, false) {
        Ok(output) => ToolResult::text(output),
        Err(e) => ToolResult::error(format!("Query failed: {e:#}")),
    }
}

/// Load project config safely (no API keys exposed).
pub(super) fn load_project_config() -> anyhow::Result<crate::config::schema::Config> {
    // Tests are hermetic by construction: discovery only couples a test to
    // whatever repo it happens to run in (this repository ships its own
    // dogfood .cora.yaml, which once broke the max_findings cap test), and
    // mutating env to opt out is unsound with concurrent env readers in
    // parallel tests. A compile-time constant needs no synchronization.
    // The env var below stays as the escape hatch for embedded runs.
    if cfg!(test)
        || std::env::var("CORA_SKIP_PROJECT_CONFIG")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false)
    {
        return Ok(crate::config::schema::Config::default());
    }

    Ok(crate::config::loader::load_project_only(
        &std::env::current_dir()?,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_tools_returns_tools() {
        let tools = list_tools();
        assert!(tools.len() >= 5);
        assert!(tools.iter().any(|t| t.name == "cora.list_rules"));
        assert!(tools.iter().any(|t| t.name == "cora.check_snippet"));
    }

    #[test]
    fn handle_unknown_tool() {
        let result = handle_tool_call("cora.unknown", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn list_tools_includes_content_search() {
        let tools = list_tools();
        assert!(tools.iter().any(|t| t.name == "cora.content_search"));
    }

    #[test]
    fn content_search_missing_pattern_is_an_error() {
        let result = handle_tool_call("cora.content_search", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn content_search_returns_file_line_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("app.rs"),
            "let retry_limit = 3;\n// retry guard\n",
        )
        .unwrap();

        let result = content_search_in(
            dir.path(),
            &serde_json::json!({ "pattern": "retry", "case_sensitive": false }),
        );
        assert!(!result.is_error);
        let parsed: serde_json::Value =
            serde_json::from_str(&result.content[0].text).expect("valid JSON");
        assert_eq!(parsed[0]["file"], "app.rs");
        assert_eq!(parsed[0]["line"], 1);
        assert_eq!(parsed[1]["text"], "// retry guard");

        // limit is honored.
        let capped = content_search_in(
            dir.path(),
            &serde_json::json!({ "pattern": "retry", "limit": 1 }),
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&capped.content[0].text).expect("valid JSON");
        assert_eq!(parsed.as_array().unwrap().len(), 1);
    }

    #[test]
    fn handle_list_rules() {
        let result = handle_tool_call("cora.list_rules", &serde_json::json!({}));
        assert!(!result.is_error);
        assert!(result.content[0].text.contains("Rule Engine"));
        assert!(result.content[0].text.contains("Security Patterns"));
    }

    #[test]
    fn handle_check_snippet_clean() {
        let result = handle_tool_call(
            "cora.check_snippet",
            &serde_json::json!({"code": "let x = 1;", "language": "rs"}),
        );
        assert!(!result.is_error);
        assert!(result.content[0].text.contains("No issues"));
    }

    #[test]
    fn handle_check_snippet_secret() {
        let result = handle_tool_call(
            "cora.check_snippet",
            &serde_json::json!({"code": "key = 'AKIAIOSFODNN7EXAMPLE'", "language": "py"}),
        );
        assert!(!result.is_error);
        assert!(result.content[0].text.contains("issue"));
    }

    // ─── check_snippet through the shared pipeline (#610) ───
    // These call `check_snippet_with` with an explicit Config: no project
    // config discovery, no data dir.

    fn snippet_text(code: &str, lang: &str, config: &crate::config::schema::Config) -> String {
        let r = check_snippet_with(code, lang, config);
        assert!(!r.is_error);
        r.content[0].text.clone()
    }

    const AWS: &str = "key = 'AKIAIOSFODNN7EXAMPLE'";

    #[test]
    fn snippet_reports_secret_with_rule_id() {
        let cfg = crate::config::schema::Config::default();
        let text = snippet_text(AWS, "py", &cfg);
        assert!(text.contains("Found 1 issue(s)"), "{text}");
        assert!(text.contains("secrets/aws-access-key"), "{text}");
    }

    #[test]
    fn snippet_honors_ignore_rules() {
        let mut cfg = crate::config::schema::Config::default();
        cfg.ignore.rules = vec!["secrets/aws-access-key".to_string()];
        let text = snippet_text(AWS, "py", &cfg);
        assert!(text.contains("No issues"), "{text}");
    }

    #[test]
    fn snippet_honors_inline_cora_ignore() {
        let cfg = crate::config::schema::Config::default();
        let same_line = format!("{AWS}  # cora-ignore: secrets/aws-access-key");
        assert!(snippet_text(&same_line, "py", &cfg).contains("No issues"));
        let next_line = format!("# cora-ignore: secrets/aws-access-key\n{AWS}");
        assert!(snippet_text(&next_line, "py", &cfg).contains("No issues"));
        // A marker naming another rule does not hide it.
        let other = format!("{AWS}  # cora-ignore: crypto/md5-password");
        assert!(snippet_text(&other, "py", &cfg).contains("Found 1 issue(s)"));
    }

    #[test]
    fn snippet_applies_false_positive_filters() {
        let cfg = crate::config::schema::Config::default();
        for line in [
            "password = os.environ[\"DB_PASSWORD\"]",
            "const apiKey: string = process.env.API_KEY;",
            "password: ${DB_PASSWORD}",
        ] {
            assert!(
                snippet_text(line, "py", &cfg).contains("No issues"),
                "{line}"
            );
        }
        // A literal still fires.
        let hit = snippet_text("password = \"hunter2hunter2\"", "py", &cfg);
        assert!(hit.contains("Found"), "{hit}");
    }

    #[test]
    fn snippet_path_is_derived_from_language() {
        let cfg = crate::config::schema::Config::default();
        let text = snippet_text("let p = \"x\";\nlet h = md5(password);", "rs", &cfg);
        // The synthetic path carries the extension (shown in scanner bodies).
        assert!(text.contains("snippet.rs"), "{text}");
        // Hostile language values cannot escape the single path segment.
        let text = snippet_text("let h = md5(password);", "../../etc/x", &cfg);
        assert!(!text.contains("../"), "{text}");
    }

    #[test]
    fn snippet_respects_max_findings_and_reports_dropped() {
        let mut cfg = crate::config::schema::Config::default();
        cfg.rules_config.max_findings = 1;
        // Two Info-level findings: only noise is capped.
        let code = "// TODO: first\n// TODO: second";
        let text = snippet_text(code, "rs", &cfg);
        assert!(text.contains("Found 1 issue(s)"), "{text}");
        assert!(
            text.contains("1 more deterministic finding(s) not shown"),
            "{text}"
        );

        cfg.rules_config.max_findings = 0; // unlimited
        let text = snippet_text(code, "rs", &cfg);
        assert!(text.contains("Found 2 issue(s)"), "{text}");
        assert!(!text.contains("not shown"), "{text}");

        // Critical findings are never hidden, whatever the cap.
        cfg.rules_config.max_findings = 1;
        let secrets = "a = 'AKIAIOSFODNN7EXAMPLE'\nb = 'AKIAIOSFODNN7EXAMPLF'";
        let text = snippet_text(secrets, "py", &cfg);
        assert!(text.contains("Found 2 issue(s)"), "{text}");
        assert!(!text.contains("not shown"), "{text}");
    }

    #[test]
    fn handle_check_snippet_missing_code() {
        let result = handle_tool_call("cora.check_snippet", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_list_profiles() {
        let result = handle_tool_call("cora.list_profiles", &serde_json::json!({}));
        assert!(!result.is_error);
        assert!(result.content[0].text.contains("security-first"));
        assert!(result.content[0].text.contains("rust-strict"));
    }

    // ─── Code Intelligence Tool Tests ───

    #[test]
    fn list_tools_includes_code_intel() {
        let tools = list_tools();
        assert!(tools.iter().any(|t| t.name == "cora.search_symbols"));
        assert!(tools.iter().any(|t| t.name == "cora.find_callers"));
        assert!(tools.iter().any(|t| t.name == "cora.find_impact"));
        assert!(tools.iter().any(|t| t.name == "cora.find_affected_tests"));
        assert!(tools.iter().any(|t| t.name == "cora.index_status"));
    }

    #[test]
    fn handle_index_status_no_index() {
        // From test dir, there should be no index
        let result = handle_tool_call("cora.index_status", &serde_json::json!({}));
        // May error if no index — that's acceptable
        assert!(result.is_error || result.content[0].text.contains("total_symbols"));
    }

    /// Regression (#522): when the resolved project has zero symbols but the
    /// global DB holds data for other roots, index_status must carry a hint
    /// naming those roots instead of silently reporting zeros.
    #[test]
    fn project_root_mismatch_hint_on_zero_symbol_project() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::index::schema::run_migrations(&conn).unwrap();

        let indexed_pid =
            crate::index::schema::get_or_create_project(&conn, "/workspace/uteke").unwrap();
        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, signature, language, project_id)
             VALUES ('alpha', 'function', 'lib.rs', 1, '', 'rust', ?1)",
            [indexed_pid],
        )
        .unwrap();
        let empty_pid =
            crate::index::schema::get_or_create_project(&conn, "/workspace/uteke/crates/app")
                .unwrap();

        let hint = project_root_mismatch_hint(&conn, empty_pid, 0);
        assert!(
            hint.is_some(),
            "zero-symbol project beside an indexed one must hint"
        );
        let hint = hint.unwrap();
        assert!(
            hint.contains("/workspace/uteke"),
            "hint should name the root that actually holds data: {hint}"
        );
        assert!(
            hint.contains("(1 symbols)"),
            "hint should include counts: {hint}"
        );

        // Happy paths produce no hint.
        assert!(project_root_mismatch_hint(&conn, empty_pid, 5).is_none());
        assert!(project_root_mismatch_hint(&conn, indexed_pid, 1).is_none());
    }

    #[test]
    fn handle_search_symbols_missing_query() {
        let result = handle_tool_call("cora.search_symbols", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_find_callers_missing_symbol() {
        let result = handle_tool_call("cora.find_callers", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_find_impact_missing_symbol() {
        let result = handle_tool_call("cora.find_impact", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_find_affected_tests_missing_files() {
        let result = handle_tool_call("cora.find_affected_tests", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_find_affected_tests_empty_files() {
        let result = handle_tool_call(
            "cora.find_affected_tests",
            &serde_json::json!({"files": []}),
        );
        assert!(result.is_error);
    }

    // ─── Phase 2 Tool Tests ───

    #[test]
    fn list_tools_includes_phase2() {
        let tools = list_tools();
        assert!(tools.iter().any(|t| t.name == "cora.review_diff"));
        assert!(tools.iter().any(|t| t.name == "cora.get_debt"));
    }

    #[test]
    fn handle_review_diff_missing_diff() {
        let result = handle_tool_call("cora.review_diff", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_review_diff_empty_diff() {
        let result = handle_tool_call("cora.review_diff", &serde_json::json!({"diff": ""}));
        assert!(result.is_error);
    }

    #[test]
    fn handle_get_debt_returns_data_or_error() {
        let result = handle_tool_call("cora.get_debt", &serde_json::json!({}));
        // Should either return data or error (no snapshots)
        // Accept any non-panic result — debt state depends on environment
        let _ = result;
    }

    // ─── Phase 3 Tool Tests ───

    #[test]
    fn list_tools_includes_phase3() {
        let tools = list_tools();
        assert!(tools.iter().any(|t| t.name == "cora.get_project_info"));
        assert!(tools.iter().any(|t| t.name == "cora.get_memory"));
    }

    #[test]
    fn handle_get_project_info() {
        let result = handle_tool_call("cora.get_project_info", &serde_json::json!({}));
        assert!(!result.is_error);
        assert!(result.content[0].text.contains("repository"));
        assert!(result.content[0].text.contains("cora_version"));
    }

    #[test]
    fn handle_get_memory_missing_query() {
        let result = handle_tool_call("cora.get_memory", &serde_json::json!({}));
        assert!(result.is_error);
    }

    #[test]
    fn find_affected_tests_rejects_too_many_files() {
        let files: Vec<String> = (0..=crate::index::queries::MAX_AFFECTED_FILES)
            .map(|i| format!("f{i}.rs"))
            .collect();
        let result = handle_tool_call(
            "cora.find_affected_tests",
            &serde_json::json!({ "files": files }),
        );
        assert!(result.is_error);
        assert!(result.content[0].text.contains("maximum"));
    }

    #[test]
    fn numeric_params_are_clamped() {
        let p = serde_json::json!({"limit": 1_000_000, "depth": 99});
        assert_eq!(clamped_u64(&p, "limit", 50, MAX_LIMIT), MAX_LIMIT);
        assert_eq!(clamped_u64(&p, "depth", 3, MAX_DEPTH), MAX_DEPTH);
        assert_eq!(clamped_u64(&p, "missing", 7, MAX_LIMIT), 7);
    }

    #[test]
    fn review_diff_rejects_oversized_diff() {
        let diff = "x".repeat(MAX_DIFF_BYTES + 1);
        let result = handle_tool_call("cora.review_diff", &serde_json::json!({ "diff": diff }));
        assert!(result.is_error);
        assert!(result.content[0].text.contains("too large"));
    }

    #[test]
    fn install_requires_confirm_to_write() {
        let result = handle_tool_call("cora.install", &serde_json::json!({}));
        assert!(result.is_error);
        assert!(result.content[0].text.contains("confirm"));
    }

    #[test]
    fn install_rejects_unknown_agents() {
        let result = handle_tool_call(
            "cora.install",
            &serde_json::json!({"agents": "cursor,../../etc", "confirm": true}),
        );
        assert!(result.is_error);
        assert!(result.content[0].text.contains("Unknown agent"));
    }

    #[test]
    fn get_debt_schema_advertises_no_unused_params() {
        let tools = list_tools();
        let t = tools.iter().find(|t| t.name == "cora.get_debt").unwrap();
        assert!(t.input_schema["properties"].as_object().unwrap().is_empty());
    }

    #[test]
    fn total_tool_count() {
        let tools = list_tools();
        // Phase 1 (5) + code intel (5) + Phase 2 (2) + Phase 3 (3) + content_search (1)
        // + install (1) + dead_code (1) + query (1) + agent-as-reviewer (4) = 23
        assert_eq!(tools.len(), 23);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn block_on_works_from_inside_a_runtime() {
        // Regression: tool handlers run on a tokio runtime thread (the server
        // is `#[tokio::main]`); a bare `MCP_RUNTIME.block_on` panicked there.
        assert_eq!(block_on(async { 1 + 1 }), 2);
    }

    #[test]
    fn block_on_works_outside_a_runtime() {
        assert_eq!(block_on(async { 2 + 2 }), 4);
    }

    // ─── #724: get_debt reads the review history from cora.db ───

    #[test]
    fn get_debt_without_history_says_so() {
        let r = debt_report_result(&[]);
        assert!(!r.is_error);
        assert!(r.content[0].text.contains("No review history found"));
    }

    #[test]
    fn get_debt_reports_the_loaded_snapshots() {
        use crate::engine::debt_tracker::DebtSnapshot;
        use crate::engine::types::{ReviewIssue, Severity};
        let issue =
            ReviewIssue::new("a.rs", Some(1), Severity::Major, "t").with_type("bugs".to_string());
        let snap = DebtSnapshot::from_review(&[issue], None, None, None, 1, None, None);
        let r = debt_report_result(&[snap]);
        assert!(!r.is_error);
        let v: serde_json::Value = serde_json::from_str(&r.content[0].text).unwrap();
        assert_eq!(v["total_reviews"], 1);
        assert_eq!(v["total_findings"], 1);
    }
}
