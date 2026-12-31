---
title: CLI Reference
---

# CLI Reference

Complete command reference for the cora CLI.

## Global Flags

| Flag | Description |
|------|-------------|
| `--config` `<path>` | Override config file path (default: `.cora.yaml`) |
| `--format` `<fmt>` | Output format: pretty, json, compact, sarif |
| `--no-color` | Disable colored output |
| `--provider` `<name>` | Override provider |
| `--model` `<name>` | Override model |
| `--base-url` `<url>` | Override API base URL |
| `--api-key` `<key>` | Override API key |
| `--verbose` | Enable debug logging |

## Commands

### Setup & Config

| Command | Description |
|---------|-------------|
| `cora init` | Create `.cora.yaml` config file and install pre-commit hook |
| `cora init --force` | Overwrite existing config file |
| `cora init --no-hook` | Skip pre-commit hook installation |
| `cora config show` | Show resolved configuration |
| `cora config show --global` | Show global config (`~/.codecora/cora-code/config.yaml`) |
| `cora config show --project` | Show project config (`.cora.yaml`) |
| `cora config set` `<key>` `<value>` | Set a config value |
| `cora config set` `<key>` `<value>` `--global` | Write to global config instead of project |
| `cora config validate` | Validate configuration and report status |
| `cora auth login` | Save API key interactively |
| `cora auth login --provider` `<name>` `--api-key` `<key>` | Non-interactive login |
| `cora auth login --model` `<model>` | Set model with provider |
| `cora auth login --base-url` `<url>` | Custom API endpoint |
| `cora auth login --force` | Overwrite existing key without confirmation |
| `cora auth status` | Check current auth status |
| `cora auth remove` | Remove stored API key |
| `cora providers` | List detected AI providers |
| `cora install` | Auto-detect and configure AI coding agents for Cora MCP |
| `cora install --list` | List detected agents without installing |
| `cora install --agents` `"cline,cursor"` | Install specific agents |
| `cora install --dry-run` | Show what would be changed |
| `cora install --force` | Overwrite existing cora entry |
| `cora install --yes` | Accepted for compatibility: `cora install` already installs every detected agent without asking |
| `cora mcp` | Start the MCP server (23 tools, incl. agent-as-reviewer: `cora.review_prepare`/`review_finalize`, `cora.scan_prepare`/`scan_finalize`; no LLM key needed in cora). See [Review with your agent](./usage#review-with-your-agent-no-llm-setup) |
| `claude mcp add cora -- cora mcp` | Register the MCP server with Claude Code (`cora install` only adds its `/cora-review` skill) |
| `cora hook install` | Install pre-commit hook |
| `cora hook uninstall` | Remove pre-commit hook |
| `cora hook verify [--quiet]` | Is the staged diff already reviewed? Exit 0 validated, 10 validated but blocking, 11 not validated |
| `cora hook claude-guard` | Claude Code `PreToolUse` hook: reads the tool call from stdin, denies (exit 2) an unreviewed or blocking `git commit` and any `--no-verify` |
| `cora hook context [--agent claude\|hermes] [--prompt TEXT]` | Agent prompt hook: prints code-search results for the prompt (reads the agent's hook JSON from stdin when `--prompt` is absent). Silent for chit-chat and unindexed projects, never downloads, always exits 0 |
| `cora hook session [--agent claude\|hermes]` | Agent session-start hook: a one-line reminder of the code-search tools |
| `cora install [--agents claude] [--no-instructions] [--remove] [--dry-run]` | Native setup for Claude Code: hooks, MCP (`alwaysLoad`), `cora-code` skill, `CLAUDE.md` block |
| `cora completion` `<shell>` | Generate shell completions (bash/zsh/fish/powershell) |

### Review & Scan

| Command | Description |
|---------|-------------|
| `cora review` | Review code changes (default: tries staged, then unpushed) |
| `cora review --staged` | Review staged git changes |
| `cora review --unstaged` | Review unstaged working changes |
| `cora review --unpushed` | Review unpushed commits |
| `cora review --base` `<branch>` | Compare current branch against target |
| `cora review --commit` `<ref>` | Review specific commit or range |
| `cora review --diff-file` `<path>` | Review from a diff file |
| `cora review --upload` | Review and upload SARIF to GitHub Code Scanning |
| `cora review --no-auto-chunk` | Disable auto-chunking for large diffs |
| `cora review --progress` | Output NDJSON progress events to stderr (the last one is `complete` only if the whole diff was reviewed) |
| `cora review --quiet` | Suppress all output except result |
| `cora review --output-file` `<path>` | Write output to file instead of stdout |
| `cora review --severity` `<level>` | Filter by min severity (info/minor/major/critical) |
| `cora review --no-cache` | Disable review caching |
| `cora review --ci` | CI mode: skip diff size limit, exit 2 if any findings |
| `cora review --max-diff-size` `<chars>` | Override max diff size |
| `cora review --memory` | Recall project patterns from Uteke before review |
| `cora review --learn` | Save findings to Uteke after review (implies `--memory`) |
| `cora review --no-llm` | Deterministic checks only, never call an LLM |
| `cora commit` | Review staged + generate commit message + commit (HITL prompt) |
| `cora commit --yolo` | Auto-commit without prompts |
| `cora commit --force` | Commit even if the review blocks the commit or the model review failed |
| `cora commit --no-review` | Skip review, only generate commit message |
| `cora commit --edit` | Always open `$EDITOR` to edit message |
| `cora commit --stream` | Stream LLM response in real-time |
| `cora commit --quiet` | Suppress all output except result |
| `cora scan` `[--path <dir>]` | Scan files for issues (default: current directory) |
| `cora scan --include` `"src/**/*.rs"` | Include glob patterns |
| `cora scan --exclude` `"vendor/**"` | Exclude glob patterns |
| `cora scan --extensions` `"ts,js"` | Additional file extensions to scan |
| `cora scan --incremental` | Scan only files changed since last scan |
| `cora scan --min-severity` `minor` | Hide findings below `info`, `minor`, `major` or `critical` in every output format and in the count (blocking still follows `hook.min_severity`) |
| `cora scan --focus` `security` | Override focus areas |
| `cora scan --batch-files` `N` | Max files per LLM batch (default: 20) |
| `cora scan --no-continue-on-batch-error` | Abort on batch failure (default: skip the batch, continue, and exit 1 at the end) |
| `cora scan --no-llm` (alias `--rules-only`) | Deterministic checks only (rules, secrets, security patterns, index scans), never call an LLM: zero tokens, no API key, no network |

**No API key needed for deterministic checks.** `cora review` and `cora scan` run without any LLM configured: with no key they run the deterministic checks only (rules, secrets, security, index scans), print a one-line notice on stderr, and mark the result "Deterministic checks only (no LLM judge)" (in SARIF: `invocations[0].properties["cora.judge"] = "none"`), so a clean result is never mistaken for an AI review. `--no-llm` forces this even when a key exists and silences the notice. In a normal scan the same deterministic findings are reported when a model batch fails or is skipped (for example a 504), so they are never lost with it. `cora commit` still needs a key for the commit message.

`cora scan` runs the same deterministic checks as `cora review` (built-in and custom rules, secrets, security patterns, plus unused imports and dead code from the index) on every file, then asks the LLM about each batch. Findings are filtered by `ignore.rules` and inline `cora-ignore:` markers and capped by `rules_engine.max_findings`. Unlike `review`, scan has no `--ci`, `--severity`, `--quiet`, `--stream`, `--output-file` or `--no-cache`, does not apply the quality gate, and keeps every finding in the output (`hook.min_severity` only decides the exit code in `block` mode).

Scan notes:

- **Deterministic index findings** — when a symbol index exists, `cora scan` adds no-LLM findings (unused imports, dead code) from the index alongside LLM results.
- **Brain context** — with `review.context_chain.use_brain: true`, scan batches are enriched with the same symbol-index intelligence as review (impact analysis, affected tests, semantic search).
- **Persistence** — scan results are persisted to the global `cora.db` and fingerprinted; findings from previous scans that no longer reproduce are auto-resolved.
- **Exit code 2** — also returned when `hook.mode: block` and a finding exceeds `hook.min_severity`.

### Code Intelligence

See [Code Intelligence](./code-intelligence) for detailed usage.

| Command | Description |
|---------|-------------|
| `cora index` | Index project symbols into SQLite and embed them into the project's vector file |
| `cora index --rebuild` | Rebuild index from scratch |
| `cora index --watch` | Auto-sync file watcher (2s poll interval) |
| `cora index --stats` | Show index statistics (symbol count, languages, DB size) |
| `cora index --prune` | Remove stale entries for deleted files |
| `cora explore` `<query>` | Keyword search (FTS5) over symbol names; a multi-word query is completed with a separate block of matches by meaning |
| `cora explore --no-semantic` | Keyword results only, even for a multi-word query |
| `cora explore --kind` `function` | Filter by symbol kind |
| `cora explore --file` `"src/"` | Filter by file path prefix |
| `cora explore --language` `rust` | Filter by language |
| `cora explore --limit` `N` | Max results (default: 50); prints "Showing N of M" when cut |
| `cora explore --docs` | Also match signature / doc words (default: names only) |
| `cora brain` `<query>` | Hybrid search: FTS5 (names and text) + vector + graph → RRF fusion |
| `cora brain --limit N` | Max results (default: 20) |
| `cora grep` `<pattern>` | Raw-content search (grep-style): literal text by default, `--regex` for a regular expression; prints `file:line:text` per hit, exit 1 when nothing matches |
| `cora grep -i` / `--ignore-case` | Match case-insensitively |
| `cora grep --glob` `"*.rs"` | Only search files matching the glob (repeatable) |
| `cora grep --max-results N` | Stop after N matches (default: 200) |
| `cora callers` `<symbol>` | Find all callers of a symbol (reverse call graph) |
| `cora callers --limit N` | Max callers to return (default: 50) |
| `cora impact` `<symbol>` | Analyze blast radius of changing a symbol |
| `cora impact --depth N` | Traversal depth (default: 3) |
| `cora trace` `<symbol>` | Trace call chains (depth-limited BFS) |
| `cora trace --direction incoming` | Trace callers instead of callees |
| `cora trace --depth N` | Max hops (default: 3) |
| `cora arch` | Architecture overview — crates, modules (`--depth N`), calls between them |
| `cora affected` `<files...>` | Find test files affected by source changes |
| `cora affected --stdin` | Read changed files from stdin (pipe from `git diff --name-only`) |
| `cora affected --filter` `"*test*"` | Custom test file glob pattern |
| `cora affected --depth N` / `--limit N` | Max call-graph hops (default 3) / max files printed (default 50) |
| `cora dead-code` | Detect dead code — functions/methods with zero callers (public API surface skipped by default; honors ignore.files via the index) |
| `cora dead-code --include-public` | Include public API surface (pub items of a lib crate, export items) in results |
| `cora dead-code --include-tests` | Include tests (`#[test]`, `#[cfg(test)]`, tests directories) in results |
| `cora dead-code --include-tests` | Include test functions in results |
| `cora dead-code --min-lines N` | Filter out tiny functions |
| `cora query` `"main -> *"` | Query the code graph with simple patterns |
| `cora query --limit N` | Max results (default: 50) |
| `cora query --include-std` | Also show std/core method names (hidden by default) |
| `cora routes` | List detected HTTP routes (Axum, Actix, Express, FastAPI, Flask, Go) |
| `cora routes --method GET` | Filter by HTTP method |
| `cora routes --prefix /api` | Filter by path prefix |

### Quality Profiles

| Command | Description |
|---------|-------------|
| `cora profile list` | List available quality profiles |
| `cora profile show` `<name>` | Show details of a specific profile |
| `cora profile validate` `<path>` | Validate a custom profile YAML file |

### Findings & Debt

| Command | Description |
|---------|-------------|
| `cora findings list` | Show open findings of the current project |
| `cora findings list --all-projects` | Show open findings of every project (also for `stats`) |
| `cora findings list --all` | Show all findings including resolved |
| `cora findings list --severity major` | Filter by severity |
| `cora findings list --file "src/main.rs"` | Filter by file |
| `cora findings list --json` | JSON output |
| `cora findings stats` | Summary counts of the current project with resolution rate |
| `cora findings dismiss <id>` | Mark finding as won't-fix |
| `cora findings dismiss <id> --reason "..."` | Dismiss with reason |
| `cora findings reopen <id>` | Reopen a dismissed/resolved finding |
| `cora findings prune --stale-projects --dry-run` | Report projects whose root directory no longer exists (worktrees, temp clones), with their index, reviews and findings |
| `cora findings prune --stale-projects` | Remove them |
| `cora findings prune --older-than 90` | Remove resolved/dismissed findings older than 90 days and the reviews left empty (open findings are kept) |
| `cora debt` | Show tech debt report from review history |
| `cora debt --json` | Debt report as JSON (for CI/dashboards) |
| `cora debt --trend` | Quality score trend graph |
| `cora debt --badge` | Shields.io badge JSON endpoint |
| `cora debt --estimate` | Show estimated fix time |
| `cora debt --since v0.4.5` | Filter by git tag or date |
| `cora debt --branch main` | Filter by branch |
| `cora upload-sarif` `<file>` | Upload SARIF to GitHub Code Scanning (`--repo`, `--ref-name`, `--commit-sha`, `--token`; in GitHub Actions they come from the environment) |

### MCP Server

| Command | Description |
|---------|-------------|
| `cora mcp` | Start MCP server for AI coding agents (Claude Code, Cursor, Windsurf) |
| `cora serve` | Start MCP server with auto-reindex on startup |

### Self-Upgrade

| Command | Description |
|---------|-------------|
| `cora upgrade --check` | Check for a newer release; no download |
| `cora upgrade` | Detect OS/arch, download the latest GitHub release asset, verify its SHA-256 checksum, and replace the running binary |
| `cora upgrade -y` | Same, but skip the confirmation prompt (CI/automation) |

Notes:

- Background update notification: a non-blocking check runs on startup, cached for 24 h at `~/.codecora/cora-code/update-cache.json`. Notices go to stderr only. Disable with the `CORA_NO_UPDATE_CHECK=1` environment variable.
- If the running binary came from `cargo install --path .`, prefer re-running that instead of `cora upgrade` (the release asset would shadow your source build).

## Quick Examples

```bash
# Review staged changes (what's about to be committed)
$ cora review --staged
```

```bash
# Compare your feature branch against main
$ cora review --base main
```

```bash
# Full project scan with incremental caching
$ cora scan --incremental
```

```bash
# Install pre-commit hook
$ cora hook install
```

```bash
# Review + auto-generate commit message + commit
$ cora commit

# YOLO mode — auto-commit, no prompts
$ cora commit --yolo
```

```bash
# Index your project and search with Brain Mode
$ cora index
$ cora brain "error handling"
$ cora brain "TokenEmbedding" --json --limit 5
```

```bash
# Trace call chains and view architecture
$ cora trace main
$ cora arch
```

```bash
# Find callers and analyze impact
$ cora callers handle_request
$ cora impact process_order --depth 5
$ cora affected src/order.rs src/payment.rs
```
