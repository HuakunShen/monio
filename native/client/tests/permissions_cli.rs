//! G12 CLI: `monio permissions guide` (SIMULATED and, on macOS, REAL preflight-only reads) and the refusals of
//! `monio permissions open` (non-TTY stdin, MONIO_VIA_MCP / MONIO_VIA_HOST). No test here opens System Settings:
//! every `open` call runs with stdin from /dev/null, so the TTY gate refuses before `/usr/bin/open` is reached.
use std::process::{Command, Stdio};

fn monio(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_monio"));
    c.args(args)
        .stdin(Stdio::null())
        .env_remove("MONIO_PERMISSIONS_SIMULATE");
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().unwrap()
}

const SPEC: &str = "screenRecording=granted,accessibility=denied,inputMonitoring=notDetermined,microphone=granted,camera=denied";

#[test]
fn guide_simulated_json_and_text() {
    let o = monio(
        &[
            "permissions",
            "guide",
            "--json",
            "--simulate",
            SPEC,
            "--platform",
            "macos",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["simulated"], true);
    assert_eq!(v["schema"], "monio.permissions.v1");
    let g = |id: &str| {
        v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == id)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(g("screen"), "granted");
    assert_eq!(g("ui-tree"), "denied");
    assert_eq!(g("input-hook"), "denied");
    assert_eq!(g("camera"), "denied");
    assert_eq!(g("audio-mic"), "granted");
    // Env form gives the same answer.
    let e = monio(
        &["permissions", "guide", "--json"],
        &[("MONIO_PERMISSIONS_SIMULATE", SPEC)],
    );
    let ve: serde_json::Value = serde_json::from_slice(&e.stdout).unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(ve["groups"], v["groups"]);
    }
    let t = monio(
        &[
            "permissions",
            "guide",
            "--simulate",
            SPEC,
            "--platform",
            "macos",
        ],
        &[],
    );
    let text = String::from_utf8_lossy(&t.stdout);
    assert!(text.contains("SIMULATED"));
    assert!(text.contains("Privacy & Security > Accessibility"));
    // Off macOS nothing is ever granted, whatever the simulated states say.
    let w = monio(
        &[
            "permissions",
            "guide",
            "--json",
            "--simulate",
            "screenRecording=granted",
            "--platform",
            "windows",
        ],
        &[],
    );
    let vw: serde_json::Value = serde_json::from_slice(&w.stdout).unwrap();
    assert!(
        vw["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["status"] != "granted")
    );
}

#[test]
fn guide_rejects_bad_simulation_and_lone_platform() {
    assert_eq!(
        monio(&["permissions", "guide", "--simulate", "camera=yes"], &[])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        monio(&["permissions", "guide", "--platform", "linux"], &[])
            .status
            .code(),
        Some(1)
    );
}

/// REAL read on macOS: preflight/status APIs only. The values depend on the machine; only the shape is asserted.
#[cfg(target_os = "macos")]
#[test]
fn guide_real_preflight_shape() {
    let o = monio(&["permissions", "guide", "--json"], &[]);
    assert!(o.status.success());
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["simulated"], false);
    let screen = &v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["group"] == "screen")
        .unwrap()["needs"][0];
    assert_eq!(screen["evidence"], "osQuery");
    assert_eq!(screen["source"], "CGPreflightScreenCaptureAccess");
    assert!(["granted", "notGranted"].contains(&screen["state"].as_str().unwrap()));
}

#[test]
fn open_refuses_without_a_terminal_or_under_mcp() {
    let o = monio(&["permissions", "open", "screenRecording"], &[]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("not a terminal"));
    assert!(o.stdout.is_empty());
    for k in ["MONIO_VIA_MCP", "MONIO_VIA_HOST"] {
        let o = monio(&["permissions", "open", "accessibility"], &[(k, "1")]);
        assert_eq!(o.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&o.stderr).contains("MONIO_VIA_MCP"));
    }
    let o = monio(&["permissions", "open"], &[]);
    assert_eq!(o.status.code(), Some(2));
}
