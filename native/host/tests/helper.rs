//! HelperProvider against a fake helper (python3) speaking the same stdio protocol, so the
//! provider logic is covered without ScreenCaptureKit. Results: SIMULATED helper, REAL Rust code.
#![cfg(unix)]
use monio_native_core::capture::{Provider, RawFrame, Sink};
use monio_native_host::helper::HelperProvider;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FAKE: &str = r#"#!/usr/bin/env python3
import sys, json, os
log = open(os.environ["FAKE_LOG"], "a")
n = 0
def out(h, payload=b""):
    if payload: h["len"] = len(payload)
    sys.stdout.buffer.write(json.dumps(h).encode() + b"\n" + payload); sys.stdout.buffer.flush()
for line in sys.stdin:
    c = json.loads(line); log.write(line); log.flush()
    if c["cmd"] == "list":
        n += 1
        wins = [{"id": "1", "app": "App", "title": "T", "w": 10, "h": 10}]
        if n == 2: wins = []          # window 1 disappears on the 2nd list...
        out({"t": "list", "windows": wins})   # ...and returns on the 3rd
    elif c["cmd"] == "start":
        g = c.get("gen", 0)
        out({"t": "frame", "id": c["id"], "gen": g + 100, "seq": 1, "w": 1, "h": 1}, b"STALE")  # wrong generation
        out({"t": "frame", "id": c["id"], "gen": g, "seq": 2, "w": 1, "h": 1}, b"GOOD")
        out({"t": "error", "id": c["id"], "msg": "one oversize frame"})                    # must not drop the sink
        out({"t": "frame", "id": c["id"], "gen": g, "seq": 3, "w": 1, "h": 1}, b"STILL")
        out({"t": "idle", "id": c["id"], "gen": g})   # static window: re-confirm the last picture
        out({"t": "error", "id": c["id"], "gen": g, "msg": "frame lost"})          # a lost frame invalidates the cache...
        out({"t": "idle", "id": c["id"], "gen": g})                                # ...so this idle must NOT re-sink old pixels
    elif c["cmd"] == "permission" and c["capability"] == "garbage":
        sys.stdout.buffer.write(b"this is not json\n"); sys.stdout.buffer.flush()
    elif c["cmd"] == "permission" and c["capability"] != "silent":
        out({"t": "permission", "capability": c["capability"], "status": {"capability": c["capability"], "supported": True, "state": "granted", "evidence": "osQuery", "owner": "fake", "canRequest": True, "nextActions": []}})
"#;

static ENV: Mutex<()> = Mutex::new(()); // the fake reads its log path from the environment

fn fake(tag: &str) -> (HelperProvider, std::path::PathBuf) {
    // Serialize script creation, chmod, env mutation, and child spawn together so
    // another test thread's concurrent fork() cannot inherit a writable fd to the
    // script and trigger Linux ETXTBSY ("Text file busy") on execve.
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("hp-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let script = d.join("fake.py");
    std::fs::write(&script, FAKE).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let log = d.join("cmds.log");
    // SAFETY: tests in this file run in one process and hold ENV across set_var + spawn.
    unsafe { std::env::set_var("FAKE_LOG", &log) };
    let p = HelperProvider::spawn(&script).unwrap(); // the child copies the env at spawn
    (p, log)
}

#[test]
fn list_incarnations_generation_filter_error_header_and_stop_gen() {
    let (p, log) = fake("a");
    let first = p.list();
    assert_eq!(first.len(), 1);
    let inc1 = first[0].incarnation;
    assert!(p.list().is_empty(), "window disappeared");
    let back = p.list();
    assert_ne!(
        back[0].incarnation, inc1,
        "a returning window id is a new incarnation"
    );

    let got: Arc<Mutex<Vec<RawFrame>>> = Arc::default();
    let g2 = got.clone();
    let sink: Sink = Arc::new(move |f| g2.lock().unwrap().push(f));
    let guard = p.start("1", 1, sink).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let frames = got.lock().unwrap();
    let payloads: Vec<Vec<u8>> = frames.iter().map(|f| f.payload.to_vec()).collect();
    assert_eq!(
        payloads,
        vec![b"GOOD".to_vec(), b"STILL".to_vec(), b"STILL".to_vec()],
        "wrong-generation frame dropped; an `error` header keeps the sink; idle re-confirms the last picture"
    );
    let seqs: Vec<u64> = frames.iter().map(|f| f.seq).collect();
    assert_eq!(
        seqs,
        vec![1, 2, 3],
        "host-side sequence is monotonic across frames and idle confirmations"
    );
    drop(frames);
    drop(guard);
    std::thread::sleep(Duration::from_millis(200));
    let cmds = std::fs::read_to_string(&log).unwrap();
    assert!(
        cmds.lines()
            .any(|l| l.contains("\"cmd\":\"stop\"") && l.contains("\"gen\"")),
        "stop carries the generation: {cmds}"
    );
}

#[test]
fn permission_is_real_when_answered_and_none_on_timeout() {
    let (p, _log) = fake("b");
    let st = p.check_permission("screen.read").expect("answered");
    assert_eq!(st.owner, None, "owner is never claimed");
    assert_eq!(format!("{:?}", st.state), "Granted");
    assert!(
        p.check_permission("silent").is_none(),
        "no reply within the deadline is None, not a guess"
    );
}

#[test]
fn desynchronised_helper_is_dropped_and_fails_closed() {
    let (p, log) = fake("c");
    assert_eq!(p.list().len(), 1);
    // The fake answers a command it does not know with a garbage header line, which desynchronises the stream.
    let _ = p.check_permission("garbage");
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        p.list().is_empty(),
        "dead helper has no windows (captures are reaped), not the last known list"
    );
    let sink: Sink = Arc::new(|_| {});
    assert!(
        p.start("1", 1, sink).is_err(),
        "cannot start on a dead helper"
    );
    let _ = std::fs::remove_dir_all(log.parent().unwrap());
}
