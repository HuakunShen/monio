#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(feature = "input-control")]
//! Group `input-control`: `input.act` and the MCP input tools. All runs use the SIMULATED providers (synthetic
//! capture sources, fixture trees, `SyntheticInput`: window B stands for an app that ignores background pixel
//! events). The REAL macOS provider (`monio-input-helper`) is NOT RUN here (see native/README.md for the manual
//! fixture run).
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::input::SyntheticInput;
use monio_native_core::protocol::TargetRef;
use monio_native_core::uitree::SyntheticUiTree;
use monio_native_host::{Approve, DesktopBackends, HostConfig, RunningHost, start_with};
use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn tmp(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let d = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// In-process host; only FixtureOne (A, B) and FixtureTwo (C) are approvable as listed in `approve`.
fn host(grant: &[&str], input: Option<Arc<SyntheticInput>>) -> (RunningHost, PathBuf) {
    let d = tmp("inp");
    let h = start_with(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::Apps(vec!["FixtureOne".into(), "FixtureTwo".into()]),
            granted_capabilities: grant.iter().map(|s| s.to_string()).collect(),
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
            ui: Some(Arc::new(SyntheticUiTree::lab())),
            input: input.map(|i| i as Arc<dyn monio_native_core::input::InputProvider>),
            ..Default::default()
        },
    )
    .unwrap();
    (h, d)
}

#[allow(clippy::result_large_err)]
fn rpc_err(r: Result<Value, ClientError>) -> monio_native_core::RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

#[allow(clippy::result_large_err)]
fn act(c: &mut Client, p: Value) -> Result<Value, ClientError> {
    c.call("input.act", p)
}

fn open(c: &mut Client, caps: &[&str]) -> (Value, Vec<String>) {
    let r = c.call("session.open", json!({"request": caps})).unwrap();
    let t = c
        .targets()
        .unwrap()
        .into_iter()
        .map(|t| t.target.0)
        .collect();
    (r, t)
}

