use serde_json::{Value, json};

use super::{Orchestration, task};

fn block_entry<'a>(list: &'a Value, block: &str) -> Option<&'a Value> {
    list["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["block_id"] == block)
}

fn assert_balanced_three_splits(view: &Value, owner_window: &str, owner: &str, workers: &[String]) {
    let window = view["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|win| win["window_id"] == owner_window)
        .unwrap();
    assert_eq!(window["focused_block_id"], owner);
    let layers = window["layers"].as_array().unwrap();
    let tiled = layers.iter().find(|l| l["kind"] == "tiled").unwrap();
    let root = &tiled["layout"];
    assert_eq!(root["split"]["direction"], "horizontal");
    assert_eq!(root["split"]["before"]["block_id"], owner);
    let right = &root["split"]["after"]["split"];
    assert_eq!(right["direction"], "vertical");
    assert_eq!(right["before"]["block_id"], workers[0]);
    let outer_ratio = right["ratio"].as_f64().unwrap();
    assert!(
        (outer_ratio - 1.0 / 3.0).abs() < 0.02,
        "expected ~1/3 ratio on top vertical split, got {outer_ratio}"
    );
    let lower = &right["after"]["split"];
    assert_eq!(lower["direction"], "vertical");
    assert_eq!(lower["before"]["block_id"], workers[1]);
    assert_eq!(lower["after"]["block_id"], workers[2]);
    let inner_ratio = lower["ratio"].as_f64().unwrap();
    assert!(
        (inner_ratio - 0.5).abs() < 0.02,
        "expected ~0.5 ratio on lower vertical split, got {inner_ratio}"
    );
    let floating = layers
        .iter()
        .find(|l| {
            l["kind"] == "floating"
                && l["blocks"]
                    .as_array()
                    .is_some_and(|bs| bs.iter().any(|b| b["block_id"] == workers[3]))
        })
        .expect("4th worker should overflow into a floating layer in the same window");
    assert_eq!(floating["state"], "minimized");
}

#[test]
#[ignore = "needs a Rex server"]
fn split_auto_places_first_right_then_below_and_closes_on_release() {
    let w = Orchestration::start();
    let call = |args: &[&str]| task(&w.server, &w.state, &w.owner, args);
    let list_blocks = || {
        w.server
            .call("session.list_blocks", &json!({ "session_id": w.session }))
    };
    let owner_window = block_entry(&list_blocks(), &w.owner).unwrap()["window_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Start from a single-pane owner window to verify all `--split auto` phases:
    // s1 right of owner, s2 below s1, s3 below s2 with equal 1/3 rebalance, s4 minimized floating.
    call(&["abandon", &w.id]);
    call(&["release", &w.id]);
    super::wait_until("initial worker pane to close", super::WAIT, || {
        block_entry(&list_blocks(), &w.worker)
            .is_none()
            .then_some(())
    });

    let mut ids = Vec::new();
    let mut workers = Vec::new();
    for key in ["s1", "s2", "s3", "s4"] {
        let output = w.state.join(key);
        let path = output.to_str().unwrap();
        let started = call(&[
            "start",
            "--key",
            key,
            "--title",
            key,
            "--split",
            "auto",
            "--result-file",
            path,
            "--",
            "sh",
            "-c",
            r#"printf '%s' "$2" > "$1""#,
            "sh",
            path,
            key,
        ]);
        let worker = started["worker"].as_str().unwrap().to_owned();
        let entry = block_entry(&list_blocks(), &worker).unwrap().clone();
        assert_eq!(entry["placement"], "placed");
        assert_eq!(entry["window_id"], owner_window);
        ids.push(started["id"].as_str().unwrap().to_owned());
        workers.push(worker);
    }

    let summary = call(&[
        "wait",
        &ids[0],
        &ids[1],
        &ids[2],
        &ids[3],
        "--all",
        "--timeout",
        "15",
    ]);
    assert_eq!(summary["reason"], "finished");

    let view = w
        .server
        .call("session.view", &json!({ "session_id": w.session }));
    assert_balanced_three_splits(&view, &owner_window, &w.owner, &workers);

    for (id, worker) in ids.iter().zip(workers.iter()) {
        call(&["release", id]);
        super::wait_until("the worker pane to close", super::WAIT, || {
            let shown = call(&["show", id]);
            (shown["pane"]["state"] == "closed").then_some(())
        });
        assert!(block_entry(&list_blocks(), worker).is_none());
    }

    verify_direct_float(&w, &owner_window);
}

fn verify_direct_float(w: &Orchestration, owner_window: &str) {
    let call = |args: &[&str]| task(&w.server, &w.state, &w.owner, args);
    let list_blocks = || {
        w.server
            .call("session.list_blocks", &json!({ "session_id": w.session }))
    };
    let float_out = w.state.join("f1");
    let float_path = float_out.to_str().unwrap();
    let floated = call(&[
        "start",
        "--key",
        "f1",
        "--title",
        "f1",
        "--float",
        "--result-file",
        float_path,
        "--",
        "sh",
        "-c",
        r#"printf '%s' "$2" > "$1""#,
        "sh",
        float_path,
        "f1",
    ]);
    let f_id = floated["id"].as_str().unwrap().to_owned();
    let f_worker = floated["worker"].as_str().unwrap().to_owned();
    assert_eq!(
        call(&["wait", &f_id, "--timeout", "15"])["state"],
        "completed"
    );
    let view = w
        .server
        .call("session.view", &json!({ "session_id": w.session }));
    let window = view["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|win| win["window_id"] == owner_window)
        .unwrap();
    assert_eq!(window["focused_block_id"], w.owner);
    let layer = window["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| {
            l["kind"] == "floating"
                && l["blocks"]
                    .as_array()
                    .is_some_and(|bs| bs.iter().any(|b| b["block_id"] == f_worker))
        })
        .expect("--float should place the worker in a floating layer");
    assert_eq!(layer["state"], "minimized");
    call(&["release", &f_id]);
    super::wait_until("the floated worker pane to close", super::WAIT, || {
        let shown = call(&["show", &f_id]);
        (shown["pane"]["state"] == "closed").then_some(())
    });
    assert!(block_entry(&list_blocks(), &f_worker).is_none());
}
