# Agent Onboarding

How the AI coding agents in a repo learn to search with cora instead of
shelling out to raw `grep` or skimming whole files. Two adoption paths; a repo
picks the one that fits (both can coexist).

1. **MCP server + skills extension.** Run `cora mcp` (or `cora install`, which
   wires the server into the agents it detects) and connect the agent to it.
   The agent gets the search tools and picks up the `prefer-cora-search` skill
   through the MCP skills extension (`skills/list` / `skills/get`). Nothing to
   copy: the guidance ships with the server. Details:
   [AI Agent Integration](agent-integration).
2. **Copy the template.** Repos whose agent has no MCP server paste the
   template below into the repo's `AGENT.md` (or `AGENTS.md`). Every agent
   that reads it then searches through cora's CLI.

## The template

Copy everything inside the fence into `AGENT.md`:

```markdown
## Searching this repo (cora)

Search with cora instead of raw `grep -r` or skimming whole files;
read only the hits.

- Search FIRST, raw text: `cora grep 'pattern'` prints `file:line:text` hits.
  `--regex` treats the pattern as a regex (literal by default), `-i` /
  `--ignore-case` matches case-insensitively, `--glob '*.rs'` restricts the
  files searched (repeatable), `--max-results 50` caps output (default 200).
  Exit code 1 means "no hits" (grep convention), not a crash.
  MCP equivalent: `cora.content_search`.
- Symbols and meaning: `cora explore '<query>'`, filter with `--kind function`,
  `--file src/api/`, `--language go`. MCP: `cora.search_symbols`. Ask in words
  with `cora.brain_search` ("where do we retry a failed request";
  CLI: `cora brain 'where do we retry a failed request'`).
- Before changing a function: `cora.find_callers` / `cora.find_impact` (MCP;
  CLI: `cora callers NAME`, `cora impact NAME`). Choosing the tests to run:
  `cora.find_affected_tests` (CLI: `cora affected`). Hunting unused code:
  `cora.dead_code` (CLI: `cora dead-code`).
- Missing index? Run `cora index` in the project root, then search again.
```

## Agents on the MCP server already know this

An agent connected to the cora MCP server gets this guidance without any
`AGENT.md` edit: the server serves the `prefer-cora-search` skill (#820) over
the skills extension and states the same rules in its tool descriptions, so
the model is steered to cora's search tools on its own. The template above
exists for the repos that stop at the CLI; the full command and flag surface
it names is in the [CLI Reference](cli-reference), the index-backed commands
in [Code Intelligence](code-intelligence).

## Scanning a project with cora (agent-judged scan)

Operating rule for `cora.scan_prepare` / `cora.scan_finalize`: judge **all**
batches, or run the scan again for the ones you skipped. A partial scan
(`coverage: "partial"` — you declared fewer batches than `total_batches`) is
not a gate input: cora reports `should_block: null` because the unjudged
batches were never looked at. Never present a partial scan as a clean result;
finish it instead. The only exception is a project that sets
`scan.block_on_partial: true` in `.cora.yaml`, in which case a partial scan
**blocks** (`should_block: true`) and the right fix is still to judge the
remaining batches. The scan result reports what was suppressed in generated
files as `suppressed_generated_dead`; see
[Scan knobs](configuration#scan-knobs).

## Agent integration matrix

Which cora layer is active per agent. The layers:

1. **Git pre-commit hook** — agent-agnostic and the primary auto-call layer:
   every commit through the repo runs `cora review --staged --ci`, and with
   `hook.deterministic_fast_fail: true` a no-LLM pre-gate first.
2. **MCP server** — `cora mcp`, agent-as-reviewer: `review_prepare` /
   `review_finalize`, `scan_prepare` / `scan_finalize`. No API key in cora.
3. **Agent-judged fast path** — `cora hook verify`: the agent reviews with its
   own model, cora records the verdict for the staged diff, and the hook then
   skips the LLM.
4. **Skills extension** — what `cora install` writes for the agent
   (extension + MCP + skills), and the `/cora-review` skill for Claude Code.
5. **One-line setup** — the command that wires the agent up.

| Agent | Git pre-commit hook | MCP server | Agent-judged fast path | Skills extension | One-line setup |
|---|---|---|---|---|---|
| Hermes | Yes (`cora hook install`) | Yes | Yes (`cora hook verify`) | `~/.hermes/skills/`, `mcp_servers.cora` | `cora install --agents hermes` |
| Claude Code | Yes | Yes | Yes | `~/.claude/skills/cora-code/` plus `/cora-review` | `claude mcp add cora -- cora mcp` (then `cora install` for the skills) |
| Codex | Yes | Yes (register `cora mcp` by hand; not an `cora install` target) | Yes | None | `codex mcp add cora -- cora mcp` |
| omp | Yes | Yes | Yes | `~/.omp/agent/` extension + `mcp.json` + skills | `cora install --agents omp` |
| pi | Yes | Yes | Yes | `~/.pi/agent/` extension + `mcp.json` + skills | `cora install --agents pi` |
| tole | Yes | Yes | Yes (in use) | None | `cora mcp` (stdio) + `cora hook install` |

Notes:

- Headless runs started with `--no-extensions --no-skills` (how this fleet
  drives omp) intentionally bypass layers 2 and 4: they rely on the git hook
  plus an explicit instruction in the task brief.
- `cora hook install` must REPLACE an older cora hook, not append (see #843).
  Until that fix ships, reinstall onto an empty hook file.
- All results from the MCP reviewer tools are advisory; the git pre-commit
  hook remains the gate.
  See [Gate every commit](usage#gate-every-commit-agent-first-hook-as-fallback).
