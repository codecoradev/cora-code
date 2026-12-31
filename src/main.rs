use anyhow::{Context, Result};
use clap::Parser;
use colored::Colorize;
use tracing::Level;
use tracing_subscriber::FmtSubscriber;

mod commands;
mod config;
mod data_dir;
mod embed;
mod engine;
mod error;
mod formatters;
mod git;
mod hook;
mod http;
mod index;
mod mcp;
mod progress;

use commands::{
    auth, commit_cmd, completion, config_cmd, debt, hook_cmd, init, profile, providers, review,
    scan, upload,
};
use config::loader;
use engine::judge;
use engine::memory;
use formatters::OutputFormat;

use commands::cli::{
    AuthAction, Cli, Command, ConfigAction, GlobalOptions, HookAction, ProfileAction,
};

/// Format bytes as human-readable string.
/// Strict open of the index for read-only CLI arms: prints a friendly hint and
/// exits when no index exists yet.
fn open_index_strict_or_exit() -> Result<(rusqlite::Connection, i64, std::path::PathBuf)> {
    match engine::index_bridge::IndexBridge::open_strict_cwd() {
        Ok(bridge) => bridge.into_strict_parts(),
        Err(e)
            if e.downcast_ref::<engine::index_bridge::NoIndexError>()
                .is_some() =>
        {
            eprintln!("{}", "No index found. Run `cora index` first.".yellow());
            std::process::exit(1);
        }
        Err(e) => Err(e),
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// `cora ... | head -1` closes our output early. `println!` panics then; end
/// without a message instead, with the status a shell shows for a program
/// stopped by SIGPIPE (#899). Every other panic is reported as usual.
fn exit_quietly_on_closed_pipe() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let closed_pipe = info
            .payload()
            .downcast_ref::<String>()
            .is_some_and(|message| {
                message.starts_with("failed printing to std") && message.contains("Broken pipe")
            });
        if closed_pipe {
            std::process::exit(141);
        }
        report(info);
    }));
}

