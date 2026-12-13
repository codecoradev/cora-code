---
name: findings-triage
description: Read cora review results — the finding JSON shape, the severity ladder, exit codes, fail_on_incomplete and the NDJSON --progress event stream. Use when parsing cora review output, triaging findings, or driving cora review from a script or CI job.
---

# Findings triage

How to read what `cora review` (and `cora review_diff` / `review_finalize` on
MCP) report.

## Finding shape

Each finding is a JSON object: `file`, `line`, `severity`, `issue_type`,
`title`, `body` and `suggested_fix` (nullable). Deterministic scanner findings
carry an `issue_type` (`rule`, `security`, `performance`, ...); findings judged
by an LLM may leave it null. Items that do not match the shape are counted in
`rejected_items`; findings for files or lines outside the diff are counted in
`dropped_by_validation`.

## Severity ladder

`critical` > `major` > `minor` > `info`. `cora review --severity <level>`
filters the report to findings at or above the level; `hook.min_severity`
(default `major`) decides what the pre-commit hook treats as blocking. Model
synonyms map onto the ladder (`high` → major, `warning` → minor, `nit` → info);
a word that is no severity at all becomes `minor` and is logged, so one bad
category never poisons the batch.

## Exit codes and failure modes

- `0` pass.
- `1` error — including an incomplete review: when part of the diff could not
  be reviewed and `review.fail_on_incomplete` is on (the default), an
  otherwise clean run exits 1 instead of 0. Turn it off in `.cora.yaml` only
  when partial coverage is acceptable; say so when you do.
- `2` blocking findings — the quality gate, or `--ci` mode with any findings.

## NDJSON progress (`cora review --progress`)

One JSON object per line on stderr, tagged by `status`:

| status | fields |
|---|---|
| `started` | `mode`, `base` |
| `parsing_diff` | `files_changed`, `lines_changed` |
| `calling_llm` | `provider`, `model` |
| `llm_response` | `tokens` (input/output), `duration_ms` |
| `complete` | `issues`, `blocked`, `tokens` |
| `error` | `message`, `phase` |

Every line carries an ISO-8601 `timestamp`. The last `complete` or `error`
line is the outcome; the findings themselves go to stdout in the selected
`--format` (`pretty`, `json`, `compact`, `sarif`), never into the stream.
