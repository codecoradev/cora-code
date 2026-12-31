use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tracing::debug;

use crate::hook::template::HOOK_TEMPLATE;

/// Sentinel line that opens the cora-managed hook (current template) and the
/// header cora writes when appending itself below a foreign hook.
const CORA_HOOK_SENTINEL: &str = "# cora-managed-hook";

/// Header cora writes between a kept foreign hook and its own managed section.
const MANAGED_SECTION_HEADER: &str =
    "# cora-managed-hook — the section below was added by `cora hook install`";

/// Substring every cora-authored hook carries, current or template-era: the
/// v1 repo hook ("… installed by `cora hook install`") and the v1 global
/// git-template hook ("… installed globally via git template") both say
/// "cora pre-commit hook". Hooks carrying it are cora's own and are replaced
/// wholesale instead of being wrapped a second time — a hook that exits (and
/// every v1 hook ends in `exit 0`) would make an appended section unreachable.
const CORA_HOOK_MARK: &str = "cora pre-commit hook";

/// Backup name install keeps so uninstall can restore the state that preceded
/// the managed section. The only backup name install and uninstall both use.
const BACKUP_NAME: &str = "pre-commit.pre-cora.bak";

/// Is `content` (wholly or partly) a hook written by cora?
fn is_cora_hook(content: &str) -> bool {
    content.contains(CORA_HOOK_SENTINEL) || content.contains(CORA_HOOK_MARK)
}

/// Byte offset of the managed section: the first line that opens with the
/// sentinel. `None` when the file carries no sentinel (a wholly pre-sentinel
/// cora hook, v1).
fn managed_section_start(content: &str) -> Option<usize> {
    let mut offset = 0;
    for line in content.lines() {
        if line.starts_with(CORA_HOOK_SENTINEL) {
            return Some(offset);
        }
        offset += line.len() + 1;
    }
    None
}

/// The hook state that preceded the managed section: everything above the
/// sentinel line, without the blank separator. `None` when only a shebang (or
/// nothing) sits there — the file is managed content only, so uninstall
/// removes it instead of restoring.
fn preceding_content(content: &str) -> Option<&str> {
    let start = managed_section_start(content)?;
    let prefix = content[..start].trim_end();
    if prefix.is_empty() || (prefix.starts_with("#!") && !prefix.contains('\n')) {
        return None;
    }
    Some(prefix)
}

/// What `install` should do with an existing `pre-commit`, if any.
enum InstallPlan {
    /// No existing hook: write the template.
    Fresh,
    /// A cora hook is there (template-era or a managed section): replace the
    /// whole file with the current template so the shebang stays on line 1 and
    /// the script runs from the top. `preceding` is the state to back up for
    /// uninstall; `None` when the file was managed content only.
    Replace { preceding: Option<String> },
    /// A foreign hook: keep it and append the managed section below it.
    Append { existing: String },
}

fn plan_install(existing: Option<&str>) -> InstallPlan {
    let Some(existing) = existing else {
        return InstallPlan::Fresh;
    };
    if !is_cora_hook(existing) {
        return InstallPlan::Append {
            existing: existing.to_string(),
        };
    }
    let preceding = if managed_section_start(existing).is_some() {
        // The file above the sentinel is the state to restore on uninstall;
        // when only a shebang sits there the file is managed content only.
        preceding_content(existing).map(str::to_string)
    } else {
        // No sentinel: the whole file is a pre-sentinel cora hook (v1) and is
        // itself the state that preceded the section now being installed.
        Some(existing.to_string())
    };
    InstallPlan::Replace { preceding }
}

fn foreign_hook_warning() -> String {
    format!(
        "{} An existing pre-commit hook that is not cora's was kept: the cora hook was appended below it.\n\
         \x20  If that hook exits on its own (e.g. `exit 0`), the cora section below it never runs.\n\
         \x20  Chain to cora from your hook (e.g. `exec` the cora hook as its last step), or move your\n\
         \x20  hook aside and re-run `cora hook install` to get a cora-only hook.",
        "⚠️ "
    )
}

