//! Source files that are not UTF-8 are read like any other (#940).

use std::path::Path;
use std::process::Command;

/// A Latin-1 `a.py` with a key and the only call of `helper`, and a binary `b.py`.
fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let key = concat!("k = \"AKIA", "Q7RTZ4KPWX2MNB5V\"");
    let write = |file: &str, text: &[u8]| std::fs::write(dir.path().join(file), text).unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    write("lib.py", b"def helper():\n    return 1\n");
    write(
        "a.py",
        &[key.as_bytes(), b" # caf\xe9\ndef run():\n    helper()\n"].concat(),
    );
    write("b.py", &[key.as_bytes(), b"\0\xff\n"].concat());
    dir
}

fn cora(dir: &Path, home: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_cora"))
        .arg("--no-color")
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("CODECORA_HOME", home)
        .env("CORA_NO_UPDATE_CHECK", "1")
        .env("CORA_EMBED_OFFLINE", "1")
        .output()
        .unwrap();
    String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()
}

#[test]
fn a_latin_1_file_is_scanned_searched_and_indexed() {
    let dir = project();
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| cora(dir.path(), home.path(), args);

    let scan = ["scan", "--no-llm", "--format", "compact", "--incremental"];
    let text = run(&scan);
    assert!(text.contains("[CRITICAL] a.py:1:"), "{text}");
    assert!(!text.contains("b.py"), "binary: {text}");
    let text = run(&scan);
    assert!(text.contains("No files to scan"), "{text}");

    let text = run(&["grep", "helper()"]);
    assert!(text.contains("a.py:3:"), "{text}");

    run(&["index"]);
    // Without tree-sitter the index has no calls.
    if cfg!(feature = "tree-sitter") {
        let text = run(&["callers", "helper"]);
        assert!(text.contains("a.py"), "{text}");
    }
    let text = run(&["dead-code"]);
    assert!(!text.contains("helper"), "{text}");
}
