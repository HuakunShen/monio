#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(feature = "ui-tree")]
//! Host restart (goal item C): every id host #1 minted is refused by host #2 on the SAME runtime dir with the typed
//! `stopped` + reason `hostRestarted`, never silently accepted and never a generic error. REAL host processes
//! (SIMULATED provider, `--synthetic`).
#[path = "restart_support/mod.rs"]
mod support;

use monio_native_client::{Client, DataChannel};
use monio_native_core::error::ErrorCode;
use monio_native_core::protocol::host_scope;
use serde_json::{Value, json};
use support::*;

const GRANT: &str = "screen.read,ui.read";

/// Everything host #1 handed to one client: session, target, subscription, ticket, element token, host id.
struct Minted {
    host_id: String,
    session: String,
    target: String,
    subscription: String,
    ticket: String,
    element_token: String,
}

fn mint(rt: &std::path::Path) -> Minted {
    let mut c = Client::connect(rt, "h1").unwrap();
    let o = c
        .call(
            "session.open",
            json!({"request": ["metadata.list", "target.select", "screen.read", "ui.read"]}),
        )
        .unwrap();
    let target = c.targets().unwrap()[0].target.0.clone();
    c.call("targets.pick", json!({"target": target})).unwrap();
    let subscription = c
        .call("capture.subscribe", json!({"target": target, "maxFps": 5}))
        .unwrap()["subscription"]
        .as_str()
        .unwrap()
        .to_string();
    let ticket = c
        .call("capture.dataChannel", json!({"subscription": subscription}))
        .unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let snap = c.call("ui.snapshot", json!({"target": target})).unwrap();
    let element_token = snap["elements"][0]["elementToken"]
        .as_str()
        .unwrap()
        .to_string();
    let m = Minted {
        host_id: c.host_id().to_string(),
        session: o["session"].as_str().unwrap().to_string(),
        target,
        subscription,
        ticket,
        element_token,
    };
    std::mem::forget(c); // keep host #1's connection open: the host dies under it, like a real crash
    m
}

/// Host #1 mints, dies by SIGKILL; host #2 starts on the same runtime dir. Returns (host #2, host #1's ids).
fn restarted(tag: &str) -> (Host, Minted, std::path::PathBuf) {
    let base = scratch(tag);
    let rt = base.join("rt");
    let h1 = spawn_host(&rt, GRANT, &[]);
    let m = mint(&rt);
    h1.kill9();
    let h2 = spawn_host(&rt, GRANT, &[]);
    (h2, m, base)
}

/// A fresh session on host #2 (so only the presented id can be the reason for a refusal).
fn fresh(rt: &std::path::Path) -> Raw {
    let mut r = Raw::hello(rt, 0, 2, json!({}));
    assert!(r.hello.get("result").is_some(), "{}", r.hello);
    r.ok(
        "session.open",
        json!({"request": ["metadata.list", "target.select", "screen.read", "ui.read"]}),
    );
    r
}

