/// Built-in rules for the rule engine.
use regex::Regex;
use std::sync::LazyLock;

use crate::engine::Severity;
use crate::engine::rules::types::CustomRule;

/// Returns the full list of built-in rules.
pub fn builtin_rules() -> Vec<CustomRule> {
    vec![
        // --- Security ---
        CustomRule {
            id: "sec-hardcoded-secret".to_string(),
            pattern: secret_literal_pattern(),
            severity: Severity::Critical,
            message: "Possible hardcoded secret/credential detected. Use environment variables or a secrets manager.".to_string(),
            languages: vec!["all".to_string()],
            exclude: vec!["rules/".to_string(), "tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "sec-sql-concat".to_string(),
            pattern: r##"format!\("SELECT|f"SELECT|f"INSERT|f"UPDATE|f"DELETE|query\s*\+="##
                .to_string(),
            severity: Severity::Critical,
            message: "Possible SQL injection via string concatenation in query. Use parameterized queries.".to_string(),
            languages: vec!["all".to_string()],
            exclude: vec!["rules/".to_string(), "tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "sec-hardcoded-url".to_string(),
            pattern: r"http://[a-zA-Z0-9][\w.\-]+(:\d+)?(/\S*)?"
                .to_string(),
            severity: Severity::Major,
            message: "Insecure HTTP URL detected (not https). Use HTTPS for all external connections.".to_string(),
            languages: vec!["all".to_string()],
            exclude: vec!["rules/".to_string(), "tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "sec-tls-disabled".to_string(),
            pattern: r"tls_built_in_root_certs\(false\)|verify\s*=\s*False|InsecureRequestWarning|ACCEPT_INVALID_CERTS|dangerAcceptAnyServerCert".to_string(),
            severity: Severity::Critical,
            message: "TLS verification disabled. This allows man-in-the-middle attacks.".to_string(),
            languages: vec!["rs".to_string(), "py".to_string(), "go".to_string()],
            exclude: vec!["rules/".to_string(), "tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        // --- Bugs ---
        CustomRule {
            id: "bug-unwrap".to_string(),
            pattern: r"\.unwrap\(\)".to_string(),
            severity: Severity::Minor,
            message: "Use of `.unwrap()` can panic in production. Handle the error properly.".to_string(),
            languages: vec!["rs".to_string()],
            exclude: vec!["tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "bug-expect".to_string(),
            pattern: r#"\.expect\(""#
                .to_string(),
            severity: Severity::Minor,
            message: "Use of `.expect()` can panic in production. Consider proper error handling.".to_string(),
            languages: vec!["rs".to_string()],
            exclude: vec!["tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "bug-println".to_string(),
            // `eprintln!` / `eprint!` write to stderr (diagnostics) and are not matched:
            // the macro name must not be preceded by an identifier character (#682).
            pattern: r"(?:^|[^A-Za-z0-9_])(?:println!|dbg!|print!\s*\()".to_string(),
            severity: Severity::Minor,
            message: "Debug output macro found. Remove `println!`/`dbg!`/`print!` before merging.".to_string(),
            languages: vec!["rs".to_string()],
            exclude: vec!["tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "bug-todo".to_string(),
            pattern: r"(?i)\b(?:TODO|FIXME|HACK|XXX)\b".to_string(),
            severity: Severity::Info,
            message: "TODO/FIXME/HACK/XXX comment found. Consider resolving before merge.".to_string(),
            languages: vec!["all".to_string()],
            exclude: vec![],
            ..Default::default()
        },
        CustomRule {
            id: "bug-console-log".to_string(),
            pattern: r"console\.(?:log|debug|info)\s*\(".to_string(),
            severity: Severity::Minor,
            message: "Console logging statement found. Remove before merging to production.".to_string(),
            languages: vec!["js".to_string(), "ts".to_string()],
            exclude: vec!["tests/".to_string(), "test/".to_string()],
            ..Default::default()
        },
        CustomRule {
            id: "bug-hardcoded-port".to_string(),
            pattern: r#"(?::"8080"|:"3000"|:"5000")"#.to_string(),
            severity: Severity::Info,
            message: "Hardcoded port number detected. Consider using environment variables or config.".to_string(),
            languages: vec!["all".to_string()],
            exclude: vec![],
            ..Default::default()
        },
        // --- Quality ---
        CustomRule {
            id: "qual-error-ignore".to_string(),
            pattern: r"let\s+_\s*=\s*\w+::\w+\s*\(".to_string(),
            severity: Severity::Minor,
            message: "Error result discarded with `let _ =`. Consider handling the error explicitly.".to_string(),
            languages: vec!["all".to_string()],
            exclude: vec![],
            ..Default::default()
        },
        CustomRule {
            id: "qual-clone".to_string(),
            pattern: r"\.clone\(\)".to_string(),
            severity: Severity::Info,
            message: "Use of `.clone()` detected. Consider borrowing or ownership transfer.".to_string(),
            languages: vec!["rs".to_string()],
            exclude: vec![],
            ..Default::default()
        },
    ]
}

/// Regex source shared by the `sec-hardcoded-secret` rule and the LLM secret
/// cross-check in `postprocess`, so a shape detected here is never dropped
/// there as a false positive (#607, #618-#620). Alternatives:
///
/// 1. `name [: type] = "lit"` / `name := "lit"` (Go) / `"name": "lit"` (JSON
///    quoted key); the key may be quoted.
/// 2. Go `var name type = "lit"` (colon-free type between name and `=`).
/// 3. SQL `PASSWORD '<lit>'` / `IDENTIFIED BY '<lit>'` (no `=`).
pub(crate) fn secret_literal_pattern() -> String {
    let kw = r"(?:password|api_?key|token|secret)";
    let ty = r"[&*\w<>\[\].?|]+";
    let lit = r#"(?:"[^"]+"|'[^']+')"#;
    format!(
        r#"(?i){kw}["']?(?:\s*:\s*{ty})?\s*(?::=|=|["']\s*:)\s*{lit}|(?i){kw}["']?\s+{ty}\s*=\s*{lit}|{SQL_PASSWORD_PATTERN}"#
    )
}

/// SQL password literal without `=`: `... WITH PASSWORD 'x'`, `IDENTIFIED BY 'x'`.
/// The literal may be single- or double-quoted (#625), optionally backslash
/// escaped when the SQL sits inside a host-language string (`\"pw\"`).
const SQL_PASSWORD_PATTERN: &str = r#"(?i)\b(?:password|identified\s+by)\s+\\?["']([^"']+)["']"#;

static SQL_PASSWORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(SQL_PASSWORD_PATTERN).expect("sql password regex must compile"));

static SECRET_LITERAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&secret_literal_pattern()).expect("hardcoded secret regex must compile")
});

/// Does `line` show a hardcoded secret literal the deterministic detectors
/// report? Used by the LLM cross-check so LLM findings on the same shapes are
/// kept. A SQL placeholder (`PASSWORD '%s'`) is not a literal.
pub(crate) fn has_secret_literal(line: &str, path: &str) -> bool {
    if let Some(c) = SQL_PASSWORD_RE.captures(line)
        && is_sql_placeholder(&c[1])
    {
        return false;
    }
    if quoted_placeholder_value(line) || non_literal_rhs(strip_trailing_comment(line), path) {
        return false;
    }
    let code = strip_trailing_comment(line);
    SECRET_LITERAL_RE.is_match(line)
        || plain_scalar_secret(code, path)
        || secret_assign_rhs(code).is_some_and(|rhs| {
            embedded_literal(rhs.trim_end_matches([';', ',']).trim_end()) == Some(true)
        })
}

/// A SQL literal that is a bind/format placeholder, not a password:
/// `%s`, `%v`, `$1`, `?`, `:name`, `@name`, `{}` / `{pw}` / `${PW}`, `<password>`.
fn is_sql_placeholder(lit: &str) -> bool {
    let lit = lit.trim().trim_end_matches('\\');
    lit.starts_with(['$', ':', '@', '?'])
        || lit.contains('%')
        || (lit.contains('{') && lit.contains('}'))
        || (lit.starts_with('<') && lit.ends_with('>'))
}

/// Value of a whole-line `key: value` entry (YAML, JSON, `- key: value`) whose
/// key ends in a secret word. The line must be nothing but the entry (an
/// optional `- ` bullet, an optional trailing comma), so object shorthand inside
/// code (`{ password: formPassword }`, `pub password: String,`) never qualifies.
fn secret_kv_value(line: &str) -> Option<&str> {
    static KV_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)^\s*(?:-\s+)?["']?[\w.\-]*(?:password|passwd|pwd|secret|api_?key|token)["']?\s*:\s+(\S.*?)\s*,?\s*$"#,
        )
        .expect("kv regex must compile")
    });
    KV_RE
        .captures(line)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Unquoted YAML scalar that looks like a real secret (#619). Conservative:
/// a single token of >= 8 chars with a digit or symbol in it, so bare words
/// (`required`, `formPassword`, `vault_db_password`) stay "references". Never
/// a YAML tag/anchor/alias/block indicator, `${..}`/`$VAR`, a path, or a
/// keyword (`true`, `null`, ...).
///
/// Only applies outside source code (#625): `secret: Secret1Type` in a `.ts`
/// or `.py` file is a type/identifier, not a YAML scalar. Flow-style entries
/// (`{ password: hunter2hunter2 }`) are only recognised in `.yaml`/`.yml`, as
/// in code they are object shorthand with an identifier value. All-alphabetic
/// values (`password: correcthorsebattery`) are deliberately NOT flagged: they
/// cannot be told apart from references (`secret: kubernetes`, `token: optional`).
fn plain_scalar_secret(line: &str, path: &str) -> bool {
    if rhs_style(path) == RhsStyle::Code {
        return false;
    }
    if let Some(v) = secret_kv_value(line) {
        // compose-style `password: ${DB_PASSWORD:-hunter2hunter2}` (#629)
        if !v.starts_with(['"', '\'']) && !v.contains("$(") && shell_secret_default(v) {
            return true;
        }
        if plain_scalar_value_ok(v) {
            return true;
        }
    }
    is_yaml_path(path) && flow_kv_values(line).any(plain_scalar_value_ok)
}

fn is_yaml_path(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
}

/// Values of flow-style mapping entries on the line whose key ends in a secret
/// word: `{ password: v }`, `db: { user: a, token: v }`.
fn flow_kv_values(line: &str) -> impl Iterator<Item = &str> {
    static FLOW_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)[{,]\s*["']?[\w.\-]*(?:password|passwd|pwd|secret|api_?key|token)["']?\s*:\s+([^\s,{}\[\]]+)\s*(?:[,}]|$)"#,
        )
        .expect("flow kv regex must compile")
    });
    FLOW_RE
        .captures_iter(line)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
}

fn plain_scalar_value_ok(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    v.len() >= 8
        && !v.contains(char::is_whitespace)
        && !v.starts_with([
            '"', '\'', '`', '$', '!', '&', '*', '|', '>', '%', '@', '{', '[', '/', '~', '<', '.',
            '?', '-',
        ])
        && !v.contains("://")
        && !v.contains(['{', '}', '(', ')', ';', '#'])
        && !matches!(
            lower.as_str(),
            "true" | "false" | "null" | "none" | "nil" | "yes" | "no"
        )
        && v.chars()
            .any(|c| c.is_ascii_digit() || "!@#%^&*+=".contains(c))
}

/// Quoted `key: "value"` entry whose value is empty or an interpolation /
/// template placeholder (`${X}`, `$X`, `{{ x }}`): a reference, not a secret.
fn quoted_placeholder_value(line: &str) -> bool {
    // Unanchored on purpose: inline JSON (`{"password": "${X}", "apiKey": ""}`)
    // and call arguments carry the pair in the middle of the line. Every quoted
    // secret pair on the line must be a placeholder to suppress the finding, so a
    // real literal next to a placeholder is still reported.
    static PAIR_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)["']?[\w.\-]*(?:password|passwd|pwd|secret|api_?key|token)["']?\s*:\s*("[^"]*"|'[^']*')"#,
        )
        .expect("pair regex must compile")
    });
    let mut seen = false;
    for cap in PAIR_RE.captures_iter(line) {
        let v = &cap[1];
        let inner = &v[1..v.len() - 1];
        let placeholder = inner.is_empty()
            || is_format_placeholder(inner)
            || (inner.starts_with("${") && inner.ends_with('}') && !shell_secret_default(inner))
            || (inner.starts_with("{{") && inner.ends_with("}}"))
            || (inner.starts_with('$')
                && inner.len() > 1
                && inner[1..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_'));
        if !placeholder {
            return false;
        }
        seen = true;
    }
    seen
}

/// How a bare (unquoted) right-hand side of `name = value` reads in a file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RhsStyle {
    /// `.env`, `.properties`, `.ini`, `.toml`, shell, YAML...: a bare token IS
    /// the literal value (`DB_PASSWORD=hunter2hunter2`).
    Assignment,
    /// Source code: a bare RHS is an expression (identifier, member access,
    /// call, env read), never a literal.
    Code,
    /// Path unknown or not classified: keep the legacy behaviour (flag).
    Unknown,
}