#[test]
fn actions_deliver_and_refuse_simulated() {
    let inp = Arc::new(SyntheticInput::lab());
    let (h, d) = host(&["ui.read", "input.control"], Some(inp.clone()));
    let mut c = Client::connect(&d.join("rt"), "inp").unwrap();
    let (_, t) = open(
        &mut c,
        &["metadata.list", "target.select", "ui.read", "input.control"],
    );
    let (a, b, cc) = (&t[0], &t[1], &t[2]);
    // Not approved yet: refused before anything is dispatched.
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": a, "x": 5, "y": 5}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    assert_eq!(e.next_action.as_deref(), Some("targets.pick"));
    c.pick(&TargetRef(a.clone())).unwrap();
    let s = c.call("ui.snapshot", json!({"target": a})).unwrap();
    let tok = |s: &Value, i: usize| {
        s["elements"][i]["elementToken"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // By element: AX press, confirmed.
    let r = act(&mut c, json!({"op": "click", "elementToken": tok(&s, 2)})).unwrap();
    assert_eq!(
        r["delivery"],
        json!({"mode": "ax", "effect": "unverifiable"}),
        "{r}"
    );
    assert_eq!(r["simulated"], true);
    // By pixels: posted to the process, effect not observable.
    let r = act(
        &mut c,
        json!({"op": "click", "target": a, "x": 10, "y": 10, "count": 2}),
    )
    .unwrap();
    assert_eq!(
        r["delivery"],
        json!({"mode": "pid-event", "effect": "unverifiable"})
    );
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": a, "x": 1000, "y": 10}),
    ));
    assert_eq!(e.reason.as_deref(), Some("outsideWindow"));
    let e = rpc_err(act(
        &mut c,
        json!({"op": "drag", "target": a, "x": 1, "y": 1, "toX": 5, "toY": 900}),
    ));
    assert_eq!(e.reason.as_deref(), Some("outsideWindow"));
    // Text: type and set value into the Name field; the Password field is refused both ways.
    let r = act(
        &mut c,
        json!({"op": "type", "elementToken": tok(&s, 5), "text": "hi"}),
    )
    .unwrap();
    assert_eq!(r["delivery"]["effect"], "confirmed");
    let r = act(
        &mut c,
        json!({"op": "set_value", "elementToken": tok(&s, 5), "value": "Ada"}),
    )
    .unwrap();
    assert_eq!(r["delivery"], json!({"mode": "ax", "effect": "confirmed"}));
    for p in [
        json!({"op": "type", "elementToken": tok(&s, 6), "text": "x"}),
        json!({"op": "set_value", "elementToken": tok(&s, 6), "value": "x"}),
    ] {
        let e = rpc_err(act(&mut c, p));
        assert_eq!(e.reason.as_deref(), Some("secureField"));
    }
    for (op, extra) in [
        ("key", json!({"key": "a", "modifiers": ["cmd", "shift"]})),
        ("scroll", json!({"x": 20, "y": 20, "dy": 120})),
        ("drag", json!({"x": 1, "y": 1, "toX": 50, "toY": 60})),
    ] {
        let mut p = json!({"op": op, "target": a});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        let r = act(&mut c, p).unwrap();
        assert_eq!(r["delivery"]["mode"], "pid-event", "{op}");
    }
    let e = rpc_err(act(
        &mut c,
        json!({"op": "key", "target": a, "key": "a", "modifiers": ["hyper"]}),
    ));
    assert_eq!(e.code, ErrorCode::BadRequest);
    // A new snapshot replaces the old one: its tokens are stale and nothing is dispatched.
    let old = tok(&s, 2);
    let s2 = c.call("ui.snapshot", json!({"target": a})).unwrap();
    let before = inp.log().len();
    let e = rpc_err(act(&mut c, json!({"op": "click", "elementToken": old})));
    assert_eq!(e.reason.as_deref(), Some("staleElementToken"));
    // An element of A addressed as if it were in window C.
    c.pick(&TargetRef(cc.clone())).unwrap();
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "elementToken": tok(&s2, 2), "target": cc}),
    ));
    assert_eq!(e.reason.as_deref(), Some("elementOutsideWindow"));
    // B ignores background pixel events: foreground needed, refused without the foreground capability even when asked
    // (in release builds, allowForeground: true is refused up front with unsupported + foregroundModeUnsupported).
    c.pick(&TargetRef(b.clone())).unwrap();
    for allow in [false, true] {
        let e = rpc_err(act(
            &mut c,
            json!({"op": "click", "target": b, "x": 5, "y": 5, "allowForeground": allow}),
        ));
        let (expected_code, expected_reason) = if allow && !cfg!(debug_assertions) {
            (ErrorCode::Unsupported, "foregroundModeUnsupported")
        } else {
            (ErrorCode::NotAuthorized, "foregroundRequired")
        };
        assert_eq!(e.code, expected_code, "allow={allow}");
        assert_eq!(e.reason.as_deref(), Some(expected_reason), "allow={allow}");
    }
    assert_eq!(
        inp.log().len(),
        before,
        "refusals dispatched nothing: {:?}",
        inp.log()
    );
    let log = inp.log().join("\n");
    assert!(log.contains("A click press Blue"), "{log}");
    assert!(log.contains("A set_value \"Ada\" on Name"), "{log}");
    assert!(!log.contains("Password"), "{log}");
    // Stop wins.
    c.stop().unwrap();
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "elementToken": tok(&s2, 2)}),
    ));
    assert_eq!(e.code, ErrorCode::Stopped);
    assert_eq!(inp.log().len(), before);
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[cfg(debug_assertions)]
#[test]
fn foreground_needs_flag_and_capability_simulated() {
    let inp = Arc::new(SyntheticInput::lab());
    let (h, d) = host(
        &["input.control", "input.control.foreground"],
        Some(inp.clone()),
    );
    let mut c = Client::connect(&d.join("rt"), "inp-fg").unwrap();
    let (r, t) = open(
        &mut c,
        &[
            "metadata.list",
            "target.select",
            "input.control",
            "input.control.foreground",
        ],
    );
    assert_eq!(r["denied"], json!([]), "{r}");
    c.pick(&TargetRef(t[1].clone())).unwrap();
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": t[1], "x": 5, "y": 5}),
    ));
    assert_eq!(
        e.reason.as_deref(),
        Some("foregroundRequired"),
        "flag missing"
    );
    let r = act(
        &mut c,
        json!({"op": "click", "target": t[1], "x": 5, "y": 5, "allowForeground": true}),
    )
    .unwrap();
    assert_eq!(
        r["delivery"],
        json!({"mode": "foreground", "effect": "unverifiable"})
    );
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn accessibility_missing_denies_and_refuses_never_prompts_simulated() {
    let inp = Arc::new(SyntheticInput::lab());
    inp.trusted.store(false, Ordering::SeqCst);
    let (h, d) = host(&["input.control"], Some(inp.clone()));
    let mut c = Client::connect(&d.join("rt"), "inp-ax").unwrap();
    let desc = c.describe().unwrap();
    let g = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "input-control")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "available");
    assert_eq!(g["accessibility"], false);
    let (r, _) = open(&mut c, &["metadata.list", "target.select", "input.control"]);
    assert_eq!(r["deniedReasons"]["input.control"], "consentNeeded", "{r}");
    drop(c);
    // Granted while trusted, then the grant disappears: the action is refused with a typed reason.
    inp.trusted.store(true, Ordering::SeqCst);
    let mut c = Client::connect(&d.join("rt"), "inp-ax2").unwrap();
    let (r, t) = open(&mut c, &["metadata.list", "target.select", "input.control"]);
    assert_eq!(r["denied"], json!([]));
    c.pick(&TargetRef(t[0].clone())).unwrap();
    inp.trusted.store(false, Ordering::SeqCst);
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    ));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    assert_eq!(e.reason.as_deref(), Some("accessibilityNotGranted"));
    assert!(inp.log().is_empty());
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn not_granted_and_no_provider_are_denied_simulated() {
    let (h, d) = host(&["ui.read"], Some(Arc::new(SyntheticInput::lab())));
    let mut c = Client::connect(&d.join("rt"), "inp-ng").unwrap();
    let (r, t) = open(&mut c, &["metadata.list", "target.select", "input.control"]);
    assert_eq!(r["deniedReasons"]["input.control"], "notGranted");
    c.pick(&TargetRef(t[0].clone())).unwrap();
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
    let (h, d) = host(&["input.control"], None);
    let mut c = Client::connect(&d.join("rt"), "inp-nb").unwrap();
    let r = c
        .call("session.open", json!({"request": ["input.control"]}))
        .unwrap();
    assert_eq!(r["deniedReasons"]["input.control"], "backendUnavailable");
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(d);
}

