//! Default exclusions for dead-code detection (#716).
//!
//! The symbol table records no attributes or enclosing-impl information, so
//! the rules that need them (`#[test]`, `#[cfg(test)]` modules, trait-impl
//! methods) read the Rust source at query time, only for the few symbols that
//! already survived the SQL filter. Path rules and visibility need no source.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// True for files that hold tests: a `tests`/`test`/`__tests__`/`spec`
/// directory, `tests.rs`, `*_test(s).rs|go`, `*.test.*`, `*.spec.*` and
/// `test_*.py` / `conftest.py`, `FooTest.java`, `FooTests.cs` and `*_spec.rb`.
pub(crate) fn is_test_path(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    let mut parts: Vec<&str> = norm.split('/').collect();
    let file = parts.pop().unwrap_or("");
    if parts
        .iter()
        .any(|d| matches!(*d, "tests" | "test" | "__tests__" | "spec" | "specs"))
    {
        return true;
    }
    let (stem, ext) = match file.rsplit_once('.') {
        Some((s, e)) => (s, e),
        None => (file, ""),
    };
    if matches!(stem, "tests" | "conftest") && matches!(ext, "rs" | "py") {
        return true;
    }
    if ext == "py" && stem.starts_with("test_") {
        return true;
    }
    if matches!(ext, "java" | "cs" | "kt" | "scala" | "php")
        && (stem.ends_with("Test") || stem.ends_with("Tests"))
    {
        return true;
    }
    stem.ends_with("_test")
        || (ext == "rb" && stem.ends_with("_spec"))
        || stem.ends_with("_tests")
        || stem.ends_with(".test")
        || stem.ends_with(".spec")
}

const PHP_MAGIC_METHODS: &[&str] = &[
    "__construct",
    "__destruct",
    "__call",
    "__callStatic",
    "__get",
    "__set",
    "__isset",
    "__unset",
    "__sleep",
    "__wakeup",
    "__serialize",
    "__unserialize",
    "__toString",
    "__invoke",
    "__set_state",
    "__clone",
    "__debugInfo",
];

/// Whether the language calls this method without naming it (#878): a Python
/// `__enter__`, a PHP `__construct`, a Ruby `initialize`, a C++ destructor and
/// operators. No call site can ever show up for one.
pub(crate) fn is_called_by_syntax(name: &str) -> bool {
    let operator = name
        .strip_prefix("operator")
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
    operator
        || (name.len() > 4 && name.starts_with("__") && name.ends_with("__"))
        || PHP_MAGIC_METHODS.contains(&name)
        || name.starts_with('~')
        || name == "initialize"
        || !name.contains(|c: char| c.is_alphanumeric() || c == '_')
}

/// Whether a signature declares public API: Rust `pub` (not `pub(crate)`,
/// `pub(super)`, `pub(self)` or `pub(in ..)`) and TS/JS `export`.
pub(crate) fn is_public_signature(sig: &str) -> bool {
    let s = sig.trim_start();
    if s.starts_with("export ") {
        return true;
    }
    if let Some(rest) = s.strip_prefix("pub(") {
        let scope = rest.split(')').next().unwrap_or("");
        return !(scope == "crate"
            || scope == "super"
            || scope == "self"
            || scope.starts_with("in "));
    }
    s.starts_with("pub ")
}

/// Crate root `lib.rs` for a Rust source file (`crates/x/src/a.rs` ->
/// `crates/x/src/lib.rs`); `None` when the path has no `src/` component.
pub(crate) fn lib_root_for(file: &str) -> Option<String> {
    let idx = if file.starts_with("src/") {
        0
    } else {
        file.find("/src/")? + 1
    };
    Some(format!("{}src/lib.rs", &file[..idx]))
}

/// Lazily read source lines, one read per file.
pub(crate) struct SourceCache {
    root: PathBuf,
    files: HashMap<String, Option<Vec<String>>>,
}

