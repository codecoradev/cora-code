//! `cora upload-sarif` and `cora review --upload` follow the API of GitHub:
//! `POST /repos/{owner}/{repo}/code-scanning/sarifs` (#939).

use base64::Engine;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};

/// A GitHub API that answers every request with `status` and hands on the body.
fn github(status: &'static str) -> (String, Receiver<(String, serde_json::Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut data = Vec::new();
            let mut buf = [0u8; 8192];
            let (head, body) = loop {
                let n = stream.read(&mut buf).unwrap();
                data.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&data).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .to_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                        .unwrap_or(0usize);
                    if body.len() >= len {
                        break (head.to_string(), body.to_string());
                    }
                }
                assert!(n > 0, "request ended early");
            };
            let reply = r#"{"id":"abc","message":"no"}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            let line = head.lines().next().unwrap_or("").to_string();
            let _ = tx.send((line, serde_json::from_str(&body).unwrap()));
        }
    });
    (url, rx)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t.invalid", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository on branch `topic` with a staged file; also its HEAD commit.
fn repo() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "topic"]);
    git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "base"]);
    std::fs::write(dir.path().join("a.py"), "x = 1\n").unwrap();
    git(dir.path(), &["add", "."]);
    let head = git(dir.path(), &["rev-parse", "HEAD"]);
    (dir, head)
}

fn cora(dir: &Path, api: &str, token: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_cora"))
        .args(args)
        .current_dir(dir)
        .env_remove("GITHUB_REF")
        .env_remove("GITHUB_SHA")
        .env("CODECORA_HOME", home.path())
        .env("CORA_NO_UPDATE_CHECK", "1")
        .env("NO_PROXY", "127.0.0.1")
        .env("GITHUB_API_URL", api)
        .env("GITHUB_REPOSITORY", "own/rep")
        .env("GITHUB_TOKEN", token)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn decode(body: &serde_json::Value) -> serde_json::Value {
    let gz = base64::engine::general_purpose::STANDARD
        .decode(body["sarif"].as_str().unwrap())
        .unwrap();
    serde_json::from_reader(flate2::read::GzDecoder::new(&gz[..])).unwrap()
}

const REVIEW: &[&str] = &["review", "--staged", "--no-llm", "--quiet", "--upload"];

#[test]
fn the_request_has_the_commit_the_full_ref_and_the_encoded_document() {
    let (dir, head) = repo();
    let (api, requests) = github("202 Accepted");
    let out = cora(dir.path(), &api, "t", REVIEW, &[]);
    assert!(out.status.success(), "{out:?}");
    // Only the document is on stdout.
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();

    let (line, body) = requests.recv().unwrap();
    assert!(line.starts_with("POST /repos/own/rep/code-scanning/sarifs "));
    assert_eq!(body["commit_sha"], head.as_str());
    assert_eq!(body["ref"], "refs/heads/topic");
    assert_eq!(decode(&body), printed);

    std::fs::write(dir.path().join("r.sarif"), &out.stdout).unwrap();
    git(dir.path(), &["tag", "v1"]);
    let pull = "refs/pull/7/merge";
    let sha = "0123456789012345678901234567890123456789";
    let upload = &["upload-sarif", "r.sarif"][..];
    for (args, env, full_ref, commit) in [
        (
            upload.to_vec(),
            vec![("GITHUB_REF", pull), ("GITHUB_SHA", sha)],
            pull,
            sha,
        ),
        (
            [upload, &["--ref-name", "v1"]].concat(),
            vec![],
            "refs/tags/v1",
            head.as_str(),
        ),
        (
            [upload, &["--ref-name", "elsewhere"]].concat(),
            vec![],
            "refs/heads/elsewhere",
            head.as_str(),
        ),
    ] {
        let out = cora(dir.path(), &api, "t", &args, &env);
        assert!(out.status.success(), "{out:?}");
        let (_, body) = requests.recv().unwrap();
        assert_eq!(body["ref"], full_ref);
        assert_eq!(body["commit_sha"], commit);
        assert_eq!(decode(&body), printed);
    }
}

#[test]
fn a_failed_upload_does_not_pass() {
    let (dir, _) = repo();
    let (api, _requests) = github("403 Forbidden");
    let out = cora(dir.path(), &api, "t", REVIEW, &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn a_missing_token_is_reported_before_the_review() {
    let (dir, _) = repo();
    let out = cora(dir.path(), "http://127.0.0.1:9", "", REVIEW, &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("GITHUB_TOKEN is required"));
}
