use serde_json::{Value, json};

use super::{Orchestration, task};

fn block_entry<'a>(list: &'a Value, block: &str) -> Option<&'a Value> {
    list["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["block_id"] == block)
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

    // Start from a single-pane owner window so we exercise both branches of `--split auto`:
    // first worker splits right of owner; second worker stacks below the first worker.
    call(&["abandon", &w.id]);
    call(&["release", &w.id]);
    super::wait_until("initial worker pane to close", super::WAIT, || {
        block_entry(&list_blocks(), &w.worker)
            .is_none()
            .then_some(())
    });

    let mut ids = Vec::new();
    let mut workers = Vec::new();
    for key in ["s1", "s2"] {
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

    let summary = call(&["wait", &ids[0], &ids[1], "--all", "--timeout", "15"]);
    assert_eq!(summary["reason"], "finished");

    // Verify layout inside the owner's window: horizontal split at root, vertical split on the right.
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
    let root = &window["layers"][0]["layout"];
    assert_eq!(root["split"]["direction"], "horizontal");
    assert_eq!(root["split"]["before"]["block_id"], w.owner);
    let right = &root["split"]["after"]["split"];
    assert_eq!(right["direction"], "vertical");
    assert_eq!(right["before"]["block_id"], workers[0]);
    assert_eq!(right["after"]["block_id"], workers[1]);

    for (id, worker) in ids.iter().zip(workers.iter()) {
        call(&["release", id]);
        super::wait_until("the split worker pane to close", super::WAIT, || {
            let shown = call(&["show", id]);
            (shown["pane"]["state"] == "closed").then_some(())
        });
        assert!(block_entry(&list_blocks(), worker).is_none());
    }
}
