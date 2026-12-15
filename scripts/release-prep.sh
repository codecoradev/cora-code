#!/usr/bin/env bash
# release-prep.sh <version> — stage 1 of a release: prepare the version-bump PR.
#
#   1. dedicated worktree  /opt/data/worktrees/cora-rel-<version> from origin/develop
#   2. gap-check           merged PRs since the previous tag vs CHANGELOG references
#   3. version bump        Cargo.toml, `cargo update -w`, README.md, docs/installation.md
#   4. CHANGELOG scaffold  `## [<version>] - <today>` with PR titles as placeholders
#   5. commit (--no-verify, release-prep convention), push, PR -> develop
#
# Usage: scripts/release-prep.sh <version> [--repo <path>] [--worktrees-root <dir>]
#                                  [--dry-run] [--yes]
#   --dry-run  print the gap-check and the plan; create nothing
#   --yes      do not pause for the CHANGELOG review gate
set -euo pipefail
# shellcheck source=scripts/lib/release.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib/release.sh"

WORKTREES_ROOT=/opt/data/worktrees
MUTATED=false

usage() { sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --repo) REPO="$2"; shift 2 ;;
    --worktrees-root) WORKTREES_ROOT="$2"; shift 2 ;;
    --dry-run) DRY_RUN=true; shift ;;
    --yes|-y) YES=true; shift ;;
    -h|--help) usage 0 ;;
    -*) die "unknown flag '$1' (--help for usage)" ;;
    *) [[ -z "${VERSION:-}" ]] || die "unexpected argument '$1'"; VERSION="$1"; shift ;;
  esac
done
[[ -n "${VERSION:-}" ]] || usage 1

need git jq gh
$DRY_RUN || need cargo
check_version "$VERSION"
resolve_repo
SLUG="$(repo_slug)"
BRANCH="chore/v$VERSION"
WT="$WORKTREES_ROOT/cora-rel-$VERSION"
today() { date +%F; }

on_error() {
  local rc=$?
  if $MUTATED && ! $DRY_RUN; then
    printf '\nFailed after mutating %s. Inspect it, or drop it:\n  git -C %s status\n  git -C %s reset --hard origin/develop\n' "$WT" "$WT" "$WT" >&2
  fi
  exit "$rc"
}
trap on_error EXIT

# ---------------------------------------------------------------- read-only
step "Fetch origin"
repo_git fetch -q --tags origin develop main

PREV_TAG="$(previous_tag)"
[[ -n "$PREV_TAG" ]] || die "no release tag merged into origin/develop — cannot determine the previous version"
OLD="${PREV_TAG#v}"
[[ "v$VERSION" != "$PREV_TAG" ]] || die "v$VERSION is already the latest tag on develop"
repo_git rev-parse -q --verify "refs/tags/v$VERSION" >/dev/null \
  && die "tag v$VERSION already exists — $VERSION was already released"

DEV_VERSION="$(cargo_version origin/develop)"
[[ "$DEV_VERSION" == "$OLD" ]] \
  || die "develop is at $DEV_VERSION but the latest tag is $PREV_TAG — resolve the mismatch by hand"

step "Gap-check: PRs merged since $PREV_TAG vs CHANGELOG on develop"
CHANGELOG_DEV="$(repo_git show origin/develop:CHANGELOG.md)"
declare -a MISSING_PRS=() MISSING_TITLES=() MERGED_PRS=()
while IFS=$'\t' read -r pr title; do
  MERGED_PRS+=("$pr")
  if grep -qE "#${pr}([^0-9]|$)" <<<"$CHANGELOG_DEV"; then continue; fi
  MISSING_PRS+=("$pr"); MISSING_TITLES+=("$title")
