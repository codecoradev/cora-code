//! Line- and declaration-matching helpers for the tree-sitter walkers in
//! `ast.rs` (#848): node text, signatures, names, callee/qualifier
//! resolution, local bindings and call extraction from attributes/macros.

use crate::index::edge::{AstEdge, EdgeKind};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

pub(crate) fn node_text(node: &tree_sitter::Node, source: &str) -> String {
    node.utf8_text(source.as_bytes()).unwrap_or("").to_string()
}

/// The first and the last line of a node. Read from its byte range: this runs
/// for every symbol, so it must not go through the lines of the whole file.
pub(crate) fn signature_for_node(node: &tree_sitter::Node, source: &str) -> String {
    let text = byte_slice(source, node.start_byte(), node.end_byte());
    let line = |l: &str| l.strip_suffix('\r').unwrap_or(l).to_string();
    let Some((first, rest)) = text.split_once('\n') else {
        return text.to_string();
    };
    let first = line(first);
    let last = rest.rsplit_once('\n').map_or(rest, |(_, last)| last);
    if last.is_empty() && node.end_byte() >= source.len() {
        return first; // the node ends with the file's final newline
    }
    format!("{first}\n...\n{}", line(last))
}

/// Slice a line by tree-sitter's byte columns, clamped to UTF-8 char
/// boundaries. Tree-sitter positions are byte offsets, and a `&str` can only
/// be sliced at char boundaries — slicing a line that carries multi-byte
/// characters (CJK text, superscripts, emoji) with the raw offsets used to
/// panic the extractor mid-character (#862).
pub(crate) fn byte_slice(line: &str, start_col: usize, end_col: usize) -> &str {
    let bytes = line.len();
    let mut start = start_col.min(bytes);
    let mut end = end_col.min(bytes);
    while start > 0 && !line.is_char_boundary(start) {
        start -= 1;
    }
    while end > start && !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[start..end]
}

