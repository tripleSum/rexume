use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result};
use serde::Serialize;

use super::BUDGET;
use super::run::Git;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Changed {
    pub status: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

pub fn diff_tree_names(
    worktree: &Path,
    object_dir: &Path,
    before: &str,
    after: &str,
) -> Result<Vec<Changed>> {
    let mut git = Git::new(BUDGET)?;
    let mut command = Git::git(worktree, &[], None);
    command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", object_dir);
    let args = [
        "diff-tree",
        "-r",
        "-M",
        "--name-status",
        "-z",
        before,
        after,
    ];
    let output = git.run(command, &args, Stdio::null(), false)?.output()?;
    parse_name_status(&output)
}

pub fn diff_tree_patch(
    worktree: &Path,
    object_dir: &Path,
    before: &str,
    after: &str,
) -> Result<String> {
    let mut git = Git::new(BUDGET)?;
    let mut command = Git::git(worktree, &[], None);
    command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", object_dir);
    let args = ["diff-tree", "-r", "-M", "-p", "--no-color", before, after];
    let output = git.run(command, &args, Stdio::null(), false)?.output()?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

fn parse_name_status(bytes: &[u8]) -> Result<Vec<Changed>> {
    let mut parts = bytes.split(|&b| b == 0).peekable();
    let mut changed = Vec::new();
    while let Some(status_bytes) = parts.next() {
        if status_bytes.is_empty() && parts.peek().is_none() {
            break;
        }
        let status = String::from_utf8_lossy(status_bytes).into_owned();
        if status.starts_with('R') || status.starts_with('C') {
            let old = parts
                .next()
                .context("unexpected end of `git diff-tree` rename entry (old path)")?;
            let new = parts
                .next()
                .context("unexpected end of `git diff-tree` rename entry (new path)")?;
            changed.push(Changed {
                status,
                path: String::from_utf8_lossy(new).into_owned(),
                old_path: Some(String::from_utf8_lossy(old).into_owned()),
            });
        } else {
            let path = parts
                .next()
                .context("unexpected end of `git diff-tree` entry (path)")?;
            changed.push(Changed {
                status,
                path: String::from_utf8_lossy(path).into_owned(),
                old_path: None,
            });
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_name_status_handles_standard_and_rename_entries() -> Result<()> {
        let raw = b"M\0src/lib.rs\0A\0src/new.rs\0R100\0old/a.rs\0new/a.rs\0D\0gone.txt\0";
        let entries = parse_name_status(raw)?;
        assert_eq!(
            entries,
            vec![
                Changed {
                    status: "M".into(),
                    path: "src/lib.rs".into(),
                    old_path: None,
                },
                Changed {
                    status: "A".into(),
                    path: "src/new.rs".into(),
                    old_path: None,
                },
                Changed {
                    status: "R100".into(),
                    path: "new/a.rs".into(),
                    old_path: Some("old/a.rs".into()),
                },
                Changed {
                    status: "D".into(),
                    path: "gone.txt".into(),
                    old_path: None,
                },
            ]
        );
        assert!(parse_name_status(b"")?.is_empty());
        Ok(())
    }
}
