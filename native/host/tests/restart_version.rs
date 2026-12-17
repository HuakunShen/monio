//! Protocol version negotiation (goal item C): `host.describe`/hello/`session.open` carry `protocolVersion` and
//! `minClientVersion`; an old or other-major client is refused (`unsupported` + `versionMismatch`) at
//! `session.open` BEFORE any capability is granted; a newer-minor client is served and its unknown features are
//! ignored. Fake clients speak raw JSON-RPC to a REAL host (SIMULATED provider).
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "restart_support/mod.rs"]
mod support;

use monio_native_client::Client;
use monio_native_core::error::ErrorCode;
use monio_native_core::protocol::{
    MIN_CLIENT_VERSION, PROTOCOL_MAJOR, PROTOCOL_MINOR, proof, version_string,
};
use serde_json::json;
use support::*;

fn assert_mismatch(e: &monio_native_core::error::RpcError) {
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Unsupported, Some("versionMismatch")),
        "{e:?}"
    );
    assert_eq!(e.stage, "session.open");
}

fn host(tag: &str) -> (Host, std::path::PathBuf) {
    let base = scratch(tag);
    let h = spawn_host(&base.join("rt"), "screen.read", &[]);
    (h, base)
}

#[test]
fn describe_and_hello_report_the_versions() {
    let (h, base) = host("desc");
    let mut r = Raw::hello(&h.rt, 0, 2, json!({}));
    let hello = &r.hello["result"];
    assert_eq!(
        hello["protocolVersion"],
        version_string((PROTOCOL_MAJOR, PROTOCOL_MINOR))
    );
    assert_eq!(
        hello["minClientVersion"],
        version_string(MIN_CLIENT_VERSION)
    );
    let d = r.ok("host.describe", json!({}));
    assert_eq!(d["protocolVersion"], "0.2");
    assert_eq!(d["minClientVersion"], "0.1");
    assert_eq!(d["protocol"], json!({"major": 0, "minor": 2}));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn fake_old_client_is_refused_at_session_open_and_granted_nothing() {
    let (h, base) = host("old");
    // A 0.0 client gets through hello and can still read describe (to tell its user to upgrade) ...
    let mut r = Raw::hello(&h.rt, 0, 0, json!({}));
    assert!(r.hello.get("result").is_some(), "{}", r.hello);
    assert_eq!(r.ok("host.describe", json!({}))["minClientVersion"], "0.1");
    // ... but no session and no capability.
    assert_mismatch(&r.err(
        "session.open",
        json!({"request": ["metadata.list", "screen.read"]}),
    ));
    assert_eq!(
        r.err("targets.list", json!({})).code,
        ErrorCode::NotAuthorized
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn declared_old_protocol_version_is_refused() {
    let (h, base) = host("olddecl");
    let mut r = Raw::hello(&h.rt, 0, 2, json!({}));
    assert_mismatch(&r.err(
        "session.open",
        json!({"protocolVersion": "0.0", "request": ["screen.read"]}),
    ));
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn other_major_at_session_open_is_refused_before_any_grant() {
    let (h, base) = host("major");
    let mut r = Raw::hello(&h.rt, 0, 2, json!({}));
    for v in ["1.0", "1.2.3", "2.0"] {
        assert_mismatch(&r.err(
            "session.open",
            json!({"protocolVersion": v, "request": ["screen.read"]}),
        ));
    }
    assert_eq!(
        r.err("targets.list", json!({})).code,
        ErrorCode::NotAuthorized
    );
    // The same connection can still open a session with a version the host serves.
    let o = r.ok(
        "session.open",
        json!({"protocolVersion": "0.2", "request": ["screen.read"]}),
    );
    assert_eq!(o["granted"], json!(["screen.read"]));
    assert_eq!(o["protocolVersion"], "0.2");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn other_major_at_hello_is_refused_with_a_typed_reason() {
    let (h, base) = host("hello1");
    let r = Raw::hello(&h.rt, 1, 0, json!({}));
    let e = rpc(&r.hello).expect("refused");
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::VersionMismatch, Some("versionMismatch"))
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn fake_future_minor_client_is_served_and_unknown_features_are_ignored() {
    let (h, base) = host("future");
    let mut r = Raw::hello(&h.rt, 0, 99, json!({"futureHelloField": {"x": 1}}));
    assert!(r.hello.get("result").is_some(), "{}", r.hello);
    assert_eq!(
        r.hello["result"]["minor"], PROTOCOL_MINOR,
        "negotiated down to the host's minor"
    );
    let o = r.ok(
        "session.open",
        json!({"protocolVersion": "0.99", "futureOption": true,
            "request": ["metadata.list", "screen.read", "screen.teleport"]}),
    );
    assert_eq!(o["granted"], json!(["metadata.list", "screen.read"]));
    assert_eq!(o["denied"], json!(["screen.teleport"]));
    assert_eq!(o["deniedReasons"]["screen.teleport"], "unknownCapability");
    assert_eq!(o["protocolVersion"], "0.2");
    assert_eq!(o["hostProtocolVersion"], "0.2");
    // The session works.
    assert!(
        r.ok("targets.list", json!({}))["targets"]
            .as_array()
            .unwrap()
            .len()
            >= 3
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn current_client_asking_an_unknown_capability_is_still_bad_request() {
    let (h, base) = host("unk");
    let mut r = Raw::hello(&h.rt, 0, 2, json!({}));
    let e = r.err(
        "session.open",
        json!({"request": ["screen.read", "screen.teleport"]}),
    );
    assert_eq!(e.code, ErrorCode::BadRequest);
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn malformed_protocol_version_is_bad_request_and_grants_nothing() {
    let (h, base) = host("bad");
    let mut r = Raw::hello(&h.rt, 0, 2, json!({}));
    for v in [json!("zero"), json!("0"), json!(2), json!("0.2.x")] {
        let e = r.err(
            "session.open",
            json!({"protocolVersion": v, "request": ["screen.read"]}),
        );
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );
    }
    assert_eq!(
        r.err("targets.list", json!({})).code,
        ErrorCode::NotAuthorized
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn rust_client_exposes_the_host_version_and_opens_with_it() {
    let (h, base) = host("rust");
    let mut c = Client::connect(&h.rt, "v").unwrap();
    assert_eq!(c.host_version(), (PROTOCOL_MAJOR, PROTOCOL_MINOR));
    assert_eq!(c.host_id().len(), 16);
    let s = c.open_session().unwrap();
    assert!(s.starts_with(&format!("{}.", c.host_id())), "{s}");
    let _ = std::fs::remove_dir_all(base);
}

/// A fake HOST that proves the token but demands clients of protocol 0.9+: the Rust client refuses it itself,
/// before any session.
#[test]
fn rust_client_refuses_a_host_that_needs_a_newer_client() {
    use monio_native_core::wire;
    use std::os::unix::fs::PermissionsExt;
    let base = scratch("fakehost");
    let rt = base.join("rt");
    std::fs::create_dir_all(&rt).unwrap();
    std::fs::set_permissions(&rt, std::fs::Permissions::from_mode(0o700)).unwrap();
    let token = "f".repeat(64);
    std::fs::write(rt.join("host.token"), &token).unwrap();
    let sock = rt.join("host.sock");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600)).unwrap();
    let t2 = token.clone();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut opened = false;
        while let Ok(Some(f)) = wire::read_frame(&mut s) {
            let v: serde_json::Value = serde_json::from_slice(&f).unwrap();
            let res = match v["method"].as_str().unwrap() {
                "host.challenge" => json!({"serverNonce": "sn"}),
                "host.hello" => {
                    let cn = v["params"]["clientNonce"].as_str().unwrap();
                    json!({"major": 0, "minor": 2, "hostEpoch": "0123456789abcdef",
                        "hostProof": proof(&t2, "host", &[cn, "sn", "0123456789abcdef"]),
                        "features": [], "limits": {"maxFrameBytes": 1, "maxSubscriptionsPerSession": 1,
                        "maxInFlightReads": 1}, "hostId": "0123456789abcdef",
                        "protocolVersion": "0.9", "minClientVersion": "0.9"})
                }
                _ => {
                    opened = true;
                    json!({})
                }
            };
            let out = json!({"jsonrpc":"2.0","id":v["id"],"result":res});
            wire::write_frame(&mut s, &serde_json::to_vec(&out).unwrap()).unwrap();
        }
        opened
    });
    let e = Client::connect(&rt, "too-old").err().expect("refused");
    assert!(e.is_version_mismatch(), "{e}");
    assert!(
        !server.join().unwrap(),
        "no call after hello reached the host"
    );
    let _ = std::fs::remove_dir_all(base);
}
