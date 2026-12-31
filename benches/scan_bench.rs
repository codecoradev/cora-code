//! Criterion benchmarks for the index hot paths (#849): the deterministic rule
//! engine, the secret/security scanners and the AST/graph construction, each
//! over the same synthetic ~500-line Rust file (kept inline; no fixture
//! directory).
//!
//! Run with `cargo bench` (`cargo bench -- --quick` for a smoke run).
//!
//! cora-code is a binary crate, so there is no library to link against. The
//! bench re-declares the module tree it needs from the source files with
//! `#[path]`, as `src/main.rs` does (minus the CLI commands and the command
//! wrappers), so the scanners and the index run exactly the code the `cora`
//! binary runs. The lints of those files are the binary's business, not the
//! bench's; they are silenced here only.
#![allow(dead_code)]

#[path = "../src/config/mod.rs"]
#[allow(warnings)]
mod config;
#[path = "../src/data_dir.rs"]
#[allow(warnings)]
mod data_dir;
#[path = "../src/embed/mod.rs"]
#[allow(warnings)]
mod embed;
#[path = "../src/engine/mod.rs"]
#[allow(warnings)]
mod engine;
#[path = "../src/error.rs"]
#[allow(warnings)]
mod error;
#[path = "../src/git/mod.rs"]
#[allow(warnings)]
mod git;
#[path = "../src/http.rs"]
#[allow(warnings)]
mod http;
#[path = "../src/index/mod.rs"]
#[allow(warnings)]
mod index;
#[path = "../src/progress.rs"]
#[allow(warnings)]
mod progress;

use std::hint::black_box;
use std::time::Duration;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rusqlite::Connection;

use crate::engine::rules::run_rules_in;
use crate::engine::rules::types::RulesConfig;
use crate::engine::scan_input::ScanFile;
use crate::engine::scanner::FileEntry;
use crate::engine::secrets_scanner::scan_secrets_in;
use crate::engine::security_scanner::scan_security_in;
use crate::index::index_file;
use crate::index::schema::run_migrations;

const PATH: &str = "src/bench_target.rs";

/// A synthetic GitHub-shaped token, assembled at run time so this file holds
/// no literal secret. It matches `secrets/github-token`.
fn planted_token() -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut prefix = String::from("ghp_");
    prefix.extend((0..36).map(|i| alphabet[i % alphabet.len()] as char));
    prefix
}

/// Synthetic ~500-line Rust source with a few known patterns (the ones the
/// rule and secret scanners look for): planted secrets, SQL built by
/// `format!`, `unwrap`, `println!`, an ignored `Result` — wrapped in enough
/// ordinary code to be a realistic parse.
fn synthetic_rust() -> String {
    let mut src = String::with_capacity(32 * 1024);
    src.push_str(
        "// Synthetic benchmark input — not real code; the patterns are planted.\n\
         use std::collections::HashMap;\n\
         use std::fmt;\n\n\
         pub struct Session {\n\
             pub id: u64,\n\
             pub user: String,\n\
             tokens: HashMap<String, usize>,\n\
         }\n\n\
         impl fmt::Display for Session {\n\
             fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {\n\
                 write!(f, \"session {} for {}\", self.id, self.user)\n\
             }\n\
         }\n\n\
         impl Session {\n\
             pub fn new(id: u64, user: &str) -> Self {\n\
                 Self {\n\
                     id,\n\
                     user: user.to_string(),\n\
                     tokens: HashMap::new(),\n\
                 }\n\
             }\n\n\
             pub fn lookup(&self, key: &str) -> Option<usize> {\n\
                 self.tokens.get(key).copied()\n\
             }\n\
         }\n\n",
    );
    // planted: hardcoded secret, built by `format!` at run time
    src.push_str(&format!(
        "pub fn api_token() -> &'static str {{\n    \"{}\"\n}}\n\n",
        planted_token()
    ));
    src.push_str(
        "pub fn legacy_password() -> &'static str {\n\
             \"hunter2\"\n\
         }\n\n\
         pub fn query(user: &str) -> String {\n\
             // planted: SQL built by format!\n\
             format!(\"SELECT * FROM users WHERE name = '{user}'\")\n\
         }\n\n",
    );
    // 13 lines per block; 35 blocks + the ~50-line header ≈ 500 lines.
    for i in 0..35 {
        src.push_str(&format!(
            "\
pub fn handler_{i}(input: &str) -> String {{\n\
    let key = format!(\"{i}:{{input}}\");\n\
    let table = query(input);\n\
    let mut cache: HashMap<String, usize> = HashMap::new();\n\
    cache.insert(key.clone(), input.len());\n\
    let parsed: i64 = input.parse().unwrap();\n\
    println!(\"handler_{i}: {{parsed}} {{table}}\");\n\
    std::fs::write(\"/tmp/handler_{i}.txt\", &key);\n\
    let s = Session::new({i}, input);\n\
    let hit = s.lookup(&key);\n\
    format!(\"{{s}} {{parsed}} {{hit:?}}\")\n\
}}\n\
\n",
        ));
    }
    src
}

fn bench_hot_paths(c: &mut Criterion) {
    let source = synthetic_rust();
    let lines = source.lines().count();
    assert!(
        (450..=550).contains(&lines),
        "synthetic input is {lines} lines"
    );

    let entry = FileEntry {
        path: PATH.into(),
        content: source.clone(),
        lines,
    };
    let files = [ScanFile::from_entry(&entry)];
    let config = RulesConfig::default();

    // An in-memory index, as the index tests use: `index_file` is the wrapper
    // that runs the AST extraction and stores symbols + graph edges.
    let conn = Connection::open_in_memory().expect("in-memory sqlite");
    run_migrations(&conn).expect("migrations");
    let project = crate::index::ensure_project(&conn, std::path::Path::new("/bench")).unwrap();

    // The planted patterns are really found, so the benches measure matches
    // and not an empty pass.
    assert!(!run_rules_in(&files, &config).is_empty());
    assert!(!scan_secrets_in(&files, 50).is_empty());
    assert!(!scan_security_in(&files, 50).is_empty());
    assert!(index_file(&conn, project, PATH, &source, "rs").unwrap() > 40);

    let mut group = c.benchmark_group("index_hot_paths");
    // Kept small so a full `cargo bench` stays well under a minute.
    group
        .sample_size(20)
        .measurement_time(Duration::from_secs(2));

    group.bench_function(BenchmarkId::new("rule_engine", "500loc"), |b| {
        b.iter(|| run_rules_in(black_box(&files), black_box(&config)).len())
    });

    group.bench_function(BenchmarkId::new("secret_scan", "500loc"), |b| {
        b.iter(|| scan_secrets_in(black_box(&files), 50).len())
    });

    group.bench_function(BenchmarkId::new("security_scan", "500loc"), |b| {
        b.iter(|| scan_security_in(black_box(&files), 50).len())
    });

    // AST parse + symbol and call/knowledge-graph edge extraction, stored
    // into the index (the per-file core of `cora index`).
    group.bench_function(BenchmarkId::new("ast_graph_index", "500loc"), |b| {
        b.iter(|| {
            index_file(
                black_box(&conn),
                project,
                PATH,
                black_box(&source),
                black_box("rs"),
            )
            .unwrap()
        })
    });

    group.finish();
}

criterion_group!(benches, bench_hot_paths);
criterion_main!(benches);
