#!/usr/bin/env bash
# release-chain.sh <version> — stages 2-6 of a release, run AFTER the prep PR merged.
#
#   1. branch `release/v<version>` from origin/develop, merge main into it (-s ours),
#      PR -> main, wait for CI
#   2. merge to main with the MERGE method (main is merge-only — never squash)
#   3. pre-tag gate: `cargo package --allow-dirty` must exit 0 (#838) — otherwise no tag
#   4. tag `v<version>` on the main head, push
#   5. poll the tag's release run; on failure print the failed job's last 40 log lines
#   6. download the aarch64 tarball + checksums, verify sha256, install, assert --version
#
# Usage: scripts/release-chain.sh <version> [--repo <path>] [--worktrees-root <dir>]
#                                     [--skip-download] [--yes] [--dry-run]
#   --skip-download  stop after the release run succeeds (stage 5)
#   --yes            no per-stage confirmations
#   --dry-run         read-only checks + the plan
#
# Guards: the branch is `release/vX.Y.Z` WITH the slash; develop PRs merge squash,
# main merges with `--merge`; the tag is created only after `cargo package` passed.
# Any tarball fix must narrow `exclude`, NEVER a `[package] include` (drops src/).
set -euo pipefail
# shellcheck source=scripts/lib/release.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib/release.sh"

WORKTREES_ROOT=/opt/data/worktrees
SKIP_DOWNLOAD=false
TARGET_DIR="${CARGO_TARGET_DIR:-/opt/data/tmp/targets/release-chain}"
INSTALL_PATH=/opt/data/.local/bin/cora
ASSET="cora-aarch64-unknown-linux-gnu"

usage() { sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --repo) REPO="$2"; shift 2 ;;
    --worktrees-root) WORKTREES_ROOT="$2"; shift 2 ;;
    --skip-download) SKIP_DOWNLOAD=true; shift ;;
    --dry-run) DRY_RUN=true; shift ;;
    --yes|-y) YES=true; shift ;;
    -h|--help) usage 0 ;;
    -*) die "unknown flag '$1' (--help for usage)" ;;
    *) [[ -z "${VERSION:-}" ]] || die "unexpected argument '$1'"; VERSION="$1"; shift ;;
  esac
done
[[ -n "${VERSION:-}" ]] || usage 1

need git jq gh cargo sha256sum
check_version "$VERSION"
resolve_repo
SLUG="$(repo_slug)"
TAG="v$VERSION"
BRANCH="release/$TAG"            # WITH the slash — `release-$TAG` is rejected below
[[ "$BRANCH" == release/v* ]] || die "release branch must be release/vX.Y.Z, got $BRANCH"
WT="$WORKTREES_ROOT/cora-rel-$VERSION"

# ---------------------------------------------------------------- read-only
step "Fetch origin"
repo_git fetch -q --tags origin develop main

DEV_VERSION="$(cargo_version origin/develop)"
[[ "$DEV_VERSION" == "$VERSION" ]] \
  || die "origin/develop is at $DEV_VERSION, not $VERSION — merge the release-prep PR first"

EXISTING_TAG="$(repo_git ls-remote --tags origin "refs/tags/$TAG" "refs/tags/$TAG^{}")"
[[ -z "$EXISTING_TAG" ]] || die "tag $TAG already exists on origin — $VERSION is already tagged"

OPEN_MAIN_PR="$(open_prs main | jq -r --arg b "$BRANCH" '[.[] | select(.headRefName == $b) | .number][0] // ""')"

if $DRY_RUN; then
  cat <<EOF

