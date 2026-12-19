#![cfg(all(unix, feature = "record"))]
//! MCP record tools (group `record`, slice R8) over a real `monio-host` child (SIMULATED provider, `--record-provider
//! synthetic`) and the `monio` CLI, on stdio and on Streamable HTTP. The tools only forward to the host's `record.*`
//! RPCs. `record.release`, `record.discard` and any path argument stay out of MCP: the embedder owns the files.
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
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const T: Duration = Duration::from_secs(30);
const REC_TOOLS: [&str; 3] = [
    "monio_record_start",
    "monio_record_stop",
    "monio_record_state",
];
/// Flow tests also name `monio_list_targets`: a target id is valid only in the MCP session that listed it.
const FLOW_TOOLS: &str =
    "monio_record_start,monio_record_stop,monio_record_state,monio_list_targets";
const GRANT: &str = "screen.read,screen.record";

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
    let d = base.join(format!("mr-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn monio_cli() -> PathBuf {
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    assert!(cli.exists(), "monio not built next to monio-host: {cli:?}");
    cli
}

/// A running host child with the record group configured (or not, for the indicator-less case).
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

fn host(tag: &str, grant: &str, indicator: bool) -> Host {
    let base = scratch(tag);
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    std::fs::create_dir_all(&rec).unwrap();
    std::fs::set_permissions(&rec, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut args = vec![
        "--runtime-dir".to_string(),
        rt.to_str().unwrap().to_string(),
        "--synthetic".into(),
        "--approve".into(),
        "all".into(),
        "--grant".into(),
        grant.into(),
        "--record-provider".into(),
        "synthetic".into(),
        "--recordings-dir".into(),
        rec.to_str().unwrap().into(),
        "--record-min-free-bytes".into(),
        "1".into(),
    ];
    if indicator {
        args.extend(["--record-indicator".into(), "stderr".into()]);
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(&args)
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
        rec,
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

/// Streamable HTTP on loopback with the printed bearer token (the same path an HTTP MCP client takes).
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

/// One tool call: (is_error, parsed text). Protocol-level refusals panic here; use `refused!` for those.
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

/// The first target id as this MCP session sees it (through `monio_list_targets`).
async fn mcp_target(c: &Mcp) -> String {
    let (err, v) = call!(c, "monio_list_targets", json!({}));
    assert!(!err, "{v}");
    v[0]["target"].as_str().unwrap().to_string()
}

fn sorted_rec_tools() -> Vec<String> {
    let mut v: Vec<String> = REC_TOOLS.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

fn manifest_of(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn tool_list_is_exactly_the_three_named_record_tools() {
    let h = host("list3", GRANT, true);
    let c = stdio_mcp(
        &h,
        Some("monio_record_start,monio_record_stop,monio_record_state"),
    )
    .await;
    assert_eq!(names!(c), sorted_rec_tools());
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn one_named_record_tool_lists_only_that_one() {
    let h = host("list1", GRANT, true);
    let c = stdio_mcp(&h, Some("monio_record_start")).await;
    assert_eq!(names!(c), ["monio_record_start"]);
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn record_tools_are_absent_without_a_selection() {
    let h = host("absent", GRANT, true);
    let c = stdio_mcp(&h, None).await;
    let n = names!(c);
    assert!(!n.is_empty(), "default tools are served");
    for t in REC_TOOLS {
        assert!(
            !n.iter().any(|x| x == t),
            "{t} must be off by default: {n:?}"
        );
    }
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn unnamed_record_tool_is_refused_by_name() {
    let h = host("unnamed", GRANT, true);
    let c = stdio_mcp(&h, Some("monio_record_state")).await;
    assert!(refused!(c, "monio_record_start", json!({"target": "x"})));
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn named_but_ungranted_start_is_a_not_granted_tool_error() {
    let h = host("ungr", "screen.read", true);
    let c = stdio_mcp(&h, Some("monio_record_start,monio_list_targets")).await;
    let t = mcp_target(&c).await;
    let (err, v) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("notAuthorized"), Some("notGranted")),
        "{v}"
    );
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn named_but_ungranted_state_is_a_not_granted_tool_error() {
    let h = host("ungrs", "screen.read", true);
    let c = stdio_mcp(&h, Some("monio_record_state")).await;
    let (err, v) = call!(c, "monio_record_state", json!({}));
    assert!(err, "{v}");
    assert_eq!(v["reason"], "notGranted", "{v}");
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn granted_full_flow_over_stdio_returns_an_id_and_a_finished_recording() {
    let h = host("flow", GRANT, true);
    let c = stdio_mcp(&h, Some(FLOW_TOOLS)).await;
    let t = mcp_target(&c).await;
    let (err, s) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(!err, "{s}");
    let id = s["recordingId"].as_str().unwrap().to_string();
    let (err, st) = call!(c, "monio_record_state", json!({"recordingId": id}));
    assert!(!err, "{st}");
    assert_eq!(
        (st["state"].as_str(), st["recordingId"].as_str()),
        (Some("recording"), Some(id.as_str()))
    );
    let (err, stop) = call!(c, "monio_record_stop", json!({"recordingId": id}));
    assert!(!err, "{stop}");
    assert_eq!(
        (stop["state"].as_str(), stop["reason"].as_str()),
        (Some("done"), Some("requested")),
        "{stop}"
    );
    assert!(
        !stop.to_string().contains(h.rec.to_str().unwrap()),
        "no file path in MCP output: {stop}"
    );
    // The embedder takes the files over; on disk the finished recording has a complete manifest.
    let dir = h.rec.join(format!("{id}.rec"));
    assert!(
        dir.is_dir(),
        "finished recording is in the host's recordings directory"
    );
    assert_eq!(manifest_of(&dir)["complete"], true);
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn granted_full_flow_over_http_with_the_bearer_token() {
    let h = host("http", GRANT, true);
    let c = http_mcp(&h, FLOW_TOOLS).await;
    let t = mcp_target(&c).await;
    let (err, s) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(!err, "{s}");
    let id = s["recordingId"].as_str().unwrap().to_string();
    let (err, stop) = call!(c, "monio_record_stop", json!({"recordingId": id}));
    assert!(!err, "{stop}");
    assert_eq!(stop["state"], "done", "{stop}");
    assert!(h.rec.join(format!("{id}.rec")).is_dir());
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn release_discard_and_export_are_not_tools() {
    let h = host("norel", GRANT, true);
    let c = stdio_mcp(&h, Some(FLOW_TOOLS)).await;
    assert!(refused!(
        c,
        "monio_record_release",
        json!({"recordingId": "x"})
    ));
    assert!(refused!(
        c,
        "monio_record_discard",
        json!({"recordingId": "x"})
    ));
    assert!(refused!(
        c,
        "monio_trajectory_export",
        json!({"trajId": "x"})
    ));
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn path_argument_is_refused_and_no_other_directory_is_used() {
    let h = host("path", GRANT, true);
    let elsewhere = h.base.join("elsewhere");
    let c = stdio_mcp(&h, Some(FLOW_TOOLS)).await;
    let t = mcp_target(&c).await;
    assert!(
        refused!(
            c,
            "monio_record_start",
            json!({"target": t, "outputDir": elsewhere.to_str().unwrap()})
        ),
        "an extra path field is refused"
    );
    assert!(!elsewhere.exists(), "the path was never used");
    // Positive control: the same call without the field starts in the host's own directory.
    let (err, s) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(!err, "{s}");
    let id = s["recordingId"].as_str().unwrap().to_string();
    let _ = call!(c, "monio_record_stop", json!({"recordingId": id}));
    assert!(h.rec.join(format!("{id}.rec")).is_dir());
    assert!(!elsewhere.exists());
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn second_start_is_busy_already_recording() {
    let h = host("busy", GRANT, true);
    let c = stdio_mcp(&h, Some(FLOW_TOOLS)).await;
    let t = mcp_target(&c).await;
    let (err, _) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(!err);
    let (err, v) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("busy"), Some("alreadyRecording")),
        "{v}"
    );
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_recording_is_not_found_and_the_live_one_survives_the_refusal() {
    let h = host("nf", GRANT, true);
    let c = stdio_mcp(&h, Some(FLOW_TOOLS)).await;
    let t = mcp_target(&c).await;
    let (_, s) = call!(c, "monio_record_start", json!({"target": t}));
    let id = s["recordingId"].as_str().unwrap().to_string();
    let (err, v) = call!(c, "monio_record_stop", json!({"recordingId": "nope"}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("notFound"), Some("unknownRecording")),
        "{v}"
    );
    // A refused call must not end the owner's session: the recording is still live.
    let (err, st) = call!(c, "monio_record_state", json!({"recordingId": id}));
    assert!(!err, "{st}");
    assert_eq!(st["state"], "recording", "{st}");
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn state_without_an_id_returns_the_callers_newest_recording() {
    let h = host("newest", GRANT, true);
    let c = stdio_mcp(
        &h,
        Some("monio_record_start,monio_record_state,monio_list_targets"),
    )
    .await;
    let t = mcp_target(&c).await;
    let (_, s) = call!(c, "monio_record_start", json!({"target": t}));
    let id = s["recordingId"].as_str().unwrap().to_string();
    let (err, st) = call!(c, "monio_record_state", json!({}));
    assert!(!err, "{st}");
    assert_eq!(st["recordingId"], id.as_str());
    c.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn group_without_an_indicator_is_not_granted_and_writes_nothing() {
    // No indicator installed: the host does not grant `screen.record` (its deniedReason is indicatorMissing),
    // so the tool answers notGranted, and nothing is captured or written.
    let h = host("noind", GRANT, false);
    let c = stdio_mcp(&h, Some("monio_record_start,monio_list_targets")).await;
    let t = mcp_target(&c).await;
    let (err, v) = call!(c, "monio_record_start", json!({"target": t}));
    assert!(err, "{v}");
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("notAuthorized"), Some("notGranted")),
        "{v}"
    );
    assert!(
        std::fs::read_dir(&h.rec)
            .unwrap()
            .all(|e| e.unwrap().file_name() == "owner.lock"),
        "nothing was written"
    );
    c.cancel().await;
}
