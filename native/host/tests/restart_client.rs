//! Rust client and `HostHandle` across a restart (goal item C): `restart()` emits `Restarted` once, and a client
//! connected before it fails every later call with the typed `stopped` + `hostRestarted` (not a generic I/O error)
//! and never reaches the new host. REAL host children (SIMULATED provider).
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "restart_support/mod.rs"]
mod support;

use monio_native_client::Client;
use monio_native_client::handle::{HostEvent, HostHandle, HostOptions};
use std::sync::{Arc, Mutex};
use support::*;

fn opts(base: &std::path::Path) -> HostOptions {
    HostOptions {
        host_bin: env!("CARGO_BIN_EXE_monio-host").into(),
        runtime_dir: base.join("rt"),
        args: ["--synthetic", "--approve", "all", "--grant", "screen.read"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

#[test]
fn restart_emits_restarted_exactly_once_per_restart() {
    let base = scratch("ev");
    let h = HostHandle::start(opts(&base)).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    h.on_event(move |e| s2.lock().unwrap().push(e.clone()));
    assert!(seen.lock().unwrap().is_empty(), "start is not a restart");
    assert_eq!(h.restart().unwrap(), 2);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![HostEvent::Restarted { generation: 2 }]
    );
    assert_eq!(h.restart().unwrap(), 3);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            HostEvent::Restarted { generation: 2 },
            HostEvent::Restarted { generation: 3 }
        ]
    );
    h.stop().unwrap();
    assert_eq!(seen.lock().unwrap().len(), 2, "stop is not a restart");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_client_call_after_restart_is_typed_host_restarted() {
    let base = scratch("old");
    let h = HostHandle::start(opts(&base)).unwrap();
    let mut old = h.connect("old").unwrap();
    old.open_session().unwrap();
    h.restart().unwrap();
    for _ in 0..3 {
        let e = old.describe().unwrap_err();
        assert!(e.is_host_restarted(), "typed, every time: {e}");
    }
    let e = old.targets().unwrap_err();
    assert!(e.is_host_restarted(), "{e}");
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn old_client_never_reaches_the_new_host_and_a_new_client_does() {
    let base = scratch("reach");
    let h = HostHandle::start(opts(&base)).unwrap();
    let mut old = h.connect("old").unwrap();
    let id1 = old.host_id().to_string();
    h.restart().unwrap();
    assert!(old.open_session().unwrap_err().is_host_restarted());
    let mut new = h.connect("new").unwrap();
    assert_ne!(new.host_id(), id1);
    new.open_session().unwrap();
    assert_eq!(new.targets().unwrap().len(), 3);
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn a_call_racing_the_restart_is_typed_too() {
    let base = scratch("race");
    let h = HostHandle::start(opts(&base)).unwrap();
    let mut old = h.connect("old").unwrap();
    old.open_session().unwrap();
    let h2 = h.clone();
    let t = std::thread::spawn(move || h2.restart().unwrap());
    // Whatever interleaving: every call either succeeds on host #1 or fails hostRestarted; never a raw I/O error.
    let mut restarted = false;
    for _ in 0..200 {
        match old.describe() {
            Ok(_) => assert!(!restarted, "no success after a hostRestarted"),
            Err(e) => {
                assert!(e.is_host_restarted(), "{e}");
                restarted = true;
            }
        }
    }
    t.join().unwrap();
    assert!(old.describe().unwrap_err().is_host_restarted());
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn connect_pinned_refuses_a_different_host_process() {
    let base = scratch("pin");
    let h = HostHandle::start(opts(&base)).unwrap();
    let tok1 = h.token().expect("unix HostHandle supplies in-memory token");
    let id1 = h.connect("a").unwrap().host_id().to_string();
    assert!(Client::connect_pinned_with_token(&base.join("rt"), "same", &tok1, &id1).is_ok());
    h.restart().unwrap();
    let tok2 = h
        .token()
        .expect("restarted HostHandle supplies fresh token");
    let e = Client::connect_pinned_with_token(&base.join("rt"), "pinned", &tok2, &id1)
        .err()
        .expect("another host process");
    assert!(e.is_host_restarted(), "{e}");
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn plain_client_without_a_handle_is_refused_by_the_new_host_when_it_reconnects_pinned() {
    // A client that did not come from a HostHandle: the host itself refuses its pinned session.open.
    let base = scratch("plain");
    let rt = base.join("rt");
    let h1 = spawn_host(&rt, "screen.read", &[]);
    let id1 = Client::connect(&rt, "a").unwrap().host_id().to_string();
    h1.kill9();
    let _h2 = spawn_host(&rt, "screen.read", &[]);
    let mut c = Client::connect(&rt, "b").unwrap();
    let e = c
        .call(
            "session.open",
            serde_json::json!({"hostId": id1, "request": ["screen.read"]}),
        )
        .unwrap_err();
    assert!(e.is_host_restarted(), "{e}");
    let _ = std::fs::remove_dir_all(base);
}