#[allow(clippy::too_many_lines)]
#[tokio::main]
async fn main() -> Result<()> {
    exit_quietly_on_closed_pipe();

    let mut cli = Cli::parse();
    if cli.global.format.as_deref() == Some("json") {
        cli.command.print_json();
    }

    // Set up logging based on verbosity
    let log_level = if cli.global.verbose {
        Level::DEBUG
    } else {
        Level::WARN
    };

    let subscriber = FmtSubscriber::builder()
        .with_max_level(log_level)
        .with_target(false)
        .with_writer(std::io::stderr) // logs/warns must go to stderr, not stdout
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("cora=warn")),
        )
        .finish();

    tracing::subscriber::set_global_default(subscriber)?;

    // Handle --no-color
    if cli.global.no_color {
        colored::control::set_override(false);
    }

    // Background update check (non-blocking, cached 24h).
    // Skip for `upgrade` command itself and when `--no-update-check` is set.
    let skip_update_check = matches!(cli.command, Command::Upgrade { .. })
        || std::env::var("CORA_NO_UPDATE_CHECK")
            .map(|v| v == "1" || v == "true")
            .unwrap_or(false);
    if !skip_update_check {
        commands::update_check::spawn_background_check(true);
    }

    // Dispatch based on subcommand
    let exit_code = match cli.command {
        Command::Index {
            stats: show_stats,
            prune,
            rebuild,
            watch,
            verbose,
        } => {
            commands::index_cmd::run_index(
                &commands::index_cmd::IndexOptions {
                    stats: show_stats,
                    prune,
                    rebuild,
                    watch,
                    verbose: verbose || cli.global.verbose,
                },
                cli.global.config.as_deref(),
            )?;
            0
        }

        Command::Explore {
            query,
            kind,
            file,
            language,
            limit,
            docs,
            no_semantic,
            json,
        } => {
            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;

            let sym_kind = match kind.as_deref() {
                None => None,
                Some(k) => match index::SymbolKind::parse(k) {
                    Some(parsed) => Some(parsed),
                    None => {
                        eprintln!(
                            "{}",
                            format!(
                                "Unknown --kind '{k}'. Valid kinds: {}",
                                index::SymbolKind::valid_list()
                            )
                            .red()
                        );
                        std::process::exit(2);
                    }
                },
            };

            let semantic_text = query.clone().filter(|t| t.split_whitespace().count() >= 2);
            let semantic_kind = kind.clone();
            let semantic_file = file.clone();
            let semantic_wanted = !no_semantic && semantic_text.is_some() && language.is_none();

            let q = index::SymbolQuery {
                text: query,
                kind: sym_kind,
                file_prefix: file,
                language,
                limit,
                include_docs: docs,
            };

            let outcome = index::search_with_total(&conn, project_id, &q)?;
            let total = outcome.total;
            let results = outcome.results;

            // A question rarely has every word in one symbol name. When the
            // keyword search leaves room, complete it with matches by meaning
            // (the same hybrid `cora brain` uses), listed separately.
            let semantic: Vec<index::brain::BrainResult> = match (&semantic_text, semantic_wanted) {
                (Some(text), true) if results.len() < limit => {
                    index::session::configure_for_search(index::session::ConfigSource::Full(
                        cli.global.config.as_deref(),
                    ));
                    let seen: std::collections::HashSet<i64> =
                        results.iter().map(|r| r.symbol.id).collect();
                    index::brain::semantic_matches(
                        &conn,
                        project_id,
                        text,
                        &seen,
                        semantic_kind.as_deref(),
                        semantic_file.as_deref(),
                        limit - results.len(),
                    )
                }
                _ => Vec::new(),
            };

            if json {
                let json_results: Vec<serde_json::Value> = results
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
                            "via": "keyword",
                        })
                    })
                    .chain(semantic.iter().map(|r| {
                        serde_json::json!({
                            "name": r.name,
                            "kind": r.kind,
                            "file": r.file,
                            "line": r.line,
                            "signature": r.signature,
                            "score": r.score,
                            "via": "semantic",
                        })
                    }))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&json_results)?);
                if total > results.len() {
                    eprintln!(
                        "{}",
                        commands::index_cmd::explore_header(results.len(), total).dimmed()
                    );
                }
            } else if results.is_empty() && semantic.is_empty() {
                eprintln!("{}", "No symbols found.".yellow());
            } else {
                if !results.is_empty() {
                    println!(
                        "{}",
                        commands::index_cmd::explore_header(results.len(), total).cyan()
                    );
                    println!(
                        "{}",
                        "───────────────────────────────────────────────".dimmed()
                    );
                    for r in &results {
                        println!(
                            "  {} {} {}:{}",
                            r.symbol.kind.as_str().blue(),
                            r.symbol.qualified_name().white().bold(),
                            r.symbol.file.dimmed(),
                            r.symbol.line
                        );
                        if let Some(sig) = r.symbol.signature.lines().next().map(str::trim) {
                            if !sig.is_empty() {
                                println!("    {} {}", "→".dimmed(), sig.dimmed());
                            }
                        }
                    }
                }
                if !semantic.is_empty() {
                    println!(
                        "{}",
                        format!("{} matches by meaning (not by name):", semantic.len()).cyan()
                    );
                    for r in &semantic {
                        println!(
                            "  {} {} {}:{}",
                            r.kind.blue(),
                            r.name.white().bold(),
                            r.file.dimmed(),
                            r.line
                        );
                        if let Some(sig) = r.signature.lines().next().map(str::trim) {
                            if !sig.is_empty() {
                                println!("    {} {}", "→".dimmed(), sig.dimmed());
                            }
                        }
                    }
                }
            }
            0
        }

        Command::Callers {
            symbol,
            limit,
            strict,
            json,
        } => {
            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;
            let callers =
                index::graph::find_callers_opts(&conn, project_id, &symbol, limit, strict)?;

            // Cross-project fallback: if no callers in current project,
            // search across all indexed projects.
            let cross_project_results = if callers.is_empty() {
                let cp = index::graph::find_callers_cross_project(&conn, &symbol, limit)?;
                if !cp.is_empty() {
                    if !json {
                        eprintln!(
                            "{}",
                            format!(
                                "No callers in current project. Found {} in other project(s):",
                                cp.len()
                            )
                            .yellow()
                        );
                    }
                    Some(cp)
                } else {
                    None
                }
            } else {
                None
            };

            if json {
                if let Some(ref cp) = cross_project_results {
                    println!("{}", serde_json::to_string_pretty(cp)?);
                } else {
                    println!("{}", serde_json::to_string_pretty(&callers)?);
                }
            } else if callers.is_empty() && cross_project_results.is_some() {
                let cp = cross_project_results.as_ref().unwrap();
                println!(
                    "{}",
                    format!("Callers of '{symbol}' ({}):", cp.len()).cyan()
                );
                println!("{}", "─".repeat(50).dimmed());
                for c in cp {
                    println!(
                        "  {} {}:{}  {}",
                        c.caller.white().bold(),
                        c.file.dimmed(),
                        c.line,
                        c.project_root.dimmed().italic(),
                    );
                }
            } else if callers.is_empty() {
                eprintln!("{}", format!("No callers found for '{symbol}'.").yellow());
            } else {
                println!(
                    "{}",
                    format!("Callers of '{symbol}' ({}):", callers.len()).cyan()
                );
                println!("{}", "─".repeat(50).dimmed());
                for c in &callers {
                    // The caller's parent scope (impl type for methods), so two
                    // same-named callers are told apart (#807).
                    let name = match &c.caller_type {
                        Some(t) => format!("{t}::{}", c.caller),
                        None => c.caller.clone(),
                    };
                    println!("  {} {}:{}", name.white().bold(), c.file.dimmed(), c.line);
                }
            }
            0
        }

        Command::Impact {
            symbol,
            depth,
            json,
        } => {
            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;
            let impact = index::graph::impact_analysis(&conn, project_id, &symbol, depth)?;

            if json {
                println!("{}", serde_json::to_string_pretty(&impact)?);
            } else if impact.is_empty() {
                eprintln!("{}", format!("No impact found for '{}'.", symbol).yellow());
            } else {
                println!(
                    "{}",
                    format!(
                        "Impact of changing '{}' ({} affected):",
                        symbol,
                        impact.len()
                    )
                    .cyan()
                );
                println!("{}", "\u{2500}".repeat(50).dimmed());
                let mut prev_depth = 0;
                for node in &impact {
                    if node.depth != prev_depth {
                        prev_depth = node.depth;
                        println!("  {}", format!("depth {}", node.depth).blue().bold());
                    }
                    println!(
                        "    {} {}:{}",
                        node.qualified_name().white(),
                        node.file.dimmed(),
                        node.line
                    );
                }
            }
            0
        }

        Command::Trace {
            symbol,
            direction,
            depth,
            strict,
            json,
        } => {
            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;

            let dir = match direction.as_str() {
                "incoming" => index::graph::TraceDirection::Incoming,
                _ => index::graph::TraceDirection::Outgoing,
            };

            let nodes =
                index::graph::trace_path_opts(&conn, project_id, &symbol, depth, dir, strict)?;

            if json {
                println!("{}", serde_json::to_string_pretty(&nodes)?);
            } else if nodes.is_empty() {
                eprintln!("{}", format!("No trace results for '{symbol}'.").yellow());
            } else {
                let dir_label = match dir {
                    index::graph::TraceDirection::Outgoing => "calls",
                    index::graph::TraceDirection::Incoming => "called by",
                };
                println!(
                    "{}",
                    format!(
                        "Trace from '{}' ({}, {} nodes):",
                        symbol,
                        dir_label,
                        nodes.len()
                    )
                    .cyan()
                );
                println!("{}", "─".repeat(60).dimmed());
                let mut prev_depth = 0u32;
                for node in &nodes {
                    if node.depth != prev_depth {
                        prev_depth = node.depth;
                        println!("  {}", format!("depth {}", node.depth).blue().bold());
                    }
                    let indent = "  ".repeat(node.depth as usize + 1);
                    let kind_tag = format!("[{}]", node.kind).dimmed();
                    println!(
                        "  {}{} {} {}:{}",
                        indent,
                        node.symbol.white().bold(),
                        kind_tag,
                        node.file.dimmed(),
                        node.line
                    );
                }
            }
            0
        }

        Command::Arch { depth, json } => {
            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;

            let overview = index::arch::arch_overview(&conn, project_id, depth)?;

            if json {
                println!("{}", serde_json::to_string_pretty(&overview)?);
            } else {
                println!("{}", "ARCHITECTURE OVERVIEW".cyan().bold());
                println!("{}", "─".repeat(50).dimmed());
                println!();
                println!("{}", index::arch::format_text(&overview, 20));
                println!();
                if !overview.edge_counts.is_empty() {
                    println!("  {}", "EDGE DISTRIBUTION".cyan().bold());
                    println!("  {}", "─".repeat(45).dimmed());
                    for (kind, count) in &overview.edge_counts {
                        println!("  {:<20} {:>6}", kind, count);
                    }
                }
            }
            0
        }

        Command::Brain { query, limit, json } => {
            let query_str = query.join(" ");
            if query_str.trim().is_empty() {
                eprintln!("{}", "Usage: cora brain <query>".yellow());
                std::process::exit(1);
            }

            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;

            // Config → embedding backend → vector store (shared session step).
            index::session::configure_for_search(index::session::ConfigSource::Full(
                cli.global.config.as_deref(),
            ));
            let report = index::brain::brain_search_report(
                &conn,
                project_id,
                &query_str,
                limit,
                index::brain::QueryKind::Question,
            )?;
            let diag = &report.diagnostics;
            let results = report.results;

            // Which signals answered, and which cannot be trusted, always go to
            // stderr so `--json` output stays a plain array.
            eprintln!(
                "{}",
                format!(
                    "signals: keyword={} text={} vector={} graph={} (terms: {})",
                    diag.fts_hits,
                    diag.text_hits,
                    diag.vector_hits,
                    diag.graph_hits,
                    diag.terms.join(", ")
                )
                .dimmed()
            );
            for w in diag.warnings() {
                eprintln!("{} {}", "warning:".yellow(), w);
            }

            if json {
                println!("{}", serde_json::to_string_pretty(&results)?);
            } else if results.is_empty() {
                println!("{}", "No results found.".dimmed());
            } else {
                println!(
                    "{} {} results for '{}'",
                    "🧠".magenta(),
                    results.len().to_string().bold(),
                    query_str
                );
                println!("{}", "─".repeat(60).dimmed());
                for r in &results {
                    let signals = r.signals.join(",");
                    let score = format!("{:.4}", r.score);
                    println!(
                        "  {:<40} {:<15} {} {}",
                        format!("{} ({})", r.name, r.file).green(),
                        format!("[{}]", r.kind).dimmed(),
                        format!("score={}", score).cyan(),
                        format!("signals={}", signals).dimmed(),
                    );
                }
            }
            0
        }

        Command::Grep {
            pattern,
            regex,
            ignore_case,
            glob,
            max_results,
        } => commands::grep_cmd::run(&commands::grep_cmd::GrepOptions {
            pattern,
            is_regex: regex,
            ignore_case,
            globs: glob,
            max_results,
        })?,

        Command::Affected {
            files,
            stdin,
            filter,
            depth,
            limit,
            json,
        } => {
            let (conn, project_id, _project_root) = open_index_strict_or_exit()?;

            // Gather changed files
            let mut changed: Vec<String> = files;
            if stdin {
                use std::io::BufRead;
                let stdin = std::io::stdin();
                for line in stdin.lock().lines().map_while(Result::ok) {
                    let trimmed = line.trim().to_string();
                    if !trimmed.is_empty() {
                        changed.push(trimmed);
                    }
                }
            }

            if changed.is_empty() {
                // Fallback: get from git diff
                let output = std::process::Command::new("git")
                    .args(["-c", "core.quotePath=false", "diff", "--name-only", "HEAD"])
                    .output()?;
                let stdout = String::from_utf8_lossy(&output.stdout);
                changed = stdout
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
            }

            if changed.is_empty() {
                eprintln!("{}", "No changed files detected.".yellow());
                std::process::exit(0);
            }

            let opts = index::queries::AffectedOptions {
                test_file_markers: filter.map(|f| vec![f]),
                depth,
            };
            let hits = index::queries::find_affected(&conn, project_id, &changed, &opts)?;

            if json {
                let mut files: Vec<&str> = hits.iter().map(|h| h.file.as_str()).collect();
                files.sort_unstable();
                println!("{}", serde_json::to_string_pretty(&files)?);
            } else if hits.is_empty() {
                eprintln!("{}", "No affected test files found.".yellow());
            } else {
                println!(
                    "{}",
                    format!("Affected test files ({}):", hits.len()).cyan()
                );
                println!("{}", "\u{2500}".repeat(50).dimmed());
                for h in hits.iter().take(limit) {
                    println!("  {}", h.file.white().bold());
                    println!("    {}", h.path.join(" <- ").dimmed());
                }
                if hits.len() > limit {
                    println!(
                        "{}",
                        format!(
                            "showing {limit} of {} (raise --limit to see the rest)",
                            hits.len()
                        )
                        .yellow()
                    );
                }
            }
            0
        }

        Command::Commit {
            yolo,
            force,
            no_review,
            edit,
            stream,
            quiet,
        } => {
            let config = loader::load_config(
                cli.global.config.as_deref(),
                cli.global.provider.as_deref(),
                cli.global.model.as_deref(),
                cli.global.base_url.as_deref(),
                cli.global.format.as_deref(),
                cli.global.no_color,
            )?;
            let llm_config = loader::build_llm_config(&config, cli.global.api_key.as_deref())?;
            let opts = commit_cmd::CommitOptions {
                yolo,
                force,
                no_review,
                edit,
                stream,
                quiet,
            };
            commit_cmd::execute_commit(&config, &llm_config, &opts).await?
        }
        Command::Review {
            staged,
            unpushed,
            base,
            commit,
            diff_file,
            unstaged,
            max_diff_size,
            stream,
            no_auto_chunk,
            progress,
            quiet,
            output_file,
            severity,
            no_cache,
            ci,
            upload,
            repo,
            ref_name,
            token,
            memory,
            learn,
            no_llm,
        } => {
            cmd_review(
                &cli.global,
                ReviewOpts {
                    staged,
                    unpushed,
                    base,
                    commit,
                    diff_file,
                    unstaged,
                    max_diff_size,
                    stream,
                    no_auto_chunk,
                    progress,
                    quiet,
                    output_file,
                    severity,
                    upload,
                    repo,
                    ref_name,
                    token,
                    no_cache,
                    ci,
                    memory,
                    learn,
                    no_llm,
                },
            )
            .await?
        }
        Command::Scan {
            path,
            include,
            exclude,
            extensions,
            incremental,
            focus,
            batch_files,
            no_continue_on_batch_error,
            min_severity,
            no_llm,
        } => {
            cmd_scan(
                &cli.global,
                ScanOpts {
                    path,
                    include,
                    exclude,
                    extensions,
                    incremental,
                    focus,
                    batch_files,
                    continue_on_batch_error: !no_continue_on_batch_error,
                    min_severity,
                    no_llm,
                },
            )
            .await?
        }
        Command::Profile { action } => {
            match action {
                ProfileAction::List => profile::execute_profile_list()?,
                ProfileAction::Show { name } => profile::execute_profile_show(&name)?,
                ProfileAction::Validate { path } => profile::execute_profile_validate(&path)?,
            }
            0
        }
        Command::UploadSarif {
            file,
            repo,
            ref_name,
            token,
        } => {
            let opts = upload::UploadOptions {
                file,
                repo,
                ref_name,
                token,
            };
            upload::execute_upload(&opts).await?
        }
        Command::Init { force, no_hook } => {
            if force {
                init::execute_init_force(no_hook)?;
            } else {
                init::execute_init(no_hook)?;
            }
            0
        }
        Command::Hook { action } => match action {
            HookAction::Install => {
                hook_cmd::execute_hook_install()?;
                0
            }
            HookAction::Uninstall => {
                hook_cmd::execute_hook_uninstall()?;
                0
            }
            HookAction::Verify { quiet } => hook_cmd::execute_hook_verify(quiet)?,
            HookAction::ClaudeGuard => hook_cmd::execute_claude_guard()?,
            HookAction::Context {
                agent,
                prompt,
                max_chars,
                limit,
                budget,
            } => commands::hook_context::run_context(
                commands::hook_context::AgentFormat::parse(&agent),
                &commands::hook_context::ContextOptions {
                    prompt,
                    max_chars,
                    limit,
                    budget: std::time::Duration::from_secs(budget),
                },
            ),
            HookAction::Session { agent } => commands::hook_context::run_session(
                commands::hook_context::AgentFormat::parse(&agent),
            ),
        },
        Command::Auth { action } => {
            match action {
                AuthAction::Login {
                    provider,
                    api_key,
                    model,
                    base_url,
                    force,
                } => {
                    auth::execute_auth_login(
                        provider.as_deref(),
                        api_key.as_deref(),
                        model.as_deref(),
                        base_url.as_deref(),
                        force,
                    )?;
                }
                AuthAction::Status => auth::execute_auth_status()?,
                AuthAction::Remove => auth::execute_auth_remove()?,
            }
            0
        }
        Command::Config { action } => match action {
            ConfigAction::Show { global, project } => {
                config_cmd::execute_config_show(global, project, cli.global.config.as_deref())?;
                0
            }
            ConfigAction::Set { key, value, global } => {
                config_cmd::execute_config_set(&key, &value, global)?;
                0
            }
            ConfigAction::Validate { dry_run, path } => {
                let code = config_cmd::execute_config_validate(cli.global.config.as_deref())?;
                if dry_run && code == 0 {
                    config_cmd::execute_config_dry_run(
                        cli.global.config.as_deref(),
                        path.as_deref(),
                    )?
                } else {
                    code
                }
            }
        },
        Command::Providers => {
            providers::execute_providers();
            0
        }
        Command::Completion { shell } => {
            completion::execute_completion(&shell)?;
            0
        }
        Command::Mcp => {
            mcp::server::run_server()?;
            0
        }
        Command::Findings { action } => commands::findings::execute_findings(&action)?,
        Command::Debt {
            json,
            trend,
            since,
            branch,
            badge,
            estimate,
        } => {
            let opts = debt::DebtOptions {
                json,
                trend,
                since,
                branch,
                badge,
                estimate,
                config_path: cli.global.config.clone(),
            };
            debt::execute_debt(&opts)?
        }
        Command::Watch {
            debounce,
            git_only,
            filter,
        } => {
            let session = index::session::IndexSession::open(index::session::ConfigSource::Full(
                cli.global.config.as_deref(),
            ))?;
            commands::watch::run_watch(
                &session,
                debounce,
                git_only,
                filter.as_deref(),
                cli.global.verbose,
            )?;
            0
        }
        Command::Install {
            list,
            agents,
            dry_run,
            force,
            yes: _,
            remove,
            validate,
            no_instructions,
        } => {
            let native = if list {
                String::new()
            } else {
                commands::agents::run(agents.as_deref(), dry_run, force, no_instructions, remove)?
            };
            let opts = commands::install::InstallOptions {
                list,
                agents,
                dry_run,
                force,
                remove,
                validate,
            };
            if !native.is_empty() {
                println!("{native}");
            }
            let output = commands::install::execute_install(&opts)?;
            // A native setup that ran has already said what it did.
            if native.is_empty() || !output.starts_with("No AI coding agents detected") {
                println!("{output}");
            }
            0
        }
        Command::DeadCode {
            include_tests,
            include_public,
            min_lines,
            json,
        } => {
            // Resolve the project root the same way `cora index` does, so
            // dead-code queries the workspace the index actually built (#522).
            let (conn, project_id, _) =
                engine::index_bridge::IndexBridge::open_or_create_cwd()?.into_strict_parts()?;

            // Load config for entry_point_patterns
            let config = crate::config::loader::load_config(
                cli.global.config.as_deref(),
                None,
                None,
                None,
                None,
                false,
            )
            .unwrap_or_default();
            let flags = index::queries::DeadCodeFlags {
                include_tests,
                include_pub_api: include_public,
                min_lines,
            };
            let results = index::queries::find_dead_code(&conn, project_id, &config, flags)?;
            if json {
                let out = serde_json::to_string_pretty(&results)?;
                println!("{out}");
            } else if results.is_empty() {
                println!("✅ No dead code found.");
            } else {
                println!("☠ Found {} potentially dead symbol(s):\n", results.len());
                for r in &results {
                    println!(
                        "  {} {}:{} — {} {}",
                        r.name.dimmed(),
                        r.file.cyan(),
                        r.line.to_string().dimmed(),
                        r.kind.yellow(),
                        format!("({})", r.reason).dimmed()
                    );
                }
            }
            0
        }
        Command::Query {
            query,
            limit,
            include_std,
            json,
        } => {
            let output = commands::query::execute_query_cli(&query, json, limit, include_std)?;
            println!("{output}");
            0
        }
        Command::Routes {
            method,
            prefix,
            json,
        } => {
            let output =
                commands::routes::execute_routes_cli(method.as_deref(), prefix.as_deref(), json)?;
            println!("{output}");
            0
        }
        Command::Serve => {
            commands::serve::execute_serve(cli.global.config.as_deref())?;
            0
        }
        Command::Upgrade { yes, check } => commands::upgrade::run(yes, check).await?,
    };

    std::process::exit(exit_code);
}

