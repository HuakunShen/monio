//! Runs the sample binary (safe, headless). Linux expects exit 0; every other OS expects the
//! unsupported message and exit 2.
use std::process::Command;

#[cfg(target_os = "linux")]
#[test]
fn sample_runs_on_linux_and_exits_zero() {
    let out = Command::new(env!("CARGO_BIN_EXE_monio-linux-sample"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "monio-linux-sample: linux"
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn sample_refuses_off_linux_with_unsupported_and_exits_two() {
    let out = Command::new(env!("CARGO_BIN_EXE_monio-linux-sample"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unsupported on this platform"));
}
