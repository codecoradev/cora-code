#!/usr/bin/env bash
# qa-sandbox.sh <version|dev> — gotcha #30 suite as one command, against the release binary.
#
#   Builds the release binary (same features as CI), copies it aside and runs it on
#   throwaway repositories: grep from the root, from a subdirectory, from a non-project
#   directory, and cross-project isolation (a sibling repo's files must stay invisible,
#   ignored trees such as `.dart_tool/` must not leak).
#
# Usage: scripts/qa-sandbox.sh <version|dev> [--repo <path>] [--target-dir <dir>] [--no-bundled-model]
#                                     [--keep] [--dry-run]
#   <version>          assert the built binary reports exactly this version
#   dev                no version assertion
#   --target-dir       CARGO_TARGET_DIR (default /opt/data/tmp/targets/qa-sandbox)
#   --no-bundled-model build without the `bundled-model` feature (no model download)
#   --keep             keep the sandbox directory
#   --dry-run           print the plan; build nothing, create nothing
#
# Exits non-zero on any FAIL. The sandbox runs under its own CODECORA_HOME, so the real
# cora index is never touched.
set -euo pipefail
# shellcheck source=scripts/lib/release.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib/release.sh"

TARGET_DIR=/opt/data/tmp/targets/qa-sandbox
SANDBOX_ROOT=/opt/data/tmp
KEEP=false
BUNDLED_MODEL=true
MODE=""

usage() { sed -n '2,19p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --repo) REPO="$2"; shift 2 ;;
    --target-dir) TARGET_DIR="$2"; shift 2 ;;
    --no-bundled-model) BUNDLED_MODEL=false; shift ;;
    --keep) KEEP=true; shift ;;
    --dry-run) DRY_RUN=true; shift ;;
    -h|--help) usage 0 ;;
    -*) die "unknown flag '$1' (--help for usage)" ;;
    *) [[ -z "$MODE" ]] || die "unexpected argument '$1'"; MODE="$1"; shift ;;
  esac
done
[[ -n "$MODE" ]] || usage 1
[[ "$MODE" == "dev" ]] || check_version "$MODE"

need git jq cargo
resolve_repo

# ------------------------------------------------------------------ plan
if $DRY_RUN; then
  FEATURES="tree-sitter"
  $BUNDLED_MODEL && FEATURES+=",bundled-model"
  cat <<EOF

[dry-run] plan (version: $MODE)
  build     cargo build --release --features $FEATURES   CARGO_TARGET_DIR=$TARGET_DIR
  copy      -> $TARGET_DIR/qa-sandbox/cora ; assert --version
  sandbox   mktemp -d $SANDBOX_ROOT/qa-sandbox.XXXXXX   CODECORA_HOME=<sandbox>/home
  check 1   cora index in repo_a and repo_b (siblings)                    -> exit 0
  check 2   grep from repo_a root                                      -> hits > 0
  check 3   grep from repo_a/src (subdirectory)                         -> hits > 0, no crash
  check 4   grep from <sandbox>/non-project (no git)                    -> exit 0, no panic
  check 5   cross-project: repo_a cannot see repo_b's marker (and vice versa) -> 0 hits
  check 6   ignored trees: repo_b/.dart_tool marker (pubspec.yaml present) -> 0 hits
EOF
  exit 0
fi

need cargo mktemp

# ------------------------------------------------------------------ build
step "Build release binary"
export CARGO_TARGET_DIR="$TARGET_DIR"
FEATURES=(tree-sitter)
if $BUNDLED_MODEL; then
  FEATURES+=(bundled-model)
  if [[ -z "${CORA_BUNDLED_MODEL_DIR:-}" ]]; then
    export CORA_BUNDLED_MODEL_DIR="$TARGET_DIR/bundled-model"
    if [[ ! -f "$CORA_BUNDLED_MODEL_DIR/model.safetensors" ]]; then
      "$ROOT/scripts/fetch-model.sh" "$CORA_BUNDLED_MODEL_DIR"
    fi
  fi
