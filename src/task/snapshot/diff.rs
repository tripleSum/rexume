use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::super::caller::{caller, owned};
use super::super::round_state;
use crate::git;
use crate::store::Store;

pub fn diff(
    state_dir: &Path,
    id: &str,
    round: Option<i64>,
    allow: &[String],
    include_patch: bool,
) -> Result<Value> {
    let mut store = Store::open(state_dir)?;
    let owner = caller(&store)?;
    owned(store.conn(), id, &owner)?;
    super::after(&mut store, id)?;
    let (round, _state) = round_state(store.conn(), id, round)?;
    let snap = super::shown(store.conn(), store.dir(), id, round)?;

    let Some(worktree) = snap.worktree else {
        let why = snap
            .note
            .unwrap_or_else(|| "task has no Git worktree snapshot".to_owned());
        bail!("task {id} has no snapshot: {why}");
    };
    let Some(object_dir) = snap.object_directory else {
        bail!("task {id} has no snapshot object directory");
    };
    let before = match snap.before {
        Some(super::Snapshot {
            tree: Some(tree), ..
        }) => tree,
        Some(super::Snapshot {
            note: Some(note), ..
        }) => bail!("task {id} round {round} has no before snapshot: {note}"),
        _ => bail!("task {id} round {round} has no before snapshot"),
    };
    let after = match snap.after {
        Some(super::Snapshot {
            tree: Some(tree), ..
        }) => tree,
        Some(super::Snapshot {
            note: Some(note), ..
        }) => bail!("task {id} round {round} has no after snapshot: {note}"),
        _ => bail!(
            "task {id} round {round} has no after snapshot yet; wait until the round finishes"
        ),
    };

    let worktree_path = Path::new(&worktree);
    let changed = git::diff_tree_names(worktree_path, &object_dir, &before, &after)?;
    let out_of_scope = check_scope(&changed, allow);
    let mut out = json!({
        "version": 1,
        "id": id,
        "round": round,
        "worktree": worktree,
        "before": before,
        "after": after,
        "changed": changed,
        "out_of_scope": out_of_scope,
    });
    if include_patch {
        let patch = git::diff_tree_patch(worktree_path, &object_dir, &before, &after)?;
        out["patch"] = json!(patch);
    }
    Ok(out)
}

fn check_scope(changed: &[git::Changed], allow: &[String]) -> Vec<String> {
    if allow.is_empty() {
        return Vec::new();
    }
    let mut violations = Vec::new();
    let mut record = |path: &str| {
        if !allow.iter().any(|pattern| matches_glob(pattern, path))
            && !violations.iter().any(|existing| existing == path)
        {
            violations.push(path.to_owned());
        }
    };
    for entry in changed {
        if let Some(old) = entry.old_path.as_deref() {
            record(old);
        }
        record(&entry.path);
    }
    violations
}

fn normalize_path(text: &str) -> &str {
    let mut value = text;
    while let Some(stripped) = value.strip_prefix("./") {
        value = stripped;
    }
    value
}

fn matches_glob(pattern: &str, path: &str) -> bool {
    let pattern = normalize_path(pattern);
    let path = normalize_path(path);
    let owned_dir;
    let pattern = if let Some(prefix) = pattern.strip_suffix('/') {
        owned_dir = format!("{prefix}/**");
        owned_dir.as_str()
    } else {
        pattern
    };
    let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path_segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (p_len, s_len) = (pat_segs.len(), path_segs.len());
    let mut dp = vec![vec![false; s_len + 1]; p_len + 1];
    dp[0][0] = true;
    for i in 1..=p_len {
        if pat_segs[i - 1] == "**" {
            dp[i][0] = dp[i - 1][0];
            for j in 1..=s_len {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            }
        } else {
            for j in 1..=s_len {
                if dp[i - 1][j - 1] && segment_matches(pat_segs[i - 1], path_segs[j - 1]) {
                    dp[i][j] = true;
                }
            }
        }
    }
    dp[p_len][s_len]
}

fn segment_matches(pattern: &str, segment: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let seg: Vec<char> = segment.chars().collect();
    let (p_len, s_len) = (pat.len(), seg.len());
    let mut dp = vec![vec![false; s_len + 1]; p_len + 1];
    dp[0][0] = true;
    for i in 1..=p_len {
        if pat[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
            for j in 1..=s_len {
                dp[i][j] = dp[i - 1][j] || dp[i][j - 1];
            }
        } else {
            for j in 1..=s_len {
                if dp[i - 1][j - 1] && (pat[i - 1] == '?' || pat[i - 1] == seg[j - 1]) {
                    dp[i][j] = true;
                }
            }
        }
    }
    dp[p_len][s_len]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_files_directories_and_wildcards() {
        assert!(matches_glob("src/lib.rs", "src/lib.rs"));
        assert!(!matches_glob("src/lib.rs", "src/main.rs"));
        assert!(matches_glob("src/", "src/lib.rs"));
        assert!(matches_glob("src/", "src/nested/deep.rs"));
        assert!(!matches_glob("src/", "src2/lib.rs"));
        assert!(matches_glob("src/**", "src/a.rs"));
        assert!(matches_glob("src/**", "src/a/b/c.rs"));
        assert!(matches_glob("**/*.rs", "main.rs"));
        assert!(matches_glob("**/*.rs", "src/a/b.rs"));
        assert!(!matches_glob("**/*.rs", "src/a/b.md"));
        assert!(matches_glob("src/*.rs", "src/a.rs"));
        assert!(!matches_glob("src/*.rs", "src/sub/a.rs"));
        assert!(matches_glob("src/**/test_?.rs", "src/test_1.rs"));
        assert!(matches_glob("src/**/test_?.rs", "src/x/y/test_a.rs"));
        assert!(!matches_glob("src/**/test_?.rs", "src/test_12.rs"));
        assert!(matches_glob("./src/**", "src/a.rs"));
    }

    #[test]
    fn check_scope_flags_unmatched_paths_and_rename_sources() {
        let changed = vec![
            git::Changed {
                status: "M".into(),
                path: "src/auth/login.rs".into(),
                old_path: None,
            },
            git::Changed {
                status: "M".into(),
                path: "README.md".into(),
                old_path: None,
            },
            git::Changed {
                status: "R100".into(),
                path: "src/auth/new.rs".into(),
                old_path: Some("src/core/old.rs".into()),
            },
        ];
        let allow = vec!["src/auth/**".to_owned()];
        assert_eq!(
            check_scope(&changed, &allow),
            vec!["README.md", "src/core/old.rs"]
        );
        assert!(check_scope(&changed, &[]).is_empty());
    }
}
