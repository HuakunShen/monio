#![cfg(not(unix))]
use monio_native_client::{Client, ClientError, DataChannel};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_host::{Approve, HostConfig, start};
use std::process::Command;
use std::time::Duration;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("monio-win-seam-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn windows_host_starts_over_named_pipe_and_serves_process_bound_data_channel() {
    let rt = temp_dir("start");
    let host = start(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: vec![
                "metadata.list".into(),
                "target.select".into(),
                "screen.read".into(),
            ],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .expect("Windows named-pipe host start should succeed");
    assert!(host.socket.exists());
    assert!(rt.join("host.token").exists());

    let mut client =
        Client::connect(&rt, "win-seam").expect("Windows client should connect over named pipe");
    assert!(client.hello.host_id.is_some());
    client.open_session().unwrap();
    let targets = client.targets().unwrap();
    assert!(!targets.is_empty());
    let target = targets[0].target.clone();
    client.pick(&target).unwrap();
    let sub = client.subscribe(&target, 30).unwrap();

    // Positive: process-bound binary data channel operates natively over Windows named pipe.
    let mut ch = client
        .data_channel(&sub)
        .expect("W-S5b data channel must attach over named pipe");
    let (meta, bytes) = ch.next(2000, None, false).unwrap();
    assert!(meta.seq >= 1 && !bytes.is_empty());

    // Negative controls: unknown subscription and forged ticket fail closed as NotAuthorized.
    let err = client
        .data_channel("sub-missing")
        .err()
        .expect("unknown subscription must be refused");
    assert!(matches!(
        err,
        ClientError::Rpc(ref r) if r.code == ErrorCode::NotAuthorized
    ));
    let forged = DataChannel::attach(&rt.join("host.sock"), "forged-ticket", 1024)
        .err()
        .expect("forged ticket must be refused");
    assert!(matches!(
        forged,
        ClientError::Rpc(ref r) if r.code == ErrorCode::NotAuthorized
    ));

    drop(ch);
    drop(client);
    host.shutdown();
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

    let miss = Command::new(bin)
        .args(["--runtime-dir", rt_str])
        .output()
        .unwrap();
    assert_eq!(miss.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&miss.stderr).contains("unsupported"));

    let _ = std::fs::remove_dir_all(&rt);
}
