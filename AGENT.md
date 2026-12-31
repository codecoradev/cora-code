# AGENT.md — AI-Assisted Development Onboarding

## Project Overview

**cora-code** is a Rust CLI for AI-powered code review and code intelligence.
Bring Your Own Keys (BYOK) — no managed API, no cloud service. Runs locally against
diffs, scans, or branches. Includes a built-in symbol index, call graph, and hybrid
semantic search engine (Brain Mode).

- **License:** Apache-2.0
- **Edition:** Rust 2024 (MSRV 1.89)
- **Repo:** `codecoradev/cora-code`
- **Default branch:** `develop`
- **Marketplace:** https://github.com/marketplace/actions/cora-ai-code-review
- **Website:** https://codecora.dev

## Build & Development Commands

```bash
cargo build              # Build (debug)
cargo build --release    # Build (release)
cargo test               # Run all tests (tree-sitter is a default feature)
cargo clippy --all-targets -- -D warnings  # Lint (CI also runs --no-default-features)
cargo fmt --all -- --check  # Format check
```

Always run `cargo fmt --all` before committing. CI runs all three checks.

## Code Structure (`src/`)

```
src/
├── main.rs              # Entry point, command dispatch
├── data_dir.rs          # Global data directory (~/.codecora/cora-code/)
├── error.rs             # CoraError
├── progress.rs          # NDJSON progress events (--progress)
├── commands/            # Subcommand handlers
│   ├── cli.rs           # Clap definitions of every command
│   ├── review.rs        # cora review (diff-based review)
│   ├── scan.rs          # cora scan (full-file scan)
│   ├── commit_cmd.rs    # cora commit (review + commit message + commit)
│   ├── debt.rs          # cora debt (tech debt report)
│   ├── findings.rs      # cora findings (stored review findings)
│   ├── index_cmd.rs     # cora index
│   ├── grep_cmd.rs      # cora grep (raw content search)
│   ├── query.rs         # cora query (graph query patterns)
│   ├── routes.rs        # cora routes (HTTP endpoints)
│   ├── watch.rs         # cora watch (reindex on file changes)
│   ├── serve.rs         # cora serve (MCP server with reindex)
│   ├── config_cmd.rs    # cora config (show/set/validate)
│   ├── auth.rs          # cora auth (API key management)
│   ├── hook_cmd.rs      # cora hook (pre-commit hook install/uninstall)
│   ├── hook_context.rs  # cora hook context|session (agent prompt hooks)
│   ├── install.rs       # cora install (set up coding agents)
│   ├── agents/          # One integration per agent, and the embedded skills
│   ├── init.rs          # cora init (project scaffolding)
│   ├── profile.rs       # cora profile (quality profiles)
│   ├── providers.rs     # cora providers (list providers)
│   ├── upload.rs        # cora upload-sarif
│   ├── upgrade.rs       # cora upgrade
│   └── completion.rs    # Shell completion generation
├── index/               # Code intelligence: symbol index, graph, vectors
│   ├── mod.rs           # Index engine (open DB, index_project, FTS5 search)
│   ├── schema.rs        # SQLite schema v13 + auto-migration
│   ├── session.rs       # Resolves config, skip patterns and backend for an index run
│   ├── queries.rs       # Queries shared by the CLI and the MCP server
│   ├── symbols.rs       # SymbolKind, SymbolQuery, SearchResult types
│   ├── extract.rs       # Symbol, call and import extraction per language
│   ├── ast.rs           # Tree-sitter extraction
│   ├── callee.rs        # What a call names, per grammar
│   ├── imports.rs       # What an import binds, and whether it is used
│   ├── graph.rs         # Call graph: callers, impact, affected, dead code
│   ├── dead_filters.rs  # Default exclusions of dead-code detection
│   ├── mentions.rs      # Names a project mentions outside their definition
│   ├── arch.rs          # Architecture overview
│   ├── text.rs          # Full-text index of symbol bodies and comments
│   ├── brain.rs         # Hybrid search: FTS5 (names, text) + vector KNN + graph BFS → RRF k=10
│   └── vector.rs        # One vecq file per project and model (<data dir>/vectors/)
├── embed/               # Embedding engine: the potion-code-16M-v2 code model only
│   ├── mod.rs           # Backend (Potion | Off), resolve, embed dispatch
│   ├── bundled.rs       # The model compiled into the binary (feature bundled-model)
│   ├── model_store.rs   # Pinned, SHA-256-verified one-time model download
│   └── potion.rs        # Model2Vec static model (model2vec-rs)
├── config/
│   ├── schema.rs        # Config structs & defaults
│   ├── loader.rs        # Config loading & priority chain
│   ├── markers.rs       # Language markers that gate ecosystem rules
│   └── providers.rs     # LLM provider definitions
├── engine/
│   ├── review.rs        # Review orchestration
│   ├── deterministic.rs # Every check of a review that needs no LLM
│   ├── judge.rs         # Seam between preparing a review and judging it
│   ├── reflect.rs       # Deterministic second look at each finding
│   ├── postprocess.rs   # Suppression, caps and merging, shared by review and scan
│   ├── finalize.rs      # Result tail: gate, storage, verdict
│   ├── commit_gate.rs   # Record that a staged diff was reviewed
│   ├── llm/             # Prompts, HTTP transport, JSON repair, findings
│   ├── context/         # Cross-file dependency context for prompts
│   ├── bundling/        # Deprecated config, kept so that old files load
│   ├── chunker.rs       # Auto-chunking large diffs
│   ├── enclosing.rs     # Enclosing-scope context for review prompts
│   ├── diff_parser.rs   # Diff → FileChunk parsing
│   ├── scanner.rs       # File collection for a scan
│   ├── scan_input.rs    # "The lines of a file", for diffs and whole files
│   ├── test_context.rs  # Which lines are test code
│   ├── rust_code.rs     # Lines of a Rust item, read from its brackets
│   ├── comment_context.rs   # Which lines are comments
│   ├── security_scanner.rs  # Static security pattern matching
│   ├── secrets_scanner.rs   # Secret/credential detection
│   ├── secret_patterns.rs   # High-confidence credential shapes
│   ├── index_bridge.rs  # Which project, and where its index is
│   ├── index_scanner.rs # Unused imports, dead code, breaking changes
│   ├── inline_suppress.rs   # cora-ignore: comments
│   ├── path_match.rs    # The one path-pattern matcher
│   ├── cache.rs         # Review cache
│   ├── profiles.rs      # Quality profiles (strict/balanced/lax)
│   ├── quality_gate.rs  # Quality gate thresholds + pass/fail
│   ├── debt_tracker.rs  # Tech debt metrics + trend tracking
│   ├── review_store.rs  # SQL of the review history
│   ├── language_analyzer.rs # Language-specific review guidance
│   ├── memory.rs        # Uteke memory integration (recall + learn)
│   ├── types.rs         # Severity, finding, and result types
│   └── rules/           # Rule engine
│       ├── builtin.rs   # Built-in rules
│       ├── matching.rs  # Rule matching logic
│       └── types.rs     # Rule & finding types
├── mcp/                 # MCP server (Model Context Protocol)
│   ├── protocol.rs      # JSON-RPC 2.0 types
│   ├── server.rs        # Stdio transport + request dispatch
│   ├── tools.rs         # Tool definitions and handlers
│   ├── agent_tools.rs   # Agent-as-reviewer tools (prepare/finalize)
│   ├── resources.rs     # Embedded docs at cora:// URIs
│   └── skills.rs        # Skills extension
├── formatters/          # Output formats
│   ├── pretty.rs        # Human-readable terminal output
│   ├── compact.rs       # Compact single-line output
│   ├── json_fmt.rs      # JSON output
│   └── sarif.rs         # SARIF format (CI integration)
├── git/
│   ├── diff.rs          # Getting diffs from git
│   └── files.rs         # File listing & filtering
└── hook/
    ├── install.rs       # Hook install/uninstall logic
    └── template.rs      # Hook script templates
```

