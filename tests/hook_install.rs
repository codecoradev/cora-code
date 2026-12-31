//! `cora hook install` must replace a previous cora hook, not append below it.
//!
//! The v1 hook (template era and managed era alike) ends in `exit 0`, so a
//! managed section appended below it never runs. End-to-end through the CLI:
//! install over an old hook replaces the file, install over a foreign hook
//! appends with a warning, uninstall restores what preceded, and the global
//! git-template hook is refreshed so new `git init`s get the current hook.

use assert_cmd::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A short v1 hook as the old global git-template seeded it: ends in `exit 0`.
const V1_HOOK: &str = "#!/usr/bin/env bash\n\
     # cora pre-commit hook — installed globally via git template\n\
     set -e\n\
     echo old cora hook\n\
     exit 0\n";

const FOREIGN_HOOK: &str = "#!/bin/sh\necho my own hook\nexit 0\n";

/// A cora CLI command confined to a sandbox `$HOME`, so the test never
/// refreshes the host's git template.
fn cora_in(repo: &Path, home: &Path) -> Command {
    let mut c = Command::cargo_bin("cora").unwrap();
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .env("CODECORA_HOME", home)
        .current_dir(repo);
    c
}

fn git_in(repo: &Path, home: &Path) -> Command {
    let mut c = Command::new("git");
    c.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .current_dir(repo);
    c
}

/// A git repository with its `.git/hooks` directory ready.
fn repo_with_hooks() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let guard = tempfile::tempdir().unwrap();
    let home = guard.path().join("home");
    let repo = guard.path().join("repo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&repo).unwrap();
    assert!(
        git_in(&repo, &home)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let hooks = repo.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    (guard, repo, hooks)
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn install_over_an_old_template_hook_leaves_one_script_and_uninstall_restores() {
    let (_guard, repo, hooks) = repo_with_hooks();
    let home = _guard.path().join("home");
    fs::write(hooks.join("pre-commit"), V1_HOOK).unwrap();

    let out = cora_in(&repo, &home)
        .args(["hook", "install"])
        .output()
        .unwrap();
    assert!(out.status.success(), "install failed: {out:?}");
    // No append warning for a cora hook.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Chain to cora"),
        "cora hooks are replaced, not appended: {stderr}"
    );

    let installed = read(&hooks.join("pre-commit"));
    // One script: the current template, shebang on line 1, nothing of the v1
    // hook left above it to `exit 0` first.
    assert!(installed.starts_with("#!/usr/bin/env bash\n"));
    assert_eq!(installed.matches("#!/usr/bin/env bash").count(), 1);
    assert!(!installed.contains("installed globally via git template"));
    assert!(!installed.contains("echo old cora hook"));
    assert!(installed.contains("hook verify --quiet"));
    // The old hook is cora's, but it is still the state that preceded the
    // managed section: it is backed up so uninstall can hand it back.
    let backup = hooks.join("pre-commit.pre-cora.bak");
    assert!(
        backup.is_file(),
        "the v1 hook is the preceding state and is backed up"
    );
    assert_eq!(read(&backup), V1_HOOK);

    // Uninstall hands the old hook back.
    let out = cora_in(&repo, &home)
        .args(["hook", "uninstall"])
        .output()
        .unwrap();
    assert!(out.status.success(), "uninstall failed: {out:?}");
    assert_eq!(read(&hooks.join("pre-commit")), V1_HOOK);
    assert!(!backup.exists(), "the backup is consumed by the restore");
}

#[test]
fn install_over_a_foreign_hook_appends_and_warns_uninstall_restores() {
    let (_guard, repo, hooks) = repo_with_hooks();
    let home = _guard.path().join("home");
    fs::write(hooks.join("pre-commit"), FOREIGN_HOOK).unwrap();

    let out = cora_in(&repo, &home)
        .args(["hook", "install"])
        .output()
        .unwrap();
    assert!(out.status.success(), "install failed: {out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Chain to cora") && stderr.contains("exec"),
        "a kept foreign hook must be warned about chaining: {stderr}"
    );

    let installed = read(&hooks.join("pre-commit"));
    assert!(
        installed.starts_with(FOREIGN_HOOK),
        "the foreign hook stays on top"
    );
    assert!(
        installed.contains("hook verify --quiet"),
        "the managed section follows"
    );
    assert_eq!(read(&hooks.join("pre-commit.pre-cora.bak")), FOREIGN_HOOK);

    let out = cora_in(&repo, &home)
        .args(["hook", "uninstall"])
        .output()
        .unwrap();
    assert!(out.status.success(), "uninstall failed: {out:?}");
    assert_eq!(read(&hooks.join("pre-commit")), FOREIGN_HOOK);
}

