//! Simplified graph query DSL for the code graph.
//!
//! Parse simple patterns like:
//! - `"main -> *"` — all symbols called by main (outgoing CALLS)
//! - `"* -> main"` — all symbols that call main (incoming CALLERS)
//! - `"main <- *"` — the same, written the other way round
//! - `"main -> serve"` — the calls of serve in main
//! - `"main"` — both directions

use crate::index::std_names::is_std_method;
use rusqlite::Connection;
use std::collections::HashMap;

/// Parsed graph query pattern.
#[derive(Debug, Clone)]
pub enum QueryPattern {
    /// `source -> target`: who calls what. Each side is a name or `*`.
    Calls { source: String, target: String },
    /// A single name: the calls it makes and the calls to it.
    Symbol(String),
}

/// Parse a graph query pattern string: `"A -> B"`, `"B <- A"` (the same) or `"A"`.
pub fn parse_query(input: &str) -> anyhow::Result<QueryPattern> {
    let input = input.trim();
    let calls = |source: &str, target: &str| {
        let (source, target) = (source.trim(), target.trim());
        if source.is_empty() || target.is_empty() {
            anyhow::bail!("Invalid query pattern: expected 'SOURCE -> TARGET', with * for any");
        }
        Ok(QueryPattern::Calls {
            source: source.to_string(),
            target: target.to_string(),
        })
    };
    if let Some((source, target)) = input.split_once("->") {
        calls(source, target)
    } else if let Some((target, source)) = input.split_once("<-") {
        calls(source, target)
    } else if input.is_empty() {
        anyhow::bail!("Empty query pattern");
    } else {
        Ok(QueryPattern::Symbol(input.to_string()))
    }
}

/// Upper bound on rows fetched before std names are filtered out and the
/// result is cut to `limit`.
const STD_FILTER_FETCH_CAP: usize = 10_000;

/// Should `name` be hidden from results? Only std-looking names that the
/// project does not define itself, and that the pattern did not ask for.
fn is_hidden_std(
    conn: &Connection,
    project_id: i64,
    pattern: &QueryPattern,
    name: &str,
    defined_cache: &mut HashMap<String, bool>,
) -> bool {
    let asked_for = match pattern {
        QueryPattern::Calls { source, target } => name == source || name == target,
        QueryPattern::Symbol(symbol) => name == symbol,
    };
    if !is_std_method(name) || asked_for {
        return false;
    }
    let defined = *defined_cache.entry(name.to_string()).or_insert_with(|| {
        conn.query_row(
            "SELECT 1 FROM symbols WHERE project_id = ?1 AND name = ?2 LIMIT 1",
            rusqlite::params![project_id, name],
            |_| Ok(()),
        )
        .is_ok()
    });
    !defined
}

/// Rows of a graph query plus how many std/core names were left out.
#[derive(Debug, Clone, Default)]
pub struct QueryResults {
    pub items: Vec<serde_json::Value>,
    /// Number of result rows hidden because they are std/core method names.
    pub hidden_std: usize,
}

/// Execute a parsed query against the symbol index.
///
/// Each item is a JSON object `{symbol, kind, file, line}`; for a single name,
/// `kind` says whether it is a `callee` or a `caller`. Unless
/// `include_std` is set, std/core method names (see [`crate::index::std_names`]) the
/// project does not define are dropped before `limit` is applied.
pub fn execute_query(
    pattern: &QueryPattern,
    project_id: i64,
    conn: &Connection,
    limit: usize,
    include_std: bool,
) -> anyhow::Result<QueryResults> {
    // Rows are filtered below, so more than `limit` are needed.
    let fetch_limit = limit.max(STD_FILTER_FETCH_CAP);
    let fetched = match pattern {
        QueryPattern::Calls { source, target } => match (source.as_str(), target.as_str()) {
            ("*", "*") => functions(project_id, conn, fetch_limit)?,
            ("*", target) => callers(project_id, conn, target, "", fetch_limit)?,
            (source, target) => {
                let mut calls = callees(project_id, conn, source, "", fetch_limit)?;
                calls.retain(|c| target == "*" || c["symbol"] == target);
                calls
            }
        },
        QueryPattern::Symbol(symbol) => {
            let mut calls = callees(project_id, conn, symbol, "callee", fetch_limit)?;
            calls.extend(callers(project_id, conn, symbol, "caller", fetch_limit)?);
            calls
        }
    };

    let mut out = QueryResults::default();
    let mut defined_cache = HashMap::new();
    for item in fetched {
        let name = item.get("symbol").and_then(|v| v.as_str()).unwrap_or("");
        if !include_std && is_hidden_std(conn, project_id, pattern, name, &mut defined_cache) {
            out.hidden_std += 1;
        } else if out.items.len() < limit {
            out.items.push(item);
        }
    }
    Ok(out)
}

fn item(symbol: &str, kind: &str, file: &str, line: u32) -> serde_json::Value {
    serde_json::json!({ "symbol": symbol, "kind": kind, "file": file, "line": line })
}

