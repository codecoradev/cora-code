//! Language markers at the project root gate the ecosystem-specific built-in
//! ignores (#829). A pattern like `**/*.pb.go` only makes sense in a Go
//! project; when no marker names its ecosystem, the pattern is dropped from
//! the effective ignore set so it can never match a surprising path. When the
//! marker is there, the pattern applies exactly as before — and explicit user
//! config (`ignore.keep`, `ignore.defaults: false`) still wins, because this
//! runs after every config source is merged.
//!
//! Only the project root is looked at; nothing is walked upward or below it.

use std::collections::HashSet;
use std::path::Path;

use crate::config::schema::Config;

/// Per ecosystem: the project-root markers that activate the built-in globs.
/// A marker is an exact file name unless it contains `*` (then it is a
/// prefix/suffix glob over the root's directory entries, one `*`).
/// `package.json` and `Cargo.toml` activate nothing new (`node_modules/**`,
/// `target/**` are ungated built-ins) and are only named in the docs.
pub const MARKER_GATES: &[(&[&str], &[&str])] = &[
    (&["go.mod", "go.sum"], &["**/*.pb.go", "**/*_pb.json"]),
    (
        &["pyproject.toml", "requirements*.txt", "setup.py"],
        &[
            "**/__pycache__/**",
            "**/*.egg-info/**",
            "**/.venv/**",
            "**/venv/**",
        ],
    ),
    (
        &["*.csproj", "*.sln"],
        &["**/*.g.cs", "**/bin/**", "**/obj/**"],
    ),
    (&["Podfile"], &["**/Pods/**"]),
    (&["*.gradle", "gradlew"], &["**/.gradle/**"]),
    // Dart/Flutter (#833): `pubspec.yaml` is the project root; `pubspec.lock`
    // is accepted too because it only exists next to one.
    (
        &["pubspec.yaml", "pubspec.lock"],
        &[
            "**/*.pb.dart",
            "**/*.pbgrpc.dart",
            "**/*.pbenum.dart",
            "**/*.pbjson.dart",
        ],
    ),
];

/// Whether `marker` is present at `root`. `*` in a marker makes it a glob over
/// the root's entries; every marker in [`MARKER_GATES`] has at most one.
fn marker_present(root: &Path, marker: &str) -> bool {
    if let Some((prefix, suffix)) = marker.split_once('*') {
        match root.read_dir() {
            Ok(entries) => entries.filter_map(std::result::Result::ok).any(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with(prefix) && name.ends_with(suffix)
            }),
            Err(_) => false,
        }
    } else {
        root.join(marker).is_file()
    }
}

/// The gated built-in globs whose ecosystem marker is present at `root`.
fn active_gated(root: &Path) -> HashSet<&'static str> {
    let mut active = HashSet::new();
    for (markers, globs) in MARKER_GATES {
        if markers.iter().any(|m| marker_present(root, m)) {
            active.extend(globs.iter().copied());
        }
    }
    active
}

/// Whether the pattern is gated (a language pattern that only applies when its
/// ecosystem marker is at the project root).
fn is_gated(pattern: &str) -> bool {
    MARKER_GATES
        .iter()
        .any(|(_, globs)| globs.contains(&pattern))
}

/// Drop the marker-gated built-in ignore patterns whose ecosystem marker is
/// absent from `root`. Runs after every config source is merged, so `ignore.
/// defaults: false` (built-ins already off) and `ignore.keep` (patterns
/// already removed) keep exactly the effect they had. Patterns that are not
/// gated built-ins — the user's own `ignore.files` entries, the ungated
/// built-ins — are never touched.
pub fn drop_inactive_marker_gated(config: &mut Config, root: &Path) {
    if !config.ignore.defaults {
        return;
    }
    let active = active_gated(root);
    config
        .ignore
        .files
        .retain(|p| !is_gated(p) || active.contains(p.as_str()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema::BUILTIN_IGNORE;

    fn effective(markers: &[&str]) -> Vec<String> {
        let d = tempfile::tempdir().unwrap();
        for m in markers {
            std::fs::write(d.path().join(m), "").unwrap();
        }
        let mut config = Config::default();
        drop_inactive_marker_gated(&mut config, d.path());
        config.ignore.files
    }

    #[test]
    fn every_ecosystem_gate_activates_and_deactivates() {
        for (markers, globs) in MARKER_GATES {
            let on = effective(&markers[..1]);
            for g in globs.iter() {
                assert!(
                    on.contains(&g.to_string()),
                    "marker {} must activate {g}",
                    markers[0]
                );
                assert!(
                    BUILTIN_IGNORE.contains(g),
                    "{g} must be a built-in to be gated"
                );
            }
            let off = effective(&[]);
            for g in globs.iter() {
                assert!(!off.contains(&g.to_string()), "no marker must drop {g}");
            }
        }
    }

    #[test]
    fn glob_markers_match_by_prefix_and_suffix() {
        assert!(effective(&["App.csproj"]).contains(&"**/obj/**".to_string()));
        assert!(effective(&["requirements-dev.txt"]).contains(&"**/.venv/**".to_string()));
        assert!(!effective(&["requirements.txtx"]).contains(&"**/.venv/**".to_string()));
    }

    #[test]
    fn ungated_builtins_survive_an_absent_marker() {
        let files = effective(&[]);
        assert!(files.contains(&"**/node_modules/**".to_string()));
        assert!(files.contains(&"target/**".to_string()));
        assert!(files.contains(&"**/*_pb2.py".to_string()));
        let gated: HashSet<&str> = MARKER_GATES
            .iter()
            .flat_map(|(_, globs)| globs.iter().copied())
            .collect();
        assert_eq!(
            files.len(),
            BUILTIN_IGNORE.len() - gated.len(),
            "only the gated globs are dropped"
        );
    }

    #[test]
    fn defaults_false_and_keep_are_respected_before_marker_dropping() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("go.mod"), "").unwrap();

        // `ignore.defaults: false`: only user patterns are left, nothing gated.
        let mut config = Config::default();
        config.ignore.defaults = false;
        config
            .ignore
            .files
            .retain(|f| !BUILTIN_IGNORE.contains(&f.as_str()));
        config.ignore.files.push("src/generated/**".into());
        drop_inactive_marker_gated(&mut config, d.path());
        assert_eq!(config.ignore.files, ["src/generated/**"]);

        // `ignore.keep` already removed the pattern; the marker does not
        // resurrect it, but the rest of the ecosystem stays active.
        let mut kept = Config::default();
        kept.ignore.files.retain(|f| f != "**/*.pb.go");
        drop_inactive_marker_gated(&mut kept, d.path());
        assert!(!kept.ignore.files.contains(&"**/*.pb.go".to_string()));
        assert!(kept.ignore.files.contains(&"**/*_pb.json".to_string()));
    }

    #[test]
    fn only_the_root_is_looked_at() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/go.mod"), "").unwrap();
        let mut config = Config::default();
        drop_inactive_marker_gated(&mut config, d.path());
        assert!(!config.ignore.files.contains(&"**/*.pb.go".to_string()));
    }
}
