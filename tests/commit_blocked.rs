//! `cora commit` does not commit what the review blocks, nor what the model did
//! not review (#919).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::thread;

fn read_request(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        data.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&data).to_string();
        let body_len = text
            .lines()
            .find_map(|l| {
                l.to_lowercase()
                    .strip_prefix("content-length:")?
                    .trim()
                    .parse()
                    .ok()
            })
            .unwrap_or(0usize);
        let done = text
            .find("\r\n\r\n")
            .is_some_and(|i| data.len() >= i + 4 + body_len);
        if n == 0 || done {
            return text;
        }
    }
}

/// An OpenAI-compatible provider that finds nothing and writes one commit
/// message. While `down` is set it refuses to review.
fn provider(down: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let for_message = read_request(&mut stream).contains("commit message generator");
            let (status, body) = if for_message {
                (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"{\"subject\":\"feat: add x\"}"},"finish_reason":"stop"}]}"#,
                )
            } else if down {
                ("400 Bad Request", r#"{"error":{"message":"usage limits"}}"#)
            } else {
                (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"[]"},"finish_reason":"stop"}]}"#,
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// Stage `code` and run `cora commit --yolo`: (stderr, exit code, committed).
fn commit(config: &str, code: &str, down: bool, args: &[&str]) -> (String, i32, bool) {
    let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = dir.path();
    git(root, &["init", "-q"]);
    std::fs::write(root.join(".cora.yaml"), config).unwrap();
    std::fs::write(root.join("a.rs"), code).unwrap();
    git(root, &["add", "-A"]);
    let out = Command::new(env!("CARGO_BIN_EXE_cora"))
        .args(["commit", "--yolo"])
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home.path())
        .env("CODECORA_HOME", home.path())
        .env("CORA_EMBED_OFFLINE", "1")
        .env("CORA_API_KEY", "dummy")
        .env("CORA_PROVIDER", "openai")
        .env("CORA_MODEL", "m")
        .env("CORA_BASE_URL", provider(down))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.code().unwrap_or(-1),
        git(root, &["log", "--format=%s"]).contains("feat: add x"),
    )
}

/// A key the secret scanner reports as critical, in two parts so that this file
/// does not hold one.
fn leaked_key() -> String {
    format!("const K: &str = \"{}{}\";\n", "AKIA", "Q7RTZ4KPWX2MNB5V")
}

/// Has one finding, below the default `hook.min_severity`.
const MINOR: &str = "fn main() { x().unwrap(); }\n";

#[test]
fn hook_mode_decides_whether_a_blocking_finding_stops_the_commit() {
    let block = "hook:\n  mode: block\n";
    let (err, code, committed) = commit(block, &leaked_key(), false, &[]);
    assert_eq!((code, committed), (2, false), "{err}");
    assert!(err.contains("Commit blocked"), "{err}");

    let (err, code, committed) = commit(block, &leaked_key(), false, &["--force"]);
    assert_eq!((code, committed), (0, true), "{err}");

    let (err, code, committed) = commit("{}\n", &leaked_key(), false, &[]);
    assert_eq!((code, committed), (0, true), "{err}");
    assert!(err.contains("aws-access-key"), "{err}");
}

#[test]
fn a_failed_model_review_stops_the_commit_and_is_said() {
    let (err, code, committed) = commit("{}\n", MINOR, true, &[]);
    assert_eq!((code, committed), (1, false), "{err}");
    assert!(err.contains("The model review failed"), "{err}");

    let allowed = "review:\n  fail_on_incomplete: false\n";
    for (config, args) in [("{}\n", &["--force", "--quiet"][..]), (allowed, &[][..])] {
        let (err, code, committed) = commit(config, MINOR, true, args);
        assert_eq!((code, committed), (0, true), "{err}");
        assert!(err.contains("Only the deterministic checks ran"), "{err}");
    }
}

#[test]
fn a_clean_diff_is_committed() {
    let (err, code, committed) = commit("hook:\n  mode: block\n", MINOR, false, &[]);
    assert_eq!((code, committed), (0, true), "{err}");
}
