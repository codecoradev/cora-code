//! SEP-2640 Skills extension (`io.modelcontextprotocol/skills`).
//!
//! Three usage skills are embedded at compile time (`include_str!`) and
//! served as `skill://` resources. The manifest (file URIs, SHA-256 digests,
//! byte sizes) is computed from the embedded bytes at runtime, so a host can
//! verify every read against it.

use sha2::{Digest, Sha256};

/// Skills results are identical for every client and fixed for the lifetime
/// of the server process, so they can be cached by anyone for a few minutes.
const TTL_MS: u64 = 300_000;
const CACHE_SCOPE: &str = "server";

const SKILL_MIME: &str = "text/markdown";

/// A skill's `SKILL.md`, embedded at compile time.
struct Skill {
    /// Directory URI, `skill://<name>` — no trailing slash. The last segment
    /// MUST equal the frontmatter `name`.
    dir: &'static str,
    text: &'static str,
}

const SKILLS: [Skill; 3] = [
    Skill {
        dir: "skill://cora-review-workflow",
        text: include_str!("skills/cora-review-workflow/SKILL.md"),
    },
    Skill {
        dir: "skill://prefer-cora-search",
        text: include_str!("skills/prefer-cora-search/SKILL.md"),
    },
    Skill {
        dir: "skill://findings-triage",
        text: include_str!("skills/findings-triage/SKILL.md"),
    },
];

/// One single-line scalar from the SKILL.md YAML frontmatter.
fn frontmatter_field(text: &str, field: &str) -> Option<String> {
    let block = text.strip_prefix("---\n")?.split("\n---").next()?;
    let prefix = format!("{field}: ");
    block
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .map(|value| value.trim().to_string())
}

fn skill_file_uri(skill: &Skill) -> String {
    format!("{}/SKILL.md", skill.dir)
}

/// The manifest entry for a skill's `SKILL.md`, computed from its bytes.
fn manifest_entry(skill: &Skill) -> serde_json::Value {
    let digest = Sha256::digest(skill.text.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    serde_json::json!({
        "uri": skill_file_uri(skill),
        "digest": format!("sha256:{hex}"),
        "size": skill.text.len(),
    })
}

/// A complete skill entry: SKILL.md URI, frontmatter, and the file manifest.
fn entry(skill: &Skill) -> serde_json::Value {
    serde_json::json!({
        "uri": skill_file_uri(skill),
        "frontmatter": {
            "name": frontmatter_field(skill.text, "name").unwrap_or_default(),
            "description": frontmatter_field(skill.text, "description").unwrap_or_default(),
        },
        "resources": [manifest_entry(skill)],
    })
}

/// Every skill entry, complete — a client never needs `skills/get` for
/// metadata it already has.
pub fn list_entries() -> serde_json::Value {
    serde_json::json!({
        "resultType": "complete",
        "skills": SKILLS.iter().map(entry).collect::<Vec<_>>(),
        "ttlMs": TTL_MS,
        "cacheScope": CACHE_SCOPE,
    })
}

/// One skill entry by URI (`skill://<name>/SKILL.md`), or `None` if unknown.
pub fn get_entry(uri: &str) -> Option<serde_json::Value> {
    SKILLS
        .iter()
        .find(|skill| skill_file_uri(skill) == uri)
        .map(|skill| {
            serde_json::json!({
                "resultType": "complete",
                "skill": entry(skill),
                "ttlMs": TTL_MS,
                "cacheScope": CACHE_SCOPE,
            })
        })
}

/// The `resources/read` result for a skill file URI, or `None` if unknown.
pub fn read_contents(uri: &str) -> Option<serde_json::Value> {
    SKILLS.iter().find(|s| skill_file_uri(s) == uri).map(|s| {
        serde_json::json!({
            "resultType": "complete",
            "contents": [{
                "uri": skill_file_uri(s),
                "mimeType": SKILL_MIME,
                "text": s.text,
            }],
            "ttlMs": TTL_MS,
            "cacheScope": CACHE_SCOPE,
        })
    })
}

/// The direct children of a skill directory URI (`skill://<name>`), or `None`
/// when the URI is not a served directory.
pub fn directory_read(uri: &str) -> Option<serde_json::Value> {
    SKILLS.iter().find(|skill| skill.dir == uri).map(|skill| {
        serde_json::json!({
            "resultType": "complete",
            "resources": [{
                "uri": skill_file_uri(skill),
                "name": "SKILL.md",
                "mimeType": SKILL_MIME,
            }],
            "ttlMs": TTL_MS,
            "cacheScope": CACHE_SCOPE,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_name_matches_the_directory_segment() {
        for skill in &SKILLS {
            let name = frontmatter_field(skill.text, "name").unwrap();
            let segment = skill.dir.rsplit('/').next().unwrap();
            assert_eq!(name, segment, "{}", skill.dir);
            assert!(frontmatter_field(skill.text, "description").unwrap().len() > 20);
        }
    }

    #[test]
    fn manifest_digests_and_sizes_match_the_embedded_bytes() {
        for skill in &SKILLS {
            let file = manifest_entry(skill);
            let expected = Sha256::digest(skill.text.as_bytes());
            let expected_hex: String = expected.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(file["digest"], format!("sha256:{expected_hex}"));
            assert_eq!(file["size"], skill.text.len());
            // SEP-2640: hosts verify byte size and digest against the manifest.
            assert!(skill.text.len() <= 10 * 1024, "{}", skill.dir);
        }
    }

    #[test]
    fn list_get_and_read_cover_every_skill() {
        let listed = list_entries();
        assert_eq!(listed["resultType"], "complete");
        assert_eq!(listed["ttlMs"], TTL_MS);
        assert_eq!(listed["cacheScope"], CACHE_SCOPE);
        let skills = listed["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 3);
        for skill in skills {
            let uri = skill["uri"].as_str().unwrap();
            assert!(uri.starts_with("skill://"));
            let got = get_entry(uri).unwrap();
            assert_eq!(got["resultType"], "complete");
            assert_eq!(got["ttlMs"], TTL_MS);
            assert_eq!(got["cacheScope"], CACHE_SCOPE);
            assert_eq!(got["skill"]["frontmatter"], skill["frontmatter"]);
            let contents = read_contents(uri).unwrap()["contents"][0].clone();
            assert_eq!(contents["uri"], uri);
            assert!(contents["text"].as_str().unwrap().starts_with("---\n"));
        }
        assert!(get_entry("skill://nope/SKILL.md").is_none());
        assert!(read_contents("skill://nope/SKILL.md").is_none());
    }

    #[test]
    fn directory_read_lists_the_skill_files() {
        let listed = directory_read("skill://prefer-cora-search").unwrap();
        assert_eq!(listed["resultType"], "complete");
        let resources = listed["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0]["uri"], "skill://prefer-cora-search/SKILL.md");
        assert_eq!(resources[0]["mimeType"], "text/markdown");
        assert!(directory_read("skill://nope").is_none());
    }
}
