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
