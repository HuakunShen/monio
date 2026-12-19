#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(feature = "window")]
//! Group `window`: `window.list` and `monio_list_windows`. All runs use the SIMULATED providers (`--synthetic`:
//! synthetic capture sources A, B, C and the synthetic window list A, B, C plus off-screen D). The REAL macOS
//! provider (`monio-window-helper`, CGWindowList) is NOT RUN here.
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
    // Unique per call: parallel tests in one process must never share a runtime dir.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Host binary with SIMULATED providers; only FixtureOne's windows (A, B) are approvable.
fn start_host(grant: &str) -> (HostChild, std::path::PathBuf, std::path::PathBuf) {
    let dir = tmp("win");
    let rt = dir.join("rt");
    let mut host = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", "FixtureOne", "--grant", grant])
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

fn by_id<'a>(ws: &'a [Value], id: &str) -> &'a Value {
    ws.iter().find(|w| w["windowId"] == id).unwrap()
}

#[test]
fn window_list_hides_titles_until_approved_simulated() {
    let (host, dir, rt) = start_host("window.list");
    let mut c = Client::connect(&rt, "win-test").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "window.list"])
        .unwrap();
    let r = c.call("window.list", json!({})).unwrap();
    assert_eq!(r["simulated"], true, "SIMULATED provider: {r}");
    let ws = r["windows"].as_array().unwrap();
    assert_eq!(ws.len(), 4);
    for w in ws {
        assert!(w.get("title").is_none(), "nothing approved yet: {w}");
        assert!(w["pid"].as_i64().unwrap() > 0 && w["frame"]["w"].as_f64().unwrap() > 0.0);
    }
    assert_eq!(by_id(ws, "D")["onScreen"], false);
    assert!(
        by_id(ws, "D")["target"].is_null(),
        "D is not a capture target"
    );
    // Approve A through the capture approval model; only A gains a title.
    let a = by_id(ws, "A")["target"].as_str().unwrap().to_string();
    c.call("targets.pick", json!({"target": a})).unwrap();
    // C belongs to an app the host does not approve: refused, never prompted.
    let cref = by_id(ws, "C")["target"].as_str().unwrap().to_string();
    let e = rpc_err(c.call("targets.pick", json!({"target": cref})));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    let r = c.call("window.list", json!({})).unwrap();
    let ws = r["windows"].as_array().unwrap();
    assert_eq!(by_id(ws, "A")["title"], "Window A");
    assert_eq!(by_id(ws, "A")["approved"], true);
    for id in ["B", "C", "D"] {
        assert!(by_id(ws, id).get("title").is_none(), "{id} unapproved");
    }
    let text = r.to_string();
    for secret in ["Window B", "Window C", "Secret D"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    drop(c);
    stop(host, dir);
}

