//! Which lines an item of a Rust file covers, read from its brackets and
//! without a parser. Strings (raw ones too), character literals and comments
//! are skipped, also when they span lines, so that the Rust code in a test
//! fixture is not taken for code of the file.

use std::ops::Range;

/// An item found by [`marked_items`].
pub(crate) struct MarkedItem {
    /// Its lines, from 0, starting with the marking one.
    pub lines: Range<usize>,
    /// Whether it ends with a closing brace or semicolon of its own. If not, it
    /// goes on to the end of the file or of the block it is in.
    pub closed: bool,
}

/// The items of a Rust file that start with a line for which `is_mark` holds,
/// such as a `#[test]` attribute. Marks inside an item found are part of it.
pub(crate) fn marked_items(content: &str, is_mark: impl Fn(&str) -> bool) -> Vec<MarkedItem> {
    let code = RustCode::read(content);
    let total = content.lines().count();
    let mut items: Vec<MarkedItem> = Vec::new();
    let mut marks = code.marks.iter().peekable();
    let mut next = 0;
    for (start, line) in content.lines().enumerate() {
        let line = line.split(" //").next().unwrap_or("").trim();
        if start < next || !code.starts_in_code[start] || !is_mark(line) {
            continue;
        }
        while marks.next_if(|m| m.0 < start).is_some() {}
        let mut depth = 0;
        let mut item = MarkedItem {
            lines: start..total,
            closed: false,
        };
        for (at, mark) in marks.by_ref() {
            match mark {
                b'{' | b'(' | b'[' => depth += 1,
                b';' => {}
                _ => depth -= 1,
            }
            if depth < 0 || (depth == 0 && matches!(mark, b'}' | b';')) {
                item.lines.end = at + 1;
                item.closed = depth == 0;
                break;
            }
        }
        next = item.lines.end;
        items.push(item);
    }
    items
}

/// The brackets and semicolons of Rust source, without those in strings,
/// character literals and comments.
struct RustCode {
    /// Line (from 0) and character.
    marks: Vec<(usize, u8)>,
    /// Per line, whether it starts outside a string and a comment.
    starts_in_code: Vec<bool>,
}

impl RustCode {
    fn read(content: &str) -> Self {
        let bytes = content.as_bytes();
        let mut marks = Vec::new();
        let mut starts_in_code = vec![true];
        let mut at = 0;
        while at < bytes.len() {
            let rest = &content[at..];
            let skipped = match bytes[at] {
                b'\n' => {
                    starts_in_code.push(true);
                    1
                }
                mark @ (b'{' | b'}' | b'(' | b')' | b'[' | b']' | b';') => {
                    marks.push((starts_in_code.len() - 1, mark));
                    1
                }
                b'/' if rest.starts_with("//") => rest.find('\n').unwrap_or(rest.len()),
                b'/' if rest.starts_with("/*") => block_comment(rest.as_bytes()),
                b'"' => string(rest.as_bytes()),
                b'\'' => character(rest),
                byte if byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii() => {
                    let word = |c: char| c == '_' || c.is_alphanumeric();
                    let end = rest.find(|c| !word(c)).unwrap_or(rest.len());
                    let raw = matches!(&rest[..end], "r" | "br" | "cr");
                    let raw = raw.then(|| raw_string(&rest[end..])).flatten();
                    // A character that is no part of a word is skipped whole.
                    let one = rest.chars().next().map_or(1, char::len_utf8);
                    raw.map_or(end.max(one), |len| end + len)
                }
                _ => 1,
            };
            // Line breaks inside what was skipped as one token.
            let end = (at + skipped).min(bytes.len());
            if skipped > 1 {
                let breaks = bytes[at..end].iter().filter(|b| **b == b'\n').count();
                starts_in_code.extend(std::iter::repeat_n(false, breaks));
            }
            at = end;
        }
        Self {
            marks,
            starts_in_code,
        }
    }
}

/// Length of the block comment at the start of `text`; they can be nested.
fn block_comment(text: &[u8]) -> usize {
    let mut depth = 0;
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else if text[at..].starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    text.len()
}

/// Length of the string at the start of `text`.
fn string(text: &[u8]) -> usize {
    let mut at = 1;
    while at < text.len() {
        match text[at] {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    text.len()
}

/// Length of the raw string whose `#"..."#` part starts `text`, if it is one.
fn raw_string(text: &str) -> Option<usize> {
    let hashes = text.len() - text.trim_start_matches('#').len();
    let body = text[hashes..].strip_prefix('"')?;
    let end = format!("\"{}", "#".repeat(hashes));
    let len = body.find(&end).map_or(body.len(), |at| at + end.len());
    Some(hashes + 1 + len)
}

/// Length of the character literal at the start of `text`, or of the quote alone
/// when it starts a lifetime.
fn character(text: &str) -> usize {
    let mut chars = text.char_indices().skip(1);
    match chars.next() {
        // After the escaped character: it can be a quote itself.
        Some((_, '\\')) => text
            .get(3..)
            .and_then(|rest| rest.find('\''))
            .map_or(1, |at| 3 + at + 1),
        Some(_) => match chars.next() {
            Some((at, '\'')) => at + 1,
            _ => 1,
        },
        None => 1,
    }
}
