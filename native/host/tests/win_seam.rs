#![cfg(not(unix))]
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, start};
use std::io::ErrorKind;
use std::process::Command;
use std::time::Duration;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("monio-win-seam-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn windows_host_start_returns_unsupported_without_writing_artifacts() {
    let rt = temp_dir("start");
    let err = start(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["screen.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .err()
    .expect("W-S0 stub start must fail with Unsupported on Windows");
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    assert!(!rt.join("host.sock").exists());
    assert!(!rt.join("host.token").exists());
    let _ = std::fs::remove_dir_all(&rt);
}

#[test]
fn windows_host_cli_flags_compile_and_fail_closed() {
    let bin = env!("CARGO_BIN_EXE_monio-host");
    let rt = temp_dir("host-cli");
    let rt_str = rt.to_str().unwrap();

    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success(), "help must exit 0");

    let token_fd = Command::new(bin)
        .args(["--runtime-dir", rt_str, "--synthetic", "--token-fd", "3"])
        .output()
        .unwrap();
    assert_eq!(token_fd.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&token_fd.stderr).contains("Unix only"));

    let peer_req = Command::new(bin)
        .args([
            "--runtime-dir",
            rt_str,
            "--synthetic",
            "--peer-requirement",
            "identifier \"x\"",
        ])
        .output()
        .unwrap();
    assert_eq!(peer_req.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&peer_req.stderr).contains("macOS only"));

    let rel_appr = Command::new(bin)
        .args([
            "--runtime-dir",
            rt_str,
            "--synthetic",
            "--approval-cmd",
            "relative.exe",
        ])
        .output()
        .unwrap();
    assert_eq!(rel_appr.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rel_appr.stderr).contains("ABSOLUTE path"));

    let abs_appr = Command::new(bin)
        .args([
            "--runtime-dir",
            rt_str,
            "--synthetic",
            "--approval-cmd",
            r"C:\nonexistent\approver.exe",
        ])
        .output()
        .unwrap();
    assert_eq!(abs_appr.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&abs_appr.stderr).contains("start failed"));

    let _ = std::fs::remove_dir_all(&rt);
}
