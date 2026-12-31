use std::io::{Read, Write};

use anyhow::{Context, Result, bail};
use colored::Colorize;
use serde_json::json;

/// Upload options for the upload-sarif subcommand.
pub struct UploadOptions {
    /// Path to SARIF file to upload (None = read from stdin).
    pub file: Option<String>,
    /// GitHub repository in "owner/repo" format.
    pub repo: Option<String>,
    /// Git ref for the upload: a full ref, or the name of a branch or tag.
    pub ref_name: Option<String>,
    /// Commit that was analysed (None = HEAD).
    pub commit_sha: Option<String>,
    /// GitHub token for authentication.
    pub token: Option<String>,
}

/// Where a SARIF document goes, resolved before any work is spent on making it.
pub struct UploadTarget {
    token: String,
    owner: String,
    repo: String,
    /// `refs/heads/<branch>`, `refs/tags/<tag>`, `refs/pull/<n>/merge` or `/head`.
    full_ref: String,
    commit_sha: String,
}

impl UploadTarget {
    pub fn resolve(opts: &UploadOptions) -> Result<Self> {
        let token = opts
            .token
            .clone()
            .filter(|t| !t.is_empty())
            .context("GITHUB_TOKEN is required (set env var or pass --token)")?;
        let (owner, repo) = resolve_repo(opts.repo.as_deref())?;
        Ok(Self {
            token,
            owner,
            repo,
            full_ref: resolve_ref(opts.ref_name.as_deref())?,
            commit_sha: resolve_commit(opts.commit_sha.as_deref())?,
        })
    }
}

/// Upload a SARIF file to GitHub Code Scanning.
///
/// Reads the SARIF content from the specified file or stdin, then POSTs it
/// to the GitHub Code Scanning API.
pub async fn execute_upload(opts: &UploadOptions) -> Result<i32> {
    let target = UploadTarget::resolve(opts)?;
    let sarif_content = read_sarif(opts.file.as_deref())?;
    upload_sarif(&target, &sarif_content).await
}

/// Compress and encode `sarif` as the API wants it.
fn encode_sarif(sarif: &str) -> Result<String> {
    use base64::Engine;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(sarif.as_bytes())?;
    let compressed = gz.finish()?;

    // GitHub limits the compressed file.
    const MAX_SARIF_SIZE: usize = 10 * 1024 * 1024;
    if compressed.len() > MAX_SARIF_SIZE {
        bail!(
            "The SARIF file is {} bytes after compression, exceeding GitHub's 10MB limit. Consider reviewing a smaller diff.",
            compressed.len()
        );
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(compressed))
}

/// Upload a SARIF document. Messages go to stderr: `cora review --upload` prints
/// the document itself to stdout.
pub async fn upload_sarif(target: &UploadTarget, sarif_content: &str) -> Result<i32> {
    let UploadTarget {
        token,
        owner,
        repo,
        full_ref,
        commit_sha,
    } = target;

    // Validate it's valid JSON (basic sanity check)
    let parsed: serde_json::Value =
        serde_json::from_str(sarif_content).context("SARIF file does not contain valid JSON")?;

    // Ensure it has the $schema field (basic SARIF validation)
    if parsed.get("$schema").is_none() {
        bail!("File does not appear to be a valid SARIF document (missing $schema)");
    }

    let sarif = encode_sarif(sarif_content)?;

    eprintln!(
        "{} Uploading SARIF to {owner}/{repo} (ref: {full_ref}, commit: {commit_sha})",
        "→".cyan(),
    );

    // Set by GitHub Actions, also on GitHub Enterprise Server.
    let api = std::env::var("GITHUB_API_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_string());
    let api = api.trim_end_matches('/');
    let url = format!("{api}/repos/{owner}/{repo}/code-scanning/sarifs");

    let client = crate::http::builder().build()?;
    let response = client
        .post(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "commit_sha": commit_sha, "ref": full_ref, "sarif": sarif }))
        .send()
        .await
        .context("Failed to send request to GitHub API")?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();

    if status.is_success() {
        eprintln!(
            "{} SARIF uploaded successfully to GitHub Code Scanning.",
            "✓".green()
        );

        // Parse the response for additional info
        if let Ok(resp_json) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(id) = resp_json.get("id").and_then(|v| v.as_str()) {
                eprintln!("   Analysis ID: {id}");
            }
        }

        Ok(0)
    } else {
        // Try to extract a useful error message
        let error_msg = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .or_else(|| v.get("errors")?.get(0)?.get("message"))
                    .and_then(|m| m.as_str())
                    .map(std::string::ToString::to_string)
            })
            .unwrap_or_else(|| body.clone());

        eprintln!(
            "{} Upload failed (HTTP {}): {}",
            "✗".red(),
            status,
            error_msg
        );

        // Common error hints
        let hint = match status.as_u16() {
            401 => Some("Check that your GITHUB_TOKEN is valid and not expired."),
            403 => Some(
                "The token may lack security_events write permission. Use a token with the 'security_events' scope.",
            ),
            404 => Some("Check the repository name and that you have access to it."),
            422 => Some("The SARIF file may be invalid or exceed size limits (max 10MB)."),
            429 => Some("Rate limited. Wait a moment and try again."),
            _ => None,
        };

        if let Some(h) = hint {
            eprintln!("   {}", h.yellow());
        }

        Ok(1)
    }
}

