use anyhow::{Result, bail};
use rusqlite::params;
use serde_json::{Value, json};

use super::super::caller::Caller;
use crate::rex::{items, require_str, str_at};
use crate::store::Store;

/// Default cap on open worker split panes in a tab before `--split auto` overflows to detached.
pub const DEFAULT_MAX_SPLITS: usize = 3;

/// Where a split worker is placed relative to an existing pane in the caller's tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum SplitDirection {
    /// First worker splits right of the caller; later workers stack below the latest worker
    Auto,
    /// Split to the right of the anchor pane
    Right,
    /// Split below the anchor pane
    Below,
    /// Split to the left of the anchor pane
    Left,
    /// Split above the anchor pane
    Above,
}

#[derive(Clone, Copy, Debug)]
pub struct Split<'a> {
    pub direction: SplitDirection,
    pub anchor: Option<&'a str>,
    pub max_splits: usize,
}

pub(super) struct Resolved {
    pub anchor_id: String,
    pub window_id: String,
    pub direction: &'static str,
    pub side: &'static str,
    pub stack: Vec<String>,
}

fn split_axes(direction: SplitDirection) -> (&'static str, &'static str) {
    match direction {
        SplitDirection::Auto | SplitDirection::Right => ("horizontal", "after"),
        SplitDirection::Below => ("vertical", "after"),
        SplitDirection::Left => ("horizontal", "before"),
        SplitDirection::Above => ("vertical", "before"),
    }
}

fn block_window(list: &Value, block_id: &str) -> Option<String> {
    items(list, "/blocks")
        .iter()
        .find(|entry| str_at(entry, "/block_id") == Some(block_id))
        .and_then(|entry| str_at(entry, "/window_id"))
        .map(str::to_owned)
}

fn open_workers_in_window(
    store: &Store,
    owner: &Caller,
    list: &Value,
    window_id: &str,
) -> Result<Vec<String>> {
    let mut stmt = store.conn().prepare(
        "SELECT l.live_id
         FROM task t
         JOIN live l ON l.lineage = t.worker_lineage AND l.instance_id = ?1
         WHERE t.owner_runtime = ?2
           AND t.owner_native_id = ?3
           AND t.released_at IS NULL
           AND t.pane_state = 'open'
         ORDER BY t.created_at ASC, t.rowid ASC",
    )?;
    let rows = stmt.query_map(
        params![owner.instance, owner.runtime.as_str(), owner.native_id],
        |row| row.get::<_, String>(0),
    )?;
    let mut workers = Vec::new();
    for row in rows {
        let live_id = row?;
        if live_id != owner.block
            && block_window(list, &live_id).as_deref() == Some(window_id)
            && !workers.contains(&live_id)
        {
            workers.push(live_id);
        }
    }
    Ok(workers)
}

fn rebalance_steps(chain: &[String]) -> Vec<(&str, &str, f64)> {
    let len = chain.len();
    if len < 3 {
        return Vec::new();
    }
    (0..len - 1)
        .map(|idx| {
            let remaining = u32::try_from(len - idx).unwrap_or(u32::MAX);
            (
                chain[idx].as_str(),
                chain[idx + 1].as_str(),
                1.0 / f64::from(remaining),
            )
        })
        .collect()
}

