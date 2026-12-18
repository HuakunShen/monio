//! Shared helpers for the S04 refusal tests. Every host here runs SIMULATED providers (`--synthetic`) except the one in
//! `s04_no_prompt_without_grant.rs`, which uses a scripted fake helper. Each test file includes this module with
//! `#[path = "s04_support/mod.rs"] mod support;`.
#![allow(dead_code)]
#[path = "../hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::error::RpcError;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const T: Duration = Duration::from_secs(30);

/// `monio mcp` default build has every default feature; the host tests only compare against it when this is true.
pub const DEFAULT_FEATURES_ON: bool = cfg!(all(
    feature = "audio",
    feature = "window",
    feature = "ui-tree",
    feature = "input-control"
));

/// Fresh scratch dir under `$TMPDIR`. Unique per call: tests run in parallel threads of one process, so the PID alone
/// would let two tests wipe each other's dir. The socket path must stay under 104 bytes, so keep the tag short.
pub fn scratch(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    #[cfg(unix)]
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    #[cfg(not(unix))]
    let base = std::env::temp_dir();
    let d = base.join(format!("s04-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A running `monio-host`, killed and its scratch dir removed on drop.
pub struct Host {
    pub child: HostChild,
    pub rt: PathBuf,
    pub dir: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `monio-host --runtime-dir <dir>/rt <args>` in `dir`, waiting for its `ready` line on stderr.
pub fn start_host_in(dir: &Path, args: &[&str]) -> Host {
    let rt = dir.join("rt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .arg("--runtime-dir")
        .arg(&rt)
        .args(args)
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
    // Keep the stderr pipe open so the host never gets SIGPIPE.
    std::mem::forget(r);
    Host {
        child,
        rt,
        dir: dir.to_path_buf(),
    }
}

pub fn start_host(tag: &str, args: &[&str]) -> Host {
    start_host_in(&scratch(tag), args)
}

/// A new authenticated control connection (one connection = one session).
pub fn client(h: &Host, name: &str) -> Client {
    Client::connect(&h.rt, name).unwrap_or_else(|e| panic!("connect {name}: {e}"))
}

/// The typed refusal of a call. Panics on success or on a transport failure.
pub fn refused(r: Result<Value, ClientError>) -> RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected a typed refusal, got {other:?}"),
    }
}

pub fn all_caps() -> Vec<&'static str> {
    monio_native_core::permissions::CAPABILITIES.to_vec()
}

pub fn csv(v: &[&str]) -> String {
    v.join(",")
}

/// `host.describe` state of one group.
pub fn group_state(d: &Value, id: &str) -> String {
    d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap_or_else(|| panic!("group {id} missing from host.describe"))["state"]
        .as_str()
        .unwrap()
        .to_string()
}

pub fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect()
}

/// The `monio` CLI, built next to `monio-host` by `cargo build --workspace --bins`.
pub fn monio_cli() -> PathBuf {
    let bin_name = if cfg!(windows) { "monio.exe" } else { "monio" };
    let p = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name(bin_name);
    assert!(
        p.exists(),
        "monio not built next to monio-host (run cargo build --workspace --bins): {p:?}"
    );
    p
}

pub type McpClient = rmcp::service::RunningService<rmcp::RoleClient, ()>;

/// `monio --runtime-dir RT mcp <extra>` over stdio, through the official rmcp client. The child is killed on drop.
pub async fn mcp_start(
    cli: &Path,
    rt: &Path,
    extra: &[&str],
) -> (McpClient, tokio::process::Child) {
    use rmcp::ServiceExt;
    let rts = rt.to_str().unwrap().to_string();
    let mut child = tokio::process::Command::new(cli)
        .args(["--runtime-dir", rts.as_str(), "mcp"])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let c = tokio::time::timeout(T, ().serve((o, i)))
        .await
        .expect("mcp handshake timed out")
        .expect("mcp handshake failed");
    (c, child)
}

/// Names of the tools the MCP server lists.
pub async fn mcp_names(cli: &Path, rt: &Path, extra: &[&str]) -> Vec<String> {
    let (c, _child) = mcp_start(cli, rt, extra).await;
    let names = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    let _ = c.cancel().await;
    names
}

/// What one MCP tool call produced: a tool error (or a protocol refusal) or its content items.
#[derive(Debug)]
pub enum Outcome {
    /// The tool error text (or the protocol error) that refused the call.
    Refused(String),
    Data(Vec<Value>),
}

/// Calls on ONE MCP session started with `extra`, in order (a target reference is bound to the session that listed it).
pub async fn mcp_calls(
    cli: &Path,
    rt: &Path,
    extra: &[&str],
    calls: &[(&'static str, Value)],
) -> Vec<Outcome> {
    let (c, _child) = mcp_start(cli, rt, extra).await;
    let mut out = Vec::new();
    for (tool, args) in calls {
        let p = rmcp::model::CallToolRequestParams::new(*tool)
            .with_arguments(args.as_object().cloned().unwrap_or_default());
        let r = tokio::time::timeout(T, c.call_tool(p))
            .await
            .expect("tool call timed out");
        out.push(match r {
            Err(e) => Outcome::Refused(e.to_string()),
            Ok(r) if r.is_error == Some(true) => Outcome::Refused(
                serde_json::to_value(&r.content)
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            ),
            Ok(r) => Outcome::Data(
                r.content
                    .iter()
                    .map(|c| serde_json::to_value(c).unwrap())
                    .collect(),
            ),
        });
    }
    let _ = c.cancel().await;
    out
}

/// Lists targets and then calls `tool` with the first one, both on ONE MCP session (a target reference only
/// resolves in the session that listed it). Returns the outcome of the second call.
pub async fn mcp_target_call(cli: &Path, rt: &Path, extra: &[&str], tool: &'static str) -> Outcome {
    let (c, _child) = mcp_start(cli, rt, extra).await;
    let listed = tokio::time::timeout(
        T,
        c.call_tool(rmcp::model::CallToolRequestParams::new(
            "monio_list_targets",
        )),
    )
    .await
    .expect("list timed out")
    .expect("list_targets is selected");
    let text = serde_json::to_value(&listed.content[0]).unwrap();
    let targets: Value = serde_json::from_str(text["text"].as_str().unwrap()).unwrap();
    let target = targets[0]["target"]
        .as_str()
        .expect("a synthetic target")
        .to_string();
    let p = rmcp::model::CallToolRequestParams::new(tool).with_arguments(
        serde_json::json!({ "target": target })
            .as_object()
            .cloned()
            .unwrap(),
    );
    let r = tokio::time::timeout(T, c.call_tool(p))
        .await
        .expect("tool call timed out");
    let _ = c.cancel().await;
    match r {
        Err(e) => Outcome::Refused(e.to_string()),
        Ok(r) if r.is_error == Some(true) => Outcome::Refused(
            serde_json::to_value(&r.content)
                .map(|v| v.to_string())
                .unwrap_or_default(),
        ),
        Ok(r) => Outcome::Data(
            r.content
                .iter()
                .map(|c| serde_json::to_value(c).unwrap())
                .collect(),
        ),
    }
}

/// One call on a fresh MCP session started with `extra`.
pub async fn mcp_call(
    cli: &Path,
    rt: &Path,
    extra: &[&str],
    tool: &'static str,
    args: Value,
) -> Outcome {
    mcp_calls(cli, rt, extra, &[(tool, args)]).await.remove(0)
}

/// Text of the first content item of a successful call, parsed as JSON.
pub fn first_text_json(o: &Outcome) -> Value {
    match o {
        Outcome::Data(items) => {
            serde_json::from_str(items[0]["text"].as_str().expect("text content")).unwrap()
        }
        Outcome::Refused(e) => panic!("expected data, the call was refused: {e}"),
    }
}