impl SourceCache {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            files: HashMap::new(),
        }
    }

    fn lines(&mut self, file: &str) -> Option<&Vec<String>> {
        let root = &self.root;
        self.files
            .entry(file.to_string())
            .or_insert_with(|| {
                crate::engine::scanner::read_text(&root.join(file))
                    .ok()
                    .map(|s| s.lines().map(str::to_string).collect())
            })
            .as_ref()
    }

    /// Whether the fn `name`, indexed at 1-based `line` of `file`, is test-only
    /// code or a trait method. `None` when the source cannot be read.
    pub(crate) fn rust_context(
        &mut self,
        file: &str,
        line: u32,
        name: &str,
    ) -> Option<RustContext> {
        let lines = self.lines(file)?;
        Some(rust_context(lines, current_line(lines, line, name)))
    }

    /// Whether [`KEEP_MARKER`] stands on the definition of `name`, or in the
    /// comments and attributes directly above it.
    pub(crate) fn is_kept(&mut self, file: &str, line: u32, name: &str) -> bool {
        let Some(lines) = self.lines(file) else {
            return false;
        };
        is_kept_at(lines, current_line(lines, line, name))
    }

    /// Whether a decorator or annotation hands the function to a framework:
    /// `@app.get("/")`, `@GetMapping`, `[HttpGet]`.
    pub(crate) fn is_registered(&mut self, file: &str, line: u32, name: &str) -> bool {
        let ext = file.rsplit('.').next().unwrap_or("");
        let Some(lines) = self.lines(file) else {
            return false;
        };
        is_registered_at(lines, current_line(lines, line, name), ext)
    }

    /// Whether a function is the API of its Go package: an exported name that is
    /// not in a program or below `internal/`. An exported method can also be
    /// there for an interface, so it always counts.
    pub(crate) fn is_go_api(&mut self, file: &str, sig: &str, name: &str) -> bool {
        if !file.ends_with(".go") || !name.starts_with(char::is_uppercase) {
            return false;
        }
        let is_method = sig.trim_start().starts_with("func (");
        let internal = file.starts_with("internal/") || file.contains("/internal/");
        let in_program = |lines: &Vec<String>| {
            lines
                .iter()
                .any(|l| l.split_whitespace().take(2).eq(["package", "main"]))
        };
        is_method || !(internal || self.lines(file).is_some_and(in_program))
    }

    /// Lines of the function `name`, from its definition to its end. `None`
    /// when the source cannot be read.
    pub(crate) fn line_count(&mut self, file: &str, line: u32, name: &str) -> Option<u32> {
        let ext = file.rsplit('.').next().unwrap_or("");
        let lines = self.lines(file)?;
        let line = current_line(lines, line, name);
        let body = lines.get((line as usize).saturating_sub(1)..)?;
        u32::try_from(function_lines(body, ext)).ok()
    }
}

/// The 1-based line where the definition of `name` starts in the file as it is
/// now. In a review the index can be older than the file, so when the definition
/// is not at its indexed `line`, the nearest line with `name` counts: a function
/// without callers is hardly named anywhere else.
pub(crate) fn current_line<L: AsRef<str>>(lines: &[L], line: u32, name: &str) -> u32 {
    let is_word = |c: char| c == '_' || c.is_alphanumeric();
    let has_name = |l: &L| {
        let l = l.as_ref();
        // The cheap check first: hardly any line of a file has the name.
        l.contains(name) && l.split(|c: char| !is_word(c)).any(|w| w == name)
    };
    let indexed = lines.get((line as usize).saturating_sub(1));
    if indexed.is_some_and(has_name) {
        return line;
    }
    let named = (1..)
        .zip(lines)
        .filter(|(_, l)| has_name(l))
        .map(|(n, _)| n)
        .min_by_key(|n: &u32| n.abs_diff(line));
    let Some(named) = named else {
        return line;
    };
    // A definition can start above its name: a C return type on its own line.
    let starts_above = line < named
        && lines[(line as usize).saturating_sub(1)..named as usize - 1]
            .iter()
            .all(|l| {
                let l = l.as_ref();
                !l.trim().is_empty() && !l.contains(['{', '}', ';']) && !is_comment_or_attr(l)
            });
    if starts_above { line } else { named }
}

