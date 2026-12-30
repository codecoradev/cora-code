---
title: Roadmap
---

# Roadmap

Demand-gated — we build what people actually need. Track progress on [GitHub Issues](https://github.com/codecoradev/cora-code/issues).

## v0.1.5 — Initial Release

- [#90](https://github.com/codecoradev/cora-code/issues/90) Basic diff review with OpenAI — ✓ Done
- [#89](https://github.com/codecoradev/cora-code/issues/89) JSON response repair & unicode handling — ✓ Done
- [#90](https://github.com/codecoradev/cora-code/issues/90) CLI interface with review command — ✓ Done

## v0.1.6 — Custom Prompts & Path Injection

- [#95](https://github.com/codecoradev/cora-code/issues/95) Enhanced default system prompts — ✓ Done
- [#94](https://github.com/codecoradev/cora-code/issues/94) Custom system prompt via .cora.yaml config — ✓ Done
- [#93](https://github.com/codecoradev/cora-code/issues/93) Inject valid file paths into system prompt — ✓ Done
- [#92](https://github.com/codecoradev/cora-code/issues/92) JSON object response format (opt-in) — ✓ Done

## v0.1.7 — Deterministic & Reliable

- [#98](https://github.com/codecoradev/cora-code/issues/98) Deterministic reviews — temperature=0 — ✓ Done
- [#97](https://github.com/codecoradev/cora-code/issues/97) Non-deterministic output bug fix — ✓ Done
- [#99](https://github.com/codecoradev/cora-code/issues/99) HTTP timeout + connection pooling — ✓ Done
- [#100](https://github.com/codecoradev/cora-code/issues/100) Diff-hash caching for repeat reviews — ✓ Done
- [#101](https://github.com/codecoradev/cora-code/issues/101) Configurable max_tokens — ✓ Done

## v0.2.0 — Multi-Provider & SARIF

- [#106](https://github.com/codecoradev/cora-code/issues/106) BYOK — Anthropic, Groq, Ollama support — ✓ Done
- [#106](https://github.com/codecoradev/cora-code/issues/106) SARIF output format — ✓ Done
- [#106](https://github.com/codecoradev/cora-code/issues/106) Branch review mode — ✓ Done
- [#106](https://github.com/codecoradev/cora-code/issues/106) Output footer watermark — ✓ Done

## v0.3 — Progress & CI Hardening

- [#140](https://github.com/codecoradev/cora-code/issues/140) Static analysis context injection (reduce false positives) — ✓ Done
- [#108](https://github.com/codecoradev/cora-code/issues/108) --progress flag for machine-readable output — ✓ Done
- [#102](https://github.com/codecoradev/cora-code/issues/102) Composite action crash fix (KeyError) — ✓ Done
- [#88](https://github.com/codecoradev/cora-code/issues/88) Config validate command — ✓ Done

## v0.4 — Deterministic Engine Pipeline

- [#116](https://github.com/codecoradev/cora-code/issues/116) Deterministic rule engine — 12 built-in rules — ✓ Done
- [#115](https://github.com/codecoradev/cora-code/issues/115) File bundling — the grouping engine was written but never wired into review; removed in #792 (large diffs are chunked by a character budget instead, #733) — ✗ Removed
- [#114](https://github.com/codecoradev/cora-code/issues/114) AST-based cross-file dependency extraction — ✓ Done
- [#159](https://github.com/codecoradev/cora-code/issues/159) Hunk header regex panic fix + 5MB diff support — ✓ Done

## v0.4.5 — Config Architecture

- [#209](https://github.com/codecoradev/cora-code/issues/209) Config redesign — auth.toml for secrets, config.yaml for settings — ✓ Done
- [#203](https://github.com/codecoradev/cora-code/issues/203) Auth login auto-detect provider env vars — ✓ Done
- [#189](https://github.com/codecoradev/cora-code/issues/189) `cora config show` effective resolved config — ✓ Done
- [#182](https://github.com/codecoradev/cora-code/issues/182) Env var override visibility — ✓ Done
- [#185](https://github.com/codecoradev/cora-code/issues/185) Deterministic rules exclude `rules/` — ✓ Done
- [#186](https://github.com/codecoradev/cora-code/issues/186) Truncated JSON repair tests — ✓ Done

## v0.4.6 — Polish & Docs

- [#162](https://github.com/codecoradev/cora-code/issues/162) README overhaul — market-facing copy — ✓ Done
- [#204](https://github.com/codecoradev/cora-code/issues/204) Deterministic secrets pre-scan — ✓ Done
- [#195](https://github.com/codecoradev/cora-code/issues/195) Diff parser hardening Phase 1 — ✓ Done

## v0.5 — Agent & Quality

- [#205](https://github.com/codecoradev/cora-code/issues/205) Quality gate — CI pass/fail thresholds — ✓ Done
- [#234](https://github.com/codecoradev/cora-code/issues/234) Static security scanner — 11 patterns — ✓ Done
- [#233](https://github.com/codecoradev/cora-code/issues/233) Language-specific analyzers (Dart, Svelte, TS, Go, Rust, Python) — ✓ Done
- [#207](https://github.com/codecoradev/cora-code/issues/207) MCP server — expose rules to AI agents — ✓ Done
- [#238](https://github.com/codecoradev/cora-code/issues/238) Quality profiles bug fix — path resolution, fail-fast, dedup — ✓ Done
- [#188](https://github.com/codecoradev/cora-code/issues/188) Auto-chunking for large diffs — ✓ Done
- [#206](https://github.com/codecoradev/cora-code/issues/206) Tech debt metrics — review history — ✓ Done
- [#232](https://github.com/codecoradev/cora-code/issues/232) Uteke memory integration — recall + learn — ✓ Done
- [#262](https://github.com/codecoradev/cora-code/issues/262) `cora commit` — review + auto commit message + quality gate — ✓ Done

## v0.6 — Code Intelligence

The foundation layer for structural code understanding — persistent symbol index, semantic search, and deep Uteke integration.

- [#264](https://github.com/codecoradev/cora-code/issues/264) `cora index` — Symbol index & SQLite persistence — ✓ Done
- [#265](https://github.com/codecoradev/cora-code/issues/265) `cora explore` — Structural + semantic code search — ✓ Done
- [#235](https://github.com/codecoradev/cora-code/issues/235) Cora + Uteke cross-product integration bundle — ✓ Done
- [#284](https://github.com/codecoradev/cora-code/issues/284) MCP Phase 1 — Code Intelligence tools (5 tools) — ✓ Done
- [#285](https://github.com/codecoradev/cora-code/issues/285) MCP Phase 2 — Review + Debt tools (2 tools) — ✓ Done
- [#286](https://github.com/codecoradev/cora-code/issues/286) MCP Phase 3 — Context enrichment tools (2 tools) — ✓ Done

### Also in v0.6

- [#47](https://github.com/codecoradev/cora-code/issues/47) GitHub Marketplace action — ✓ Done
- [#196](https://github.com/codecoradev/cora-code/issues/196) VitePress docs site — ✓ Done
- [#161](https://github.com/codecoradev/cora-code/issues/161) `cora gain` — local stats + viral sharing — ✓ Done
- [#160](https://github.com/codecoradev/cora-code/issues/160) Landing page redesign — ✓ Done

## v0.7 — Multi-Language & Code Graph

Query layer built on top of the v0.6 index — call graph traversal, test impact analysis, broader language support, and real-time sync.

- [#266](https://github.com/codecoradev/cora-code/issues/266) `cora callers` / `cora impact` — Call graph query commands — ✓ Done
- [#267](https://github.com/codecoradev/cora-code/issues/267) `cora affected` — Find tests affected by changes — ✓ Done
- [#268](https://github.com/codecoradev/cora-code/issues/268) Language expansion — 6 → 15+ language support — ✓ Done
- [#269](https://github.com/codecoradev/cora-code/issues/269) Auto-sync file watcher daemon — ✓ Done

## v0.8 — Brain Mode & Tree-sitter Expansion

Hybrid semantic search and deep language support via AST parsing.

- [Phase 1](https://github.com/codecoradev/cora-code/pull/354) — Static token embedding engine (256d) — ✓ Done
- [Phase 2](https://github.com/codecoradev/cora-code/pull/356) — Tree-sitter AST + schema v3 edges table — ✓ Done
- [Phase 2C](https://github.com/codecoradev/cora-code/pull/358) — `cora trace` + `cora arch` — ✓ Done
- [Phase 3](https://github.com/codecoradev/cora-code/pull/362) — Brain Mode hybrid search (usearch + RRF) — ✓ Done
- [#374](https://github.com/codecoradev/cora-code/pull/374) Dart symbol indexing — ✓ Done
- [#375](https://github.com/codecoradev/cora-code/pull/375) Svelte symbol indexing (regex) → [#384](https://github.com/codecoradev/cora-code/pull/384) upgraded to AST — ✓ Done
- [#376](https://github.com/codecoradev/cora-code/pull/376) Tree-sitter expansion: 4 → 12 languages (Java, C, C++, C#, Ruby, PHP, Scala, JS) — ✓ Done
- [#338](https://github.com/codecoradev/cora-code/pull/338) Renamed `cora-cli` → `cora-code` — ✓ Done
- [#369](https://github.com/codecoradev/cora-code/pull/369) Security scanner false positive suppression — ✓ Done
- [#355](https://github.com/codecoradev/cora-code/pull/355) Global index database (`~/.codecora/cora-code/graph.db`) — ✓ Done

## v0.9 — Findings SoT & Performance

Unified data layer and massive performance improvements.

- [#396](https://github.com/codecoradev/cora-code/issues/396) DB migration v5 — `reviews`, `findings`, `finding_events` tables — ✓ Done
- [#397](https://github.com/codecoradev/cora-code/issues/397) Persist review findings to `cora.db` — ✓ Done
- [#398](https://github.com/codecoradev/cora-code/issues/398) Persist scan findings to `cora.db` — ✓ Done
- [#399](https://github.com/codecoradev/cora-code/issues/399) Auto-resolve stale findings — ✓ Done
- [#400](https://github.com/codecoradev/cora-code/issues/400) `cora findings` CLI command — ✓ Done
- [#395](https://github.com/codecoradev/cora-code/issues/395) Rename `graph.db` → `cora.db` — ✓ Done
- [#404](https://github.com/codecoradev/cora-code/issues/404) Batch transaction for index_project — ✓ Done
- [#405](https://github.com/codecoradev/cora-code/issues/405) Batch INSERT multi-row VALUES — ✓ Done
- [#406](https://github.com/codecoradev/cora-code/issues/406) SQLite PRAGMA tuning — ✓ Done
- [#407](https://github.com/codecoradev/cora-code/issues/407) Cache vector index in memory — ✓ Done
- [#408](https://github.com/codecoradev/cora-code/issues/408) Incremental index via mtime:size — ✓ Done
- [#409](https://github.com/codecoradev/cora-code/issues/409) Rayon parallel file processing — ✓ Done
- [#410](https://github.com/codecoradev/cora-code/issues/410) Batch symbol lookup in RRF — ✓ Done
- [#422](https://github.com/codecoradev/cora-code/pull/422) Rayon parallel embedding — ✓ Done

## v0.10 — Governance & Hardening

Open-source governance and project-level hardening.

- [CONTRIBUTING.md](https://github.com/codecoradev/cora-code/blob/main/CONTRIBUTING.md) Contribution guide — ✓ Done
- [CODE_OF_CONDUCT.md](https://github.com/codecoradev/cora-code/blob/main/CODE_OF_CONDUCT.md) Code of Conduct — ✓ Done
- [SECURITY.md](https://github.com/codecoradev/cora-code/blob/main/SECURITY.md) Security policy — ✓ Done
- PR template, issue templates (bug report + feature request) — ✓ Done
- Branch naming + conventional commits CI checks — ✓ Done

## v0.11 — Review Intelligence

Index-powered review pipeline — deterministic findings wired into every review.

- Unused import detection via symbol graph — ✓ Done
- Dead code detection in changed files during review — ✓ Done
- Breaking change detection (removed public symbols) — ✓ Done
- HTTP route extraction (Axum, Actix, Express, Go net/http) as `EdgeKind::Route` — ✓ Done
- Brain enrichment Tier 1 — caller resolution, impact analysis, affected tests in review prompt — ✓ Done
- `index_skip_files` config for bundler/entry-point false positive suppression — ✓ Done

## v0.12 — Search Quality & Accuracy

Fixes for FTS5 search and dead-code false positives.

- [#451](https://github.com/codecoradev/cora-code/issues/451) FTS5 camelCase search fix — `file` column + `split_camel_case()` — ✓ Done
- [#452](https://github.com/codecoradev/cora-code/issues/452) Dead-code false positives on framework entry points — `FRAMEWORK_ENTRY_PREFIXES` + `// cora: keep` suppression — ✓ Done
- [#453](https://github.com/codecoradev/cora-code/issues/453) Sticky skip files fix — `index_config_hash` invalidation — ✓ Done
- Schema v6 — FTS5 rebuild with `file` column, config hash tracking — ✓ Done

## v0.13 — Runtime Brain Mode

Runtime embedding backend selection — no recompilation needed to switch.

- `brain.embedding` config in `.cora.yaml` — ✓ Done (now `auto` | `off`; hashing and pretrained were removed in #751)
- `Backend` enum + `resolve_backend()` with `OnceLock` caching — ✓ Done
- Incremental per-symbol embedding via `embed_fingerprint` — ✓ Done
- `BrainConfig` + `BrainEmbeddingMode` in config schema — ✓ Done
- Schema v7 — `embed_fingerprint TEXT` column on `symbols` — ✓ Done

## v0.14 to v0.24

The highlights of each version. The [changelog](https://github.com/codecoradev/cora-code/blob/main/CHANGELOG.md) has every change.

- **v0.14** — Relicensed to Apache-2.0; dead-code skips the public API; prompts show the enclosing scope — ✓ Done
- **v0.15** — Quantized vector store for Brain Mode — ✓ Done
- **v0.16** — Inline suppression with `cora-ignore:`; a project config can no longer redirect the API key — ✓ Done
- **v0.17** — A `rule_id` on deterministic findings; suppression matches rule ids — ✓ Done
- **v0.18** — Signed release checksums, verified by `install.sh` and `cora upgrade` ([#591](https://github.com/codecoradev/cora-code/issues/591)) — ✓ Done
- **v0.19** — The calling agent as the reviewer ([#647](https://github.com/codecoradev/cora-code/issues/647)); review and scan without an API key ([#646](https://github.com/codecoradev/cora-code/issues/646)) — ✓ Done
- **v0.20** — Commit gate for agents ([#674](https://github.com/codecoradev/cora-code/issues/674)); rules scoped to paths ([#680](https://github.com/codecoradev/cora-code/issues/680)) — ✓ Done
- **v0.21** — A code embedding model inside the release binaries ([#746](https://github.com/codecoradev/cora-code/issues/746), [#761](https://github.com/codecoradev/cora-code/issues/761)); setup of Claude Code, Hermes, pi, omp and opencode ([#753](https://github.com/codecoradev/cora-code/issues/753)); large diffs reviewed in chunks ([#720](https://github.com/codecoradev/cora-code/issues/720)) — ✓ Done
- **v0.22** — `cora grep` ([#813](https://github.com/codecoradev/cora-code/issues/813)); MCP resources and skills ([#814](https://github.com/codecoradev/cora-code/issues/814)); ignore defaults per language ([#828](https://github.com/codecoradev/cora-code/issues/828)); parallel review and scan ([#811](https://github.com/codecoradev/cora-code/issues/811), [#846](https://github.com/codecoradev/cora-code/issues/846)) — ✓ Done
- **v0.23** — Internal split of `main.rs` and `ast.rs` ([#848](https://github.com/codecoradev/cora-code/issues/848)) — ✓ Done
- **v0.24** — Call graph for every language with AST support ([#878](https://github.com/codecoradev/cora-code/issues/878)); much faster code intelligence ([#888](https://github.com/codecoradev/cora-code/issues/888)); `cora brain` searches the code itself ([#880](https://github.com/codecoradev/cora-code/issues/880)); one dead-code check for all commands ([#893](https://github.com/codecoradev/cora-code/issues/893)) — ✓ Done

## On hold

Closed for now. Open an issue if you need one of these.

- [#117](https://github.com/codecoradev/cora-code/issues/117) Lightweight agent follow-up — 1 capped tool-call — deferred
- [#132](https://github.com/codecoradev/cora-code/issues/132) GitHub App backend in Rust (Axum) — on hold, the focus is the CLI
