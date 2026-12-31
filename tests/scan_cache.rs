//! The records of `cora scan --incremental` (#949).

use std::path::Path;
use std::process::Command;

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join("a.py"), "x = 1\n").unwrap();
    dir
}

fn scan(dir: &Path, home: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cora"))
        .args(["scan", "--no-llm", "--incremental"])
        .current_dir(dir)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CODECORA_HOME")
        .env("CORA_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[test]
fn scans_at_the_same_time_keep_all_records() {
    let home = tempfile::tempdir().unwrap();
    let projects: Vec<_> = (0..12).map(|_| project()).collect();
    for _ in 0..3 {
        for p in &projects {
            std::fs::write(p.path().join("a.py"), format!("x = {:?}\n", p.path())).unwrap();
        }
        std::thread::scope(|s| {
            for p in &projects {
                s.spawn(|| assert!(scan(p.path(), home.path()).0));
            }
        });
        for p in &projects {
            let (_, text) = scan(p.path(), home.path());
            assert!(text.contains("No files to scan"), "{text}");
        }
        std::fs::remove_file(home.path().join(".codecora/cora-code/scan-cache.json")).unwrap();
    }
}

#[test]
fn a_damaged_cache_means_that_every_file_is_scanned() {
    let home = tempfile::tempdir().unwrap();
    let dir = project();
    let cache = home.path().join(".codecora/cora-code/scan-cache.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, "{\"projects\": {\"/x\": {\"a").unwrap();
    let (ok, text) = scan(dir.path(), home.path());
    assert!(ok && text.contains("1 files to review"), "{text}");
    assert!(scan(dir.path(), home.path()).1.contains("No files to scan"));
}

#[test]
fn the_cache_of_earlier_versions_is_still_read() {
    let home = tempfile::tempdir().unwrap();
    let dir = project();
    scan(dir.path(), home.path());
    let old = home.path().join(".cora");
    std::fs::create_dir(&old).unwrap();
    std::fs::rename(
        home.path().join(".codecora/cora-code/scan-cache.json"),
        old.join("scan-cache.json"),
    )
    .unwrap();
    let (_, text) = scan(dir.path(), home.path());
    assert!(text.contains("No files to scan"), "{text}");
}
