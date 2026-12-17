#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#![cfg(not(any(feature = "input-hook", feature = "input-inject")))]
//! G14 trim check: a host built WITHOUT `input-hook`/`input-inject` (the default) reports both groups
//! `notCompiledIn`, never grants a forged `--grant`, answers their methods `unsupported` + `notCompiledIn`, and
//! refuses their flags (exit 2). Run: `cargo test -p monio-native-host` (default features).
#[path = "hostguard/mod.rs"]
mod hostguard;
use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

const CAPS: &[&str] = &[
    "input.hook.listen",
    "input.hook.listen.keys",
    "input.hook.grab",
    "input.inject",
    "input.inject.keys",
];

#[test]
fn forged_hook_and_inject_grants_are_not_compiled_in() {
    let base = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("ihnc-{}", std::process::id()));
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
        .args(["--grant", &format!("screen.read,{}", CAPS.join(","))])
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
    for g in ["input-hook", "input-inject"] {
        let st = d["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == g)
            .unwrap();
        assert_eq!(st["state"], "notCompiledIn", "{g}");
    }
    let mut req = vec!["screen.read"];
    req.extend_from_slice(CAPS);
    let s = c.call("session.open", json!({ "request": req })).unwrap();
    assert_eq!(
        s["granted"],
        json!(["screen.read"]),
        "positive control + refusal: {s}"
    );
    for cap in CAPS {
        assert_eq!(s["deniedReasons"][*cap], "notCompiledIn", "{cap}");
    }
    for m in [
        "inputhook.start",
        "inputhook.poll",
        "inputinject.send",
        "inputinject.state",
    ] {
        match c.call(m, json!({})) {
            Err(ClientError::Rpc(e)) => assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::Unsupported, Some("notCompiledIn")),
                "{m}"
            ),
            other => panic!("{m} must be refused: {other:?}"),
        }
    }
    drop(c);
    drop(host);
    for flag in ["--input-hook-policy", "--input-hook-indicator"] {
        let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args([
                "--runtime-dir",
                rt.to_str().unwrap(),
                "--synthetic",
                flag,
                "/x",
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