/// The functions of the project.
fn functions(
    project_id: i64,
    conn: &Connection,
    limit: usize,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut stmt = conn.prepare(
        "SELECT name, kind, file, line FROM symbols
         WHERE project_id = ?1 AND kind IN ('function', 'procedure')
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![project_id, limit as i64], |row| {
        let (name, kind, file): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok(item(&name, &kind, &file, row.get(3)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn callees(
    project_id: i64,
    conn: &Connection,
    symbol: &str,
    kind: &str,
    limit: usize,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let found = crate::index::graph::find_callees(conn, project_id, symbol, limit)?;
    Ok(found
        .iter()
        .map(|c| item(&c.callee, kind, &c.file, c.line))
        .collect())
}

fn callers(
    project_id: i64,
    conn: &Connection,
    symbol: &str,
    kind: &str,
    limit: usize,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let found = crate::index::graph::find_callers(conn, project_id, symbol, limit)?;
    Ok(found
        .iter()
        .map(|c| item(&c.caller, kind, &c.file, c.line))
        .collect())
}

/// CLI entry point for `cora query`.
///
/// Opens the global index, resolves project, parses pattern, executes, and formats output.
pub fn execute_query_cli(
    pattern_str: &str,
    json_flag: bool,
    limit: usize,
    include_std: bool,
) -> anyhow::Result<String> {
    let (conn, project_id, _root) =
        crate::engine::index_bridge::IndexBridge::open_or_create_cwd()?.into_strict_parts()?;

    let pattern = parse_query(pattern_str)?;
    let results = execute_query(&pattern, project_id, &conn, limit, include_std)?;

    if json_flag {
        Ok(serde_json::to_string_pretty(&results.items)?)
    } else {
        format_results(&pattern, &results)
    }
}

/// Format query results as human-readable text.
fn format_results(pattern: &QueryPattern, results: &QueryResults) -> anyhow::Result<String> {
    let arr = &results.items;
    let hidden_note = if results.hidden_std > 0 {
        format!(
            "{} std/core method calls hidden (use --include-std to show)",
            results.hidden_std
        )
    } else {
        String::new()
    };

    if arr.is_empty() {
        let mut msg = format!(
            "No results found for pattern: {}",
            describe_pattern(pattern)
        );
        if !hidden_note.is_empty() {
            msg.push_str(&format!("\n{hidden_note}"));
        }
        return Ok(msg);
    }

    let mut lines = Vec::new();
    lines.push(format!(
        "Graph query: {} ({})",
        describe_pattern(pattern),
        arr.len()
    ));
    lines.push("─────────────────────────────────────".to_string());

    for item in arr {
        let symbol = item.get("symbol").and_then(|v| v.as_str()).unwrap_or("?");
        let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let file = item.get("file").and_then(|v| v.as_str()).unwrap_or("?");
        let line = item.get("line").and_then(|v| v.as_i64()).unwrap_or(0);

        if !kind.is_empty() {
            lines.push(format!("  {} {} {}:{}", kind, symbol, file, line));
        } else {
            lines.push(format!("  {} {}:{}", symbol, file, line));
        }
    }
    if !hidden_note.is_empty() {
        lines.push(format!("  ({hidden_note})"));
    }

    Ok(lines.join("\n"))
}

/// Describe the pattern for display.
fn describe_pattern(pattern: &QueryPattern) -> String {
    match pattern {
        QueryPattern::Calls { source, target } => match (source.as_str(), target.as_str()) {
            ("*", "*") => "all functions".to_string(),
            ("*", target) => format!("callers of {target}"),
            (source, "*") => format!("callees of {source}"),
            (source, target) => format!("{source} -> {target}"),
        },
        QueryPattern::Symbol(symbol) => format!("callees and callers of {symbol}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(input: &str) -> (String, String) {
        match parse_query(input).unwrap() {
            QueryPattern::Calls { source, target } => (source, target),
            QueryPattern::Symbol(symbol) => panic!("{symbol} is not a pattern of calls"),
        }
    }

    #[test]
    fn parse_patterns() {
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(calls("main -> *"), pair("main", "*"));
        assert_eq!(calls("* -> main"), pair("*", "main"));
        assert_eq!(calls("main <- *"), pair("*", "main"));
        assert_eq!(calls("App->login"), pair("App", "login"));
        assert!(
            matches!(parse_query(" MyStruct ").unwrap(), QueryPattern::Symbol(s) if s == "MyStruct")
        );
    }

    #[test]
    fn parse_a_missing_side_fails() {
        assert!(parse_query("main ->").is_err());
        assert!(parse_query("<- main").is_err());
    }

    #[test]
    fn parse_empty_fails() {
        assert!(parse_query("").is_err());
        assert!(parse_query("  ").is_err());
    }

    fn mem_conn() -> (Connection, i64) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::index::schema::run_migrations(&conn).unwrap();
        let pid = crate::index::schema::get_or_create_project(&conn, "/tmp/query-test").unwrap();
        (conn, pid)
    }

    fn edge(caller: &str, callee: &str, line: u32) -> crate::index::graph::CallEdge {
        crate::index::graph::CallEdge {
            caller: caller.into(),
            callee: callee.into(),
            file: "src/main.rs".into(),
            line,
        }
    }

    fn symbols_of(r: &QueryResults) -> Vec<&str> {
        r.items
            .iter()
            .map(|v| v["symbol"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn std_methods_hidden_by_default_and_shown_with_include_std() {
        let (conn, pid) = mem_conn();
        crate::index::graph::store_edges(
            &conn,
            &[
                edge("main", "unwrap", 1),
                edge("main", "clone", 2),
                edge("main", "run_server", 3),
            ],
            pid,
        )
        .unwrap();
        let pat = parse_query("main -> *").unwrap();

        let hidden = execute_query(&pat, pid, &conn, 50, false).unwrap();
        assert_eq!(symbols_of(&hidden), vec!["run_server"]);
        assert_eq!(hidden.hidden_std, 2);

        let all = execute_query(&pat, pid, &conn, 50, true).unwrap();
        assert_eq!(all.items.len(), 3);
        assert_eq!(all.hidden_std, 0);
    }

    #[test]
    fn project_defined_std_name_is_not_hidden() {
        let (conn, pid) = mem_conn();
        conn.execute(
            "INSERT INTO symbols (name, kind, file, line, project_id)
             VALUES ('new', 'function', 'src/a.rs', 1, ?1)",
            rusqlite::params![pid],
        )
        .unwrap();
        crate::index::graph::store_edges(
            &conn,
            &[edge("main", "new", 1), edge("main", "unwrap", 2)],
            pid,
        )
        .unwrap();
        let pat = parse_query("main -> *").unwrap();
        let r = execute_query(&pat, pid, &conn, 50, false).unwrap();
        assert_eq!(symbols_of(&r), vec!["new"]);
        assert_eq!(r.hidden_std, 1);
    }

    #[test]
    fn std_filter_runs_before_limit() {
        let (conn, pid) = mem_conn();
        let mut edges: Vec<_> = (0..5).map(|i| edge("main", "unwrap", i)).collect();
        edges.push(edge("main", "real_work", 10));
        crate::index::graph::store_edges(&conn, &edges, pid).unwrap();
        let pat = parse_query("main -> *").unwrap();
        // With limit 1 the std rows must not crowd out the real callee.
        let r = execute_query(&pat, pid, &conn, 1, false).unwrap();
        assert_eq!(symbols_of(&r), vec!["real_work"]);
    }

    #[test]
    fn explicitly_queried_std_name_is_kept() {
        let (conn, pid) = mem_conn();
        crate::index::graph::store_edges(&conn, &[edge("main", "unwrap", 1)], pid).unwrap();
        let pat = parse_query("main -> unwrap").unwrap();
        let r = execute_query(&pat, pid, &conn, 50, false).unwrap();
        assert_eq!(symbols_of(&r), vec!["unwrap"]);
    }

    fn run(query: &str, limit: usize, include_std: bool) -> Vec<(String, String)> {
        let (conn, pid) = mem_conn();
        crate::index::graph::store_edges(
            &conn,
            &[
                edge("main", "serve", 1),
                edge("main", "login", 2),
                edge("login", "check", 3),
                edge("signup", "check", 4),
            ],
            pid,
        )
        .unwrap();
        let pattern = parse_query(query).unwrap();
        let text = |v: &serde_json::Value| v.as_str().unwrap().to_string();
        execute_query(&pattern, pid, &conn, limit, include_std)
            .unwrap()
            .items
            .iter()
            .map(|v| (text(&v["symbol"]), text(&v["kind"])))
            .collect()
    }

    fn names(query: &str) -> Vec<String> {
        run(query, 50, false).into_iter().map(|(n, _)| n).collect()
    }

    /// #906: the name was ignored, and every function came back.
    #[test]
    fn star_to_a_name_lists_its_callers() {
        assert_eq!(names("* -> check"), ["login", "signup"]);
        assert_eq!(names("* -> nobody"), [""; 0]);
    }

    /// #906: `a <- b` reads as `b -> a`.
    #[test]
    fn a_reversed_arrow_is_the_same_question() {
        assert_eq!(names("check <- *"), ["login", "signup"]);
        assert_eq!(names("* <- main"), ["serve", "login"]);
        assert_eq!(names("login <- main"), ["login"]);
        assert_eq!(names("main <- login"), [""; 0]);
    }

    #[test]
    fn a_single_name_lists_both_directions() {
        let found = run("login", 50, false);
        let found: Vec<_> = found
            .iter()
            .map(|(n, k)| (n.as_str(), k.as_str()))
            .collect();
        assert_eq!(found, [("check", "callee"), ("main", "caller")]);
    }

    /// The limit counts the results, not the calls that were looked at.
    #[test]
    fn a_call_beyond_the_limit_is_found() {
        assert_eq!(run("main -> login", 1, true).len(), 1);
    }
}
