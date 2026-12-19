#![cfg(all(unix, feature = "record"))]
//! Slice R4: the REAL `monio-record-helper` child behind the real host, SYNTHETIC frames (no capture, no permission).
//! Needs the Swift product built: `cd swift && swift build --product monio-record-helper` and either
//! `MONIO_RECORD_HELPER=/abs/path/monio-record-helper` or the default `swift/.build/debug` location
//! (also `$MONIO_BUILD_DIR/monio-swift/debug`). A missing helper FAILS the tests (never silently skipped).
//! Media is checked with `ffprobe` when installed (stated in each assertion message), else with an `ftyp` box check.
//! Recordings stay under 1 s: the R3 `MovieWriter` has a known flake once a fragmented mp4 crosses its 1 s fragment
//! boundary (see native/README.md, R4), so these tests do not depend on it.
#[path = "record_support/mod.rs"]
mod support;

#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::Client;
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::record::{IndicatorEvent, IndicatorHook, RecordLimits};
use monio_native_host::{
    Approve, DesktopBackends, HelperRecorder, HelperTimeouts, HostConfig, RecordConfig,
    SharedRecorder, start_with,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::*;

fn helper_path() -> PathBuf {
    if let Ok(p) = std::env::var("MONIO_RECORD_HELPER") {
        return PathBuf::from(p);
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut cands = vec![here.join("../../swift/.build/debug/monio-record-helper")];
    if let Ok(b) = std::env::var("MONIO_BUILD_DIR") {
        cands.push(PathBuf::from(b).join("monio-swift/debug/monio-record-helper"));
    }
    cands.into_iter().find(|p| p.is_file()).expect(
        "monio-record-helper not found: set MONIO_RECORD_HELPER (see the header of this file)",
    )
}

fn spawn(rt: &Path, rec: &Path) -> (HostChild, BufReader<ChildStderr>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", "all"])
        .args(["--grant", "screen.read,screen.record,audio.system"])
        .args(["--record-helper", helper_path().to_str().unwrap()])
        .args(["--recordings-dir", rec.to_str().unwrap()])
        .args([
            "--record-indicator",
            "stderr",
            "--record-min-free-bytes",
            "1",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0, "host exited early");
    }
    (child, r)
}

fn children(pid: u32) -> Vec<i32> {
    let o = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn wait_gone(pid: i32, what: &str) {
    let end = Instant::now() + Duration::from_secs(15);
    while alive(pid) {
        assert!(Instant::now() < end, "{what}: pid {pid} is still running");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn the_helper(host: &HostChild) -> i32 {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(p) = children(host.id()).first() {
            return *p;
        }
        assert!(Instant::now() < end, "no helper child appeared");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `(stream kinds, duration seconds)` by ffprobe; None when ffprobe is not installed.
fn probe(p: &Path) -> Option<(Vec<String>, f64)> {
    let o = Command::new("ffprobe")
        .args(["-v", "error", "-of", "json"])
        .args(["-show_entries", "stream=codec_type:format=duration"])
        .arg(p)
        .output()
        .ok()?;
    assert!(
        o.status.success(),
        "ffprobe could not open {p:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let kinds = v["streams"]
        .as_array()?
        .iter()
        .filter_map(|s| s["codec_type"].as_str().map(String::from))
        .collect();
    Some((kinds, v["format"]["duration"].as_str()?.parse().ok()?))
}

fn assert_mp4(p: &Path, want: &[&str]) -> String {
    match probe(p) {
        Some((kinds, dur)) => {
            for w in want {
                assert!(
                    kinds.iter().any(|k| k == w),
                    "ffprobe: {w} track missing in {kinds:?}"
                );
            }
            assert!(dur > 0.2 && dur < 2.5, "ffprobe duration {dur}");
            "ffprobe".into()
        }
        None => {
            let b = std::fs::read(p).unwrap();
            assert!(b.len() > 1000 && &b[4..8] == b"ftyp", "not an mp4");
            "ftyp-check (ffprobe not installed)".into()
        }
    }
}

fn record_dirs(rec: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    (entries(rec, "rec"), entries(rec, "partial"))
}

#[test]
fn flags_are_validated_and_describe_reports_a_helper_that_is_not_running_yet() {
    let base = scratch("flags");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    for (args, code) in [
        (vec!["--record-helper", "relative/helper"], 2),
        (
            vec![
                "--record-helper",
                "/no/such/monio-record-helper",
                "--recordings-dir",
                rec.to_str().unwrap(),
            ],
            3,
        ),
        (
            vec![
                "--record-helper",
                "/bin/echo",
                "--record-provider",
                "synthetic",
            ],
            2,
        ),
    ] {
        let o = Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(
            o.status.code(),
            Some(code),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    let (mut h, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "d").unwrap();
    let d = c.describe().unwrap();
    let g = group(&d, "record");
    assert_eq!(
        (
            g["state"].as_str(),
            g["provider"].as_str(),
            g["simulated"].as_bool()
        ),
        (Some("available"), Some("helper-synthetic"), Some(true)),
        "{g}"
    );
    ready(&mut c);
    assert!(
        children(h.id()).is_empty(),
        "no helper process before record.start"
    );
    assert_eq!(
        std::fs::read_dir(&rec).unwrap().count(),
        1,
        "only owner.lock before record.start"
    );
    drop(c);
    h.kill().unwrap();
    h.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn start_pause_resume_stop_release_over_the_real_socket_yields_a_valid_rec() {
    let base = scratch("full");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "full").unwrap();
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    assert_eq!(id.len(), 32, "random 128-bit ids come from the provider");
    let helper = the_helper(&host);
    std::thread::sleep(Duration::from_millis(400));
    let p = c.call("record.pause", json!({"recordingId": id})).unwrap();
    assert_eq!(p["state"], "paused", "{p}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        c.call("record.resume", json!({"recordingId": id})).unwrap()["state"],
        "recording"
    );
    std::thread::sleep(Duration::from_millis(300));
    let s = c.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(
        (s["state"].as_str(), s["reason"].as_str()),
        (Some("done"), Some("requested")),
        "{s}"
    );
    let (recs, parts) = record_dirs(&rec);
    assert_eq!((recs.len(), parts.len()), (1, 0), "{recs:?} {parts:?}");
    let r = c
        .call("record.release", json!({"recordingId": id}))
        .unwrap();
    let dir = PathBuf::from(r["dir"].as_str().unwrap());
    assert_eq!(dir, rec.join(format!("{id}.rec")));
    let m = manifest(&dir);
    let raw = raw_manifest(&dir);
    assert_eq!(
        (raw["complete"].as_bool(), raw["state"].as_str()),
        (Some(true), Some("done")),
        "{raw}"
    );
    assert_eq!(m.recording_id, id);
    assert_eq!(
        raw["segments"].as_array().unwrap().len(),
        2,
        "one pause splits the timeline in two segments: {raw}"
    );
    let paused = raw["pausedSec"].as_f64().unwrap();
    assert!((0.1..0.5).contains(&paused), "pausedSec {paused}");
    let how = assert_mp4(&dir.join("video.mp4"), &["video"]);
    eprintln!("mp4 checked with {how}");
    wait_gone(helper, "helper after stop");
    assert!(children(host.id()).is_empty());
    drop(c);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn system_audio_adds_an_audio_track() {
    let base = scratch("audio");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "audio").unwrap();
    let t = ready(&mut c);
    let r = c
        .call("record.start", json!({"target": t, "systemAudio": true}))
        .unwrap();
    let id = r["recordingId"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        c.call("record.stop", json!({"recordingId": id})).unwrap()["state"],
        "done"
    );
    let dir = rec.join(format!("{id}.rec"));
    let how = assert_mp4(&dir.join("video.mp4"), &["video", "audio"]);
    eprintln!("mp4+audio checked with {how}");
    assert_eq!(m_tracks(&dir), 2);
    drop(c);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn separate_cursor_writes_a_pointer_track_and_marks_the_video() {
    let base = scratch("separate");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "sep").unwrap();
    let t = ready(&mut c);
    let r = c
        .call("record.start", json!({"target": t, "cursor": "separate"}))
        .unwrap();
    assert_eq!(
        (r["state"].as_str(), r["cursor"].as_str()),
        (Some("recording"), Some("separate")),
        "{r}"
    );
    let id = r["recordingId"].as_str().unwrap().to_string();
    let helper = the_helper(&host);
    std::thread::sleep(Duration::from_millis(600));
    let s = c.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(
        (s["state"].as_str(), s["cursor"].as_str()),
        (Some("done"), Some("separate")),
        "{s}"
    );
    let dir = rec.join(format!("{id}.rec"));
    assert!(dir.is_dir(), "finished recording: {:?}", record_dirs(&rec));
    let m = manifest(&dir);
    let video = m
        .tracks
        .iter()
        .find(|t| t.kind == monio_record_manifest::TrackKind::Video)
        .expect("video track");
    assert_eq!(
        video.cursor_in_video,
        Some(false),
        "the video pixels carry no cursor"
    );
    let pointer = m
        .tracks
        .iter()
        .find(|t| t.kind == monio_record_manifest::TrackKind::Pointer)
        .expect("pointer track in the manifest");
    assert_eq!(pointer.file, "pointer.json");
    assert_eq!(
        pointer.coordinate_space.as_deref(),
        Some("captureNormalized"),
        "{pointer:?}"
    );
    assert_eq!(pointer.include_clicks, Some(true), "{pointer:?}");
    assert_eq!(pointer.include_keys, Some(false), "{pointer:?}");
    let sidecar = monio_record_manifest::PointerTrackSidecar::from_json_slice(
        &std::fs::read(dir.join("pointer.json")).unwrap(),
    )
    .unwrap();
    assert!(
        sidecar.problems().is_empty(),
        "sidecar problems: {:?}",
        sidecar.problems()
    );
    assert_eq!(sidecar.coordinate_space, "captureNormalized");
    assert!(sidecar.include_clicks);
    assert!(!sidecar.include_keys, "the sampler never records keys");
    assert!(!sidecar.samples.is_empty(), "pointer samples were written");
    assert_eq!(pointer.sample_count, Some(sidecar.samples.len() as u64));
    let space = sidecar.space.as_ref().expect("capture space");
    assert_eq!(space.kind, "synthetic", "{space:?}");
    assert!(space.width_pt > 0.0 && space.height_pt > 0.0, "{space:?}");
    assert!(
        sidecar
            .sample_hz
            .is_some_and(|hz| (30.0..=125.0).contains(&hz)),
        "sampleHz {:?}",
        sidecar.sample_hz
    );
    for smp in &sidecar.samples {
        assert!(
            (0.0..=1.0).contains(&smp.x) && (0.0..=1.0).contains(&smp.y),
            "normalized position: {smp:?}"
        );
    }
    if let Some(clicks) = &sidecar.clicks {
        for cl in clicks {
            assert!(
                (0.0..=1.0).contains(&cl.x) && (0.0..=1.0).contains(&cl.y),
                "normalized click: {cl:?}"
            );
        }
    }
    let how = assert_mp4(&dir.join("video.mp4"), &["video"]);
    eprintln!("separate cursor recording checked with {how}");
    wait_gone(helper, "helper after stop");
    drop(c);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn default_start_has_no_pointer_track() {
    let base = scratch("nopointer");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "def").unwrap();
    let t = ready(&mut c);
    let r = c.call("record.start", json!({"target": t})).unwrap();
    assert_eq!(
        (r["state"].as_str(), r["cursor"].as_str()),
        (Some("recording"), Some("embedded")),
        "{r}"
    );
    let id = r["recordingId"].as_str().unwrap().to_string();
    let helper = the_helper(&host);
    std::thread::sleep(Duration::from_millis(600));
    let s = c.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(
        (s["state"].as_str(), s["cursor"].as_str()),
        (Some("done"), Some("embedded")),
        "{s}"
    );
    let dir = rec.join(format!("{id}.rec"));
    assert!(dir.is_dir(), "finished recording: {:?}", record_dirs(&rec));
    let m = manifest(&dir);
    assert!(
        m.tracks
            .iter()
            .all(|t| t.kind != monio_record_manifest::TrackKind::Pointer),
        "default start writes no pointer track: {:?}",
        m.tracks
    );
    let video = m
        .tracks
        .iter()
        .find(|t| t.kind == monio_record_manifest::TrackKind::Video)
        .expect("video track");
    assert_eq!(
        video.cursor_in_video, None,
        "default start leaves the manifest as before (cursor in the video, key absent)"
    );
    assert!(
        !dir.join("pointer.json").exists(),
        "no pointer sidecar file on a default start"
    );
    let how = assert_mp4(&dir.join("video.mp4"), &["video"]);
    eprintln!("default recording checked with {how}");
    wait_gone(helper, "helper after stop");
    drop(c);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

fn m_tracks(dir: &Path) -> usize {
    manifest(dir).tracks.len()
}

#[test]
fn two_recordings_in_a_row_get_different_random_ids_and_a_fresh_helper() {
    let base = scratch("twice");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "twice").unwrap();
    let t = ready(&mut c);
    let mut ids = vec![];
    let mut pids = vec![];
    for _ in 0..2 {
        let id = start_rec(&mut c, &t);
        pids.push(the_helper(&host));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            c.call("record.stop", json!({"recordingId": id})).unwrap()["state"],
            "done"
        );
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
    assert_ne!(pids[0], pids[1], "one helper process per recording");
    wait_gone(pids[0], "first helper");
    assert_eq!(entries(&rec, "rec").len(), 2);
    drop(c);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn kill9_of_the_helper_mid_recording_fails_closed_and_keeps_a_recoverable_partial() {
    let base = scratch("khelper");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "kh").unwrap();
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let helper = the_helper(&host);
    std::thread::sleep(Duration::from_millis(500));
    // SAFETY: SIGKILL to the helper child this test's host started.
    unsafe { libc::kill(helper, libc::SIGKILL) };
    eventually("record.state becomes failed", || {
        state(&mut c, &id)["state"] == "failed"
    });
    let st = state(&mut c, &id);
    assert_eq!(st["reason"], "crash", "{st}");
    let (recs, parts) = record_dirs(&rec);
    assert!(recs.is_empty(), "never a .rec without a finalize: {recs:?}");
    assert_eq!(
        parts,
        vec![rec.join(format!("{id}.partial"))],
        "the partial is kept"
    );
    assert!(
        rec.join(format!("{id}.partial/video.mp4")).is_file(),
        "footage file is there for recovery"
    );
    // The host is still usable: a new recording gets a new id, then the failed one can be discarded.
    let id2 = start_rec(&mut c, &t);
    assert_ne!(id, id2);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        c.call("record.stop", json!({"recordingId": id2})).unwrap()["state"],
        "done"
    );
    let d = c
        .call("record.discard", json!({"recordingId": id}))
        .unwrap();
    assert_eq!(d["discarded"], true);
    assert!(!rec.join(format!("{id}.partial")).exists());
    drop(c);
    host.kill().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn kill9_of_the_host_makes_the_helper_finalize_and_exit_by_itself() {
    let base = scratch("khost");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let (mut host, _e) = spawn(&rt, &rec);
    let mut c = Client::connect(&rt, "kho").unwrap();
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let helper = the_helper(&host);
    std::thread::sleep(Duration::from_millis(600));
    host.kill().unwrap(); // SIGKILL: no shutdown path runs
    host.wait().unwrap();
    drop(c);
    wait_gone(helper, "helper after the host was killed");
    let dir = rec.join(format!("{id}.rec"));
    assert!(
        dir.is_dir(),
        "the helper finalized on stdin close: {:?}",
        record_dirs(&rec)
    );
    assert!(
        entries(&rec, "partial").is_empty(),
        "no partial left behind"
    );
    let how = assert_mp4(&dir.join("video.mp4"), &["video"]);
    eprintln!("host-death recording checked with {how}");
    let raw = raw_manifest(&dir);
    assert_eq!(
        (raw["complete"].as_bool(), raw["reason"].as_str()),
        (Some(true), Some("hostExit")),
        "{raw}"
    );
    let _ = std::fs::remove_dir_all(base);
}

// ---- in-process hosts with a custom provider (fake hung helpers; real helper for shutdown)

struct Rig {
    host: Option<monio_native_host::RunningHost>,
    rt: PathBuf,
    rec: PathBuf,
    base: PathBuf,
    events: Arc<Mutex<Vec<IndicatorEvent>>>,
}

fn rig(tag: &str, rec_provider: HelperRecorder) -> Rig {
    let base = scratch(tag);
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let events = Arc::new(Mutex::new(vec![]));
    let ev = events.clone();
    let hook: IndicatorHook = Arc::new(move |e| ev.lock().unwrap().push(e));
    let cfg = RecordConfig {
        dir: Some(rec.clone()),
        limits: RecordLimits {
            max_duration_s: 600,
            max_bytes: 1 << 30,
            min_free_bytes: 1,
            max_concurrent: 1,
        },
        indicator: Some(hook),
        detailed_indicator: None,
        provider: Some(Arc::new(Mutex::new(rec_provider)) as SharedRecorder),
        backend: None,
        provider_name: "helper-synthetic",
        simulated: true,
        clock: Arc::new(monio_native_core::record::SystemClock),
    };
    let host = start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: ["screen.read", "screen.record", "audio.system"]
                .map(String::from)
                .to_vec(),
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
            record: Some(cfg),
            ..Default::default()
        },
    )
    .unwrap();
    Rig {
        host: Some(host),
        rt,
        rec,
        base,
        events,
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(h) = self.host.take() {
            h.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn fake(dir: &Path, body: &str) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let (p, pid) = (dir.join("fake.sh"), dir.join("fake.pid"));
    std::fs::write(
        &p,
        format!("#!/bin/sh\necho $$ > '{}'\n{body}\n", pid.display()),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    (p, pid)
}

fn pid_of(f: &Path) -> i32 {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(p) = std::fs::read_to_string(f)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return p;
        }
        assert!(Instant::now() < end, "fake helper never ran");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn fast() -> HelperTimeouts {
    HelperTimeouts {
        start: Duration::from_millis(500),
        reply: Duration::from_millis(500),
        finalize: Duration::from_millis(500),
        exit_grace: Duration::from_millis(500),
    }
}

#[test]
fn a_helper_that_never_answers_start_fails_the_start_and_is_killed() {
    let tmp = scratch("hung0");
    let (script, pidf) = fake(&tmp, "exec sleep 3600");
    let r = rig("hung0r", HelperRecorder::new(script).with_timeouts(fast()));
    let mut c = Client::connect(&r.rt, "h0").unwrap();
    let t = ready(&mut c);
    let t0 = Instant::now();
    let e = rpc_err(c.call("record.start", json!({"target": t})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Internal, Some("sourceFailed")),
        "{e:?}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "bounded: {:?}",
        t0.elapsed()
    );
    wait_gone(pid_of(&pidf), "silent helper");
    let ev = r.events.lock().unwrap().clone();
    assert_eq!(
        ev,
        vec![IndicatorEvent::Start, IndicatorEvent::Ended],
        "indicator closed after the failed start"
    );
    assert!(
        c.call("record.list", json!({})).unwrap()["recordings"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn a_helper_that_hangs_on_finalize_ends_failed_inside_the_bound_and_is_killed() {
    let tmp = scratch("hung1");
    let (script, pidf) = fake(
        &tmp,
        r#"read l; echo '{"id":1,"ok":true,"state":"recording"}'
exec sleep 3600"#,
    );
    let r = rig("hung1r", HelperRecorder::new(script).with_timeouts(fast()));
    let mut c = Client::connect(&r.rt, "h1").unwrap();
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let t0 = Instant::now();
    let s = c.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(
        (s["state"].as_str(), s["reason"].as_str()),
        (Some("failed"), Some("finalizeFailed")),
        "{s}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "finalize is bounded: {:?}",
        t0.elapsed()
    );
    wait_gone(pid_of(&pidf), "hung helper");
    assert!(entries(&r.rec, "rec").is_empty());
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn host_shutdown_finalizes_a_real_helper_recording() {
    let r = rig("shut", HelperRecorder::new(helper_path()));
    let mut c = Client::connect(&r.rt, "sh").unwrap();
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    std::thread::sleep(Duration::from_millis(500));
    let rec = r.rec.clone();
    let mut r = r;
    r.host.take().unwrap().shutdown();
    let dir = rec.join(format!("{id}.rec"));
    assert!(
        dir.is_dir(),
        "host shutdown finalizes: {:?}",
        record_dirs(&rec)
    );
    let how = assert_mp4(&dir.join("video.mp4"), &["video"]);
    eprintln!("shutdown recording checked with {how}");
    assert_eq!(raw_manifest(&dir)["reason"], "hostExit");
    drop(c);
}
