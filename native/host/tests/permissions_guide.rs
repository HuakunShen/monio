//! G12: `permissions.check` without a capability answers the whole first-run report (SIMULATED probe here), and
//! no RPC method can request, grant or open a permission.
#![cfg(unix)]
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_host::{Approve, HostConfig, start};
use serde_json::json;
use std::time::Duration;

#[test]
fn report_over_rpc_and_no_request_methods() {
    let d = std::env::temp_dir().join(format!("mn-g12-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let h = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["screen.read".into()],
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
    let mut c = Client::connect(&d, "g12").unwrap();

    // The per-capability form is unchanged.
    let st = c
        .call("permissions.check", json!({"capability": "screen.read"}))
        .unwrap();
    assert_eq!(st["state"], "granted");

    let r = c.call("permissions.check", json!({})).unwrap();
    assert_eq!(r["schema"], "monio.permissions.v1");
    assert!(r["measuredBy"].as_str().unwrap().starts_with("monio-host "));
    let groups = r["groups"].as_array().unwrap();
    assert_eq!(groups.len(), monio_native_core::registry::GROUPS.len());
    let g = |id: &str| groups.iter().find(|g| g["group"] == id).unwrap().clone();
    if cfg!(target_os = "macos") {
        assert_eq!(r["simulated"], true, "synthetic probe must say simulated");
        assert_eq!(g("screen")["status"], "granted");
        assert_eq!(
            g("screen")["needs"][0]["heldBy"]["binary"],
            "monio-capture-helper"
        );
        assert_eq!(g("ui-tree")["status"], "unknown");
        assert_eq!(g("core")["status"], "notRequired");
        assert!(!r["steps"].as_array().unwrap().is_empty());
    } else {
        assert_ne!(g("screen")["status"], "granted");
    }

    // No method requests, grants or opens anything.
    for m in [
        "permissions.request",
        "permissions.grant",
        "permissions.open",
        "permissions.guide",
    ] {
        match c.call(m, json!({"permission": "screenRecording"})) {
            Err(ClientError::Rpc(e)) => assert_eq!(e.code, ErrorCode::Unsupported, "{m}"),
            o => panic!("{m} must be refused, got {o:?}"),
        }
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(&d);
}