fn start_bin(grant: &str) -> (HostChild, PathBuf, PathBuf) {
    let dir = tmp("inpb");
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

async fn names(c: &rmcp::service::RunningService<rmcp::RoleClient, ()>) -> Vec<String> {
    c.list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect()
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_input_tools_are_off_by_default_and_act_when_selected_simulated() {
    let (mut host, dir, rt) = start_bin("ui.read,input.control");
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    let spawn = |tools: Option<&str>| {
        let mut cmd = tokio::process::Command::new(&cli);
        cmd.args(["--runtime-dir", rt.to_str().unwrap(), "mcp"]);
        if let Some(t) = tools {
            cmd.args(["--tools", t]);
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    // Default selection: no acting tool is served.
    let mut m = spawn(None);
    let c = ().serve((m.stdout.take().unwrap(), m.stdin.take().unwrap())).await.unwrap();
    let n = names(&c).await;
    assert!(
        !n.iter()
            .any(|t| t.starts_with("monio_click") || t == "monio_type_text"),
        "{n:?}"
    );
    let _ = c.cancel().await;
    let _ = m.kill().await;
    // Named in --tools: served and acting.
    let mut m = spawn(Some(
        "monio_list_targets,monio_get_window_state,monio_click,monio_type_text",
    ));
    let c = ().serve((m.stdout.take().unwrap(), m.stdin.take().unwrap())).await.unwrap();
    assert_eq!(
        names(&c).await,
        [
            "monio_click",
            "monio_get_window_state",
            "monio_list_targets",
            "monio_type_text"
        ]
    );
    let call = |name: &'static str, args: Value| {
        CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap())
    };
    let text = |r: &rmcp::model::CallToolResult| -> String {
        serde_json::to_value(&r.content[0]).unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let t = c
        .call_tool(call("monio_list_targets", json!({})))
        .await
        .unwrap();
    let targets: Vec<Value> = serde_json::from_str(&text(&t)).unwrap();
    let s = c
        .call_tool(call(
            "monio_get_window_state",
            json!({"target": targets[0]["target"]}),
        ))
        .await
        .unwrap();
    let s: Value = serde_json::from_str(&text(&s)).unwrap();
    let r = c
        .call_tool(call(
            "monio_click",
            json!({"elementToken": s["elements"][2]["elementToken"]}),
        ))
        .await
        .unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let v: Value = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(
        v["delivery"],
        json!({"mode": "ax", "effect": "unverifiable"})
    );
    let bad = c
        .call_tool(call(
            "monio_type_text",
            json!({"elementToken": s["elements"][6]["elementToken"], "text": "x"}),
        ))
        .await
        .unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert!(text(&bad).contains("secure"), "{}", text(&bad));
    let _ = c.cancel().await;
    let _ = m.kill().await;
    let _ = host.kill();
    let _ = host.wait();
    let _ = std::fs::remove_dir_all(dir);
}
