#![cfg(all(unix, feature = "display"))]
#![allow(clippy::result_large_err)]
//! `HelperDisplay` (the Rust side of `monio-display-helper`) against a FAKE helper (python3) speaking the helper's line
//! protocol, behind a real in-process host: SIMULATED helper, REAL Rust code. The REAL ScreenCaptureKit helper is NOT RUN.
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::display::{DisplayProvider, png_rgb_stored};
use monio_native_core::error::ErrorCode;
use monio_native_core::protocol::b64;
use monio_native_host::line_helper::HelperDisplay;
use monio_native_host::{Approve, DesktopBackends, HostConfig, start_with};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// displayId 10: a 2x2 image; 11: Screen Recording missing; 12: image over maxBytes; 13: wrong image size;
/// 14: the helper exits mid-call. `trusted` answers false.
fn script(png_b64: &str) -> String {
    format!(
        r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    c = json.loads(line); i = c["id"]
    def out(o): o["id"] = i; sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
    if c["cmd"] == "displays":
        out({{"displays": [{{"id": s, "x": 0, "y": 0, "w": 100, "h": 100, "pixelWidth": 200, "pixelHeight": 200, "scale": 2, "primary": s == "10"}} for s in ["10","11","12","13","14"]]}})
    elif c["cmd"] == "trusted":
        out({{"screenRecording": False}})
    elif c["cmd"] == "capture":
        d = c["displayId"]
        if d == "10": out({{"format": "png", "width": c["region"]["w"], "height": c["region"]["h"], "dataB64": "{png_b64}"}})
        elif d == "11": out({{"error": "consentNeeded", "reason": "screenRecordingNotGranted", "msg": "no grant"}})
        elif d == "12": out({{"error": "resourceLimit", "reason": "maxBytesExceeded", "msg": "big"}})
        elif d == "13": out({{"format": "png", "width": 5, "height": 5, "dataB64": "{png_b64}"}})
        elif d == "14": sys.exit(0)
"#
    )
}

