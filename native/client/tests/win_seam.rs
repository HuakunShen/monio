#![cfg(not(unix))]
use std::process::Command;

#[test]
fn windows_monio_cli_usage_and_fail_closed_connect() {
    let bin = env!("CARGO_BIN_EXE_monio");

    let help = Command::new(bin).arg("--help").output().unwrap();
    assert_eq!(help.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&help.stderr).contains("usage: monio"));

    let dir = std::env::temp_dir().join(format!("monio-cli-win-seam-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    for args in [
        vec!["status"],
        vec!["permissions"],
        vec!["targets"],
        vec!["read", "0"],
    ] {
        let out = Command::new(bin)
            .arg("--runtime-dir")
            .arg(&dir)
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(1),
            "expected exit 1 for {args:?}, stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("connect:"));
    }

    let _ = std::fs::remove_dir_all(&dir);
}
