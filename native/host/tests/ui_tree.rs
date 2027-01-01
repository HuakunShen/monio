#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(feature = "ui-tree")]
//! Group `ui-tree`: `ui.snapshot`, `ui.element` and `monio_get_window_state`. All runs use the SIMULATED providers
//! (`--synthetic`: fixture trees for windows A, B, C). The REAL macOS provider (`monio-ui-tree-helper`, AX) is NOT
//! RUN here: it needs the owner's Accessibility grant.
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_host::{Approve, HostConfig, start};
use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

fn tmp(tag: &str) -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start_host(approve: &str, grant: &str) -> (HostChild, std::path::PathBuf, std::path::PathBuf) {
    let dir = tmp("uit");
    let rt = dir.join("rt");
    let mut host = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", approve, "--grant", grant])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0, "host exited early");
    }
    std::mem::forget(r);
    (host, dir, rt)
}

fn stop(mut host: HostChild, dir: std::path::PathBuf) {
    let _ = host.kill();
    let _ = host.wait();
    let _ = std::fs::remove_dir_all(dir);
}

fn rpc_err(r: Result<Value, ClientError>) -> monio_native_core::RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

/// Session with ui.read; returns the target ref of each synthetic window by its app/title order (A, B, C).
fn session(c: &mut Client) -> Vec<String> {
    c.open_session_with(&["metadata.list", "target.select", "ui.read"])
        .unwrap();
    c.targets()
        .unwrap()
        .into_iter()
        .map(|t| t.target.0)
        .collect()
}

fn snap(c: &mut Client, target: &str, extra: Value) -> Value {
    let mut p = json!({"target": target});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    c.call("ui.snapshot", p).unwrap()
}