#[test]
fn window_list_needs_the_capability_simulated() {
    // Operator did not grant window.list: denied with a reason, and the call is refused.
    let (host, dir, rt) = start_host("screen.read");
    let mut c = Client::connect(&rt, "win-neg").unwrap();
    let r = c
        .call(
            "session.open",
            json!({"request": ["metadata.list", "window.list"]}),
        )
        .unwrap();
    assert_eq!(r["deniedReasons"]["window.list"], "notGranted", "{r}");
    let e = rpc_err(c.call("window.list", json!({})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    drop(c);
    stop(host, dir);
}

#[test]
fn compiled_but_no_provider_is_backend_unavailable() {
    // In-process host without a window provider: the group is compiled in but cannot be served.
    let d = tmp("win-nb");
    let h = start(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::All,
            granted_capabilities: vec!["window.list".into()],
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
    let mut c = Client::connect(&d.join("rt"), "win-nb").unwrap();
    let desc = c.describe().unwrap();
    let g = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "window")
        .unwrap();
    assert_eq!(g["state"], "backendUnavailable");
    let r = c
        .call("session.open", json!({"request": ["window.list"]}))
        .unwrap();
    assert_eq!(r["granted"], json!([]));
    assert_eq!(r["deniedReasons"]["window.list"], "backendUnavailable");
    let e = rpc_err(c.call("window.list", json!({})));
    assert_eq!(e.code, ErrorCode::NotAuthorized, "capability was denied");
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_list_windows_simulated() {
    let (host, dir, rt) = start_host("screen.read,window.list");
    let cli = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    let mut mcp = tokio::process::Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .args(["--tools", "monio_list_windows"])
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
    assert_eq!(names, ["monio_list_windows"]);
    let r = c
        .call_tool(CallToolRequestParams::new("monio_list_windows"))
        .await
        .unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let t = serde_json::to_value(&r.content[0]).unwrap();
    let v: Value = serde_json::from_str(t["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["simulated"], true);
    assert_eq!(v["windows"].as_array().unwrap().len(), 4);
    assert!(!t["text"].as_str().unwrap().contains("Secret D"));
    let _ = c.cancel().await;
    let _ = mcp.kill().await;
    stop(host, dir);
}

#[test]
fn window_manage_enforces_capability_approval_and_geometry_simulated() {
    let (host, dir, rt) = start_host("window.list,window.manage");
    let mut c = Client::connect(&rt, "win-mgr").unwrap();
    let desc = c.describe().unwrap();
    let wg = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "window")
        .unwrap();
    assert_eq!(wg["manageProvider"], "synthetic");
    assert_eq!(wg["accessibility"], true);
    assert!(
        desc["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("window.manage"))
    );

    c.open_session_with(&[
        "metadata.list",
        "target.select",
        "window.list",
        "window.manage",
    ])
    .unwrap();
    let ws = c.call("window.list", json!({})).unwrap()["windows"]
        .as_array()
        .unwrap()
        .clone();
    let a_ref = by_id(&ws, "A")["target"].as_str().unwrap().to_string();

    // Unapproved window A must be refused for focus and setFrame.
    let e = rpc_err(c.call("window.manage", json!({"op": "focus", "windowId": "A"})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    assert_eq!(e.reason.as_deref(), Some("targetNotApproved"));

    let e = rpc_err(c.call(
        "window.manage",
        json!({"op": "setFrame", "windowId": "A", "frame": {"x": 10, "y": 20, "w": 500, "h": 400}}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized);

    // Off-screen unapproved D must also be refused.
    let e = rpc_err(c.call("window.manage", json!({"op": "focus", "windowId": "D"})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);

    // Approve A.
    c.call("targets.pick", json!({"target": a_ref})).unwrap();

    // Invalid geometry is refused before execution.
    let e = rpc_err(c.call(
        "window.manage",
        json!({"op": "setFrame", "target": a_ref, "frame": {"x": 0, "y": 0, "w": 0, "h": 100}}),
    ));
    assert_eq!(e.code, ErrorCode::BadRequest);
    assert_eq!(e.reason.as_deref(), Some("badParams"));

    // Valid focus and setFrame succeed and update synthetic window list geometry.
    let foc = c
        .call("window.manage", json!({"op": "focus", "target": a_ref}))
        .unwrap();
    assert_eq!(foc["ok"], true);
    assert_eq!(foc["windowId"], "A");
    assert_eq!(foc["pid"], 4101);

    let set = c
        .call(
            "window.manage",
            json!({"op": "setFrame", "windowId": "A", "frame": {"x": 120, "y": 140, "w": 640, "h": 480}}),
        )
        .unwrap();
    assert_eq!(set["ok"], true);
    assert_eq!(
        set["frame"],
        json!({"x": 120.0, "y": 140.0, "w": 640.0, "h": 480.0})
    );
    let ws2 = c.call("window.list", json!({})).unwrap()["windows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        by_id(&ws2, "A")["frame"],
        json!({"x": 120.0, "y": 140.0, "w": 640.0, "h": 480.0})
    );

    // Policy check for launchApp / killApp: host only approves FixtureOne.
    let e = rpc_err(c.call(
        "window.manage",
        json!({"op": "launchApp", "bundleId": "com.monio.fixturetwo"}),
    ));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);

    let launched = c
        .call(
            "window.manage",
            json!({"op": "launchApp", "appPath": "/Applications/FixtureOne.app"}),
        )
        .unwrap();
    assert_eq!(launched["ok"], true);
    assert_eq!(launched["launched"], true);
    let launched_pid = launched["pid"].as_i64().unwrap();

    // Unapproved pid kill refused under --approve FixtureOne.
    let e = rpc_err(c.call("window.manage", json!({"op": "killApp", "pid": 4102})));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);

    // Approved window pid 4101 kill is permitted by FixtureOne policy.
    let killed = c
        .call(
            "window.manage",
            json!({"op": "killApp", "pid": 4101, "force": true}),
        )
        .unwrap();
    assert_eq!(killed["ok"], true);
    assert_eq!(killed["terminated"], true);
    let _ = launched_pid;

    drop(c);
    stop(host, dir);
}

#[test]
fn window_manage_needs_capability_simulated() {
    let (host, dir, rt) = start_host("window.list");
    let mut c = Client::connect(&rt, "win-mgr-neg").unwrap();
    let r = c
        .call(
            "session.open",
            json!({"request": ["window.list", "window.manage"]}),
        )
        .unwrap();
    assert_eq!(r["granted"], json!(["window.list"]));
    assert_eq!(r["deniedReasons"]["window.manage"], "notGranted");
    let e = rpc_err(c.call("window.manage", json!({"op": "focus", "windowId": "A"})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    drop(c);
    stop(host, dir);
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_manage_window_is_off_by_default_and_works_when_named() {
    let (host, dir, rt) = start_host("screen.read,window.list,window.manage");
    let cli = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");

    // Default MCP must NOT expose monio_manage_window.
    let mut mcp_def = tokio::process::Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (
        mcp_def.stdin.take().unwrap(),
        mcp_def.stdout.take().unwrap(),
    );
    let c_def = ().serve((o, i)).await.unwrap();
    let def_names: Vec<String> = c_def
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(!def_names.contains(&"monio_manage_window".to_string()));
    let _ = c_def.cancel().await;
    let _ = mcp_def.kill().await;

    // Explicitly naming monio_manage_window exposes and runs it.
    let mut mcp = tokio::process::Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .args(["--tools", "monio_list_windows,monio_manage_window"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (mcp.stdin.take().unwrap(), mcp.stdout.take().unwrap());
    let c = ().serve((o, i)).await.unwrap();
    let lw = c
        .call_tool(CallToolRequestParams::new("monio_list_windows"))
        .await
        .unwrap();
    let lw_text = serde_json::to_value(&lw.content[0]).unwrap();
    let lw_json: Value = serde_json::from_str(lw_text["text"].as_str().unwrap()).unwrap();
    let target_a = by_id(lw_json["windows"].as_array().unwrap(), "A")["target"]
        .as_str()
        .unwrap()
        .to_string();

    let res = c
        .call_tool(
            CallToolRequestParams::new("monio_manage_window").with_arguments(
                json!({
                    "op": "setFrame",
                    "target": target_a,
                    "frame": {"x": 25.0, "y": 35.0, "w": 420.0, "h": 310.0}
                })
                .as_object()
                .cloned()
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_ne!(res.is_error, Some(true), "{res:?}");
    let out_text = serde_json::to_value(&res.content[0]).unwrap();
    let out: Value = serde_json::from_str(out_text["text"].as_str().unwrap()).unwrap();
    assert_eq!(out["op"], "setFrame");
    assert_eq!(out["ok"], true);
    assert_eq!(out["windowId"], "A");

    let _ = c.cancel().await;
    let _ = mcp.kill().await;
    stop(host, dir);
}
