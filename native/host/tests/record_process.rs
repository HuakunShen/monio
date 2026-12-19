#![cfg(all(unix, feature = "record"))]
//! Group `record` with the real `monio-host` binary (SIMULATED provider via `--record-provider synthetic`):
//! SIGKILL mid-recording leaves a `.partial` that the next host lists as recoverable and never deletes; no flag starts
//! a recording; bad record flags are refused; MCP lists the record tools only when named. The REAL recorder helper
//! is NOT RUN (slice R4).
#[path = "record_support/mod.rs"]
mod support;

#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::Client;
use monio_native_core::error::ErrorCode;
use rmcp::ServiceExt;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{ChildStderr, Command, Stdio};
use support::*;

fn spawn(rt: &Path, rec: &Path, grant: &str) -> (HostChild, BufReader<ChildStderr>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args(["--grant", grant, "--record-provider", "synthetic"])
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
    wait_line(&mut r, "ready");
    (child, r)
}

fn wait_line(r: &mut BufReader<ChildStderr>, want: &str) {
    let mut line = String::new();
    while !line.contains(want) {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "host exited before `{want}`"
        );
    }
}

#[test]
fn sigkill_mid_recording_leaves_a_partial_the_next_host_lists_and_keeps() {
    let base = scratch("kill");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut h1, mut err1) = spawn(&rt, &rec, "screen.read,screen.record");
    // No flag starts anything: a configured host with no RPC has recorded nothing.
    let names: Vec<String> = std::fs::read_dir(&rec)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into())
        .collect();
    assert_eq!(
        names,
        ["owner.lock"],
        "only the directory lock exists before record.start"
    );
    let mut c = Client::connect(&rt, "kill").unwrap();
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    wait_line(&mut err1, "record-indicator Start");
    let partial = rec.join(format!("{id}.partial"));
    assert!(partial.is_dir());
    h1.kill().unwrap(); // SIGKILL
    h1.wait().unwrap();
    drop(c);
    assert!(partial.is_dir(), "kill -9 leaves the partial");
    assert!(
        entries(&rec, "rec").is_empty(),
        "never a .rec without a finalize"
    );
    assert_eq!(raw_manifest(&partial)["complete"], false);

    let (mut h2, _err2) = spawn(&rt, &rec, "screen.read,screen.record");
    let mut c = Client::connect(&rt, "next").unwrap();
    ready(&mut c);
    let l = c.call("record.list", json!({})).unwrap();
    let left = l["recoverable"].as_array().unwrap();
    assert_eq!(left.len(), 1, "{l}");
    assert_eq!(
        (left[0]["recordingId"].as_str(), left[0]["kind"].as_str()),
        (Some(id.as_str()), Some("recoverable"))
    );
    assert_eq!(left[0]["complete"], false);
    let e = rpc_err(c.call(
        "record.release",
        json!({"recordingId": id, "adoptPartial": true}),
    ));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Unsupported, Some("notSupported"))
    );
    // The id was minted by host #1: host #2 refuses it typed (`stopped` + `hostRestarted`, goal item C), never
    // acts on it and never answers a bare notFound for it.
    for m in ["record.release", "record.discard", "record.stop"] {
        let e = rpc_err(c.call(m, json!({"recordingId": id})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::Stopped, Some("hostRestarted")),
            "{m}"
        );
    }
    drop(c);
    h2.kill().unwrap();
    h2.wait().unwrap();
    assert!(
        partial.join("manifest.json").is_file(),
        "listing never deletes or renames"
    );
    assert!(entries(&rec, "rec").is_empty());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn configured_binary_reports_available_and_simulated() {
    let base = scratch("cfg");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut h, _e) = spawn(&rt, &rec, "screen.record");
    let mut c = Client::connect(&rt, "cfg").unwrap();
    let d = c.describe().unwrap();
    let g = group(&d, "record");
    assert_eq!(
        (
            g["state"].as_str(),
            g["provider"].as_str(),
            g["simulated"].as_bool()
        ),
        (Some("available"), Some("synthetic"), Some(true)),
        "{g}"
    );
    assert!(
        d["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("record.discard"))
    );
    drop(c);
    let _ = h.kill();
    let _ = h.wait();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn bad_record_flags_exit_2() {
    let base = scratch("flags");
    let rt = base.join("rt");
    for args in [
        &["--record-max-seconds", "0"][..],
        &["--record-max-bytes", "-1"],
        &["--recordings-dir", "relative/dir"],
        &["--record-provider", "helper"],
        &["--record-indicator", "dot"],
        &["--recordings-dir"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn binary_without_indicator_flag_is_indicator_missing() {
    let base = scratch("noind");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--grant",
            "screen.record",
        ])
        .args([
            "--record-provider",
            "synthetic",
            "--recordings-dir",
            rec.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    wait_line(&mut r, "ready");
    let mut c = Client::connect(&rt, "noind").unwrap();
    assert_eq!(
        open(&mut c, &["screen.record"])["deniedReasons"]["screen.record"],
        "indicatorMissing"
    );
    drop(c);
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(base);
}

async fn mcp_tools(rt: &Path, tools: Option<&str>) -> Vec<String> {
    let cli = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    let mut cmd = tokio::process::Command::new(&cli);
    cmd.args(["--runtime-dir", rt.to_str().unwrap(), "mcp"]);
    if let Some(t) = tools {
        cmd.args(["--tools", t]);
    }
    let mut mcp = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (mcp.stdin.take().unwrap(), mcp.stdout.take().unwrap());
    let c = match tokio::time::timeout(std::time::Duration::from_secs(30), ().serve((o, i)))
        .await
        .unwrap()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = mcp.kill().await;
            let mut s = String::new();
            use tokio::io::AsyncReadExt;
            let _ = mcp.stderr.take().unwrap().read_to_string(&mut s).await;
            panic!(
                "monio mcp did not start ({e}): {s}\nThe `monio` CLI must be built with the record tools: \
                    cargo build -p monio-native-client --features record --bin monio"
            );
        }
    };
    let names = c
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    let _ = c.cancel().await;
    let _ = mcp.kill().await;
    names
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_record_tools_are_absent_unless_named() {
    let base = scratch("mcp");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut h, _e) = spawn(&rt, &rec, "screen.read,screen.record");
    let rec_tools = [
        "monio_record_start",
        "monio_record_state",
        "monio_record_stop",
    ];
    let default = mcp_tools(&rt, None).await;
    assert!(!default.is_empty(), "default tool list is served");
    for t in rec_tools {
        assert!(
            !default.iter().any(|n| n == t),
            "{t} must be off by default: {default:?}"
        );
    }
    let mut named = mcp_tools(
        &rt,
        Some("monio_record_start,monio_record_state,monio_record_stop"),
    )
    .await;
    named.sort();
    assert_eq!(
        named, rec_tools,
        "named record tools are listed (and only them)"
    );
    let _ = h.kill();
    let _ = h.wait();
    let _ = std::fs::remove_dir_all(base);
}
