//! Which names an import statement binds, and whether the file uses them (#881).
//!
//! The import edges of the graph hold the text of a statement, not the names it
//! binds, and types, macros and attributes never become graph nodes. The check
//! therefore reads the source file and looks for each bound name in it. It only
//! speaks up when the answer is clear from the text: re-exports, glob and
//! side-effect imports, and Rust names that may be a trait are left alone.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// A name bound by an import that the rest of the file does not mention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnusedName {
    pub name: String,
    /// The full path in Rust (`std::fs::File`), else the same as `name`.
    pub path: String,
}

/// Text of a file's child modules, read once for all its imports.
pub(crate) type Children = OnceCell<Option<Vec<String>>>;

/// Unused names of the import statement that starts at 1-based `line`.
///
/// `file` is the root-relative path, `source` its text. Returns nothing when no
/// import starts there (an outdated index) or the language has no names to
/// check: C and C++ includes, C# `using`, Ruby `require`, Scala givens, PHP (no
/// import edges), and Go, whose compiler rejects an unused import.
pub(crate) fn unused_names(
    root: &Path,
    file: &str,
    source: &str,
    line: u32,
    children: &Children,
) -> Vec<UnusedName> {
    let ext = file.rsplit_once('.').map_or("", |(_, e)| e);
    let Some(start) = line_offset(source, line) else {
        return Vec::new();
    };
    let tail = &source[start..];
    let Some(len) = statement_len(ext, tail) else {
        return Vec::new();
    };
    let statement = &tail[..len];
    let names = match ext {
        "rs" => {
            if allows_unused(source, &source[..start]) {
                return Vec::new();
            }
            rust_names(statement)
        }
        "py" if !file.ends_with("__init__.py") => python_names(statement, line_rest(&tail[len..])),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "svelte" => js_names(statement),
        "java" => java_names(statement),
        _ => Vec::new(),
    };
    if names.is_empty() {
        return Vec::new();
    }
    let (before, after) = (&source[..start], &tail[len..]);
    let mut unused: Vec<UnusedName> = names
        .into_iter()
        .filter(|n| !mentions(before, &n.name) && !mentions(after, &n.name))
        .collect();
    // Child modules can use the private imports of this file.
    if ext == "rs" && !unused.is_empty() {
        let Some(children) = children.get_or_init(|| child_modules(root, file, source)) else {
            return Vec::new();
        };
        let module = module_name(file);
        for child in children {
            let sees_parent = child.contains("super::")
                || child.contains(&format!("{module}::*"))
                || child.contains(&format!("{module}::{{"));
            unused.retain(|n| {
                !(sees_parent && mentions(child, &n.name)
                    || mentions(child, &format!("{module}::{}", n.name)))
            });
        }
    }
    unused
}

fn line_offset(source: &str, line: u32) -> Option<usize> {
    let skip = (line as usize).checked_sub(1)?;
    source.split_inclusive('\n').nth(skip)?;
    let offset: usize = source.split_inclusive('\n').take(skip).map(str::len).sum();
    let rest = &source[offset..];
    Some(offset + (rest.len() - rest.trim_start_matches([' ', '\t']).len()))
}

/// The remainder of the current line: where a trailing comment sits.
fn line_rest(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

/// Byte length of the import statement at the start of `tail`, `None` when
/// there is no import.
fn statement_len(ext: &str, tail: &str) -> Option<usize> {
    static JS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^import\b[^'";]*?\bfrom\s*(?:'[^'\n]*'|"[^"\n]*")"#).expect("static regex")
    });
    match ext {
        "rs" => (tail.starts_with("use ")).then(|| tail.find(';').map(|i| i + 1))?,
        "java" => (tail.starts_with("import ")).then(|| tail.find(';').map(|i| i + 1))?,
        "py" => {
            if !tail.starts_with("import ") && !tail.starts_with("from ") {
                return None;
            }
            Some(python_statement_len(tail))
        }
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "svelte" => JS.find(tail).map(|m| m.end()),
        _ => None,
    }
}

/// Length up to the `;`, comment or line end that closes a Python statement.
/// Parentheses and a trailing backslash continue it on the next line.
fn python_statement_len(tail: &str) -> usize {
    let (mut depth, mut comment, mut previous) = (0i32, false, ' ');
    for (i, c) in tail.char_indices() {
        match c {
            '\n' if depth <= 0 && previous != '\\' => return i,
            '\n' => comment = false,
            _ if comment => {}
            '#' | ';' if depth <= 0 => return i,
            '#' => comment = true,
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c != '\r' {
            previous = c;
        }
    }
    tail.len()
}

/// Whether `name` occurs in `text` as a whole word. `$` is not a word
/// character, so the Svelte store read `$count` is a use of `count`.
fn mentions(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(word)
            && !text[i + name.len()..].chars().next().is_some_and(word)
    })
}

