//! Several cora processes share one index database (#876).

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn project(dir: &Path, name: &str) -> std::path::PathBuf {
    let proj = dir.join(name);
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join(".cora.yaml"), "brain:\n  embedding: off\n").unwrap();
    for i in 0..10 {
        std::fs::write(
            proj.join(format!("src/f{i}.rs")),
            format!("pub fn {name}_{i}() {{}}\n"),
        )
        .unwrap();
    }
    proj
}

fn index(proj: &Path, home: &Path) -> Child {
    cora(proj, home, &["index"])
}

fn cora(proj: &Path, home: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_cora"))
        .args(args)
        .current_dir(proj)
        .env("CODECORA_HOME", home)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn succeeds(child: Child) -> String {
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    err
}

fn symbols(home: &Path) -> i64 {
    rusqlite::Connection::open(home.join("cora-code/cora.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM symbols", [], |r| r.get(0))
        .unwrap()
}

/// Every process finds no database yet. Two of them index the same project.
#[test]
fn processes_that_start_on_a_new_database_all_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let projects: Vec<_> = ["a", "b", "c"].map(|n| project(dir.path(), n)).into();
    for round in 0..8 {
        let home = dir.path().join(format!("home{round}"));
        let runs: Vec<_> = [0, 1, 2, 0]
            .map(|i: usize| index(&projects[i], &home))
            .into();
        for run in runs {
            succeeds(run);
        }
        assert_eq!(symbols(&home), 30, "round {round}");
    }
}

#[test]
fn a_run_waits_for_a_writer_that_takes_longer_than_ten_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let proj = project(dir.path(), "a");
    succeeds(index(&proj, &home));

    let writer = rusqlite::Connection::open(home.join("cora-code/cora.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::fs::write(proj.join("src/new.rs"), "pub fn added() {}\n").unwrap();
    let start = Instant::now();
    let run = index(&proj, &home);
    std::thread::sleep(Duration::from_secs(11));
    writer.execute_batch("ROLLBACK").unwrap();
    let said = succeeds(run);
    assert!(start.elapsed() >= Duration::from_secs(11));
    assert!(said.contains("Waiting for another cora process"), "{said}");
    assert_eq!(symbols(&home), 11);
}

/// Only the commands that write the index queue behind another writer. A query
/// in a project that is not indexed yet and a finished review give up soon.
#[test]
fn queries_and_reviews_do_not_wait_for_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (a, new) = (project(dir.path(), "a"), project(dir.path(), "new"));
    succeeds(index(&a, &home));
    for args in [&["init", "-q"][..], &["add", "."]] {
        let git = Command::new("git").args(args).current_dir(&a).status();
        assert!(git.unwrap().success());
    }

    let writer = rusqlite::Connection::open(home.join("cora-code/cora.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = Instant::now();
    let mut runs = [
        cora(&new, &home, &["callers", "x"]),
        cora(&a, &home, &["review", "--staged", "--no-llm"]),
    ];
    for run in &mut runs {
        while run.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(60), "still waiting");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// A rebuild keeps the project id that a second run may already be using.
#[test]
fn a_run_next_to_a_rebuild_indexes_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let proj = project(dir.path(), "a");
    let id = || -> i64 {
        rusqlite::Connection::open(home.join("cora-code/cora.db"))
            .unwrap()
            .query_row("SELECT id FROM projects", [], |r| r.get(0))
            .unwrap()
    };
    succeeds(index(&proj, &home));
    let before = id();
    for _ in 0..4 {
        let runs = [
            cora(&proj, &home, &["index", "--rebuild"]),
            index(&proj, &home),
            cora(&proj, &home, &["index", "--rebuild"]),
        ];
        for run in runs {
            let said = succeeds(run);
            // It may also find every file unchanged and leave the work to the rebuild.
            assert!(!said.contains("skipped, 10 errors"), "{said}");
        }
        assert_eq!((id(), symbols(&home)), (before, 10));
    }
}

/// Going on without the lock would run the migrations a second time.
#[test]
fn a_query_that_does_not_get_the_open_lock_fails() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let proj = project(dir.path(), "a");
    succeeds(index(&proj, &home));
    let lock = std::fs::File::create(home.join("cora-code/cora.db.lock")).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let out = cora(&proj, &home, &["callers", "x"]).wait_with_output();
    let out = out.unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("still opening the index"), "{said}");
}

/// `cora serve` indexes with the long wait, then answers with the short one.
#[test]
fn a_running_server_does_not_wait_for_minutes() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let proj = project(dir.path(), "a");
    let mut server = Command::new(env!("CARGO_BIN_EXE_cora"))
        .arg("serve")
        .current_dir(&proj)
        .env("CODECORA_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let (tx, replies) = std::sync::mpsc::channel();
    let stdout = std::io::BufReader::new(server.stdout.take().unwrap());
    std::thread::spawn(move || {
        for line in stdout.lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
    let limit = Duration::from_secs(60);
    replies.recv_timeout(limit).expect("the server is up");

    let writer = rusqlite::Connection::open(home.join("cora-code/cora.db")).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let diff = "diff --git a/src/f0.rs b/src/f0.rs\n--- a/src/f0.rs\n+++ b/src/f0.rs\n@@ -1 +1 @@\n-x\n+y\n";
    let call = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "name": "cora.review_finalize", "arguments": {"diff": diff, "issues": []}}});
    writeln!(stdin, "{call}").unwrap();
    let reply = replies.recv_timeout(limit);
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(reply.expect("an answer").contains("should_block"));
}
