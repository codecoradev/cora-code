//! `cora findings` subcommand — manage review findings stored in cora.db.

use anyhow::Result;
use colored::{Color, Colorize};

use crate::engine::review_store::{self, FindingFilter, FindingStats, ReviewStore, Transition};

/// Exit codes.
const EXIT_OK: i32 = 0;
const EXIT_NOT_FOUND: i32 = 1;

/// Sub-actions for `cora findings`.
#[derive(Debug, clap::Subcommand)]
pub enum FindingsAction {
    /// List findings of this project (default: open only)
    List {
        /// Show all findings including resolved/dismissed
        #[clap(long)]
        all: bool,

        /// Filter by severity (info, minor, major, critical)
        #[clap(
            long,
            value_parser = ["info", "minor", "major", "critical"],
            ignore_case = true
        )]
        severity: Option<String>,

        /// Filter by file path substring
        #[clap(long)]
        file: Option<String>,

        /// Every project in cora.db, not only the current one
        #[clap(long)]
        all_projects: bool,

        /// Output as JSON
        #[clap(long)]
        json: bool,

        /// Maximum number of findings to show
        #[clap(long, default_value = "50")]
        limit: usize,
    },

    /// Show summary statistics of this project
    Stats {
        /// Every project in cora.db, not only the current one
        #[clap(long)]
        all_projects: bool,

        /// Output as JSON
        #[clap(long)]
        json: bool,
    },

    /// Dismiss a finding (mark as won't-fix)
    Dismiss {
        /// Finding ID to dismiss
        id: i64,

        /// Optional reason for dismissal
        #[clap(long)]
        reason: Option<String>,
    },

    /// Reopen a resolved or dismissed finding
    Reopen {
        /// Finding ID to reopen
        id: i64,
    },

    /// Remove stale projects and old closed findings from cora.db
    ///
    /// Use --dry-run first: it reports exactly what would be removed.
    #[clap(group(clap::ArgGroup::new("what").required(true).multiple(true)
        .args(["stale_projects", "older_than"])))]
    Prune {
        /// Remove projects whose root directory no longer exists, with their
        /// index, reviews and findings (worktrees and temp clones pile up)
        #[clap(long)]
        stale_projects: bool,

        /// Remove resolved/dismissed findings older than DAYS, and the reviews of
        /// that age left empty. Open findings are kept.
        #[clap(long, value_name = "DAYS")]
        older_than: Option<u64>,

        /// Only report what would be removed
        #[clap(long)]
        dry_run: bool,
    },
}

/// Execute the `cora findings` subcommand.
pub fn execute_findings(action: &FindingsAction) -> Result<i32> {
    // Read-only actions use a read-only connection.
    // Write actions (dismiss, reopen) use a read-write connection.
    match action {
        FindingsAction::List { .. } | FindingsAction::Stats { .. } => {
            let Ok(conn) = review_store::open_read() else {
                eprintln!("{}", "Error: could not open cora.db".red());
                return Ok(EXIT_NOT_FOUND);
            };
            let store = ReviewStore::new(&conn);
            match action {
                FindingsAction::List {
                    all,
                    severity,
                    file,
                    all_projects,
                    json,
                    limit,
                } => {
                    let filter = FindingFilter {
                        all: *all,
                        severity: severity.clone(),
                        file: file.clone(),
                        project: scope(&store, *all_projects)?,
                        limit: *limit,
                    };
                    list_findings(&store, &filter, *json)
                }
                FindingsAction::Stats { all_projects, json } => {
                    stats(&store, scope(&store, *all_projects)?, *json)
                }
                _ => unreachable!(),
            }
        }
        FindingsAction::Dismiss { id, reason } => {
            let Ok(conn) = review_store::open_write() else {
                eprintln!("{}", "Error: could not open cora.db for writing".red());
                return Ok(EXIT_NOT_FOUND);
            };
            dismiss(&ReviewStore::new(&conn), *id, reason.as_deref())
        }
        FindingsAction::Prune {
            stale_projects,
            older_than,
            dry_run,
        } => {
            let Ok(conn) = review_store::open_write() else {
                eprintln!("{}", "Error: could not open cora.db for writing".red());
                return Ok(EXIT_NOT_FOUND);
            };
            let cwd = std::env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let report = ReviewStore::new(&conn).prune(&review_store::PruneOptions {
                stale_projects: *stale_projects,
                older_than_days: *older_than,
                dry_run: *dry_run,
                keep_root: Some(&cwd),
            })?;
            print_prune(&report);
            Ok(EXIT_OK)
        }
        FindingsAction::Reopen { id } => {
            let Ok(conn) = review_store::open_write() else {
                eprintln!("{}", "Error: could not open cora.db for writing".red());
                return Ok(EXIT_NOT_FOUND);
            };
            reopen(&ReviewStore::new(&conn), *id)
        }
    }
}