### Dependency rules

```
config/ → engine/ → formatters/
main.rs → commands/ → output
commands/, mcp/ → engine/*   (rules, scanners, profiles, diff_parser, index_bridge)
git/, hook/ are leaf helpers
```

Engine modules must not depend on `commands/` or on `config/loader` directly; `mcp/tools`
reaches the engine through `crate::engine::*`.

## Key Files

| File | Purpose |
|---|---|
| `commands/config_cmd.rs` | Config subcommand — display, set, validate, path resolution |
| `config/loader.rs` | Config loading with full priority chain resolution |
| `config/schema.rs` | All config structs, defaults, serde annotations |
| `commands/init.rs` | Project scaffolding, `.cora.yaml` generation |
| `index/brain.rs` | Hybrid search orchestration (FTS5 names and text + vectors + graph → RRF) |
| `index/vector.rs` | Per-project vecq file — build, atomic save, cached load, search |
| `index/schema.rs` | SQLite schema v13, auto-migration, FTS5 virtual table |
| `embed/mod.rs` | Embedding backend (code model or off), download policy |
| `commands/agents/` | Native agent integrations (`Integration` trait, one file per agent) |

## Testing

```bash
cargo build
cargo test --features tree-sitter          # the suite CI runs (1500+ tests: unit, CLI, MCP stdio, docs drift)
cargo fmt --all -- --check                 # CI gate
cargo clippy --all-targets --features tree-sitter -- -D warnings   # CI gate
```