fn start(tag: &str) -> (monio_native_host::RunningHost, std::path::PathBuf) {
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("dh-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let png = b64(&png_rgb_stored(2, 2, &[9; 12]));
    let sp = d.join("fake.py");
    std::fs::write(&sp, script(&png)).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let prov: Arc<dyn DisplayProvider> = Arc::new(HelperDisplay::spawn(&sp).unwrap());
    let h = start_with(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::All,
            granted_capabilities: vec!["screen.display.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            display: Some(prov),
            ..Default::default()
        },
    )
    .unwrap();
    (h, d)
}

fn cap(c: &mut Client, id: &str) -> Result<serde_json::Value, ClientError> {
    c.call("display.pick", json!({"displayId": id})).unwrap();
    c.call(
        "display.capture",
        json!({"displayId": id, "region": {"x": 0, "y": 0, "w": 2, "h": 2}}),
    )
}

#[test]
fn helper_results_and_refusals_map_to_typed_errors() {
    let (h, d) = start("map");
    let mut c = Client::connect(&d.join("rt"), "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.display.read"])
        .unwrap();
    // list and describe come from the helper (display ids as strings, no names)
    let l = c.call("display.list", json!({})).unwrap();
    let displays = l["displays"].as_array().unwrap();
    assert_eq!(displays.len(), 5);
    assert_eq!(
        displays[0]["frame"],
        json!({"x": 0.0, "y": 0.0, "w": 100.0, "h": 100.0})
    );
    assert_eq!(displays[0]["pixelSize"], json!({"w": 200, "h": 200}));
    assert_eq!(displays[0]["scale"], json!(2.0));
    assert_eq!(displays[0]["primary"], json!(true));
    assert_eq!(l["simulated"], false);
    assert_eq!(l["provider"], "screencapturekit");
    // permissions.check routes screen.display.read to the display backend (trusted=False -> unknown/osQuery & guide notGranted/osQuery)
    let perm = c
        .call(
            "permissions.check",
            json!({"capability": "screen.display.read"}),
        )
        .unwrap();
    assert_eq!(perm["supported"], json!(true));
    assert_eq!(perm["state"], json!("unknown"));
    assert_eq!(perm["evidence"], json!("osQuery"));
    assert_eq!(perm["owner"], json!(null));
    assert_eq!(perm["canRequest"], json!(false));
    assert_eq!(perm["nextActions"], json!(["openSettings"]));
    if cfg!(target_os = "macos") {
        let report = c.call("permissions.check", json!({})).unwrap();
        let dg = report["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "display")
            .unwrap();
        assert_eq!(dg["status"], json!("notGranted"));
        assert_eq!(dg["needs"][0]["state"], json!("notGranted"));
        assert_eq!(dg["needs"][0]["evidence"], json!("osQuery"));
    }
    let g = c.describe().unwrap()["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "display")
        .unwrap()
        .clone();
    assert_eq!(
        (g["state"].as_str(), g["screenRecording"].as_bool()),
        (Some("available"), Some(false))
    );
    // ok
    let ok = cap(&mut c, "10").unwrap();
    assert_eq!(ok["pixelSize"], json!({"w": 2, "h": 2}));
    // Screen Recording missing: consentNeeded with its own reason (not the Accessibility one)
    match cap(&mut c, "11") {
        Err(ClientError::Rpc(e)) => assert_eq!(
            (e.code, e.reason.as_deref(), e.next_action.as_deref()),
            (
                ErrorCode::ConsentNeeded,
                Some("screenRecordingNotGranted"),
                Some("openSettings")
            )
        ),
        o => panic!("{o:?}"),
    }
    match cap(&mut c, "12") {
        Err(ClientError::Rpc(e)) => assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("maxBytesExceeded"))
        ),
        o => panic!("{o:?}"),
    }
    // a helper that returns another size than the region is an internal error, never an image
    match cap(&mut c, "13") {
        Err(ClientError::Rpc(e)) => assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::Internal, Some("backendUnavailable"))
        ),
        o => panic!("{o:?}"),
    }
    // a helper that dies fails closed
    match cap(&mut c, "14") {
        Err(ClientError::Rpc(e)) => assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::Unsupported, Some("backendUnavailable"))
        ),
        o => panic!("{o:?}"),
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_host_without_a_provider_says_backend_unavailable() {
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("dh-{}-none", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let h = start_with(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["screen.display.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    )
    .unwrap();
    let mut c = Client::connect(&d, "t").unwrap();
    let o = c
        .call("session.open", json!({"request": ["screen.display.read"]}))
        .unwrap();
    assert_eq!(o["granted"], json!([]));
    assert_eq!(
        o["deniedReasons"]["screen.display.read"],
        "backendUnavailable"
    );
    let perm = c
        .call(
            "permissions.check",
            json!({"capability": "screen.display.read"}),
        )
        .unwrap();
    assert_eq!(perm["supported"], json!(false));
    assert_eq!(perm["state"], json!("unsupported"));
    assert_eq!(perm["evidence"], json!("inferred"));
    assert_eq!(perm["canRequest"], json!(false));
    if cfg!(target_os = "macos") {
        let report = c.call("permissions.check", json!({})).unwrap();
        let dg = report["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "display")
            .unwrap();
        assert_eq!(dg["status"], json!("unsupported"));
        assert_eq!(dg["needs"][0]["evidence"], json!("inferred"));
        assert!(
            dg["needs"][0]["source"]
                .as_str()
                .unwrap()
                .contains("backendUnavailable")
        );
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn v2_helper_preserves_negative_origins_fractional_scale_and_reports_permissions() {
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("dh-{}-v2", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let sp = d.join("fake_v2.py");
    std::fs::write(
        &sp,
        r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    c = json.loads(line); i = c["id"]; cmd = c.get("cmd")
    def out(o): o["id"] = i; sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
    if cmd == "hello":
        out({"version": 2, "capabilities": ["display.capture", "display.snapshot.v1"], "encodings": ["png", "bgra8-premul"]})
    elif cmd == "displays":
        out({"displays": [
            {"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": True},
            {"id": "2", "x": -1920, "y": -120, "w": 1920, "h": 1080, "pixelWidth": 2880, "pixelHeight": 1620, "scale": 1.5, "primary": False}
        ]})
    elif cmd == "trusted":
        out({"screenRecording": True})
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let prov: Arc<dyn DisplayProvider> = Arc::new(HelperDisplay::spawn_v2(&sp).unwrap());
    let h = start_with(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::All,
            granted_capabilities: vec!["screen.display.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            display: Some(prov),
            ..Default::default()
        },
    )
    .unwrap();
    let mut c = Client::connect(&d.join("rt"), "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.display.read"])
        .unwrap();
    let l = c.call("display.list", json!({})).unwrap();
    let ds = l["displays"].as_array().unwrap();
    assert_eq!(ds.len(), 2);
    assert_eq!(
        ds[0]["frame"],
        json!({"x": 0.0, "y": 0.0, "w": 1024.0, "h": 768.0})
    );
    assert_eq!(ds[0]["pixelSize"], json!({"w": 2048, "h": 1536}));
    assert_eq!(ds[0]["scale"], json!(2.0));
    assert_eq!(
        ds[1]["frame"],
        json!({"x": -1920.0, "y": -120.0, "w": 1920.0, "h": 1080.0})
    );
    assert_eq!(ds[1]["pixelSize"], json!({"w": 2880, "h": 1620}));
    assert_eq!(ds[1]["scale"], json!(1.5));
    assert_eq!(ds[1]["primary"], json!(false));

    let perm = c
        .call(
            "permissions.check",
            json!({"capability": "screen.display.read"}),
        )
        .unwrap();
    assert_eq!(perm["supported"], json!(true));
    assert_eq!(perm["state"], json!("granted"));
    assert_eq!(perm["evidence"], json!("osQuery"));
    assert_eq!(perm["canRequest"], json!(false));
    if cfg!(target_os = "macos") {
        let report = c.call("permissions.check", json!({})).unwrap();
        let dg = report["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "display")
            .unwrap();
        assert_eq!(dg["status"], json!("granted"));
        assert_eq!(dg["needs"][0]["evidence"], json!("osQuery"));
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn helper_invalid_geometry_fails_instead_of_zeroing_and_missing_trusted_is_unknown() {
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("dh-{}-bad", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let sp = d.join("bad.py");
    std::fs::write(
        &sp,
        r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    c = json.loads(line); i = c["id"]
    def out(o): o["id"] = i; sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
    if c["cmd"] == "displays":
        out({"displays": [{"id": "1", "x": 0, "y": 0, "w": 0, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": True}]})
    elif c["cmd"] == "trusted":
        out({})
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sp, std::fs::Permissions::from_mode(0o700)).unwrap();
    let prov: Arc<dyn DisplayProvider> = Arc::new(HelperDisplay::spawn(&sp).unwrap());
    let h = start_with(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::All,
            granted_capabilities: vec!["screen.display.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            display: Some(prov),
            ..Default::default()
        },
    )
    .unwrap();
    let mut c = Client::connect(&d.join("rt"), "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.display.read"])
        .unwrap();
    match c.call("display.list", json!({})) {
        Err(ClientError::Rpc(e)) => {
            assert_eq!(e.code, ErrorCode::Internal);
            assert_eq!(e.reason.as_deref(), Some("backendUnavailable"));
        }
        other => panic!("expected Internal error for w=0 display, got {other:?}"),
    }
    let perm = c
        .call(
            "permissions.check",
            json!({"capability": "screen.display.read"}),
        )
        .unwrap();
    assert_eq!(perm["supported"], json!(true));
    assert_eq!(perm["state"], json!("unknown"));
    assert_eq!(perm["evidence"], json!("unknown"));
    if cfg!(target_os = "macos") {
        let report = c.call("permissions.check", json!({})).unwrap();
        let dg = report["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "display")
            .unwrap();
        assert_eq!(dg["status"], json!("unknown"));
        assert_eq!(dg["needs"][0]["evidence"], json!("unknown"));
    }
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}
