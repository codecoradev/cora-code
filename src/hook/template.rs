/// Pre-commit hook template content (v2, #674; budget + heartbeat, #812).
///
/// 1. A staged diff that an agent (`cora.review_finalize`) or `cora review
///    --staged` already judged passes at once: `cora hook verify` exits 0.
/// 2. Otherwise the hook runs `cora review --staged --ci --severity major`
///    (an LLM when a key is configured, the deterministic checks otherwise)
///    inside a wall-clock budget: `CORA_REVIEW_TIMEOUT_SECONDS` per attempt
///    (default 900, clamped to >= 30) and `CORA_MAX_ATTEMPTS` attempts
///    (default 2, clamped to 1..=5). A heartbeat line every ~15s shows the
///    review is alive. Verdicts (exit 0 or 2) stop the retries; when every
///    attempt fails to complete, the hook still fails open (exit 0) — the
///    commit proceeds, but it is NOT a pass.
/// 3. Opt-in deterministic fast-fail (default OFF, #812): only when
///    `CORA_DETERMINISTIC_FAST_FAIL=1` or `hook.deterministic_fast_fail: true`
///    in `.cora.yaml`, a no-LLM pre-gate runs first and denies the commit on
///    blocking deterministic findings, skipping the intelligent review.
///
/// `cora review` exit codes: 0 = pass, 2 = blocking findings (deny the commit),
/// anything else = tooling error (the commit proceeds, but it is NOT a pass).
/// `cora hook verify` exit codes: 0 validated, 10 validated but blocking,
/// 11 not validated; an older cora without the subcommand exits 2 (a usage
/// error), which falls through to the full review.
pub const HOOK_TEMPLATE: &str = r#"#!/usr/bin/env bash
# cora-managed-hook
# cora pre-commit hook (v2) — installed by `cora hook install`.
# Run `cora hook uninstall` to remove.

set -uo pipefail

# Locate cora binary (prefer the one used to install the hook)
CORA_BIN="${CORA_BIN:-cora}"

# 1. The staged diff was already reviewed (by an agent or by `cora review --staged`).
"$CORA_BIN" hook verify --quiet
case $? in
    0)
        echo "✅ cora: staged diff already validated."
        exit 0
        ;;
    10)
        echo "❌ cora: the staged diff was reviewed and the verdict blocks the commit."
        echo "   Fix the findings, git add, and review again (see: cora hook verify)."
        exit 2
        ;;
esac
# 11 = not validated; any other code (an older cora) falls through to a full review.

# 2. Deterministic fast-fail — opt-in, DEFAULT OFF: the intelligent (LLM)
#    review below always runs unless this is explicitly turned on with
#    CORA_DETERMINISTIC_FAST_FAIL=1 or `hook.deterministic_fast_fail: true`
#    in .cora.yaml.
FAST_FAIL="${CORA_DETERMINISTIC_FAST_FAIL:-}"
if [ -z "$FAST_FAIL" ] && [ -f .cora.yaml ] \
   && grep -qE '^[[:space:]]*deterministic_fast_fail:[[:space:]]*(true|yes|on|1)([[:space:]]*(#.*)?)?$' .cora.yaml 2>/dev/null; then
    FAST_FAIL=1
fi
if [ "$FAST_FAIL" = "1" ]; then
    echo "⚡ cora: deterministic fast-fail is on — running the no-LLM pre-gate first."
    "$CORA_BIN" review --staged --ci --no-llm --severity major --format compact
    if [ $? -eq 2 ]; then
        echo "❌ cora: deterministic checks found blocking issues. Commit denied."
        echo "   The intelligent review was intentionally skipped (deterministic fast-fail is on)."
        exit 2
    fi
fi

# 3. Fallback: review the staged diff now, inside a wall-clock budget.
echo "🔍 Running cora review..."

# Budget (mirrors the CI action): a timeout of at least 30s per attempt and
# 1..5 attempts. Blank or non-numeric values fall back to the CI defaults.
REVIEW_TIMEOUT_SECONDS="${CORA_REVIEW_TIMEOUT_SECONDS:-900}"
case "$REVIEW_TIMEOUT_SECONDS" in ''|*[!0-9]*) REVIEW_TIMEOUT_SECONDS=900;; esac
[ "$REVIEW_TIMEOUT_SECONDS" -lt 30 ] && REVIEW_TIMEOUT_SECONDS=30
MAX_ATTEMPTS="${CORA_MAX_ATTEMPTS:-2}"
case "$MAX_ATTEMPTS" in ''|*[!0-9]*) MAX_ATTEMPTS=2;; esac
[ "$MAX_ATTEMPTS" -lt 1 ] && MAX_ATTEMPTS=1
[ "$MAX_ATTEMPTS" -gt 5 ] && MAX_ATTEMPTS=5
# macOS ships no `timeout` binary: run the review directly (still retried).
command -v timeout >/dev/null 2>&1 || timeout() { shift; "$@"; }

# Update the symbol index (incremental — fast, non-blocking)
"$CORA_BIN" index >/dev/null 2>&1 || true

code=1
for attempt in $(seq 1 "$MAX_ATTEMPTS"); do
    timeout "$REVIEW_TIMEOUT_SECONDS" "$CORA_BIN" review --staged --ci --severity major --format compact &
    review_pid=$!
    # Heartbeat: one line every ~15s while the review runs, killed afterwards
    # (wait + explicit kill; the bounded `sleep` child exits on its own).
    (
        elapsed=0
        while kill -0 "$review_pid" 2>/dev/null; do
            sleep 15
            elapsed=$((elapsed + 15))
            echo "⏳ cora review running… ${elapsed}s (attempt $attempt)"
        done
    ) &
    heartbeat_pid=$!
    start=$SECONDS
    wait "$review_pid"
    code=$?
    elapsed=$((SECONDS - start))
    kill "$heartbeat_pid" 2>/dev/null
    wait "$heartbeat_pid" 2>/dev/null
    echo "Attempt $attempt/$MAX_ATTEMPTS: exit=$code, ${elapsed}s"
    case $code in
        0|2) break ;; # a verdict (pass or blocking) is final; retry tooling errors only
    esac
