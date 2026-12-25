//! Comment & Markdown context for the deterministic secret/injection scanners (#845).
//!
//! Secret and injection rules match textual shapes — credential-looking
//! assignments, eval-of-request, SQL keyword plus string concatenation. Those
//! shapes appear verbatim in comments and documentation prose: a Go example
//! in a Rust comment or a TOML sample in Markdown text is not a
//! vulnerability, yet the rules used to flag exactly those lines — in source
//! comments, in CHANGELOG prose, in TOML samples in docs.
//!
//! Before the secret/injection rules run, [`secret_skip_lines`] computes the
//! lines they must skip in one file:
//!
//! - **Code files**: lines that are *comment-only*. For the tree-sitter
//!   languages the spans come from the parsed AST (`index::ast`), which is
//!   exact for block comments and for comment-shaped text inside string
//!   literals (a `#` line inside a Rust raw string is not a comment). The
//!   line heuristic over the unambiguous leading-comment tokens (`//`, `#`,
//!   `--`, `/* */`, `<!-- -->`) covers regex-only languages and diff views,
//!   where the surrounding file is not available to parse.
//! - **Markdown** (`.md`/`.mdx`/`.markdown`): everything outside fenced code
//!   blocks (` ``` `/`~~~`, indented fences count) is prose. A prose line
//!   with an inline code span still matches — inline examples are meaningful.
//!
//! String literals keep matching everywhere: only whole comment-only lines
//! and Markdown prose are skipped, never a code line with a trailing comment.
//! Rules outside the secret/injection families keep their current behavior —
//! [`is_secret_or_injection_rule`] decides, and everything else (TODO
//! markers, role checks, debug config, ...) still scans comments.

use std::collections::HashSet;

use crate::engine::markdown::is_markdown;
use crate::engine::scan_input::ScanFile;

/// Does this rule belong to the secret/injection families that skip comments
/// and Markdown prose (#845)?
///
/// Covers the deterministic families (`crypto/*` password/secret hashing and
/// hardcoded-secret shapes, `injection/*`, `secrets/*`) and the two built-in
/// rules of the same families (`sec-hardcoded-secret`, `sec-sql-concat`).
/// TLS/SSL, auth and config rules are deliberately NOT included: their scope
/// is unchanged.
pub fn is_secret_or_injection_rule(rule_id: &str) -> bool {
    rule_id.starts_with("injection/")
        || rule_id.starts_with("secrets/")
        || (rule_id.starts_with("crypto/") && rule_id != "crypto/ssl-verify-disabled")
        || rule_id == "sec-hardcoded-secret"
        || rule_id == "sec-sql-concat"
}

/// Lines of `file` that secret/injection rules must skip: comment-only lines
/// in code files, prose lines in Markdown files.
pub fn secret_skip_lines(file: &ScanFile<'_>) -> HashSet<u32> {
    if is_markdown(file.path) {
        return markdown_prose_lines(&file.lines, &file.context_lines);
    }
    #[cfg(feature = "tree-sitter")]
    if let Some(skip) = ast_comment_only_lines(file) {
        return skip;
    }
    heuristic_comment_only_lines(file.language, &file.lines)
}

// ─── tree-sitter comment spans ──────────────────────────────────────────────