pub(super) fn resolve(
    store: &Store,
    owner: &mut Caller,
    session: &str,
    split: Split<'_>,
) -> Result<Option<Resolved>> {
    let list = owner
        .rex
        .call("session.list_blocks", &json!({ "session_id": session }))?;
    if let Some(anchor) = split.anchor {
        let Some(window_id) = block_window(&list, anchor) else {
            bail!("anchor pane {anchor} is not placed in a window of session {session}");
        };
        let (direction, side) = match split.direction {
            SplitDirection::Auto if anchor != owner.block => ("vertical", "after"),
            other => split_axes(other),
        };
        return Ok(Some(Resolved {
            anchor_id: anchor.to_owned(),
            window_id,
            direction,
            side,
            stack: Vec::new(),
        }));
    }
    let owner_window = block_window(&list, &owner.block);
    match split.direction {
        SplitDirection::Auto => {
            let Some(window_id) = owner_window else {
                return Ok(None);
            };
            let existing = open_workers_in_window(store, owner, &list, &window_id)?;
            if existing.len() >= split.max_splits {
                return Ok(None);
            }
            if let Some(latest) = existing.last().cloned() {
                Ok(Some(Resolved {
                    anchor_id: latest,
                    window_id,
                    direction: "vertical",
                    side: "after",
                    stack: existing,
                }))
            } else {
                Ok(Some(Resolved {
                    anchor_id: owner.block.clone(),
                    window_id,
                    direction: "horizontal",
                    side: "after",
                    stack: Vec::new(),
                }))
            }
        }
        explicit => {
            let Some(window_id) = owner_window else {
                bail!(
                    "pane {} is detached; pass --anchor or omit --split",
                    owner.block
                );
            };
            let (direction, side) = split_axes(explicit);
            Ok(Some(Resolved {
                anchor_id: owner.block.clone(),
                window_id,
                direction,
                side,
                stack: Vec::new(),
            }))
        }
    }
}

pub(super) fn create(
    owner: &mut Caller,
    session: &str,
    id: &str,
    block: Value,
    resolved: &Resolved,
) -> Result<(String, Option<String>)> {
    let reply = owner.rex.call(
        "session.new_split",
        &json!({
            "session_id": session,
            "idempotency_key": id,
            "anchor_id": resolved.anchor_id,
            "direction": resolved.direction,
            "side": resolved.side,
            "focus": false,
            "layout": { "block": block },
        }),
    )?;
    let new_block = require_str(&reply, "/block_ids/0")?;
    if resolved.stack.len() >= 2 {
        let mut chain = resolved.stack.clone();
        chain.push(new_block.clone());
        for (before, after, ratio) in rebalance_steps(&chain) {
            if let Err(e) = owner.rex.call(
                "session.resize_pane",
                &json!({
                    "session_id": session,
                    "direction": "vertical",
                    "before_block_id": before,
                    "after_block_id": after,
                    "ratio": ratio,
                }),
            ) {
                log::debug!("could not rebalance split ({before}, {after}): {e:#}");
            }
        }
    }
    Ok((new_block, Some(resolved.window_id.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_axes_match_rex_session_new_split_schema() {
        assert_eq!(split_axes(SplitDirection::Auto), ("horizontal", "after"));
        assert_eq!(split_axes(SplitDirection::Right), ("horizontal", "after"));
        assert_eq!(split_axes(SplitDirection::Below), ("vertical", "after"));
        assert_eq!(split_axes(SplitDirection::Left), ("horizontal", "before"));
        assert_eq!(split_axes(SplitDirection::Above), ("vertical", "before"));
    }

    #[test]
    fn block_window_finds_placed_and_ignores_detached() {
        let list = json!({
            "blocks": [
                { "block_id": "block:a", "window_id": "window:1" },
                { "block_id": "block:b", "window_id": null }
            ]
        });
        assert_eq!(block_window(&list, "block:a").as_deref(), Some("window:1"));
        assert_eq!(block_window(&list, "block:b"), None);
        assert_eq!(block_window(&list, "block:missing"), None);
    }

    #[test]
    fn rebalance_steps_divide_stack_into_equal_heights() {
        let two = ["b1", "b2"].map(str::to_owned);
        assert!(rebalance_steps(&two).is_empty());

        let three = ["b1", "b2", "b3"].map(str::to_owned);
        let steps = rebalance_steps(&three);
        assert_eq!(steps.len(), 2);
        assert_eq!((steps[0].0, steps[0].1), ("b1", "b2"));
        assert!((steps[0].2 - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!((steps[1].0, steps[1].1), ("b2", "b3"));
        assert!((steps[1].2 - 0.5).abs() < 1e-9);

        let four = ["b1", "b2", "b3", "b4"].map(str::to_owned);
        let steps = rebalance_steps(&four);
        assert_eq!(steps.len(), 3);
        assert!((steps[0].2 - 0.25).abs() < 1e-9);
        assert!((steps[1].2 - 1.0 / 3.0).abs() < 1e-9);
        assert!((steps[2].2 - 0.5).abs() < 1e-9);
    }
}