/// Struct to hold review options from CLI.
#[allow(clippy::struct_excessive_bools)]
struct ReviewOpts {
    staged: bool,
    unpushed: bool,
    base: Option<String>,
    commit: Option<String>,
    diff_file: Option<String>,
    unstaged: bool,
    max_diff_size: Option<usize>,
    stream: bool,
    no_auto_chunk: bool,
    progress: bool,
    quiet: bool,
    output_file: Option<String>,
    severity: Option<String>,
    upload: bool,
    repo: Option<String>,
    ref_name: Option<String>,
    token: Option<String>,
    no_cache: bool,
    ci: bool,
    memory: bool,
    learn: bool,
    no_llm: bool,
}

/// Struct to hold scan options from CLI.
struct ScanOpts {
    path: Option<String>,
    include: Vec<String>,
    exclude: Vec<String>,
    extensions: Vec<String>,
    incremental: bool,
    focus: Vec<String>,
    batch_files: usize,
    continue_on_batch_error: bool,
    min_severity: Option<String>,
    no_llm: bool,
}

/// Handle the `review` subcommand.
async fn cmd_review(globals: &GlobalOptions, opts: ReviewOpts) -> Result<i32> {
    let config = loader::load_config(
        globals.config.as_deref(),
        globals.provider.as_deref(),
        globals.model.as_deref(),
        globals.base_url.as_deref(),
        globals.format.as_deref(),
        globals.no_color,
    )?;
    let judge = judge::select_judge(
        &config,
        globals.api_key.as_deref(),
        opts.no_llm,
        opts.quiet || opts.progress,
    )?;

    // If --upload is set, force SARIF format
    let effective_format = if opts.upload {
        OutputFormat::Sarif
    } else {
        resolve_format(globals.format.as_deref(), &config)?
    };

    let progress_reporter = if opts.progress {
        progress::ProgressReporter::new()
    } else {
        progress::ProgressReporter::disabled()
    };

    // Emit started event if progress enabled
    progress_reporter.started("review", opts.base.as_deref());

    let review_opts = review::ReviewOptions {
        staged: opts.staged,
        unpushed: opts.unpushed,
        base: opts.base.clone(),
        commit: opts.commit.clone(),
        diff_file: opts.diff_file.clone(),
        unstaged: opts.unstaged,
        max_diff_size: opts.max_diff_size,
        stream: opts.stream,
        quiet: opts.quiet || opts.progress,
        severity: opts.severity.clone(),
        no_cache: opts.no_cache,
        ci: opts.ci,
        auto_chunk: !opts.no_auto_chunk,
    };

    // When streaming and not quiet/progress, show a simpler message
    if let judge::JudgeChoice::Llm(llm_config) = &judge {
        if opts.stream && !opts.quiet && !opts.progress {
            eprintln!(
                "{}",
                format!(
                    "⏳ Streaming review from {} ({})…",
                    llm_config.provider, llm_config.model
                )
                .dimmed()
            );
        }
    }

    // Uteke memory integration: recall context before review
    let mut memory_backend = memory::MemoryBackend::default();
    let memory_level = if opts.learn {
        memory::MemoryLevel::Learning
    } else if opts.memory {
        memory::MemoryLevel::Context
    } else {
        memory::MemoryLevel::None
    };

    let memory_context = if memory_level != memory::MemoryLevel::None {
        memory_backend.detect();
        if memory_backend.is_available() {
            let project = repo_name_from_git().unwrap_or_else(|| "unknown".to_string());
            let memories = memory_backend.recall_context(&project);
            memory_backend.build_memory_context(&memories)
        } else {
            if !opts.quiet {
                eprintln!(
                    "{}",
                    "⚠ --memory flag set but uteke not found on PATH. Continuing without memory."
                        .yellow()
                );
            }
            String::new()
        }
    } else {
        String::new()
    };

    // Execute the review (returns formatted output)
    let result = review::execute_review(
        &config,
        &judge,
        &review_opts,
        effective_format,
        &progress_reporter,
        if !memory_context.is_empty() {
            Some(memory_context.as_str())
        } else {
            None
        },
    )
    .await?;

    // Show memory status if context was used
    if !memory_context.is_empty() && !opts.quiet {
        eprintln!("{}", "ℹ Review enriched with Uteke memory context.".cyan());
    }

    // Print the formatted output (to file if --output-file, else stdout)
    if let Some(ref path) = opts.output_file {
        std::fs::write(path, &result.output)
            .with_context(|| format!("failed to write output file: {path}"))?;
        if !opts.quiet {
            eprintln!("{}", format!("Output written to {path}").dimmed());
        }
    } else {
        print!("{}", result.output);
    }

    // If --upload, send the SARIF output to GitHub Code Scanning
    if opts.upload {
        let sarif_content = result.output;
        upload_sarif_content(&sarif_content, &opts.repo, &opts.ref_name, &opts.token).await?;
    }

    // Uteke memory integration: save findings after review
    if memory_level == memory::MemoryLevel::Learning && memory_backend.is_available() {
        let project = repo_name_from_git().unwrap_or_else(|| "unknown".to_string());
        memory_backend.save_findings(
            &project,
            result.total_issues,
            &result.severity_summary,
            &result.categories,
        );
        if !opts.quiet {
            eprintln!(
                "{}",
                format!("💾 Saved {} findings to Uteke memory.", result.total_issues).dimmed()
            );
        }
    }

    Ok(result.exit_code)
}