fn rhs_style(path: &str) -> RhsStyle {
    let file = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    if file == ".env"
        || file.starts_with(".env.")
        || matches!(
            file.as_str(),
            "dockerfile" | "makefile" | ".npmrc" | ".envrc"
        )
    {
        return RhsStyle::Assignment;
    }
    let Some((_, ext)) = file.rsplit_once('.') else {
        return RhsStyle::Unknown;
    };
    match ext {
        "env" | "properties" | "ini" | "cfg" | "conf" | "toml" | "sh" | "bash" | "zsh" | "ksh"
        | "envrc" | "yaml" | "yml" | "tfvars" | "mk" | "service" | "dockerfile" => {
            RhsStyle::Assignment
        }
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "svelte" | "vue" | "py"
        | "rs" | "go" | "java" | "kt" | "kts" | "scala" | "groovy" | "gradle" | "c" | "h"
        | "cc" | "cpp" | "hpp" | "cs" | "php" | "rb" | "swift" | "dart" | "lua" | "pl" | "ex"
        | "exs" | "erl" | "hs" | "clj" | "jl" | "r" | "sql" | "zig" | "nim" | "m" | "mm" => {
            RhsStyle::Code
        }
        _ => RhsStyle::Unknown,
    }
}

/// Right-hand side of the first `<secret word> [: type] =|:= <rhs>` on the line
/// (`==` comparisons are not assignments).
fn secret_assign_rhs(line: &str) -> Option<&str> {
    static ASSIGN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(?:password|passwd|pwd|secret|api_?key|token)["']?(?:\s*:\s*[&*\w<>\[\].?|]+|\s+[&*\w<>\[\].?|]+)?\s*(?::=|=)"#,
        )
        .expect("assign regex must compile")
    });
    let rest = &line[ASSIGN_RE.find(line)?.end()..];
    if rest.starts_with('=') {
        return None;
    }
    Some(rest.trim())
}

/// A format-string placeholder standing in for a value: `{}`, `{name}`,
/// `{0}`, `{:?}`, `%s`, `%v`. Not a literal secret.
fn is_format_placeholder(inner: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        // Digits only as a positional index (`{0}`): a name with digits inside
        // braces (`{hunter2hunter2}`) is more likely a value than a template.
        Regex::new(r"^(?:\{(?:\d+|[A-Za-z_][A-Za-z_]{0,31})?(?::[^{}]*)?\}|%[sdvq])$")
            .expect("placeholder regex must compile")
    });
    RE.is_match(inner)
}

/// `name: value` entries (struct-literal fields, object/dict entries, type
/// annotations) in SOURCE CODE whose value is not a quoted literal:
/// `webhook_secret: env::var("X")`, `refresh_token: prev?.refresh_token`,
/// `token: Option<&'static str>`, `"password": ACCOUNT_PW`. In code a bare
/// expression after the colon is a reference or a type, never a secret value; a
/// quoted literal (`token: "abc12345"`) is not covered here and stays flagged.
/// Config-style files (YAML, TOML, ...) keep their own judgement.
fn colon_value_is_not_a_literal(line: &str, path: &str) -> bool {
    if rhs_style(path) != RhsStyle::Code {
        return false;
    }
    static COLON_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:password|passwd|pwd|secret|api_?key|token)["']?\s*:"#)
            .expect("colon regex must compile")
    });
    // EVERY entry on the line must be a non-literal: `{ token: id, password:
    // "hunter2hunter2" }` has a real secret after a harmless first entry.
    let mut entries = 0;
    for m in COLON_RE.find_iter(line) {
        let rest = &line[m.end()..];
        // `a::token`, `x := ...` and `token:=` are not `name: value` entries.
        if rest.starts_with([':', '=']) {
            continue;
        }
        let rhs = rest.trim().trim_end_matches([';', ',']).trim_end();
        if rhs.is_empty() || starts_with_literal(rhs) {
            return false;
        }
        // An env read / wrapper with a literal fallback is judged on the
        // literal: `secret: env::var("X").unwrap_or("hunter2hunter2".into())`.
        if embedded_literal(rhs) == Some(true) {
            return false;
        }
        entries += 1;
    }
    entries > 0
}