/// The project the findings are limited to; `None` = all of them. A directory
/// without reviews gets an id that no project has, so that nothing matches.
fn scope(store: &ReviewStore<'_>, all_projects: bool) -> Result<Option<i64>> {
    if all_projects {
        return Ok(None);
    }
    let here = std::env::current_dir()?;
    Ok(Some(store.project_at(&here)?.unwrap_or(0)))
}

/// Colour for a stored severity (matched case-insensitively); `None` = dimmed.
fn severity_color(severity: &str) -> Option<Color> {
    match severity.to_ascii_lowercase().as_str() {
        "critical" => Some(Color::Red),
        "major" => Some(Color::Yellow),
        "minor" => Some(Color::Green),
        _ => None,
    }
}

fn list_findings(store: &ReviewStore<'_>, filter: &FindingFilter, json: bool) -> Result<i32> {
    let rows = store.list_findings(filter)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(EXIT_OK);
    }

    if rows.is_empty() {
        let none = if filter.project.is_some() {
            "No findings in this project (--all-projects shows the others)."
        } else {
            "No findings found."
        };
        println!("{}", none.dimmed());
        return Ok(EXIT_OK);
    }

    println!(
        "{} {} finding(s)\n",
        "▸".cyan(),
        rows.len().to_string().bold()
    );
    for r in &rows {
        let sev = match severity_color(&r.severity) {
            Some(Color::Red) => r.severity.clone().red().to_string(),
            Some(Color::Yellow) => r.severity.clone().yellow().to_string(),
            Some(Color::Green) => r.severity.clone().green().to_string(),
            _ => r.severity.clone().dimmed().to_string(),
        };
        let status_tag = match r.status.as_str() {
            "open" => "OPEN".green().to_string(),
            "resolved" => "RESOLVED".dimmed().to_string(),
            "dismissed" => "DISMISSED".dimmed().to_string(),
            _ => r.status.to_uppercase().dimmed().to_string(),
        };
        let line_info = match r.line_number {
            Some(l) => format!(":{}", l),
            None => String::new(),
        };
        // Paths are relative to their project, so name it when there are several.
        let file_path = match filter.project {
            Some(_) => r.file_path.clone(),
            None => format!("{}/{}", r.project, r.file_path),
        };
        println!(
            "  #{} {} {} {}{} [{}]",
            r.id.to_string().dimmed(),
            sev,
            file_path.blue(),
            line_info.dimmed(),
            format_args!(" | {}", r.title),
            status_tag,
        );
    }

    Ok(EXIT_OK)
}

fn print_prune(r: &review_store::PruneReport) {
    let verb = if r.dry_run { "Would remove" } else { "Removed" };
    println!(
        "{}",
        if r.dry_run {
            "Dry run: nothing was changed.".dimmed()
        } else {
            "Prune done.".bold()
        }
    );
    println!(
        "  {verb} {} stale project(s) ({} review(s) with them)",
        r.stale_projects.len(),
        r.stale_project_reviews
    );
    for root in r.stale_projects.iter().take(10) {
        println!("    {}", root.dimmed());
    }
    if r.stale_projects.len() > 10 {
        println!("    … and {} more", r.stale_projects.len() - 10);
    }
    println!("  {verb} {} closed finding(s) by age", r.closed_findings);
    println!("  {verb} {} empty review(s) by age", r.empty_reviews);
}