/// A comment, attribute or decorator line in any of the indexed languages.
fn is_comment_or_attr(line: &str) -> bool {
    let line = line.trim_start();
    ["//", "#", "/*", "*", "--", "@"]
        .iter()
        .any(|p| line.starts_with(p))
}

fn is_kept_at(lines: &[String], line: u32) -> bool {
    let at = (line as usize).saturating_sub(1);
    let above = lines[..at.min(lines.len())]
        .iter()
        .rev()
        .take_while(|l| is_comment_or_attr(l));
    lines
        .get(at)
        .into_iter()
        .chain(above)
        .any(|l| l.contains(KEEP_MARKER))
}

/// Decorators and annotations that only change or describe the function: it
/// still needs a caller.
const PLAIN_DECORATORS: &[&str] = &[
    "property",
    "cached_property",
    "staticmethod",
    "classmethod",
    "cache",
    "lru_cache",
    "contextmanager",
    "asynccontextmanager",
    "overload",
    "wraps",
    "final",
    "deprecated",
    "Deprecated",
    "Nullable",
    "NonNull",
    "NotNull",
    "SuppressWarnings",
    "SafeVarargs",
    "JvmStatic",
];

fn is_registered_at(lines: &[String], line: u32, ext: &str) -> bool {
    let at = (line as usize).saturating_sub(1);
    let Some(definition) = lines.get(at) else {
        return false;
    };
    let registers = |l: &str| {
        let l = l.trim_start();
        if ext == "cs" {
            return l.starts_with('[');
        }
        let Some(rest) = l.strip_prefix('@') else {
            return false;
        };
        let path = rest
            .split(|c: char| !(c == '.' || c == '_' || c.is_alphanumeric()))
            .next()
            .unwrap_or("");
        !PLAIN_DECORATORS.contains(&path.rsplit('.').next().unwrap_or(path))
    };
    // The lines above up to the previous statement: decorators, comments, and
    // the arguments of a decorator, which are indented or close it.
    let own = indent(definition);
    let above = lines[..at].iter().rev().take_while(|l| {
        !l.trim().is_empty()
            && (indent(l) > own || is_comment_or_attr(l) || l.trim_start().starts_with([')', '[']))
    });
    std::iter::once(definition)
        .chain(above.filter(|l| indent(l) == own))
        .any(|l| registers(l))
}

/// Comment that keeps a function out of the dead-code results.
pub(crate) const KEEP_MARKER: &str = "cora: keep";

