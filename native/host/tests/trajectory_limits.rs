#![cfg(all(
    unix,
    feature = "trajectory",
    feature = "input-control",
    feature = "window"
))]
//! Group `trajectory` retention limits (SIMULATED providers): screenshots are dropped first (from 80 % of maxBytes),
//! a turn that does not fit is degraded, and once the folder is full the owner's turn calls are REFUSED before
//! dispatch with `busy` + `limitReached` (nothing happens unrecorded). The byte total never exceeds maxBytes.
#[path = "trajectory_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::trajectory::{Limits, STUB_RESERVE};
use serde_json::json;
use std::path::{Path, PathBuf};
use support::*;

fn turn_bytes(dir: &Path) -> u64 {
    files(dir)
        .iter()
        .filter(|f| f.file_name().unwrap() != "trajectory.json")
        .map(|f| std::fs::metadata(f).unwrap().len())
        .sum()
}

#[test]
fn turn_limit_refuses_further_turns_before_dispatch() {
    let h = host(
        "turns",
        Opts {
            limits: Limits {
                max_turns: 10,
                max_bytes: 1 << 20,
            },
            ..Default::default()
        },
    );
    let mut c = h.client("turns");
    let t = ready(&mut c);
    let id = start(&mut c, json!({"maxTurns": 3}));
    for _ in 0..3 {
        c.call("window.list", json!({})).unwrap();
    }
    let delivered = h.input.log().len();
    let e = rpc_err(c.call(
        "input.act",
        json!({"op": "click", "target": t, "x": 5, "y": 5}),
    ));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Busy, Some("limitReached"))
    );
    assert_eq!(
        h.input.log().len(),
        delivered,
        "the refused act was never dispatched"
    );
    let e = rpc_err(c.call("window.list", json!({})));
    assert_eq!(e.reason.as_deref(), Some("limitReached"));
    let s = state(&mut c, &id);
    assert_eq!(
        (
            s["full"].as_bool(),
            s["turns"].as_u64(),
            s["refusedAtLimit"].as_u64()
        ),
        (Some(true), Some(3), Some(2)),
        "{s}"
    );
    // Non-turn calls and the trajectory methods still work; export ends the refusals.
    c.call("targets.list", json!({})).unwrap();
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let m = manifest(Path::new(ex["dir"].as_str().unwrap()));
    assert_eq!((m.turns, m.refused_at_limit), (3, 2));
    c.call("window.list", json!({})).unwrap();
}

#[test]
fn byte_limit_drops_screenshots_first_then_refuses() {
    let h = host("bytes", Opts::default());
    let mut c = h.client("bytes");
    let t = ready(&mut c);
    let max = 20_000u64; // 80 % = 16 000, refusals from 18 976: several turns without screenshots in between
    let id = start(&mut c, json!({"maxBytes": max}));
    subscribe_and_wait(&mut c, &t);
    let mut ok = 0u64;
    let mut refused = None;
    for _ in 0..100 {
        match c.call(
            "input.act",
            json!({"op": "click", "target": t, "x": 5, "y": 5}),
        ) {
            Ok(_) => ok += 1,
            Err(e) => {
                refused = Some(e);
                break;
            }
        }
    }
    let e = match refused {
        Some(monio_native_client::ClientError::Rpc(e)) => e,
        other => panic!("expected a limit refusal, got {other:?}"),
    };
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Busy, Some("limitReached"))
    );
    let s = state(&mut c, &id);
    let from = s["screenshotsDroppedFrom"]
        .as_u64()
        .expect("screenshots were dropped");
    assert!(from > 1 && from <= ok, "dropped from turn {from} of {ok}");
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let dir = PathBuf::from(ex["dir"].as_str().unwrap());
    for n in 1..=ok {
        let shot = dir.join(format!("turn-{n:04}/after.synthetic")).exists();
        assert_eq!(
            shot,
            n < from,
            "turn {n}: screenshot iff before turn {from}"
        );
    }
    let m = manifest(&dir);
    assert_eq!(m.turns, ok);
    assert_eq!(m.screenshots_dropped_from, Some(from));
    assert!(m.bytes <= max, "{} > {max}", m.bytes);
    assert_eq!(turn_bytes(&dir), m.bytes);
    assert!(m.refused_at_limit >= 1);
}

#[test]
fn a_turn_that_does_not_fit_drops_its_tree_before_anything_else() {
    let h = host("degrade", Opts::default());
    let mut c = h.client("degrade");
    let t = ready(&mut c);
    // Measure an inline-tree snapshot turn with room to spare.
    let id = start(
        &mut c,
        json!({"options": {"tree": "inline", "screenshots": "none"}}),
    );
    c.call("ui.snapshot", json!({"target": t})).unwrap();
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let d1 = PathBuf::from(ex["dir"].as_str().unwrap());
    let tree = std::fs::metadata(d1.join("turn-0001/tree.json"))
        .unwrap()
        .len();
    let act = std::fs::metadata(d1.join("turn-0001/action.json"))
        .unwrap()
        .len();
    let max = STUB_RESERVE + 100;
    assert!(
        act + tree > max && act + 40 <= max,
        "fixture sizes: action {act}, tree {tree}"
    );
    // Same turn under a byte limit it cannot fit: the tree is dropped, the action stays.
    let id = start(
        &mut c,
        json!({"options": {"tree": "inline", "screenshots": "none"}, "maxBytes": max}),
    );
    c.call("ui.snapshot", json!({"target": t})).unwrap();
    let e = rpc_err(c.call("ui.snapshot", json!({"target": t})));
    assert_eq!(e.reason.as_deref(), Some("limitReached"));
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    let d2 = PathBuf::from(ex["dir"].as_str().unwrap());
    assert!(!d2.join("turn-0001/tree.json").exists());
    assert_eq!(action(&d2, 1)["tree"]["skipped"], "limitReached");
    assert!(manifest(&d2).bytes <= max);
}

#[test]
fn a_session_may_lower_but_never_raise_the_owner_ceilings() {
    let h = host(
        "ceil",
        Opts {
            limits: Limits {
                max_turns: 50,
                max_bytes: 50_000,
            },
            ..Default::default()
        },
    );
    let mut c = h.client("ceil");
    ready(&mut c);
    let e = rpc_err(c.call("trajectory.start", json!({"maxBytes": 50_001})));
    assert_eq!(e.reason.as_deref(), Some("limitAboveCeiling"));
    let r = c
        .call("trajectory.start", json!({"maxTurns": 7, "maxBytes": 9000}))
        .unwrap();
    assert_eq!(r["limits"], json!({"maxTurns": 7, "maxBytes": 9000}));
    let d = c.describe().unwrap();
    assert_eq!(
        group(&d, "trajectory")["limits"],
        json!({"maxTurns": 50, "maxBytes": 50_000})
    );
}
