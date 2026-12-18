//! Native MCP server (`monio mcp`, built on the official rmcp SDK) against a synthetic host (SIMULATED provider).
//! Happy paths are driven by the official rmcp *client*; rejections before the SDK (token, Origin, Host) use raw TCP.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use rmcp::{ServiceExt, model::CallToolRequestParams};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

fn start_host() -> (HostChild, std::path::PathBuf, std::path::PathBuf) {
    let host_bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host"));
    let cli = host_bin.with_file_name("monio");
    assert!(cli.exists(), "monio not built next to monio-host: {cli:?}");
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("mcp-{}-{}", std::process::id(), rand_suffix()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rt = dir.join("rt");
    let mut host = Command::new(&host_bin)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            "screen.read",
        ])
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
/// Unique per call. SystemTime on macOS has microsecond resolution, so a clock-only suffix let parallel tests
/// share (and wipe) one runtime dir.
fn rand_suffix() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_micros();
    format!("{t}-{n}")
}

const T: std::time::Duration = std::time::Duration::from_secs(30);

fn params(name: &'static str, args: Value) -> CallToolRequestParams {
    CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap_or_default())
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_stdio_lists_reads_and_refuses() {
    let (mut host, cli, rt) = start_host();
    let mut mcp = tokio::process::Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (mcp.stdin.take().unwrap(), mcp.stdout.take().unwrap());
    let c = tokio::time::timeout(T, ().serve((o, i)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        c.peer_info()
            .and_then(|i| i.server_info.as_ref().map(|s| s.name.clone())),
        Some("monio-mcp".to_string())
    );
    let names: Vec<String> = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(
        names,
        [
            "monio_describe",
            "monio_get_window_state",
            "monio_list_targets",
            "monio_list_windows",
            "monio_read_frame"
        ],
        "no write/camera/mic/OBS tools exist (default build: groups core, screen, window, ui-tree)"
    );
    let t = c
        .call_tool(params("monio_list_targets", json!({})))
        .await
        .unwrap();
    let t = serde_json::to_value(&t.content[0]).unwrap();
    let targets: Vec<Value> = serde_json::from_str(t["text"].as_str().unwrap()).unwrap();
    assert_eq!(targets.len(), 3);
    let r = c
        .call_tool(params(
            "monio_read_frame",
            json!({"target": targets[0]["target"]}),
        ))
        .await
        .unwrap();
    let img = serde_json::to_value(&r.content[0]).unwrap();
    assert_eq!(img["type"], "image");
    let bytes = monio_native_core::protocol::unb64(img["data"].as_str().unwrap()).unwrap();
    assert!(
        String::from_utf8_lossy(&bytes).contains("SRC-"),
        "frame carries a synthetic marker"
    );
    let bad = c
        .call_tool(params("monio_read_frame", json!({"target": "nope"})))
        .await
        .unwrap();
    assert_eq!(bad.is_error, Some(true), "unknown target is a tool error");
    assert!(
        c.call_tool(params("type_text", json!({}))).await.is_err(),
        "unknown tool is refused"
    );
    let _ = c.cancel().await;
    let _ = mcp.kill().await;
    let _ = host.kill();
    let _ = host.wait();
}

fn http(port: u16, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let code = resp.split(' ').nth(1).unwrap().parse().unwrap();
    (
        code,
        resp.split("\r\n\r\n").nth(1).unwrap_or("").to_string(),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_http_needs_token_and_refuses_browsers() {
    let (mut host, cli, rt) = start_host();
    let mut mcp = Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp", "--http"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut e = BufReader::new(mcp.stderr.take().unwrap());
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
    let port: u16 = url
        .rsplit(':')
        .next()
        .unwrap()
        .trim_end_matches("/mcp")
        .parse()
        .unwrap();
    let hostv = format!("127.0.0.1:{port}");
    let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string();
    let bearer = format!("Bearer {token}");
    let json_hdr = ("Content-Type", "application/json");
    let accept = ("Accept", "application/json, text/event-stream");
    assert_eq!(
        http(port, &[("Host", &hostv), json_hdr, accept], &call).0,
        401,
        "no token"
    );
    assert_eq!(
        http(
            port,
            &[
                ("Host", &hostv),
                json_hdr,
                accept,
                ("Authorization", "Bearer wrong")
            ],
            &call
        )
        .0,
        401,
        "wrong token"
    );
    let origin = http(
        port,
        &[
            ("Host", &hostv),
            json_hdr,
            accept,
            ("Authorization", &bearer),
            ("Origin", "https://evil.example"),
        ],
        &call,
    )
    .0;
    assert_eq!(origin, 403, "browser origin");
    let badhost = http(
        port,
        &[
            ("Host", "evil.example"),
            json_hdr,
            accept,
            ("Authorization", &bearer),
        ],
        &call,
    )
    .0;
    assert_eq!(badhost, 403, "bad host");
    // The official client over Streamable HTTP with the token.
    use rmcp::transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    };
    let cfg = StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token.clone());
    let c = tokio::time::timeout(T, ().serve(StreamableHttpClientTransport::from_config(cfg)))
        .await
        .unwrap()
        .unwrap();
    let names: Vec<String> = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(
        names,
        [
            "monio_describe",
            "monio_get_window_state",
            "monio_list_targets",
            "monio_list_windows",
            "monio_read_frame"
        ]
    );
    let t = c
        .call_tool(params("monio_list_targets", json!({})))
        .await
        .unwrap();
    let t = serde_json::to_value(&t.content[0]).unwrap();
    let targets: Vec<Value> = serde_json::from_str(t["text"].as_str().unwrap()).unwrap();
    assert_eq!(targets.len(), 3);
    let _ = c.cancel().await;
    let _ = mcp.kill();
    let _ = mcp.wait();
    let _ = host.kill();
    let _ = host.wait();
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_tool_selection_narrows_and_rejects_typos() {
    let (mut host, cli, rt) = start_host();
    // A typo must fail at startup, not silently expose or hide a tool.
    let bad = Command::new(&cli)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "mcp",
            "--tools",
            "monio_list_target",
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown tool"));
    let mut mcp = tokio::process::Command::new(&cli)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "mcp",
            "--tools",
            "monio_list_targets",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (mcp.stdin.take().unwrap(), mcp.stdout.take().unwrap());
    let c = tokio::time::timeout(T, ().serve((o, i)))
        .await
        .unwrap()
        .unwrap();
    let names: Vec<String> = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert_eq!(
        names,
        ["monio_list_targets"],
        "only the selected tool is listed"
    );
    assert!(
        c.call_tool(params("monio_read_frame", json!({"target": "x"})))
            .await
            .is_err(),
        "an unselected tool is refused by name"
    );
    let _ = c.cancel().await;
    let _ = mcp.kill().await;
    let _ = host.kill();
    let _ = host.wait();
}
