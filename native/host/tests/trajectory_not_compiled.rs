#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(not(feature = "trajectory"))]
//! Trim check for group `trajectory`: a host built WITHOUT the feature reports `notCompiledIn`, never grants a forged
//! `--grant trajectory.record,artifact.export`, answers `trajectory.*` with `unsupported` + `notCompiledIn`, and
//! refuses the trajectory flags. Run: `cargo test -p monio-native-host` (default features, no `trajectory`).
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[test]
fn forged_trajectory_grant_is_not_compiled_in_and_flags_are_refused() {
    let base = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("tj-nc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let rt = base.join("rt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--grant", "screen.read,trajectory.record,artifact.export"])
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
    let mut c = Client::connect(&rt, "nc").unwrap();
    let d = c.describe().unwrap();
    let g = d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "trajectory")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "notCompiledIn");
    assert!(
        !d["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("trajectory.start"))
    );
    let s = c
        .call(
            "session.open",
            json!({"request": ["screen.read", "trajectory.record", "artifact.export"]}),
        )
        .unwrap();
    assert_eq!(s["granted"], json!(["screen.read"]), "{s}");
    assert_eq!(s["deniedReasons"]["trajectory.record"], "notCompiledIn");
    assert_eq!(s["deniedReasons"]["artifact.export"], "notCompiledIn");
    for m in ["trajectory.start", "trajectory.state", "trajectory.export"] {
        match c.call(m, json!({})) {
            Err(ClientError::Rpc(e)) => {
                assert_eq!(
                    (e.code, e.reason.as_deref()),
                    (ErrorCode::Unsupported, Some("notCompiledIn")),
                    "{m}"
                )
            }
            other => panic!("{m}: {other:?}"),
        }
    }
    drop(c);
    let _ = child.kill();
    let _ = child.wait();
    for flag in [
        "--trajectory-dir",
        "--trajectory-max-turns",
        "--trajectory-max-bytes",
        "--trajectory-retain",
        "--trajectory-export",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args([
                "--runtime-dir",
                rt.to_str().unwrap(),
                "--synthetic",
                flag,
                "x",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{flag}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("not compiled"),
            "{flag}"
        );
    }
    let _ = std::fs::remove_dir_all(base);
}