/// Number of lines of the function that starts at `lines[0]`, read from the
/// indentation. An estimate: where the end is not found, the rest of the file
/// counts, so that `min_lines` reports the function rather than hide it.
fn function_lines(lines: &[String], ext: &str) -> usize {
    let Some(first) = lines.first() else {
        return 0;
    };
    let own = indent(first);
    let code = first.split(" //").next().unwrap_or("").trim_end();
    let same_indent = |l: &String| indent(l) == own;
    let closed_by = |closer: &str| {
        lines[1..]
            .iter()
            .position(|l| same_indent(l) && l.trim_start().starts_with(closer))
            .map_or(lines.len(), |i| i + 2)
    };
    match ext {
        "py" => {
            // Ends before the next line that is not indented deeper; a `)` there
            // still closes the parameters. Blank and comment lines at the end do
            // not count, and text in a `"""` string has any indentation.
            let mut count = 1;
            let mut in_string = false;
            for (i, l) in lines.iter().enumerate().skip(1) {
                let quotes = l.matches(r#"""""#).count() + l.matches("'''").count();
                let was_in_string = in_string;
                in_string ^= quotes % 2 == 1;
                if was_in_string {
                    count = i + 1;
                    continue;
                }
                let t = l.trim_start();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                if indent(l) <= own && !(same_indent(l) && t.starts_with(')')) {
                    break;
                }
                count = i + 1;
            }
            count
        }
        "rb" | "lua" if first.trim_end().ends_with(" end") => 1,
        "rb" | "lua" => closed_by("end"),
        _ if code.ends_with('}') || code.ends_with(';') => 1,
        _ => closed_by("}"),
    }
}

/// What the source says about a Rust fn.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RustContext {
    /// `#[test]`-like attribute, `#[cfg(test)]` item, or inside a test module.
    pub is_test: bool,
    /// Method of `impl Trait for Type` or of a `trait` block: called through
    /// dynamic or generic dispatch the call graph cannot see.
    pub is_trait_method: bool,
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

fn first_token(t: &str) -> &str {
    let t = t.trim_start();
    let end = t
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(t.len());
    &t[..end]
}

/// Header keyword of an item line (`pub(crate) unsafe impl<T> ..` -> `impl`).
fn item_keyword(line: &str) -> Option<&'static str> {
    let mut t = line.trim_start();
    for _ in 0..4 {
        let tok = first_token(t);
        match tok {
            "pub" => {
                t = t[3..].trim_start();
                if t.starts_with('(') {
                    t = t.split_once(')').map_or("", |x| x.1).trim_start();
                }
            }
            "unsafe" | "async" | "const" | "default" => t = t[tok.len()..].trim_start(),
            "impl" => return Some("impl"),
            "trait" => return Some("trait"),
            "mod" => return Some("mod"),
            "fn" => return Some("fn"),
            "struct" | "enum" | "union" => return Some("type"),
            _ => return None,
        }
    }
    None
}

fn is_attr_or_doc(t: &str) -> bool {
    t.starts_with("#[") || t.starts_with("#![") || t.starts_with("//")
}

fn attrs_above(lines: &[String], start: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut i = start;
    while i > 0 {
        let t = lines[i - 1].trim();
        if !is_attr_or_doc(t) {
            break;
        }
        if t.starts_with('#') {
            out.push(t);
        }
        i -= 1;
    }
    out
}

fn attr_marks_test(attr: &str) -> bool {
    let a = attr.replace(' ', "");
    a.contains("cfg(test)")
        || a == "#[test]"
        || a.ends_with("::test]")
        || a.contains("::test(")
        || a.starts_with("#[test(")
        || a.starts_with("#[rstest")
        || a.starts_with("#[bench")
        || a.starts_with("#[wasm_bindgen_test")
}

fn rust_context(lines: &[String], line: u32) -> RustContext {
    let mut ctx = RustContext::default();
    let idx = (line as usize).saturating_sub(1);
    if idx >= lines.len() {
        return ctx;
    }
    if attrs_above(lines, idx).iter().any(|a| attr_marks_test(a)) {
        ctx.is_test = true;
    }

    // Climb the enclosing blocks by indentation: the first less-indented line
    // above is the opener of the block holding the current line.
    let mut cur = indent(&lines[idx]);
    let mut i = idx;
    while cur > 0 && i > 0 {
        i -= 1;
        let t = lines[i].trim();
        if t.is_empty() || t.starts_with("//") || indent(&lines[i]) >= cur {
            continue;
        }
        // Raw-string fixtures and closers are not block openers.
        if !t.ends_with('{') {
            continue;
        }
        // The header may span lines (`impl<T> Tr for X<T>` / `where` / `{`).
        let mut j = i;
        while j > 0 && item_keyword(&lines[j]).is_none() && i - j < 12 {
            j -= 1;
        }
        let Some(kw) = item_keyword(&lines[j]) else {
            cur = indent(&lines[i]);
            continue;
        };
        let header = lines[j..=i].join(" ");
        let header = header.split('{').next().unwrap_or("");
        match kw {
            "impl" if header.contains(" for ") => ctx.is_trait_method = true,
            "trait" => ctx.is_trait_method = true,
            "mod" => {
                let name = header
                    .split("mod")
                    .nth(1)
                    .map(|s| first_token(s).to_string())
                    .unwrap_or_default();
                if matches!(name.as_str(), "tests" | "test")
                    || attrs_above(lines, j).iter().any(|a| attr_marks_test(a))
                {
                    ctx.is_test = true;
                }
            }
            _ => {}
        }
        if kw != "mod"
            && attrs_above(lines, j)
                .iter()
                .any(|a| a.contains("cfg(test)"))
        {
            ctx.is_test = true;
        }
        cur = indent(&lines[j]);
        i = j;
    }
    ctx
}

