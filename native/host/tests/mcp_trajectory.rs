#![cfg(all(unix, feature = "trajectory"))]
//! MCP trajectory tools (group `trajectory`, slice R8) over a real `monio-host` child (SIMULATED providers, `--synthetic`)
//! and the `monio` CLI, on stdio and on Streamable HTTP. The tools only forward to the host's `trajectory.*` RPCs.
//! `trajectory.export` and `trajectory.discard` are not MCP tools, and no tool takes a path.
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const T: Duration = Duration::from_secs(30);
const TRAJ_TOOLS: [&str; 3] = [
    "monio_trajectory_start",
    "monio_trajectory_stop",
    "monio_trajectory_state",
];
const GRANT: &str = "screen.read,window.list,trajectory.record";

/// An MCP client session plus the process that serves it (killed when the session is dropped).
struct Mcp {
    svc: RunningService<RoleClient, ()>,
    _proc: Box<dyn std::any::Any>,
}

impl std::ops::Deref for Mcp {
    type Target = RunningService<RoleClient, ()>;
    fn deref(&self) -> &Self::Target {
        &self.svc
    }
}

impl Mcp {
    async fn cancel(self) {
        let _ = self.svc.cancel().await;
    }
}

/// Fresh scratch dir under `$TMPDIR` (short: the runtime socket path must stay under 104 bytes).
fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let d = base.join(format!("mt-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn monio_cli() -> PathBuf {
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    assert!(cli.exists(), "monio not built next to monio-host: {cli:?}");
    cli
}

struct Host {
    child: HostChild,
    rt: PathBuf,
    dir: PathBuf,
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
    let (rt, dir) = (base.join("rt"), base.join("traj"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            grant,
            "--trajectory-dir",
            dir.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "host exited before ready"
        );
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
        dir,
        base,
    }
}

async fn stdio_mcp(h: &Host, tools: Option<&str>) -> Mcp {
    let mut cmd = tokio::process::Command::new(monio_cli());
    cmd.args(["--runtime-dir", h.rt.to_str().unwrap(), "mcp"]);
    if let Some(t) = tools {
        cmd.args(["--tools", t]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let svc = tokio::time::timeout(T, ().serve((o, i)))
        .await
        .unwrap()
        .unwrap();
    Mcp {
        svc,
        _proc: Box::new(child),
    }
}

struct KillOnDrop(HostChild);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Streamable HTTP on loopback with the printed bearer token.
async fn http_mcp(h: &Host, tools: &str) -> Mcp {
    let mut child = Command::new(monio_cli())
        .args([
            "--runtime-dir",
            h.rt.to_str().unwrap(),
            "mcp",
            "--tools",
            tools,
            "--http",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut e = BufReader::new(child.stderr.take().unwrap());
    let mut ready = String::new();
    e.read_line(&mut ready).unwrap();
    let url = ready
        .split("url=")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    let token = ready.split("token=").nth(1).unwrap().trim().to_string();
    std::thread::spawn(move || {
        let mut s = String::new();
        while e.read_line(&mut s).unwrap_or(0) > 0 {
            s.clear();
        }
    });
    let cfg = StreamableHttpClientTransportConfig::with_uri(url).auth_header(token);
    let svc = tokio::time::timeout(T, ().serve(StreamableHttpClientTransport::from_config(cfg)))
        .await
        .unwrap()
        .unwrap();
    Mcp {
        svc,
        _proc: Box::new(KillOnDrop(child)),
    }
}

/// One tool call: (is_error, parsed text).
macro_rules! call {
    ($c:expr, $name:expr, $args:expr) => {{
        let r = $c
            .call_tool(
                CallToolRequestParams::new($name)
                    .with_arguments($args.as_object().cloned().unwrap_or_default()),
            )
            .await
            .unwrap();
        let text = serde_json::to_value(&r.content[0]).unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string();
        (
            r.is_error == Some(true),
            serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)),
        )
    }};
}

/// Tool call that may be refused before any tool runs (unknown name, bad arguments): true when refused.
macro_rules! refused {
    ($c:expr, $name:expr, $args:expr) => {{
        match $c
            .call_tool(
                CallToolRequestParams::new($name)
                    .with_arguments($args.as_object().cloned().unwrap_or_default()),
            )
            .await
        {
            Err(_) => true,
            Ok(r) => r.is_error == Some(true),
        }
    }};
}

macro_rules! names {
    ($c:expr) => {{
        let mut v: Vec<String> = $c
            .list_tools(Default::default())
            .await
            .unwrap()
            .tools
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        v.sort();
        v
    }};
}

fn sorted_traj_tools() -> Vec<String> {
    let mut v: Vec<String> = TRAJ_TOOLS.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

#[tokio::test(flavor = "current_thread")]
async fn tool_list_is_exactly_the_three_named_trajectory_tools() {
    let h = host("list3", GRANT);
    let c = stdio_mcp(
        &h,
        Some("monio_trajectory_start,monio_trajectory_stop,monio_trajectory_state"),
    )
    .await;
    assert_eq!(names!(c), sorted_traj_tools());
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn one_named_trajectory_tool_lists_only_that_one() {
    let h = host("list1", GRANT);
    let c = stdio_mcp(&h, Some("monio_trajectory_start")).await;
    assert_eq!(names!(c), ["monio_trajectory_start"]);
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn trajectory_tools_are_absent_without_a_selection() {
    let h = host("absent", GRANT);
    let c = stdio_mcp(&h, None).await;
    let n = names!(c);
    assert!(!n.is_empty(), "default tools are served");
    for t in TRAJ_TOOLS {
        assert!(
            !n.iter().any(|x| x == t),
            "{t} must be off by default: {n:?}"
        );
    }
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn export_and_discard_are_not_tools() {
    let h = host("noexp", GRANT);
    let c = stdio_mcp(
        &h,
        Some("monio_trajectory_start,monio_trajectory_stop,monio_trajectory_state"),
    )
    .await;
    assert!(refused!(
        c,
        "monio_trajectory_export",
        json!({"trajId": "x"})
    ));
    assert!(refused!(
        c,
        "monio_trajectory_discard",
        json!({"trajId": "x"})
    ));
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn named_but_ungranted_start_is_a_not_granted_tool_error() {
    let h = host("ungr", "screen.read");
    let c = stdio_mcp(&h, Some("monio_trajectory_start")).await;
    let (err, v) = call!(c, "monio_trajectory_start", json!({}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("notAuthorized"), Some("notGranted")),
        "{v}"
    );
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn granted_flow_over_stdio_records_a_turn_and_keeps_a_complete_folder() {
    let h = host("flow", GRANT);
    let c = stdio_mcp(
        &h,
        Some("monio_trajectory_start,monio_trajectory_stop,monio_trajectory_state,monio_list_windows"),
    )
    .await;
    let (err, s) = call!(c, "monio_trajectory_start", json!({}));
    assert!(!err, "{s}");
    let id = s["trajId"].as_str().unwrap().to_string();
    // The owner's own MCP call is a turn of its trajectory.
    let (err, _) = call!(c, "monio_list_windows", json!({}));
    assert!(!err);
    let (err, st) = call!(c, "monio_trajectory_state", json!({"trajId": id}));
    assert!(!err, "{st}");
    assert_eq!(st["trajectory"]["turns"], 1, "{st}");
    let (err, stop) = call!(c, "monio_trajectory_stop", json!({"trajId": id}));
    assert!(!err, "{stop}");
    assert_ne!(stop["state"], "active", "{stop}");
    assert!(
        !stop.to_string().contains(h.dir.to_str().unwrap()),
        "no folder path in MCP output: {stop}"
    );
    let folder = h.dir.join(format!("{id}.partial"));
    let m: Value =
        serde_json::from_slice(&std::fs::read(folder.join("trajectory.json")).unwrap()).unwrap();
    assert_eq!(m["complete"], true, "{m}");
    assert!(
        folder.join("turn-0001/action.json").is_file(),
        "turn 1 is written"
    );
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn granted_flow_over_http_with_the_bearer_token() {
    let h = host("http", GRANT);
    let c = http_mcp(
        &h,
        "monio_trajectory_start,monio_trajectory_stop,monio_trajectory_state",
    )
    .await;
    assert_eq!(names!(c), sorted_traj_tools());
    let (err, s) = call!(c, "monio_trajectory_start", json!({}));
    assert!(!err, "{s}");
    let id = s["trajId"].as_str().unwrap().to_string();
    let (err, stop) = call!(c, "monio_trajectory_stop", json!({"trajId": id}));
    assert!(!err, "{stop}");
    assert!(h.dir.join(format!("{id}.partial")).is_dir());
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn second_start_is_busy_already_active() {
    let h = host("busy", GRANT);
    let c = stdio_mcp(&h, Some("monio_trajectory_start")).await;
    let (err, _) = call!(c, "monio_trajectory_start", json!({}));
    assert!(!err);
    let (err, v) = call!(c, "monio_trajectory_start", json!({}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("busy"), Some("alreadyActive")),
        "{v}"
    );
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_trajectory_is_not_found_and_the_live_one_survives_the_refusal() {
    let h = host("nf", GRANT);
    let c = stdio_mcp(
        &h,
        Some("monio_trajectory_start,monio_trajectory_stop,monio_trajectory_state"),
    )
    .await;
    let (_, s) = call!(c, "monio_trajectory_start", json!({}));
    let id = s["trajId"].as_str().unwrap().to_string();
    let (err, v) = call!(c, "monio_trajectory_stop", json!({"trajId": "nope"}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("notFound"), Some("unknownTrajectory")),
        "{v}"
    );
    // A refused call must not end the owner's session: the trajectory is still active.
    let (err, st) = call!(c, "monio_trajectory_state", json!({"trajId": id}));
    assert!(!err, "{st}");
    assert_eq!(st["trajectory"]["state"], "active", "{st}");
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn path_argument_is_refused_and_no_other_directory_is_used() {
    let h = host("path", GRANT);
    let elsewhere = h.base.join("elsewhere");
    let c = stdio_mcp(&h, Some("monio_trajectory_start")).await;
    assert!(
        refused!(
            c,
            "monio_trajectory_start",
            json!({"dir": elsewhere.to_str().unwrap()})
        ),
        "an extra path field is refused"
    );
    assert!(!elsewhere.exists(), "the path was never used");
    let (err, s) = call!(c, "monio_trajectory_start", json!({}));
    assert!(!err, "{s}");
    assert!(
        h.dir
            .join(format!("{}.partial", s["trajId"].as_str().unwrap()))
            .is_dir(),
        "the host's own directory is used"
    );
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn state_without_an_id_is_null_when_no_trajectory_is_active() {
    let h = host("none", GRANT);
    let c = stdio_mcp(&h, Some("monio_trajectory_state")).await;
    let (err, v) = call!(c, "monio_trajectory_state", json!({}));
    assert!(!err, "{v}");
    assert!(v["trajectory"].is_null(), "{v}");
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn state_without_an_id_returns_the_callers_active_trajectory() {
    let h = host("newest", GRANT);
    let c = stdio_mcp(&h, Some("monio_trajectory_start,monio_trajectory_state")).await;
    let (_, s) = call!(c, "monio_trajectory_start", json!({}));
    let id = s["trajId"].as_str().unwrap().to_string();
    let (err, v) = call!(c, "monio_trajectory_state", json!({}));
    assert!(!err, "{v}");
    assert_eq!(v["trajectory"]["trajId"], id.as_str(), "{v}");
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn trajectory_without_a_host_folder_is_not_granted_and_writes_nothing() {
    // A host with the group compiled in but no folder named: the session is not granted `trajectory.record`
    // (its deniedReason is storageUnavailable), so the tool answers notGranted and nothing is written.
    let base = scratch("nodir");
    let rt = base.join("rt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            GRANT,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0);
    }
    let h = Host {
        child,
        rt,
        dir: base.join("none"),
        base,
    };
    let c = stdio_mcp(&h, Some("monio_trajectory_start")).await;
    let (err, v) = call!(c, "monio_trajectory_start", json!({}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("notAuthorized"), Some("notGranted")),
        "{v}"
    );
    assert!(
        std::fs::read_dir(&h.base)
            .unwrap()
            .all(|e| e.unwrap().file_name() != "none"),
        "no folder was created"
    );
    c.cancel().await;
}
