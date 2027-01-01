//! A batch the model did not scan is not scanned (#916): the result says so, the
//! run does not pass, and `--incremental` offers its files again.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

/// The provider refuses every request that contains this text, while it is down.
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

/// An OpenAI-compatible provider that finds nothing. While `down` is set it
/// refuses the requests that contain [`REFUSED`].
fn provider(down: Arc<AtomicBool>) -> String {
    provider_that(down, || {})
}

/// [`provider`] that calls `on_request` before it answers.
fn provider_that(down: Arc<AtomicBool>, on_request: impl Fn() + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let refused = read_request(&mut stream).contains(REFUSED);
            on_request();
            let (status, body) = if refused && down.load(Ordering::SeqCst) {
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

/// Two files, scanned one per batch; the provider refuses the second.
fn project(config: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".cora.yaml"), config).unwrap();
    std::fs::write(dir.path().join("a.py"), "birds = 1\n").unwrap();
    std::fs::write(dir.path().join("b.py"), format!("{REFUSED} = 1\n")).unwrap();
    dir
}

/// Run `cora scan` with one file per batch: (stdout, stderr, exit code).
fn scan(root: &Path, home: &Path, url: &str, args: &[&str]) -> (String, String, i32) {
    let out = Command::new(env!("CARGO_BIN_EXE_cora"))
        .args([
            "scan",
            "--format",
            "json",
            "--batch-files",
            "1",
            "--extensions",
            "py",
        ])
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("CODECORA_HOME", home)
        .env("CORA_EMBED_OFFLINE", "1")
        .env("CORA_API_KEY", "dummy")
        .env("CORA_PROVIDER", "openai")
        .env("CORA_MODEL", "m")
        .env("CORA_BASE_URL", url)
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn a_failed_batch_is_in_the_result_and_the_scan_does_not_pass() {
    let home = tempfile::tempdir().unwrap();
    let url = provider(Arc::new(AtomicBool::new(true)));

    let (out, err, code) = scan(project("{}\n").path(), home.path(), &url, &[]);
    assert!(
        out.contains("Incomplete: 1 of 2 batches failed (1 files not reviewed by the model)"),
        "{out}\n{err}"
    );
    assert_eq!(code, 1, "{out}\n{err}");

    let allowed = project("review:\n  fail_on_incomplete: false\n");
    let (out, err, code) = scan(allowed.path(), home.path(), &url, &[]);
    assert!(out.contains("Incomplete"), "{out}\n{err}");
    assert_eq!(code, 0, "{out}\n{err}");
}

#[test]
fn an_incremental_scan_offers_the_files_of_a_failed_batch_again() {
    let home = tempfile::tempdir().unwrap();
    let dir = project("{}\n");
    let down = Arc::new(AtomicBool::new(true));
    let url = provider(Arc::clone(&down));
    let run = || scan(dir.path(), home.path(), &url, &["--incremental"]);

    let (_, err, code) = run();
    assert!(err.contains("2 files to review"), "{err}");
    assert_eq!(code, 1);

    down.store(false, Ordering::SeqCst);
    let (out, err, code) = run();
    assert!(
        err.contains("1 files to review"),
        "only b.py is left: {err}"
    );
    assert!(!out.contains("Incomplete"), "{out}");
    assert_eq!(code, 0, "{out}\n{err}");

    let (_, err, _) = run();
    assert!(err.contains("No files to scan"), "{err}");
}

/// #933: `--no-llm` does not count as a scan by the model, the other way round
/// it does.
#[test]
fn an_incremental_scan_offers_the_files_no_model_has_read() {
    let home = tempfile::tempdir().unwrap();
    let dir = project("{}\n");
    let url = provider(Arc::new(AtomicBool::new(false)));
    let run = |args: &[&str]| {
        let args = [&["--incremental"], args].concat();
        scan(dir.path(), home.path(), &url, &args).1
    };
    let rules_only = ["--no-llm"];

    assert!(run(&rules_only).contains("2 files to review"));
    assert!(run(&rules_only).contains("No files to scan"));
    assert!(run(&[]).contains("2 files to review"));
    assert!(run(&[]).contains("No files to scan"));

    std::fs::write(dir.path().join("a.py"), "birds = 2\n").unwrap();
    assert!(run(&[]).contains("1 files to review"));
    assert!(run(&rules_only).contains("No files to scan"));

    // The list of cora 0.24.0 and before does not say who scanned a file.
    let cache = home.path().join("cora-code/scan-cache.json");
    let mut old: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("judged").unwrap();
    std::fs::write(&cache, old.to_string()).unwrap();
    assert!(run(&rules_only).contains("No files to scan"));
    assert!(run(&[]).contains("2 files to review"));
}

/// #933: the model has not read what was written while it was answering.
#[test]
fn a_file_edited_during_an_incremental_scan_is_offered_again() {
    let home = tempfile::tempdir().unwrap();
    let dir = project("{}\n");
    let edited = dir.path().join("a.py");
    let url = provider_that(Arc::new(AtomicBool::new(false)), move || {
        std::fs::write(&edited, "birds = 3\n").unwrap();
    });
    let run = || scan(dir.path(), home.path(), &url, &["--incremental"]).1;

    assert!(run().contains("2 files to review"));
    assert!(run().contains("1 files to review"));
    assert!(run().contains("No files to scan"));
}