/// Extract repo name from git remote origin URL.
fn repo_name_from_git() -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    // Extract owner/repo from https://github.com/owner/repo.git
    let parts: Vec<&str> = url.split('/').collect();
    if parts.len() >= 2 {
        let repo = parts.last()?.trim_end_matches(".git").to_string();
        let owner = parts.get(parts.len() - 2)?;
        Some(format!("{}/{}", owner, repo))
    } else {
        None
    }
}

/// Upload a SARIF string to GitHub Code Scanning.
#[allow(clippy::ref_option)]
async fn upload_sarif_content(
    sarif_content: &str,
    repo: &Option<String>,
    ref_name: &Option<String>,
    token: &Option<String>,
) -> Result<i32> {
    use std::io::Write;

    // Write SARIF to a temp file and upload it
    let tmp_dir = std::env::temp_dir();
    let tmp_path = tmp_dir.join(format!("cora-sarif-upload-{}.json", std::process::id()));

    {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(sarif_content.as_bytes())?;
    }

    println!(
        "{}",
        "\n→ Uploading SARIF to GitHub Code Scanning...".cyan()
    );

    let upload_opts = upload::UploadOptions {
        file: Some(tmp_path.to_string_lossy().to_string()),
        repo: repo.clone(),
        ref_name: ref_name.clone(),
        token: token.clone(),
    };

    let exit = upload::execute_upload(&upload_opts).await?;

    // Clean up temp file
    let _ = std::fs::remove_file(&tmp_path);

    Ok(exit)
}