fn bound(name: &str) -> Option<UnusedName> {
    let name = name.trim();
    let ok = !name.is_empty()
        && name != "_"
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'));
    ok.then(|| UnusedName {
        name: name.to_string(),
        path: name.to_string(),
    })
}

/// Split at top-level commas, leaving `{..}` groups whole.
fn split_commas(s: &str) -> Vec<&str> {
    let (mut depth, mut from, mut out) = (0i32, 0, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[from..]);
    out
}

/// Drop `//` and `/* */` comments; import statements hold no `//` elsewhere.
fn strip_comments(s: &str) -> String {
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"//[^\n]*|(?s:/\*.*?\*/)").expect("static regex"));
    COMMENT.replace_all(s, " ").into_owned()
}

// ─── Rust ────────────────────────────────────────────────────────────────

/// `allow(unused_imports)` (or `unused`) for the whole file, or in an attribute
/// of the item that starts after `before`.
fn allows_unused(source: &str, before: &str) -> bool {
    static FILE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"#!\[[^\]]*\bunused(?:_imports)?\b[^\]]*\]").expect("static regex")
    });
    if FILE.is_match(source) {
        return true;
    }
    // Attributes and comments directly above: at most a few lines.
    let lines: Vec<&str> = before.lines().rev().take(20).collect();
    let above: Vec<&str> = lines.into_iter().rev().collect();
    let above = strip_comments(&above.join("\n"));
    let item = above.rfind([';', '}']).map_or(0, |i| i + 1);
    above[item..].contains("#[") && above[item..].contains("unused")
}

fn rust_names(statement: &str) -> Vec<UnusedName> {
    let text = strip_comments(statement);
    let tree = text.trim_start_matches("use ").trim_end_matches(';');
    let mut out = Vec::new();
    rust_tree(tree, "", &mut out);
    out
}

fn rust_tree(tree: &str, prefix: &str, out: &mut Vec<UnusedName>) {
    let tree = tree.trim();
    if let Some(open) = tree.find('{') {
        let prefix = format!("{prefix}{}", tree[..open].trim());
        let inner = &tree[open + 1..];
        let inner = &inner[..balanced(inner).unwrap_or(inner.len())];
        for part in split_commas(inner) {
            rust_tree(part, &prefix, out);
        }
        return;
    }
    let full = format!("{prefix}{tree}");
    let (path, alias) = match full.split_once(" as ") {
        Some((p, a)) => (p.trim(), Some(a.trim())),
        None => (full.trim(), None),
    };
    let path = path.trim_end_matches("::self");
    let last = path.rsplit("::").next().unwrap_or(path);
    let name = alias.unwrap_or(last);
    if last == "*" {
        return;
    }
    if let Some(mut n) = bound(name.trim_start_matches("r#")) {
        n.path = path.to_string();
        out.push(n);
    }
}