/// A quoted value that is nothing but a reference: `${X}`, `$X`, `$(cmd)`,
/// or a format placeholder.
fn is_pure_reference(inner: &str) -> bool {
    is_format_placeholder(inner)
        || (inner.starts_with("${")
            && inner.ends_with('}')
            && inner.matches("${").count() == 1
            && !shell_secret_default(inner))
        || (inner.starts_with("$(") && inner.ends_with(')'))
        || (inner.starts_with('$')
            && inner.len() > 1
            && inner[1..]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// Does the RHS start with a quoted literal (`"x"`, `'x'`, `` `x` ``, `b"x"`,
/// `r#"x"#`, `f'x'`)? Constructor-wrapped literals are handled by
/// [`embedded_literal`].
fn starts_with_literal(rhs: &str) -> bool {
    static LIT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^[A-Za-z]{0,2}#*["'`]"#).expect("literal-start regex must compile")
    });
    LIT_RE.is_match(rhs)
}

/// Constructors that merely wrap a string literal: the literal is still the
/// value (#630). Plain calls (`get_password()`) are not in this list.
const WRAPPER: &str = r"(?:new\s+String|String::from|Some|Secret(?:String|Str)?::(?:new|from)|Cow::(?:Owned|Borrowed)|Box::from|Arc::from|Rc::from|str|bytes|String)";

/// Env reads with a literal fallback in the DEFAULT position (#628). Each
/// alternative ends on the opening quote of the default, so the env var NAME
/// string (`os.getenv("DB_PASSWORD", ..)`) is never mistaken for the secret.
const ENV_DEFAULT: &str = concat!(
    // Python: os.environ.get("X", "lit"), os.getenv("X", "lit")
    r#"(?:(?:os\.)?(?:environ\.get|getenv)\s*\(\s*(?:"[^"]*"|'[^']*'|[\w.]+)\s*,\s*(?:default\s*=\s*)?[A-Za-z]{0,2}["']"#,
    // JS/TS: process.env.X || "lit", process.env["X"] ?? "lit"
    r#"|(?:process\.env|Deno\.env|import\.meta\.env)(?:\.\w+|\[[^\]]*\]|\.get\([^)]*\))\s*(?:\|\||\?\?)\s*["'`]"#,
    // Rust: env::var("X").unwrap_or("lit".into()), .unwrap_or_else(|_| "lit".to_string())
    r#"|(?:std::)?env::var(?:_os)?\s*\([^)]*\)\s*(?:\.ok\(\))?\s*\.unwrap_or(?:_else)?\s*\(\s*(?:\|[^|]*\|\s*)?(?:String::from\s*\(\s*)?["']"#,
    // Ruby: ENV.fetch("X", "lit"), ENV["X"] || "lit"
    r#"|ENV\.fetch\s*\(\s*(?:"[^"]*"|'[^']*')\s*,\s*["']|ENV\[[^\]]*\]\s*\|\|\s*["']"#,
    // PHP: getenv('X') ?: 'lit', $_ENV['X'] ?? 'lit'
    r#"|(?:getenv\s*\([^)]*\)|\$_(?:ENV|SERVER)\[[^\]]*\])\s*(?:\?:|\?\?|\|\|)\s*["'])"#,
);

/// Inner text of the quoted literal starting at `rest` (which begins with the quote).
fn literal_after(rest: &str) -> &str {
    let mut chars = rest.chars();
    let Some(q) = chars.next() else { return "" };
    let body = &rest[q.len_utf8()..];
    body.find(q).map_or(body, |end| &body[..end])
}

/// A literal that is empty or itself a reference/template (`${X}`, `$X`, `{{ x }}`).
fn is_placeholder_literal(inner: &str) -> bool {
    let t = inner.trim();
    t.is_empty() || is_pure_reference(t) || (t.starts_with("{{") && t.ends_with("}}"))
}

/// Does the text hold a shell `${VAR:-default}` / `${VAR:=default}` whose default
/// is a secret-looking literal (#629)? Empty defaults, nested references, paths,
/// URLs and bare keywords are not. `${VAR}` / `${VAR:?msg}` never match.
fn shell_secret_default(s: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\$\{[A-Za-z_][A-Za-z0-9_]*:[-=]([^}]*)\}").expect("shell default regex")
    });
    RE.captures_iter(s).any(|c| {
        let d = c[1].trim();
        !d.is_empty()
            && !d.contains(['$', '`'])
            && !d.starts_with(['/', '.', '~'])
            && !d.contains("://")
            && !matches!(
                d.to_ascii_lowercase().as_str(),
                "true" | "false" | "null" | "none" | "nil" | "yes" | "no" | "required"
            )
    })
}

/// A literal embedded in an expression on the RHS: inside a constructor wrapper
/// (`new String("x")`, `Cow::Owned("x")`, `str("x")`), in the default position of
/// an env read, or as a shell `${VAR:-default}` default. `Some(true)` = a real
/// secret literal, `Some(false)` = such a shape but the literal is empty or a
/// placeholder, `None` = not one of these shapes.
fn embedded_literal(rhs: &str) -> Option<bool> {
    static WRAP_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r#"^(?:{WRAPPER}\s*\(\s*)+[A-Za-z]{{0,2}}#*["'`]"#))
            .expect("wrapper regex must compile")
    });
    static ENV_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!("^{ENV_DEFAULT}")).expect("env default regex must compile")
    });
    for re in [&*WRAP_RE, &*ENV_RE] {
        if let Some(m) = re.find(rhs) {
            return Some(!is_placeholder_literal(literal_after(&rhs[m.end() - 1..])));
        }
    }
    (!rhs.contains("$(") && shell_secret_default(rhs)).then_some(true)
}

/// Is the right-hand side of a secret-named assignment provably NOT a literal
/// value (#616, #617)?
///
/// - Quoted RHS: a literal, unless the whole value is a reference (`"${X}"`,
///   `"$VAULT_X"`, `"$(cmd)"`). Concatenations (`"a" + "b"`) stay literals.
/// - Unquoted RHS starting with `$` or containing `${..}` / `$(..)` / a backtick
///   is shell-style interpolation or command substitution, in any file.
/// - Other unquoted RHS: in source code it is an expression (`process.env.X`,
///   `os.getenv("X")`, `get_pw()`, `std::env::var("X")?`, `cfg.token`, `userInput`)
///   so not a secret; in assignment-style files (.env, .properties, shell, YAML)
///   a bare token is the literal value, so it is kept as a finding; in unknown
///   files nothing changes.
fn non_literal_rhs(line: &str, path: &str) -> bool {
    let Some(rhs) = secret_assign_rhs(line) else {
        return colon_value_is_not_a_literal(line, path);
    };
    let rhs = rhs.trim_end_matches([';', ',']).trim_end();
    if rhs.is_empty() {
        return false;
    }
    if let Some(q) = rhs.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        // Whole-value quote: `"..."` with nothing after the closing quote.
        return rhs.len() >= 2
            && rhs.ends_with(q)
            && !rhs[1..rhs.len() - 1].contains(q)
            && is_pure_reference(&rhs[1..rhs.len() - 1]);
    }
    if starts_with_literal(rhs) {
        return false;
    }
    // A literal inside a constructor wrapper, an env-read default or a shell
    // `${VAR:-default}` is judged on the literal itself (#628, #629, #630).
    if let Some(is_literal) = embedded_literal(rhs) {
        return !is_literal;
    }
    if rhs.starts_with('$') || rhs.contains("${") || rhs.contains("$(") || rhs.contains('`') {
        return true;
    }
    rhs_style(path) == RhsStyle::Code
}

/// Post-match filter for rules that need additional validation after regex match.
/// Returns `true` to suppress a finding that the regex matched but should be ignored.
#[cfg(test)]
pub fn post_match_filter(rule_id: &str, line: &str) -> bool {
    post_match_filter_for_path(rule_id, line, "")
}

/// [`post_match_filter`] with the file path, which lets the hardcoded-secret
/// filter tell source code from assignment-style config files (#616, #617).
pub fn post_match_filter_for_path(rule_id: &str, line: &str, path: &str) -> bool {
    match rule_id {
        "sec-hardcoded-secret" | "crypto/hardcoded-secret" => is_false_positive_secret(line, path),
        "bug-println" => is_cli_output_path(path),
        "bug-todo" => !is_deliberate_todo_marker(line),
        "bug-unwrap" => unwraps_only_literal_regexes(line),
        "bug-expect" => is_invariant_expect(line),
        "sec-hardcoded-url" => is_license_text(path) || is_false_positive_url(line),
        "config/cors-wildcard" => is_false_positive_cors(line),
        "injection/sql-concat" | "sec-sql-concat" => is_false_positive_sql_concat(line),
        "config/debug-enabled" => is_false_positive_debug(line),
        "injection/eval" => is_false_positive_eval(line),
        "crypto/weak-hash" => is_false_positive_weak_hash(line),
        "crypto/ssl-verify-disabled" => is_false_positive_ssl_verify(line),
        _ => false,
    }
}

