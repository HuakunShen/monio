#![cfg(all(feature = "input-hook", feature = "input-inject"))]
//! G14: a grab (and any hook) is released on every end path. SIMULATED provider, in-process host: the provider's
//! `remove_hook` count and `is_installed` are the evidence. Process-level paths (SIGTERM, kill -9) are in
//! `inputhook_process.rs`.
#[path = "inputhook_support/mod.rs"]
mod support;

use monio_native_core::inputhook::{GrabDecision, Provenance, RawEvent};
use monio_native_host::HookIndicatorEvent;
use serde_json::json;
use std::sync::atomic::Ordering;
use support::*;

fn grab(c: &mut monio_native_client::Client) {
    c.call(
        "inputhook.start",
        json!({"grab": true, "block": ["key", "pointer-move"]}),
    )
    .unwrap();
}

fn released(h: &H) {
    wait_until("grab released", || !h.hook.is_installed());
    assert_eq!(h.hook.removes.load(Ordering::SeqCst), 1);
    assert_eq!(
        h.hook
            .feed(RawEvent::pointer("move", 1.0, 1.0, Provenance::Unknown)),
        None,
        "nothing reaches a removed hook"
    );
    assert_eq!(
        h.ind.events.lock().unwrap().last(),
        Some(&HookIndicatorEvent::Ended),
        "indicator hidden"
    );
}

#[test]
fn released_on_stop() {
    let h = host("stop", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    assert_eq!(
        h.hook
            .feed(RawEvent::pointer("move", 1.0, 1.0, Provenance::Unknown)),
        Some(GrabDecision::Block)
    );
    assert_eq!(
        c.call("inputhook.stop", json!({})).unwrap()["stopped"],
        true
    );
    released(&h);
    assert_eq!(
        c.call("inputhook.state", json!({})).unwrap()["reason"],
        "stopped"
    );
}

#[test]
fn released_on_session_stop() {
    let h = host("sstop", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    c.call("session.stop", json!({})).unwrap();
    released(&h);
}

#[test]
fn released_on_session_close() {
    let h = host("sclose", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    c.call("session.close", json!({})).unwrap();
    released(&h);
}

#[test]
fn released_on_client_disconnect() {
    let h = host("disc", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    drop(c);
    released(&h);
}

#[test]
fn released_on_lease_expiry() {
    let h = host(
        "lease",
        Opts {
            lease_ms: 150,
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    // The client stays connected but silent: the lease reaper ends the session.
    released(&h);
    drop(c);
}

#[test]
fn released_by_heartbeat_watchdog() {
    let h = host("hb", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    h.clock.advance(4_000);
    c.call("inputhook.poll", json!({})).unwrap(); // heartbeat
    h.clock.advance(4_000);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(h.hook.is_installed(), "a heartbeat within 5 s keeps it");
    h.clock.advance(5_000);
    released(&h);
    assert_eq!(
        c.call("inputhook.state", json!({})).unwrap()["reason"],
        "heartbeatLost"
    );
}

#[test]
fn duration_ceiling_ends_with_limit_reached() {
    let h = host("dur", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({"maxDurationSeconds": 3}))
        .unwrap();
    for _ in 0..4 {
        h.clock.advance(1_000);
        c.call("inputhook.poll", json!({})).unwrap(); // heartbeats, so only the ceiling can end it
    }
    released(&h);
    let v = c.call("inputhook.poll", json!({})).unwrap();
    assert_eq!(
        (v["state"].as_str(), v["reason"].as_str()),
        (Some("ended"), Some("limitReached"))
    );
}

#[test]
fn indicator_failure_stops_the_hook() {
    let h = host("inddead", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    h.ind.dead.store(true, Ordering::SeqCst);
    wait_until("released", || !h.hook.is_installed());
    assert_eq!(
        c.call("inputhook.state", json!({})).unwrap()["reason"],
        "indicatorFailed"
    );
}

#[test]
fn released_on_host_shutdown_and_nothing_starts_after() {
    let mut h = host("hexit", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    grab(&mut c);
    let hook = h.hook.clone();
    h.shutdown();
    assert!(!hook.is_installed());
    assert_eq!(hook.removes.load(Ordering::SeqCst), 1);
}

#[test]
fn a_new_hook_can_start_after_the_previous_ended() {
    let h = host("again", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    c.call("inputhook.start", json!({})).unwrap();
    c.call("inputhook.stop", json!({})).unwrap();
    c.call("inputhook.start", json!({})).unwrap();
    assert_eq!(h.hook.installs.load(Ordering::SeqCst), 2);
}