/// Install the pre-commit hook to `.git/hooks/pre-commit` and refresh the
/// global git-template hook when one is present.
///
/// An existing cora hook (template-era v1 or a managed section) is replaced
/// wholesale; a foreign hook is kept, backed up, and the managed section is
/// appended below it with a chaining warning.
pub fn install_hook() -> Result<String> {
    let hooks_dir = find_git_hooks_dir()?;
    let path = install_hook_at(&hooks_dir)?;
    refresh_global_template_hooks();
    Ok(path)
}

/// Install into `hooks_dir` only — no global-template refresh, so tests can
/// exercise the file mechanics without touching anything outside the sandbox.
fn install_hook_at(hooks_dir: &Path) -> Result<String> {
    let hook_path = hooks_dir.join("pre-commit");
    // Only a file that is absent counts as absent: one that exists but cannot
    // be read as UTF-8 text (a binary hook, or unreadable permissions) must
    // not be silently overwritten with the template.
    let existing = match std::fs::read(&hook_path) {
        Ok(bytes) => Some(String::from_utf8(bytes).map_err(|_| {
            anyhow::anyhow!(
                "{} exists but is not UTF-8 text — cora cannot wrap or replace it. \
                 Move it aside and re-run `cora hook install`.",
                hook_path.display()
            )
        })?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(anyhow::Error::new(e).context(format!(
                "cannot read {} — fix its permissions and re-run `cora hook install`",
                hook_path.display()
            )));
        }
    };

    match plan_install(existing.as_deref()) {
        InstallPlan::Fresh => {}
        InstallPlan::Replace { preceding } => {
            debug!("existing hook is cora's — replacing it with the current template");
            if let Some(preceding) = preceding {
                write_backup(hooks_dir, &preceding)?;
            }
        }
        InstallPlan::Append { existing } => {
            debug!("existing hook is not cora's — appending the managed section below it");
            // Byte-faithful: uninstall hands the foreign hook back as it was.
            write_backup(hooks_dir, &existing)?;
            let wrapper = format!("{existing}\n\n{MANAGED_SECTION_HEADER}\n{HOOK_TEMPLATE}");
            std::fs::write(&hook_path, &wrapper)
                .with_context(|| format!("failed to write {}", hook_path.display()))?;
            make_executable(&hook_path)?;
            eprintln!("{}", foreign_hook_warning());
            return Ok(hook_path.display().to_string());
        }
    }

    std::fs::write(&hook_path, HOOK_TEMPLATE)
        .with_context(|| format!("failed to write {}", hook_path.display()))?;
    make_executable(&hook_path)?;

    let path_str = hook_path.display().to_string();
    debug!(path = %path_str, "installed pre-commit hook");
    Ok(path_str)
}

/// Back up hook content so uninstall can restore it. The earliest pre-cora
/// state wins: an existing backup is never overwritten (a re-install must not
/// replace the original foreign hook with a wrapper or an upgraded hook).
fn write_backup(hooks_dir: &Path, content: &str) -> Result<()> {
    let backup = hooks_dir.join(BACKUP_NAME);
    if backup.is_file() {
        debug!(path = %backup.display(), "backup already exists — keeping the earliest pre-cora state");
        return Ok(());
    }
    std::fs::write(&backup, content)
        .with_context(|| format!("failed to write {}", backup.display()))?;
    debug!(path = %backup.display(), "backed up the hook that preceded the managed section");
    Ok(())
}

/// Uninstall the cora pre-commit hook.
///
/// Restores the state that preceded the managed section (from the backup, or —
/// when no backup was kept — by stripping the managed section off a wrapped
/// file). Removes the file when the managed section was all there was.
pub fn uninstall_hook() -> Result<()> {
    let hooks_dir = find_git_hooks_dir()?;
    uninstall_hook_at(&hooks_dir)
}

