#![cfg(not(feature = "audio"))]
//! Negative test for the CUA-style cut: a host built without the `audio` feature must not offer or grant audio,
//! even when the operator passes `--grant audio.system` and the client asks for it.
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, start};
use serde_json::json;
use std::time::Duration;

#[test]
fn audio_is_refused_when_not_compiled_in() {
    let d = std::env::temp_dir().join(format!("mna-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let h = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["audio.system".to_string()],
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
    let r = c
        .call("session.open", json!({"request": ["audio.system"]}))
        .unwrap();
    assert_ne!(
        r["granted"],
        json!(["audio.system"]),
        "audio.system must not be granted: {r}"
    );
    match c.call("audio.subscribe", json!({})) {
        Err(ClientError::Rpc(_)) => {}
        other => {
            panic!("audio.subscribe must be an RPC error without the audio feature, got {other:?}")
        }
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(&d);
}