/// License and notice texts (`LICENSE`, `LICENSE-APACHE`, `COPYING.md`, `NOTICE`,
/// `*.license`, anything under a `LICENSES/` directory) quote canonical
/// `http://` URLs, such as `http://www.apache.org/licenses/LICENSE-2.0`, that
/// cannot be changed to `https` without altering the license (#719).
fn is_license_text(path: &str) -> bool {
    let upper = path.to_ascii_uppercase();
    if upper.split('/').any(|c| c == "LICENSES") {
        return true;
    }
    let base = upper.rsplit('/').next().unwrap_or(&upper);
    if base.ends_with(".LICENSE") {
        return true;
    }
    let (stem, ext) = base.split_once('.').unwrap_or((base, ""));
    // Only a prose or extension-less file: `LICENSE-checker.rs` is source.
    let prose = matches!(
        ext,
        "" | "MD" | "TXT" | "RST" | "ADOC" | "HTML" | "LESSER" | "LIB"
    );
    let named = matches!(
        stem,
        "LICENSE" | "LICENCE" | "COPYING" | "NOTICE" | "UNLICENSE" | "COPYRIGHT" | "PATENTS"
    ) || ["LICENSE-", "LICENCE-", "COPYING-"]
        .iter()
        .any(|p| stem.starts_with(p));
    named && prose
}

/// `bug-todo` fires only on a deliberate marker: an upper-case `TODO`, `FIXME`,
/// `HACK` or `XXX` whole word inside a comment (#681). The word "todo" in an
/// identifier, a module name or prose (`pub mod todo;`, "the todo list") is not
/// a marker.
fn is_deliberate_todo_marker(line: &str) -> bool {
    static COMMENT_START: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"//|/\*|<!--|#|--|%|^\s*\*").expect("comment start regex")
    });
    static MARKER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\b(?:TODO|FIXME|HACK|XXX)\b").expect("marker regex")
    });
    let Some(start) = COMMENT_START.find(line) else {
        return false;
    };
    MARKER.is_match(&line[start.start()..])
}

/// Whether every `.unwrap()` on the line follows `Regex::new` with a string
/// literal, as the `regex` documentation recommends for a `LazyLock` (#900). The
/// pattern is part of the program, so no input can make it fail. Returns `true`
/// to suppress.
fn unwraps_only_literal_regexes(line: &str) -> bool {
    static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r###"\bRegex::new\(\s*(?:"(?:[^"\\]|\\.)*"|r"[^"]*"|r#"(?:[^"]|"+[^"#])*"+#)\s*\)\.unwrap\(\)"###,
        )
        .unwrap()
    });
    LITERAL.is_match(line) && !LITERAL.replace_all(line, "").contains(".unwrap()")
}

/// `.expect("<message>")` with a non-empty message documents an invariant, the
/// panic style the Rust API guidelines recommend over a bare `unwrap()`; only
/// `.expect("")` is flagged (#682). Returns `true` to suppress.
fn is_invariant_expect(line: &str) -> bool {
    let Some(i) = line.find(".expect(\"") else {
        return false;
    };
    !line[i + ".expect(\"".len()..].starts_with('"')
}

/// `println!` is the intended output of a program's entry point: `main.rs`,
/// `src/bin/`, `examples/`, `benches/` (#663). Every module of a binary-only
/// package is exempt as well, but that needs the project root, so the rule
/// engine checks it ([`is_in_binary_only_package`], #682).
fn is_cli_output_path(path: &str) -> bool {
    let p = path.replace('\\', "/");
    p.rsplit('/').next() == Some("main.rs")
        || p.split('/')
            .any(|seg| matches!(seg, "bin" | "examples" | "benches"))
}

/// Is `p` (relative to `base`, the project root) under a `<package>/src/`
/// whose package has `src/main.rs` and no `src/lib.rs`? In such a package
/// stdout is the program's interface (#682).
pub fn is_in_binary_only_package(base: &std::path::Path, p: &str) -> bool {
    let p = p.replace('\\', "/");
    let segments: Vec<&str> = p.split('/').collect();
    let Some(src_idx) = segments.iter().position(|seg| *seg == "src") else {
        return false;
    };
    let package: std::path::PathBuf = segments[..src_idx].iter().collect();
    let src_dir = base.join(package).join("src");
    src_dir.join("main.rs").is_file() && !src_dir.join("lib.rs").is_file()
}

/// Check if an `http://` URL match is a false positive.
///
/// Suppresses: XML/SVG namespaces, comment/docstring lines, and lines whose URLs
/// are all local or reserved ([`is_local_or_reserved`]).
fn is_false_positive_url(line: &str) -> bool {
    let trimmed = line.trim();

    // Skip lines that are comments or docstrings
    let is_comment = trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("<!--")
        || trimmed.starts_with('*')
        || trimmed.starts_with("///")
        || trimmed.starts_with("//!")
        || trimmed.contains("\"\"\"") // Python/Rust docstrings
        || trimmed.contains("'''"  ); // Python docstrings
    if is_comment {
        return true;
    }

    let lower = line.to_lowercase();

    // XML/SVG namespace URIs are identifiers, not network connections
    if lower.contains("xmlns=") || lower.contains("xlink:href=") {
        return true;
    }

    // Every URL counts: a local one must not hide a public one (#910).
    static AUTHORITY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"http://([a-z0-9\[][^\s/?#\\'"`<>(){}|,;]+)"#).unwrap());
    let mut hosts = AUTHORITY
        .captures_iter(&lower)
        .map(|c| c.extract::<1>().1[0]);
    hosts.next().is_some_and(is_local_or_reserved) && hosts.all(is_local_or_reserved)
}

/// Whether `authority` (`host` or `host:port`, lowercase) needs no TLS: this
/// machine, a container (`redis:6379`, a name without dots and a port), or a
/// domain that RFC 2606 reserves for documentation and tests.
fn is_local_or_reserved(authority: &str) -> bool {
    // `http://localhost@evil.com` goes to evil.com.
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.starts_with("[::1]") {
        return true;
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host = host.trim_end_matches('.');
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    if !host.contains('.') {
        return host == "localhost"
            || port.is_some_and(|p| p.starts_with(|c: char| c.is_ascii_digit()));
    }
    let mut labels = host.rsplit('.');
    let (top, second) = (labels.next(), labels.next());
    matches!(top, Some("localhost" | "example" | "invalid" | "test"))
        || (second == Some("example") && matches!(top, Some("com" | "net" | "org")))
}

/// Cut a trailing line comment (`//`, `#`, `--`) or block-comment start (`/*`)
/// that is outside string literals. `#` and `--` only count at the start of the
/// line or after whitespace so `a#b` / `x--` inside code are left alone.
fn strip_trailing_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) => {
                if c == b'\\' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => {
                let at_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
                if c == b'"' || c == b'\'' || c == b'`' {
                    quote = Some(c);
                } else if (c == b'/' && matches!(bytes.get(i + 1), Some(b'/') | Some(b'*')))
                    || (c == b'#' && at_boundary)
                    || (c == b'-' && bytes.get(i + 1) == Some(&b'-') && at_boundary)
                {
                    return &line[..i];
                }
            }
        }
        i += 1;
    }
    line
}