fn uninstall_hook_at(hooks_dir: &Path) -> Result<()> {
    let hook_path = hooks_dir.join("pre-commit");
    if !hook_path.is_file() {
        return Ok(()); // nothing to do
    }

    // Only touch the file when cora wrote (part of) it.
    let content = std::fs::read_to_string(&hook_path).unwrap_or_default();
    if !is_cora_hook(&content) {
        debug!("hook exists but is not a cora hook — leaving it");
        return Ok(());
    }

    let backup = hooks_dir.join(BACKUP_NAME);
    if backup.is_file() {
        std::fs::rename(&backup, &hook_path).context("failed to restore pre-cora backup hook")?;
        debug!("restored the hook that preceded the managed section");
        return Ok(());
    }

    match preceding_content(&content) {
        // A wrapped foreign hook without a backup: strip the managed section,
        // keep the hook that was there before cora.
        Some(preceding) => {
            std::fs::write(&hook_path, format!("{preceding}\n"))
                .with_context(|| format!("failed to write {}", hook_path.display()))?;
            debug!("stripped the managed section, kept the hook that preceded it");
        }
        None => {
            std::fs::remove_file(&hook_path).context("failed to remove hook")?;
            debug!("removed cora hook");
        }
    }

    Ok(())
}

/// Refresh the pre-commit hook in the global git-template directories, so
/// `git init` starts new repositories with the current hook. Best-effort:
/// a missing or unwritable template dir is logged and skipped.
fn refresh_global_template_hooks() {
    for dir in global_template_dirs() {
        match refresh_template_hook_at(&dir) {
            Ok(true) => debug!(dir = %dir.display(), "refreshed the global git-template hook"),
            Ok(false) => {}
            Err(e) => {
                debug!(dir = %dir.display(), error = %e, "could not refresh the global git-template hook")
            }
        }
    }
}

