---
name: prefer-cora-search
description: Search code with cora instead of raw grep or reading whole files — cora grep / cora.content_search for raw text, cora explore / cora.brain_search / cora.search_symbols for symbols and meaning. Use whenever you are about to shell out to grep, or skim large files to find where something lives.
---

# Prefer cora search

cora indexes the project. Searching through cora is cheaper and more precise
than `grep -r` over the tree or opening files to skim them. Search before you
read; read only the hits.

## Raw text (grep-style)

- CLI: `cora grep 'pattern'` — prints rg-compatible `file:line:text` hits.
  - `--regex` interpret the pattern as a regular expression (literal by default)
  - `-i` / `--ignore-case` match case-insensitively
  - `--glob '*.rs'` only search files matching the glob (repeatable)
  - `--max-results` stop after N matches (default 200)
  - Exit 0 with matches, 1 when nothing matches (grep convention — treat 1 as
    "no hits", not a crash)
- MCP tool: `cora.content_search` with `pattern` (required), `is_regex`,
  `glob`, `limit` (default 50, cap 500) and `case_sensitive` (default false);
  returns `{file, line, text}` rows.

Use it for literal strings, config keys, SQL fragments, TODOs — anything that
is not a symbol name. The walk respects .gitignore and skips `target/`,
`node_modules/`, lockfiles, minified and non-UTF-8 files.

## Symbols and meaning

- `cora.search_symbols` (MCP) when you already know the symbol name.
- `cora explore <query>` (CLI; `--kind`, `--file`, `--language` filters) to
  browse the symbol index.
- `cora.brain_search` (MCP) to ask in words — "where do we retry a failed
  request". Fuses keyword search, a code embedding model and graph proximity
  into one ranking.
- Before changing a function: `cora.find_callers` and `cora.find_impact` (what
  breaks). To choose the tests to run: `cora.find_affected_tests`. For unused
  code: `cora.dead_code`.

If a tool reports there is no index, run `cora index` in the project root
first, then search again.