/// Byte index of the first `:` that is outside string literals.
fn first_unquoted_colon(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) => {
                if c == b'\\' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => {
                if c == b'"' || c == b'\'' || c == b'`' {
                    quote = Some(c);
                } else if c == b':' {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// Check if a `hardcoded-secret` match is a false positive.
///
/// Suppresses: empty string values, variable references (no literal secret),
/// and UI binding patterns (Svelte $state, bind:value, form fields).
fn is_false_positive_secret(line: &str, path: &str) -> bool {
    // Judge the code only: a trailing comment ("// note: fix later") must not
    // turn a real secret into an "object shorthand" false positive (#603).
    let line = strip_trailing_comment(line);
    let lower = line.to_lowercase();

    // Env reads, call/member expressions, bare identifiers and `${VAR}`
    // interpolation on the RHS are not literals (#616, #617).
    if non_literal_rhs(line, path) {
        return true;
    }

    // Empty string or empty-ish values: = ''  = ""  = $state('')
    if lower.contains("= ''") || lower.contains("= \"\"") || lower.contains("= $state('')") {
        return true;
    }

    // UI/framework binding patterns — variable names containing "secret"/"password"
    // that are form state, not actual credentials
    if lower.contains("$state(") || lower.contains("bind:") {
        return true;
    }

    // SQL placeholders in format strings: PASSWORD '%s', IDENTIFIED BY '$1' (#620)
    if let Some(c) = SQL_PASSWORD_RE.captures(line)
        && is_sql_placeholder(&c[1])
    {
        return true;
    }

    // `"password": "${X}"` / `password: "{{ x }}"`: a reference, not a secret (#619)
    if quoted_placeholder_value(line) {
        return true;
    }

    // YAML alias / anchor / tag / path / `~` reference (`password: *dbpass`,
    // `password: /run/secrets/db`): points at another value, not a secret (#619)
    if secret_kv_value(line).is_some_and(|v| v.starts_with(['*', '&', '!', '/', '~'])) {
        return true;
    }

    // Unquoted YAML `password: hunter2hunter2` is a real secret, not shorthand (#619)
    if plain_scalar_secret(line, path) {
        return false;
    }

    // Object shorthand where the value is a variable reference, not a literal
    // e.g., { app_secret: formAppSecret } — RHS is a variable name, not a secret value
    // Variable references: no quotes, no digits mixed with special chars
    if let Some(colon_pos) = first_unquoted_colon(line) {
        let after_colon = line[colon_pos + 1..].trim();
        // If the RHS is a bare identifier (variable reference), it's not a hardcoded secret
        if !after_colon.is_empty()
            && !after_colon.starts_with('"')
            && !after_colon.starts_with('\'')
            && !after_colon.starts_with('`')
            && after_colon
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        {
            // The rest must not contain a string literal. Type annotations followed
            // by a literal (`password: string = "..."`, `password: str = "..."`,
            // `let password: &str = "..."`) are real secrets, not shorthand (#607).
            let is_bare_identifier = !after_colon.contains(['"', '\'', '`']);
            if is_bare_identifier {
                return true;
            }
        }
    }

    false
}

/// Check if a `sql-concat` match is a false positive.
///
/// Suppresses: comment lines, string literal descriptions, and lines where
/// the "+" is not actually string concatenation (e.g., arithmetic).
fn is_false_positive_sql_concat(line: &str) -> bool {
    let trimmed = line.trim();

    // Comment lines — SQL keywords in comments are not injection
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("--")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return true;
    }

    // Python/Rust docstrings
    if trimmed.contains("\"\"\"") || trimmed.contains("'''") {
        return true;
    }

    // `query += ...` is a concatenation by itself, whatever the line holds.
    static QUERY_APPEND_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bquery\s*\+=").expect("query regex must compile"));
    if QUERY_APPEND_RE.is_match(line) {
        return false;
    }

    // A keyword inside prose is not SQL: `format!("Insert failed: {e}")`,
    // `format!("Deleted tag '{}'")` have no SELECT..FROM / INSERT INTO /
    // UPDATE..SET / DELETE FROM structure.
    static SQL_SHAPE_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)\bSELECT\b.+\bFROM\b|\bINSERT\s+INTO\b|\bUPDATE\b\s+[\w.{}"`]+\s+SET\b|\bDELETE\s+FROM\b"#,
        )
        .expect("sql shape regex must compile")
    });
    if !SQL_SHAPE_RE.is_match(line) {
        return true;
    }

    // Real SQL: it is injection-shaped only when a value is spliced in
    // (`= '{x}'`, `WHERE id = {id}`, `"..." + user`). Identifiers and SET
    // fragments (`FROM {table}`, `SET {cols}`) cannot be bound as parameters,
    // and `?{n}` / `${n}` are parameter indexes.
    !has_value_interpolation(line)
}

/// Does a SQL line splice a VALUE into the statement: string concatenation
/// with `+`, or a `{x}` / `${x}` interpolation in a value position (after `=`,
/// `<`, `>`, `LIKE`, `IN (`, a quote, or inside a `VALUES (...)` list)?
fn has_value_interpolation(line: &str) -> bool {
    static CONCAT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"["'`]\s*\+\s*[\w(]|[\w)]\s*\+\s*["'`]"#).expect("concat regex must compile")
    });
    static HOLE_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$?\{[^{}]*\}").expect("hole regex must compile"));
    if CONCAT_RE.is_match(line) {
        return true;
    }
    let has_values_list = line.to_ascii_uppercase().contains("VALUES");
    for hole in HOLE_RE.find_iter(line) {
        let mut before = line[..hole.start()].trim_end();
        // A parameter index (`?{n}`, `${n}` inside `$1`-style SQL, `:{n}`, `@{n}`).
        if before.ends_with(['?', ':', '@']) || line[..hole.start()].ends_with('$') {
            continue;
        }
        before = before.trim_end_matches(['\\', '(']).trim_end();
        let upper = before.to_ascii_uppercase();
        let value_position = before.ends_with(['=', '<', '>', '\'', '"', '`', '%'])
            || upper.ends_with("LIKE")
            || upper.ends_with(" IN")
            || (has_values_list && (before.ends_with(',') || line[..hole.start()].ends_with('(')));
        if value_position {
            return true;
        }
    }
    false
}

/// Check if a `debug-enabled` match is a false positive.
///
/// Suppresses: comment lines documenting debug config, argument parser
/// definitions, and environment variable references.
fn is_false_positive_debug(line: &str) -> bool {
    let trimmed = line.trim();

    // Comment lines
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("--")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return true;
    }

    // Argument parser definitions (Python argparse, JS commander, etc.)
    let lower = line.to_lowercase();
    if lower.contains("add_argument")
        || lower.contains("addoption")
        || lower.contains("argument(")
        || lower.contains(".option(")
        || lower.contains("parser.")
    {
        return true;
    }

    // Environment variable references (DEBUG from env, not hardcoded)
    if lower.contains("env")
        && (lower.contains("getenv") || lower.contains("environ") || lower.contains("from_env"))
    {
        return true;
    }

    false
}

/// Check if an `eval` match is a false positive.
///
/// Suppresses: comment lines, documentation, `evaluate` (not `eval`),
/// and safe eval with literal expressions.
fn is_false_positive_eval(line: &str) -> bool {
    let trimmed = line.trim();

    // Comment lines
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("--")
    {
        return true;
    }

    // Python/Rust docstrings
    if trimmed.contains("\"\"\"") || trimmed.contains("'''") {
        return true;
    }

    let lower = line.to_lowercase();

    // "evaluate" or "evaluation" is not "eval"
    if lower.contains("evaluate") || lower.contains("evaluation") {
        return true;
    }

    // Imports of eval from ast/json (safe parsing utilities)
    if lower.contains("ast.literal_eval") || lower.contains("json.") {
        return true;
    }

    false
}

/// Check if a `weak-hash` match is a false positive.
///
/// Suppresses: comment lines, documentation, and import statements
/// that merely reference the API without calling it.
fn is_false_positive_weak_hash(line: &str) -> bool {
    let trimmed = line.trim();

    // Comment lines
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("--")
    {
        return true;
    }

    // Python/Rust docstrings
    if trimmed.contains("\"\"\"") || trimmed.contains("'''") {
        return true;
    }

    let lower = line.to_lowercase();

    // Import/use statements (Python, Rust use, JS import)
    if lower.contains("import ")
        || lower.contains("use ")
        || lower.contains("require(")
        || lower.contains("#include")
    {
        return true;
    }

    // Type annotations or trait bounds (Rust)
    if lower.contains("impl ") || lower.contains("fn ") || lower.contains("type ") {
        return true;
    }

    false
}

/// Check if an `ssl-verify-disabled` match is a false positive.
///
/// Suppresses: comment lines, documentation, config schema definitions,
/// and environment variable references.
fn is_false_positive_ssl_verify(line: &str) -> bool {
    let trimmed = line.trim();

    // Comment lines
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("--")
    {
        return true;
    }

    // Python/Rust docstrings
    if trimmed.contains("\"\"\"") || trimmed.contains("'''") {
        return true;
    }

    let lower = line.to_lowercase();

    // Environment variable references (verify from env config, not hardcoded)
    if lower.contains("env")
        && (lower.contains("getenv")
            || lower.contains("environ")
            || lower.contains("from_env")
            || lower.contains("process.env"))
    {
        return true;
    }

    // Config schema/validation definitions (e.g., TypeScript interfaces, Pydantic)
    if lower.contains("interface ")
        || lower.contains("schema")
        || lower.contains("field(")
        || lower.contains("default:")
    {
        return true;
    }

    // Negation patterns — "verify = True" or "do not disable"
    if lower.contains("verify") && lower.contains("true") && !lower.contains("false") {
        return true;
    }

    false
}

/// Negation markers that indicate a line is documenting that wildcards
/// are disallowed. Matched against the comment-stripped, lowercased line.
/// Plain strings use `contains`; patterns ending with `.*` use regex.
const CORS_NEGATION_MARKERS: &[&str] = &[
    "no wildcard",
    "no catch-all",
    "no catch all",
    "not.*wildcard",
    "do not.*wildcard",
    "do not.*\\*",
    "without.*wildcard",
    "never.*wildcard",
    "disallow.*wildcard",
    "prohibit.*wildcard",
    "avoid.*wildcard",
    "except.*wildcard",
];