/// Replace an existing cora hook in a git-template directory with the current
/// template. Foreign template hooks and absent ones are left alone. Returns
/// whether the hook was refreshed.
fn refresh_template_hook_at(template_dir: &Path) -> Result<bool> {
    let hook_path = template_dir.join("hooks").join("pre-commit");
    let content = match std::fs::read_to_string(&hook_path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if !is_cora_hook(&content) || content == HOOK_TEMPLATE {
        return Ok(false);
    }
    std::fs::write(&hook_path, HOOK_TEMPLATE)
        .with_context(|| format!("failed to write {}", hook_path.display()))?;
    make_executable(&hook_path)?;
    Ok(true)
}

/// Directories a global template pre-commit may live in: `init.templateDir`
/// (as git resolves it), the per-user default `~/.git-template`, and the
/// platform template dir git falls back to when nothing is configured.
fn global_template_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(output) = std::process::Command::new("git")
        .args(["config", "--get", "init.templateDir"])
        .output()
    {
        if output.status.success() {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !value.is_empty() {
                dirs.push(expand_tilde(&value));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        dirs.push(PathBuf::from(home).join(".git-template"));
    }
    #[cfg(unix)]
    dirs.push(PathBuf::from("/usr/share/git-core/templates"));
    dirs.dedup();
    dirs
}

/// Expand a leading `~/` the way git does for path-valued config.
fn expand_tilde(value: &str) -> PathBuf {
    if let Some(rest) = value.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(value)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(path, perms)
        .with_context(|| format!("failed to make {} executable", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

/// The directory where git looks for the hooks of the current repository: the
/// common one for a linked worktree, or `core.hooksPath` (#938).
fn find_git_hooks_dir() -> Result<PathBuf> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let git = |dir: &Path, args: &[&str]| -> Result<PathBuf> {
        let output = std::process::Command::new("git")
            .arg("rev-parse")
            .args(args)
            .current_dir(dir)
            .output()
            .context("failed to run git — are you in a git repository?")?;
        if !output.status.success() {
            anyhow::bail!("not inside a git repository");
        }
        let path = String::from_utf8(output.stdout).context("git path is not valid UTF-8")?;
        Ok(dir.join(path.trim_end_matches(['\r', '\n'])))
    };

    // A relative `core.hooksPath` is relative to where git runs the hook: the
    // top of the worktree. A bare repository has none.
    let top = git(&cwd, &["--show-toplevel"]).unwrap_or(cwd);
    let hooks_dir = git(&top, &["--git-path", "hooks"])?;
    let common_dir = git(&top, &["--git-common-dir"])?;

    if !is_inside(&hooks_dir, &top) && !is_inside(&hooks_dir, &common_dir) {
        anyhow::bail!(
            "git takes the hooks of this repository from {} (core.hooksPath), which is outside it \
             and may serve other repositories.\n   \
             To use cora here only, run `git config --local core.hooksPath \"$(git rev-parse --git-common-dir)/hooks\"` \
             and then `cora hook install`; the hooks in the shared directory no longer run here then.",
            hooks_dir.display()
        );
    }

    if !hooks_dir.exists() {
        std::fs::create_dir_all(&hooks_dir)
            .with_context(|| format!("failed to create {}", hooks_dir.display()))?;
    }

    Ok(hooks_dir)
}

/// Is `path`, which need not exist, below `dir`? Symlinks are resolved.
fn is_inside(path: &Path, dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return false;
    };
    let Some((existing, real)) = path
        .ancestors()
        .find_map(|p| Some((p, p.canonicalize().ok()?)))
    else {
        return false;
    };
    // `..` below a directory that does not exist cannot be resolved.
    let mut rest = path.strip_prefix(existing).unwrap_or(path).components();
    real.starts_with(dir) && !rest.any(|c| c == std::path::Component::ParentDir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    /// Create a temp git repo — used to verify hook file operations.
    fn temp_git_repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        Command::new("git")
            .args(["init"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        tmp
    }

    /// A hooks directory to install into (no git needed: `install_hook_at`
    /// takes the directory `find_git_hooks_dir` would have found).
    fn temp_hooks_dir() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("hooks")).unwrap();
        tmp
    }

    fn hooks_of(tmp: &tempfile::TempDir) -> PathBuf {
        tmp.path().join("hooks")
    }

    /// The v1 hook the old global git-template seeded into every repo (ends
    /// in `exit 0`, so anything appended below it never runs).
    const V1_TEMPLATE_HOOK: &str = r#"#!/usr/bin/env bash
# cora pre-commit hook — installed globally via git template
# Run `cora hook uninstall` per-repo to remove, or delete this file.

set -euo pipefail

CORA_BIN="${CORA_BIN:-cora}"

echo "🔍 Running cora code review..."

if "$CORA_BIN" review --staged --format compact 2>/dev/null; then
    echo "✅ cora review passed."
    exit 0
else
    EXIT_CODE=$?
    if [ $EXIT_CODE -eq 2 ]; then
        echo "❌ cora review found blocking issues. Commit denied."
        echo "   Fix the issues above, or run: git commit --no-verify"
        exit 2
    elif [ $EXIT_CODE -eq 1 ]; then
        echo "⚠️  cora review encountered an error (commit will proceed)."
        exit 0
    else
        echo "⚠️  cora exited with code $EXIT_CODE (commit will proceed)."
        exit 0
    fi
fi
"#;

    fn backup_of(hooks_dir: &Path) -> String {
        fs::read_to_string(hooks_dir.join(BACKUP_NAME)).unwrap()
    }

    #[test]
    fn install_over_an_old_template_hook_yields_a_single_reachable_script() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);
        fs::write(hooks_dir.join("pre-commit"), V1_TEMPLATE_HOOK).unwrap();

        install_hook_at(&hooks_dir).unwrap();

        let installed = fs::read_to_string(hooks_dir.join("pre-commit")).unwrap();
        // The whole file is the current template: one script, shebang on line 1.
        assert_eq!(installed, HOOK_TEMPLATE);
        assert!(installed.starts_with("#!/usr/bin/env bash\n"));
        assert_eq!(installed.matches("#!/usr/bin/env bash").count(), 1);
        assert_eq!(installed.matches("hook verify --quiet").count(), 1);
        // No v1 body left to shadow the managed section.
        assert!(!installed.contains("installed globally via git template"));
        assert!(!installed.contains("review --staged --format compact"));
        // The deterministic fast-fail block sits inside the managed section,
        // after its sentinel — nothing above it can exit first.
        let sentinel = installed.find(CORA_HOOK_SENTINEL).unwrap();
        assert!(sentinel < installed.find("CORA_DETERMINISTIC_FAST_FAIL").unwrap());
        // A single valid bash script.
        let check = Command::new("bash")
            .args(["-n"])
            .arg(hooks_dir.join("pre-commit"))
            .output()
            .unwrap();
        assert!(
            check.status.success(),
            "bash -n rejected the installed hook: {check:?}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(hooks_dir.join("pre-commit"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0o111,
                "installed hook must be executable"
            );
        }
    }

    #[test]
    fn uninstall_after_install_over_an_old_hook_restores_the_old_content() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);
        fs::write(hooks_dir.join("pre-commit"), V1_TEMPLATE_HOOK).unwrap();

        install_hook_at(&hooks_dir).unwrap();
        assert_eq!(backup_of(&hooks_dir), V1_TEMPLATE_HOOK);

        uninstall_hook_at(&hooks_dir).unwrap();

        assert_eq!(
            fs::read_to_string(hooks_dir.join("pre-commit")).unwrap(),
            V1_TEMPLATE_HOOK,
            "uninstall must restore the state that preceded the managed section"
        );
        assert!(
            !hooks_dir.join(BACKUP_NAME).exists(),
            "backup is consumed by the restore"
        );
    }

    #[test]
    fn reinstall_over_the_current_hook_keeps_no_backup_so_uninstall_removes() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);

        install_hook_at(&hooks_dir).unwrap();
        install_hook_at(&hooks_dir).unwrap();
        assert!(!hooks_dir.join(BACKUP_NAME).exists());

        uninstall_hook_at(&hooks_dir).unwrap();
        assert!(!hooks_dir.join("pre-commit").exists());
    }

    #[test]
    fn install_over_a_foreign_hook_appends_below_it_and_warns() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);
        let foreign = "#!/bin/sh\necho my-hook\nexit 0\n";
        fs::write(hooks_dir.join("pre-commit"), foreign).unwrap();

        install_hook_at(&hooks_dir).unwrap();

        let installed = fs::read_to_string(hooks_dir.join("pre-commit")).unwrap();
        assert!(
            installed.starts_with(foreign),
            "foreign hook must stay on top"
        );
        assert!(installed.contains(MANAGED_SECTION_HEADER));
        assert!(installed.ends_with(HOOK_TEMPLATE));
        assert_eq!(backup_of(&hooks_dir), foreign);
        let warning = foreign_hook_warning();
        assert!(
            warning.contains("exec"),
            "warning must name the chaining pattern: {warning}"
        );
        assert!(
            warning.contains("never runs"),
            "warning must name the consequence: {warning}"
        );
    }

    #[test]
    fn plan_replaces_every_cora_hook_shape() {
        // v1 repo hook and v1 global-template hook: wholly cora, wholly replaced.
        let v1_repo = "#!/usr/bin/env bash\n# cora pre-commit hook — installed by `cora hook install`\nexit 0\n";
        assert!(matches!(
            plan_install(Some(v1_repo)),
            InstallPlan::Replace { preceding: Some(_) }
        ));
        assert!(matches!(
            plan_install(Some(V1_TEMPLATE_HOOK)),
            InstallPlan::Replace { preceding: Some(_) }
        ));
        // The issue's file: v1 hook with a managed section appended below it.
        let issue_file = format!(
            "{V1_TEMPLATE_HOOK}\n# cora-managed-hook — added by `cora hook install`\n{HOOK_TEMPLATE}"
        );
        let InstallPlan::Replace { preceding } = plan_install(Some(&issue_file)) else {
            panic!("the issue's file must be replaced");
        };
        assert_eq!(
            preceding.as_deref(),
            Some(V1_TEMPLATE_HOOK.trim_end()),
            "the preceding state is the v1 hook above the managed section"
        );
        // A foreign hook wrapped by a previous install: keep the foreign part.
        let wrapper = format!("#!/bin/sh\necho mine\n\n{MANAGED_SECTION_HEADER}\n{HOOK_TEMPLATE}");
        let InstallPlan::Replace { preceding } = plan_install(Some(&wrapper)) else {
            panic!("a wrapper must be re-planned as a replace");
        };
        assert_eq!(preceding.as_deref(), Some("#!/bin/sh\necho mine"));
        // Managed content only: nothing to restore.
        assert!(matches!(
            plan_install(Some(HOOK_TEMPLATE)),
            InstallPlan::Replace { preceding: None }
        ));
    }

    #[test]
    fn a_foreign_hook_is_appended_and_a_fresh_install_is_fresh() {
        assert!(matches!(plan_install(None), InstallPlan::Fresh));
        assert!(matches!(
            plan_install(Some("#!/bin/sh\nnpm test\n")),
            InstallPlan::Append { .. }
        ));
        // A user hook that merely runs cora by hand is still foreign.
        assert!(matches!(
            plan_install(Some(
                "#!/bin/sh\n# runs cora review by hand\ncora review --staged\n"
            )),
            InstallPlan::Append { .. }
        ));
    }

    #[test]
    fn uninstall_without_a_backup_unwraps_a_wrapped_foreign_hook() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);
        let wrapper = format!("#!/bin/sh\necho mine\n\n{MANAGED_SECTION_HEADER}\n{HOOK_TEMPLATE}");
        fs::write(hooks_dir.join("pre-commit"), wrapper).unwrap();

        uninstall_hook_at(&hooks_dir).unwrap();

        assert_eq!(
            fs::read_to_string(hooks_dir.join("pre-commit")).unwrap(),
            "#!/bin/sh\necho mine\n",
            "the managed section is stripped, the foreign hook stays"
        );
    }

    #[test]
    fn uninstall_restores_the_backup_and_leaves_foreign_hooks_alone() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);
        fs::write(hooks_dir.join(BACKUP_NAME), "#!/bin/sh\noriginal\n").unwrap();
        fs::write(hooks_dir.join("pre-commit"), HOOK_TEMPLATE).unwrap();

        uninstall_hook_at(&hooks_dir).unwrap();
        assert_eq!(
            fs::read_to_string(hooks_dir.join("pre-commit")).unwrap(),
            "#!/bin/sh\noriginal\n"
        );

        // A foreign hook with a stray backup on disk is not cora's: untouched.
        fs::write(hooks_dir.join("pre-commit"), "#!/bin/sh\nnpm test\n").unwrap();
        uninstall_hook_at(&hooks_dir).unwrap();
        assert_eq!(
            fs::read_to_string(hooks_dir.join("pre-commit")).unwrap(),
            "#!/bin/sh\nnpm test\n",
            "uninstall must not touch (or restore over) a foreign hook"
        );
    }

    #[test]
    fn the_global_template_hook_is_refreshed_when_it_is_coras() {
        let tmp = tempfile::tempdir().unwrap();
        let template_dir = tmp.path().join("git-template");
        fs::create_dir_all(template_dir.join("hooks")).unwrap();
        let hook_path = template_dir.join("hooks/pre-commit");

        // Absent: nothing to refresh.
        assert!(!refresh_template_hook_at(&template_dir).unwrap());

        // Foreign: left alone.
        fs::write(&hook_path, "#!/bin/sh\necho mine\n").unwrap();
        assert!(!refresh_template_hook_at(&template_dir).unwrap());
        assert_eq!(
            fs::read_to_string(&hook_path).unwrap(),
            "#!/bin/sh\necho mine\n"
        );

        // Template-era cora hook: refreshed to the current template.
        fs::write(&hook_path, V1_TEMPLATE_HOOK).unwrap();
        assert!(refresh_template_hook_at(&template_dir).unwrap());
        assert_eq!(fs::read_to_string(&hook_path).unwrap(), HOOK_TEMPLATE);
        // Idempotent: already current, no second write.
        assert!(!refresh_template_hook_at(&template_dir).unwrap());
    }

    #[test]
    fn the_managed_section_is_found_whatever_follows_the_sentinel() {
        assert_eq!(
            managed_section_start("#!/bin/sh\n# cora-managed-hook — x\nbody\n"),
            Some(10)
        );
        assert_eq!(managed_section_start(HOOK_TEMPLATE), Some(20));
        assert_eq!(managed_section_start(V1_TEMPLATE_HOOK), None);
        // Shebang-only prefixes are not a preceding hook state.
        assert_eq!(preceding_content(HOOK_TEMPLATE), None);
        assert_eq!(
            preceding_content("#!/bin/sh\necho mine\n\n# cora-managed-hook\nrest"),
            Some("#!/bin/sh\necho mine")
        );
    }

    #[test]
    fn current_and_legacy_hooks_are_recognised_as_cora_hook() {
        assert!(is_cora_hook(HOOK_TEMPLATE));
        let v1 = "#!/usr/bin/env bash\n# cora pre-commit hook — installed by `cora hook install`\n# Run `cora hook uninstall` to remove.\n";
        assert!(is_cora_hook(v1), "v1 hooks had no sentinel");
        assert!(
            is_cora_hook(V1_TEMPLATE_HOOK),
            "the v1 global-template hook has no sentinel either"
        );
        let wrapped = format!("{MANAGED_SECTION_HEADER}\n{HOOK_TEMPLATE}");
        assert!(is_cora_hook(&wrapped));
    }

    #[test]
    fn a_users_own_hook_is_not_cora_hook() {
        assert!(!is_cora_hook("#!/bin/sh\nnpm test\n"));
        assert!(!is_cora_hook(
            "#!/bin/sh\n# runs cora review by hand\ncora review --staged\n"
        ));
    }

    #[test]
    fn install_refuses_to_clobber_a_hook_it_cannot_read() {
        let tmp = temp_hooks_dir();
        let hooks_dir = hooks_of(&tmp);
        // A binary (non-UTF-8) hook: not a script cora may wrap or replace.
        let hook_path = hooks_dir.join("pre-commit");
        fs::write(&hook_path, [0x7f, 0x45, 0x4c, 0x46, 0x00, 0xff]).unwrap();

        let err = install_hook_at(&hooks_dir).unwrap_err();
        assert!(
            err.to_string().contains("not UTF-8"),
            "must say why it refuses: {err:#}"
        );
        assert_eq!(
            fs::read(&hook_path).unwrap(),
            [0x7f, 0x45, 0x4c, 0x46, 0x00, 0xff],
            "the unreadable hook must be left untouched"
        );
        assert!(!hooks_dir.join(BACKUP_NAME).exists());
    }

    #[test]
    fn backup_filename_is_pre_cora_bak() {
        let tmp = temp_git_repo();
        let hooks_dir = tmp.path().join(".git/hooks");
        fs::create_dir_all(&hooks_dir).unwrap();

        // Simulate an existing non-cora hook
        let hook_path = hooks_dir.join("pre-commit");
        fs::write(&hook_path, "#!/bin/sh\necho my-hook\n").unwrap();

        // We can't call install_hook() directly because it uses `git rev-parse`
        // from CWD, not from a configurable path. Instead, verify the backup
        // filename constant is consistent between install and uninstall logic.
        //
        // The install path writes to: pre-commit.pre-cora.bak
        // The uninstall path reads from: pre-commit.pre-cora.bak
        // This test documents the expected filename.
        let expected_backup = "pre-commit.pre-cora.bak";

        // Verify no other backup names are referenced in the source
        let source = include_str!("install.rs");
        assert!(
            !source.contains("\"pre-commit.bak\""),
            "install.rs should not use generic 'pre-commit.bak' — it was the root cause of data loss"
        );
        assert!(
            !source.contains("\"pre-commit.cora.bak\""),
            "install.rs should not use 'pre-commit.cora.bak' — uninstall never wrote this name"
        );
        assert!(
            source.contains(&format!("\"{expected_backup}\"")),
            "install.rs should consistently use '{expected_backup}' for backup"
        );
    }
}