[dry-run] plan for $VERSION
  repo        $SLUG   (worktree $WT)
  develop     at $DEV_VERSION ✓   tag $TAG: absent ✓   open PR $BRANCH -> main: ${OPEN_MAIN_PR:-none}
  stage 1     git switch -C $BRANCH origin/develop
              git merge -s ours origin/main   (keep the develop tree; conflict-free merge into main)
              git push -u --force-with-lease origin $BRANCH
              gh pr create --base main --head $BRANCH ; wait until CI is green
  stage 2     gh pr merge <n> --merge          (MERGE; never squash, never --admin)
  stage 3     cd $WT && cargo package --allow-dirty     (CARGO_TARGET_DIR=$TARGET_DIR) — must exit 0
  stage 4     git tag $TAG <main merge commit> ; git push origin $TAG
  stage 5     poll the Release run for $TAG until completed; on failure: --log-failed | tail -40
  stage 6     $( $SKIP_DOWNLOAD && echo "skipped (--skip-download)" || echo "gh release download $ASSET-$TAG.tar.gz + checksums-sha256.txt ; sha256sum -c ; install -> $INSTALL_PATH ; cora --version" )
EOF
  exit 0
fi

# ------------------------------------------------- stage 1: release branch
step "Stage 1: $BRANCH -> main"
ensure_worktree "$WT" "$BRANCH" origin/develop
git -C "$WT" fetch -q origin main

MAIN_ONLY="$(git -C "$WT" log --oneline --no-merges "HEAD..origin/main")"
if [[ -n "$MAIN_ONLY" ]]; then
  log "origin/main carries non-merge commits that develop does not have (their tree changes would be dropped by -s ours):"
  log "$MAIN_ONLY"
  confirm "merge main into $BRANCH with -s ours anyway"
fi
if git -C "$WT" merge-base --is-ancestor origin/main HEAD; then
  note "origin/main is already contained in develop — no -s ours merge needed"
else
  git -C "$WT" merge -q -s ours --no-verify --no-edit \
    -m "Merge main into $BRANCH (-s ours): keep the develop tree for $TAG" origin/main
fi
confirm "push $BRANCH and open the PR to main"
git -C "$WT" push -q -u --force-with-lease origin "$BRANCH"

