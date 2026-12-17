//! `host.describe` and the generated refusals: a host says what it lacks, and never grants it (SIMULATED provider).
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::Client;
use monio_native_core::registry::GROUPS;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
#[cfg(not(feature = "record"))]
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// `tag` names a private runtime dir per test: tests of one binary run in parallel threads, so a shared dir races.
fn start_with(tag: &str, grant: &str) -> (HostChild, std::path::PathBuf) {
    let bin = env!("CARGO_BIN_EXE_monio-host");
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("desc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rt = dir.join("rt");
    let mut host = Command::new(bin)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args(["--grant", grant])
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
    (host, rt)
}

fn start() -> (HostChild, std::path::PathBuf) {
    start_with("describe", "screen.read,camera.read,ui.read,input.control")
}

fn group_state(d: &Value, id: &str) -> String {
    d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap()["state"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn describe_lists_every_group_and_refuses_what_is_not_compiled_in() {
    let (mut host, rt) = start();
    let mut c = Client::connect(&rt, "describe-test").unwrap();
    let d = c.describe().unwrap();
    let ids: Vec<&str> = d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    let want: Vec<&str> = GROUPS.iter().map(|g| g.id).collect();
    assert_eq!(ids, want, "describe reports exactly the registry groups");
    let state = |id: &str| -> String { group_state(&d, id) };
    assert_eq!(state("screen"), "available");
    assert_eq!(state("camera"), "notCompiledIn");
    // Default build compiles `window` and `ui-tree`; `--synthetic` supplies their SIMULATED providers.
    let built = |on: bool| if on { "available" } else { "notCompiledIn" };
    assert_eq!(state("ui-tree"), built(cfg!(feature = "ui-tree")));
    assert_eq!(state("window"), built(cfg!(feature = "window")));
    assert_eq!(
        state("input-control"),
        built(cfg!(feature = "input-control"))
    );
    let methods: Vec<&str> = d["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert!(methods.contains(&"host.describe") && methods.contains(&"targets.list"));
    assert!(
        d["mcpTools"].as_array().unwrap().is_empty(),
        "the host does not serve MCP tools itself"
    );
    // Negative: the operator granted camera/ui/input, but the host lacks those groups, so the session must not get them.
    let r = c
        .call("session.open", json!({"purpose":"t","request":["screen.read","camera.read","ui.read","input.control"]}))
        .unwrap();
    let granted: Vec<&str> = r["granted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let denied: Vec<&str> = r["denied"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let mut want = vec!["screen.read"];
    if cfg!(feature = "ui-tree") {
        want.push("ui.read");
    }
    if cfg!(feature = "input-control") {
        want.push("input.control");
    }
    assert_eq!(granted, want, "session.open result: {r}");
    let c = "camera.read";
    assert!(denied.contains(&c), "{c} must be denied, got {r}");
    assert_eq!(r["deniedReasons"][c], "notCompiledIn");
    let _: Value = r;
    let _ = host.kill();
    let _ = host.wait();
}

/// R0: `record` and `trajectory` are registered but not implemented. `host.describe` says `notCompiledIn`, and a
/// session that names their capabilities is refused with `notCompiledIn` even though the operator granted them.
// With either feature, record_*.rs / trajectory_*.rs cover the group.
#[cfg(not(any(feature = "record", feature = "trajectory")))]
#[test]
fn record_and_trajectory_are_refused_even_when_granted() {
    let (mut host, rt) = start_with(
        "refusal",
        "screen.read,screen.record,trajectory.record,artifact.export",
    );
    let mut c = Client::connect(&rt, "record-refusal-test").unwrap();
    let d = c.describe().unwrap();
    assert_eq!(group_state(&d, "record"), "notCompiledIn");
    assert_eq!(group_state(&d, "trajectory"), "notCompiledIn");
    let cap = |id: &str| -> Value {
        d["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .clone()
    };
    for id in ["screen.record", "trajectory.record", "artifact.export"] {
        let v = cap(id);
        assert_eq!(v["compiled"], false, "{id} must not be compiled: {v}");
        assert_eq!(v["available"], false, "{id} must not be available: {v}");
    }

    let r = c
        .call(
            "session.open",
            json!({"purpose":"t","request":["screen.read","screen.record","trajectory.record","artifact.export"]}),
        )
        .unwrap();
    let granted: Vec<&str> = r["granted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(granted, vec!["screen.read"], "session.open result: {r}");
    for cap in ["screen.record", "trajectory.record", "artifact.export"] {
        let denied: Vec<&str> = r["denied"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(denied.contains(&cap), "{cap} must be denied, got {r}");
        assert_eq!(r["deniedReasons"][cap], "notCompiledIn", "{cap}: {r}");
    }
    let _ = host.kill();
    let _ = host.wait();
}

/// R0: the MCP tool table is the registry's: a record tool this build does not serve fails at launch with a clear
/// error, while a real tool named the same way starts. Uses the `monio` CLI built next to `monio-host`.
#[cfg(not(feature = "record"))] // with the feature the `monio` CLI is built with the record tools
#[test]
fn mcp_launch_refuses_a_record_tool_this_build_lacks() {
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name("monio");
    assert!(
        cli.exists(),
        "monio not built next to monio-host (run cargo build --workspace --bins)"
    );
    let dir = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("mcp-rec-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let run = |tools: &str| {
        Command::new(&cli)
            .args([
                "--runtime-dir",
                dir.to_str().unwrap(),
                "mcp",
                "--tools",
                tools,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    };
    let bad = run("monio_record_start");
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        !bad.status.success(),
        "a tool this build lacks must not start the server"
    );
    assert!(
        err.contains("monio_record_start") && err.contains("not available in this build"),
        "{err}"
    );
    // Positive control: a real tool passes selection and the server reaches stdio. With stdin closed before the MCP
    // `initialize`, the server then exits with the transport's "connection closed" error, not a tool error.
    let good = run("monio_list_targets");
    let gerr = String::from_utf8_lossy(&good.stderr);
    assert!(
        !gerr.contains("not available") && !gerr.contains("unknown tool"),
        "a real tool must pass selection: {gerr}"
    );
    assert!(
        gerr.contains("initialize request"),
        "server reached stdio: {gerr}"
    );
}