/// Handle the `scan` subcommand.
async fn cmd_scan(globals: &GlobalOptions, opts: ScanOpts) -> Result<i32> {
    let config = loader::load_config(
        globals.config.as_deref(),
        globals.provider.as_deref(),
        globals.model.as_deref(),
        globals.base_url.as_deref(),
        globals.format.as_deref(),
        globals.no_color,
    )?;
    let judge = judge::select_judge(&config, globals.api_key.as_deref(), opts.no_llm, false)?;

    let format = resolve_format(globals.format.as_deref(), &config)?;

    let scan_opts = scan::ScanOptions {
        path: opts.path,
        include: opts.include,
        exclude: opts.exclude,
        extensions: opts.extensions,
        incremental: opts.incremental,
        focus: opts.focus,
        batch_files: opts.batch_files,
        continue_on_batch_error: opts.continue_on_batch_error,
        min_severity: opts.min_severity,
    };

    scan::execute_scan(&config, &judge, &scan_opts, format).await
}

/// Resolve the output format: CLI flag > config > default.
fn resolve_format(
    cli_format: Option<&str>,
    config: &crate::config::schema::Config,
) -> Result<OutputFormat> {
    let fmt_str = cli_format.map_or_else(
        || config.output.format.clone(),
        std::string::ToString::to_string,
    );
    OutputFormat::from_str_loose(&fmt_str)
}
