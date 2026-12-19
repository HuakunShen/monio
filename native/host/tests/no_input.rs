#![cfg(not(feature = "input-control"))]
//! Negative control for trimming: a host built without the `input-control` feature reports the group `notCompiledIn`,
//! denies `input.control` with that reason even when the operator grants it, and answers `input.act` with
//! `unsupported` + reason `notCompiledIn`. Run with `cargo test -p monio-native-host --no-default-features`.
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_host::{Approve, HostConfig, start};
use serde_json::json;
use std::time::Duration;

#[test]
fn input_control_is_refused_when_not_compiled_in() {
    let d = std::env::temp_dir().join(format!("mni-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let h = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["input.control".to_string()],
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
        .find(|g| g["id"] == "input-control")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "notCompiledIn");
    assert!(
        !desc["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("input.act"))
    );
    let r = c
        .call(
            "session.open",
            json!({"request": ["input.control", "input.control.foreground"]}),
        )
        .unwrap();
    assert_eq!(r["granted"], json!([]), "{r}");
    assert_eq!(r["deniedReasons"]["input.control"], "notCompiledIn");
    match c.call(
        "input.act",
        json!({"op": "click", "target": "x", "x": 1, "y": 1}),
    ) {
        Err(ClientError::Rpc(e)) => {
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert_eq!(e.reason.as_deref(), Some("notCompiledIn"));
        }
        other => panic!("input.act must be refused, got {other:?}"),
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(&d);
}
