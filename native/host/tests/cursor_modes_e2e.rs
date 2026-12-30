#![cfg(all(unix, feature = "record", feature = "input-control"))]
//! The agent demo workflow end to end, SIMULATED desktop: a `monio-host --synthetic` child (synthetic windows A at
//! 80,100, fixture trees, `SyntheticInput`) with the REAL Swift `monio-record-helper` (its SYNTHETIC source: frames
//! made in the helper, a fixed 320x180 capture rect at 0,0, no capture API, no permission), driven by `monio mcp`.
//! Needs the Swift product: `MONIO_RECORD_HELPER=/abs/path/monio-record-helper` (or `swift/.build/debug`). Run with
//! `--features record,monio-native-client/record`. Nothing moves a real pointer or records the screen.
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

fn helper_path() -> PathBuf {
    if let Ok(p) = std::env::var("MONIO_RECORD_HELPER") {
        return PathBuf::from(p);
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let p = here.join("../../swift/.build/debug/monio-record-helper");
    assert!(
        p.is_file(),
        "monio-record-helper not found: set MONIO_RECORD_HELPER"
    );
    p
}

fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let d = base.join(format!("cm-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Host {
    child: HostChild,
    rt: PathBuf,
    rec: PathBuf,
    base: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn host(tag: &str, grant: &str) -> Host {
    let base = scratch(tag);
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    std::fs::create_dir_all(&rec).unwrap();
    std::fs::set_permissions(&rec, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", "all", "--grant", grant])
        .args(["--record-helper", helper_path().to_str().unwrap()])
        .args(["--recordings-dir", rec.to_str().unwrap()])
        .args([
            "--record-indicator",
            "stderr",
            "--record-min-free-bytes",
            "1",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0, "host exited early");
    }
    std::thread::spawn(move || {
        let mut s = String::new();
        while r.read_line(&mut s).unwrap_or(0) > 0 {
            s.clear();
        }
    });
    Host {
        child,
        rt,
        rec,
        base,
    }
}

type Mcp = (
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tokio::process::Child,
);

async fn mcp(h: &Host, extra: &[&str]) -> Mcp {
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    let mut m = tokio::process::Command::new(cli)
        .args(["--runtime-dir", h.rt.to_str().unwrap(), "mcp"])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let c = ().serve((m.stdout.take().unwrap(), m.stdin.take().unwrap())).await.unwrap();
    (c, m)
}

/// Calls a tool; Ok(JSON) on success, Err(JSON) for a tool error (the typed `{tool, code, reason}`).
async fn call(m: &Mcp, name: &'static str, args: Value) -> Result<Value, Value> {
    let r =
        m.0.call_tool(
            CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap()),
        )
        .await
        .unwrap();
    let text = serde_json::to_value(&r.content[0]).unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    if r.is_error == Some(true) {
        Err(v)
    } else {
        Ok(v)
    }
}

const TOOLS: &str = "monio_list_targets,monio_record_start,monio_record_stop,monio_click,monio_drag,monio_move,monio_type_text";

#[tokio::test(flavor = "current_thread")]
async fn agent_demo_recording_with_a_virtual_cursor_simulated() {
    let h = host("virt", "screen.read,screen.record,ui.read,input.control");
    let m = mcp(&h, &["--tools", TOOLS]).await;
    let targets = call(&m, "monio_list_targets", json!({})).await.unwrap();
    let a = targets[0]["target"].as_str().unwrap().to_string();
    // A sampled recording is the old behaviour; virtual needs cursor separate (typed refusal).
    let e = call(
        &m,
        "monio_record_start",
        json!({"target": a, "pointer": "virtual"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (e["code"].as_str(), e["reason"].as_str()),
        (
            Some("badRequest"),
            Some("virtualPointerNeedsSeparateCursor")
        ),
        "{e}"
    );
    let r = call(
        &m,
        "monio_record_start",
        json!({"target": a, "cursor": "separate", "pointer": "virtual"}),
    )
    .await
    .unwrap();
    assert_eq!(r["pointer"], "virtual", "{r}");
    let id = r["recordingId"].as_str().unwrap().to_string();
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    // Window A is at (80, 100): these land at global (90, 120), (180, 150) and drag (85, 105) -> (140, 140).
    let c = call(&m, "monio_click", json!({"target": a, "x": 10, "y": 20}))
        .await
        .unwrap();
    assert_eq!(
        (c["cursorMode"].as_str(), c["track"].as_str()),
        (Some("virtual"), Some("written")),
        "{c}"
    );
    let mv = call(&m, "monio_move", json!({"target": a, "x": 100, "y": 50}))
        .await
        .unwrap();
    assert_eq!(mv["delivery"]["mode"], "virtual", "{mv}");
    assert_eq!(mv["track"], "written", "{mv}");
    let d = call(
        &m,
        "monio_drag",
        json!({"target": a, "x": 5, "y": 5, "toX": 60, "toY": 40}),
    )
    .await
    .unwrap();
    assert_eq!(d["track"], "written", "{d}");
    // Typing is delivered but never written into the track.
    let t = call(&m, "monio_type_text", json!({"target": a, "text": "hello"}))
        .await
        .unwrap();
    assert!(t.get("track").is_none(), "{t}");
    // Foreground was not allowed for this MCP server (and is disabled in release builds): typed refusal, nothing moved.
    let e = call(
        &m,
        "monio_move",
        json!({"target": a, "x": 5, "y": 5, "cursorMode": "foreground"}),
    )
    .await
    .unwrap_err();
    let (expected_code, expected_reason) = if cfg!(debug_assertions) {
        ("notAuthorized", "notGranted")
    } else {
        ("unsupported", "foregroundModeUnsupported")
    };
    assert_eq!(
        (e["tool"].as_str(), e["code"].as_str(), e["reason"].as_str()),
        (
            Some("monio_move"),
            Some(expected_code),
            Some(expected_reason)
        ),
        "{e}"
    );
    // The refusal kept the session: the recording is still ours and stops cleanly.
    let s = call(&m, "monio_record_stop", json!({"recordingId": id}))
        .await
        .unwrap();
    assert_eq!(s["state"], "done", "{s}");

    let dir = h.rec.join(format!("{id}.rec"));
    let sidecar = monio_record_manifest::PointerTrackSidecar::from_json_slice(
        &std::fs::read(dir.join("pointer.json")).unwrap(),
    )
    .unwrap();
    assert!(sidecar.problems().is_empty(), "{:?}", sidecar.problems());
    let clicks = sidecar.clicks.clone().unwrap_or_default();
    assert_eq!(clicks.len(), 1, "one click; the drag is not a click");
    assert_eq!((clicks[0].x, clicks[0].y), (90.0 / 320.0, 120.0 / 180.0));
    let s = &sidecar.samples;
    assert!(s.len() > 30, "eased paths, not jumps: {} samples", s.len());
    let ev = |e: &str| s.iter().filter(|x| x.event.as_str() == e).count();
    assert_eq!((ev("down"), ev("up")), (2, 2), "click and drag");
    assert!(ev("drag") > 5);
    let last_up = s.iter().rev().find(|x| x.event.as_str() == "up").unwrap();
    assert_eq!((last_up.x, last_up.y), (140.0 / 320.0, 140.0 / 180.0));
    let _ = m.0.cancel().await;

    if cfg!(debug_assertions) {
        // --allow-foreground asks for the capability, but this host's operator did not grant it: still refused.
        let m = mcp(&h, &["--tools", TOOLS, "--allow-foreground"]).await;
        let targets = call(&m, "monio_list_targets", json!({})).await.unwrap();
        let e = call(
            &m,
            "monio_click",
            json!({"target": targets[0]["target"], "x": 5, "y": 5, "cursorMode": "foreground"}),
        )
        .await
        .unwrap_err();
        assert_eq!(e["reason"], "notGranted", "{e}");
        let _ = m.0.cancel().await;
    } else {
        // Release builds refuse --allow-foreground up front with exit code 2.
        let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
        let out = Command::new(cli)
            .args(["--runtime-dir", h.rt.to_str().unwrap(), "mcp"])
            .args(["--tools", TOOLS, "--allow-foreground"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("disabled in release builds"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[cfg(debug_assertions)]
#[tokio::test(flavor = "current_thread")]
async fn foreground_mode_over_mcp_needs_both_grants_simulated() {
    let h = host(
        "fg",
        "screen.read,ui.read,input.control,input.control.foreground",
    );
    // Granted by the host, but this MCP server was not started with --allow-foreground.
    let m = mcp(&h, &["--tools", "monio_list_targets,monio_move"]).await;
    let a = call(&m, "monio_list_targets", json!({})).await.unwrap()[0]["target"].clone();
    let e = call(
        &m,
        "monio_move",
        json!({"target": a, "x": 5, "y": 5, "cursorMode": "foreground"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e["reason"], "notGranted", "{e}");
    // Background move is refused with its own reason.
    let e = call(&m, "monio_move", json!({"target": a, "x": 5, "y": 5}))
        .await
        .unwrap_err();
    assert_eq!(e["reason"], "moveNeedsCursorMode", "{e}");
    let _ = m.0.cancel().await;
    // Both: foreground mode runs (SIMULATED provider).
    let m = mcp(
        &h,
        &[
            "--tools",
            "monio_list_targets,monio_move",
            "--allow-foreground",
        ],
    )
    .await;
    let a = call(&m, "monio_list_targets", json!({})).await.unwrap()[0]["target"].clone();
    let v = call(
        &m,
        "monio_move",
        json!({"target": a, "x": 5, "y": 5, "cursorMode": "foreground"}),
    )
    .await
    .unwrap();
    assert_eq!(
        v["delivery"],
        json!({"mode": "foreground", "effect": "unverifiable"}),
        "{v}"
    );
    let _ = m.0.cancel().await;
    // --allow-foreground without an input tool is a launch error.
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    let out = Command::new(cli)
        .args(["--runtime-dir", h.rt.to_str().unwrap(), "mcp"])
        .args(["--tools", "monio_list_targets", "--allow-foreground"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("allow-foreground"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
