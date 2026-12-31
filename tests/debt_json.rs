//! `cora debt --json` and `--badge` always print JSON (#942).

use std::process::Command;

fn debt(config: &str, args: &[&str]) -> (Option<i32>, serde_json::Value) {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".cora.yaml"), config).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cora"))
        .arg("debt")
        .args(args)
        .current_dir(dir.path())
        .env("CODECORA_HOME", home.path())
        .env("CORA_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(!out.stderr.is_empty(), "the reason is on stderr");
    let json = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
    (out.status.code(), json)
}

#[test]
fn without_history_the_output_is_still_json() {
    for (config, code) in [
        ("debt:\n  enabled: true\n", 1),
        ("debt:\n  enabled: false\n", 0),
    ] {
        let (exit, report) = debt(config, &["--json"]);
        assert_eq!(exit, Some(code));
        assert_eq!(report["reviews_analyzed"], 0);
        for args in [&["--badge"][..], &["--badge", "--estimate"]] {
            let (exit, badge) = debt(config, args);
            assert_eq!(exit, Some(code));
            assert_eq!(badge["message"], "no data");
        }
    }
}