PR="$(gh pr list --repo "$SLUG" --base main --head "$BRANCH" --state open --json number --jq '.[0].number // ""')"
if [[ -z "$PR" ]]; then
  PR_URL="$(gh pr create --repo "$SLUG" --base main --head "$BRANCH" \
    --title "chore(release): $TAG" \
    --body "Release $TAG: develop -> main. Merge with the **merge** method (main is merge-only). After merge: \`scripts/release-chain.sh $VERSION\` continues at the pre-tag gate.")"
  PR="${PR_URL##*/}"
fi
log "PR #$PR"

step "Stage 1b: wait for CI on #$PR"
for _ in $(seq 1 30); do
  N="$(gh pr checks "$PR" --repo "$SLUG" --json name 2>/dev/null | jq 'length' || echo 0)"
  [[ "$N" -gt 0 ]] && break
  sleep 20
done
gh pr checks "$PR" --repo "$SLUG" --watch --fail-fast --interval 30 >/dev/null \
  || die "CI is not green on #$PR — fix and re-run (the PR stays open)"

# ------------------------------------------------------ stage 2: merge to main
step "Stage 2: merge #$PR into main (merge method)"
confirm "merge #$PR into main with --merge"
gh pr merge "$PR" --repo "$SLUG" --merge \
  || die "merge failed (never bypass with --admin without explicit instruction)"
for _ in $(seq 1 30); do
  STATE="$(gh pr view "$PR" --repo "$SLUG" --json state,mergeCommit --jq '.state + " " + (.mergeCommit.oid // "")')"
  [[ "$STATE" == MERGED\ * ]] && break
  sleep 10
done
MAIN_SHA="${STATE#MERGED }"
[[ -n "$MAIN_SHA" && "$STATE" == MERGED\ * ]] || die "PR #$PR did not reach state MERGED ($STATE)"
repo_git fetch -q origin main
[[ "$(repo_git rev-parse origin/main)" == "$MAIN_SHA" ]] \
  || die "origin/main ($(git -C "$ROOT" rev-parse --short origin/main)) is not the merge commit $MAIN_SHA — something else landed on main"
MAIN_VERSION="$(cargo_version "$MAIN_SHA")"
[[ "$MAIN_VERSION" == "$VERSION" ]] || die "main's Cargo.toml is at $MAIN_VERSION, expected $VERSION"
log "main head: $MAIN_SHA (version $MAIN_VERSION)"

# ------------------------------------------------- stage 3: pre-tag gate (#838)
step "Stage 3: pre-tag gate — cargo package"
git -C "$WT" checkout -q --detach "$MAIN_SHA"
[[ -z "$(git -C "$WT" status --porcelain)" ]] || die "worktree $WT is dirty before packaging"
if ! (cd "$WT" && CARGO_TARGET_DIR="$TARGET_DIR" cargo package --allow-dirty); then
  die "cargo package failed — NOT tagging. Fix the package (narrow an exclude; never a [package] include, it drops src/), land the fix through develop + a new release PR, then re-run."
fi
log "cargo package: OK"

# ------------------------------------------------------------- stage 4: tag
step "Stage 4: tag $TAG on $MAIN_SHA"
confirm "create and push tag $TAG"
git -C "$WT" tag "$TAG" "$MAIN_SHA"
git -C "$WT" push -q origin "$TAG"

# ------------------------------------------------------- stage 5: release run
step "Stage 5: release run for $TAG"
RUN=""
for _ in $(seq 1 30); do
  RUN="$(gh run list --repo "$SLUG" --workflow release.yml --event push --branch "$TAG" \
    --json databaseId,headSha --jq '.[0] | select(.headSha == "'"$MAIN_SHA"'") | .databaseId' || true)"
  [[ -n "$RUN" ]] && break
  sleep 20
done
[[ -n "$RUN" ]] || die "no Release run appeared for $TAG on $MAIN_SHA within 10 min — check Actions"
log "run: https://github.com/$SLUG/actions/runs/$RUN"
CONCLUSION=""
for _ in $(seq 1 120); do   # 120 x 30s = 60 min
  CONCLUSION="$(gh run view "$RUN" --repo "$SLUG" --json status,conclusion --jq '.status + " " + (.conclusion // "")')"
  [[ "$CONCLUSION" == completed\ * ]] && break
  sleep 30
done
CONCLUSION="${CONCLUSION#completed }"
if [[ "$CONCLUSION" != "success" ]]; then
  log "release run $RUN ended: ${CONCLUSION:-timeout}. Failed job log (last 40 lines):"
  gh run view "$RUN" --repo "$SLUG" --log-failed 2>&1 | tail -40
  die "release run failed — the tag is pushed; fix and move the tag only after a new merge to main"
fi
log "release run: success"

# ----------------------------------------------------- stage 6: download + install
if $SKIP_DOWNLOAD; then
  log "stage 6 skipped (--skip-download)"
  exit 0
fi
step "Stage 6: download $ASSET-$TAG.tar.gz, verify, install"
DL="$(mktemp -d /opt/data/tmp/cora-download.XXXXXX)"
trap 'rm -rf "$DL"' EXIT
for _ in $(seq 1 30); do
  gh release view "$TAG" --repo "$SLUG" >/dev/null 2>&1 && break
  sleep 20
done
gh release download "$TAG" --repo "$SLUG" --dir "$DL" \
  --pattern "$ASSET-$TAG.tar.gz" --pattern "checksums-sha256.txt"
(cd "$DL" && grep -E " $ASSET-$TAG\.tar\.gz\$" checksums-sha256.txt | sha256sum -c -) \
  || die "sha256 mismatch for $ASSET-$TAG.tar.gz — not installing"
tar -xzf "$DL/$ASSET-$TAG.tar.gz" -C "$DL" cora
CURRENT="$("$INSTALL_PATH" --version 2>/dev/null || echo 'nothing installed')"
confirm "install the verified binary to $INSTALL_PATH (replaces: $CURRENT)"
install -m 0755 "$DL/cora" "$INSTALL_PATH"
INSTALLED_VERSION="$("$INSTALL_PATH" --version)"
[[ "$INSTALLED_VERSION" == "cora $VERSION" ]] || die "installed binary reports '$INSTALLED_VERSION', expected 'cora $VERSION'"
log "installed: $INSTALL_PATH ($INSTALLED_VERSION)"
log "next: scripts/fleet-rollout.sh $INSTALL_PATH <repo>..."