done

case $code in
    0)
        echo "✅ cora review passed."
        exit 0
        ;;
    2)
        echo "❌ cora review found blocking issues. Commit denied."
        echo "   Fix the issues above; do not use --no-verify to get past a finding."
        exit 2
        ;;
    *)
        echo "⚠️  cora review did not complete (exit $code): that is not a pass."
        echo "   Review budget exhausted: $MAX_ATTEMPTS attempt(s) with a ${REVIEW_TIMEOUT_SECONDS}s wall-clock timeout each."
        echo "   Re-run: cora review --base <default-branch> --ci --severity major"
        echo "   and get a real verdict before pushing."
        exit 0
        ;;
esac
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_is_a_managed_v2_hook_with_both_tiers() {
        assert!(HOOK_TEMPLATE.starts_with("#!/usr/bin/env bash\n# cora-managed-hook\n"));
        assert!(HOOK_TEMPLATE.contains("hook verify --quiet"));
        assert!(HOOK_TEMPLATE.contains("review --staged --ci --severity major"));
    }

    #[test]
    fn template_denies_only_on_exit_2_or_10() {
        // The tooling-error branch must not deny (and must say it is no pass).
        assert!(HOOK_TEMPLATE.contains("that is not a pass"));
        // Three deny paths: `hook verify` exit 10, the opt-in no-LLM pre-gate,
        // and the review verdict exit 2.
        assert_eq!(HOOK_TEMPLATE.matches("exit 2").count(), 3);
        // An old cora (usage error 2 from `hook verify`) falls through.
        assert!(HOOK_TEMPLATE.contains("falls through to a full review"));
    }

    #[test]
    fn template_never_tells_users_to_bypass_a_finding() {
        assert!(HOOK_TEMPLATE.contains("do not use --no-verify to get past a finding"));
        assert!(!HOOK_TEMPLATE.contains("or run: git commit --no-verify"));
    }

    #[test]
    fn template_wraps_the_review_in_a_wall_clock_budget() {
        // Env overrides with the CI-action defaults, clamped to sane minimums.
        assert!(HOOK_TEMPLATE.contains("${CORA_REVIEW_TIMEOUT_SECONDS:-900}"));
        assert!(HOOK_TEMPLATE.contains("${CORA_MAX_ATTEMPTS:-2}"));
        assert!(HOOK_TEMPLATE.contains("-lt 30"));
        assert!(HOOK_TEMPLATE.contains("-lt 1"));
        assert!(HOOK_TEMPLATE.contains("-gt 5"));
        // `timeout` wraps the review; attempts print the required line.
        assert!(HOOK_TEMPLATE.contains("timeout \"$REVIEW_TIMEOUT_SECONDS\" \"$CORA_BIN\" review"));
        assert!(HOOK_TEMPLATE.contains("Attempt $attempt/$MAX_ATTEMPTS: exit=$code, ${elapsed}s"));
        // Verdicts are final; only tooling errors are retried.
        assert!(HOOK_TEMPLATE.contains("0|2) break"));
    }

    #[test]
    fn template_budget_exhaustion_still_fails_open() {
        // Every attempt failed: exit 0 with the "not a pass" wording plus the
        // budget that was exhausted.
        assert!(HOOK_TEMPLATE.contains("that is not a pass"));
        assert!(HOOK_TEMPLATE.contains(
            "Review budget exhausted: $MAX_ATTEMPTS attempt(s) with a ${REVIEW_TIMEOUT_SECONDS}s wall-clock timeout each."
        ));
        let fail_open_branch = HOOK_TEMPLATE
            .split_once("did not complete")
            .expect("fail-open branch")
            .1;
        assert!(fail_open_branch.contains("exit 0"));
        assert!(!fail_open_branch.contains("exit 2"));
    }

    #[test]
    fn template_has_a_heartbeat_watcher_and_leaves_no_orphans() {
        assert!(HOOK_TEMPLATE.contains("⏳ cora review running… ${elapsed}s (attempt $attempt)"));
        assert!(HOOK_TEMPLATE.contains("sleep 15"));
        // The watcher dies with the review: explicit kill + reaped via wait.
        assert!(HOOK_TEMPLATE.contains("while kill -0 \"$review_pid\" 2>/dev/null"));
        assert!(HOOK_TEMPLATE.contains("kill \"$heartbeat_pid\" 2>/dev/null"));
        assert!(HOOK_TEMPLATE.contains("wait \"$heartbeat_pid\" 2>/dev/null"));
    }

    #[test]
    fn template_deterministic_fast_fail_is_opt_in_and_default_off() {
        // Default (env unset): the gate variable stays empty, so the pre-gate
        // never runs unless explicitly enabled.
        assert!(HOOK_TEMPLATE.contains("FAST_FAIL=\"${CORA_DETERMINISTIC_FAST_FAIL:-}\""));
        // The .cora.yaml fallback only matches an explicit true-ish value;
        // commented-out or `false` lines never enable it.
        assert!(HOOK_TEMPLATE.contains("deterministic_fast_fail:[[:space:]]*(true|yes|on|1)"));
        assert!(HOOK_TEMPLATE.contains("review --staged --ci --no-llm --severity major"));
        assert!(HOOK_TEMPLATE.contains("The intelligent review was intentionally skipped"));
    }
}