`tests/docs_drift.rs` keeps the README and docs true to the code (license, config path, version pins, tool and language counts, links). When a test there fails, fix the document, not the test.

The pre-commit hook runs the installed `cora` binary on the staged diff. Never skip it with
`--no-verify`: fix the finding, or suppress a proven false positive with a reason.

## CI/CD

The workflows in `.github/workflows/`:

1. **ci.yml** — Check, Format, Clippy, Test, Build, Security Audit (CVE), Website Build,
   NPM Audit and Cargo Outdated on every PR and on pushes to `develop` and `main`. The
   push to `develop` exists to fill the Rust build cache that PRs restore (a cache
   written inside a PR is visible to that PR only); docs-only pushes are skipped.
2. **cora-review.yml** — Cora Review on every PR (`pull_request_target`; the config comes
   from the base branch, never from the PR).
3. **pr-checks.yml** — Branch Naming, Conventional Commits and PR Description.
4. **release.yml** — Triggered by `v*` tags; builds the 4 platform binaries with the code
   model bundled, publishes to crates.io, signs the checksums and creates the GitHub Release.
5. **deploy-website.yml** — Deploys the project website and docs.
6. **project-sync.yml** — Moves linked issues to Done on the roadmap board.
7. **anthropic-wif-smoke.yml** — Smoke test of the Anthropic workload identity federation.

Required checks on a PR (13): Check, Format, Clippy, Test, Build, Security Audit (CVE),
Website Build, NPM Audit, Cargo Outdated, Cora Review, Branch Naming, Conventional
Commits, PR Description.

## Config System

### Priority Chain (highest to lowest)

1. **CLI flags** (`--provider`, `--model`, etc.)
2. **Environment variables** (`CORA_PROVIDER`, `CORA_MODEL`, etc.)
3. **Project config** (`.cora.yaml` in repo root)
4. **Global config** (`~/.codecora/cora-code/config.yaml`)
5. **Built-in defaults** (defined in `config/schema.rs`)

### Auth Separation

API keys live in a separate `auth.toml` file (`~/.codecora/cora-code/auth.toml`), not in
`.cora.yaml`. This prevents accidental key leakage via committed config files.

## Design Decisions

