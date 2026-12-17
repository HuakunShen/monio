#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(not(feature = "record"))]
//! Trim check for group `record`: a host built WITHOUT the feature reports `notCompiledIn`, never grants a forged
//! `--grant screen.record`, answers `record.*` with `unsupported` + `notCompiledIn`, and refuses the record flags.
//! Run: `cargo test -p monio-native-host` (default features, no `record`).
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
fn forged_screen_record_grant_is_not_compiled_in() {
    let base = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("recnc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let rt = base.join("rt");
    let mut host = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args(["--grant", "screen.read,screen.record"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0, "host exited early");
    }
    let mut c = Client::connect(&rt, "nc").unwrap();
    let d = c.describe().unwrap();
    let g = d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "record")
        .unwrap();
    assert_eq!(g["state"], "notCompiledIn");
    assert!(
        !d["methods"]
            .as_array()
            .unwrap()
            .contains(&json!("record.start"))
    );
    let s = c
        .call(
            "session.open",
            json!({"request": ["screen.read", "screen.record"]}),
        )
        .unwrap();
    assert_eq!(
        s["granted"],
        json!(["screen.read"]),
        "positive control + refusal: {s}"
    );
    assert_eq!(s["deniedReasons"]["screen.record"], "notCompiledIn");
    for m in ["record.start", "record.stop", "record.list"] {
        match c.call(m, json!({})) {
            Err(ClientError::Rpc(e)) => {
                assert_eq!(
                    (e.code, e.reason.as_deref()),
                    (ErrorCode::Unsupported, Some("notCompiledIn")),
                    "{m}"
                )
            }
            other => panic!("{m} must be refused: {other:?}"),
        }
    }
    drop(c);
    let _ = host.kill();
    let _ = host.wait();
    // The record flags are refused (never silently ignored) by a host without the group.
    for flag in [
        "--recordings-dir",
        "--record-provider",
        "--record-indicator",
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
    let _ = std::fs::remove_dir_all(&base);
}
