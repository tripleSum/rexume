use anyhow::{Result, bail};
use rusqlite::params;
use serde_json::{Value, json};

use super::super::caller::Caller;
use crate::rex::{items, require_str, str_at};
use crate::store::Store;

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
}

pub(super) struct Resolved {
    pub anchor_id: String,
    pub window_id: String,
    pub direction: &'static str,
    pub side: &'static str,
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

fn latest_open_worker_in_window(
    store: &Store,
    owner: &Caller,
    list: &Value,
    window_id: &str,
) -> Result<Option<String>> {
    let mut stmt = store.conn().prepare(
        "SELECT l.live_id
         FROM task t
         JOIN live l ON l.lineage = t.worker_lineage AND l.instance_id = ?1
         WHERE t.owner_runtime = ?2
           AND t.owner_native_id = ?3
           AND t.released_at IS NULL
           AND t.pane_state = 'open'
         ORDER BY t.created_at DESC, t.rowid DESC",
    )?;
    let rows = stmt.query_map(
        params![owner.instance, owner.runtime.as_str(), owner.native_id],
        |row| row.get::<_, String>(0),
    )?;
    for row in rows {
        let live_id = row?;
        if live_id != owner.block && block_window(list, &live_id).as_deref() == Some(window_id) {
            return Ok(Some(live_id));
        }
    }
    Ok(None)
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
        }));
    }
    let owner_window = block_window(&list, &owner.block);
    match split.direction {
        SplitDirection::Auto => {
            let Some(window_id) = owner_window else {
                return Ok(None);
            };
            if let Some(existing) = latest_open_worker_in_window(store, owner, &list, &window_id)? {
                Ok(Some(Resolved {
                    anchor_id: existing,
                    window_id,
                    direction: "vertical",
                    side: "after",
                }))
            } else {
                Ok(Some(Resolved {
                    anchor_id: owner.block.clone(),
                    window_id,
                    direction: "horizontal",
                    side: "after",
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
    Ok((
        require_str(&reply, "/block_ids/0")?,
        Some(resolved.window_id.clone()),
    ))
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
}
