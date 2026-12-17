//! `monio mcp` (stdio, official rmcp client) bound to host #1: after host #1 dies and host #2 starts on the SAME
//! runtime dir, every tool call is a tool error `stopped` + `hostRestarted` (never data from host #2, never a
//! silent re-bind with the old grants) until the MCP process itself is restarted. REAL processes, SIMULATED provider.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "restart_support/mod.rs"]
mod support;

use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::{Value, json};
use std::process::Stdio;
use support::*;

const T: std::time::Duration = std::time::Duration::from_secs(30);

fn params(name: &'static str) -> CallToolRequestParams {
    CallToolRequestParams::new(name).with_arguments(Default::default())
}

fn cli() -> std::path::PathBuf {
    let c = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    assert!(c.exists(), "monio not built next to monio-host: {c:?}");
    c
}

async fn mcp(
    rt: &std::path::Path,
) -> (
    tokio::process::Child,
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
) {
    let mut p = tokio::process::Command::new(cli())
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (p.stdin.take().unwrap(), p.stdout.take().unwrap());
    let c = tokio::time::timeout(T, ().serve((o, i)))
        .await
        .unwrap()
        .unwrap();
    (p, c)
}

fn text(r: &rmcp::model::CallToolResult) -> String {
    serde_json::to_value(&r.content[0]).unwrap()["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn is_restarted(r: &rmcp::model::CallToolResult) -> bool {
    r.is_error == Some(true)
        && serde_json::from_str::<Value>(&text(r)).ok()
            == Some(json!({"code": "stopped", "reason": "hostRestarted"}))
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_bound_to_a_dead_host_refuses_the_new_host_until_restarted() {
    let base = scratch("mcp");
    let rt = base.join("rt");
    let h1 = spawn_host(&rt, "screen.read", &[]);
    let (mut p, c) = mcp(&rt).await;
    let ok = c.call_tool(params("monio_list_targets")).await.unwrap();
    assert_ne!(ok.is_error, Some(true));
    h1.kill9();
    let h2 = spawn_host(&rt, "screen.read", &[]);
    for tool in ["monio_list_targets", "monio_describe", "monio_list_targets"] {
        let r = c.call_tool(params(tool)).await.unwrap();
        assert!(is_restarted(&r), "{tool}: {r:?}");
        assert!(
            !text(&r).contains("SRC-") && !text(&r).contains("target"),
            "no data"
        );
    }
    let _ = c.cancel().await;
    let _ = p.kill().await;
    // A NEW MCP process (the explicit restart) gets a fresh session on host #2.
    let (mut p2, c2) = mcp(&rt).await;
    let r = c2.call_tool(params("monio_list_targets")).await.unwrap();
    assert_ne!(r.is_error, Some(true), "{r:?}");
    let _ = c2.cancel().await;
    let _ = p2.kill().await;
    drop(h2);
    let _ = std::fs::remove_dir_all(base);
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_with_no_host_is_not_a_restart_but_the_next_host_is() {
    let base = scratch("mcpgap");
    let rt = base.join("rt");
    let h1 = spawn_host(&rt, "screen.read", &[]);
    let (mut p, c) = mcp(&rt).await;
    assert_ne!(
        c.call_tool(params("monio_describe"))
            .await
            .unwrap()
            .is_error,
        Some(true)
    );
    h1.kill9();
    // Host gone, nothing replaced it yet: an error, but not (yet) hostRestarted.
    let r = c.call_tool(params("monio_describe")).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    assert!(!is_restarted(&r), "{r:?}");
    let _h2 = spawn_host(&rt, "screen.read", &[]);
    let r = c.call_tool(params("monio_describe")).await.unwrap();
    assert!(is_restarted(&r), "{r:?}");
    let _ = c.cancel().await;
    let _ = p.kill().await;
    let _ = std::fs::remove_dir_all(base);
}