#[test]
fn install_refreshes_the_global_git_template_hook() {
    let guard = tempfile::tempdir().unwrap();
    let home = guard.path().join("home");
    let template_dir = home.join(".git-template");
    fs::create_dir_all(template_dir.join("hooks")).unwrap();
    let template_hook = template_dir.join("hooks/pre-commit");
    fs::write(&template_hook, V1_HOOK).unwrap();
    // Point `init.templateDir` at the sandbox template (as on the host where
    // the issue was filed), then run one install.
    fs::write(
        home.join(".gitconfig"),
        format!("[init]\n\ttemplateDir = {}\n", template_dir.display()),
    )
    .unwrap();

    let repo = guard.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    assert!(
        git_in(&repo, &home)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    // `git init` copied the stale template hook into the repo.
    assert_eq!(read(&repo.join(".git/hooks/pre-commit")), V1_HOOK);

    let out = cora_in(&repo, &home)
        .args(["hook", "install"])
        .output()
        .unwrap();
    assert!(out.status.success(), "install failed: {out:?}");

    // The template hook is now the current one.
    let refreshed = read(&template_hook);
    assert!(refreshed.starts_with("#!/usr/bin/env bash\n"));
    assert!(!refreshed.contains("installed globally via git template"));
    assert!(refreshed.contains("hook verify --quiet"));
    // A foreign template hook is left alone — covered in the unit tests;
    // here the refreshed template must seed new repos with v2.
    let fresh = guard.path().join("fresh");
    fs::create_dir_all(&fresh).unwrap();
    assert!(
        git_in(&fresh, &home)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let seeded = read(&fresh.join(".git/hooks/pre-commit"));
    assert_eq!(seeded.matches("#!/usr/bin/env bash").count(), 1);
    assert!(
        seeded.contains("hook verify --quiet"),
        "git init must get the v2 hook: {seeded}"
    );
}

fn commit_runs_the_hook(repo: &Path, home: &Path) -> bool {
    let out = git_in(repo, home)
        .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
        .args(["commit", "-q", "--allow-empty", "-m", "x"])
        .env("CORA_BIN", "true")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = [out.stdout, out.stderr].concat();
    String::from_utf8_lossy(&text).contains("staged diff already validated")
}

/// #938: installed for the main worktree, a linked one and a `core.hooksPath`
/// inside the repository, also from a subdirectory.
#[test]
fn the_installed_hook_is_the_one_git_runs() {
    for (hooks_path, linked) in [(None, false), (None, true), (Some(".githooks"), false)] {
        let (guard, repo, _) = repo_with_hooks();
        let home = guard.path().join("home");
        assert!(!commit_runs_the_hook(&repo, &home));
        let mut cwd = repo.clone();
        if let Some(path) = hooks_path {
            let set = git_in(&repo, &home)
                .args(["config", "core.hooksPath", path])
                .status();
            assert!(set.unwrap().success());
        }
        if linked {
            cwd = guard.path().join("linked");
            let add = git_in(&repo, &home)
                .args(["worktree", "add", "-q", "-b", "w"])
                .arg(&cwd)
                .status();
            assert!(add.unwrap().success());
        }
        let sub = cwd.join("sub");
        fs::create_dir(&sub).unwrap();
        cora_in(&sub, &home)
            .args(["hook", "install"])
            .assert()
            .success();
        assert!(
            commit_runs_the_hook(&cwd, &home),
            "{hooks_path:?} linked={linked}"
        );
        cora_in(&sub, &home)
            .args(["hook", "uninstall"])
            .assert()
            .success();
        assert!(!commit_runs_the_hook(&cwd, &home));
    }
}

#[test]
fn a_hooks_directory_shared_with_other_repositories_is_left_alone() {
    let (guard, repo, _) = repo_with_hooks();
    let home = guard.path().join("home");
    let shared = guard.path().join("shared");
    for path in [shared.clone(), guard.path().join("repo-hooks")] {
        let set = git_in(&repo, &home)
            .args(["config", "core.hooksPath"])
            .arg(&path)
            .status();
        assert!(set.unwrap().success());
        let out = cora_in(&repo, &home)
            .args(["hook", "install"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("core.hooksPath"));
        assert!(!path.exists());
    }
}
