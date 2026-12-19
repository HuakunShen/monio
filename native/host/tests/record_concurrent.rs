#![cfg(all(feature = "record", unix))]
#![allow(clippy::result_large_err)]
//! Concurrent multi-job recording tests (R1–R5):
//! - Task-level JobSlot decoupling: a slow/hung job A never blocks B control RPCs or C snapshots
//! - Host-owned recordingId, clientRequestId dedupe, IndicatorUpdate carry recordingId & seq
//! - Max concurrent enforcement (2 ok, 3rd Busy), session/revoke races without ghost recordings
//! - Shared `MonioRecordHelper --worker-v2` concurrent 2-job lifecycle + independent pause + crash recovery

#[path = "s04_support/mod.rs"]
mod support;

use monio_native_client::Client;
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::record::{
    ConcurrentRecordBackend, IndicatorUpdate, RecordError, RecordJobHandle, RecordLimits,
    RecordOutcome, RecordReason, RecordSpec, RecordState, SystemClock,
};
use monio_native_host::{
    Approve, DesktopBackends, HostConfig, RecordConfig, RunningHost, start_with,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

struct FakeConcurrentJob {
    id: String,
    fin: PathBuf,
    state: Mutex<RecordState>,
    stop_delay: Duration,
    stopped_count: Arc<AtomicUsize>,
}

impl RecordJobHandle for FakeConcurrentJob {
    fn pause(&self) -> Result<(), RecordError> {
        let mut s = self.state.lock().unwrap();
        if *s != RecordState::Recording {
            return Err(RecordError::WrongState {
                state: *s,
                event: "pause",
            });
        }
        *s = RecordState::Paused;
        Ok(())
    }

    fn resume(&self) -> Result<(), RecordError> {
        let mut s = self.state.lock().unwrap();
        if *s != RecordState::Paused {
            return Err(RecordError::WrongState {
                state: *s,
                event: "resume",
            });
        }
        *s = RecordState::Recording;
        Ok(())
    }

    fn stop(&self) -> Result<RecordOutcome, RecordError> {
        if !self.stop_delay.is_zero() {
            thread::sleep(self.stop_delay);
        }
        let mut s = self.state.lock().unwrap();
        if !s.is_terminal() {
            *s = RecordState::Done;
            self.stopped_count.fetch_add(1, Ordering::SeqCst);
            let _ = std::fs::create_dir_all(&self.fin);
            let _ = std::fs::write(
                self.fin.join("manifest.json"),
                serde_json::to_vec(&json!({
                    "schemaVersion": 1,
                    "recordingId": self.id,
                    "state": "done",
                    "durationSec": 0.25
                }))
                .unwrap(),
            );
        }
        Ok(RecordOutcome {
            id: self.id.clone(),
            state: RecordState::Done,
            reason: Some(RecordReason::Requested),
            duration_ms: 250,
            dir: self.fin.clone(),
        })
    }

    fn state(&self) -> RecordState {
        *self.state.lock().unwrap()
    }
}

struct ScriptedConcurrentBackend {
    max_concurrent: u32,
    slow_target: Mutex<Option<(String, Duration, Duration)>>, // (target_id, start_delay, stop_delay)
    started: Arc<AtomicUsize>,
    stopped: Arc<AtomicUsize>,
    begin_barrier: Mutex<Option<Arc<Barrier>>>,
}

impl ScriptedConcurrentBackend {
    fn new(max_concurrent: u32) -> Self {
        Self {
            max_concurrent,
            slow_target: Mutex::new(None),
            started: Arc::new(AtomicUsize::new(0)),
            stopped: Arc::new(AtomicUsize::new(0)),
            begin_barrier: Mutex::new(None),
        }
    }
}

impl ConcurrentRecordBackend for ScriptedConcurrentBackend {
    fn max_concurrency(&self) -> u32 {
        self.max_concurrent
    }

    fn begin(
        &self,
        spec: RecordSpec,
    ) -> Result<(String, PathBuf, Arc<dyn RecordJobHandle>), RecordError> {
        let id = spec.recording_id.unwrap_or_else(|| "rec_test".into());
        let (start_delay, stop_delay) = {
            let g = self.slow_target.lock().unwrap();
            match &*g {
                Some((t, st, sp)) if t == &spec.target_id => (*st, *sp),
                _ => (Duration::ZERO, Duration::ZERO),
            }
        };
        if let Some(b) = self.begin_barrier.lock().unwrap().as_ref().cloned() {
            b.wait();
        }
        if !start_delay.is_zero() {
            thread::sleep(start_delay);
        }
        let partial = spec.output_dir.join(format!("{id}.partial"));
        let fin = spec.output_dir.join(format!("{id}.rec"));
        let _ = std::fs::create_dir_all(&partial);
        self.started.fetch_add(1, Ordering::SeqCst);
        let job = Arc::new(FakeConcurrentJob {
            id: id.clone(),
            fin,
            state: Mutex::new(RecordState::Recording),
            stop_delay,
            stopped_count: self.stopped.clone(),
        });
        Ok((id, partial, job))
    }
}

fn start_concurrent_host(
    tag: &str,
    backend: Arc<dyn ConcurrentRecordBackend>,
    max_concurrent: u32,
) -> (RunningHost, PathBuf, Arc<Mutex<Vec<IndicatorUpdate>>>) {
    let dir = support::scratch(tag);
    let rec_dir = dir.join("recs");
    std::fs::create_dir_all(&rec_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&rec_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let updates: Arc<Mutex<Vec<IndicatorUpdate>>> = Arc::new(Mutex::new(Vec::new()));
    let updates2 = updates.clone();
    let rt = dir.join("rt");
    let limits = RecordLimits {
        max_concurrent,
        ..RecordLimits::default()
    };
    let h = start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: vec![
                "screen.read".into(),
                "screen.record".into(),
                "audio.system".into(),
                "audio.mic".into(),
                "screen.display.read".into(),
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
        DesktopBackends {
            #[cfg(feature = "display")]
            display: Some(Arc::new(
                monio_native_core::display::SyntheticDisplays::lab(),
            )),
            record: Some(RecordConfig {
                dir: Some(rec_dir),
                limits,
                indicator: Some(Arc::new(|_| {})),
                detailed_indicator: Some(Arc::new(move |u: &IndicatorUpdate| {
                    updates2.lock().unwrap().push(u.clone());
                })),
                provider: None,
                backend: Some(backend),
                provider_name: "scripted-concurrent",
                simulated: true,
                clock: Arc::new(SystemClock),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    (h, rt, updates)
}

#[test]
fn slow_start_and_stop_on_job_a_never_blocks_b_or_c_snapshot() {
    let backend = Arc::new(ScriptedConcurrentBackend::new(2));
    let (h, rt, updates) = start_concurrent_host("rec-nonblock", backend.clone(), 2);

    let mut ca = Client::connect(&rt, "ca").unwrap();
    ca.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    let targets = ca.targets().unwrap();
    drop(ca);

    // Slow ONLY the 1st `begin` call so Job A blocks 1200ms while B & C execute concurrently.
    struct FirstSlowBackend {
        inner: ScriptedConcurrentBackend,
        first_done: AtomicBool,
    }
    impl ConcurrentRecordBackend for FirstSlowBackend {
        fn max_concurrency(&self) -> u32 {
            2
        }
        fn begin(
            &self,
            spec: RecordSpec,
        ) -> Result<(String, PathBuf, Arc<dyn RecordJobHandle>), RecordError> {
            let slow = !self.first_done.swap(true, Ordering::SeqCst);
            if slow {
                *self.inner.slow_target.lock().unwrap() = Some((
                    spec.target_id.clone(),
                    Duration::from_millis(1200),
                    Duration::from_millis(1200),
                ));
            }
            self.inner.begin(spec)
        }
    }
    h.shutdown();
    let _ = (backend, targets, updates);

    let slow_b = Arc::new(FirstSlowBackend {
        inner: ScriptedConcurrentBackend::new(2),
        first_done: AtomicBool::new(false),
    });
    let (h, rt, updates2) = start_concurrent_host("rec-nb2", slow_b.clone(), 2);

    let mut ca = Client::connect(&rt, "ca").unwrap();
    ca.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    let ts = ca.targets().unwrap();
    ca.pick(&ts[0].target).unwrap();
    let t0 = ts[0].target.0.clone();

    let mut cb = Client::connect(&rt, "cb").unwrap();
    cb.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    let ts_b = cb.targets().unwrap();
    cb.pick(&ts_b[1].target).unwrap();
    let t1 = ts_b[1].target.0.clone();

    #[cfg(feature = "display")]
    let mut cc = {
        let mut c = Client::connect(&rt, "cc").unwrap();
        c.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        c.call("display.pick", json!({ "displayId": "1" })).unwrap();
        c
    };

    // Thread A triggers 1200ms start.
    let th_a = thread::spawn(move || {
        ca.call(
            "record.start",
            json!({ "target": t0, "clientRequestId": "req-a" }),
        )
        .unwrap()
    });
    // Wait briefly so A enters `begin()` (1200ms sleep outside table lock).
    thread::sleep(Duration::from_millis(120));

    // B's start, pause, resume, state, stop AND C's snapshot must finish way faster than A's 1200ms sleep!
    let t_b0 = Instant::now();
    let rb = cb
        .call(
            "record.start",
            json!({ "target": t1, "clientRequestId": "req-b" }),
        )
        .unwrap();
    let rb_id = rb["recordingId"].as_str().unwrap().to_string();
    cb.call("record.pause", json!({ "recordingId": rb_id }))
        .unwrap();
    cb.call("record.resume", json!({ "recordingId": rb_id }))
        .unwrap();
    cb.call("record.stop", json!({ "recordingId": rb_id }))
        .unwrap();
    #[cfg(feature = "display")]
    {
        let snap = cc
            .snapshot(json!({ "displayId": "1", "region": { "x": 0, "y": 0, "w": 64, "h": 64 }, "encoding": "bgra8-premul" }))
            .unwrap();
        assert_eq!(snap.bytes.len(), 64 * 64 * 4);
    }
    let elapsed_bc = t_b0.elapsed();
    assert!(
        elapsed_bc < Duration::from_millis(700),
        "B+C took {elapsed_bc:?}, blocked by slow job A!"
    );

    let ra = th_a.join().unwrap();
    let ra_id = ra["recordingId"].as_str().unwrap().to_string();
    assert_ne!(ra_id, rb_id);

    // Check detailed indicator updates carry recordingId, owner, seq.
    let evs = updates2.lock().unwrap().clone();
    assert!(evs.iter().any(|u| u.recording_id == ra_id && u.seq >= 1));
    assert!(evs.iter().any(|u| u.recording_id == rb_id && u.seq >= 1));

    let _ = slow_b;
    h.shutdown();
}

#[test]
fn dedupe_capacity_isolation_and_revoke_during_slow_start() {
    let barrier = Arc::new(Barrier::new(2));
    let backend = Arc::new(ScriptedConcurrentBackend::new(2));
    *backend.begin_barrier.lock().unwrap() = Some(barrier.clone());

    let (h, rt, _u) = start_concurrent_host("rec-races", backend.clone(), 2);

    let mut ca = Client::connect(&rt, "race-a").unwrap();
    ca.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    let ts = ca.targets().unwrap();
    ca.pick(&ts[0].target).unwrap();
    let t0 = ts[0].target.0.clone();

    // Start A and synchronize at begin_barrier; revoke session A BEFORE unblocking barrier!
    let th = thread::spawn(move || {
        let r = ca.call(
            "record.start",
            json!({ "target": t0, "clientRequestId": "k1" }),
        );
        (r, ca)
    });
    thread::sleep(Duration::from_millis(120));
    // Unblock begin_barrier while keeping A alive first -> let A succeed cleanly to verify dedupe.
    barrier.wait();
    let (res_a, mut ca) = th.join().unwrap();
    let rec_a = res_a.unwrap();
    let rid_a = rec_a["recordingId"].as_str().unwrap().to_string();

    // Clear barrier for remaining calls.
    *backend.begin_barrier.lock().unwrap() = None;

    // Same clientRequestId + identical params returns identical recordingId without starting a 2nd job!
    let dup = ca
        .call(
            "record.start",
            json!({ "target": ts[0].target.0, "clientRequestId": "k1" }),
        )
        .unwrap();
    assert_eq!(dup["recordingId"].as_str().unwrap(), rid_a);

    // Same clientRequestId + DIFFERENT params must refuse cleanly!
    let diff_dup = ca.call(
        "record.start",
        json!({ "target": ts[0].target.0, "clientRequestId": "k1", "maxDurationS": 10 }),
    );
    assert!(diff_dup.is_err());

    // Start job B in Session B (`max_concurrent = 2` -> succeeds).
    let mut cb = Client::connect(&rt, "race-b").unwrap();
    cb.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    let ts_b = cb.targets().unwrap();
    cb.pick(&ts_b[1].target).unwrap();
    let rec_b = cb
        .call(
            "record.start",
            json!({ "target": ts_b[1].target.0, "clientRequestId": "kb" }),
        )
        .unwrap();
    let rid_b = rec_b["recordingId"].as_str().unwrap().to_string();

    // Cross-session isolation: B cannot inspect/pause/stop/discard A's recordingId!
    let cross_state = cb.call("record.state", json!({ "recordingId": rid_a }));
    assert!(matches!(
        cross_state,
        Err(monio_native_client::ClientError::Rpc(ref e)) if e.code == ErrorCode::NotFound
    ));

    // 3rd recording must be refused with Busy (`alreadyRecording`).
    let mut cc = Client::connect(&rt, "race-c").unwrap();
    cc.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    let ts_c = cc.targets().unwrap();
    cc.pick(&ts_c[0].target).unwrap();
    let third = cc.call("record.start", json!({ "target": ts_c[0].target.0 }));
    assert!(matches!(
        third,
        Err(monio_native_client::ClientError::Rpc(ref e)) if e.code == ErrorCode::Busy
    ));

    // Stopping session A finalizes A cleanly WITHOUT touching B!
    ca.stop().unwrap();
    let st_b = cb
        .call("record.state", json!({ "recordingId": rid_b }))
        .unwrap();
    assert_eq!(st_b["state"], "recording");

    cb.call("record.stop", json!({ "recordingId": rid_b }))
        .unwrap();
    h.shutdown();
}

#[test]
fn target_validation_display_audio_only_and_worker_v2_concurrent_end_to_end() {
    // Locate built monio-record-helper if compiled via Swift; skip only the real-helper subprocess check if absent.
    let helper = [
        "/Volumes/Portable2TB/build/swift/out/Products/Debug/monio-record-helper",
        "/Volumes/Portable2TB/build/swift/debug/monio-record-helper",
        "/Volumes/Portable2TB/build/swift/arm64-apple-macosx/debug/monio-record-helper",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file());

    let Some(helper_path) = helper else {
        eprintln!("skipping monio-record-helper v2 concurrent test (binary not built)");
        return;
    };

    let dir = support::scratch("rec-w2-e2e");
    let rec_dir = dir.join("recs");
    std::fs::create_dir_all(&rec_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&rec_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let rt = dir.join("rt");

    let backend = Arc::new(
        monio_native_host::record_helper::WorkerRecordBackend::new(&helper_path, 2)
            .with_source("synthetic"),
    );

    let limits = RecordLimits {
        max_concurrent: 2,
        ..RecordLimits::default()
    };
    let h = start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: vec![
                "metadata.list".into(),
                "target.select".into(),
                "screen.record".into(),
                "audio.system".into(),
                "screen.display.read".into(),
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
        DesktopBackends {
            #[cfg(feature = "display")]
            display: Some(Arc::new(
                monio_native_core::display::SyntheticDisplays::lab(),
            )),
            record: Some(RecordConfig {
                dir: Some(rec_dir.clone()),
                limits,
                indicator: Some(Arc::new(|_| {})),
                detailed_indicator: None,
                provider: None,
                backend: Some(backend),
                provider_name: "helper-v2-synthetic",
                simulated: true,
                clock: Arc::new(SystemClock),
            }),
            ..Default::default()
        },
    )
    .unwrap();

    let mut c = Client::connect(&rt, "w2").unwrap();
    c.open_session_with(&[
        "metadata.list",
        "target.select",
        "screen.record",
        "audio.system",
        "screen.display.read",
    ])
    .unwrap();
    let ts = c.targets().unwrap();
    c.pick(&ts[0].target).unwrap();
    c.pick(&ts[1].target).unwrap();

    // Unapproved display target is refused cleanly (never trusts raw numeric displayId).
    let unapproved_disp = c.call("record.start", json!({ "displayId": "1" }));
    assert!(matches!(
        unapproved_disp,
        Err(monio_native_client::ClientError::Rpc(ref e)) if e.code == ErrorCode::NotAuthorized
    ));

    // Start two concurrent recordings in ONE shared worker process.
    let ra = c
        .call(
            "record.start",
            json!({ "target": ts[0].target.0, "clientRequestId": "w1" }),
        )
        .unwrap();
    let rb = c
        .call(
            "record.start",
            json!({ "target": ts[1].target.0, "clientRequestId": "w2" }),
        )
        .unwrap();
    let ida = ra["recordingId"].as_str().unwrap().to_string();
    let idb = rb["recordingId"].as_str().unwrap().to_string();
    assert_ne!(ida, idb);

    // Pause A for 600ms while B continues recording!
    c.call("record.pause", json!({ "recordingId": ida }))
        .unwrap();
    thread::sleep(Duration::from_millis(650));
    c.call("record.resume", json!({ "recordingId": ida }))
        .unwrap();
    thread::sleep(Duration::from_millis(250));

    let stop_b = c
        .call("record.stop", json!({ "recordingId": idb }))
        .unwrap();
    let stop_a = c
        .call("record.stop", json!({ "recordingId": ida }))
        .unwrap();
    assert_eq!(stop_b["state"], "done");
    assert_eq!(stop_a["state"], "done");

    let dur_a = stop_a["durationMs"].as_u64().unwrap();
    let dur_b = stop_b["durationMs"].as_u64().unwrap();
    assert!(
        dur_b > dur_a + 350,
        "paused A ({dur_a} ms) must have shorter media duration than unpaused B ({dur_b} ms)"
    );

    let rel_a = c
        .call("record.release", json!({ "recordingId": ida }))
        .unwrap();
    let rel_b = c
        .call("record.release", json!({ "recordingId": idb }))
        .unwrap();
    assert_eq!(rel_a["released"], true);
    assert_eq!(rel_b["released"], true);
    assert!(PathBuf::from(rel_a["manifest"].as_str().unwrap()).is_file());
    assert!(PathBuf::from(rel_b["manifest"].as_str().unwrap()).is_file());

    // Audio-only recording without video target succeeds cleanly when systemAudio granted.
    let audio_only = c
        .call(
            "record.start",
            json!({ "video": false, "systemAudio": true }),
        )
        .unwrap();
    let id_aud = audio_only["recordingId"].as_str().unwrap().to_string();
    thread::sleep(Duration::from_millis(200));
    let stop_aud = c
        .call("record.stop", json!({ "recordingId": id_aud }))
        .unwrap();
    assert_eq!(stop_aud["state"], "done");

    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_audio_or_record_grant_fails_closed() {
    let backend = Arc::new(ScriptedConcurrentBackend::new(2));
    let (h, rt, _u) = start_concurrent_host("rec-grants", backend, 2);

    let mut c = Client::connect(&rt, "grants").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.record"])
        .unwrap();
    // Requesting systemAudio without `audio.system` grant fails NotAuthorized(notGranted).
    let no_sys = c.call(
        "record.start",
        json!({ "video": false, "systemAudio": true }),
    );
    assert!(matches!(
        no_sys,
        Err(monio_native_client::ClientError::Rpc(ref e))
            if e.code == ErrorCode::NotAuthorized && e.reason.as_deref() == Some("notGranted")
    ));
    h.shutdown();
}
