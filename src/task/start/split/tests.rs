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
fn view_helpers_find_windows_and_separate_tiled_from_floating() {
    let view = json!({
        "windows": [{
            "window_id": "window:1",
            "layers": [
                { "kind": "tiled", "blocks": [{ "block_id": "block:a" }] },
                { "kind": "floating", "state": "minimized", "blocks": [{ "block_id": "block:f" }] }
            ]
        }]
    });
    assert_eq!(block_window(&view, "block:a").as_deref(), Some("window:1"));
    assert_eq!(block_window(&view, "block:f").as_deref(), Some("window:1"));
    assert_eq!(block_window(&view, "block:detached"), None);
    let tiled = tiled_blocks_in_window(&view, "window:1");
    assert!(tiled.contains("block:a"));
    assert!(!tiled.contains("block:f"));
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
