//! Markdown awareness for the review/scan pipeline.
//!
//! Markdown files (`.md`, `.mdx`, `.markdown`) frequently contain fenced code
//! blocks that are **documentation examples**, not executable code. Treating
//! their contents like real source code produces false positives — e.g. a
//! `git push` line inside a ` ```bash ` block flagged as SQL injection (#329).
//!
//! This module detects fenced code blocks (` ``` ` / `~~~`) within a diff chunk
//! and exposes which new-file line numbers fall inside them, so findings can be
//! filtered out.

use std::collections::HashSet;

use crate::engine::diff_parser::{DiffLineType, FileChunk};

/// True if the path looks like a Markdown documentation file.
pub fn is_markdown(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.ends_with(".md") || lower.ends_with(".mdx") || lower.ends_with(".markdown")
}

/// Compute the set of new-file line numbers that fall **inside** fenced code
/// blocks for a single diff chunk.
///
/// Only lines present in the *new* file are considered (Add + Context). Removed
/// lines are skipped so they cannot corrupt fence state. The opening fence does
/// not need to be part of the diff itself — context lines carry it too, which
/// keeps this reliable when only the body of a code block was edited.
///
/// Fence state is tracked across all hunks in the chunk in document order. This
/// is exact when a code block lives within contiguous lines and a best-effort
/// approximation when a fence spans non-contiguous hunks.
/// The fence character a line opens or closes: ` ``` ` → `` ` ``, `~~~` →
/// `~`, anything else → `None`. Indented fences count (the marker may sit
/// after leading whitespace).
fn fence_marker(text: &str) -> Option<char> {
    let trimmed = text.trim_start();
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

pub fn lines_inside_code_blocks(chunk: &FileChunk) -> HashSet<u32> {
    let mut inside = HashSet::new();
    // A fence is closed only by a marker with the same character (CommonMark):
    // a `~~~` line inside a ``` block is content, not a closer.
    let mut open_fence: Option<char> = None;

    for hunk in &chunk.chunks {
        for line in &hunk.lines {
            // Removed lines don't exist in the new file — skip to keep fence
            // state faithful to the post-change document.
            if line.line_type == DiffLineType::Remove {
                continue;
            }

            let is_marker = match (open_fence, fence_marker(&line.content)) {
                (None, Some(c)) => {
                    open_fence = Some(c);
                    true
                }
                (Some(c), Some(mark)) if mark == c => {
                    open_fence = None;
                    true
                }
                _ => false,
            };

            if !is_marker && open_fence.is_some() {
                if let Some(ln) = line.new_line_no {
                    if ln > 0 {
                        inside.insert(ln);
                    }
                }
            }
        }
    }

    inside
}

/// Compute the set of line numbers that sit **outside** fenced code blocks
/// for a plain `(line number, text)` file view (`cora scan`, the comment
/// context in `comment_context.rs`). Same fence rules as
/// [`lines_inside_code_blocks`]: a fence opens with ` ``` ` or `~~~` after
/// optional indentation and closes only with a marker of the same character.
/// Fence marker lines toggle state and are only outside while no fence is
/// open; they never carry scannable code.
pub fn lines_outside_code_blocks(lines: &[(u32, &str)]) -> HashSet<u32> {
    let mut outside = HashSet::new();
    let mut open_fence: Option<char> = None;
    for &(line_no, text) in lines {
        let marker = fence_marker(text);
        match (open_fence, marker) {
            (None, Some(c)) => open_fence = Some(c),
            (Some(c), Some(mark)) if mark == c => open_fence = None,
            _ => {}
        }
        if open_fence.is_none() {
            outside.insert(line_no);
        }
    }
    outside
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::diff_parser::{DiffHunk, DiffLine};

    fn chunk(file: &str, lines: &[(DiffLineType, &str, u32)]) -> FileChunk {
        FileChunk {
            old_path: None,
            new_path: Some(file.to_string()),
            language: "markdown".to_string(),
            chunks: vec![DiffHunk {
                old_start: 1,
                old_count: 1,
                new_start: 1,
                new_count: lines.len() as u32,
                header: String::new(),
                lines: lines
                    .iter()
                    .map(|(lt, content, ln)| DiffLine {
                        line_type: *lt,
                        content: content.to_string(),
                        old_line_no: None,
                        new_line_no: Some(*ln),
                    })
                    .collect(),
            }],
            is_binary: false,
            is_deleted: false,
            is_new: false,
        }
    }

    #[test]
    fn detects_markdown_extensions() {
        assert!(is_markdown("README.md"));
        assert!(is_markdown("docs/guide.MDX"));
        assert!(is_markdown("notes.markdown"));
        assert!(!is_markdown("src/main.rs"));
        assert!(!is_markdown("config.yaml"));
    }

    #[test]
    fn lines_inside_backtick_fence() {
        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Add, "Intro", 1),
                (DiffLineType::Add, "```bash", 2),
                (DiffLineType::Add, "git push origin vX.Y.Z", 3),
                (DiffLineType::Add, "git tag vX.Y.Z", 4),
                (DiffLineType::Add, "```", 5),
                (DiffLineType::Add, "Done.", 6),
            ],
        );
        let inside = lines_inside_code_blocks(&c);
        assert!(inside.contains(&3));
        assert!(inside.contains(&4));
        assert!(!inside.contains(&1));
        assert!(!inside.contains(&6));
        // Fence lines themselves are not "inside".
        assert!(!inside.contains(&2));
        assert!(!inside.contains(&5));
    }

    #[test]
    fn lines_inside_tilde_fence() {
        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Add, "~~~sql", 1),
                (DiffLineType::Add, "SELECT 1;", 2),
                (DiffLineType::Add, "~~~", 3),
            ],
        );
        let inside = lines_inside_code_blocks(&c);
        assert!(inside.contains(&2));
    }

    #[test]
    fn lines_outside_view_matches_fence_state() {
        let lines: Vec<(u32, &str)> = vec![
            (1, "Intro"),
            (2, "  ```bash"),
            (3, "SELECT 1;"),
            (4, "```"),
            (5, "with `span`"),
        ];
        let outside = lines_outside_code_blocks(&lines);
        assert!(outside.contains(&1));
        assert!(outside.contains(&4)); // closing marker
        assert!(outside.contains(&5));
        assert!(!outside.contains(&2)); // opening marker
        assert!(!outside.contains(&3)); // fenced body
    }

    #[test]
    fn fence_closes_only_on_the_same_character() {
        // A `~~~` line inside a ``` fence is content (CommonMark), not a
        // closer — before #845's review this toggled the state and left the
        // rest of the file misclassified.
        let lines: Vec<(u32, &str)> = vec![
            (1, "```text"),
            (2, "~~~ a tilde line is content"),
            (3, "code"),
            (4, "```"),
            (5, "after"),
        ];
        let outside = lines_outside_code_blocks(&lines);
        assert_eq!(outside, HashSet::from([4, 5]));

        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Add, "```bash", 1),
                (DiffLineType::Add, "~~~", 2),
                (DiffLineType::Add, "still code", 3),
                (DiffLineType::Add, "```", 4),
                (DiffLineType::Add, "prose", 5),
            ],
        );
        let inside = lines_inside_code_blocks(&c);
        assert!(inside.contains(&2));
        assert!(inside.contains(&3));
        assert!(!inside.contains(&1));
        assert!(!inside.contains(&4));
        assert!(!inside.contains(&5));
    }

    #[test]
    fn no_fence_yields_empty() {
        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Add, "Just prose.", 1),
                (DiffLineType::Add, "No code here.", 2),
            ],
        );
        assert!(lines_inside_code_blocks(&c).is_empty());
    }

    #[test]
    fn context_line_fence_covers_added_body() {
        // Only the body line is added; the fences are pre-existing context.
        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Context, "```bash", 2),
                (DiffLineType::Add, "git push origin vX.Y.Z", 3),
                (DiffLineType::Context, "```", 4),
            ],
        );
        let inside = lines_inside_code_blocks(&c);
        assert!(
            inside.contains(&3),
            "added body inside context fence must be detected"
        );
    }

    #[test]
    fn removed_lines_do_not_corrupt_fence_state() {
        // A removed closing fence must not leave the tracker stuck "inside".
        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Add, "```bash", 1),
                (DiffLineType::Remove, "old line", 0), // removed; old file only
                (DiffLineType::Add, "git push", 2),
                (DiffLineType::Add, "```", 3),
                (DiffLineType::Add, "prose after", 4),
            ],
        );
        let inside = lines_inside_code_blocks(&c);
        assert!(inside.contains(&2));
        assert!(
            !inside.contains(&4),
            "prose after a closed fence must not be flagged"
        );
    }

    #[test]
    fn indented_fence_marker_works() {
        // Some templates indent fences; the marker is detected after trim.
        let c = chunk(
            "doc.md",
            &[
                (DiffLineType::Add, "  ```", 1),
                (DiffLineType::Add, "  code", 2),
                (DiffLineType::Add, "  ```", 3),
            ],
        );
        let inside = lines_inside_code_blocks(&c);
        assert!(inside.contains(&2));
    }
}
