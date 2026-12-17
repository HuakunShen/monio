//! Runs the fixture binaries in the cases that never touch a display: `--help`, a bad argument, and
//! every non-Linux OS. The window and WM behaviour itself is not tested here: it needs a display and
//! waits for the harness (LS-B, R-03), so no test starts a window or WM.
use std::process::Command;

const BINS: [&str; 4] = [
    "CARGO_BIN_EXE_monio-fixture-x11",
    "CARGO_BIN_EXE_monio-fixture-x11-other",
    "CARGO_BIN_EXE_monio-fixture-xid-reuse",
    "CARGO_BIN_EXE_monio-fixture-wm",
];

fn path_of(name: &str) -> &'static str {
    match name {
        "CARGO_BIN_EXE_monio-fixture-x11" => env!("CARGO_BIN_EXE_monio-fixture-x11"),
        "CARGO_BIN_EXE_monio-fixture-x11-other" => env!("CARGO_BIN_EXE_monio-fixture-x11-other"),
        "CARGO_BIN_EXE_monio-fixture-xid-reuse" => env!("CARGO_BIN_EXE_monio-fixture-xid-reuse"),
        "CARGO_BIN_EXE_monio-fixture-wm" => env!("CARGO_BIN_EXE_monio-fixture-wm"),
        other => panic!("unknown binary {other}"),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn every_fixture_help_exits_zero_without_a_display() {
    for name in BINS {
        let out = Command::new(path_of(name))
            .arg("--help")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{name}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("usage"),
            "{name}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn unknown_argument_exits_two_before_connecting() {
    let out = Command::new(path_of("CARGO_BIN_EXE_monio-fixture-x11"))
        .arg("--no-such-flag")
        .env_remove("DISPLAY")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown argument"));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn every_fixture_refuses_off_linux_with_unsupported_and_exits_two() {
    for name in BINS {
        let out = Command::new(path_of(name)).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{name}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("unsupported on this platform"),
            "{name}"
        );
    }
}
