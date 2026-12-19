//! `HostHandle` lifecycle against a real `monio-host` child process (SIMULATED provider).
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
use monio_native_client::handle::{HostError, HostHandle, HostOptions};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::Duration;

fn tmp_root(name: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()));
    let dir = base.join(format!("s03-{}-{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn opts(root: &std::path::Path) -> HostOptions {
    HostOptions {
        host_bin: PathBuf::from(env!("CARGO_BIN_EXE_monio-host")),
        runtime_dir: root.join("rt"),
        args: ["--synthetic", "--approve", "all", "--grant", "screen.read"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

#[test]
fn start_gives_generation_one_and_a_working_client() {
    let root = tmp_root("t1");
    let h = HostHandle::start(opts(&root)).unwrap();
    assert_eq!(h.generation(), 1);
    assert!(h.is_running());
    let mut c = h.connect("s03-t1").unwrap();
    let d = c.describe().unwrap();
    assert!(
        d["methods"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == "host.describe")
    );
    drop(c);
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn eight_concurrent_starts_share_one_child() {
    let root = tmp_root("t2");
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let o = opts(&root);
            let b = barrier.clone();
            std::thread::spawn(move || {
                b.wait();
                HostHandle::start(o)
            })
        })
        .collect();
    let handles: Vec<HostHandle> = threads
        .into_iter()
        .map(|t| t.join().unwrap().unwrap())
        .collect();
    let pids: std::collections::BTreeSet<u32> = handles.iter().map(|h| h.pid()).collect();
    assert_eq!(pids.len(), 1, "exactly one child, got {pids:?}");
    assert!(handles.iter().all(|h| h.generation() == 1));
    handles[0].stop().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restart_bumps_generation_and_invalidates_old_clients() {
    let root = tmp_root("t3");
    let h = HostHandle::start(opts(&root)).unwrap();
    let mut old = h.connect("s03-old").unwrap();
    old.describe().unwrap();
    assert_eq!(h.restart().unwrap(), 2);
    assert_eq!(h.generation(), 2);
    assert!(
        old.describe().is_err(),
        "a client connected before restart must fail its next call"
    );
    let mut new = h.connect("s03-new").unwrap();
    new.describe().unwrap();
    assert_eq!(h.restart().unwrap(), 3);
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stop_is_idempotent_and_connect_after_stop_is_not_running() {
    let root = tmp_root("t4");
    let h = HostHandle::start(opts(&root)).unwrap();
    h.stop().unwrap();
    h.stop().unwrap();
    assert!(!h.is_running());
    assert_eq!(h.connect("s03-t4").err(), Some(HostError::NotRunning));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn sigkill_of_the_child_is_visible_as_a_crash() {
    let root = tmp_root("t5");
    let h = HostHandle::start(opts(&root)).unwrap();
    let pid = h.pid();
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    assert!(
        h.wait_for_exit(Duration::from_secs(3)).is_some(),
        "wait_for_exit must report the crashed child"
    );
    assert!(!h.is_running());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dropping_the_last_handle_leaves_no_process() {
    let root = tmp_root("t6");
    let h = HostHandle::start(opts(&root)).unwrap();
    let pid = h.pid();
    let h2 = h.clone();
    drop(h);
    assert!(h2.is_running(), "a clone keeps the host alive");
    drop(h2);
    let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
    assert!(!alive, "no host process may outlive the last handle");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn missing_binary_is_a_spawn_error_not_a_panic() {
    let root = tmp_root("t7");
    let mut o = opts(&root);
    o.host_bin = root.join("no-such-monio-host");
    match HostHandle::start(o) {
        Err(HostError::Spawn(_)) => {}
        Err(e) => panic!("expected Spawn, got {e}"),
        Ok(_) => panic!("expected Spawn, got a running host"),
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unix_handle_uses_token_fd_without_token_file_and_rejects_caller_token_fd() {
    let root = tmp_root("t8-tokfd");
    let mut bad = opts(&root);
    bad.args.push("--token-fd".into());
    bad.args.push("3".into());
    match HostHandle::start(bad) {
        Err(HostError::Spawn(msg)) => assert!(msg.contains("--token-fd"), "{msg}"),
        Err(e) => panic!("expected Spawn error, got {e}"),
        Ok(_) => panic!("caller-supplied --token-fd must be rejected"),
    }
    let h = HostHandle::start(opts(&root)).unwrap();
    assert!(
        !root.join("rt").join("host.token").exists(),
        "Unix HostHandle must pass token via --token-fd and omit host.token"
    );
    assert!(h.token().is_some());
    let mut c = h.connect("tokfd-client").unwrap();
    assert!(c.describe().is_ok());
    drop(c);
    h.stop().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
