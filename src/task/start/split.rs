use std::collections::HashSet;

use anyhow::{Result, bail};
use rusqlite::params;
use serde_json::{Value, json};

use super::super::caller::Caller;
use crate::rex::{items, require_str, str_at};
use crate::store::Store;

/// Default cap on open tiled worker split panes in a tab before `--split auto` overflows into a
/// minimized floating layer in the same tab.
pub const DEFAULT_MAX_SPLITS: usize = 3;

/// Bounds `[x, y, w, h]` used when expanding an overflow floating worker over the right column.
const FLOATING_BOUNDS: [f64; 4] = [0.52, 0.08, 0.44, 0.78];

/// Where a split worker is placed relative to an existing pane in the caller's tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum SplitDirection {
    /// First worker splits right of the caller; later workers stack below up to `--max-splits`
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

pub(super) enum Resolved {
    Split {
        anchor_id: String,
        window_id: String,
        direction: &'static str,
        side: &'static str,
        stack: Vec<String>,
    },
    Floating {
        window_id: String,
    },
}

fn split_axes(direction: SplitDirection) -> (&'static str, &'static str) {
    match direction {
        SplitDirection::Auto | SplitDirection::Right => ("horizontal", "after"),
        SplitDirection::Below => ("vertical", "after"),
        SplitDirection::Left => ("horizontal", "before"),
        SplitDirection::Above => ("vertical", "before"),
    }
}

fn block_window(view: &Value, block_id: &str) -> Option<String> {
    for window in items(view, "/windows") {
        let Some(window_id) = str_at(window, "/window_id") else {
            continue;
        };
        for layer in items(window, "/layers") {
            if items(layer, "/blocks")
                .iter()
                .any(|entry| str_at(entry, "/block_id") == Some(block_id))
            {
                return Some(window_id.to_owned());
            }
        }
    }
    None
}

fn tiled_blocks_in_window(view: &Value, window_id: &str) -> HashSet<String> {
    let mut blocks = HashSet::new();
    for window in items(view, "/windows") {
        if str_at(window, "/window_id") != Some(window_id) {
            continue;
        }
        for layer in items(window, "/layers") {
            if str_at(layer, "/kind") != Some("tiled") {
                continue;
            }
            for entry in items(layer, "/blocks") {
                if let Some(id) = str_at(entry, "/block_id") {
                    blocks.insert(id.to_owned());
                }
            }
        }
    }
    blocks
}

fn open_tiled_workers_in_window(
    store: &Store,
    owner: &Caller,
    view: &Value,
    window_id: &str,
) -> Result<Vec<String>> {
    let tiled = tiled_blocks_in_window(view, window_id);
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
        if live_id != owner.block && tiled.contains(&live_id) && !workers.contains(&live_id) {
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
    let view = owner
        .rex
        .call("session.view", &json!({ "session_id": session }))?;
    if let Some(anchor) = split.anchor {
        let Some(window_id) = block_window(&view, anchor) else {
            bail!("anchor pane {anchor} is not placed in a window of session {session}");
        };
        let (direction, side) = match split.direction {
            SplitDirection::Auto if anchor != owner.block => ("vertical", "after"),
            other => split_axes(other),
        };
        return Ok(Some(Resolved::Split {
            anchor_id: anchor.to_owned(),
            window_id,
            direction,
            side,
            stack: Vec::new(),
        }));
    }
    let owner_window = block_window(&view, &owner.block);
    match split.direction {
        SplitDirection::Auto => {
            let Some(window_id) = owner_window else {
                return Ok(None);
            };
            let existing = open_tiled_workers_in_window(store, owner, &view, &window_id)?;
            if existing.len() >= split.max_splits {
                return Ok(Some(Resolved::Floating { window_id }));
            }
            if let Some(latest) = existing.last().cloned() {
                Ok(Some(Resolved::Split {
                    anchor_id: latest,
                    window_id,
                    direction: "vertical",
                    side: "after",
                    stack: existing,
                }))
            } else {
                Ok(Some(Resolved::Split {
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
            Ok(Some(Resolved::Split {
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
    match resolved {
        Resolved::Split {
            anchor_id,
            window_id,
            direction,
            side,
            stack,
        } => {
            let reply = owner.rex.call(
                "session.new_split",
                &json!({
                    "session_id": session,
                    "idempotency_key": id,
                    "anchor_id": anchor_id,
                    "direction": direction,
                    "side": side,
                    "focus": false,
                    "layout": { "block": block },
                }),
            )?;
            let new_block = require_str(&reply, "/block_ids/0")?;
            if stack.len() >= 2 {
                let mut chain = stack.clone();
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
            Ok((new_block, Some(window_id.clone())))
        }
        Resolved::Floating { window_id } => spawn_floating(owner, session, id, window_id, block),
    }
}

pub(super) fn create_floating(
    owner: &mut Caller,
    session: &str,
    id: &str,
    block: Value,
) -> Result<(String, Option<String>)> {
    let view = owner
        .rex
        .call("session.view", &json!({ "session_id": session }))?;
    let Some(window_id) = block_window(&view, &owner.block) else {
        bail!("pane {} is detached; omit --float", owner.block);
    };
    spawn_floating(owner, session, id, &window_id, block)
}

fn spawn_floating(
    owner: &mut Caller,
    session: &str,
    id: &str,
    window_id: &str,
    block: Value,
) -> Result<(String, Option<String>)> {
    let reply = owner.rex.call(
        "session.new_layer",
        &json!({
            "session_id": session,
            "window_id": window_id,
            "idempotency_key": id,
            "bounds": FLOATING_BOUNDS,
            "focus": false,
            "layout": { "block": block },
        }),
    )?;
    let new_block = require_str(&reply, "/block_ids/0")?;
    let layer_id = require_str(&reply, "/layer_id")?;
    if let Err(e) = owner.rex.call(
        "session.set_layer_state",
        &json!({
            "session_id": session,
            "layer_id": layer_id,
            "state": "minimized",
        }),
    ) {
        log::debug!("could not minimize floating layer {layer_id}: {e:#}");
    }
    Ok((new_block, Some(window_id.to_owned())))
}

#[cfg(test)]
mod tests;
