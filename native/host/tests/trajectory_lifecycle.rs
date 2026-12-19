#![cfg(all(
    unix,
    feature = "trajectory",
    feature = "input-control",
    feature = "window"
))]
//! Group `trajectory` lifecycle with SIMULATED providers: start -> turns -> stop -> export, retention at session end
//! and host exit, default OFF (hooks write nothing without an active trajectory), turn order and ownership.
#[path = "trajectory_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_host::Retain;
use serde_json::json;
use std::time::Duration;
use support::*;

#[test]
fn start_actions_stop_export_gives_a_decodable_folder_with_matching_turns() {
    let h = host("life", Opts::default());
    let mut c = h.client("life");
    let t = ready(&mut c);
    let id = start(&mut c, json!({"options": {"tree": "inline"}}));
    assert_eq!(id.len(), 16, "16 hex random id");
    subscribe_and_wait(&mut c, &t);
    c.call("window.list", json!({})).unwrap();
    let blue = snap_token(&mut c, &t, "Blue");
    c.call("input.act", json!({"op": "click", "elementToken": blue}))
        .unwrap();
    let name = snap_token(&mut c, &t, "Name");
    c.call(
        "input.act",
        json!({"op": "type", "elementToken": name, "text": "hello"}),
    )
    .unwrap();
    let st = c.call("trajectory.stop", json!({"trajId": id})).unwrap();
    assert_eq!(
        (st["state"].as_str(), st["turns"].as_u64()),
        (Some("stopped"), Some(5)),
        "{st}"
    );
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let dir = std::path::PathBuf::from(ex["dir"].as_str().unwrap());
    assert_eq!(dir, h.dir.join(format!("{id}.traj")));
    assert!(
        !h.dir.join(format!("{id}.partial")).exists(),
        "renamed, not copied"
    );
    let m = manifest(&dir);
    assert_eq!(m.schema, "monio.trajectory");
    assert_eq!(m.version, 1);
    assert_eq!(m.traj_id, id);
    assert!(m.complete);
    assert_eq!(m.reason.as_deref(), Some("requested"));
    assert_eq!(m.turns, 5);
    assert_eq!(m.options.typed_text, "lengthOnly");
    assert_eq!(m.options.tree, "inline");
    assert_eq!(m.redaction.typed_text, "lengthOnly");
    assert!(m.simulated);
    let methods: Vec<String> = (1..=5)
        .map(|n| action(&dir, n)["method"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        methods,
        [
            "window.list",
            "ui.snapshot",
            "input.act",
            "ui.snapshot",
            "input.act"
        ]
    );
    for n in 1..=5 {
        assert_eq!(action(&dir, n)["turn"], n);
    }
    assert!(!dir.join("turn-0006").exists());
    // Inline tree and the approved-window screenshot for the snapshot turn.
    assert!(dir.join("turn-0002/tree.json").is_file());
    let shot = std::fs::read(dir.join("turn-0002/after.synthetic")).unwrap();
    let (marker, _) = monio_native_core::capture::parse_synthetic(&shot).unwrap();
    assert_eq!(
        marker, "SRC-A",
        "screenshot is of the approved window acted on"
    );
    assert_eq!(action(&dir, 3)["element"]["role"], "AXButton");
    // The host forgot it: state by id is notFound, and its byte count matches the files.
    assert_eq!(
        rpc_err(c.call("trajectory.state", json!({"trajId": id}))).code,
        ErrorCode::NotFound
    );
    let on_disk: u64 = files(&dir)
        .iter()
        .filter(|f| f.file_name().unwrap() != "trajectory.json")
        .map(|f| std::fs::metadata(f).unwrap().len())
        .sum();
    assert_eq!(on_disk, m.bytes);
}

#[test]
fn export_of_an_active_trajectory_finalizes_it_with_reason_exported() {
    let h = host("exact", Opts::default());
    let mut c = h.client("exact");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let m = manifest(std::path::Path::new(ex["dir"].as_str().unwrap()));
    assert!(m.complete);
    assert_eq!((m.reason.as_deref(), m.turns), (Some("exported"), 1));
    // Exported means the hooks stopped: further calls record nothing.
    c.call("window.list", json!({})).unwrap();
    assert_eq!(
        manifest(std::path::Path::new(ex["dir"].as_str().unwrap())).turns,
        1
    );
    assert_eq!(h.policy_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn session_stop_without_export_deletes_the_folder() {
    let h = host("sstop", Opts::default());
    let mut c = h.client("sstop");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    state(&mut c, &id); // the writer is asynchronous: state flushes it
    assert!(h.dir.join(format!("{id}.partial/turn-0001")).exists());
    c.call("session.stop", json!({})).unwrap();
    eventually("folder deleted", || h.names() == ["owner.lock"]);
}

#[test]
fn stopped_trajectory_is_still_deleted_at_session_close() {
    let h = host("sclose", Opts::default());
    let mut c = h.client("sclose");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("trajectory.stop", json!({"trajId": id})).unwrap();
    assert!(
        h.dir.join(format!("{id}.partial")).is_dir(),
        "kept until session end"
    );
    c.call("session.close", json!({})).unwrap();
    assert_eq!(h.names(), ["owner.lock"]);
}

#[test]
fn disconnect_without_export_deletes_the_folder() {
    let h = host("disc", Opts::default());
    let mut c = h.client("disc");
    ready(&mut c);
    start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    drop(c);
    eventually("folder deleted on disconnect", || {
        h.names() == ["owner.lock"]
    });
}

#[test]
fn lease_expiry_deletes_the_folder() {
    let h = host(
        "lease",
        Opts {
            lease_ms: 300,
            ..Default::default()
        },
    );
    let mut c = h.client("lease");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    assert!(h.dir.join(format!("{id}.partial")).is_dir());
    // No calls: the reaper stops the idle session.
    eventually("folder deleted on lease expiry", || {
        h.names() == ["owner.lock"]
    });
    drop(c);
}

#[test]
fn exported_folder_survives_session_end_and_host_exit() {
    let mut h = host("keep", Opts::default());
    let mut c = h.client("keep");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    c.call("trajectory.export", json!({"trajId": id})).unwrap();
    c.call("session.stop", json!({})).unwrap();
    drop(c);
    h.shutdown();
    let kept = h.dir.join(format!("{id}.traj"));
    assert!(kept.join("turn-0001/action.json").is_file());
    assert!(manifest(&kept).complete);
}

#[test]
fn clean_host_exit_deletes_unexported_trajectories() {
    let mut h = host("hexit", Opts::default());
    let mut c = h.client("hexit");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    state(&mut c, &id);
    assert!(h.dir.join(format!("{id}.partial")).is_dir());
    h.shutdown();
    drop(c);
    assert_eq!(names(&h.dir), ["owner.lock"]);
}

#[test]
fn retain_none_deletes_at_stop_but_export_of_active_still_works() {
    let h = host(
        "rnone",
        Opts {
            retain: Retain::None,
            ..Default::default()
        },
    );
    let mut c = h.client("rnone");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    let st = c.call("trajectory.stop", json!({"trajId": id})).unwrap();
    assert_eq!(st["deleted"], true, "{st}");
    assert_eq!(h.names(), ["owner.lock"]);
    let id = start(&mut c, json!({}));
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    assert!(std::path::Path::new(ex["dir"].as_str().unwrap()).is_dir());
}

#[test]
fn discard_deletes_an_active_or_stopped_trajectory() {
    let h = host("disc2", Opts::default());
    let mut c = h.client("disc2");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    let r = c.call("trajectory.discard", json!({"trajId": id})).unwrap();
    assert_eq!(r["discarded"], true);
    assert_eq!(h.names(), ["owner.lock"]);
    let id = start(&mut c, json!({}));
    c.call("trajectory.stop", json!({"trajId": id})).unwrap();
    c.call("trajectory.discard", json!({"trajId": id})).unwrap();
    assert_eq!(h.names(), ["owner.lock"]);
    assert_eq!(
        rpc_err(c.call("trajectory.export", json!({"trajId": id}))).code,
        ErrorCode::NotFound
    );
}

#[test]
fn hooks_are_noops_without_an_active_trajectory() {
    let h = host("noop", Opts::default());
    let mut c = h.client("noop");
    let t = ready(&mut c);
    // Default OFF: a configured, granted host records nothing until trajectory.start.
    subscribe_and_wait(&mut c, &t);
    for _ in 0..20 {
        c.call("window.list", json!({})).unwrap();
        let tok = snap_token(&mut c, &t, "Blue");
        c.call("input.act", json!({"op": "click", "elementToken": tok}))
            .unwrap();
    }
    assert_eq!(
        h.names(),
        ["owner.lock"],
        "nothing written without a trajectory"
    );
    let d = c.describe().unwrap();
    assert_eq!(group(&d, "trajectory")["active"], 0);
    // After a stop the hooks are off again: the turn count does not move.
    let id = start(&mut c, json!({}));
    c.call("window.list", json!({})).unwrap();
    c.call("trajectory.stop", json!({"trajId": id})).unwrap();
    let before = files(&h.dir.join(format!("{id}.partial"))).len();
    for _ in 0..5 {
        c.call("window.list", json!({})).unwrap();
    }
    assert_eq!(files(&h.dir.join(format!("{id}.partial"))).len(), before);
    assert_eq!(state(&mut c, &id)["turns"], 1);
}

#[test]
fn only_the_owner_sessions_calls_are_turns() {
    let h = host("owner", Opts::default());
    let mut a = h.client("owner-a");
    let mut b = h.client("owner-b");
    ready(&mut a);
    ready(&mut b);
    let id = start(&mut a, json!({}));
    for _ in 0..3 {
        b.call("window.list", json!({})).unwrap();
    }
    a.call("window.list", json!({})).unwrap();
    assert_eq!(state(&mut a, &id)["turns"], 1);
}

#[test]
fn refused_calls_are_turns_with_code_and_reason_only() {
    let h = host("refturn", Opts::default());
    let mut c = h.client("refturn");
    open(&mut c, ALL);
    let ts = c.call("targets.list", json!({})).unwrap();
    let t = ts["targets"][0]["target"].as_str().unwrap().to_string();
    let id = start(&mut c, json!({}));
    // Not approved: refused, and the refusal is evidence.
    let e = rpc_err(c.call(
        "input.act",
        json!({"op": "click", "target": t, "x": 1, "y": 1}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let dir = std::path::PathBuf::from(ex["dir"].as_str().unwrap());
    let a = action(&dir, 1);
    assert_eq!(a["error"]["code"], "notAuthorized", "{a}");
    assert!(a.get("result").is_none());
    assert!(
        a.get("screenshot").is_none(),
        "no screenshot for a refused turn"
    );
    assert!(
        !folder_contains(&dir, &e.message),
        "message text is never stored"
    );
}

#[test]
fn describe_reports_the_configured_group() {
    let h = host("desc", Opts::default());
    let mut c = h.client("desc");
    let d = c.describe().unwrap();
    let g = group(&d, "trajectory");
    assert_eq!(g["state"], "available", "{g}");
    assert_eq!(g["exportPolicy"], true);
    assert_eq!(g["typedText"], "lengthOnly");
    assert_eq!(g["adoptPartial"], "notSupported");
    assert!(
        d["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("trajectory.export"))
    );
    let r = open(&mut c, &["trajectory.record", "artifact.export"]);
    assert_eq!(
        r["granted"],
        json!(["trajectory.record", "artifact.export"]),
        "{r}"
    );
    std::thread::sleep(Duration::from_millis(1));
}
