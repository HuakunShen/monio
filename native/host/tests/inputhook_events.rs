#![cfg(all(feature = "input-hook", feature = "input-inject"))]
//! G14 delivery rules end to end (SIMULATED provider, in-process host): key redaction (marker test with positive and
//! negative controls), secure-input suppression, provenance passthrough, escape chord, grab blocking, rate ceiling,
//! bounded ring, owner-only delivery.
#[path = "inputhook_support/mod.rs"]
mod support;

use monio_native_core::inputhook::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use support::*;

const ALL_KEYS_POLICY: &str = r#"{"classes":["pointer-move","button","wheel","key"],"keys":"all","rate":1000,
  "maxDurationSeconds":60,"indicator":true,"escapeChord":"ctrl+opt+cmd+esc","allowGrab":true,"bufferEvents":64}"#;

fn type_a(h: &H) {
    h.hook.feed(RawEvent::key(
        "keyDown",
        "KeyA",
        None,
        0,
        Provenance::Unknown,
    ));
    h.hook.feed(RawEvent::key(
        "typed",
        "KeyA",
        Some('a'),
        0,
        Provenance::Unknown,
    ));
    h.hook
        .feed(RawEvent::key("keyUp", "KeyA", None, 0, Provenance::Unknown));
}

/// The marker: does any delivered event carry the printable key or its character?
fn leaks(v: &Value) -> bool {
    let s = v["events"].to_string();
    s.contains("KeyA") || s.contains("\"a\"")
}

#[test]
fn printable_keys_never_leave_without_all_and_keys_capability() {
    for (policy, caps, expect_leak) in [
        (POLICY, ALL_CAPS, false),                          // keys:none
        (ALL_KEYS_POLICY, &ALL_CAPS[..4] as &[&str], true), // keys:all + listen.keys: positive control
    ] {
        let h = host(
            "redact",
            Opts {
                policy: Some(policy.into()),
                ..Default::default()
            },
        );
        let mut c = h.client("t");
        open(&mut c, caps);
        c.call("inputhook.start", json!({})).unwrap();
        type_a(&h);
        let v = poll(&mut c);
        assert_eq!(leaks(&v), expect_leak, "{policy}: {v}");
        if !expect_leak {
            let ev = v["events"].as_array().unwrap();
            assert_eq!(ev.len(), 2, "down+up, typed dropped: {v}");
            assert!(
                ev.iter()
                    .all(|e| e["key"] == "redacted" && e.get("char").is_none())
            );
        }
    }
}