- **Exit codes:** 0 success, 1 error, 2 quality gate failed.
- **`CORA_API_KEY`** is for CI; local use keeps the key in `~/.codecora/cora-code/auth.toml`.
- **The Marketplace action** lives in its own repository, `codecoradev/cora-review-action`,
  not in this tree.
- **`merge_into()`** returns `Result<(), CoraError>`: an invalid profile config fails fast.
- **Severity comparison uses `<=` not `>=`**: the enum in `engine/types.rs` is
  ordered `Critical < Major < Minor < Info`, so "major and above" is
  `severity <= Major`.
- **TOML → YAML migration**: Config format migrated from TOML to YAML for better
  readability and broader tooling support. The loader only reads YAML now.
- **Auth/config separation**: API keys are deliberately stored in `auth.toml`
  rather than the main config to allow `.cora.yaml` to be safely committed to
  repositories without exposing secrets.
- **LLM JSON repair**: `engine/llm/repair.rs` includes `repair_invalid_escapes()` — a state
  machine that fixes invalid JSON escape sequences produced by some LLMs (e.g.
  `\s`, `\d` → `\\s`, `\\d`). Applied before `serde_json::from_str` in all parse paths.
  `review_diff()` also retries once on parse failure.
- **Temperature 0 (deterministic)**: Default temperature is 0 (v0.1.7+). Same diff
  produces identical review output every run. Cache key includes model + temperature.
- **Per-request HTTP timeout**: `reqwest::Client` shared via `LazyLock` (connection
  pooling). Timeout set per-request via `.timeout()` on RequestBuilder, not at
  client construction (client-level is misleading).
- **Diff-hash caching**: Reviews cached in `~/.codecora/cora-code/cache/reviews/` by
  SHA-256 of the prompts, model, provider, base URL and temperature. TTL configurable via `llm.cache_ttl`. Bypass with
  `--no-cache`. Cache stores fully-filtered response (after anti-hallucination).
- **Anti-hallucination**: File paths extracted from diff headers, injected into
  prompt. Post-parse filtering removes issues referencing files not in diff.
  `system_prompt_file` path traversal guard (canonicalized root check).
- **Composite action resilience**: Version resolution retries 3x with fallback.
  `curl -sfL` (fail on HTTP errors). `d.get('tag_name', '')` (no KeyError).
- **Release workflow v-prefix**: `release.yml` strips `v` from git tag to match
  CHANGELOG `[X.Y.Z]` format. `TAG` (with v) for display/URLs, `VERSION` (without)
  for changelog sed matching and asset naming.
- **Infisical secrets**: All workflows use `secrets.INFISICAL_IDENTITY_ID` — never
  hardcode identity IDs.
- **Documentation update before release**: README config/features/flags, website
  configuration docs page, and homepage feature bullets MUST be updated to reflect
  new features BEFORE version bump and tagging.

## Lessons Learned (Agent Operating Principles)

These are hard-won lessons from actual development sessions. Follow them.

### Workflow Discipline

- **One issue = one branch = one PR = wait CI green = merge = next.** Never stack
  multiple features on one branch. Serial workflow prevents merge conflicts and
  makes bisecting bugs trivial.
- **Local green ≠ CI green.** CI may use a different Rust version that is stricter
  (e.g. treats dead_code as error, not warning). Always wait for CI to pass.
- **Delete stale branches immediately after merge.** `git push origin --delete <branch>`.
  A clean `git branch -a` improves developer experience.

### Rust-Specific

- **`pub` visibility = API contract.** Every `pub` added must have justification.
  When exposing internals (e.g. `SecurityPattern` fields for MCP), consider adding
  getter methods instead of making fields public.
- **`Result<(), CoraError>` is infectious.** Changing a return type from `()` to
  `Result` will propagate to every callsite. Plan the blast radius before changing
  signatures.
- **Use `edit` (exact text replacement), not `sed` for refactoring.** `sed` applies
  globally and can mangle struct literal instances when you only meant to change the
  struct definition.
