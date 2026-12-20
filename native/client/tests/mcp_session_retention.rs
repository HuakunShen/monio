#![cfg(all(unix, feature = "mcp"))]
//! End-to-end synthetic MCP stdio tests for session retention, typed structured errors,
//! natural lease expiration, host restart latching, and clean EOF shutdown.
//! Uses in-process `monio_native_host::start` with `SyntheticProvider` (zero real OS permissions).
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct Work(PathBuf);

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Work {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let d = base.join(format!("m665-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Work(d)
}

fn start_synthetic_host(
    rt: &Path,
    approve: Approve,
    grants: &[&str],
    lease_ms: u64,
) -> RunningHost {
    start(
        HostConfig {
            runtime_dir: rt.to_path_buf(),
            approve,
            granted_capabilities: grants.iter().map(|s| (*s).to_string()).collect(),
            token: None,
            preauth_ms: 0,
            lease_ms,
            session_policy: None,
            target_policy: None,
            require_challenge: true,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(10)),
    )
    .unwrap()
}

struct McpStdio {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpStdio {
    fn spawn(rt: &Path, tools: Option<&str>) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_monio"));
        cmd.args(["--runtime-dir", rt.to_str().unwrap(), "mcp"]);
        if let Some(t) = tools {
            cmd.args(["--tools", t]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut me = Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        };
        let init = me.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "m665-test", "version": "0.1"}
            }),
        );
        assert!(init.get("result").is_some(), "init failed: {init}");
        me.notify("notifications/initialized", json!({}));
        me
    }

    fn send(&mut self, msg: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin already closed");
        let line = serde_json::to_string(msg).unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).unwrap();
            assert!(n > 0, "monio mcp exited unexpectedly waiting for id={id}");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("id") == Some(&json!(id)) {
                return v;
            }
        }
    }

    fn call_tool(&mut self, name: &str, args: Value) -> (bool, Value) {
        let resp = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = resp["result"].clone();
        assert!(res.is_object(), "expected tool result for {name}: {resp}");
        let is_err = res["isError"].as_bool() == Some(true);
        (is_err, res)
    }

    fn first_text_json(res: &Value) -> Value {
        let text = res["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("missing text content: {res}"));
        serde_json::from_str(text)
            .unwrap_or_else(|e| panic!("expected JSON error/result text ({e}): {text}"))
    }

    fn close_stdin_and_wait(mut self, timeout: Duration) -> std::process::ExitStatus {
        drop(self.stdin.take());
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                return st;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("monio mcp did not exit within {timeout:?} after stdin EOF");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for McpStdio {
    fn drop(&mut self) {
        let _ = self.stdin.take();
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn mcp_stdio_retains_session_and_target_refs_across_ordinary_rpc_rejections() {
    let w = scratch("retain");
    let rt = w.0.join("rt");
    // Grant screen.read and ui.read, omit window.manage so monio_manage_window returns notAuthorized/notGranted.
    let mut grants = vec!["screen.read"];
    if cfg!(feature = "ui-tree") {
        grants.push("ui.read");
    }
    if cfg!(feature = "window") {
        grants.push("window.list");
    }
    let _host = start_synthetic_host(&rt, Approve::All, &grants, 0);

    let mut tool_list = vec!["monio_list_targets", "monio_read_frame"];
    if cfg!(feature = "window") {
        tool_list.push("monio_list_windows");
        tool_list.push("monio_manage_window");
    }
    if cfg!(feature = "ui-tree") {
        tool_list.push("monio_get_window_state");
    }
    let mut mcp = McpStdio::spawn(&rt, Some(&tool_list.join(",")));

    // 1. Acquire target ref t0.
    let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
    assert!(!err, "{res}");
    let targets = McpStdio::first_text_json(&res);
    let t0 = targets[0]["target"].as_str().unwrap().to_string();

    // 2. Trigger ordinary RPC rejections on the SAME MCP stdio process.
    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": "nonexistent-target"}));
    assert!(err, "{res}");
    let e = McpStdio::first_text_json(&res);
    assert_eq!(e["tool"], "monio_read_frame");
    assert!(e["code"].is_string(), "{e}");
    assert_eq!(e["retryable"], false);
    assert!(e["message"].is_string(), "{e}");
    assert!(e["details"]["stage"].is_string(), "{e}");

    #[cfg(feature = "ui-tree")]
    {
        let (err, res) = mcp.call_tool(
            "monio_get_window_state",
            json!({"target": "nonexistent-target"}),
        );
        assert!(err, "{res}");
        let e = McpStdio::first_text_json(&res);
        assert_eq!(e["tool"], "monio_get_window_state");
        assert!(e["code"].is_string(), "{e}");
        assert!(e["message"].is_string(), "{e}");
    }

    #[cfg(feature = "window")]
    {
        let (err, res) = mcp.call_tool("monio_manage_window", json!({"op": "focus", "target": t0}));
        assert!(err, "{res}");
        let e = McpStdio::first_text_json(&res);
        assert_eq!(e["tool"], "monio_manage_window");
        assert_eq!(e["code"], "notAuthorized", "{e}");
        assert_eq!(e["nextAction"], "session.open", "{e}");
        assert_eq!(e["retryable"], false);
        assert!(e["message"].is_string(), "{e}");
        assert_eq!(e["details"]["stage"], "window.manage", "{e}");
        assert!(e["details"]["correlationId"].is_string(), "{e}");
    }

    // 3. Original target ref t0 MUST still work on the SAME session (no StaleTarget, no reconnect).
    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t0}));
    assert!(
        !err,
        "original target ref must survive ordinary rejections: {res}"
    );
    assert_eq!(res["content"][0]["type"], "image", "{res}");

    let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
    assert!(!err, "{res}");
    let targets_after = McpStdio::first_text_json(&res);
    assert_eq!(
        targets_after[0]["target"].as_str(),
        Some(t0.as_str()),
        "target ref must remain identical (same session)"
    );

    let st = mcp.close_stdin_and_wait(Duration::from_secs(5));
    assert!(st.success(), "clean EOF exit expected, got {st}");
}

#[cfg(feature = "display")]
#[test]
fn mcp_stdio_display_rejections_retain_session_and_target_refs() {
    let w = scratch("display");
    let rt = w.0.join("rt");
    let _host = start_synthetic_host(
        &rt,
        Approve::All,
        &["screen.read", "screen.display.read"],
        0,
    );
    let mut mcp = McpStdio::spawn(
        &rt,
        Some(
            "monio_list_targets,monio_read_frame,monio_list_displays,monio_screenshot_display,monio_zoom",
        ),
    );

    let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
    assert!(!err, "{res}");
    let t0 = McpStdio::first_text_json(&res)[0]["target"]
        .as_str()
        .unwrap()
        .to_string();

    // Note: monio-native-client's dev-dep on monio-native-host does not enable `display`,
    // so this exercises a real host-side `unsupported`/`notCompiledIn` RPC rejection on the display path.
    let (err, res) = mcp.call_tool(
        "monio_screenshot_display",
        json!({"displayId": "3", "region": {"x": 150, "y": 0, "w": 50, "h": 5}}),
    );
    assert!(err, "{res}");
    let e = McpStdio::first_text_json(&res);
    assert_eq!(e["tool"], "monio_screenshot_display");
    assert_eq!(e["code"], "unsupported", "{e}");
    assert_eq!(e["reason"], "notCompiledIn", "{e}");
    assert_eq!(e["retryable"], false);
    assert!(e["message"].is_string(), "{e}");

    let (err, res) = mcp.call_tool("monio_zoom", json!({"displayId": "1", "x": 10}));
    assert!(err, "{res}");
    let e = McpStdio::first_text_json(&res);
    assert_eq!(e["tool"], "monio_zoom");
    assert_eq!(e["code"], "badRequest", "{e}");
    assert_eq!(e["reason"], "badRegion", "{e}");

    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t0}));
    assert!(!err, "target ref must survive display rejections: {res}");
    assert_eq!(res["content"][0]["type"], "image", "{res}");

    let st = mcp.close_stdin_and_wait(Duration::from_secs(5));
    assert!(st.success(), "clean EOF exit expected, got {st}");
}

