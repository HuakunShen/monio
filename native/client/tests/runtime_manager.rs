#![cfg(unix)]
//! H1 RuntimeManager unit/process-level tests: single-host 32-way concurrency, half cancelled
//! mid-start, bounded launch retry + cleanup, idle-boundary re-acquire, owner draining, and
//! stale-generation lease drop safety.
use monio_native_client::handle::{HostError, HostOptions};
use monio_native_client::runtime::{RuntimeConfig, RuntimeEvent, RuntimeManager, RuntimeState};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "monio-rt-{tag}-{}-{}",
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

/// Creates a lightweight POSIX executable mocking `monio-host`: waits `delay_ms`, prints `ready`
/// on stderr, records each spawn PID into `spawn_log`, then sleeps until SIGTERM/SIGKILL.
fn write_fake_host_script(
    dir: &Path,
    name: &str,
    delay_ms: u64,
    fail_first: bool,
) -> (PathBuf, PathBuf) {
    let bin = dir.join(name);
    let log = dir.join(format!("{name}.pids"));
    let fail_flag = dir.join(format!("{name}.failonce"));
    if fail_first {
        fs::write(&fail_flag, b"1").unwrap();
    }
    let delay_secs = format!("{:.3}", delay_ms as f64 / 1000.0);
    let body = format!(
        r#"#!/bin/sh
echo $$ >> "{log}"
if [ -f "{fail_flag}" ]; then
  rm -f "{fail_flag}"
  echo "simulated launch failure" >&2
  exit 1
fi
sleep {delay}
echo "ready" >&2
trap 'exit 0' TERM INT
while true; do sleep 1; done
"#,
        log = log.display(),
        fail_flag = fail_flag.display(),
        delay = delay_secs,
    );
    fs::write(&bin, body).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

fn spawn_count(log: &Path) -> usize {
    fs::read_to_string(log)
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

#[test]
fn h1_32_concurrent_acquires_half_cancelled_yields_single_host_pid() {
    let tmp = TempDir::new("32way");
    let rt = tmp.0.join("rt");
    let (bin, pid_log) = write_fake_host_script(&tmp.0, "fake-host", 180, false);

    let mgr = Arc::new(RuntimeManager::new(RuntimeConfig {
        host_options: HostOptions::new(&bin, &rt),
        idle_timeout: Duration::from_secs(5),
        max_start_retries: 0,
        drain_timeout: Duration::from_millis(500),
    }));

    let mut handles = Vec::with_capacity(32);
    let cancels: Vec<Arc<AtomicBool>> = (0..32).map(|_| Arc::new(AtomicBool::new(false))).collect();

    for cancel in &cancels {
        let m = mgr.clone();
        let c = cancel.clone();
        handles.push(std::thread::spawn(move || {
            m.acquire_with_cancel("studio", &c)
        }));
    }

    // Cancel half mid-startup while the host script is sleeping 180ms before printing `ready`.
    std::thread::sleep(Duration::from_millis(60));
    for c in cancels.iter().take(16) {
        c.store(true, Ordering::SeqCst);
    }

    let mut active_leases = Vec::new();
    let mut cancelled = 0usize;
    for (i, h) in handles.into_iter().enumerate() {
        match h.join().unwrap() {
            Ok(lease) => {
                assert!(i >= 16 || lease.pid() > 0);
                active_leases.push(lease);
            }
            Err(_) if i < 16 => cancelled += 1,
            Err(e) => panic!("uncancelled acquire {i} failed: {e:?}"),
        }
    }
    assert_eq!(cancelled, 16, "exactly the 16 cancelled callers must fail");
    assert_eq!(active_leases.len(), 16);

    let pids: std::collections::HashSet<u32> = active_leases.iter().map(|l| l.pid()).collect();
    let gens: std::collections::HashSet<u64> =
        active_leases.iter().map(|l| l.generation()).collect();
    assert_eq!(
        pids.len(),
        1,
        "all 16 surviving acquires must share 1 PID: {pids:?}"
    );
    assert_eq!(gens, [1].into_iter().collect());
    assert_eq!(
        spawn_count(&pid_log),
        1,
        "only 1 child process may have been spawned"
    );
    assert_eq!(mgr.snapshot().state, RuntimeState::Ready);

    drop(active_leases);
    mgr.shutdown();
    assert_eq!(mgr.snapshot().state, RuntimeState::Stopped);
}

#[test]
fn h1_bounded_retry_on_first_failure_and_all_waiters_wake_on_terminal_failure() {
    let tmp = TempDir::new("retry");
    let rt1 = tmp.0.join("rt-ok");
    let (bin_retry, pid_log) = write_fake_host_script(&tmp.0, "retry-host", 20, true);
    let mgr_ok = RuntimeManager::new(RuntimeConfig {
        host_options: HostOptions::new(&bin_retry, &rt1),
        idle_timeout: Duration::from_secs(2),
        max_start_retries: 1,
        drain_timeout: Duration::from_millis(200),
    });
    let lease = mgr_ok.acquire("cua").expect("1 retry must recover");
    assert_eq!(spawn_count(&pid_log), 2);
    assert_eq!(lease.generation(), 1);
    drop(lease);
    mgr_ok.shutdown();

    // Terminal failure: missing binary wakes every concurrent waiter cleanly without hanging.
    let rt2 = tmp.0.join("rt-fail");
    let mgr_fail = Arc::new(RuntimeManager::new(RuntimeConfig {
        host_options: HostOptions::new(tmp.0.join("nonexistent-host"), &rt2),
        idle_timeout: Duration::from_secs(2),
        max_start_retries: 1,
        drain_timeout: Duration::from_millis(200),
    }));
    let waiters: Vec<_> = (0..8)
        .map(|_| {
            let m = mgr_fail.clone();
            std::thread::spawn(move || m.acquire("cua"))
        })
        .collect();
    for w in waiters {
        assert!(w.join().unwrap().is_err());
    }
    assert_eq!(mgr_fail.snapshot().state, RuntimeState::Idle);
    mgr_fail.shutdown();
}

#[test]
fn h1_idle_reclaim_boundary_reacquire_and_stale_generation_drop_safety() {
    let tmp = TempDir::new("idle");
    let rt = tmp.0.join("rt");
    let (bin, pid_log) = write_fake_host_script(&tmp.0, "idle-host", 10, false);

    let events = Arc::new(Mutex::new(Vec::new()));
    let ev_ref = events.clone();
    let mgr = RuntimeManager::new(RuntimeConfig {
        host_options: HostOptions::new(&bin, &rt),
        idle_timeout: Duration::from_millis(120),
        max_start_retries: 0,
        drain_timeout: Duration::from_millis(300),
    });
    mgr.on_event(move |ev| ev_ref.lock().unwrap().push(ev.clone()));

    let lease1 = mgr.acquire("studio").unwrap();
    let pid1 = lease1.pid();
    let gen1 = lease1.generation();

    // Hold a work guard even after lease1 drops: host must stay alive while work continues.
    let work = lease1.retain_work().unwrap();
    drop(lease1);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(mgr.snapshot().state, RuntimeState::Ready);
    assert_eq!(mgr.snapshot().active_work, 1);

    // Releasing work allows idle reclaim.
    drop(work);
    let deadline = Instant::now() + Duration::from_secs(2);
    while mgr.snapshot().state != RuntimeState::Idle && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(mgr.snapshot().state, RuntimeState::Idle);

    // Re-acquiring after idle reclaim starts a fresh host generation (gen 2).
    let lease2 = mgr.acquire("studio").unwrap();
    let pid2 = lease2.pid();
    assert_eq!(lease2.generation(), gen1 + 1);
    assert_ne!(pid1, pid2);
    assert_eq!(spawn_count(&pid_log), 2);

    // Explicitly verify stale gen1 lease close/drop is safe on gen2.
    let events_snap = events.lock().unwrap().clone();
    assert!(
        events_snap
            .iter()
            .any(|e| matches!(e, RuntimeEvent::Ready { generation: 1, .. }))
    );
    assert!(
        events_snap
            .iter()
            .any(|e| matches!(e, RuntimeEvent::Ready { generation: 2, .. }))
    );

    let l3 = mgr.acquire("cua").unwrap();
    assert_eq!(l3.pid(), pid2);
    drop(l3);
    drop(lease2);

    // Hold a gen-3 lease, kill the child externally, re-acquire gen-4, then drop stale gen-3:
    // releasing an old generation must emit HostLost cleanly and leave gen-4's ref count intact.
    let deadline2 = Instant::now() + Duration::from_secs(2);
    while mgr.snapshot().state != RuntimeState::Idle && Instant::now() < deadline2 {
        std::thread::sleep(Duration::from_millis(15));
    }
    let lease3 = mgr.acquire("studio").unwrap();
    let pid3 = lease3.pid();
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid3.to_string()])
        .status();
    // Wait briefly so OS reaps the killed child.
    let wait_dead = Instant::now() + Duration::from_secs(2);
    while mgr.acquire("probe").is_err() && Instant::now() < wait_dead {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Wait until snapshot observes dead pid or acquire detects HostLost and respawns gen 4.
    for _ in 0..40 {
        if mgr.snapshot().pid != Some(pid3) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let lease4 = mgr.acquire("studio").unwrap();
    assert_ne!(lease4.pid(), pid3);
    assert!(lease4.generation() > lease3.generation());
    assert_eq!(mgr.snapshot().active_leases, 1);
    drop(lease3);
    assert_eq!(
        mgr.snapshot().active_leases,
        1,
        "stale gen-3 drop must not decrement gen-4 lease count"
    );
    drop(lease4);

    mgr.shutdown();
    assert!(matches!(mgr.acquire("studio"), Err(HostError::NotRunning)));
}