- **`#[allow(dead_code)]` for structs used only in `#[cfg(test)]`.** Clippy in CI
  with `-D warnings` treats dead_code as error. Functions called only from tests
  need this annotation.

### CI & Code Scanning

- **Code Scanning alerts: evaluate before dismissing.** Some are false positives
  (test fixtures like `AKIAIOSFODNN7EXAMPLE`), but others catch real bugs (e.g.
  redundant `parse_diff()` calls, broken line-based stdio parsing).
- **Dismiss with reason.** Always provide `dismissed_reason` ("won't fix" or
  "false positive") so future reviewers understand the decision.

### MCP Server Design

- **MCP is simpler than you think.** JSON-RPC 2.0 over stdio. No HTTP server needed.
  The client (Claude Code, Cursor, etc.) manages the lifecycle.
- **Don't use line-based stdin parsing for JSON-RPC.** Pretty-printed JSON spans
  multiple lines. Use brace-depth tracking instead.
- **Reuse parsed data.** If `parse_diff()` already ran, pass the `Vec<FileChunk>` to
  downstream functions. Never parse the same diff twice.

### Security Scanner

- **Every regex pattern needs exemption logic.** Skip test files, example keys,
  fixtures. Without exemptions, noise drowns out real findings.
- **Balance sensitivity.** Too strict = wall of false positives. Too loose = miss
  real vulnerabilities. Start conservative, tune based on real findings.

## Pre-Release Checklist

Before any release (version bump + tag), verify ALL of these are done.
Missing any = release blocker.

### 1. Code

- [ ] All target issues merged to `develop`
- [ ] `cargo test` — all 1500+ tests pass
- [ ] `cargo clippy --all-targets -- -D warnings` — clean
- [ ] `cargo fmt --all -- --check` — clean
- [ ] `cargo build --release` — no errors
- [ ] `./target/release/cora --version` — prints correct version
- [ ] `./target/release/cora mcp --help` — new subcommands work
- [ ] `./target/release/cora review --staged` — no crash on clean tree

### 1b. Skills (shipped inside the binary)

`src/commands/agents/skills/<name>/SKILL.md` and its `references/` files (`cora-code`,
`cora-review`) are embedded in the binary and installed into users' agents by
`cora install`. They follow the Agent Skills layout (short `SKILL.md`, detail in
`references/`); `cargo test` checks the layout. They name
CLI commands and MCP tools, so they must move with the code.

- [ ] `cargo test` passes the skill checks (`commands::agents::skills`): every MCP tool,
      `cora <command>` and `--flag` a skill names exists
- [ ] Reread both skill texts against this release's CHANGELOG (renamed or new tools,
      commands, flags, install steps) and update them in the same release
- [ ] A skill that must stay recognizable after a rewrite: the old text's SHA-256 is added to
      `LEGACY_REVIEW_SKILLS` only if that text shipped without a marker (v0.19.0 and v0.20.0
      are already there; newer releases carry the marker and need nothing)
- [ ] `cora install --dry-run` on a machine with an older install reports the skills as
      "updated" (cora-written copies) and "kept" (edited copies)

### 2. Documentation (Every File)

Documentation drift is the #1 source of user confusion. Each file must reflect
reality BEFORE version bump.

