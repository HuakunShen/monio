#![cfg(all(
    unix,
    feature = "trajectory",
    feature = "input-control",
    feature = "window"
))]
//! Group `trajectory` with the real `monio-host` binary (SIMULATED providers via `--synthetic`): SIGKILL leaves a
//! `.partial` the next host lists as recoverable and never deletes, renames or exports; no flag starts a trajectory;
//! bad flags exit 2; the MCP trajectory tools are absent unless named.
#[path = "trajectory_support/mod.rs"]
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
use std::process::{Command, Stdio};
use support::*;

const CAPS: &str =
    "metadata.list,target.select,screen.read,window.list,trajectory.record,artifact.export";

fn spawn(rt: &Path, dir: &Path, extra: &[&str]) -> HostChild {
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args(["--grant", CAPS, "--trajectory-dir", dir.to_str().unwrap()])
        .args(extra)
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
    child
}

fn session(rt: &Path, name: &str) -> Client {
    let mut c = Client::connect(rt, name).unwrap();
    let caps: Vec<&str> = CAPS.split(',').collect();
    let r = c.call("session.open", json!({"request": caps})).unwrap();
    assert!(
        r["granted"]
            .as_array()
            .unwrap()
            .contains(&json!("trajectory.record")),
        "{r}"
    );
    c
}

#[test]
fn sigkill_leaves_a_partial_the_next_host_lists_and_keeps() {
    let base = scratch("kill");
    let (rt, dir) = (base.join("rt"), base.join("traj"));
    private_dir(&dir);
    let mut h1 = spawn(&rt, &dir, &["--trajectory-export", "allow"]);
    // No flag starts anything: a fully configured host with no RPC has written nothing but its lock.
    assert_eq!(names(&dir), ["owner.lock"]);
    let mut c = session(&rt, "kill");
    let id = c.call("trajectory.start", json!({})).unwrap()["trajId"]
        .as_str()
        .unwrap()
        .to_string();
    c.call("window.list", json!({})).unwrap();
    assert_eq!(
        c.call("trajectory.state", json!({"trajId": id})).unwrap()["trajectory"]["turns"],
        1
    );
    let partial = dir.join(format!("{id}.partial"));
    h1.kill().unwrap(); // SIGKILL: no cleanup runs
    h1.wait().unwrap();
    drop(c);
    assert!(
        partial.join("turn-0001/action.json").is_file(),
        "kill -9 leaves the partial"
    );
    let m = manifest(&partial);
    assert!(!m.complete);

    let mut h2 = spawn(&rt, &dir, &["--trajectory-export", "allow"]);
    let mut c = session(&rt, "next");
    let s = c.call("trajectory.state", json!({})).unwrap();
    let left = s["recoverable"].as_array().unwrap();
    assert_eq!(left.len(), 1, "{s}");
    assert_eq!(
        (left[0]["trajId"].as_str(), left[0]["complete"].as_bool()),
        (Some(id.as_str()), Some(false))
    );
    assert_eq!(s["adoptPartial"], "notSupported");
    let e = support::rpc_err(c.call(
        "trajectory.export",
        json!({"trajId": id, "adoptPartial": true}),
    ));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Unsupported, Some("notSupported"))
    );
    for m in [
        "trajectory.export",
        "trajectory.discard",
        "trajectory.stop",
        "trajectory.state",
    ] {
        let e = support::rpc_err(c.call(m, json!({"trajId": id})));
        assert_eq!(e.code, ErrorCode::NotFound, "{m}");
    }
    // A new trajectory of this host does not touch the leftover; ending the session deletes only the new one.
    let id2 = c.call("trajectory.start", json!({})).unwrap()["trajId"]
        .as_str()
        .unwrap()
        .to_string();
    c.call("session.stop", json!({})).unwrap();
    drop(c);
    eventually("own trajectory deleted", || {
        !dir.join(format!("{id2}.partial")).exists()
    });
    h2.kill().unwrap();
    h2.wait().unwrap();
    assert!(partial.join("trajectory.json").is_file(), "never deleted");
    assert!(!dir.join(format!("{id}.traj")).exists(), "never exported");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn bad_trajectory_flags_exit_2() {
    let base = scratch("flags");
    let rt = base.join("rt");
    for args in [
        &["--trajectory-dir", "relative/dir"][..],
        &["--trajectory-dir"],
        &["--trajectory-max-turns", "0"],
        &["--trajectory-max-bytes", "1024"],
        &["--trajectory-max-bytes", "-5"],
        &["--trajectory-retain", "forever"],
        &["--trajectory-export", "yes"],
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
fn cli_export_defaults_to_deny() {
    let base = scratch("deny");
    let (rt, dir) = (base.join("rt"), base.join("traj"));
    private_dir(&dir);
    let mut h = spawn(&rt, &dir, &["--trajectory-retain", "session"]);
    let mut c = session(&rt, "deny");
    let d = c.describe().unwrap();
    let g = group(&d, "trajectory");
    assert_eq!(
        (g["state"].as_str(), g["exportPolicy"].as_bool()),
        (Some("available"), Some(false)),
        "{g}"
    );
    let id = c.call("trajectory.start", json!({})).unwrap()["trajId"]
        .as_str()
        .unwrap()
        .to_string();
    let e = support::rpc_err(c.call("trajectory.export", json!({"trajId": id})));
    assert_eq!(e.reason.as_deref(), Some("exportDenied"));
    drop(c);
    let _ = h.kill();
    let _ = h.wait();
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
                "monio mcp did not start ({e}): {s}\nThe `monio` CLI must be built with the trajectory tools: \
                    cargo build -p monio-native-client --features trajectory --bin monio"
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
async fn mcp_trajectory_tools_are_absent_unless_named() {
    let base = scratch("mcp");
    let (rt, dir) = (base.join("rt"), base.join("traj"));
    private_dir(&dir);
    let mut h = spawn(&rt, &dir, &[]);
    let tools = [
        "monio_trajectory_start",
        "monio_trajectory_state",
        "monio_trajectory_stop",
    ];
    let default = mcp_tools(&rt, None).await;
    assert!(!default.is_empty(), "default tool list is served");
    for t in tools {
        assert!(
            !default.iter().any(|n| n == t),
            "{t} must be off by default: {default:?}"
        );
    }
    let mut named = mcp_tools(&rt, Some(&tools.join(","))).await;
    named.sort();
    assert_eq!(
        named, tools,
        "named trajectory tools are listed (and only them)"
    );
    assert_eq!(names(&dir), ["owner.lock"], "listing tools starts nothing");
    let _ = h.kill();
    let _ = h.wait();
    let _ = std::fs::remove_dir_all(base);
}
