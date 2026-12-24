//! Several cora processes share one index database (#876).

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
    Command::new(env!("CARGO_BIN_EXE_cora"))
        .arg("index")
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