#[test]
fn mcp_stdio_clears_session_on_natural_lease_expiry_without_auto_replay() {
    let w = scratch("lease");
    let rt = w.0.join("rt");
    let _host = start_synthetic_host(&rt, Approve::All, &["screen.read"], 200);
    let mut mcp = McpStdio::spawn(&rt, Some("monio_list_targets,monio_read_frame"));

    let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
    assert!(!err, "{res}");
    let t0 = McpStdio::first_text_json(&res)[0]["target"]
        .as_str()
        .unwrap()
        .to_string();

    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t0}));
    assert!(!err, "{res}");

    // Let the session lease expire naturally.
    std::thread::sleep(Duration::from_millis(350));

    // Expired call with old t0 must fail cleanly without auto-replay (host's targets.pick calls
    // hub.resolve before checking !s.writable, so it may report staleTarget or stopped).
    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t0}));
    assert!(err, "expired session must fail cleanly: {res}");
    let e = McpStdio::first_text_json(&res);
    assert_eq!(e["tool"], "monio_read_frame");
    assert!(
        matches!(e["code"].as_str(), Some("stopped" | "staleTarget")),
        "expected stopped or staleTarget after lease expiry, got {e}"
    );
    assert_eq!(e["retryable"], false);

    // If the host returned staleTarget first, listing targets and calling monio_read_frame hits
    // capture.subscribe's !s.writable check -> `stopped`, clearing the cached MCP session.
    if e["code"] == "staleTarget" {
        let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
        assert!(!err, "{res}");
        let t_mid = McpStdio::first_text_json(&res)[0]["target"]
            .as_str()
            .unwrap()
            .to_string();
        let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t_mid}));
        assert!(
            err,
            "expired session subscribe must fail with stopped: {res}"
        );
        let e2 = McpStdio::first_text_json(&res);
        assert_eq!(e2["code"], "stopped", "{e2}");
    }

    // Old target ref t0 MUST still fail cleanly in the fresh session (never reused or replayed).
    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t0}));
    assert!(
        err,
        "old target ref must never work in a new session: {res}"
    );
    let e = McpStdio::first_text_json(&res);
    assert_eq!(e["tool"], "monio_read_frame");
    assert!(
        matches!(e["code"].as_str(), Some("staleTarget" | "stopped")),
        "expected staleTarget or stopped for old ref, got {e}"
    );

    // Re-listing targets gets a fresh target ref from the new session.
    let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
    assert!(!err, "{res}");
    let t_new = McpStdio::first_text_json(&res)[0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(t_new, t0, "new session must issue a distinct target ref");

    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t_new}));
    assert!(!err, "{res}");
    assert_eq!(res["content"][0]["type"], "image", "{res}");

    let st = mcp.close_stdin_and_wait(Duration::from_secs(5));
    assert!(st.success(), "clean EOF exit expected, got {st}");
}

