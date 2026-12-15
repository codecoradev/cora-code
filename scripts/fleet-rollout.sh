#!/usr/bin/env bash
# fleet-rollout.sh <binary-path> <repo>... — roll a cora binary out across repositories.
#
#   Per repository: `<binary> hook install` (the #850 installer REPLACES the previous
#   cora hook — old-template repos need one clean re-install), `<binary> install`
#   (refreshes the MCP registrations), then verify `.git/hooks/pre-commit` carries
#   >= 4 `FAST_FAIL` markers and exactly one shebang line.
#
# Usage: scripts/fleet-rollout.sh <binary-path> <repo>... [--skip <repo>]... [--roots <dir,list>]
#   <repo>     a checkout path, or a name resolved under --roots (default /opt/data/github)
#   --skip     never touch this repo (name or path); repeatable
#   --repo <path>  add a target (same as a positional repo)
#   --dry-run   guards + read-only verification + `<binary> install --dry-run`; changes nothing
#
# Only repo checkouts are touched: a git worktree (`.git` file, another session's
# checkout) is skipped, never operated on.
set -euo pipefail
# shellcheck source=scripts/lib/release.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib/release.sh"

ROOTS="/opt/data/github"
SKIP=()
TARGETS=()
BIN=""

usage() { sed -n '2,16p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --repo) TARGETS+=("$2"); shift 2 ;;
    --skip) SKIP+=("$2"); shift 2 ;;
    --roots) ROOTS="$2"; shift 2 ;;
    --dry-run) DRY_RUN=true; shift ;;
    -h|--help) usage 0 ;;
    -*) die "unknown flag '$1' (--help for usage)" ;;
    *) if [[ -z "$BIN" ]]; then BIN="$1"; else TARGETS+=("$1"); fi; shift ;;
  esac
done
[[ -n "$BIN" && ${#TARGETS[@]} -gt 0 ]] || usage 1

need git
[[ -x "$BIN" ]] || die "binary '$BIN' is not an executable"
BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
BIN_VERSION="$("$BIN" --version 2>&1)" || die "binary does not run: $BIN_VERSION"

skipped() { # skipped <name-or-path>
  local t="$1" s
  for s in ${SKIP[@]+"${SKIP[@]}"}; do
    [[ "$s" == "$t" || "$s" == "$(basename "$t")" ]] && return 0
  done
  return 1
}

resolve_target() { # resolve_target <name-or-path> -> prints the path, or returns 1
  local t="$1" cand r
  if [[ -d "$t" ]]; then realpath "$t"; return 0; fi
  local found=() roots=()
  IFS=, read -ra roots <<<"$ROOTS"
  for r in "${roots[@]}"; do
    [[ -d "$r" ]] || continue
    while IFS= read -r cand; do found+=("$cand"); done \
      < <(find "$r" -mindepth 1 -maxdepth 4 -type d -name "$t" 2>/dev/null)
  done
  # several same-named directories (skills, landing pages): only a repo checkout counts
  local checkouts=() c
  for c in "${found[@]}"; do is_checkout "$c" && checkouts+=("$c"); done
  [[ ${#checkouts[@]} -eq 1 ]] || return 1
  found=("${checkouts[0]}")
  printf '%s\n' "${found[0]}"
}

# is_checkout <path> — a real repository checkout (`.git` directory), not a worktree.
is_checkout() {
  local p="$1"
  [[ -d "$p/.git" ]] || return 1
  [[ "$p" != */worktrees/* ]] || return 1
  [[ "$(git -C "$p" rev-parse --git-common-dir 2>/dev/null)" == ".git" ]]
}

hook_file() { # hook_file <path> — the pre-commit git runs for this repo
  local hp
  if hp="$(git -C "$1" config --get core.hooksPath)" && [[ -n "$hp" ]]; then
    [[ "$hp" == /* ]] || hp="$1/$hp"
    printf '%s/pre-commit\n' "$hp"
    return 0
  fi
  hd="$(git -C "$1" rev-parse --git-dir)" || return 1
  [[ "$hd" == /* ]] || hd="$1/$hd"
  printf '%s/pre-commit\n' "$hd"
}

ROWS=()
BAD=0
add_row() { # add_row <repo> <hook> <markers> <mcp>
  local hook="$2" mcp="$4"
  if [[ "$hook" == "yes" && "$mcp" == "ok" ]]; then :; else BAD=$((BAD + 1)); fi
  ROWS+=("$(printf '%-44s | %-13s | %-16s | %s' "$1" "$hook" "$3" "$mcp")")
}

log "binary: $BIN ($BIN_VERSION)"
if $DRY_RUN; then log "[dry-run] nothing will be changed"; fi

for t in "${TARGETS[@]}"; do
  if skipped "$t"; then add_row "$t" "skipped" "-" "-"; continue; fi
  if ! p="$(resolve_target "$t")"; then add_row "$t" "NOT FOUND" "-" "-"; continue; fi
  if skipped "$p"; then add_row "$(basename "$p")" "skipped" "-" "-"; continue; fi
  name="$(basename "$p")"
  if ! is_checkout "$p"; then add_row "$name" "NOT A CHECKOUT" "-" "-"; continue; fi
  hook="$(hook_file "$p")"

  # ---- hook: `<binary> hook install` replaces the previous cora hook
  if $DRY_RUN; then
    log "[dry-run] (cd $p && $BIN hook install)"
  else
    (cd "$p" && "$BIN" hook install >/dev/null) || { add_row "$name" "hook install FAILED" "-" "-"; continue; }
  fi
  markers="-"; hook_state="MISSING"
  if [[ -f "$hook" ]]; then
    markers="$(grep -c FAST_FAIL "$hook" || true)"
    shebangs="$(grep -c '^#!' "$hook" || true)"
    if [[ "$markers" -ge 4 && "$shebangs" -eq 1 ]] && grep -q 'cora-managed-hook' "$hook"; then
      hook_state="yes"
    else
      hook_state="VERIFY FAILED ($markers markers, $shebangs shebangs)"
    fi
    if $DRY_RUN; then hook_state="currently $hook_state"; fi
  elif $DRY_RUN; then
    hook_state="currently absent"
  fi

  # ---- MCP registrations: `<binary> install --force` overwrites the existing cora entry
  mcp_args=(install --force --no-instructions)
  if $DRY_RUN; then
    log "[dry-run] (cd $p && $BIN ${mcp_args[*]} --dry-run)"
    (cd "$p" && "$BIN" "${mcp_args[@]}" --dry-run >/dev/null) && mcp="currently ok" || mcp="currently FAILED"
  else
    (cd "$p" && "$BIN" "${mcp_args[@]}" >/dev/null) && mcp=ok || mcp="install FAILED"
  fi
  add_row "$name" "$hook_state" "$markers" "$mcp"
done

printf '\n%-44s | %-13s | %-16s | %s\n' "repo" "hook replaced" "fast-fail markers" "mcp ok"
printf '%s\n' "$(printf '%-.0s' {1..88} | tr ' ' '-')"
printf '%s\n' "${ROWS[@]}"
if $DRY_RUN; then exit 0; fi
[[ $BAD -eq 0 ]]
