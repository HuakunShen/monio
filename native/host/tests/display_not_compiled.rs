#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(not(feature = "display"))]
//! Trimming: a host built WITHOUT the `display` feature (the default) reports the group `notCompiledIn`, refuses the
//! capability at `session.open` even with a FORGED `--grant screen.display.read`, answers its methods with
//! `unsupported` + `notCompiledIn`, and rejects `--display-helper`. Run by plain `cargo test`.
#[path = "hostguard/mod.rs"]
mod hostguard;
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[test]
fn forged_grant_does_not_compile_the_group_in() {
    let base = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("dnc-{}", std::process::id()));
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
        .args(["--grant", "screen.display.read"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0);
    }
    let mut c = Client::connect(&rt, "neg").unwrap();
    let d = c.describe().unwrap();
    let g = d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "display")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "notCompiledIn");
    for m in ["display.list", "display.pick", "display.capture"] {
        assert!(
            !d["methods"].as_array().unwrap().contains(&json!(m)),
            "{m} advertised"
        );
    }
    let o = c
        .call("session.open", json!({"request": ["screen.display.read"]}))
        .unwrap();
    assert_eq!(o["granted"], json!([]), "{o}");
    assert_eq!(o["deniedReasons"]["screen.display.read"], "notCompiledIn");
    let perm = c
        .call(
            "permissions.check",
            json!({"capability": "screen.display.read"}),
        )
        .unwrap();
    assert_eq!(perm["supported"], json!(false));
    assert_eq!(perm["state"], json!("unsupported"));
    assert_eq!(perm["evidence"], json!("inferred"));
    assert_eq!(perm["canRequest"], json!(false));
    if cfg!(target_os = "macos") {
        let report = c.call("permissions.check", json!({})).unwrap();
        let dg = report["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "display")
            .unwrap();
        assert_eq!(dg["status"], json!("unsupported"));
        assert_eq!(dg["needs"][0]["evidence"], json!("inferred"));
        assert!(
            dg["needs"][0]["source"]
                .as_str()
                .unwrap()
                .contains("notCompiledIn")
        );
    }
    for m in ["display.list", "display.pick", "display.capture"] {
        match c.call(m, json!({"displayId": "1"})) {
            Err(ClientError::Rpc(e)) => {
                assert_eq!(
                    (e.code, e.reason.as_deref()),
                    (ErrorCode::Unsupported, Some("notCompiledIn")),
                    "{m}"
                );
            }
            other => panic!("{m} must be refused, got {other:?}"),
        }
    }
    drop(c);
    drop(host);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn display_helper_flag_is_rejected_when_not_compiled_in() {
    let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            "/nonexistent-dnc",
            "--synthetic",
            "--display-helper",
            "/x",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("group display is not compiled"));
}