/// Find the first child node matching one of the given kinds.
pub(crate) fn find_child_by_kind<'a>(
    parent: &tree_sitter::Node<'a>,
    kinds: &[&str],
) -> Option<tree_sitter::Node<'a>> {
    let mut c = parent.walk();
    if c.goto_first_child() {
        loop {
            if kinds.contains(&c.node().kind()) {
                return Some(c.node());
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
    None
}

/// Get the "name" of a definition node — tries field name first, then kind-based fallback.
pub(crate) fn node_name(node: &tree_sitter::Node, source: &str) -> String {
    if let Some(n) = node.child_by_field_name("name") {
        return node_text(&n, source);
    }
    if let Some(n) = find_child_by_kind(
        node,
        &[
            "identifier",
            "type_identifier",
            "field_identifier",
            "name",
            "qualified_name",
        ],
    ) {
        return node_text(&n, source);
    }
    String::new()
}

/// Find the first type_identifier or generic_type descendant in a node (for extends clauses).
pub(crate) fn first_type_identifier(node: &tree_sitter::Node, source: &str) -> String {
    let mut c = node.walk();
    if c.goto_first_child() {
        loop {
            let n = c.node();
            if n.kind() == "type_identifier"
                || n.kind() == "generic_type"
                || n.kind() == "identifier"
            {
                return node_text(&n, source);
            }
            // Recurse one level for nested expressions
            if let Some(inner) =
                find_child_by_kind(&n, &["type_identifier", "generic_type", "identifier"])
            {
                return node_text(&inner, source);
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
    String::new()
}

/// Get the type/trait target from a node (for impl, type_spec, etc.).
pub(crate) fn node_type(node: &tree_sitter::Node, source: &str) -> String {
    if let Some(n) = node.child_by_field_name("type") {
        return node_text(&n, source);
    }
    if let Some(n) = find_child_by_kind(node, &["type_identifier"]) {
        return node_text(&n, source);
    }
    String::new()
}

/// Get the trait/interface name from an impl node.
pub(crate) fn node_trait(node: &tree_sitter::Node, source: &str) -> String {
    if let Some(n) = node.child_by_field_name("trait") {
        return node_text(&n, source);
    }
    let mut c = node.walk();
    if c.goto_first_child() {
        while c.goto_next_sibling() {
            let n = c.node();
            if n.kind() == "type_identifier" {
                return node_text(&n, source);
            }
            if n.kind() == "declaration_list" || n.kind() == "for" {
                break;
            }
        }
    }
    String::new()
}

/// Reduce a call target to its final name segment so it joins against symbol
/// names: method calls (`self.export_full`, `manager.remember()`) and
/// qualified paths (`std::mem::drop`) all become their bare final name (#519).
pub(crate) fn normalize_callee_name(raw: &str) -> &str {
    raw.rsplit(['.', ':'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
}

/// Last path segment of a type or module path with generics removed:
/// `crate::web::WebTool<T>` -> `WebTool`. `None` for `<T as Trait>` forms,
/// which do not name one type.
pub(crate) fn path_qualifier(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with('<') {
        return None;
    }
    // `Type::<u8>` (turbofish) names `Type`.
    let raw = raw.split("::<").next()?;
    let last = raw.rsplit("::").next()?;
    let name = last.split('<').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// The type or module a call is made through, when the source says so:
/// `Type::f()` and `module::f()` give `Type` / `module`, `Self::f()` and
/// `self.f()` give the enclosing impl type. A method call on any other value
/// has an unknown receiver type and gives `None` (ambiguous, #714).
pub(crate) fn callee_qualifier(
    fn_node: &tree_sitter::Node,
    source: &str,
    self_type: Option<&str>,
) -> Option<String> {
    match fn_node.kind() {
        "scoped_identifier" => {
            let q = path_qualifier(&node_text(&fn_node.child_by_field_name("path")?, source))?;
            if q == "Self" {
                self_type.map(str::to_string)
            } else if matches!(q.as_str(), "crate" | "super" | "self") {
                None
            } else {
                Some(q)
            }
        }
        "field_expression" => {
            let value = fn_node.child_by_field_name("value")?;
            (value.kind() == "self")
                .then(|| self_type.map(str::to_string))
                .flatten()
        }
        "generic_function" => {
            callee_qualifier(&fn_node.child_by_field_name("function")?, source, self_type)
        }
        _ => None,
    }
}

/// Names a function body binds itself (parameters, `let`, `for`, closure
/// parameters). A bare identifier with one of these names that is passed as an
/// argument is a variable, not a function used as a value.
pub(crate) fn local_bindings(body: &str) -> HashSet<String> {
    // Every lowercase word of a pattern is a binding or a harmless keyword.
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[a-z_]\w*").unwrap());
    // `let (a, b) =`, `let mut x =`, `if let Some(v) =`, `for (i, x) in`
    static AFTER_KEYWORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)\b(?:let|for)\b([^=;{]*?)(?:=|\bin\b)").unwrap());
    // `Some(v) =>`, `Ok(value) if cond =>`
    static ARM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b[A-Z]\w*\s*\(([^()]*)\)\s*(?:if\b[^=\n]*)?=>").unwrap());
    // `Command::Callers { symbol, limit } =>`, `if let Cfg { name, .. } =`
    static STRUCT_PATTERN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b[A-Z][\w:]*\s*\{([^{}]*)\}\s*(?:=>|=)").unwrap());
    // `name: Type` (parameters, closure parameters with a type)
    static TYPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([a-z_]\w*)\s*:").unwrap());
    // `|a, b|`
    static CLOSURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\|([^|]*)\|").unwrap());
    let mut names = HashSet::new();
    for re in [&*AFTER_KEYWORD, &*ARM, &*STRUCT_PATTERN, &*CLOSURE] {
        for cap in re.captures_iter(body) {
            names.extend(WORD.find_iter(&cap[1]).map(|m| m.as_str().to_string()));
        }
    }
    names.extend(TYPED.captures_iter(body).map(|c| c[1].to_string()));
    names
}

/// Function paths passed as arguments: a bare snake_case identifier that the
/// function does not bind itself, or a `Type::f` / `module::f` path. Constants,
/// enum variants and types start uppercase and are skipped.
pub(crate) fn function_references(
    args: &tree_sitter::Node,
    source: &str,
    file_path: &str,
    caller: &str,
    self_type: Option<&str>,
    locals: &HashSet<String>,
    edges: &mut Vec<AstEdge>,
) {
    let mut cursor = args.walk();
    for arg in args.children(&mut cursor) {
        if !matches!(arg.kind(), "identifier" | "scoped_identifier") {
            continue;
        }
        let name = normalize_callee_name(&node_text(&arg, source)).to_string();
        if !name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
            continue;
        }
        if arg.kind() == "identifier" && locals.contains(&name) {
            continue;
        }
        edges.push(AstEdge {
            source: caller.to_string(),
            kind: EdgeKind::Calls,
            target: name,
            file: file_path.to_string(),
            line: (arg.start_position().row + 1) as u32,
            qualifier: callee_qualifier(&arg, source, self_type),
            caller_type: self_type.map(str::to_string),
        });
    }
}

/// Functions named in the `serde` attributes of a struct or enum and of its
/// fields (`default = "f"`, `deserialize_with = "path::f"`, ...): serde calls
/// them, so the item is their caller.
pub(crate) fn serde_attribute_calls(
    item: &tree_sitter::Node,
    source: &str,
    file_path: &str,
    owner: &str,
    edges: &mut Vec<AstEdge>,
) {
    static SERDE_FN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"\b(?:default|deserialize_with|serialize_with|skip_serializing_if|with)\s*=\s*"([A-Za-z_][\w:]*)""#,
        )
        .unwrap()
    });
    if item.kind() == "attribute_item" {
        let text = node_text(item, source);
        if text.contains("serde") {
            for cap in SERDE_FN.captures_iter(&text) {
                let path = &cap[1];
                let name = path.rsplit("::").next().unwrap_or(path);
                if name.is_empty() {
                    continue;
                }
                let qualifier = path.rsplit_once("::").and_then(|(prefix, _)| {
                    path_qualifier(prefix)
                        .filter(|q| !matches!(q.as_str(), "crate" | "super" | "self"))
                });
                edges.push(AstEdge {
                    source: owner.to_string(),
                    kind: EdgeKind::Calls,
                    target: name.to_string(),
                    file: file_path.to_string(),
                    line: (item.start_position().row + 1) as u32,
                    qualifier,
                    caller_type: None,
                });
            }
        }
        return;
    }
    let mut cursor = item.walk();
    for child in item.children(&mut cursor) {
        serde_attribute_calls(&child, source, file_path, owner, edges);
    }
}

/// Items that a token tree can declare; an identifier after one of these
/// followed by `(` is a definition (`fn helper()` inside a `macro_rules!`
/// body), not a call.
const DECLARING_TOKENS: &[&str] = &["fn", "struct", "enum", "union", "trait", "mod", "type"];

/// Call edges for `name(` patterns among the direct children of a `token_tree`
/// (macro arguments): an identifier immediately followed by a parenthesised
/// token tree. Nested token trees are visited by the caller's walk, so
/// `json!({ "k": f(x) })` reaches `f` at the inner level. A path (`a::b(x)`)
/// yields its last segment, a method call (`x.m()`) the method name, the same
/// as `normalize_callee_name` does for real call expressions.
pub(crate) fn token_tree_calls(
    tree: &tree_sitter::Node,
    source: &str,
    file_path: &str,
    caller: &str,
    self_type: Option<&str>,
    edges: &mut Vec<AstEdge>,
) {
    let mut cursor = tree.walk();
    let children: Vec<tree_sitter::Node> = tree.children(&mut cursor).collect();
    for (i, pair) in children.windows(2).enumerate() {
        let (name, args) = (&pair[0], &pair[1]);
        if name.kind() != "identifier" || args.kind() != "token_tree" {
            continue;
        }
        if !node_text(args, source).starts_with('(') {
            continue;
        }
        let declared = i
            .checked_sub(1)
            .map(|p| node_text(&children[p], source))
            .is_some_and(|prev| DECLARING_TOKENS.contains(&prev.as_str()));
        if declared {
            continue;
        }
        let callee = node_text(name, source);
        // `Type :: name (` — the two tokens before the name are `::` and the
        // type (`Self` resolves to the enclosing impl type).
        let qualifier = i
            .checked_sub(2)
            .filter(|&q| node_text(&children[q + 1], source) == "::")
            .map(|q| node_text(&children[q], source))
            .filter(|t| children[i - 2].kind() == "identifier" || t == "Self")
            .and_then(|t| {
                if t == "Self" {
                    self_type.map(str::to_string)
                } else if matches!(t.as_str(), "crate" | "super" | "self") {
                    None
                } else {
                    Some(t)
                }
            });
        if !callee.is_empty() {
            edges.push(AstEdge {
                source: caller.to_string(),
                kind: EdgeKind::Calls,
                target: callee,
                file: file_path.to_string(),
                line: (name.start_position().row + 1) as u32,
                qualifier,
                caller_type: self_type.map(str::to_string),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first and the last line of a node, whatever the line endings are.
    #[test]
    fn a_signature_is_the_first_and_the_last_line_of_the_node() {
        let signature = |source: &str| {
            let language = crate::index::get_language("rs").unwrap();
            let tree = crate::index::parse(source.as_bytes(), language).unwrap();
            let node = find_child_by_kind(&tree.root_node(), &["function_item"]).unwrap();
            signature_for_node(&node, source)
        };
        assert_eq!(signature("mod m;\n fn a() {}  // é\n"), "fn a() {}");
        assert_eq!(signature("fn a() {\n  1;\n  }\n"), "fn a() {\n...\n  }");
        assert_eq!(signature("fn é() {\r\n}\r\n"), "fn é() {\n...\n}");
        let root = |source: &str| {
            let language = crate::index::get_language("rs").unwrap();
            let tree = crate::index::parse(source.as_bytes(), language).unwrap();
            signature_for_node(&tree.root_node(), source)
        };
        assert_eq!(root("mod a;\nmod b;\n"), "mod a;");
        assert_eq!(root("mod a;\r\n// b\r"), "mod a;\n...\n// b");
        assert_eq!(root("mod a;\nmod b;"), "mod a;\n...\nmod b;");
    }
}