| File | What to check |
|------|---------------|
| `README.md` | "Why Cora" bullets match all features. Commands table lists the everyday commands and the line below it names the rest; `docs/cli-reference.md` documents all of them. Config example shows latest features. All links point to `codecora.dev` |
| `CHANGELOG.md` | New version entry with ALL changes (Added, Changed, Fixed, Removed). Link references at bottom include new version |
| `docs/changelog.md` | Generated from `CHANGELOG.md` by the docs build (`predocs:build`) and git-ignored; never edit or commit it |
| `docs/roadmap.md` | Completed items marked ✓ Done (not ◎ Planned). Future items accurate |
| `docs/getting-started.md` | Quick start still works. Next steps links valid. New major features mentioned |
| `docs/configuration.md` | All config keys documented with examples. New sections (quality gate, security scanner, MCP, profiles, custom rules, language analyzers) present |
| `docs/cli-reference.md` | All commands listed. New subcommands (e.g. `cora mcp`) included. Flags accurate |
| `docs/usage.md` | Review modes, output formats, exit codes up to date. New sections present |
| `docs/examples.md` | CI examples work. Marketplace action reference correct. Multi-platform examples present |
| `docs/providers.md` | Provider list, default models, env vars accurate |
| `docs/code-intelligence.md` | Index, brain, trace, arch, multi-project DB, data directory |
| `docs/installation.md` | Version pin example uses latest. Platforms list accurate |
| `AGENT.md` | Code structure tree current. Test count current. Key files table current |

### 3. Cross-Check

- [ ] **Feature coverage**: Every new feature appears in README + CHANGELOG + docs/configuration.md + docs/roadmap.md
- [ ] **Consistent terminology**: Same name for features across all files (e.g. "Quality Gate" not "quality gate" or "gate check")
- [ ] **No broken links**: All `codecora.dev` links resolve. All internal doc links work
- [ ] **Version numbers**: README install example, docs/installation.md pin example, AGENT.md test count — all match current version
- [ ] **Star History chart**: Repository list includes all relevant repos (e.g. `cora-code,uteke`)

### 4. CI & Scanning

- [ ] CI: 13/13 checks green on the release PR
- [ ] Code Scanning: 0 open alerts (fix or dismiss each with reason)
- [ ] No open PRs blocking the release

### 5. Post-Merge Verification

After merging to `main`:

- [ ] `release.yml` triggers on `v*` tag
- [ ] 4 platform binaries published to GitHub Releases
- [ ] `crates.io` publish succeeds
- [ ] Website (`codecora.dev`) reflects new docs
- [ ] Marketplace action still works (test on a PR)

## Release Workflow

Release authority belongs to the project owner only. The agent NEVER triggers a release
without explicit approval. This workflow was established during v0.5.0 development.

### Phase 1: Pre-Release Preparation (agent does this)

Complete ALL items in the Pre-Release Checklist above. Every single checkbox must be green.

### Phase 2: Validation Report (agent generates, owner reviews)

Generate a comprehensive pre-release report covering:

```
╔══════════════════════════════════════════════════════════════╗
║           LAPORAN PRE-RELEASE vX.Y.Z — FINAL               ║
╚══════════════════════════════════════════════════════════════╝

📦 REPOSITORY: codecoradev/cora-code
🌿 BRANCH:     develop (N commits ahead of main)
🏷️  TAG:       Next → vX.Y.Z
📋 CARGO:      version = "0.X.Y" (needs bump)

✅ TESTS:        N pass (unit + CLI + config)
✅ CLIPPY:       Clean
✅ FORMAT:       Clean
✅ CI:           13/13 green
✅ CODE SCANNING: 0 open
✅ OPEN PRs:      0
✅ OPEN ISSUES:   N (all post-release scope)

📋 vX.Y.Z FEATURES:
   1. ...
   2. ...

📄 DOCS VERIFICATION:
   ✅ README.md         — ...
   ✅ CHANGELOG.md       — ...
   ✅ docs/*             — ...
   ✅ AGENT.md           — ...

⚠️ REMAINING (post-release):
   • ...

━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
👍 SIAP RILIS — menunggu approval.
```

### Phase 3: Acceptance (owner decides)

The owner reviews the report and either:
- **APPROVES** → "oke kerjakan" / "go ahead" / "rilis"
- **REQUESTS CHANGES** → specifies what to fix first
- **POSTPONES** → "belum, tunggu dulu"

**The agent must NEVER proceed without explicit approval.**

### Phase 4: Release Execution (only after approval)

