#![cfg(not(feature = "window"))]
//! Negative control for trimming: a host built without the `window` feature reports the group `notCompiledIn`,
//! denies `window.list` with that reason even when the operator grants it, and answers the method with
//! `unsupported` + reason `notCompiledIn`. Run with `cargo test -p monio-native-host --no-default-features`.
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_host::{Approve, HostConfig, start};
use serde_json::json;
use std::time::Duration;

#[test]
fn window_is_refused_when_not_compiled_in() {
    let d = std::env::temp_dir().join(format!("mnw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let h = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["window.list".to_string()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap();
    let mut c = Client::connect(&d, "neg").unwrap();
    let desc = c.describe().unwrap();
    let g = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "window")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "notCompiledIn");
    assert!(
        !desc["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("window.list"))
    );
    assert!(
        !desc["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("window.manage"))
    );
    let r = c
        .call(
            "session.open",
            json!({"request": ["window.list", "window.manage"]}),
        )
        .unwrap();
    assert_eq!(r["granted"], json!([]), "{r}");
    assert_eq!(r["deniedReasons"]["window.list"], "notCompiledIn");
    assert_eq!(r["deniedReasons"]["window.manage"], "notCompiledIn");
    match c.call("window.list", json!({})) {
        Err(ClientError::Rpc(e)) => {
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert_eq!(e.reason.as_deref(), Some("notCompiledIn"));
        }
        other => panic!("window.list must be refused, got {other:?}"),
    }
    match c.call("window.manage", json!({"op": "focus", "windowId": "A"})) {
        Err(ClientError::Rpc(e)) => {
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert_eq!(e.reason.as_deref(), Some("notCompiledIn"));
        }
        other => panic!("window.manage must be refused, got {other:?}"),
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(&d);
}
