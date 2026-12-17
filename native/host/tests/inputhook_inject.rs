#![cfg(all(feature = "input-hook", feature = "input-inject"))]
//! G14 `inputinject.send`: mandatory scope (an approved window), key capability, secure input, escape chord held,
//! rate and per-session caps. SIMULATED injector (linked to the SIMULATED hook).
#[path = "inputhook_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::inputhook::*;
use serde_json::json;
use std::sync::atomic::Ordering;
use support::*;

fn mv() -> serde_json::Value {
    json!([{"kind": "move", "x": 1, "y": 1}])
}

#[test]
fn scope_is_mandatory_and_must_be_approved() {
    let h = host("scope", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    let e = rpc_err(c.call("inputinject.send", json!({"events": mv()})));
    assert_eq!(e.reason.as_deref(), Some("scopeRequired"));
    let t = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    let e = rpc_err(c.call("inputinject.send", json!({"target": t, "events": mv()})));
    assert_eq!(
        e.reason.as_deref(),
        Some("targetNotApproved"),
        "not picked yet"
    );
    c.call("targets.pick", json!({"target": t})).unwrap();
    let r = c
        .call("inputinject.send", json!({"target": t, "events": mv()}))
        .unwrap();
    assert_eq!(
        (r["sent"].as_u64(), r["simulated"].as_bool()),
        (Some(1), Some(true)),
        "positive control"
    );
    let e = rpc_err(c.call(
        "inputinject.send",
        json!({"target": t, "events": [{"kind": "move", "x": 1e6, "y": 1}]}),
    ));
    assert_eq!(e.reason.as_deref(), Some("outsideWindow"));
    assert_eq!(
        h.inject.sent.lock().unwrap().len(),
        1,
        "refusals inject nothing"
    );
}

#[test]
fn another_sessions_target_is_not_a_scope() {
    let h = host("scope2", Opts::default());
    let (mut a, mut b) = (h.client("a"), h.client("b"));
    let t = ready(&mut a, ALL_CAPS);
    open(&mut b, ALL_CAPS);
    let e = rpc_err(b.call("inputinject.send", json!({"target": t, "events": mv()})));
    assert_eq!(e.code, ErrorCode::NotAuthorized, "{e:?}");
}

#[test]
fn keys_need_the_keys_capability_and_never_go_into_secure_input() {
    let h = host("keys", Opts::default());
    let mut c = h.client("t");
    let t = ready(&mut c, &["metadata.list", "target.select", "input.inject"]);
    let keys = json!([{"kind": "keyDown", "key": "KeyA"}, {"kind": "keyUp", "key": "KeyA"}]);
    let e = rpc_err(c.call("inputinject.send", json!({"target": t, "events": keys})));
    assert_eq!(e.reason.as_deref(), Some("notGranted"));
    let mut k = h.client("k");
    let t = ready(&mut k, ALL_CAPS);
    h.inject.secure.store(true, Ordering::SeqCst);
    let e = rpc_err(k.call("inputinject.send", json!({"target": t, "events": keys})));
    assert_eq!(e.reason.as_deref(), Some("secureField"));
    h.inject.secure.store(false, Ordering::SeqCst);
    assert_eq!(
        k.call("inputinject.send", json!({"target": t, "events": keys}))
            .unwrap()["sent"],
        2
    );
}

#[test]
fn injection_is_refused_while_the_escape_chord_is_held() {
    let h = host("held", Opts::default());
    let mut c = h.client("t");
    let t = ready(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({})).unwrap();
    // The user holds ctrl+opt+cmd (the chord's modifiers) on the way to Escape.
    h.hook.feed(RawEvent::key(
        "keyDown",
        "MetaLeft",
        None,
        MOD_CTRL | MOD_ALT | MOD_CMD,
        Provenance::Unknown,
    ));
    let e = rpc_err(c.call("inputinject.send", json!({"target": t, "events": mv()})));
    assert_eq!(e.reason.as_deref(), Some("escapeChordHeld"));
    h.hook.feed(RawEvent::key(
        "keyUp",
        "MetaLeft",
        None,
        MOD_CTRL | MOD_ALT,
        Provenance::Unknown,
    ));
    c.call("inputinject.send", json!({"target": t, "events": mv()}))
        .unwrap();
}

#[test]
fn rate_and_session_caps() {
    let h = host("caps", Opts::default()); // policy: 20/s, 30 per session
    let mut c = h.client("t");
    let t = ready(&mut c, ALL_CAPS);
    let many = |n: usize| {
        serde_json::Value::Array(
            (0..n)
                .map(|_| json!({"kind": "move", "x": 1, "y": 1}))
                .collect(),
        )
    };
    c.call("inputinject.send", json!({"target": t, "events": many(20)}))
        .unwrap();
    let e = rpc_err(c.call("inputinject.send", json!({"target": t, "events": many(1)})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::ResourceLimit, Some("rateLimited"))
    );
    h.clock.advance(1000);
    c.call("inputinject.send", json!({"target": t, "events": many(10)}))
        .unwrap();
    h.clock.advance(1000);
    let e = rpc_err(c.call("inputinject.send", json!({"target": t, "events": many(1)})));
    assert_eq!(e.reason.as_deref(), Some("sessionCapReached"));
    assert_eq!(c.call("inputinject.state", json!({})).unwrap()["sent"], 30);
    assert_eq!(h.inject.sent.lock().unwrap().len(), 30);
}

#[test]
fn inject_does_not_need_or_imply_the_hook() {
    let h = host(
        "sep",
        Opts {
            grant: vec!["input.inject"],
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let r = open(&mut c, &["input.inject", "input.hook.listen"]);
    assert_eq!(r["granted"], json!(["input.inject"]), "{r}");
    assert_eq!(
        rpc_err(c.call("inputhook.start", json!({})))
            .reason
            .as_deref(),
        Some("notGranted")
    );
}
