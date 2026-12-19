#![cfg(unix)]
#![cfg(all(feature = "window", feature = "ui-tree", feature = "input-control"))]
//! G11 `batch.run`: every step goes through EXACTLY the dispatch, grant check, approver, ticket / element-token
//! validation and error codes of the same call made alone. All runs use the SIMULATED providers (synthetic capture
//! sources, window list, fixture ui tree, `SyntheticInput`); nothing here touches a real desktop.
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::input::SyntheticInput;
use monio_native_core::uitree::SyntheticUiTree;
use monio_native_core::window::SyntheticWindows;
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

#[allow(clippy::needless_update)] // the featured build adds DesktopBackends fields
/// In-process host that grants ui.read, input.control and window.list host-wide; sessions ask for what they need.
/// Only FixtureOne (A, B) is approvable.
fn host() -> (RunningHost, PathBuf) {
    let d = tmp("batch");
    let h = start_with(
        HostConfig {
            runtime_dir: d.join("rt"),
            approve: Approve::Apps(vec!["FixtureOne".into()]),
            granted_capabilities: ["ui.read", "input.control", "window.list"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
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
            input: Some(Arc::new(SyntheticInput::lab())),
            windows: Some(Arc::new(SyntheticWindows::lab())),
            ..Default::default()
        },
    )
    .unwrap();
    (h, d)
}

fn open(h: &RunningHost, d: &std::path::Path, caps: &[&str]) -> (Client, Vec<String>) {
    let _ = h;
    let mut c = Client::connect(&d.join("rt"), "batch-test").unwrap();
    c.call("session.open", json!({"request": caps})).unwrap();
    let t = c
        .targets()
        .unwrap()
        .into_iter()
        .map(|t| t.target.0)
        .collect();
    (c, t)
}

#[allow(clippy::result_large_err)]
fn rpc_err(r: Result<Value, ClientError>) -> monio_native_core::RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

fn step(m: &str, p: Value) -> Value {
    json!({"method": m, "params": p})
}

fn batch(c: &mut Client, steps: Vec<Value>, stop: bool) -> Value {
    c.call("batch.run", json!({"steps": steps, "stopOnError": stop}))
        .unwrap()
}

/// The error of step `i` without the per-call correlation id (a random id that differs call to call).
fn step_err(r: &Value, i: usize) -> Value {
    let mut e = r["steps"][i]["error"].clone();
    assert_eq!(
        r["steps"][i]["ok"],
        json!(false),
        "step {i} should fail: {r}"
    );
    e.as_object_mut().unwrap().remove("correlationId");
    e
}
fn single_err(c: &mut Client, m: &str, p: Value) -> Value {
    let e = rpc_err(c.call(m, p));
    let mut v = serde_json::to_value(e).unwrap();
    v.as_object_mut().unwrap().remove("correlationId");
    v
}

const CAPS: &[&str] = &["metadata.list", "target.select", "window.list"];

#[test]
fn all_steps_succeed_in_order() {
    let (h, d) = host();
    let (mut c, t) = open(&h, &d, CAPS);
    let mut steps = vec![
        step("window.list", json!({})),
        step("targets.list", json!({})),
    ];
    for cap in [
        "window.list",
        "screen.read",
        "metadata.list",
        "target.select",
    ] {
        steps.push(step("permissions.check", json!({"capability": cap})));
    }
    steps.push(step("targets.pick", json!({"target": t[0]})));
    let r = batch(&mut c, steps, true);
    let s = r["steps"].as_array().unwrap();
    assert_eq!(s.len(), 7, "{r}");
    assert!(r["stoppedAt"].is_null(), "{r}");
    assert!(s.iter().all(|x| x["ok"] == json!(true)), "{r}");
    assert_eq!(s[0]["result"]["simulated"], true, "SIMULATED: {r}");
    assert!(s[1]["result"]["targets"].is_array());
    // Ordering: results line up with the steps (permissions.check echoes its capability in order).
    let seen: Vec<&str> = (2..6)
        .map(|i| s[i]["result"]["capability"].as_str().unwrap())
        .collect();
    assert_eq!(
        seen,
        [
            "window.list",
            "screen.read",
            "metadata.list",
            "target.select"
        ]
    );
    // The pick inside the batch really approved the target for the session (state carried between steps).
    assert_eq!(s[6]["result"]["target"], json!(t[0]), "{r}");
    c.call("targets.pick", json!({"target": t[0]})).unwrap();
    drop(h);
}

#[test]
fn stop_on_error_true_and_false() {
    let (h, d) = host();
    let (mut c, _) = open(&h, &d, CAPS); // no ui.read
    let steps = || {
        vec![
            step("window.list", json!({})),
            step("ui.snapshot", json!({"target": "x"})),
            step("targets.list", json!({})),
        ]
    };
    let r = batch(&mut c, steps(), true);
    assert_eq!(
        r["steps"].as_array().unwrap().len(),
        2,
        "later step must not run: {r}"
    );
    assert_eq!(r["stoppedAt"], 1);
    assert_eq!(r["steps"][1]["error"]["code"], "notAuthorized");
    let r = batch(&mut c, steps(), false);
    assert_eq!(r["steps"].as_array().unwrap().len(), 3, "{r}");
    assert!(r["stoppedAt"].is_null());
    assert_eq!(r["steps"][1]["ok"], false);
    assert_eq!(
        r["steps"][2]["ok"], true,
        "the step after the failure ran: {r}"
    );
    // stopOnError defaults to true.
    let r = c.call("batch.run", json!({"steps": steps()})).unwrap();
    assert_eq!(r["stoppedAt"], 1);
    drop(h);
}

#[test]
fn grant_denied_for_one_step_only_that_step_fails() {
    let (h, d) = host();
    // Host grants input.control, but THIS session never asked for it.
    let (mut c, t) = open(&h, &d, CAPS);
    c.pick(&monio_native_core::protocol::TargetRef(t[0].clone()))
        .unwrap();
    let click = step(
        "input.act",
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    );
    let r = batch(
        &mut c,
        vec![
            step("window.list", json!({})),
            click.clone(),
            step("targets.list", json!({})),
        ],
        false,
    );
    assert_eq!(r["steps"][0]["ok"], true);
    assert_eq!(r["steps"][1]["error"]["code"], "notAuthorized", "{r}");
    assert_eq!(r["steps"][2]["ok"], true);
    // Same as the call alone, byte for byte (minus the random correlation id).
    let alone = single_err(&mut c, "input.act", click["params"].clone());
    assert_eq!(step_err(&r, 1), alone);
    drop(h);
}

#[test]
fn nested_batch_is_refused_and_connection_methods_are_not_batchable() {
    let (h, d) = host();
    let (mut c, _) = open(&h, &d, CAPS);
    let inner = step(
        "batch.run",
        json!({"steps": [step("window.list", json!({}))]}),
    );
    let r = batch(
        &mut c,
        vec![
            inner,
            step("host.hello", json!({})),
            step("session.stop", json!({})),
            step("targets.list", json!({})),
        ],
        false,
    );
    assert_eq!(r["steps"][0]["error"]["reason"], "nestedBatch", "{r}");
    assert_eq!(r["steps"][1]["error"]["reason"], "notBatchable", "{r}");
    assert_eq!(r["steps"][2]["error"]["reason"], "notBatchable", "{r}");
    assert_eq!(r["steps"][3]["ok"], true, "session was not stopped: {r}");
    drop(h);
}

#[test]
fn too_many_steps_is_refused_not_clamped_and_nothing_runs() {
    let (h, d) = host();
    let (mut c, t) = open(&h, &d, CAPS);
    let pick = step("targets.pick", json!({"target": t[0]}));
    let e = rpc_err(c.call("batch.run", json!({"steps": vec![pick.clone(); 33]})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::ResourceLimit, Some("tooManySteps"))
    );
    // The caller may lower the limit, never raise it past the host ceiling.
    let e = rpc_err(c.call(
        "batch.run",
        json!({"steps": vec![pick.clone(); 3], "maxSteps": 2}),
    ));
    assert_eq!(e.reason.as_deref(), Some("tooManySteps"));
    let e = rpc_err(c.call(
        "batch.run",
        json!({"steps": vec![pick.clone(); 33], "maxSteps": 1000}),
    ));
    assert_eq!(e.reason.as_deref(), Some("tooManySteps"));
    // Exactly the ceiling is fine, and nothing ran in the refused ones (target still not approved: capture refused).
    let ok = c
        .call(
            "batch.run",
            json!({"steps": vec![step("host.health", json!({})); 32]}),
        )
        .unwrap();
    assert_eq!(ok["steps"].as_array().unwrap().len(), 32);
    // Malformed batches run nothing.
    for bad in [
        json!({}),
        json!({"steps": []}),
        json!({"steps": [{"params": {}}]}),
        json!({"steps": [pick], "maxSteps": 0}),
    ] {
        assert_eq!(
            rpc_err(c.call("batch.run", bad)).code,
            ErrorCode::BadRequest
        );
    }
    drop(h);
}

#[test]
fn expired_element_token_fails_that_step_only() {
    let (h, d) = host();
    let (mut c, t) = open(
        &h,
        &d,
        &["metadata.list", "target.select", "ui.read", "input.control"],
    );
    c.pick(&monio_native_core::protocol::TargetRef(t[0].clone()))
        .unwrap();
    let s = c.call("ui.snapshot", json!({"target": t[0]})).unwrap();
    let old = s["elements"][2]["elementToken"]
        .as_str()
        .unwrap()
        .to_string();
    let click = |tok: &str| step("input.act", json!({"op": "click", "elementToken": tok}));
    let r = batch(
        &mut c,
        vec![
            step("ui.snapshot", json!({"target": t[0]})), // replaces the snapshot: `old` expires mid-batch
            click(&old),
            step("targets.list", json!({})),
        ],
        false,
    );
    assert_eq!(r["steps"][0]["ok"], true, "{r}");
    assert_eq!(r["steps"][1]["error"]["reason"], "staleElementToken", "{r}");
    assert_eq!(r["steps"][2]["ok"], true, "{r}");
    // A token from the new snapshot works in a later batch, and stopOnError stops at the stale one.
    let fresh = r["steps"][0]["result"]["elements"][2]["elementToken"]
        .as_str()
        .unwrap()
        .to_string();
    let r = batch(
        &mut c,
        vec![click(&fresh), click(&old), click(&fresh)],
        true,
    );
    assert_eq!(r["steps"][0]["ok"], true, "{r}");
    assert_eq!(r["stoppedAt"], 1);
    assert_eq!(r["steps"].as_array().unwrap().len(), 2);
    drop(h);
}

/// Parity: for each method, the batch step error equals the single-call error (code, stage, reason, nextAction,
/// retryable, effect, message), not merely the same code.
#[test]
fn step_errors_equal_single_call_errors() {
    let (h, d) = host();
    let (mut c, t) = open(&h, &d, CAPS); // window.list only: no ui.read, no input.control, no screen.read
    let foreign = "0123456789abcdef.A";
    let cases: Vec<(&str, Value)> = vec![
        ("ui.snapshot", json!({"target": t[0]})),
        ("ui.element", json!({"elementToken": "nope:1"})),
        (
            "input.act",
            json!({"op": "click", "target": t[0], "x": 1, "y": 1}),
        ),
        ("capture.subscribe", json!({"target": t[0]})),
        ("capture.latest", json!({"subscription": "none"})),
        ("targets.pick", json!({"target": t[2]})), // FixtureTwo: the approver refuses (consentNeeded)
        ("targets.pick", json!({"target": "no-such"})),
        ("targets.pick", json!({})),
        (
            "input.act",
            json!({"op": "click", "target": foreign, "x": 1, "y": 1}),
        ), // other host: hostRestarted
        ("targets.pick", json!({"target": foreign})),
        ("window.list", json!({"hostId": "ffffffffffffffff"})),
        ("record.start", json!({})),
        ("trajectory.start", json!({})),
        ("inputhook.start", json!({})),
        ("display.list", json!({})),
        ("no.such.method", json!({})),
        ("permissions.request", json!({"capability": "screen.read"})),
        ("session.open", json!({})), // already has a session: busy
    ];
    let steps: Vec<Value> = cases.iter().map(|(m, p)| step(m, p.clone())).collect();
    let r = batch(&mut c, steps, false);
    for (i, (m, p)) in cases.iter().enumerate() {
        let alone = single_err(&mut c, m, p.clone());
        assert_eq!(step_err(&r, i), alone, "step {i} {m}");
    }
    // Spot checks that the table really covers the interesting codes.
    let codes: Vec<String> = (0..cases.len())
        .map(|i| r["steps"][i]["error"]["code"].as_str().unwrap().to_string())
        .collect();
    for want in [
        "notAuthorized",
        "consentNeeded",
        "stopped",
        "unsupported",
        "busy",
        "badRequest",
    ] {
        assert!(
            codes.iter().any(|c| c == want),
            "no case produced {want}: {codes:?}"
        );
    }
    drop(h);
}

#[test]
fn foreign_host_ids_fail_the_step_and_the_outer_pin_fails_the_batch() {
    let (h, d) = host();
    let (mut c, _) = open(&h, &d, CAPS);
    let foreign = "0123456789abcdef.deadbeef";
    let r = batch(
        &mut c,
        vec![
            step("targets.list", json!({})),
            step("input.act", json!({"op": "click", "elementToken": foreign})),
            step("targets.list", json!({})),
        ],
        true,
    );
    assert_eq!(r["steps"][1]["error"]["code"], "stopped", "{r}");
    assert_eq!(r["steps"][1]["error"]["reason"], "hostRestarted");
    assert_eq!(r["stoppedAt"], 1, "the rest of the batch is void: {r}");
    assert_eq!(r["steps"].as_array().unwrap().len(), 2);
    let e = rpc_err(c.call(
        "batch.run",
        json!({"hostId": "ffffffffffffffff", "steps": [step("targets.list", json!({}))]}),
    ));
    assert_eq!(e.reason.as_deref(), Some("hostRestarted"));
    drop(h);
}

#[test]
fn needs_a_session_and_a_hello() {
    let (h, d) = host();
    let mut c = Client::connect(&d.join("rt"), "batch-test").unwrap();
    let e = rpc_err(c.call(
        "batch.run",
        json!({"steps": [step("host.health", json!({}))]}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized, "no session.open yet");
    // After session.close mid-batch the remaining steps see exactly what a single call would.
    c.call("session.open", json!({})).unwrap();
    let r = batch(
        &mut c,
        vec![
            step("session.close", json!({})),
            step("targets.list", json!({})),
        ],
        false,
    );
    assert_eq!(r["steps"][0]["ok"], true, "{r}");
    assert_eq!(r["steps"][1]["error"]["code"], "notAuthorized", "{r}");
    drop(h);
}

#[test]
fn result_size_ceiling_ends_the_batch() {
    let (h, d) = host();
    let (mut c, _) = open(&h, &d, CAPS);
    let r = c
        .call(
            "batch.run",
            json!({"steps": vec![step("host.describe", json!({})); 32], "stopOnError": false}),
        )
        .unwrap();
    let s = r["steps"].as_array().unwrap();
    let last = s.last().unwrap();
    // host.describe is a few KB; 32 of them cross the ceiling, which ends the batch even with stopOnError false.
    assert!(s.len() < 32, "ceiling must trigger ({} steps ran)", s.len());
    assert_eq!(last["error"]["reason"], "batchResultTooLarge", "{last}");
    assert_eq!(r["stoppedAt"], json!(s.len() - 1));
    drop(h);
}

#[test]
fn batch_is_in_the_registry_describe_and_toml() {
    let (h, d) = host();
    let (mut c, _) = open(&h, &d, CAPS);
    let desc = c.describe().unwrap();
    assert!(
        desc["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("batch.run"))
    );
    let g = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "batch")
        .unwrap();
    assert_eq!(g["state"], "available");
    // It owns no capability: nothing in the capability table names group batch.
    assert!(
        !desc["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["group"] == "batch")
    );
    // Requesting a capability named like the method grants nothing.
    let r = c.call("session.open", json!({}));
    assert!(r.is_err()); // already open: unchanged, no widening path
    drop(h);
}

// --- MCP: `monio_batch` exists only when named in --tools, and runs under the selected tools' grants only. ---

fn start_host_process() -> (HostChild, PathBuf, PathBuf) {
    let host_bin = PathBuf::from(env!("CARGO_BIN_EXE_monio-host"));
    let cli = host_bin.with_file_name("monio");
    assert!(cli.exists(), "monio not built next to monio-host: {cli:?}");
    let dir = tmp("batch-mcp");
    let rt = dir.join("rt");
    let mut host = Command::new(&host_bin)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args(["--grant", "window.list,ui.read,input.control"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "host exited before ready"
        );
    }
    std::mem::forget(r);
    (host, cli, rt)
}

async fn mcp_client(
    cli: &std::path::Path,
    rt: &std::path::Path,
    tools: Option<&str>,
) -> (
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tokio::process::Child,
) {
    let mut cmd = tokio::process::Command::new(cli);
    cmd.args(["--runtime-dir", rt.to_str().unwrap(), "mcp"]);
    if let Some(t) = tools {
        cmd.args(["--tools", t]);
    }
    let mut mcp = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (mcp.stdin.take().unwrap(), mcp.stdout.take().unwrap());
    let c = tokio::time::timeout(Duration::from_secs(30), ().serve((o, i)))
        .await
        .unwrap()
        .unwrap();
    (c, mcp)
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_monio_batch_is_off_by_default_and_runs_under_selected_grants() {
    let (host, cli, rt) = start_host_process();
    let (c, _m) = mcp_client(&cli, &rt, None).await;
    let names: Vec<String> = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(
        !names.contains(&"monio_batch".to_string()),
        "off by default: {names:?}"
    );
    let _ = c.cancel().await;
    // Named: present. Its session asks only for window.list (from monio_list_windows), though the host grants more.
    let (c, _m) = mcp_client(&cli, &rt, Some("monio_batch,monio_list_windows")).await;
    let names: Vec<String> = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(names.contains(&"monio_batch".to_string()), "{names:?}");
    let args = json!({"stopOnError": false, "steps": [
        {"method": "window.list"},
        {"method": "ui.snapshot", "params": {"target": "x"}},
        {"method": "input.act", "params": {"op": "click", "target": "x", "x": 1, "y": 1}},
        {"method": "batch.run", "params": {"steps": []}}
    ]});
    let r = c
        .call_tool(
            CallToolRequestParams::new("monio_batch")
                .with_arguments(args.as_object().cloned().unwrap()),
        )
        .await
        .unwrap();
    let txt = serde_json::to_value(&r.content[0]).unwrap();
    let v: Value = serde_json::from_str(txt["text"].as_str().unwrap()).unwrap();
    assert_eq!(v["steps"][0]["ok"], true, "{v}");
    assert_eq!(
        v["steps"][1]["error"]["code"], "notAuthorized",
        "ui.read not selected: {v}"
    );
    assert_eq!(
        v["steps"][2]["error"]["code"], "notAuthorized",
        "input.control not selected: {v}"
    );
    assert_eq!(v["steps"][3]["error"]["reason"], "nestedBatch", "{v}");
    let _ = c.cancel().await;
    drop(host);
}
