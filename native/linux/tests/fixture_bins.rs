//! Process tests for the fixture binaries. None of them opens a display: they cover `--help`, bad
//! arguments, the private-session refusal (review 31 D1, H-5), and every non-Linux OS.
//!
//! The refusal test points `DISPLAY` at a decoy socket that the test itself listens on. The binary
//! must exit 77 and must not connect to it. The test never uses `:0`, and no session variables are
//! set, so the check refuses before any connection can be made.
//!
//! The window and WM behaviour is tested only by `tests/lsd_dynamic.rs`, which runs inside the outer
//! bubblewrap against a private Xvfb (review 31 "BLOCKED outside the harness").
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixListener;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::process::Command;

const BINS: [&str; 4] = [
    "monio-fixture-x11",
    "monio-fixture-x11-other",
    "monio-fixture-xid-reuse",
    "monio-fixture-wm",
];

/// Arguments that select a mode before the session check runs. The WM needs one (review 31 D4).
#[cfg(target_os = "linux")]
fn mode_args(name: &str) -> Vec<&'static str> {
    if name == "monio-fixture-wm" {
        vec!["--plain"]
    } else {
        Vec::new()
    }
}

fn path_of(name: &str) -> &'static str {
    match name {
        "monio-fixture-x11" => env!("CARGO_BIN_EXE_monio-fixture-x11"),
        "monio-fixture-x11-other" => env!("CARGO_BIN_EXE_monio-fixture-x11-other"),
        "monio-fixture-xid-reuse" => env!("CARGO_BIN_EXE_monio-fixture-xid-reuse"),
        "monio-fixture-wm" => env!("CARGO_BIN_EXE_monio-fixture-wm"),
        other => panic!("unknown binary {other}"),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn every_fixture_help_exits_zero_without_a_display() {
    for name in BINS {
        let out = Command::new(path_of(name))
            .arg("--help")
            .env_clear()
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
fn unknown_arguments_exit_two_on_every_fixture() {
    for name in BINS {
        let out = Command::new(path_of(name))
            .arg("--no-such-flag")
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{name}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("unknown"),
            "{name}"
        );
    }
}

/// A decoy X socket that the test owns. Any connection to it is counted.
#[cfg(target_os = "linux")]
struct Decoy {
    path: PathBuf,
    listener: UnixListener,
}

#[cfg(target_os = "linux")]
impl Decoy {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("monio-decoy-{}-{tag}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self { path, listener }
    }

    /// True when the decoy has received at least one connection.
    fn was_connected(&self) -> bool {
        self.listener.accept().is_ok()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Decoy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn every_fixture_refuses_outside_the_harness_with_status_77_and_no_connection() {
    // Review 31 D1 and H-5: DISPLAY names a decoy path, and no private session exists.
    for name in BINS {
        let decoy = Decoy::new(name);
        let out = Command::new(path_of(name))
            .args(mode_args(name))
            .env_clear()
            .env("DISPLAY", &decoy.path)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(77),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("refused"),
            "{name}"
        );
        assert!(!decoy.was_connected(), "{name} connected to the decoy");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_fixture_refuses_a_plain_colon_display_without_a_session_and_never_connects() {
    // DISPLAY :600 is in the reserved range, but no session marker or XAUTHORITY exists, so the
    // check refuses. Nothing listens on that number, so a connection attempt would fail visibly.
    for name in BINS {
        let out = Command::new(path_of(name))
            .args(mode_args(name))
            .env_clear()
            .env("DISPLAY", ":600")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(77), "{name}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_fixture_refuses_a_display_outside_the_reserved_range() {
    // Review 31 D1: the owner's display :0 and any path form must be refused before connecting.
    for display in [":0", ":599", ":700", "/tmp/.X11-unix/X0"] {
        let out = Command::new(path_of("monio-fixture-x11"))
            .env_clear()
            .env("DISPLAY", display)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(77), "{display}");
    }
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
