//! Socket publication through the public `start()` (design 31, review 32 MF-1). No timing is used:
//! each test checks the result of one call. Only synthetic providers are used, and nothing here
//! touches a display, a bus or a device.
#![cfg(unix)]
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, start};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::Duration;

fn runtime(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pub-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    d
}

/// The error of a start that must fail (`RunningHost` has no Debug, so `unwrap_err` cannot be used).
fn start_err(d: &std::path::Path) -> std::io::Error {
    match start(config(d), SyntheticProvider::lab(Duration::from_millis(10))) {
        Ok(_) => panic!("start must fail here"),
        Err(e) => e,
    }
}

fn config(d: &std::path::Path) -> HostConfig {
    HostConfig {
        runtime_dir: d.to_path_buf(),
        approve: Approve::None,
        granted_capabilities: vec![],
        token: None,
        preauth_ms: 0,
        lease_ms: 0,
        session_policy: None,
        target_policy: None,
        require_challenge: false,
        peer_requirement: None,
    }
}

/// Starting the host, the socket is published at its public name, private, and reachable.
/// A leftover `host.tmp` from a crash is reclaimed. The peer address is `host.tmp`, which is possible
/// only if the socket was bound at the staging name and then renamed (MF-1). Shutdown leaves neither
/// name behind.
#[test]
fn start_publishes_through_the_private_name() {
    let d = runtime("order");
    drop(UnixListener::bind(d.join("host.tmp")).unwrap()); // left by a crash
    let h = start(
        config(&d),
        SyntheticProvider::lab(Duration::from_millis(10)),
    )
    .unwrap();
    let sock = d.join("host.sock");
    assert_eq!(h.socket, sock);
    let m = std::fs::symlink_metadata(&sock).unwrap();
    assert_eq!(m.permissions().mode() & 0o777, 0o600);
    assert!(
        !d.join("host.tmp").exists(),
        "leftover reclaimed and renamed"
    );
    let c = UnixStream::connect(&sock).expect("reachable through the renamed path");
    assert_eq!(
        c.peer_addr().unwrap().as_pathname(),
        Some(d.join("host.tmp").as_path())
    );
    drop(c);
    h.shutdown();
    assert!(!sock.exists() && !d.join("host.tmp").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// A second start in the same directory is refused while the first is running, and the first keeps
/// its socket. The refused start leaves no staging file behind.
#[test]
fn a_second_start_is_refused_and_the_first_keeps_working() {
    let d = runtime("second");
    let first = start(
        config(&d),
        SyntheticProvider::lab(Duration::from_millis(10)),
    )
    .unwrap();
    let e = start_err(&d);
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
    assert!(!d.join("host.tmp").exists());
    UnixStream::connect(d.join("host.sock")).expect("first host still reachable");
    first.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

/// Twelve simultaneous starts on one directory: exactly one wins the lock, the others are refused,
/// the winner is reachable while it runs, and nothing is left behind after it shuts down.
#[test]
fn concurrent_starts_yield_one_host_and_no_leftovers() {
    let d = runtime("race");
    let barrier = Arc::new(Barrier::new(12));
    let handles: Vec<_> = (0..12)
        .map(|_| {
            let (d, barrier) = (d.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                match start(
                    config(&d),
                    SyntheticProvider::lab(Duration::from_millis(10)),
                ) {
                    Ok(h) => {
                        // Hold the host until every other start has been tried.
                        std::thread::sleep(Duration::from_millis(400));
                        let reachable = UnixStream::connect(d.join("host.sock")).is_ok();
                        h.shutdown();
                        Ok(reachable)
                    }
                    Err(e) => Err(e.kind()),
                }
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let winners: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
    assert_eq!(winners.len(), 1, "exactly one winner: {results:?}");
    assert!(*winners[0], "the winner was reachable");
    for r in results.iter().filter(|r| r.is_err()) {
        assert_eq!(*r, Err(std::io::ErrorKind::AddrInUse));
    }
    assert!(!d.join("host.sock").exists() && !d.join("host.tmp").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// A link planted at the staging name is removed as a link. Its target keeps its content and mode.
#[test]
fn a_link_planted_at_the_staging_name_does_not_reach_its_target() {
    let d = runtime("link");
    let victim = d.join("victim");
    std::fs::write(&victim, b"keep").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&victim, d.join("host.tmp")).unwrap();
    let h = start(
        config(&d),
        SyntheticProvider::lab(Duration::from_millis(10)),
    )
    .unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    assert_eq!(
        std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
        0o644
    );
    UnixStream::connect(d.join("host.sock")).expect("reachable");
    h.shutdown();
    let _ = std::fs::remove_dir_all(&d);
}

/// A dangling link at the public name refuses the start, is left as it is, and leaves no staging
/// socket behind (failure cleanup).
#[test]
fn a_failed_publication_removes_its_staging_socket() {
    let d = runtime("fail");
    std::os::unix::fs::symlink(d.join("nowhere"), d.join("host.sock")).unwrap();
    let e = start_err(&d);
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
    assert!(!d.join("host.tmp").exists(), "staging removed");
    assert!(d.join("host.sock").is_symlink(), "occupied name untouched");
    let _ = std::fs::remove_dir_all(&d);
}