done < <(
  # positional capture: some jq builds ship without named-capture support
  gh api "repos/$SLUG/compare/$PREV_TAG...develop" --paginate --jq '
    .commits[].commit.message | split("\n")[0]
    | match("\\(#([0-9]+)\\)\\s*$").captures[0].string as $pr
    | [($pr | ltrimstr("#")), .] | @tsv'
)
note "merged since $PREV_TAG: ${MERGED_PRS[*]:-none}"
if [[ ${#MISSING_PRS[@]} -gt 0 ]]; then
  note "MISSING from CHANGELOG (write these entries before merging the prep PR):"
  for i in "${!MISSING_PRS[@]}"; do note "  (#${MISSING_PRS[$i]}) ${MISSING_TITLES[$i]% (#*}"; done
else
  note "every merged PR is referenced in CHANGELOG.md"
fi

step "Guard: open release PR for $VERSION"
EXISTING="$(open_prs develop | jq -r --arg b "$BRANCH" --arg v "v$VERSION" \
  '.[] | select(.headRefName == $b or (.title | contains($v))) | "#\(.number) \(.title) (\(.headRefName))"')"
[[ -z "$EXISTING" ]] || die "a release PR for $VERSION already exists: $EXISTING"

CRATE="$(repo_git show origin/develop:Cargo.toml | sed -nE '/^name[[:space:]]*=/{s/.*"(.*)".*/\1/p;q}')"

# ------------------------------------------------------------------ plan
if $DRY_RUN; then
  cat <<EOF

[dry-run] plan
  worktree   $WT  ($BRANCH from origin/develop)
  bump       $OLD -> $VERSION
               Cargo.toml            ^version = "$OLD"  (exact line)
               cargo update -w       Cargo.lock package "$CRATE"
               README.md, docs/installation.md   v$OLD -> v$VERSION
               assert: zero "$OLD" refs left in Cargo.toml, README.md, docs/installation.md;
                       Cargo.lock package "$CRATE" at $VERSION
  changelog  insert '## [$VERSION] - $(today)' above '## [$OLD]', entries scaffolded
             from PR titles (placeholders; wording is yours)
  commit     chore(release): v$VERSION   (--no-verify: release-prep convention)
  push       origin $BRANCH
  pr         $BRANCH -> develop
EOF
  exit 0
fi

# ------------------------------------------------------------------ mutate
ensure_worktree "$WT" "$BRANCH" origin/develop
MUTATED=true

step "Version bump $OLD -> $VERSION"
grep -qE "^version = \"$OLD(\.0)*\"" "$WT/Cargo.toml" \
  || die "Cargo.toml has no exact 'version = \"$OLD\"' line"
sed -i -E "s/^version = \"$OLD(\.0)*\"\$/version = \"$VERSION\"/" "$WT/Cargo.toml"
for f in README.md docs/installation.md; do
  sed -i "s/v$OLD/v$VERSION/g" "$WT/$f"
done
(cd "$WT" && cargo update -w -q)

step "Assert zero stale $OLD references"
STALE=false
for f in Cargo.toml README.md docs/installation.md; do
  if grep -nE "(^|[^0-9.])$OLD([^0-9]|\$)" "$WT/$f"; then STALE=true; fi
done
LOCK_VERSION="$(awk -v n="$CRATE" '/^\[\[package\]\]/{inpkg=0} $0 == "name = \"" n "\"" {inpkg=1} inpkg && /^version = /{sub(/^version = /, ""); print; exit}' "$WT/Cargo.lock")"
[[ "$LOCK_VERSION" == "\"$VERSION\"" ]] || { note "Cargo.lock: package $CRATE is at $LOCK_VERSION, expected $VERSION"; STALE=true; }
$STALE && die "stale $OLD references remain — fix them by hand in $WT"

step "CHANGELOG scaffold"
SCAFFOLD="$(mktemp)"
{
  printf '## [%s] - %s\n\n' "$VERSION" "$(today)"
  declare -A groups=()
  for i in "${!MISSING_PRS[@]}"; do
    title="${MISSING_TITLES[$i]}"
    case "$title" in
      feat*) sec="Added" ;; fix*) sec="Fixed" ;; docs*) sec="Docs" ;; *) sec="Changed" ;;
    esac
    groups["$sec"]+="${groups[$sec]:+$'\n'}- **${title%% (*}** (#${MISSING_PRS[$i]}) — TODO: describe the user-visible change.\n"
  done
  for sec in Added Fixed Changed Docs; do
    [[ -n "${groups[$sec]:-}" ]] || continue
    printf '### %s\n\n%b\n' "$sec" "${groups[$sec]}"
  done
} > "$SCAFFOLD"
LINE="$(grep -n '^## \[' "$WT/CHANGELOG.md" | head -1 | cut -d: -f1)"
[[ -n "$LINE" ]] || die "no '## [' section heading in CHANGELOG.md"
awk -v n="$LINE" -v f="$SCAFFOLD" 'NR == n { while ((getline l < f) > 0) print l } { print }' \
  "$WT/CHANGELOG.md" > "$SCAFFOLD.new" && mv "$SCAFFOLD.new" "$WT/CHANGELOG.md"
rm -f "$SCAFFOLD"
git -C "$WT" diff --stat

if ! $YES; then
  printf '\n----- CHANGELOG scaffold -----\n'
  git -C "$WT" diff -U0 -- CHANGELOG.md | sed -n '/^+/p'
  printf '-------------------------------\n'
  confirm "Review/EDIT $WT/CHANGELOG.md (placeholders marked TODO), then commit + push + open the PR"
fi

step "Commit"
git -C "$WT" add Cargo.toml Cargo.lock README.md docs/installation.md CHANGELOG.md
git -C "$WT" commit -q --no-verify \
  -m "chore(release): v$VERSION" \
  -m "Bump $OLD -> $VERSION: Cargo.toml, Cargo.lock (cargo update -w), README and installation pins; scaffold the CHANGELOG section.

Committed with --no-verify: release-prep convention (version and docs only, no feature code to review).
Gap-check — PRs merged since $PREV_TAG: ${MERGED_PRS[*]:-none}; CHANGELOG entries to write: ${MISSING_PRS[*]:-none}."

step "Push + PR"
git -C "$WT" push -q -u origin "$BRANCH"
PR_URL="$(gh pr create --repo "$SLUG" --base develop --head "$BRANCH" \
  --title "chore(release): v$VERSION" \
  --body "Release prep for v$VERSION (from $PREV_TAG).

## Before merge
- [ ] CHANGELOG \`[$VERSION]\` section written (scaffold holds placeholders)
- [ ] \`scripts/qa-sandbox.sh $VERSION\` PASS
- [ ] CI green

Merged since $PREV_TAG: ${MERGED_PRS[*]:-none} — entries missing at prep time: ${MISSING_PRS[*]:-none}")"
MUTATED=false
log "PR: $PR_URL"
log "Next: scripts/qa-sandbox.sh $VERSION, merge the prep PR (squash), then scripts/release-chain.sh $VERSION"