fn stats(store: &ReviewStore<'_>, project: Option<i64>, json: bool) -> Result<i32> {
    let FindingStats {
        total,
        open,
        resolved,
        dismissed,
        reviews,
    } = store.stats(project)?;

    if json {
        let stats = serde_json::json!({
            "total_findings": total,
            "open": open,
            "resolved": resolved,
            "dismissed": dismissed,
            "total_reviews": reviews,
            "resolution_rate": if total > 0 { (resolved as f64 / total as f64 * 100.0).round() } else { 0.0 },
        });
        println!("{}", serde_json::to_string_pretty(&stats)?);
        return Ok(EXIT_OK);
    }

    println!("{}", "Findings Summary".bold());
    println!();
    println!("  Reviews:      {}", reviews.to_string().bold());
    println!("  Total:        {}", total);
    println!("  {}", format!("Open:         {}", open).green());
    println!("  {}", format!("Resolved:     {}", resolved).dimmed());
    println!("  {}", format!("Dismissed:    {}", dismissed).dimmed());
    if total > 0 {
        let rate = resolved as f64 / total as f64 * 100.0;
        println!("  Resolution:   {:.1}%", rate);
    }

    Ok(EXIT_OK)
}

fn dismiss(store: &ReviewStore<'_>, id: i64, reason: Option<&str>) -> Result<i32> {
    match store.dismiss(id, reason)? {
        Transition::NotFound => {
            eprintln!("{}", format!("Finding #{} not found.", id).red());
            Ok(EXIT_NOT_FOUND)
        }
        _ => {
            println!("{} Finding #{} dismissed.", "✓".green(), id);
            Ok(EXIT_OK)
        }
    }
}

fn reopen(store: &ReviewStore<'_>, id: i64) -> Result<i32> {
    match store.reopen(id)? {
        Transition::Unchanged => {
            println!("{}", format!("Finding #{} is already open.", id).yellow());
            Ok(EXIT_OK)
        }
        Transition::NotFound => {
            eprintln!("{}", format!("Finding #{} not found.", id).red());
            Ok(EXIT_NOT_FOUND)
        }
        Transition::Applied => {
            println!("{} Finding #{} reopened.", "✓".green(), id);
            Ok(EXIT_OK)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser, Debug)]
    struct Harness {
        #[clap(subcommand)]
        action: FindingsAction,
    }

    fn parse_severity(arg: &str) -> Result<Option<String>, clap::Error> {
        let h = Harness::try_parse_from(["t", "list", "--severity", arg])?;
        match h.action {
            FindingsAction::List { severity, .. } => Ok(severity),
            _ => unreachable!(),
        }
    }

    #[test]
    fn severity_arg_accepts_any_case_and_rejects_unknown() {
        for (arg, want) in [("major", "major"), ("MAJOR", "major"), ("Info", "info")] {
            // clap keeps the typed case; the store lowercases it.
            let got = parse_severity(arg).unwrap().unwrap();
            assert!(got.eq_ignore_ascii_case(want));
        }
        assert!(parse_severity("bogus").is_err());
    }

    #[test]
    fn severity_color_is_case_insensitive() {
        assert_eq!(severity_color("critical"), Some(Color::Red));
        assert_eq!(severity_color("CRITICAL"), Some(Color::Red));
        assert_eq!(severity_color("major"), Some(Color::Yellow));
        assert_eq!(severity_color("Minor"), Some(Color::Green));
        assert_eq!(severity_color("info"), None);
        assert_eq!(severity_color("weird"), None);
    }
}
