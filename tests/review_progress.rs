//! The last `--progress` event says whether the review covered the whole diff
//! (#913): `complete` only then, `incomplete` when a model call failed.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::thread;

use serde_json::Value;

/// The provider refuses every request that contains this text.
const REFUSED: &str = "quota_is_used_up_here";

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

/// An OpenAI-compatible provider that finds nothing.
fn provider() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (status, body) = if read_request(&mut stream).contains(REFUSED) {
                ("400 Bad Request", r#"{"error":{"message":"usage limits"}}"#)
            } else {
                (
                    "200 OK",
                    r#"{"choices":[{"message":{"content":"[]"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#,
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

/// A diff that adds one file of about 2,500 characters per name.
fn diff(files: &[(&str, &str)]) -> String {
    files
        .iter()
        .map(|(name, word)| {
            let lines: String = (0..50)
                .map(|i| format!("+note {i:02} about {word} and more text\n"))
                .collect();
            format!(
                "diff --git a/{name} b/{name}\nnew file mode 100644\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,50 @@\n{lines}"
            )
        })
        .collect()
}

/// Run `cora review --progress` and return its progress events and exit code.
fn review(files: &[(&str, &str)], config: &str) -> (Vec<Value>, i32) {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root: &Path = dir.path();
    std::fs::write(root.join("change.diff"), diff(files)).unwrap();
    std::fs::write(root.join(".cora.yaml"), config).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cora"))
        .args(["review", "--progress", "--no-cache", "--format", "json"])
        .args(["--diff-file", "change.diff"])
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home.path())
        .env("CODECORA_HOME", home.path())
        .env("CORA_EMBED_OFFLINE", "1")
        .env("CORA_API_KEY", "dummy")
        .env("CORA_PROVIDER", "openai")
        .env("CORA_MODEL", "m")
        .env("CORA_BASE_URL", provider())
        .output()
        .unwrap();
    let events = String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["status"].is_string())
        .collect();
    (events, out.status.code().unwrap_or(-1))
}

fn count(events: &[Value], status: &str) -> usize {
    events.iter().filter(|e| e["status"] == status).count()
}

const CHUNKED: &str = "review:\n  max_chunk_chars: 3000\n";
const ONE_REFUSED: [(&str, &str); 2] = [("a.txt", "birds"), ("b.txt", REFUSED)];

#[test]
fn a_failed_chunk_ends_with_incomplete() {
    let (events, code) = review(&ONE_REFUSED, CHUNKED);
    let last = events.last().unwrap();
    assert_eq!(last["status"], "incomplete", "{events:#?}");
    assert_eq!(last["chunk_failures"], 1, "{last}");
    assert_eq!(last["judged_chunks"], 1, "{last}");
    assert_eq!(last["issues"], 0, "{last}");
    assert_eq!(last["blocked"], false, "{last}");
    assert!(last["reason"].as_str().unwrap().contains("400"), "{last}");
    assert_eq!(count(&events, "complete"), 0, "{events:#?}");
    assert_eq!(code, 1);
}

/// The exit code can be configured away; the event still tells the truth.
#[test]
fn a_failed_chunk_is_incomplete_even_when_it_does_not_fail_the_run() {
    let config = format!("{CHUNKED}  fail_on_incomplete: false\n");
    let (events, code) = review(&ONE_REFUSED, &config);
    assert_eq!(events.last().unwrap()["status"], "incomplete");
    assert_eq!(count(&events, "complete"), 0, "{events:#?}");
    assert_eq!(code, 0);
}

/// The deterministic findings survive a failed model call; the review does not.
#[test]
fn a_failed_single_request_with_findings_is_incomplete() {
    let word = format!("AKIA{} {REFUSED}", "Q7RTZ4KPWX2MNB5V");
    let (events, _) = review(&[("b.py", &word)], "{}\n");
    let last = events.last().unwrap();
    assert_eq!(last["status"], "incomplete", "{events:#?}");
    assert_eq!(last["chunk_failures"], 1, "{last}");
    assert_eq!(last["judged_chunks"], 0, "{last}");
    assert!(last["issues"].as_u64().unwrap() > 0, "{last}");
    assert_eq!(count(&events, "complete"), 0, "{events:#?}");
}

/// Nothing to show at all: the run ends with `error`, as before.
#[test]
fn a_failed_single_request_without_findings_ends_with_error() {
    let (events, code) = review(&ONE_REFUSED[1..], "{}\n");
    assert_eq!(events.last().unwrap()["status"], "error", "{events:#?}");
    assert_eq!(count(&events, "complete"), 0, "{events:#?}");
    assert_eq!(code, 1);
}

#[test]
fn a_full_review_ends_with_complete_as_before() {
    for (files, config) in [
        (vec![("a.txt", "birds"), ("b.txt", "trees")], CHUNKED),
        (vec![("a.txt", "birds")], "{}\n"),
    ] {
        let (events, code) = review(&files, config);
        let last = events.last().unwrap().as_object().unwrap();
        let mut keys: Vec<&str> = last.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["blocked", "issues", "status", "timestamp", "tokens"]);
        assert_eq!(last["status"], "complete", "{events:#?}");
        assert_eq!(count(&events, "incomplete"), 0);
        assert_eq!(code, 0, "{events:#?}");
    }
}
