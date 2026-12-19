//! Peer code-signing identity gate (macOS). REAL signing and audit tokens; the provider is SIMULATED.
//! The "clients" are copies of this very test executable re-signed with a chosen identifier and run with
//! `--exact child_connect`.
#![cfg(target_os = "macos")]
use monio_native_client::Client;
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, HostOptions, PeerAnchor, start, start_with_options};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn cfg(d: &Path, req: Option<&str>) -> HostConfig {
    HostConfig {
        runtime_dir: d.to_path_buf(),
        approve: Approve::All,
        granted_capabilities: vec!["screen.read".into()],
        token: None,
        preauth_ms: 0,
        lease_ms: 0,
        session_policy: None,
        target_policy: None,
        require_challenge: false,
        peer_requirement: req.map(String::from),
    }
}
fn none_anchor_opts() -> HostOptions {
    let mut opts = HostOptions::default();
    opts.peer_anchor = PeerAnchor::None;
    opts
}
fn work(tag: &str) -> PathBuf {
    let d = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("peer-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
/// Copy this test executable and sign it ad-hoc with `identifier`.
fn signed_copy(w: &Path, identifier: &str) -> PathBuf {
    let exe = w.join(format!("client-{identifier}"));
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let st = Command::new("codesign")
        .args(["--force", "--sign", "-", "-i", identifier])
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "codesign failed: {}",
        String::from_utf8_lossy(&st.stderr)
    );
    exe
}
fn run_child(exe: &Path, rt: &Path) -> bool {
    Command::new(exe)
        .args(["--exact", "child_connect", "--nocapture"])
        .env("PEER_CHILD_DIR", rt)
        .output()
        .unwrap()
        .status
        .success()
}

/// Only does anything when run as the re-signed child.
#[test]
fn child_connect() {
    let Ok(dir) = std::env::var("PEER_CHILD_DIR") else {
        return;
    };
    let mut c = Client::connect(Path::new(&dir), "child").expect("connect");
    c.open_session().expect("session");
}

#[test]
fn only_a_peer_with_the_required_signing_identifier_is_served() {
    let w = work("id");
    let rt = w.join("rt");
    let h = start_with_options(
        cfg(&rt, Some("identifier \"monio.peer.ok\"")),
        SyntheticProvider::lab(Duration::from_millis(5)),
        none_anchor_opts(),
    )
    .unwrap();
    assert!(
        run_child(&signed_copy(&w, "monio.peer.ok"), &rt),
        "matching identifier is served under PeerAnchor::None"
    );
    assert!(
        !run_child(&signed_copy(&w, "monio.peer.other"), &rt),
        "other identifier is refused"
    );
    // This process (the test runner, a different identifier) is refused too.
    assert!(Client::connect(&rt, "parent").is_err());
    drop(h); // stop the host BEFORE removing its socket directory (shutdown connects to the socket)
    // A4: under the default AppleGeneric anchor, an ad-hoc peer matching `identifier` MUST be refused.
    let rt_def = w.join("rt-default-anchor");
    let h_def = start(
        cfg(&rt_def, Some("identifier \"monio.peer.ok\"")),
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap();
    assert!(
        !run_child(&signed_copy(&w, "monio.peer.ok"), &rt_def),
        "default AppleGeneric anchor must reject ad-hoc signed peer even when identifier matches"
    );
    drop(h_def);
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn unsatisfiable_or_malformed_requirements_fail_closed() {
    let w = work("bad");
    let rt = w.join("rt");
    // anchor apple: an ad-hoc signed peer can never satisfy it.
    let h = start(
        cfg(&rt, Some("anchor apple")),
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap();
    assert!(!run_child(&signed_copy(&w, "monio.peer.ok"), &rt));
    drop(h);
    let rt2 = w.join("rt2");
    let h2 = start(
        cfg(&rt2, Some("this is ( not a requirement")),
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap();
    assert!(
        !run_child(&signed_copy(&w, "monio.peer.ok"), &rt2),
        "malformed requirement denies everyone"
    );
    drop(h2);
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn no_requirement_keeps_the_old_behaviour() {
    let w = work("none");
    let rt = w.join("rt");
    let h = start(
        cfg(&rt, None),
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap();
    assert!(Client::connect(&rt, "plain").is_ok());
    assert!(run_child(&signed_copy(&w, "monio.peer.any"), &rt));
    drop(h);
    let _ = std::fs::remove_dir_all(&w);
}