```bash
# 1. Bump version
sed -i '' 's/version = "0.X.Y"/version = "0.X.Z"/' Cargo.toml

# 2. Update version references in docs
#    - docs/installation.md: CORA_VERSION pin example
#    - AGENT.md: test count if changed
#    - docs/.vitepress/config.ts: nav bar version

# 3. Commit and tag
git add -A && git commit -m "chore: bump version to X.Y.Z"
git tag vX.Y.Z
git push origin develop --tags

# 4. release.yml auto-triggers:
#    → sync develop → main (force push)
#    → build 4 platforms (Linux x86_64, Linux ARM64, macOS ARM64, Windows)
#    → publish to crates.io
#    → create GitHub Release with changelog excerpt

# 5. deploy-website.yml auto-triggers (on push to main):
#    → build VitePress docs
#    → deploy to codecora.dev
```

### Phase 5: Post-Release Verification (agent does this)

After release completes, verify:

- [ ] GitHub Release page shows vX.Y.Z with correct changelog
- [ ] 4 platform binaries attached to release
- [ ] SHA256 checksums file included
- [ ] `checksums-sha256.txt.sigstore.json` asset exists and verifies (`cosign verify-blob` command in `docs/installation.md#verify-release-signatures`); `CORA_REQUIRE_SIGNATURE=1 CORA_VERSION=vX.Y.Z sh install.sh` succeeds
- [ ] `crates.io` shows new version: `cargo search cora-code`
- [ ] `codecora.dev` reflects new docs
- [ ] Marketplace action still works (test on a test PR)
- [ ] Close the released milestone/issues
- [ ] Update roadmap: mark released items

### Rollback Procedure

If release fails or has critical bugs:

1. Delete the tag: `git push origin --delete vX.Y.Z`
2. Delete the GitHub Release
3. Yank from crates.io: `cargo yank cora-code@X.Y.Z`
4. Fix on develop, re-tag when ready

### Version Numbering Convention

- **Patch** (0.4.6 → 0.4.7): Bug fixes, docs updates, no new features
- **Minor** (0.4.x → 0.5.0): New features, backwards compatible
- **Major** (0.x → 1.0.0): Breaking changes
- **Pre-release**: Tag with suffix (v0.5.0-beta.1) — `release.yml` marks as prerelease

### Key Lessons from v0.5.0 Release

1. **Documentation drift is the biggest risk.** PRs from other agents may merge code
   without updating docs. Always audit docs coverage BEFORE release.
2. **Ghost versions in CHANGELOG are dangerous.** If a version entry exists but has
   no tag, merge it into the next real version before release.
3. **Test count changes with every PR.** Verify actual test count matches AGENT.md.
4. **Deploy-website trigger must be main-only.** develop pushes should never deploy to production.
5. **Code Scanning alerts accumulate.** Dismiss false positives with reason, fix real ones.

## External Submissions

When submitting cora to directories, aggregators, or showcases (Trendshift, etc.):

### Description Template

> Cora CLI — Open-source AI code review tool written in Rust. BYOK (Bring Your Own Key) —
> works with any OpenAI-compatible LLM. Runs locally via CLI, CI/CD, pre-commit hooks, or
> as an MCP server for AI coding agents (Claude Code, Cursor, Copilot).
>
> Features: diff-based AI code review, static security scanning, quality gate,
> language-specific analyzers, secret detection, custom rule engine, code intelligence
> (symbol index, call graph, semantic search via Brain Mode), MCP server with 23 tools,
> SARIF output, and multi-project global database.

### Key Metrics to Mention

- Test count (1,500+)
- Lines of Rust code (67,000+)
- CI checks (13)
- GitHub Marketplace action published
- MCP server with 23 tools
- Apache-2.0 license
- Active development cadence

### Pre-Submission Checks

- [ ] README accurately describes ALL current features (not outdated)
- [ ] All docs synced (changelog, roadmap, configuration, CLI reference)
- [ ] No stale "Planned" items on roadmap that are actually done
- [ ] Star History chart includes all relevant repos