fi
CHECKOUT_VERSION="$(sed -nE '/^version[[:space:]]*=[[:space:]]*"([^"]+)"/{s//\1/p;q}' "$ROOT/Cargo.toml")"
if [[ "$MODE" != "dev" ]]; then
  [[ "$CHECKOUT_VERSION" == "$MODE" ]] \
    || die "checkout is at $CHECKOUT_VERSION, asked for $MODE — pass the checkout's version or 'dev'"
fi
(cd "$ROOT" && cargo build --release --features "$(IFS=,; echo "${FEATURES[*]}")")
BIN_DIR="$TARGET_DIR/qa-sandbox/$MODE"
mkdir -p "$BIN_DIR"
cp "$CARGO_TARGET_DIR/release/cora" "$BIN_DIR/cora"
BIN="$BIN_DIR/cora"

PASS=0
FAIL=0
RESULTS=()
check() { # check <name> <ok:true|false> <detail>
  local name="$1" ok="$2" detail="${3:-}"
  if [[ "$ok" == true ]]; then PASS=$((PASS + 1)); RESULTS+=("PASS"); else FAIL=$((FAIL + 1)); RESULTS+=("FAIL"); fi
  printf '%s  %-44s %s\n' "${RESULTS[-1]}" "$name" "$detail"
}

step "Binary version"
BIN_VERSION="$("$BIN" --version 2>&1 | head -1 || true)"
if [[ "$MODE" == "dev" ]]; then
  check "cora --version runs" "$(grep -qE '^cora [0-9]+\.[0-9]+\.[0-9]+' <<<"$BIN_VERSION" && echo true || echo false)" "$BIN_VERSION"
else
  check "cora --version == $MODE" "$([[ "$BIN_VERSION" == "cora $MODE" ]] && echo true || echo false)" "$BIN_VERSION"
fi

# ----------------------------------------------------------------- sandbox
step "Sandbox"
SB="$(mktemp -d "$SANDBOX_ROOT/qa-sandbox.XXXXXX")"
export CODECORA_HOME="$SB/home"
mkdir -p "$CODECORA_HOME"
cleanup() { if $KEEP; then log "kept: $SB"; else rm -rf "$SB"; fi; }
trap cleanup EXIT
log "sandbox: $SB (CODECORA_HOME=$CODECORA_HOME)"

seed_repo() { # seed_repo <dir> <marker> [dart]
  local dir="$1" marker="$2"
  mkdir -p "$dir/src"
  git -C "$dir" init -q
  printf '[package]\nname = "sb_%s"\nversion = "0.1.0"\nedition = "2021"\n' "$(basename "$dir")" > "$dir/Cargo.toml"
  printf 'pub fn alpha() -> u32 {\n    // %s\n    7\n}\n' "$marker" > "$dir/src/lib.rs"
  git -C "$dir" add -A
  git -C "$dir" -c user.name=qa -c user.email=qa@example.invalid commit -qm "seed"
}
seed_repo "$SB/repo_a" "qa_sandbox_marker_alpha"
seed_repo "$SB/repo_b" "qa_sandbox_marker_beta"
# repo_b is a Dart project with an ignored generated tree.
printf 'name: sb_b\n' > "$SB/repo_b/pubspec.yaml"
mkdir -p "$SB/repo_b/.dart_tool"
printf '// qa_sandbox_marker_dart_leak\n' > "$SB/repo_b/.dart_tool/generated.dart"
git -C "$SB/repo_b" add -A
git -C "$SB/repo_b" -c user.name=qa -c user.email=qa@example.invalid commit -qm "dart"
mkdir -p "$SB/non-project/nested"

# cora_run <cwd> args... — prints hit lines, sets RC and ERR
declare RC=0 ERR=""
cora_run() {
  local cwd="$1"; shift
  ERR="$(cd "$cwd" && "$BIN" "$@" > "$SB/.out" 2> "$SB/.err" && echo ok || echo "exit $?")"
  RC=0
  [[ "$ERR" == "ok" ]] || RC="${ERR#exit }"
  ERR="$(cat "$SB/.err")"
  cat "$SB/.out"
}
hits() { grep -c . <<<"$1" || true; }

step "cora index"
OUT_A="$(cora_run "$SB/repo_a" index)"; RC_A=$RC; ERR_A="$ERR"
check "index repo_a" "$([[ $RC_A -eq 0 ]] && echo true || echo false)" "exit=$RC_A $(tail -1 <<<"$OUT_A$ERR_A")"
OUT_B="$(cora_run "$SB/repo_b" index)"; RC_B=$RC; ERR_B="$ERR"
check "index repo_b" "$([[ $RC_B -eq 0 ]] && echo true || echo false)" "exit=$RC_B $(tail -1 <<<"$OUT_B$ERR_B")"
sym_a="$(cora_run "$SB/repo_a" index --stats)"
NA="$(sed -nE 's/^ *Total symbols: +([0-9]+).*/\1/p' <<<"$sym_a")"
check "repo_a index is non-empty" "$([[ "$NA" -gt 0 ]] && echo true || echo false)" "symbols=$NA"
exp_a="$(cora_run "$SB/repo_a" explore)"
check "repo_a symbol search sees only its own symbol" \
  "$([[ $RC -eq 0 ]] && grep -q 'function alpha' <<<"$exp_a" && ! grep -qiE 'repo_b|beta' <<<"$exp_a" && echo true || echo false)" \
  "$(grep -cE '^\s*function ' <<<"$exp_a") function(s)"
exp_b="$(cora_run "$SB/repo_b" explore)"
check "repo_b symbol search sees only its own source" \
  "$([[ $RC -eq 0 ]] && grep -q 'function alpha' <<<"$exp_b" && ! grep -qiE 'generated|dart_tool|repo_a' <<<"$exp_b" && echo true || echo false)" \
  "$(grep -cE '^\s*function ' <<<"$exp_b") function(s)"

step "grep from the repo root"
OUT="$(cora_run "$SB/repo_a" grep qa_sandbox_marker_alpha)"; N="$(hits "$OUT")"
check "grep from root finds the marker" "$([[ $RC -eq 0 && $N -gt 0 ]] && echo true || echo false)" "exit=$RC hits=$N"
check "grep from root: paths relative to the repo" \
  "$(grep -qE '^src/lib\.rs:[0-9]+:' <<<"$OUT" && echo true || echo false)" "first: $(head -1 <<<"$OUT")"

step "grep from a subdirectory"
OUT="$(cora_run "$SB/repo_a/src" grep qa_sandbox_marker_alpha)"; N="$(hits "$OUT")"
check "grep from src/ finds the marker" "$([[ $RC -eq 0 && $N -gt 0 ]] && echo true || echo false)" "exit=$RC hits=$N"
check "grep from src/: no crash" "$([[ $RC -le 1 && "$ERR" != *panicked* ]] && echo true || echo false)" "exit=$RC"

step "grep from a non-project directory"
OUT="$(cora_run "$SB/non-project/nested" grep qa_sandbox_marker_alpha)"
check "grep outside any project: exit 0, no panic" \
  "$([[ $RC -eq 0 && "$ERR" != *panicked* ]] && echo true || echo false)" "exit=$RC hits=$(hits "$OUT") $(tail -1 <<<"$ERR")"

step "cross-project isolation"
OUT="$(cora_run "$SB/repo_a" grep qa_sandbox_marker_beta)"; N="$(hits "$OUT")"
check "repo_a does not see repo_b's files" "$([[ $RC -le 1 && $N -eq 0 ]] && echo true || echo false)" "exit=$RC hits=$N"
OUT="$(cora_run "$SB/repo_b" grep qa_sandbox_marker_alpha)"; N="$(hits "$OUT")"
check "repo_b does not see repo_a's files" "$([[ $RC -le 1 && $N -eq 0 ]] && echo true || echo false)" "exit=$RC hits=$N"

step "ignored generated trees"
OUT="$(cora_run "$SB/repo_b" grep qa_sandbox_marker_dart_leak)"; N="$(hits "$OUT")"
check ".dart_tool/ marker is ignored (no leak)" "$([[ $RC -le 1 && $N -eq 0 ]] && echo true || echo false)" "exit=$RC hits=$N"
OUT="$(cora_run "$SB/repo_b" grep qa_sandbox_marker_beta)"; N="$(hits "$OUT")"
check "repo_b own source still searchable" "$([[ $RC -eq 0 && $N -gt 0 ]] && echo true || echo false)" "exit=$RC hits=$N"

step "Result: $PASS passed, $FAIL failed"
[[ $FAIL -eq 0 ]]