#[test]
fn keys_all_policy_without_keys_capability_is_still_redacted() {
    // Negative control of the capability half: the policy allows content, the session lacks input.hook.listen.keys.
    let h = host(
        "redact2",
        Opts {
            policy: Some(ALL_KEYS_POLICY.into()),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    open(&mut c, &["input.hook.listen"]);
    let r = c.call("inputhook.start", json!({})).unwrap();
    assert_eq!(r["keys"], "modifiers");
    type_a(&h);
    h.hook.feed(RawEvent::key(
        "keyDown",
        "ShiftLeft",
        None,
        MOD_SHIFT,
        Provenance::Unknown,
    ));
    let v = poll(&mut c);
    assert!(!leaks(&v), "{v}");
    assert_eq!(
        v["events"][2]["key"], "ShiftLeft",
        "modifiers are named: {v}"
    );
    assert_eq!(v["events"][2]["modifiers"], json!(["shift"]));
}

#[test]
fn secure_input_suppresses_every_key_event() {
    let h = host(
        "secure",
        Opts {
            policy: Some(ALL_KEYS_POLICY.into()),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call(
        "inputhook.start",
        json!({"grab": true, "block": ["key", "pointer-move"]}),
    )
    .unwrap();
    h.hook.secure.store(true, Ordering::SeqCst);
    type_a(&h);
    h.hook.feed(RawEvent::key(
        "keyDown",
        "ShiftLeft",
        None,
        MOD_SHIFT,
        Provenance::Unknown,
    ));
    h.hook
        .feed(RawEvent::pointer("move", 1.0, 1.0, Provenance::Unknown));
    let v = poll(&mut c);
    assert_eq!(v["secureInputActive"], true);
    assert_eq!(v["suppressedSecure"], 4, "{v}");
    let ev = v["events"].as_array().unwrap();
    assert_eq!(ev.len(), 1, "only the pointer: {v}");
    assert_eq!(ev[0]["class"], "pointer-move");
    // Never blocked while secure input is on (the user's password typing reaches its field).
    let d = h.hook.decisions.lock().unwrap().clone();
    assert!(
        d.iter()
            .filter(|(e, _)| e.class == EventClass::Key)
            .all(|(_, d)| *d == GrabDecision::Pass)
    );
    h.hook.secure.store(false, Ordering::SeqCst);
    type_a(&h);
    assert_eq!(
        poll(&mut c)["events"].as_array().unwrap().len(),
        3,
        "positive control: delivered when off"
    );
}

#[test]
fn provenance_is_passed_through_and_unknown_is_never_upgraded() {
    let h = host("prov", Opts::default());
    let mut c = h.client("t");
    let t = ready(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({})).unwrap();
    for p in [
        Provenance::Unknown,
        Provenance::Physical,
        Provenance::Synthetic,
    ] {
        h.hook.feed(RawEvent::pointer("move", 1.0, 1.0, p));
    }
    // The host's own injection comes back to its own hook as synthetic.
    c.call(
        "inputinject.send",
        json!({"target": t, "events": [{"kind": "move", "x": 2, "y": 3}]}),
    )
    .unwrap();
    let v = poll(&mut c);
    let got: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["provenance"].as_str().unwrap())
        .collect();
    assert_eq!(
        got,
        ["unknown", "physical", "synthetic", "synthetic"],
        "{v}"
    );
}

#[test]
fn escape_chord_always_ends_grab_and_is_never_delivered_or_blocked() {
    let h = host(
        "chord",
        Opts {
            policy: Some(ALL_KEYS_POLICY.into()),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call(
        "inputhook.start",
        json!({"grab": true, "block": ["key", "pointer-move", "button", "wheel"]}),
    )
    .unwrap();
    assert_eq!(
        h.hook.feed(RawEvent::key(
            "keyDown",
            "KeyB",
            None,
            0,
            Provenance::Unknown
        )),
        Some(GrabDecision::Block),
        "control: grab blocks"
    );
    // The chord key without its modifiers is not the chord, but its events are still never delivered or blocked.
    assert_eq!(
        h.hook.feed(RawEvent::key(
            "keyDown",
            "Escape",
            None,
            0,
            Provenance::Unknown
        )),
        Some(GrabDecision::Pass)
    );
    assert_eq!(h.hook.feed(esc_chord_down()), Some(GrabDecision::Pass));
    wait_until("hook removed", || !h.hook.is_installed());
    let v = poll(&mut c);
    assert_eq!(v["state"], "ended");
    assert_eq!(v["reason"], "escapeChord");
    let s = v["events"].to_string();
    assert!(!s.contains("Escape"), "chord never delivered: {v}");
    assert_eq!(v["events"].as_array().unwrap().len(), 1, "only KeyB: {v}");
    assert!(
        h.ind
            .events
            .lock()
            .unwrap()
            .contains(&monio_native_host::HookIndicatorEvent::Ended)
    );
}

#[test]
fn escape_chord_also_ends_a_listen_hook() {
    let h = host("chord2", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({})).unwrap();
    h.hook.feed(esc_chord_down());
    wait_until("hook removed", || !h.hook.is_installed());
    assert_eq!(
        c.call("inputhook.state", json!({})).unwrap()["reason"],
        "escapeChord"
    );
}

#[test]
fn grab_blocks_only_the_named_classes() {
    let h = host("block", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({"grab": true, "block": ["wheel"]}))
        .unwrap();
    assert_eq!(h.hook.mode(), Some(HookMode::Grab));
    assert_eq!(
        h.hook.feed(RawEvent::wheel(0.0, 1.0, Provenance::Unknown)),
        Some(GrabDecision::Block)
    );
    assert_eq!(
        h.hook
            .feed(RawEvent::pointer("move", 1.0, 1.0, Provenance::Unknown)),
        Some(GrabDecision::Pass)
    );
    c.call("inputhook.stop", json!({})).unwrap();
    assert!(!h.hook.is_installed());
}

#[test]
fn rate_ceiling_drops_excess_events_and_ring_is_bounded() {
    let h = host("rate", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({"rate": 5})).unwrap();
    for _ in 0..8 {
        h.hook
            .feed(RawEvent::pointer("move", 1.0, 1.0, Provenance::Unknown));
    }
    let v = poll(&mut c);
    assert_eq!(v["events"].as_array().unwrap().len(), 5);
    assert_eq!(v["droppedRate"], 3);
    c.call("inputhook.stop", json!({})).unwrap();
    c.call("inputhook.start", json!({})).unwrap(); // policy rate 1000, ring 64
    for _ in 0..100 {
        h.hook
            .feed(RawEvent::pointer("move", 1.0, 1.0, Provenance::Unknown));
    }
    let v = poll(&mut c);
    assert_eq!(
        v["events"].as_array().unwrap().len(),
        64,
        "policy bufferEvents: {v}"
    );
    assert_eq!(v["droppedOverflow"], 36);
    assert_eq!(v["events"][0]["seq"], 37, "oldest dropped first");
}

#[test]
fn class_filter_limits_what_is_delivered() {
    let h = host("cls", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({"classes": ["wheel"]}))
        .unwrap();
    type_a(&h);
    h.hook.feed(RawEvent::wheel(0.0, 2.0, Provenance::Unknown));
    let v = poll(&mut c);
    assert_eq!(v["events"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["events"][0]["dy"], 2.0);
}

#[test]
fn poll_waits_for_events_and_counts_as_heartbeat() {
    let h = host("wait", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({})).unwrap();
    let hk = h.hook.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        hk.feed(RawEvent::wheel(0.0, 1.0, Provenance::Unknown));
    });
    let v = c
        .call("inputhook.poll", json!({"timeoutMs": 3000}))
        .unwrap();
    assert_eq!(v["events"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["state"], "running");
}