/// Read SARIF content from a file or stdin.
fn read_sarif(file: Option<&str>) -> Result<String> {
    if let Some(path) = file {
        std::fs::read_to_string(path).with_context(|| format!("Failed to read SARIF file: {path}"))
    } else {
        eprintln!(
            "{} Reading SARIF from stdin (Ctrl+D to finish)...",
            "ℹ".blue()
        );
        let mut content = String::new();
        std::io::stdin()
            .read_to_string(&mut content)
            .context("Failed to read from stdin")?;
        Ok(content)
    }
}

/// Resolve the GitHub repository from CLI flag, env var, or git remote.
fn resolve_repo(cli_repo: Option<&str>) -> Result<(String, String)> {
    if let Some(repo) = cli_repo {
        let parts: Vec<&str> = repo.split('/').collect();
        if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
            bail!("Invalid repository format '{repo}'. Expected 'owner/repo'.");
        }
        return Ok((parts[0].to_string(), parts[1].to_string()));
    }

    // Try to detect from git remote
    match crate::git::get_repo_info() {
        Ok((owner, repo_name, _branch)) => {
            if owner == "unknown" || repo_name == "unknown" {
                bail!(
                    "Could not detect repository from git remote. \
                     Set GITHUB_REPOSITORY or pass --repo owner/repo."
                );
            }
            Ok((owner, repo_name))
        }
        Err(_) => {
            bail!(
                "Could not detect repository. Set GITHUB_REPOSITORY env var or pass --repo owner/repo."
            );
        }
    }
}

/// First line that `git rev-parse <args>` prints, if it succeeds and is not empty.
fn rev_parse(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("rev-parse")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .next()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
}

/// The full ref from the CLI flag, env var, or the current branch.
fn resolve_ref(cli_ref: Option<&str>) -> Result<String> {
    let name = match cli_ref {
        Some(full) if full.starts_with("refs/") => return Ok(full.to_string()),
        Some(name) if !name.is_empty() && !name.starts_with('-') => name.to_string(),
        Some(name) if !name.is_empty() => bail!("Invalid ref name '{name}'."),
        _ => crate::git::get_current_branch().context(
            "Could not detect the current branch. Pass --ref-name, for example refs/heads/main.",
        )?,
    };
    // A branch that exists only on GitHub is unknown here.
    let known = rev_parse(&["--symbolic-full-name", &name])
        .filter(|f| f.starts_with("refs/heads/") || f.starts_with("refs/tags/"));
    Ok(known.unwrap_or_else(|| format!("refs/heads/{name}")))
}

/// The commit from the CLI flag, env var, or HEAD.
fn resolve_commit(cli_commit: Option<&str>) -> Result<String> {
    match cli_commit.filter(|c| !c.is_empty()) {
        Some(sha) if sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit()) => {
            Ok(sha.to_string())
        }
        Some(sha) => bail!("Invalid commit '{sha}'. Expected the full SHA of 40 digits."),
        None => rev_parse(&["HEAD"]).context(
            "Could not detect the current commit. Pass --commit-sha or run inside a git repo.",
        ),
    }
}