#[test]
fn every_minted_id_is_scoped_to_its_host_process() {
    let base = scratch("scope");
    let rt = base.join("rt");
    let _h = spawn_host(&rt, GRANT, &[]);
    let m = mint(&rt);
    assert_eq!(m.host_id.len(), 16);
    for id in [
        &m.session,
        &m.target,
        &m.subscription,
        &m.ticket,
        &m.element_token,
    ] {
        assert_eq!(host_scope(id), Some(m.host_id.as_str()), "{id}");
    }
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn host_id_is_reported_everywhere_and_changes_with_the_process() {
    let base = scratch("hid");
    let rt = base.join("rt");
    let h1 = spawn_host(&rt, GRANT, &[]);
    let mut r = Raw::hello(&rt, 0, 2, json!({}));
    let id1 = r.hello["result"]["hostId"].as_str().unwrap().to_string();
    assert_eq!(r.ok("host.describe", json!({}))["hostId"], id1.as_str());
    assert_eq!(r.ok("host.health", json!({}))["hostId"], id1.as_str());
    assert_eq!(r.ok("session.open", json!({}))["hostId"], id1.as_str());
    drop(r);
    h1.kill9();
    let _h2 = spawn_host(&rt, GRANT, &[]);
    let r2 = Raw::hello(&rt, 0, 2, json!({}));
    let id2 = r2.hello["result"]["hostId"].as_str().unwrap();
    assert_eq!(id2.len(), 16);
    assert_ne!(id1, id2, "a new host process has a new hostId");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_session_id_is_refused_host_restarted() {
    let (_h2, m, base) = restarted("sess");
    let mut r = fresh(&_h2.rt);
    assert_restarted(&r.err("targets.list", json!({"session": m.session})));
    assert_restarted(&r.err("session.close", json!({"sessionId": m.session})));
    // The same call without the stale id works: only the old id is refused.
    r.ok("targets.list", json!({}));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_target_ref_is_refused_host_restarted() {
    let (h2, m, base) = restarted("tgt");
    let mut r = fresh(&h2.rt);
    assert_restarted(&r.err("targets.pick", json!({"target": m.target})));
    assert_restarted(&r.err(
        "capture.subscribe",
        json!({"target": m.target, "maxFps": 5}),
    ));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_subscription_is_refused_host_restarted() {
    let (h2, m, base) = restarted("sub");
    let mut r = fresh(&h2.rt);
    for method in [
        "capture.latest",
        "capture.next",
        "capture.unsubscribe",
        "capture.dataChannel",
    ] {
        assert_restarted(&r.err(method, json!({"subscription": m.subscription})));
    }
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_data_channel_ticket_is_refused_host_restarted() {
    let (h2, m, base) = restarted("tkt");
    let e = DataChannel::attach(&h2.rt.join("host.sock"), &m.ticket, 1 << 20)
        .err()
        .expect("an old ticket never attaches");
    match e {
        monio_native_client::ClientError::Rpc(e) => assert_restarted(&e),
        other => panic!("expected the typed refusal, got {other}"),
    }
    // A made-up ticket of no host keeps the old answer (no false hostRestarted).
    match DataChannel::attach(&h2.rt.join("host.sock"), "nope", 1 << 20).err() {
        Some(monio_native_client::ClientError::Rpc(e)) => {
            assert_eq!(e.code, ErrorCode::NotAuthorized)
        }
        other => panic!("{:?}", other.map(|e| e.to_string())),
    }
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_element_token_is_refused_host_restarted() {
    let (h2, m, base) = restarted("tok");
    let mut r = fresh(&h2.rt);
    assert_restarted(&r.err("ui.element", json!({"elementToken": m.element_token})));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn pinned_old_host_id_is_refused_and_grants_nothing() {
    let (h2, m, base) = restarted("pin");
    let mut r = Raw::hello(&h2.rt, 0, 2, json!({}));
    let e = r.err(
        "session.open",
        json!({"hostId": m.host_id, "request": ["metadata.list", "screen.read"]}),
    );
    assert_restarted(&e);
    // No session came out of it.
    assert_eq!(
        r.err("targets.list", json!({})).code,
        ErrorCode::NotAuthorized
    );
    // Pinning the CURRENT host id works.
    let now = r.hello["result"]["hostId"].clone();
    let o = r.ok(
        "session.open",
        json!({"hostId": now, "request": ["screen.read"]}),
    );
    assert_eq!(o["granted"], json!(["screen.read"]));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn hello_pinned_to_an_old_host_is_refused_and_closes() {
    let (h2, m, base) = restarted("hello");
    let mut r = Raw::hello(&h2.rt, 0, 2, json!({"hostId": m.host_id}));
    let e = rpc(&r.hello).expect("hello refused");
    assert_restarted(&e);
    assert_eq!(
        r.call("host.describe", json!({})),
        Value::Null,
        "connection closed"
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn ids_of_no_host_form_keep_their_old_refusals() {
    let base = scratch("forge");
    let rt = base.join("rt");
    let _h = spawn_host(&rt, GRANT, &[]);
    let mut r = fresh(&rt);
    for (m, p) in [
        ("targets.pick", json!({"target": "nope"})),
        ("capture.latest", json!({"subscription": "u12345"})),
        ("ui.element", json!({"elementToken": "abc:1"})),
    ] {
        let e = r.err(m, p);
        assert_ne!(e.reason.as_deref(), Some("hostRestarted"), "{m}: {e:?}");
    }
    let _ = std::fs::remove_dir_all(base);
}
