//! What a review sees does not depend on the git configuration (#937).

use std::path::Path;
use std::process::Command;

const KEY_LINE: &str = concat!("k = \"AKIA", "Q7RTZ4KPWX2MNB5V\"");

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t.invalid", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repository with a staged key in `file`, after some `tail`.
fn staged(file: &str, tail: &[u8]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("base.py"), "x = 1\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    std::fs::write(
        dir.path().join(file),
        [KEY_LINE.as_bytes(), tail, b"\n"].concat(),
    )
    .unwrap();
    git(dir.path(), &["add", "."]);
    dir
}

fn cora(cwd: &Path, args: &[&str]) -> (bool, String) {
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cora"));
    cmd.args(["--no-color", "review", "--no-llm", "--format", "compact"])
        .args(args)
        .current_dir(cwd)
        .env("CODECORA_HOME", home.path())
        .env("CORA_NO_UPDATE_CHECK", "1");
    let out = cmd.output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[track_caller]
fn assert_finds(cwd: &Path, file: &str) {
    let (_, text) = cora(cwd, &["--staged"]);
    assert!(text.contains(&format!("[CRITICAL] {file}:1:")), "{text}");
}

#[test]
fn a_leaked_key_is_found_under_any_diff_setting() {
    for (key, value) in [
        ("color.ui", "always"),
        ("color.diff", "always"),
        ("diff.external", "true"),
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
    ] {
        let dir = staged("a.py", b"");
        git(dir.path(), &["config", key, value]);
        println!("{key}");
        assert_finds(dir.path(), "a.py");
    }
}

#[test]
fn a_leaked_key_is_found_from_a_subdirectory_and_behind_textconv() {
    let dir = staged("a.py", b"");
    git(dir.path(), &["config", "diff.relative", "true"]);
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    assert_finds(&sub, "a.py");

    git(dir.path(), &["config", "diff.x.textconv", "echo hidden"]);
    std::fs::write(dir.path().join(".gitattributes"), "*.py diff=x\n").unwrap();
    assert_finds(dir.path(), "a.py");
}

#[test]
fn a_leaked_key_is_found_in_other_encodings_and_names() {
    assert_finds(staged("a.py", b" # caf\xe9").path(), "a.py");
    assert_finds(staged("caf\u{e9} b.py", b"").path(), "caf\u{e9} b.py");
}

#[test]
fn a_ref_is_never_an_option_of_git() {
    let dir = staged("a.py", b"");
    for flag in ["--base", "--commit"] {
        let (ok, text) = cora(dir.path(), &[&format!("{flag}=--output=written")]);
        assert!(!ok && text.contains("invalid ref"), "{text}");
    }
    let written = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("written"));
    assert!(!written);
}

#[test]
fn changed_since_offers_files_with_non_ascii_names() {
    use std::io::Write;
    let dir = staged("caf\u{e9}.py", b"");
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cora"))
        .arg("mcp")
        .current_dir(dir.path())
        .env("CODECORA_HOME", home.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"cora.scan_prepare","arguments":{"changed_since":"HEAD"}}}"#;
    writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("caf\u{e9}.py"), "{text}");
}