#[test]
fn snapshot_tokens_replace_and_stale_simulated() {
    let (host, dir, rt) = start_host("FixtureOne,FixtureTwo", "ui.read");
    let mut c = Client::connect(&rt, "uit").unwrap();
    let t = session(&mut c);
    let (a, b, cc) = (&t[0], &t[1], &t[2]);
    // Negative: a window not approved for this session is refused (no tree, no title), never prompted.
    let e = rpc_err(c.call("ui.snapshot", json!({"target": a})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    assert_eq!(e.next_action.as_deref(), Some("targets.pick"));
    c.pick(&monio_native_core::protocol::TargetRef(a.clone()))
        .unwrap();
    let s1 = snap(&mut c, a, json!({}));
    assert_eq!(s1["simulated"], true, "SIMULATED provider");
    assert_eq!(s1["title"], "Window A");
    assert_eq!(s1["truncated"], false);
    assert_eq!(s1["replaced"], json!([]));
    let els = s1["elements"].as_array().unwrap();
    assert_eq!(els.len(), 7);
    assert_eq!(els[6]["secure"], true);
    assert!(
        els[6]["value"].is_null(),
        "a password value never leaves the host"
    );
    assert!(!s1.to_string().contains("hunter2"));
    let id1 = s1["snapshot"].as_str().unwrap().to_string();
    for (i, e) in els.iter().enumerate() {
        assert_eq!(e["elementToken"], format!("{id1}:{i}"));
    }
    assert_eq!(els[3]["label"], "Green");
    assert_eq!(els[3]["actionable"], true);
    assert_eq!(els[3]["parent"], 1);
    assert_eq!(els[4]["value"], "0");
    let tok = format!("{id1}:3");
    let el = c.call("ui.element", json!({"elementToken": tok})).unwrap();
    assert_eq!(el["label"], "Green");
    assert_eq!(el["role"], "AXButton");
    // A new snapshot of the same window replaces the old one and lists it.
    let s2 = snap(&mut c, a, json!({}));
    assert_eq!(s2["replaced"], json!([id1]));
    let e = rpc_err(c.call("ui.element", json!({"elementToken": tok})));
    assert_eq!(e.code, ErrorCode::StaleTarget);
    assert_eq!(e.reason.as_deref(), Some("staleElementToken"));
    let id2 = s2["snapshot"].as_str().unwrap();
    assert!(
        c.call("ui.element", json!({"elementToken": format!("{id2}:3")}))
            .is_ok()
    );
    // Unknown and out-of-range tokens.
    for bad in ["0123456789abcdef:0", "nonsense", &format!("{id2}:99")] {
        let e = rpc_err(c.call("ui.element", json!({"elementToken": bad})));
        assert_eq!(e.code, ErrorCode::NotFound, "{bad}");
        assert_eq!(e.reason.as_deref(), Some("unknownElementToken"));
    }
    // B was never picked: refused even though its app is approvable.
    let e = rpc_err(c.call("ui.snapshot", json!({"target": b})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    // Limits on the long list window C.
    c.pick(&monio_native_core::protocol::TargetRef(cc.clone()))
        .unwrap();
    let full = snap(&mut c, cc, json!({}));
    assert_eq!(full["elements"].as_array().unwrap().len(), 122);
    let few = snap(&mut c, cc, json!({"maxElements": 10}));
    assert_eq!(few["elements"].as_array().unwrap().len(), 10);
    assert_eq!(few["truncated"], true);
    assert_eq!(few["replaced"], json!([full["snapshot"]]));
    let shallow = snap(&mut c, cc, json!({"maxDepth": 1}));
    assert_eq!(shallow["elements"].as_array().unwrap().len(), 2);
    assert_eq!(shallow["truncated"], true);
    // C's snapshot did not replace A's.
    assert!(
        c.call("ui.element", json!({"elementToken": format!("{id2}:0")}))
            .is_ok()
    );
    // Another session never resolves this session's tokens (and learns nothing about them).
    let mut other = Client::connect(&rt, "uit-2").unwrap();
    session(&mut other);
    let e = rpc_err(other.call("ui.element", json!({"elementToken": format!("{id2}:0")})));
    assert_eq!(e.reason.as_deref(), Some("unknownElementToken"));
    // Stop wins.
    c.stop().unwrap();
    let e = rpc_err(c.call("ui.element", json!({"elementToken": format!("{id2}:0")})));
    assert_eq!(e.code, ErrorCode::Stopped);
    drop((c, other));
    stop(host, dir);
}

#[test]
fn unapprovable_window_and_missing_capability_are_refused_simulated() {
    // Only FixtureOne is approvable; ui.read is not granted by the operator.
    let (host, dir, rt) = start_host("FixtureOne", "screen.read");
    let mut c = Client::connect(&rt, "uit-neg").unwrap();
    let r = c
        .call(
            "session.open",
            json!({"request": ["metadata.list", "target.select", "ui.read"]}),
        )
        .unwrap();
    assert_eq!(r["deniedReasons"]["ui.read"], "notGranted", "{r}");
    let t: Vec<String> = c
        .targets()
        .unwrap()
        .into_iter()
        .map(|t| t.target.0)
        .collect();
    c.pick(&monio_native_core::protocol::TargetRef(t[0].clone()))
        .unwrap();
    let e = rpc_err(c.call("ui.snapshot", json!({"target": t[0]})));
    assert_eq!(e.code, ErrorCode::NotAuthorized, "no ui.read");
    drop(c);
    stop(host, dir);
    let (host, dir, rt) = start_host("FixtureOne", "ui.read");
    let mut c = Client::connect(&rt, "uit-neg2").unwrap();
    let t = session(&mut c);
    let e = rpc_err(c.call(
        "targets.pick",
        json!({"target": t[2]}), // C belongs to FixtureTwo
    ));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    let e = rpc_err(c.call("ui.snapshot", json!({"target": t[2]})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    assert!(!e.message.contains("Window C"));
    drop(c);
    stop(host, dir);
}

#[test]
fn ui_tree_compiled_but_no_provider_is_backend_unavailable() {
    let d = tmp("uit-nb");
    let h = start(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::All,
            granted_capabilities: vec!["ui.read".into()],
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
    let mut c = Client::connect(&d.join("rt"), "uit-nb").unwrap();
    let desc = c.describe().unwrap();
    let g = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "ui-tree")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "backendUnavailable");
    assert!(
        desc["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("ui.snapshot"))
    );
    let r = c
        .call("session.open", json!({"request": ["ui.read"]}))
        .unwrap();
    assert_eq!(r["deniedReasons"]["ui.read"], "backendUnavailable");
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_get_window_state_simulated() {
    let (host, dir, rt) = start_host("FixtureOne", "ui.read");
    let cli = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    let mut mcp = tokio::process::Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .args(["--tools", "monio_list_targets,monio_get_window_state"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (mcp.stdin.take().unwrap(), mcp.stdout.take().unwrap());
    let c = ().serve((o, i)).await.unwrap();
    let names: Vec<String> = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(names, ["monio_get_window_state", "monio_list_targets"]);
    let text = |r: &rmcp::model::CallToolResult| -> String {
        serde_json::to_value(&r.content[0]).unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let t = c
        .call_tool(CallToolRequestParams::new("monio_list_targets"))
        .await
        .unwrap();
    let targets: Vec<Value> = serde_json::from_str(&text(&t)).unwrap();
    let call = |target: &Value| {
        CallToolRequestParams::new("monio_get_window_state").with_arguments(
            json!({"target": target, "maxElements": 50})
                .as_object()
                .cloned()
                .unwrap(),
        )
    };
    let r1 = c.call_tool(call(&targets[0]["target"])).await.unwrap();
    assert_ne!(r1.is_error, Some(true), "{r1:?}");
    let v1: Value = serde_json::from_str(&text(&r1)).unwrap();
    assert_eq!(v1["simulated"], true);
    assert_eq!(v1["elements"].as_array().unwrap().len(), 7);
    let r2 = c.call_tool(call(&targets[0]["target"])).await.unwrap();
    let v2: Value = serde_json::from_str(&text(&r2)).unwrap();
    assert_eq!(v2["replaced"], json!([v1["snapshot"]]));
    // C (FixtureTwo) cannot be approved by this host: a tool error, no tree.
    let bad = c.call_tool(call(&targets[2]["target"])).await.unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert!(!text(&bad).contains("Row 0"));
    let _ = c.cancel().await;
    let _ = mcp.kill().await;
    stop(host, dir);
}

#[test]
fn helper_ui_tree_fail_closed_and_rich_element_fields() {
    use monio_native_core::uitree::{SecureState, UiLimits, UiTreeProvider, enforce};
    use monio_native_host::line_helper::HelperUiTree;
    use std::os::unix::fs::PermissionsExt;

    let d = tmp("uit-sec");
    let script = d.join("fake_ui.py");
    let code = r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    c = json.loads(line)
    if c["cmd"] == "snapshot":
        els = [
            {
                "depth": 0, "role": "AXTextField", "subrole": "AXSecureTextField",
                "label": "PW", "value": "LEAK-SECURE", "url": "https://secret.example/pw",
                "settable": True, "focused": True, "selected": False,
                "actions": ["AXConfirm"], "frame": [0, 0, 100, 20],
                "actionable": True, "secure": True, "secureState": "secure"
            },
            {
                "depth": 0, "role": "AXTextField", "label": "UnknownSec",
                "value": "LEAK-UNKNOWN", "url": "https://secret.example/unk",
                "settable": True, "focused": False, "selected": False,
                "frame": [0, 24, 100, 20], "actionable": False,
                "secure": False, "secureState": "unknown"
            },
            {
                "depth": 0, "role": "AXTextField", "label": "MissingSec",
                "value": "LEAK-MISSING", "url": "https://secret.example/miss",
                "settable": True, "frame": [0, 48, 100, 20], "actionable": False
            },
            {
                "depth": 0, "role": "AXLink", "subrole": "AXTextLink",
                "label": "Docs", "value": "Read docs", "url": "https://example.com/docs",
                "settable": False, "focused": False, "selected": True,
                "actions": ["AXPress", "AXShowMenu"], "frame": [0, 72, 100, 20],
                "actionable": True, "secure": False, "secureState": "notSecure"
            },
        ]
        sys.stdout.buffer.write(json.dumps({"id": c["id"], "elements": els, "truncated": False}).encode() + b"\n")
        sys.stdout.buffer.flush()
"#;
    std::fs::write(&script, code).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

    let prov = HelperUiTree::spawn(&script).unwrap();
    let tree = enforce(
        prov.snapshot("1", UiLimits::clamp(None, None)).unwrap(),
        UiLimits::clamp(None, None),
    );
    assert_eq!(tree.elements.len(), 4);

    // secure
    assert_eq!(tree.elements[0].secure, SecureState::Secure);
    assert_eq!(tree.elements[0].value, None);
    assert_eq!(tree.elements[0].url, None);
    assert_eq!(tree.elements[0].settable, None);
    assert_eq!(
        tree.elements[0].subrole.as_deref(),
        Some("AXSecureTextField")
    );
    assert_eq!(tree.elements[0].focused, Some(true));
    // unknown (even with adversarial secure: false)
    assert_eq!(tree.elements[1].secure, SecureState::Unknown);
    assert_eq!(tree.elements[1].value, None);
    assert_eq!(tree.elements[1].url, None);
    assert_eq!(tree.elements[1].settable, None);
    // missing both secure and secureState -> unknown (fail closed!)
    assert_eq!(tree.elements[2].secure, SecureState::Unknown);
    assert_eq!(tree.elements[2].value, None);
    assert_eq!(tree.elements[2].url, None);
    assert_eq!(tree.elements[2].settable, None);
    // confirmed notSecure -> full info returned
    assert_eq!(tree.elements[3].secure, SecureState::NotSecure);
    assert_eq!(tree.elements[3].value.as_deref(), Some("Read docs"));
    assert_eq!(
        tree.elements[3].url.as_deref(),
        Some("https://example.com/docs")
    );
    assert_eq!(tree.elements[3].subrole.as_deref(), Some("AXTextLink"));
    assert_eq!(tree.elements[3].actions, vec!["AXPress", "AXShowMenu"]);
    assert_eq!(tree.elements[3].settable, Some(false));
    assert_eq!(tree.elements[3].focused, Some(false));
    assert_eq!(tree.elements[3].selected, Some(true));
    drop(prov);
    let _ = std::fs::remove_dir_all(&d);
}