/// Comment-only lines from the AST, or `None` when the AST path does not
/// apply: the tree-sitter feature is off, the language has no grammar, or
/// `lines` is not the complete file (diff views) so there is nothing
/// meaningful to parse.
#[cfg(feature = "tree-sitter")]
fn ast_comment_only_lines(file: &ScanFile<'_>) -> Option<HashSet<u32>> {
    if !full_file_lines(&file.lines) {
        return None;
    }
    let language = crate::index::get_language(file.language)?;
    let content = file
        .lines
        .iter()
        .map(|(_, text)| *text)
        .collect::<Vec<_>>()
        .join("\n");
    let tree = crate::index::parse(content.as_bytes(), language)?;
    let mut spans = Vec::new();
    collect_comment_spans(&mut tree.walk(), &mut spans);
    if spans.is_empty() {
        return Some(HashSet::new());
    }
    spans.sort_unstable();
    spans.dedup();

    let mut skip = HashSet::new();
    let mut offset = 0usize;
    for &(line_no, text) in &file.lines {
        let start = offset + (text.len() - text.trim_start().len());
        let end = offset + text.trim_end().len();
        offset += text.len() + 1;
        if start == end {
            continue; // blank line: nothing to scan either way
        }
        // Comment spans are disjoint, so at most one can contain the line.
        let contained = spans
            .binary_search_by(|&(span_start, span_end)| {
                if span_end <= start {
                    std::cmp::Ordering::Less
                } else if span_start > start {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok_and(|idx| spans[idx].1 >= end);
        if contained {
            skip.insert(line_no);
        }
    }
    Some(skip)
}

/// Every comment node at the cursor and below it, as byte spans. The cursor
/// ends where it started.
///
/// Comment nodes are NOT descended into: some grammars nest comment nodes
/// inside comment nodes (tree-sitter-rust models doc comments as
/// `line_comment` with a `doc_comment` child), and nested spans break the
/// disjoint-sorted assumption the skip lookup relies on — the outer span
/// already covers everything inside it.
#[cfg(feature = "tree-sitter")]
fn collect_comment_spans(
    cursor: &mut tree_sitter::TreeCursor<'_>,
    spans: &mut Vec<(usize, usize)>,
) {
    let node = cursor.node();
    if node.kind().contains("comment") {
        spans.push((node.start_byte(), node.end_byte()));
        return;
    }
    // A cursor, because `Node::child(i)` walks all children before `i`.
    if cursor.goto_first_child() {
        loop {
            collect_comment_spans(cursor, spans);
            if !cursor.goto_next_sibling() {
                break;
            }
        }
        cursor.goto_parent();
    }
}

/// `true` when `lines` is the complete file: numbered 1..=n without gaps
/// (the whole-file view). Diff views (added lines only) fail this check.
#[cfg(feature = "tree-sitter")]
fn full_file_lines(lines: &[(u32, &str)]) -> bool {
    lines
        .iter()
        .enumerate()
        .all(|(i, (line_no, _))| *line_no as usize == i + 1)
}

// ─── line heuristic (regex-only languages, diff views) ──────────────────────

/// Comment-only lines by leading-token heuristic. Best-effort: a line is
/// comment-only when it starts (after whitespace) with the language's line
/// comment token, or sits inside a block comment. Only unambiguous tokens
/// are used — `#` is never a comment token in the C family, so `#include`
/// and `#define` keep matching.
fn heuristic_comment_only_lines(language: &str, lines: &[(u32, &str)]) -> HashSet<u32> {
    let (line_tokens, block) = comment_tokens(language);
    if line_tokens.is_empty() && block.is_none() {
        return HashSet::new();
    }
    let mut skip = HashSet::new();
    let mut in_block = false;
    for &(line_no, text) in lines {
        let trimmed = text.trim_start();
        if in_block {
            match block.and_then(|(_, end)| trimmed.split_once(end)) {
                // `... */` with only whitespace after: the whole line is the
                // comment's tail. Anything else after the closer is code that
                // must keep being scanned.
                Some((_, rest)) => {
                    in_block = false;
                    if rest.trim().is_empty() {
                        skip.insert(line_no);
                    }
                }
                None => {
                    skip.insert(line_no);
                }
            }
            continue;
        }
        if let Some((start, end)) = block
            && trimmed.starts_with(start)
        {
            match trimmed.split_once(end) {
                // `/* c */` closed on this line: comment-only only when
                // nothing but whitespace follows the closer.
                Some((_, rest)) if rest.trim().is_empty() => {
                    skip.insert(line_no);
                }
                // `/* c */ code`: code after the closer keeps the line
                // scannable; the block is already closed.
                Some(_) => {}
                // Unclosed: the whole line is the comment's opening.
                None => {
                    skip.insert(line_no);
                    in_block = true;
                }
            }
            continue;
        }
        if line_tokens.iter().any(|token| trimmed.starts_with(token)) {
            skip.insert(line_no);
        }
    }
    skip
}

/// `(line-comment tokens, block-comment delimiters)` for a file extension.
/// Languages missing here (JSON, plain text, ...) have no unambiguous token
/// and are scanned as before.
fn comment_tokens(
    ext: &str,
) -> (
    &'static [&'static str],
    Option<(&'static str, &'static str)>,
) {
    match ext {
        // C family and friends: `//` only, plus block comments. `#` is never
        // a comment token here (preprocessor directives, attributes).
        "rs" | "go" | "java" | "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "cs" | "php"
        | "scala" | "sc" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "swift" | "kt" | "kts"
        | "proto" | "dart" => (&["//"], Some(("/*", "*/"))),
        "py" | "pyi" | "rb" | "sh" | "bash" | "zsh" | "ps1" | "toml" | "yaml" | "yml" | "r"
        | "graphql" | "env" | "ini" | "properties" => (&["#"], None),
        "sql" => (&["--"], Some(("/*", "*/"))),
        "lua" | "hs" => (&["--"], None),
        "html" | "htm" | "vue" | "svelte" | "xml" | "svg" => (&[], Some(("<!--", "-->"))),
        "css" | "scss" | "less" => (&[], Some(("/*", "*/"))),
        _ => (&[], None),
    }
}

// ─── Markdown ───────────────────────────────────────────────────────────────

/// Prose lines of a Markdown file: everything outside fenced code blocks
/// that also carries no inline code span. Fenced code and inline spans
/// (`` ` ``) stay scannable — inline examples are meaningful (#845).
fn markdown_prose_lines(lines: &[(u32, &str)], context: &[(u32, &str)]) -> HashSet<u32> {
    // Fence state must be tracked over everything visible in the file —
    // targets AND diff context — otherwise a fenced block whose ``` opener
    // is an unchanged context line looks like prose to the added body lines
    // (review finding on #845; the pre-#845 fence tracker read context
    // lines for the same reason). Merged and sorted so fence state follows
    // the true file order, including across non-contiguous hunks. Context
    // lines only contribute state; the returned skip set is still restricted
    // to target lines.
    let mut visible: Vec<(u32, &str)> = lines.iter().chain(context.iter()).copied().collect();
    visible.sort_by_key(|(line_no, _)| *line_no);
    let outside = crate::engine::markdown::lines_outside_code_blocks(&visible);
    lines
        .iter()
        .filter(|(line_no, text)| outside.contains(line_no) && !text.contains('`'))
        .map(|(line_no, _)| *line_no)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::scanner::FileEntry;

    fn entry(path: &str, content: &str) -> FileEntry {
        FileEntry {
            path: path.to_string(),
            lines: content.lines().count(),
            content: content.to_string(),
        }
    }

    fn security_ids(e: &FileEntry) -> Vec<(String, u32)> {
        let files = crate::engine::scan_input::from_entries(std::slice::from_ref(e));
        crate::engine::security_scanner::scan_security_in(&files, 100)
            .into_iter()
            .map(|f| (f.rule_id, f.line))
            .collect()
    }

    fn rule_ids(e: &FileEntry) -> Vec<(String, u32)> {
        let cfg = crate::engine::rules::types::RulesConfig::default();
        let files = crate::engine::scan_input::from_entries(std::slice::from_ref(e));
        crate::engine::rules::run_rules_in(&files, &cfg)
            .into_iter()
            .map(|f| (f.rule_id, f.line))
            .collect()
    }

    // Synthetic fixture value, never a real credential; the marker keeps the
    // repo's own self-scan quiet on this line (a proven false positive).
    const PASSWORD: &str = r#"password = "hunter2hunter2""#; // cora-ignore: sec-hardcoded-secret -- synthetic fixture value in test code

    // (a) A Go-style example in a comment-only line is not flagged; the same
    // shape in real code still is.
    #[test]
    fn go_style_comment_line_is_not_flagged() {
        let e = entry(
            "src/a.rs",
            &format!("// Go password := \"hunter2hunter2\"\n{PASSWORD}\n"),
        );
        let ids = security_ids(&e);
        assert!(
            !ids.iter().any(|(_, line)| *line == 1),
            "comment line flagged: {ids:?}"
        );
        assert!(
            ids.iter().any(|(_, line)| *line == 2),
            "code line lost: {ids:?}"
        );
    }

    // (b) `#` and `--` comment-only lines are skipped; a trailing comment on
    // a code line does not exempt the line; bug-todo keeps matching comments
    // (rules outside the family keep their scope).
    #[test]
    fn comment_variants_are_skipped_but_other_rules_keep_matching() {
        let py = entry(
            "scripts/x.py",
            &format!("# {PASSWORD}\n{PASSWORD}  # real code\n"),
        );
        let py_ids = security_ids(&py);
        assert!(
            !py_ids.iter().any(|(_, line)| *line == 1),
            "hash comment flagged: {py_ids:?}"
        );
        assert!(
            py_ids.iter().any(|(_, line)| *line == 2),
            "code with trailing comment lost: {py_ids:?}"
        );

        let sql = entry("db/x.sql", &format!("-- {PASSWORD}\n"));
        assert!(
            !security_ids(&sql)
                .iter()
                .any(|(id, line)| *line == 1 && id.starts_with("crypto/")),
            "sql comment flagged"
        );

        let rs = entry("src/b.rs", &format!("// TODO: {PASSWORD}\n"));
        let ids = rule_ids(&rs);
        assert!(
            !ids.iter().any(|(id, _)| id == "sec-hardcoded-secret"),
            "secret rule fired in comment: {ids:?}"
        );
        assert!(
            ids.iter().any(|(id, _)| id == "bug-todo"),
            "bug-todo must keep matching comments: {ids:?}"
        );
    }

    // (c) Markdown: prose never matches, fenced code and inline spans do.
    #[test]
    fn markdown_prose_is_skipped_but_fenced_code_and_inline_spans_match() {
        let md = entry(
            "docs/notes.md",
            &format!(
                "Plain prose mentions {PASSWORD} in passing.\n\
                 Inline example: `{P}` for local dev.\n\
                 ```yaml\n\
                 {P}\n\
                 ```\n\
                 {P}\n",
                P = PASSWORD
            ),
        );
        let flagged: Vec<u32> = rule_ids(&md)
            .into_iter()
            .filter(|(id, _)| id == "sec-hardcoded-secret")
            .map(|(_, line)| line)
            .collect();
        // Prose (1) and the tail prose (6) stay silent; the inline span (2)
        // and the fenced body (4) fire.
        assert!(flagged.contains(&2) && flagged.contains(&4), "{flagged:?}");
        assert!(
            !flagged.iter().any(|l| *l == 1 || *l == 6),
            "prose flagged: {flagged:?}"
        );
    }

    // (d) String literals still match — only whole comment lines are skipped.
    #[test]
    fn string_literals_still_match() {
        let e = entry("src/c.rs", &format!("static S: &str = \"{PASSWORD}\";\n"));
        assert!(security_ids(&e).iter().any(|(_, line)| *line == 1));
    }

    // (e) The tree-sitter comment-span path: a `#` line inside a Rust raw
    // string is string content, not a comment — the AST keeps it scannable
    // where the line heuristic would have dropped it. Needs the tree-sitter
    // feature (default on).
    #[test]
    fn tree_sitter_spans_keep_string_literal_content_scannable() {
        let content = format!(
            "// real comment: {PASSWORD}\nlet cfg = r#\"\n# {P}\n\"#;\n",
            P = PASSWORD
        );
        let e = entry("src/d.rs", &content);
        let ids = security_ids(&e);
        assert!(
            !ids.iter().any(|(_, line)| *line == 1),
            "comment line flagged: {ids:?}"
        );
        assert!(
            ids.iter().any(|(_, line)| *line == 3),
            "raw-string line dropped by heuristic instead of AST: {ids:?}"
        );
    }

    #[test]
    fn markdown_prose_lines_respect_fences() {
        let e = entry(
            "docs/x.md",
            "prose\n```rust\ncode\n```\nprose with `span`\n",
        );
        let f = ScanFile::from_entry(&e);
        let skip = secret_skip_lines(&f);
        // Pure prose (1) is skipped. The closing marker (4) contains backticks,
        // so the inline-span check leaves it scannable — inert either way, a
        // fence marker matches no rule. The fenced body (3) and the inline
        // span (5) stay scannable.
        assert_eq!(skip, HashSet::from([1]));
    }

    #[test]
    fn block_closer_with_trailing_code_keeps_the_line_scannable() {
        // Heuristic path (CSS has no tree-sitter grammar): a line that ends a
        // block comment and then carries code is NOT comment-only. The review
        // of this diff caught the whole line being skipped (#845).
        let e = entry(
            "src/styles.css",
            // Synthetic token shape (36 filler chars), never a real credential.
            "/* banner\n\
              */ .alert { --key: \"ghp_1234567890abcdefghijklmnopqrstuvwxyz\" } // cora-ignore: secrets/github-token -- synthetic fixture value\n\
              .footer { color: red }\n",
        );
        let f = ScanFile::from_entry(&e);
        let skip = secret_skip_lines(&f);
        // Line 1 is the block-comment head; line 2 only STARTS with the
        // closer and then carries code, line 3 is plain code.
        assert_eq!(skip, HashSet::from([1]), "{skip:?}");

        let files = crate::engine::scan_input::from_entries(std::slice::from_ref(&e));
        let flagged = crate::engine::secrets_scanner::scan_secrets_in(&files, 50)
            .into_iter()
            .map(|f| f.line)
            .collect::<Vec<_>>();
        assert_eq!(flagged, vec![2], "code after the closer must be scanned");
    }
    #[test]
    fn is_secret_or_injection_rule_covers_the_families() {
        for id in [
            "crypto/hardcoded-secret",
            "crypto/weak-hash",
            "injection/sql-concat",
            "secrets/github-token",
            "secrets/high-confidence-in-test-or-doc",
            "sec-hardcoded-secret",
            "sec-sql-concat",
        ] {
            assert!(is_secret_or_injection_rule(id), "{id}");
        }
        for id in [
            "crypto/ssl-verify-disabled",
            "auth/hardcoded-role",
            "config/debug-enabled",
            "bug-todo",
            "sec-hardcoded-url",
            "custom-acme",
        ] {
            assert!(!is_secret_or_injection_rule(id), "{id}");
        }
    }

    // (h) Doc comments (`///`, `//!`) are comments too. Some grammars nest
    // comment nodes inside comment nodes (tree-sitter-rust: `doc_comment`
    // child of `line_comment`); nested spans used to violate the
    // disjoint-sorted assumption in the skip lookup, so a doc-comment line
    // after another doc comment could fall out of the skip set.
    #[test]
    fn rust_doc_comments_are_skipped() {
        let e = entry(
            "src/lib.rs",
            &format!(
                "/// Example: {P}\n//! Module note: {P}\nfn main() {{}}\n",
                P = PASSWORD
            ),
        );
        let flagged: Vec<u32> = rule_ids(&e)
            .into_iter()
            .filter(|(id, _)| id == "sec-hardcoded-secret")
            .map(|(_, line)| line)
            .collect();
        assert!(flagged.is_empty(), "{flagged:?}");
    }

    // (g) Diff-mode fence state: a ``` opener sitting in an UNCHANGED context
    // line still opens the block, so an added fenced body is code, not prose.
    // Regression for the review finding on this file: fence tracking over
    // added lines alone classified the added body of an existing fenced
    // block as prose and skipped real secrets in it.
    #[test]
    fn diff_fence_opener_in_context_line_keeps_added_body_scannable() {
        let diff = format!(
            r#"diff --git a/docs/notes.md b/docs/notes.md
--- a/docs/notes.md
+++ b/docs/notes.md
@@ -10,2 +10,3 @@
 ```yaml
+{P}
 ```
"#,
            P = PASSWORD
        );
        let chunks = crate::engine::diff_parser::parse_diff(&diff);
        let files = crate::engine::scan_input::from_chunks(&chunks);
        let cfg = crate::engine::rules::types::RulesConfig::default();
        let flagged: Vec<u32> = crate::engine::rules::run_rules_in(&files, &cfg)
            .into_iter()
            .filter(|f| f.rule_id == "sec-hardcoded-secret")
            .map(|f| f.line)
            .collect();
        // The added fenced body (new line 11) is flagged; without context
        // tracking it would be misread as prose and skipped.
        assert_eq!(flagged, vec![11], "{flagged:?}");
    }

    // Fence state also survives across non-contiguous hunks: the opener is
    // context in the first hunk, nothing closes it before the second hunk,
    // and the added body sits in the second hunk inside the still-open
    // fence. Fence tracking that restarts per hunk would misclassify it.
    #[test]
    fn diff_fence_state_survives_noncontiguous_hunks() {
        let diff = format!(
            r#"diff --git a/docs/notes.md b/docs/notes.md
--- a/docs/notes.md
+++ b/docs/notes.md
@@ -10,1 +10,2 @@
 ```yaml
+some new intro line
@@ -30,2 +32,3 @@
 plain prose line
+{P}
 ```
"#,
            P = PASSWORD
        );
        let chunks = crate::engine::diff_parser::parse_diff(&diff);
        let files = crate::engine::scan_input::from_chunks(&chunks);
        let cfg = crate::engine::rules::types::RulesConfig::default();
        let flagged: Vec<u32> = crate::engine::rules::run_rules_in(&files, &cfg)
            .into_iter()
            .filter(|f| f.rule_id == "sec-hardcoded-secret")
            .map(|f| f.line)
            .collect();
        // New line 33 sits inside the still-open yaml fence → flagged.
        assert_eq!(flagged, vec![33], "{flagged:?}");
    }
}