#[test]
fn mcp_stdio_host_disconnect_and_restart_invalidate_connection_and_old_refs() {
    let w = scratch("restart");
    let rt = w.0.join("rt");
    let h1 = start_synthetic_host(&rt, Approve::All, &["screen.read"], 0);
    let mut mcp = McpStdio::spawn(&rt, Some("monio_list_targets,monio_read_frame"));

    let (err, res) = mcp.call_tool("monio_list_targets", json!({}));
    assert!(!err, "{res}");
    let t0 = McpStdio::first_text_json(&res)[0]["target"]
        .as_str()
        .unwrap()
        .to_string();

    // Stop host #1 (no replacement yet).
    h1.shutdown();
    let (err, res) = mcp.call_tool("monio_read_frame", json!({"target": t0}));
    assert!(err, "{res}");
    let e = McpStdio::first_text_json(&res);
    assert_eq!(e["tool"], "monio_read_frame");
    assert_eq!(e["code"], "internal", "{e}");
    assert!(
        matches!(e["reason"].as_str(), Some("transport" | "protocol")),
        "expected transport/protocol disconnect error, got {e}"
    );

    // Start host #2 on the same runtime dir: generation/hostId changed.
    let _h2 = start_synthetic_host(&rt, Approve::All, &["screen.read"], 0);
    for (tool, args) in [
        ("monio_read_frame", json!({"target": t0})),
        ("monio_list_targets", json!({})),
    ] {
        let (err, res) = mcp.call_tool(tool, args);
        assert!(err, "{res}");
        let e = McpStdio::first_text_json(&res);
        assert_eq!(
            e,
            json!({"code": "stopped", "reason": "hostRestarted"}),
            "{tool}: {e}"
        );
    }

    let st = mcp.close_stdin_and_wait(Duration::from_secs(5));
    assert!(st.success(), "clean EOF exit expected, got {st}");
}