/// Offset of the `}` that closes a group whose `{` was already consumed.
fn balanced(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return Some(i),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether an unused-looking Rust name may still be needed: a trait is used
/// through its methods and never named. `project_kinds` are the kinds of the
/// project's own symbols of that name; they say nothing about a path into another
/// crate (`base64::Engine` next to an own `struct Engine`).
pub(crate) fn may_be_rust_trait(name: &UnusedName, project_kinds: &[String]) -> bool {
    /// Modules of the standard library that hold traits.
    const STD_TRAIT_MODULES: &[&str] = &[
        "io", "fmt", "ops", "iter", "hash", "convert", "borrow", "str", "any", "error", "future",
        "string", "ascii", "os", "net", "default", "clone", "cmp", "marker", "process",
    ];
    let original = name.path.rsplit("::").next().unwrap_or(&name.path);
    // Functions, modules and constants are named where they are used.
    let type_like = original.starts_with(char::is_uppercase)
        && (original.len() == 1 || original.contains(char::is_lowercase));
    if !type_like {
        return false;
    }
    let mut segments = name.path.split("::");
    match segments.next() {
        Some("std" | "core" | "alloc") => segments
            .next()
            .is_none_or(|m| STD_TRAIT_MODULES.contains(&m)),
        Some("crate" | "self" | "super") => {
            project_kinds.is_empty() || project_kinds.iter().any(|k| k == "trait")
        }
        _ => true,
    }
}

/// The name child modules use for this file in a path: `crate::store::helper`.
fn module_name(file: &str) -> &str {
    let path = Path::new(file);
    match path.file_stem().and_then(|s| s.to_str()) {
        Some("lib" | "main") | None => "crate",
        Some("mod") => path
            .parent()
            .and_then(|p| p.file_name()?.to_str())
            .unwrap_or("crate"),
        Some(stem) => stem,
    }
}

/// Most child module files looked at, and the size limit of each.
const MAX_CHILD_FILES: usize = 256;
const MAX_CHILD_BYTES: u64 = 2 * 1024 * 1024;

/// Text of the files behind `mod name;` declarations, and of their children.
/// `None` when one of them cannot be found or read safely, so nothing can be said.
fn child_modules(root: &Path, file: &str, source: &str) -> Option<Vec<String>> {
    static MOD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^\s*((?:#\[[^\]]*\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;")
            .expect("static regex")
    });
    // Also inside `cfg_attr(unix, path = "..")`.
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bpath\s*=\s*"([^"]+)""#).expect("static regex"));
    // The existing files of every declaration in `source`; `None` when one has none.
    let declared = |path: &Path, source: &str| -> Option<Vec<PathBuf>> {
        let source = strip_comments(source);
        let dir = path.parent().unwrap_or(root);
        // `mod x;` is next to a crate root or mod.rs, else in a directory named
        // after the file. Any file in tests/, benches/ or src/bin/ can be a crate
        // root, so look in both places.
        let own = dir.join(path.file_stem().unwrap_or_default());
        let mut files = Vec::new();
        for c in MOD.captures_iter(&source) {
            let mut found: Vec<PathBuf> =
                PATH.captures_iter(&c[1]).map(|p| dir.join(&p[1])).collect();
            for base in [dir, own.as_path()] {
                found.push(base.join(format!("{}.rs", &c[2])));
                found.push(base.join(&c[2]).join("mod.rs"));
            }
            found.retain(|p| p.exists());
            if found.is_empty() {
                return None;
            }
            files.extend(found);
        }
        Some(files)
    };

    let root_real = root.canonicalize().ok()?;
    let mut seen: HashSet<PathBuf> = root.join(file).canonicalize().into_iter().collect();
    let mut queue = declared(&root.join(file), source)?;
    let mut texts = Vec::new();
    while let Some(path) = queue.pop() {
        let real = path.canonicalize().ok()?;
        if !seen.insert(real.clone()) {
            continue;
        }
        // The paths come from repository text: stay inside the project and never
        // open a device or a pipe.
        let safe = real.starts_with(&root_real)
            && std::fs::metadata(&real).is_ok_and(|m| m.is_file() && m.len() <= MAX_CHILD_BYTES);
        if !safe || texts.len() == MAX_CHILD_FILES {
            return None;
        }
        let text = std::fs::read_to_string(&real).ok()?;
        queue.extend(declared(&path, &text)?);
        texts.push(text);
    }
    Some(texts)
}

// ─── Other languages ─────────────────────────────────────────────────────

fn python_names(statement: &str, comment: &str) -> Vec<UnusedName> {
    if comment.contains("noqa") || statement.contains("noqa") {
        return Vec::new();
    }
    let text: String = statement
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim_end_matches('\\'))
        .collect::<Vec<_>>()
        .join(" ");
    let (list, from) = if let Some(rest) = text.strip_prefix("from ") {
        let Some((module, names)) = rest.split_once(" import") else {
            return Vec::new();
        };
        if module.trim() == "__future__" {
            return Vec::new();
        }
        (names.trim().trim_matches(['(', ')']).to_string(), true)
    } else {
        (text.trim_start_matches("import ").to_string(), false)
    };
    list.split(',')
        .filter_map(|item| match item.split_once(" as ") {
            // `import x as x` is the documented way to mark a re-export.
            Some((name, alias)) if name.trim() == alias.trim() => None,
            Some((_, alias)) => bound(alias),
            None if from => bound(item),
            None => bound(item.split('.').next().unwrap_or(item)),
        })
        .collect()
}

