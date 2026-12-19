#![cfg(unix)]
//! H1 & H2 end-to-end tests against a real `monio-host` child process:
//! - 32 concurrent `acquire()` callers produce exactly ONE `monio-host` PID and `hostId`.
//! - Two independent sessions A and B have isolated targets, grants, tickets, and subscriptions.
//! - Stopping/revoking session A immediately stops A, purges A's data tickets, and refuses A's
//!   stale target/ticket on B while B continues running on the same shared `monio-host`.
//! - Same enforcement through `batch.run`, plus `HostLost` + `hostRestarted` on host kill.
use monio_native_client::ClientError;
use monio_native_client::handle::HostOptions;
use monio_native_client::runtime::{RuntimeConfig, RuntimeEvent, RuntimeManager};
use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "monio-h1h2-{tag}-{}-{}",
            std::process::id(),
            rand_tag()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn rand_tag() -> u64 {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed) as u64
}

#[test]
fn h1_h2_shared_host_32_acquire_isolated_sessions_revocation_and_crash_recovery() {
    let tmp = TempDir::new("core");
    let rt = tmp.0.join("rt");
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev_clone = events.clone();

    let mgr = Arc::new(RuntimeManager::new(RuntimeConfig {
        host_options: HostOptions::new(env!("CARGO_BIN_EXE_monio-host"), &rt).with_args(
            [
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "metadata.list,target.select,screen.read",
            ]
            .into_iter()
            .map(String::from),
        ),
        idle_timeout: Duration::from_secs(10),
        max_start_retries: 0,
        drain_timeout: Duration::from_millis(500),
    }));
    mgr.on_event(move |e| ev_clone.lock().unwrap().push(e.clone()));

    // 32 concurrent acquires (cancel 16 right after launch queue, remaining 16 share ONE PID).
    let cancels: Vec<Arc<AtomicBool>> = (0..32).map(|_| Arc::new(AtomicBool::new(false))).collect();
    let handles: Vec<_> = cancels
        .iter()
        .map(|c| {
            let m = mgr.clone();
            let flag = c.clone();
            std::thread::spawn(move || m.acquire_with_cancel("cua", &flag))
        })
        .collect();
    for c in cancels.iter().take(16) {
        c.store(true, Ordering::SeqCst);
    }
    let mut leases = Vec::new();
    for (i, h) in handles.into_iter().enumerate() {
        if let Ok(l) = h.join().unwrap() {
            leases.push(l);
        } else {
            assert!(i < 16);
        }
    }
    assert!(leases.len() >= 16);
    let pids: HashSet<u32> = leases.iter().map(|l| l.pid()).collect();
    assert_eq!(pids.len(), 1, "expected 1 shared monio-host PID");
    let host_pid = *pids.iter().next().unwrap();

    // Open two isolated clients A and B on the single shared private host.
    let mut client_a = leases[0].open_client("client-a").unwrap();
    let mut client_b = leases[leases.len() - 1].open_client("client-b").unwrap();
    assert_eq!(client_a.host_id(), client_b.host_id());
    let host_id_1 = client_a.host_id().to_string();

    // Narrow capabilities: A gets only metadata + target.select + screen.read; B only metadata + target.select.
    client_a
        .open_session_with(&["metadata.list", "target.select", "screen.read"])
        .unwrap();
    client_b
        .open_session_with(&["metadata.list", "target.select"])
        .unwrap();

    let targets_a = client_a.targets().unwrap();
    let targets_b = client_b.targets().unwrap();
    let t_a = &targets_a[0].target;
    let t_b = &targets_b[0].target;
    client_a.pick(t_a).unwrap();
    client_b.pick(t_b).unwrap();

    // Negative control: B cannot use A's target ref (either alone or inside batch.run) nor screen.read.
    let cross_err = client_b
        .pick(t_a)
        .expect_err("B must not use A's session target");
    assert!(matches!(
        cross_err,
        ClientError::Rpc(ref e) if e.code == ErrorCode::StaleTarget || e.code == ErrorCode::NotAuthorized
    ));
    let batch_res = client_b
        .call(
            "batch.run",
            json!({"steps": [{"method": "targets.pick", "params": {"target": t_a.0}}]}),
        )
        .unwrap();
    assert_eq!(batch_res["steps"][0]["ok"], json!(false));

    // A mints a subscription + one-time data channel ticket, then stops session A.
    let sub_a = client_a.subscribe(t_a, 15).unwrap();
    let ticket_a = client_a
        .call("capture.dataChannel", json!({"subscription": sub_a}))
        .unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();

    // A calls session.stop -> A is revoked, unused ticket_a purged, B continues uninterrupted on same host!
    let stop_a = client_a.call("session.stop", json!({})).unwrap();
    assert_eq!(stop_a["stopped"], json!(true));
    assert!(
        client_a.subscribe(t_a, 15).is_err(),
        "stopped session A must reject new work"
    );
    assert!(
        client_b
            .call("data.attach", json!({"ticket": ticket_a}))
            .is_err(),
        "purged ticket from stopped session A must be refused"
    );
    assert!(
        !client_b.targets().unwrap().is_empty(),
        "stopping A must leave B running on the shared host"
    );

    // Owner kills host PID unexpectedly: connected clients fail with hostRestarted / IO, no replay,
    // and next acquire spawns generation 2 with a fresh hostId.
    let _ = std::process::Command::new("kill")
        .args(["-9", &host_pid.to_string()])
        .status();
    let wait_dead = Instant::now() + Duration::from_secs(2);
    while mgr.snapshot().pid == Some(host_pid) && Instant::now() < wait_dead {
        std::thread::sleep(Duration::from_millis(20));
    }

    leases.clear();
    let lease2 = mgr.acquire("cua").unwrap();
    assert_ne!(lease2.pid(), host_pid);
    let mut client2 = lease2.open_client("client-after-crash").unwrap();
    assert_ne!(client2.host_id(), host_id_1);

    // Old hostId pinned in session.open on the new host must fail hostRestarted.
    let old_pin_err = client2
        .call(
            "session.open",
            json!({
                "purpose": "stale",
                "request": ["metadata.list"],
                "hostId": host_id_1,
                "protocolVersion": "0.2"
            }),
        )
        .expect_err("stale hostId must be refused");
    assert!(old_pin_err.is_host_restarted());

    {
        let evs = events.lock().unwrap();
        assert!(
            evs.iter()
                .any(|e| matches!(e, RuntimeEvent::HostLost { .. }))
        );
    }

    drop(client2);
    drop(lease2);
    mgr.shutdown();
}