static CORS_NEGATION_RE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    CORS_NEGATION_MARKERS
        .iter()
        .filter_map(|m| Regex::new(m).ok())
        .collect()
});

/// Strip comment prefix from a line for negation checking.
/// Handles: `//`, `#`, `--`, `/*`, `*` (block comment continuation).
fn strip_comment_prefix(line: &str) -> &str {
    let trimmed = line.trim_start();
    for prefix in &["//", "#", "--", "/*", "*"] {
        if let Some(stripped) = trimmed.strip_prefix(prefix) {
            return stripped.trim_start();
        }
    }
    trimmed
}

/// Check if a CORS wildcard match is a false positive.
///
/// Suppresses: negation contexts ("no wildcard", "do not use *") only when
/// the negation appears in a **comment prefix** (not mixed with code), and
/// env var *read* patterns (`env::var("...")`, `getenv("...")`).
///
/// Does NOT suppress actual wildcard assignments like `CORS_CONFIG = "*"`
/// or code that appears after a comment on the same line.
fn is_false_positive_cors(line: &str) -> bool {
    let lower = line.to_lowercase();

    // Negation context — but ONLY in comment prefix, not mixed with code.
    // First strip the comment prefix, then check if the remaining text
    // is purely a negation statement (no assignment/code after it).
    let comment_body = strip_comment_prefix(line);
    let comment_lower = comment_body.to_lowercase();

    // Only apply negation filter if the original line was a comment
    // AND the comment body does NOT contain code indicators (=, ", ', wildcard *)
    // after the negation phrase. This prevents suppressing mixed lines like
    // `// no wildcard for now, but origin = "*"` where real code follows the comment.
    let is_comment = line.trim_start() != comment_body;
    if is_comment {
        // Check for code indicators in the comment body — if present, the line
        // contains actual code after the comment, so negation should NOT suppress.
        let has_code = comment_body.contains('=')
            || comment_body.contains("fn ")
            || comment_body.contains("let ")
            || comment_body.contains("const ");
        if !has_code {
            for re in CORS_NEGATION_RE.iter() {
                if re.is_match(&comment_lower) {
                    return true;
                }
            }
        }
    }

    // Env var READ patterns (not bare assignments).
    // e.g., env::var("TITEN_CORS_ORIGINS"), getenv("CORS_CONFIG")
    lower.contains("env::var(") || lower.contains("getenv(") || lower.contains("os.environ")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── sec-hardcoded-url false positive tests (issue #357, #364) ───

    #[test]
    fn url_svg_xmlns_is_false_positive() {
        assert!(post_match_filter(
            "sec-hardcoded-url",
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">"#
        ));
    }

    #[test]
    fn url_xlink_href_is_false_positive() {
        assert!(post_match_filter(
            "sec-hardcoded-url",
            r#"<use xlink:href="http://www.w3.org/1999/xlink">"#
        ));
    }

    #[test]
    fn url_docker_hostname_no_dots_is_false_positive() {
        assert!(post_match_filter("sec-hardcoded-url", "http://uteke:8767"));
        assert!(post_match_filter("sec-hardcoded-url", "http://redis:6379"));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "http://postgres-db:5432"
        ));
    }

    #[test]
    fn url_docker_hostname_with_dots_is_not_suppressed() {
        assert!(!post_match_filter(
            "sec-hardcoded-url",
            "http://shop.example-corp.com:8080"
        ));
        assert!(!post_match_filter(
            "sec-hardcoded-url",
            "http://api.staging.internal:3000"
        ));
    }

    #[test]
    fn url_in_comment_is_false_positive() {
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "// Default: http://example.com:8080"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "# Server URL: http://127.0.0.1:8767"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "<!-- See http://www.w3.org/TR/ -->"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "/// Uses http://localhost for development"
        ));
    }

    #[test]
    fn url_in_docstring_is_false_positive() {
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "    \"\"\"...default: http://127.0.0.1:8767...\"\"\""
        ));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "    '''UTEKE_SERVER_URL — http://uteke:8767'''"
        ));
    }

    #[test]
    fn url_public_domain_is_real_finding() {
        assert!(!post_match_filter(
            "sec-hardcoded-url",
            "fetch('http://api.example-corp.com/data')"
        ));
        assert!(!post_match_filter(
            "sec-hardcoded-url",
            "let url = 'http://evil.com/steal'"
        ));
    }

    /// #910: one local URL hid every other URL of the line.
    #[test]
    fn url_next_to_a_local_one_is_reported() {
        for line in [
            r#"let urls = ["http://localhost:3000", "http://api.shop.com/pay"];"#,
            r#"let urls = ["http://redis:6379", "http://api.shop.com"];"#,
            r#"let urls = ["http://example.com", "http://api.shop.com"];"#,
            "fetch('http://localhost.evil.com/x')",
            "fetch('http://127.0.0.1.evil.com/x')",
            "fetch('http://localhost@evil.com/x')",
            "fetch('http://example.com.evil.io/x')",
            "fetch('http://myexample.com/x')",
        ] {
            assert!(!post_match_filter("sec-hardcoded-url", line), "{line}");
        }
    }

    /// #910: nobody can own these domains (RFC 2606).
    #[test]
    fn url_of_a_reserved_domain_is_not_reported() {
        for line in [
            "terms = 'http://example.com/terms/'",
            "For example, in `http://example.com/items`, the path is `/items`.",
            "{ $ref: 'http://example.com#/properties/hello' }",
            "url = \"http://API.Example.org:8080/x?y=1\"",
            "<a href=\"http://domain.invalid/\">you</a>",
            "let urls = ['http://localhost:3000', 'http://a.test', 'http://app.localhost'];",
            "let urls = ['http://localhost:3000', `http://${host}/`];",
        ] {
            assert!(post_match_filter("sec-hardcoded-url", line), "{line}");
        }
    }

    #[test]
    fn url_loopback_still_suppressed() {
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "http://localhost:3000"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "http://127.0.0.1:5432"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-url",
            "http://0.0.0.0:8080"
        ));
    }

    #[test]
    fn unknown_rule_id_never_suppressed() {
        assert!(!post_match_filter("some-other-rule", "http://evil.com"));
    }

    // ─── crypto/hardcoded-secret false positive tests (issue #357) ───

    #[test]
    fn secret_empty_string_is_false_positive() {
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "let formAppSecret = $state('');"
        ));
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "let password = '';"
        ));
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "let api_key = \"\";"
        ));
    }

    #[test]
    fn secret_svelte_state_is_false_positive() {
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "let formPassword = $state('default12345678');"
        ));
    }

    #[test]
    fn secret_bind_is_false_positive() {
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "<input bind:value={formSecret} />"
        ));
    }

    #[test]
    fn secret_variable_reference_is_false_positive() {
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "...(formAppSecret && { app_secret: formAppSecret })"
        ));
    }

    #[test]
    fn secret_actual_hardcoded_is_real_finding() {
        assert!(!post_match_filter(
            "crypto/hardcoded-secret",
            "let password = supersecret12345"
        ));
        assert!(!post_match_filter(
            "crypto/hardcoded-secret",
            "const API_KEY = \"***\""
        ));
    }

    // ─── #603: trailing comments / quoted colons must not hide real secrets ───

    #[test]
    fn secret_with_trailing_comment_containing_colon_is_real_finding() {
        for l in [
            "const api_password = \"hunter2hunter2xx\"; // note: fix later",
            "password = \"hunter2hunter2xx\"  # TODO: rotate",
            "const password = \"hunter2hunter2xx\"; // cora-ignore: crypto/hardcoded-secret",
            "password = \"hunter2hunter2xx\" /* see: docs */",
        ] {
            assert!(!post_match_filter("crypto/hardcoded-secret", l), "{l}");
        }
    }

    #[test]
    fn secret_with_colon_inside_string_is_real_finding() {
        assert!(!post_match_filter(
            "crypto/hardcoded-secret",
            "const password = \"user:hunter2hunter2\";"
        ));
    }

    #[test]
    fn object_shorthand_with_trailing_comment_is_still_false_positive() {
        assert!(post_match_filter(
            "crypto/hardcoded-secret",
            "{ app_secret: formAppSecret } // note: from the form"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-secret",
            "{ app_secret: formAppSecret }"
        ));
    }

    #[test]
    fn comment_stripping_ignores_markers_inside_strings() {
        assert_eq!(
            strip_trailing_comment("a = \"x // y\"; // c"),
            "a = \"x // y\"; "
        );
        assert_eq!(
            strip_trailing_comment("url = 'http://x#y'"),
            "url = 'http://x#y'"
        );
        assert_eq!(strip_trailing_comment("x # c"), "x ");
    }

    // ─── #607: typed declarations with a literal are real secrets ───

    #[test]
    fn typed_declaration_with_literal_is_real_finding() {
        for l in [
            "const password: string = \"hunter2hunter2xx\";",
            "password: str = \"hunter2hunter2xx\"",
            "let password: &str = \"hunter2hunter2xx\";",
            "private val apiSecret: String = \"hunter2hunter2xx\"",
            "const password: string = 'hunter2hunter2xx'; // note: ok",
        ] {
            assert!(!post_match_filter("crypto/hardcoded-secret", l), "{l}");
            assert!(!post_match_filter("sec-hardcoded-secret", l), "{l}");
        }
    }

    #[test]
    fn shorthand_without_literal_stays_false_positive() {
        for l in [
            "{ app_secret: formAppSecret }",
            "...(formAppSecret && { app_secret: formAppSecret })",
            "{ password: input.password, secret: cfg.secret }",
        ] {
            assert!(post_match_filter("crypto/hardcoded-secret", l), "{l}");
        }
    }

    // ─── sec-hardcoded-secret (builtin rule ID) false positive tests ───

    #[test]
    fn builtin_rule_id_secret_empty_string_is_false_positive() {
        assert!(post_match_filter(
            "sec-hardcoded-secret",
            "let formAppSecret = $state('');"
        ));
        assert!(post_match_filter(
            "sec-hardcoded-secret",
            "let password = '';"
        ));
    }

    #[test]
    fn builtin_rule_id_secret_svelte_state_is_false_positive() {
        assert!(post_match_filter(
            "sec-hardcoded-secret",
            "let formPassword = $state('default12345678');"
        ));
    }

    #[test]
    fn builtin_rule_id_secret_actual_hardcoded_is_real_finding() {
        assert!(!post_match_filter(
            "sec-hardcoded-secret",
            "let password = supersecret12345"
        ));
    }

    // ─── config/cors-wildcard false positive tests (issue #483) ───

    #[test]
    fn cors_negation_no_wildcard_is_false_positive() {
        assert!(post_match_filter(
            "config/cors-wildcard",
            "// No wildcard — only explicit origins"
        ));
    }

    #[test]
    fn cors_negation_no_catch_all_is_false_positive() {
        assert!(post_match_filter(
            "config/cors-wildcard",
            "// No catch-all origin pattern is permitted"
        ));
    }

    #[test]
    fn cors_negation_do_not_use_wildcard_is_false_positive() {
        assert!(post_match_filter(
            "config/cors-wildcard",
            "# Do not use * in production"
        ));
    }

    #[test]
    fn cors_env_var_name_is_false_positive() {
        // env::var() read pattern — should be suppressed
        assert!(post_match_filter(
            "config/cors-wildcard",
            "let val = env::var(\"TITEN_CORS_ORIGINS\").unwrap();"
        ));
        assert!(post_match_filter(
            "config/cors-wildcard",
            "let val = getenv(\"CORS_ALLOWED_ORIGINS\");"
        ));
        assert!(post_match_filter(
            "config/cors-wildcard",
            "os.environ.get(\"CORS_ORIGINS\")"
        ));
    }

    #[test]
    fn cors_config_assignment_is_not_false_positive() {
        // Issue #488: bare CORS_CONFIG = "*" is a REAL finding, not env var read
        assert!(!post_match_filter(
            "config/cors-wildcard",
            "CORS_CONFIG = \"*\""
        ));
        assert!(!post_match_filter(
            "config/cors-wildcard",
            "cors_origins = \"*\""
        ));
    }

    #[test]
    fn cors_mixed_comment_code_not_suppressed() {
        // Issue #488: code after a comment should NOT be suppressed by negation
        assert!(!post_match_filter(
            "config/cors-wildcard",
            "// no wildcard for now, but origin = \"*\""
        ));
        assert!(!post_match_filter(
            "config/cors-wildcard",
            "# except for wildcard endpoints: cors = \"*\""
        ));
    }

    #[test]
    fn cors_actual_wildcard_is_not_false_positive() {
        assert!(!post_match_filter(
            "config/cors-wildcard",
            "Access-Control-Allow-Origin: *"
        ));
        assert!(!post_match_filter(
            "config/cors-wildcard",
            "let origin = \"*\";"
        ));
    }

    #[test]
    fn cors_unrelated_rule_not_affected() {
        assert!(!post_match_filter(
            "crypto/hardcoded-secret",
            "No wildcard in this line"
        ));
    }

    // ─── #625, #628, #629, #630: the LLM cross-check agrees with the scanners ───

    #[test]
    fn llm_cross_check_keeps_embedded_literals() {
        for (line, path) in [
            (
                r#"String password = new String("hunter2hunter2xx");"#,
                "A.java",
            ),
            (
                r#"password = os.getenv("DB_PASSWORD", "hunter2hunter2xx")"#,
                "a.py",
            ),
            (
                r#"const password = process.env.X || "hunter2hunter2xx";"#,
                "a.js",
            ),
            ("DB_PASSWORD=${DB_PASSWORD:-hunter2hunter2xx}", "a.sh"),
            ("{ password: hunter2hunter2 }", "a.yaml"),
        ] {
            assert!(has_secret_literal(line, path), "{line}");
        }
        for (line, path) in [
            (r#"password = os.getenv("DB_PASSWORD")"#, "a.py"),
            (r#"password = os.getenv("DB_PASSWORD", "")"#, "a.py"),
            ("DB_PASSWORD=${DB_PASSWORD:-}", "a.sh"),
            ("secret: Secret1Type", "a.ts"),
        ] {
            assert!(!has_secret_literal(line, path), "{line}");
        }
    }

    // ─── #661: `name: value` entries in code that are not secret literals ───

    fn secret_fp(line: &str, path: &str) -> bool {
        post_match_filter_for_path("crypto/hardcoded-secret", line, path)
            && post_match_filter_for_path("sec-hardcoded-secret", line, path)
    }

    #[test]
    fn colon_entries_with_non_literal_values_are_not_secrets() {
        for (line, path) in [
            (
                r#"webhook_secret: env::var("POLAR_WEBHOOK_SECRET")"#,
                "config.rs",
            ),
            (
                "access_token: env::var(\"POLAR_ACCESS_TOKEN\")",
                "config.rs",
            ),
            (
                "refresh_token: typeof b.refresh_token === 'string' ? b.refresh_token : prev?.refresh_token,",
                "oidc.ts",
            ),
            (
                "fn with_auth(token: Option<&'static str>) -> Self {",
                "mod.rs",
            ),
            ("admin_token: Option<&'static str>,", "mod.rs"),
            (
                "api_key: pick(\"UTEKE_EMBED_FALLBACK_API_KEY\", self.api_key),",
                "lib.rs",
            ),
            ("\"RS_CLIENT_SECRET\": rs[\"clientSecret\"],", "gh_setup.py"),
            (
                "json_body={\"email\": ADMIN, \"password\": ACCOUNT_PW})",
                "lib.py",
            ),
            (
                "let ent = {\"clientSecret\": j[\"clientSecret\"]}",
                "gh_setup.py",
            ),
        ] {
            assert!(secret_fp(line, path), "should be suppressed: {line}");
        }
    }

    #[test]
    fn format_placeholders_are_not_secret_values() {
        for line in [
            "api_key = \"{}\"",
            "api_key = \"{key}\"",
            "token = \"%s\"",
            "password = \"{0}\"",
            "api_key: \"{}\",",
        ] {
            assert!(
                secret_fp(line, "onboard.rs"),
                "should be suppressed: {line}"
            );
        }
    }

    #[test]
    fn real_secret_literals_in_colon_entries_are_still_flagged() {
        for (line, path) in [
            ("password: \"hunter2hunter2\",", "config.ts"),
            ("api_key: 'sk_live_abcdefghijkl',", "client.js"),
            ("const cfg = { token: \"ghp_abcdefghijklmnop\" };", "a.ts"),
            ("password = \"hunter2hunter2\"", "app.py"),
            ("let token: &str = \"abcdefgh12345678\";", "main.rs"),
            ("api_key: \"k\".into(),", "lib.rs"), // short literal: left to test-code awareness (#663)
        ] {
            assert!(
                !post_match_filter_for_path("crypto/hardcoded-secret", line, path),
                "must stay flagged: {line}"
            );
        }
    }

    #[test]
    fn rust_path_segments_named_like_secrets_are_not_entries() {
        // `Token::secret: ...` style paths and `:=` are not `name: value` entries.
        assert!(!colon_value_is_not_a_literal(
            "let s = a::token::new();",
            "x.rs"
        ));
        assert!(!colon_value_is_not_a_literal(
            "token := \"abcdefgh12345678\"",
            "main.go"
        ));
    }

    #[test]
    fn config_style_files_keep_their_own_judgement() {
        // YAML: an unquoted value after the colon is still judged by the
        // plain-scalar rule, not waved through by the code-only rule.
        assert!(!colon_value_is_not_a_literal(
            "password: hunter2hunter2",
            "app.yaml"
        ));
    }

    #[test]
    fn a_harmless_first_entry_does_not_hide_a_later_real_secret() {
        for (line, path) in [
            (
                "const c = { token: ident, password: \"hunter2hunter2\" };",
                "a.ts",
            ),
            (
                "Cfg { user: name, api_key: \"sk_live_abcdefghijkl\" }",
                "a.rs",
            ),
        ] {
            assert!(
                !post_match_filter_for_path("crypto/hardcoded-secret", line, path),
                "must stay flagged: {line}"
            );
        }
    }

    #[test]
    fn env_reads_with_a_literal_fallback_stay_flagged_in_colon_entries() {
        let line = "webhook_secret: env::var(\"X\").unwrap_or(\"hunter2hunter2\".into()),";
        assert!(!post_match_filter_for_path(
            "crypto/hardcoded-secret",
            line,
            "config.rs"
        ));
    }

    #[test]
    fn braced_values_with_digits_are_not_placeholders() {
        assert!(!is_format_placeholder("{hunter2hunter2}"));
        assert!(!is_format_placeholder("{Passw0rd!}"));
        for ok in ["{}", "{0}", "{name}", "{api_key}", "{:?}", "{0:>8}", "%s"] {
            assert!(is_format_placeholder(ok), "{ok}");
        }
        assert!(!post_match_filter_for_path(
            "crypto/hardcoded-secret",
            "password = \"{hunter2hunter2}\"",
            "app.py"
        ));
    }

    // ─── #662: SQL rules flag prose and identifier interpolation ───

    fn sql_fp(line: &str) -> bool {
        post_match_filter_for_path("injection/sql-concat", line, "x.rs")
            && post_match_filter_for_path("sec-sql-concat", line, "x.rs")
    }

    #[test]
    fn prose_with_a_sql_word_is_not_sql() {
        for line in [
            r#".map_err(|e| format!("Insert failed: {e}"))?;"#,
            r#"text: format!("Deleted tag '{}' ({} memories updated)", tag, count),"#,
            r#"let msg = format!("Update available: {version}");"#,
            r#"format!("Select an option from the list")"#,
        ] {
            assert!(sql_fp(line), "prose must be suppressed: {line}");
        }
    }

    #[test]
    fn identifier_and_fragment_interpolation_is_not_value_injection() {
        for line in [
            r#"self.conn.prepare(&format!("SELECT * FROM {table} LIMIT 0"))"#,
            r#"let sql = format!("UPDATE documents SET {set_sql} WHERE id = ?{param_idx}");"#,
            r#"let update_sql = format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2");"#,
            r#"let sql = format!("SELECT id, {column} FROM {table} WHERE {column} IS NOT NULL");"#,
            r#"format!("DELETE FROM {table} WHERE id = ?1")"#,
        ] {
            assert!(
                sql_fp(line),
                "identifier-only SQL must be suppressed: {line}"
            );
        }
    }

    #[test]
    fn spliced_values_are_still_injection() {
        for line in [
            r#"let q = format!("SELECT * FROM users WHERE name = '{}'", name);"#,
            r#"let q = format!("DELETE FROM t WHERE id = {id}");"#,
            r#"cursor.execute(f"SELECT * FROM t WHERE x = '{x}'")"#,
            "db.query(`SELECT * FROM t WHERE id = ${id}`)",
            r#"let q = "SELECT * FROM t WHERE id = " + id;"#,
            r#"format!("INSERT INTO t (a) VALUES ('{}', {})", a, b)"#,
            r#"format!("SELECT * FROM t WHERE name LIKE '%{term}%'")"#,
            r#"format!("SELECT * FROM t WHERE id IN ({ids})")"#,
        ] {
            assert!(
                !post_match_filter_for_path("injection/sql-concat", line, "x.rs"),
                "must stay flagged: {line}"
            );
        }
    }

    #[test]
    fn query_append_concatenation_stays_flagged() {
        let line = r#"query += " AND name = '" + name + "'""#;
        assert!(!post_match_filter_for_path("sec-sql-concat", line, "a.py"));
    }

    #[test]
    fn every_module_of_a_binary_only_package_is_program_code() {
        let d = tempfile::tempdir().unwrap();
        let w = |rel: &str| {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        };
        w("crates/cli/src/main.rs");
        w("crates/cli/src/commands/review.rs");
        w("crates/core/src/lib.rs");
        w("crates/core/src/engine.rs");
        w("crates/both/src/main.rs");
        w("crates/both/src/lib.rs");
        w("crates/both/src/util.rs");
        w("src/main.rs");
        w("src/cmd.rs");
        let b = d.path();
        assert!(is_in_binary_only_package(
            b,
            "crates/cli/src/commands/review.rs"
        ));
        assert!(
            is_in_binary_only_package(b, "src/cmd.rs"),
            "package at the root"
        );
        assert!(
            !is_in_binary_only_package(b, "crates/core/src/engine.rs"),
            "library"
        );
        assert!(
            !is_in_binary_only_package(b, "crates/both/src/util.rs"),
            "lib + bin keeps the rule"
        );
        assert!(
            !is_in_binary_only_package(b, "crates/unknown/src/a.rs"),
            "no package files"
        );
        assert!(
            !is_in_binary_only_package(b, "docs/readme.md"),
            "outside src/"
        );
    }

    // ─── #719: license texts are not insecure URLs ───

    #[test]
    fn license_and_notice_files_are_recognised() {
        for p in [
            "LICENSE",
            "crates/x/LICENSE",
            "LICENSE.md",
            "license.txt",
            "LICENSE-APACHE",
            "LICENSE-MIT",
            "COPYING",
            "COPYING.LESSER",
            "NOTICE",
            "NOTICE.txt",
            "UNLICENSE",
            "vendor/foo/Foo.LICENSE",
            "LICENSES/Apache-2.0.txt",
            "third_party/LICENSES/MIT.txt",
        ] {
            assert!(is_license_text(p), "{p}");
        }
    }

    #[test]
    fn other_files_are_not_license_texts() {
        for p in [
            "src/license_check.rs",
            "LICENSE-checker.rs",
            "src/main.rs",
            "docs/licensing.md",
            "NOTICE_board.py",
            "README.md",
            "",
        ] {
            assert!(!is_license_text(p), "{p}");
        }
    }

    #[test]
    fn the_apache_urls_are_not_flagged_in_a_license_but_are_in_code() {
        let line = "   http://www.apache.org/licenses/LICENSE-2.0";
        assert!(post_match_filter_for_path(
            "sec-hardcoded-url",
            line,
            "crates/x/LICENSE"
        ));
        assert!(post_match_filter_for_path(
            "sec-hardcoded-url",
            line,
            "LICENSES/Apache-2.0.txt"
        ));
        // The same line in code is still reported.
        let call = "let u = \"http://www.apache.org/licenses/LICENSE-2.0\";";
        assert!(!post_match_filter_for_path(
            "sec-hardcoded-url",
            call,
            "src/net.rs"
        ));
        // Only the url rule is affected.
        assert!(!post_match_filter_for_path(
            "sec-sql-concat",
            "let q = format!(\"SELECT * FROM t WHERE id = {}\", id);",
            "LICENSE"
        ));
    }

    /// #900: a literal pattern has no runtime input that could fail.
    #[test]
    fn unwrap_of_a_literal_regex_is_not_flagged() {
        for line in [
            r#"static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("a+").unwrap());"#,
            r##"    LazyLock::new(|| Regex::new(r#"^\s*"(\w+)""#).unwrap());"##,
            r#"let re = regex::bytes::Regex::new(r"(\d)\\").unwrap();"#,
        ] {
            assert!(post_match_filter("bug-unwrap", line), "{line}");
        }
        for line in [
            "let re = Regex::new(&pattern).unwrap();",
            r#"let re = Regex::new(&format!("{p}+")).unwrap();"#,
            r#"let m = Regex::new("a+").unwrap().find(s).unwrap();"#,
            r#"let (a, b) = (Regex::new("a+").unwrap(), x.unwrap());"#,
            r#"let re = MyRegex::new("a+").unwrap();"#,
            r#"let re = Regex::new("a" + b).unwrap();"#,
        ] {
            assert!(!post_match_filter("bug-unwrap", line), "{line}");
        }
    }
}