fn js_names(statement: &str) -> Vec<UnusedName> {
    let text = strip_comments(statement);
    let head = text.split(['\'', '"']).next().unwrap_or("").trim_end();
    let Some(clause) = head
        .strip_prefix("import")
        .and_then(|h| h.strip_suffix("from"))
    else {
        return Vec::new();
    };
    let clause = clause.trim();
    let clause = clause.strip_prefix("type ").unwrap_or(clause);
    let mut out = Vec::new();
    for part in split_commas(clause) {
        let part = part.trim();
        if let Some(group) = part.strip_prefix('{') {
            for item in group.trim_end_matches('}').split(',') {
                let item = item.trim();
                let item = item.strip_prefix("type ").unwrap_or(item);
                out.extend(bound(item.rsplit(" as ").next().unwrap_or(item)));
            }
        } else {
            out.extend(bound(part.rsplit(" as ").next().unwrap_or(part)));
        }
    }
    // The classic JSX transform uses these without naming them.
    out.retain(|n| !matches!(n.name.as_str(), "React" | "h" | "jsx" | "Fragment"));
    out
}

fn java_names(statement: &str) -> Vec<UnusedName> {
    let path = statement.trim_end_matches(';').trim();
    bound(path.rsplit('.').next().unwrap_or(""))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unused(file: &str, source: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        (1..=source.lines().count() as u32)
            .flat_map(|l| unused_names(dir.path(), file, source, l, &Children::new()))
            .map(|n| n.name)
            .collect()
    }

    #[test]
    fn only_names_missing_from_the_file_are_unused() {
        for (file, source, want) in [
            (
                "a.rs",
                "pub use api::{Req, Res};\npub(crate) use api::Inner;\nuse a::*;\nuse a::T as _;\n",
                &[][..],
            ),
            (
                "a.rs",
                "use m::{\n    a::{one, two}, // both\n    self,\n    Three as Four,\n};\nfn f() { one(); m::x(); }\n",
                &["two", "Four"],
            ),
            (
                "a.rs",
                "use t::Kind;\nuse t::my_macro;\nfn f(k: Option<Kind>) { my_macro!(k) }\n",
                &[],
            ),
            ("a.rs", "#[allow(unused_imports)]\nuse a::b;\n", &[]),
            (
                "a.rs",
                "#![allow(dead_code, unused_imports)]\nuse a::b;\n",
                &[],
            ),
            (
                "a.rs",
                "#[allow(\n    unused_imports\n)]\n// why; because\nuse a::b;\nuse a::c;\n",
                &["c"],
            ),
            (
                "a.py",
                "import os, sys; print(os.name, sys.argv)\nimport re  # (\nre.x\nfrom a import (b,  # )\n    c)\n",
                &["b", "c"],
            ),
            (
                "a.ts",
                "import { one, two } from './from-utils';\n",
                &["one", "two"],
            ),
            (
                "a.jsx",
                "import { h, Fragment } from 'preact';\nexport const A = () => <>x</>;\n",
                &[],
            ),
            (
                "a.py",
                "from __future__ import annotations\nimport os.path, sys\nfrom a import (\n    b,  # x\n    c as d,\n    e as e,\n)\nfrom q import z  # noqa: F401\nos.path.join(b)\n",
                &["sys", "d"],
            ),
            ("pkg/__init__.py", "from .a import b\n", &[]),
            (
                "a.ts",
                "import 'side';\nimport def, { one, two as deux, type T } from 'm';\nimport * as ns from \"n\";\nimport type { U } from 'u';\nconst x: T = def(one);\n",
                &["deux", "ns", "U"],
            ),
            (
                "a.svelte",
                "<script>\nimport Card from './Card.svelte';\nimport { count, gone } from './s';\n</script>\n<Card>{$count}</Card>\n",
                &["gone"],
            ),
            (
                "a.tsx",
                "import React from 'react';\nexport const A = () => <b/>;\n",
                &[],
            ),
            (
                "A.java",
                "import java.util.List;\nimport java.util.Map;\nimport java.io.*;\nclass A { List<X> l; }\n",
                &["Map"],
            ),
            ("a.go", "import \"fmt\"\n", &[]),
            ("a.rb", "require 'json'\n", &[]),
        ] {
            assert_eq!(unused(file, source), want, "{file}: {source}");
        }
    }

    #[test]
    fn a_child_module_file_can_use_the_imports_of_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/store")).unwrap();
        std::fs::write(
            dir.path().join("src/store/tests.rs"),
            "use super::*;\nfn t() { helper(); }\n",
        )
        .unwrap();
        let source = "use crate::x::{helper, other};\n#[cfg(test)]\nmod tests;\n";
        let names = unused_names(dir.path(), "src/store.rs", source, 1, &Children::new());
        let names: Vec<_> = names.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["other"]);
    }

    /// Names of `use crate::x::{helper, other};` left unused in `file`, given the
    /// other files of the project.
    fn unused_with(file: &str, mods: &str, others: &[(&str, &str)]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let source = format!("use crate::x::{{helper, other}};\n{mods}\n");
        for (path, text) in others.iter().chain([&(file, source.as_str())]) {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        unused_names(dir.path(), file, &source, 1, &Children::new())
            .into_iter()
            .map(|n| n.name)
            .collect()
    }

    #[test]
    fn child_modules_are_found_wherever_they_are_declared() {
        let uses = "use super::*;\nfn t() { helper(); }\n";
        let one_line = "#[cfg(test)] mod tests;";
        assert_eq!(
            unused_with("src/store.rs", one_line, &[("src/store/tests.rs", uses)]),
            ["other"]
        );
        // By full path, without `super`.
        let full = "fn t() { crate::store::helper(); }\n";
        assert_eq!(
            unused_with("src/store.rs", "mod a;", &[("src/store/a.rs", full)]),
            ["other"]
        );
        // Through the crate root, or a group with the module path.
        let globbed = "use crate::*;\nfn t() { helper(); }\n";
        assert_eq!(
            unused_with("src/main.rs", "mod a;", &[("src/a.rs", globbed)]),
            ["other"]
        );
        let group = "use crate::par::{helper};\n";
        assert_eq!(
            unused_with("src/par/mod.rs", "mod a;", &[("src/par/a.rs", group)]),
            ["other"]
        );
        // A file named by an attribute; one that cannot be located says nothing.
        let mods = "#[cfg_attr(unix, path = \"unix_imp.rs\")]\nmod imp;";
        assert_eq!(
            unused_with("src/store.rs", mods, &[("src/unix_imp.rs", uses)]),
            ["other"]
        );
        assert!(unused_with("src/store.rs", "mod a {\n    mod b;\n}", &[]).is_empty());
        // A grandchild.
        let deep = "use super::super::*;\nfn t() { helper(); }\n";
        assert_eq!(
            unused_with(
                "src/store.rs",
                "mod a;",
                &[("src/store/a.rs", "mod b;\n"), ("src/store/a/b.rs", deep)]
            ),
            ["other"]
        );
        // An integration test is a crate root of its own.
        assert_eq!(
            unused_with("tests/it.rs", "mod common;", &[("tests/common.rs", uses)]),
            ["other"]
        );
    }

    #[test]
    fn a_path_attribute_never_leads_out_of_the_project() {
        for path in ["/dev/zero", "../../../../../../../../etc/passwd"] {
            let mods = format!("#[path = \"{path}\"]\nmod a;");
            assert!(unused_with("src/store.rs", &mods, &[]).is_empty());
            // Only a comment: not a module at all.
            let mods = format!("// #[path = \"{path}\"]");
            assert_eq!(unused_with("src/store.rs", &mods, &[]), ["helper", "other"]);
        }
    }

    #[test]
    fn a_name_that_may_be_a_trait_is_not_judged() {
        let name = |path: &str| UnusedName {
            name: path.rsplit("::").next().unwrap().to_string(),
            path: path.to_string(),
        };
        let kinds = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(may_be_rust_trait(&name("anyhow::Context"), &[]));
        assert!(may_be_rust_trait(&name("std::io::Read"), &[]));
        // An own struct of that name says nothing about another crate's trait.
        assert!(may_be_rust_trait(
            &name("base64::Engine"),
            &kinds(&["struct"])
        ));
        assert!(may_be_rust_trait(&name("crate::Judge"), &kinds(&["trait"])));
        assert!(!may_be_rust_trait(
            &name("crate::Report"),
            &kinds(&["struct"])
        ));
        assert!(!may_be_rust_trait(&name("std::collections::HashMap"), &[]));
        assert!(!may_be_rust_trait(&name("anyhow::bail"), &[]));
        assert!(!may_be_rust_trait(&name("crate::MAX_SIZE"), &[]));
    }

    #[test]
    fn an_outdated_line_reports_nothing() {
        assert!(unused("a.rs", "fn f() {}\n").is_empty());
        let dir = tempfile::tempdir().unwrap();
        assert!(unused_names(dir.path(), "a.rs", "use a::b;\n", 9, &Children::new()).is_empty());
    }
}
