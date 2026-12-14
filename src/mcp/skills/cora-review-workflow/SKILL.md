---
name: cora-review-workflow
description: Review a diff with cora and get it past the pre-commit gate or CI — cora hook verify, review flags, exit codes and the wall-clock knobs. Use before every commit, before opening a pull request, and when wiring cora review into a hook or CI pipeline.
---

# Cora review workflow

How to review a change with cora and get it past the pre-commit gate and CI.

## Golden rule: keep the LLM in the loop

Hook and plugin defaults keep the intelligent (LLM) review in the loop. The
deterministic fast-fail (`hook.deterministic_fast_fail: true`, or env
`CORA_DETERMINISTIC_FAST_FAIL=1`) runs `cora review --staged --ci --no-llm
--severity major` and skips the LLM review entirely. It is opt-in — never turn
it on to make a gate quieter, and never treat a no-LLM pass as a real review.

## The commands

| Command | What it does |
|---|---|
| `cora review --staged` | Review the staged diff. Uses the configured LLM (BYOK); with no API key or `--no-llm`, only the deterministic checks run |
| `cora review --staged --ci` | CI mode: skip the diff-size limit, exit 2 when there are any findings |
| `cora review --severity <level>` | Filter to findings at or above a level: `info`, `minor`, `major`, `critical` |
| `cora hook verify` | Ask whether the staged diff was already reviewed and accepted |

## Exit codes

`cora review`: `0` pass, `1` error — including an incomplete review when
`review.fail_on_incomplete` is on (the default: exit 1 instead of 0 when part
of the diff was not reviewed), `2` blocking findings (`--ci`, or the quality
gate).

`cora hook verify`: `0` the staged diff was reviewed and accepted (or nothing
reviewable is staged), `10` reviewed and the verdict blocks, `11` never
reviewed. The pre-commit hook asks this first and falls back to a full review
when the answer is 11.

## Wall-clock knobs (pre-commit hook)

- `CORA_REVIEW_TIMEOUT_SECONDS` — wall-clock budget per review attempt,
  default 900, clamped to at least 30.
- `CORA_MAX_ATTEMPTS` — review attempts before the hook gives up, default 2,
  clamped to 1–5.

A heartbeat line prints every ~15 s while the review runs. When every attempt
times out, the hook fails open (exit 0) and names the budget it exhausted; a
real verdict — pass or blocking — is never retried.

## Agent flow (MCP tools)

1. Get the diff and keep the exact text (`git diff --cached` for staged).
2. `cora.review_prepare` with `{ "diff": "<the diff>" }`.
3. Answer `user_prompt` following `system_prompt`. Report only files in
   `valid_files`; return ONLY the JSON array `response_schema` asks for
   (`severity` lowercase: `critical`, `major`, `minor`, `info`; `[]` when
   nothing is wrong). Do not repeat `deterministic_findings`.
4. `cora.review_finalize` with the same diff and your array as `issues`. cora
   records the verdict for that exact change set, so `cora hook verify` then
   exits 0 for it.

Stage nothing new after finalize; if the change set changes, review again.
Never bypass the gate: `git commit --no-verify` is denied by the Claude Code
guard (`cora hook claude-guard`) and defeats the review.