/// Which crates of a project have a lib target, looked up once per crate.
pub(crate) struct LibCrates<'a> {
    conn: &'a rusqlite::Connection,
    project_id: i64,
    known: HashMap<String, bool>,
}

impl<'a> LibCrates<'a> {
    pub(crate) fn new(conn: &'a rusqlite::Connection, project_id: i64) -> Self {
        Self {
            conn,
            project_id,
            known: HashMap::new(),
        }
    }

    /// Whether the crate that holds the Rust source `file` has a `lib.rs`.
    pub(crate) fn contains(&mut self, file: &str) -> bool {
        let Some(lib) = lib_root_for(file) else {
            return false;
        };
        if let Some(known) = self.known.get(&lib) {
            return *known;
        }
        let found = self
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM files WHERE project_id = ?1 AND path = ?2)
                     OR EXISTS (SELECT 1 FROM symbols WHERE project_id = ?1 AND file = ?2)",
                rusqlite::params![self.project_id, lib],
                |r| r.get(0),
            )
            .unwrap_or(false);
        self.known.insert(lib, found);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_files_of_class_based_languages() {
        for p in [
            "src/FooTest.java",
            "a/JsonTests.cs",
            "t/UserTest.php",
            "x/a_spec.rb",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        for p in [
            "src/Contest.java",
            "src/Latest.cs",
            "src/fooTest.rs",
            "src/spec.rb",
        ] {
            assert!(!is_test_path(p), "{p}");
        }
    }

    #[test]
    fn methods_the_language_calls() {
        for n in [
            "__enter__",
            "__construct",
            "~Db",
            "operator==",
            "operator()",
            "operator bool",
            "[]=",
            "initialize",
        ] {
            assert!(is_called_by_syntax(n), "{n}");
        }
        for n in [
            "operator_count",
            "operators",
            "enter",
            "_private",
            "__private",
            "empty?",
        ] {
            assert!(!is_called_by_syntax(n), "{n}");
        }
    }

    fn ls(src: &str) -> Vec<String> {
        src.lines().map(str::to_string).collect()
    }

    #[test]
    fn test_paths() {
        for p in [
            "tests/a.rs",
            "crates/x/tests/b.rs",
            "src/engine/tests.rs",
            "src/foo_tests.rs",
            "src/foo_test.go",
            "web/a.test.ts",
            "web/a.spec.tsx",
            "pkg/test_a.py",
            "__tests__/a.js",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        // Regression: engine code that merely has "test" in its name.
        for p in [
            "src/engine/test_context.rs",
            "src/testing_utils.rs",
            "src/contest.rs",
            "src/latest/a.rs",
        ] {
            assert!(!is_test_path(p), "{p}");
        }
    }

    #[test]
    fn public_signatures() {
        assert!(is_public_signature("pub fn a()"));
        assert!(is_public_signature("pub async fn a()"));
        assert!(is_public_signature("export function a()"));
        assert!(!is_public_signature("pub(in crate::x) fn a()"));
        assert!(!is_public_signature("pub(crate) fn a()"));
        assert!(!is_public_signature("pub(super) fn a()"));
        assert!(!is_public_signature("fn a()"));
        assert!(!is_public_signature("pubfn a()"));
    }

    #[test]
    fn lib_roots() {
        assert_eq!(lib_root_for("src/a.rs").as_deref(), Some("src/lib.rs"));
        assert_eq!(
            lib_root_for("crates/x/src/a/b.rs").as_deref(),
            Some("crates/x/src/lib.rs")
        );
        assert_eq!(lib_root_for("build.rs"), None);
    }

    #[test]
    fn test_attribute_and_cfg_test_module() {
        let src = "\
fn plain() {}

#[test]
fn unit() {}

#[tokio::test]
async fn async_unit() {}

#[cfg(test)]
mod tests {
    fn helper() {}

    mod nested {
        fn deep() {}
    }
}
";
        let l = ls(src);
        let at = |n: &str| {
            let line = l
                .iter()
                .position(|x| x.contains(&format!("fn {n}")))
                .unwrap();
            rust_context(&l, line as u32 + 1)
        };
        assert!(!at("plain").is_test);
        assert!(at("unit").is_test);
        assert!(at("async_unit").is_test);
        assert!(at("helper").is_test, "helper in #[cfg(test)] mod");
        assert!(at("deep").is_test, "nested module inside cfg(test)");
    }

    #[test]
    fn trait_impl_methods() {
        let src = "\
struct S;
impl S {
    fn inherent(&self) {}
}
impl std::fmt::Display for S {
    fn shown(&self) {}
}
impl<T> Handler<T> for S
where
    T: Clone,
{
    fn multi_line_header(&self) {}
}
trait Shape {
    fn area(&self) -> u32 { 0 }
}
";
        let l = ls(src);
        let at = |n: &str| {
            let line = l
                .iter()
                .position(|x| x.contains(&format!("fn {n}")))
                .unwrap();
            rust_context(&l, line as u32 + 1)
        };
        assert!(!at("inherent").is_trait_method);
        assert!(at("shown").is_trait_method);
        assert!(at("multi_line_header").is_trait_method);
        assert!(at("area").is_trait_method);
    }

    /// Regression: a `for` inside generics or a nested closure block must not
    /// make an inherent impl look like a trait impl.
    #[test]
    fn inherent_impl_with_for_loop_is_not_a_trait_impl() {
        let src = "\
impl Runner {
    fn go(&self) {
        for x in 0..3 {
            let f = || {
                fn inner() {}
            };
        }
    }
}
";
        let l = ls(src);
        let line = l.iter().position(|x| x.contains("fn inner")).unwrap();
        let c = rust_context(&l, line as u32 + 1);
        assert!(!c.is_trait_method);
        assert!(!c.is_test);
    }

    /// Text and comments at the margin do not end a Python function: the count
    /// would be too low and `min_lines` would hide the function.
    #[test]
    fn python_function_length_ignores_text_at_the_margin() {
        let count = |src: &str| {
            let lines: Vec<String> = src.lines().map(str::to_string).collect();
            function_lines(&lines, "py")
        };
        assert_eq!(
            count("def f():\n    q = \"\"\"\nSELECT 1\n\"\"\"\n    return q\n\nX = 1\n"),
            5
        );
        assert_eq!(
            count("def f():\n    a()\n# old\n    b()\n\n# next\ndef g():\n"),
            4
        );
        assert_eq!(count("def f():\n    \"\"\"One line.\"\"\"\nX = 1\n"), 2);
    }

    #[test]
    fn a_definition_is_found_where_it_is_now() {
        let at = |src: &str, line| {
            let lines: Vec<String> = src.lines().map(str::to_string).collect();
            current_line(&lines, line, "foo")
        };
        assert_eq!(at("fn foo() {}\n", 1), 1);
        assert_eq!(at("static int\nfoo(void)\n{\n}\n", 1), 1, "C return type");
        assert_eq!(at("\n#[test]\nfn foo() {}\n", 2), 3, "moved down");
        assert_eq!(at("fn bar() {}\nfn foo() {}\n", 1), 2, "not another fn");
        assert_eq!(at("fn foo() {}\n// end\n", 9), 1, "moved up, past the end");
        assert_eq!(at("fn foobar() {}\n", 1), 1, "gone");
    }
}