#[cfg(all(feature = "record", feature = "display"))]
#[test]
fn h2_cross_session_recording_and_display_ticket_isolation() {
    let tmp = TempDir::new("recdisp");
    let rt = tmp.0.join("rt");
    let rec_dir = tmp.0.join("recs");
    fs::create_dir_all(&rec_dir).unwrap();
    fs::set_permissions(&rec_dir, fs::Permissions::from_mode(0o700)).unwrap();

    let mgr = RuntimeManager::new(RuntimeConfig {
        host_options: HostOptions::new(env!("CARGO_BIN_EXE_monio-host"), &rt).with_args(
            [
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "metadata.list,target.select,screen.read,screen.record,screen.display.read",
                "--record-provider",
                "synthetic",
                "--recordings-dir",
                &rec_dir.to_string_lossy(),
                "--record-min-free-bytes",
                "1024",
                "--record-indicator",
                "stderr",
            ]
            .into_iter()
            .map(String::from),
        ),
        idle_timeout: Duration::from_secs(10),
        max_start_retries: 0,
        drain_timeout: Duration::from_millis(500),
    });

    let lease = mgr.acquire("studio").unwrap();
    let mut owner_a = lease.open_client("recorder-a").unwrap();
    let mut sibling_b = lease.open_client("viewer-b").unwrap();

    owner_a
        .open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    sibling_b
        .open_session_with(&["metadata.list", "target.select", "screen.display.read"])
        .unwrap();

    let t_a = owner_a.targets().unwrap()[0].target.clone();
    owner_a.pick(&t_a).unwrap();

    let started = owner_a
        .call("record.start", json!({"target": t_a.0, "video": true}))
        .unwrap();
    let rid = started["recordingId"].as_str().unwrap().to_string();

    // B cannot inspect, stop, release, or discard A's recordingId!
    assert!(
        sibling_b
            .call("record.state", json!({"recordingId": rid}))
            .is_err(),
        "sibling B without screen.record or ownership must not read A's recording state"
    );
    assert!(
        sibling_b
            .call("record.discard", json!({"recordingId": rid}))
            .is_err(),
        "sibling B must not discard A's recording"
    );

    // Owner A stops and discards cleanly, then B still queries displays normally on the shared host.
    let _ = owner_a
        .call("record.stop", json!({"recordingId": rid}))
        .unwrap();
    let _ = owner_a
        .call("record.discard", json!({"recordingId": rid}))
        .unwrap();
    assert!(sibling_b.call("display.list", json!({})).is_ok());

    drop(owner_a);
    drop(sibling_b);
    drop(lease);
    mgr.shutdown();
}
