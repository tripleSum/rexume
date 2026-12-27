use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use crate::task;
use anyhow::{Context, Result, anyhow, bail};
use clap::builder::NonEmptyStringValueParser;
use serde_json::{Map, Value};

use super::locks;

#[derive(clap::Args)]
pub(in crate::cli) struct StartArgs {
    /// Unique request key for this owner, retained even after a failed launch
    #[arg(long)]
    pub(super) key: String,
    /// Group this delegation with the work in SCOPE
    #[arg(long)]
    pub(super) scope: Option<String>,
    /// Task title and worker pane label
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    pub(super) title: String,
    /// Worker directory (defaults to this process's working directory)
    #[arg(long)]
    pub(super) cwd: Option<PathBuf>,
    /// Paired Rex host label for a single remote round
    #[arg(long, requires_all = ["cwd", "revision", "channel_session"])]
    pub(super) host: Option<String>,
    /// Full Git HEAD expected in the executor's working tree
    #[arg(long, requires = "host")]
    pub(super) revision: Option<String>,
    /// Existing executor session ID for the socket forward only
    #[arg(long, requires = "host")]
    pub(super) channel_session: Option<String>,
    /// Open a background tab with this name instead of a detached pane
    #[arg(long, value_name = "NAME", value_parser = NonEmptyStringValueParser::new())]
    pub(super) tab: Option<String>,
    /// Open in a minimized floating layer in the caller's tab instead of detached
    #[arg(long, conflicts_with_all = ["tab", "split", "once"])]
    pub(super) float: bool,
    /// Open in a split beside the caller instead of detached (auto: right first, then below)
    #[arg(long, value_name = "DIRECTION", conflicts_with_all = ["tab", "once"])]
    pub(super) split: Option<task::SplitDirection>,
    /// Block ID to split beside instead of the caller or latest worker
    #[arg(
        long,
        value_name = "BLOCK",
        requires = "split",
        value_parser = NonEmptyStringValueParser::new()
    )]
    pub(super) anchor: Option<String>,
    /// Max open tiled split workers in the tab before `--split auto` uses a minimized floating layer
    #[arg(long, value_name = "N", requires = "split")]
    pub(super) max_splits: Option<NonZeroUsize>,
    /// Release a detached run on success without acknowledging its result
    #[arg(long, requires = "result_file", conflicts_with_all = ["tab", "keep_pane"])]
    pub(super) once: bool,
    /// Collect the first turn of an interactive agent
    #[arg(
        long,
        required_unless_present = "result_file",
        conflicts_with = "result_file"
    )]
    pub(super) interactive: bool,
    /// Collect an unused absolute file path after exit zero
    #[arg(long, value_name = "PATH", value_parser = absolute_path)]
    pub(super) result_file: Option<PathBuf>,
    /// Leave the worker's pane open after release
    #[arg(long)]
    pub(super) keep_pane: bool,
    /// Program and arguments, passed directly after --
    #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND")]
    pub(in crate::cli) command: Vec<String>,
}

#[derive(clap::Args)]
pub(in crate::cli) struct DiffArgs {
    #[command(flatten)]
    pub(super) task: super::TaskId,
    #[command(flatten)]
    pub(super) round: super::Round,
    /// Glob pattern of paths allowed to change (repeatable; unmatched paths go to out_of_scope)
    #[arg(long, value_name = "GLOB", value_parser = NonEmptyStringValueParser::new())]
    pub(super) allow: Vec<String>,
    /// Include the unified diff patch text in the JSON output
    #[arg(long)]
    pub(super) patch: bool,
}

pub(super) fn run_diff(dir: &Path, args: DiffArgs) -> Result<Value> {
    task::diff(
        dir,
        &args.task.id,
        args.round.round,
        &args.allow,
        args.patch,
    )
}

pub(super) fn run_start(dir: &Path, args: StartArgs) -> Result<Value> {
    let (cwd, remote) = destination(args.cwd, args.host, args.channel_session, args.revision)?;
    let meta = meta(std::env::var_os("REXUME_TASK_META"))?;
    let (id, _lock) = locks::reserve(dir)?;
    let split = args.split.map(|direction| task::Split {
        direction,
        anchor: args.anchor.as_deref(),
        max_splits: args
            .max_splits
            .map_or(task::DEFAULT_MAX_SPLITS, NonZeroUsize::get),
    });
    task::start(
        dir,
        &id,
        &task::Launch {
            remote,
            key: &args.key,
            scope: args.scope.as_deref(),
            title: &args.title,
            cwd: &cwd,
            tab: args.tab.as_deref(),
            split,
            float: args.float,
            once: args.once,
            result_file: args.result_file.as_deref(),
            keep_pane: args.keep_pane,
            command: &args.command,
            meta: &meta,
        },
    )
}

pub(super) const META_LIMIT: usize = 1024;

pub(super) fn meta(value: Option<OsString>) -> Result<String> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok("{}".to_owned());
    };
    let text = value
        .into_string()
        .map_err(|_| anyhow!("REXUME_TASK_META is not UTF-8 text"))?;
    if text.len() > META_LIMIT {
        bail!("REXUME_TASK_META is larger than 1 KiB");
    }
    serde_json::from_str::<Map<String, Value>>(&text)
        .context("REXUME_TASK_META is not a JSON object")?;
    Ok(text)
}

pub(super) fn absolute_path(text: &str) -> Result<PathBuf, &'static str> {
    let path = PathBuf::from(text);
    path.is_absolute()
        .then_some(path)
        .ok_or("not an absolute path")
}

pub(super) fn destination(
    cwd: Option<PathBuf>,
    host: Option<String>,
    session: Option<String>,
    revision: Option<String>,
) -> Result<(PathBuf, Option<task::Remote>)> {
    let remote = match (host, session, revision) {
        (Some(host), Some(session), Some(revision)) => Some(task::Remote {
            host,
            session,
            revision,
        }),
        (None, None, None) => None,
        _ => bail!("incomplete remote route"),
    };
    let cwd = if remote.is_some() {
        cwd.context("remote work requires --cwd")?
    } else {
        std::fs::canonicalize(cwd.unwrap_or_else(|| PathBuf::from(".")))
            .context("cannot resolve worker directory")?
    };
    Ok((cwd, remote))
}
