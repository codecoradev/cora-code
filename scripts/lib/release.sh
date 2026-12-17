#!/usr/bin/env bash
# Shared helpers for the release automation scripts.
# Source-only: every script sets `set -euo pipefail` before sourcing this file.
#
# Conventions shared by the four scripts:
#   --repo <path>   repository checkout to operate from (default: cwd)
#   --dry-run       print the plan, change nothing
#   --yes           skip the interactive confirmations
#   --help          usage
#
# Guarded failure modes (v0.22.0 / v0.22.1 lessons):
#   - release branches are `release/vX.Y.Z` WITH the slash (`release-vX.Y.Z` fails)
#   - develop merges are squash, main merges are MERGE (main is merge-only)
#   - `cargo package` must pass BEFORE tagging (#838)
#   - a package fix is never a narrow `[package] include` (drops src/)

DRY_RUN=false
YES=false
REPO="$PWD"
ROOT=""

log()  { printf '%s\n' "$*"; }
step() { printf '\n==> %s\n' "$*"; }
note() { printf '    %s\n' "$*"; }
die()  { printf 'error: %s\n' "$*" >&2; exit 1; }

# need cmd... — fail with a clear message when a dependency is missing.
need() {
  local c
  for c in "$@"; do
    command -v "$c" >/dev/null 2>&1 || die "missing dependency: $c — install it and re-run"
  done
}

# run cmd... — execute unless --dry-run.
run() {
  if $DRY_RUN; then log "[dry-run] $*"; else "$@"; fi
}

# confirm "question" — gate a mutating stage.
confirm() {
  if $DRY_RUN; then log "[dry-run] would: $1"; return 0; fi
  if $YES; then log "yes: $1"; return 0; fi
  local ans=""
  read -r -p "$1 — proceed? [y/N] " ans
  [[ "$ans" == "y" || "$ans" == "Y" ]] || die "aborted by user"
}

# resolve_repo — ROOT = top level of the --repo checkout.
resolve_repo() {
  need git
  ROOT="$(git -C "$REPO" rev-parse --show-toplevel 2>/dev/null)" \
    || die "--repo '$REPO' is not a git checkout"
}

repo_git() { git -C "$ROOT" "$@"; }

# repo_slug — `owner/name` of the origin remote.
repo_slug() {
  local url
  url="$(repo_git remote get-url origin)" || die "no origin remote in $ROOT"
  printf '%s\n' "$url" | sed -E 's#^(https://[^/]+/|git@[^:]+:|ssh://git@[^/]+/)##; s#\.git$##'
}

# check_version <version> — strict X.Y.Z[-pre].
check_version() {
  [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$ ]] \
    || die "invalid version '$1' (expected X.Y.Z or X.Y.Z-rc.1)"
}

# previous_tag — highest release tag (tags live on main; `--merged develop` misses them).
previous_tag() {
  repo_git tag --list 'v*' --sort=-v:refname | head -1
}

# cargo_version <ref> — `version = "..."` of the [package] in the ref's Cargo.toml.
cargo_version() {
  repo_git show "$1:Cargo.toml" \
    | sed -nE '/^version[[:space:]]*=[[:space:]]*"([^"]+)"/{s//\1/p;q}'
}

# ensure_worktree <path> <branch> <base-ref> — dedicated, clean worktree at base.
#   Existing path: must be clean, then `reset --hard` to the base.
#   Missing path: `git worktree add -B <branch>`.
ensure_worktree() {
  local wt="$1" branch="$2" base="$3"
  if [[ -d "$wt" ]]; then
    [[ -n "$(git -C "$wt" status --porcelain 2>/dev/null)" ]] \
      && die "worktree $wt is dirty — commit or clean it first (it is refused, never reset)"
    step "Reset worktree $wt to $base"
    git -C "$wt" fetch -q origin
    git -C "$wt" checkout -q "$branch"
    git -C "$wt" reset -q --hard "$base"
  else
    step "Create worktree $wt on $branch from $base"
    mkdir -p "$(dirname "$wt")"
    repo_git worktree add -q -B "$branch" "$wt" "$base"
  fi
}

# open_prs <base> — JSON array of open PRs against the base branch.
open_prs() {
  gh pr list --repo "$(repo_slug)" --base "$1" --state open \
    --json number,title,headRefName
}
