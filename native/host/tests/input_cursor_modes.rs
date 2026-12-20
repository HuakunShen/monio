#![cfg(unix)]
#![cfg(all(feature = "input-control", feature = "record"))]
//! `input.act` cursor modes (background, virtual, foreground) and the `record.start` `pointer` option. SIMULATED
//! only: synthetic capture, windows (A at 80,100 320x240; B at 440,100; C at 800,100), fixture trees,
//! `SyntheticInput` (its `frontmost` simulates a covering window, its `pointer` the real pointer) and core's
//! `SyntheticRecorder` (writes each forwarded action to `virtual-pointer.jsonl`; the eased track itself is tested in
//! the Swift record helper). Nothing here moves a real pointer or records a screen.
#[path = "record_support/mod.rs"]
mod record_support;
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::input::SyntheticInput;
use monio_native_core::protocol::TargetRef;
use monio_native_core::record::{FakeClock, RecordLimits, SyntheticRecorder};
use monio_native_core::uitree::SyntheticUiTree;
use monio_native_core::window::SyntheticWindows;
use monio_native_host::{
    Approve, DesktopBackends, HostConfig, RecordConfig, RunningHost, SharedRecorder, start_with,
};
use record_support::{private_dir, rpc_err, scratch};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Rig {
    host: Option<RunningHost>,
    base: PathBuf,
    rt: PathBuf,
    rec: PathBuf,
    input: Arc<SyntheticInput>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(h) = self.host.take() {
            h.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn rig(tag: &str, grant: &[&str]) -> Rig {
    let base = scratch(tag);
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let clock = FakeClock::default();
    let synth = Arc::new(Mutex::new(SyntheticRecorder::new(Arc::new(clock.clone()))));
    let input = Arc::new(SyntheticInput::lab());
    let h = start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::Apps(vec!["FixtureOne".into(), "FixtureTwo".into()]),
            granted_capabilities: grant.iter().map(|s| s.to_string()).collect(),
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
            windows: Some(Arc::new(SyntheticWindows::lab())),
            ui: Some(Arc::new(SyntheticUiTree::lab())),
            input: Some(input.clone()),
            record: Some(RecordConfig {
                dir: Some(rec.clone()),
                limits: RecordLimits {
                    max_duration_s: 600,
                    max_bytes: 1 << 30,
                    min_free_bytes: 1,
                    max_concurrent: 1,
                },
                indicator: Some(Arc::new(|_| {})),
                detailed_indicator: None,
                provider: Some(synth as SharedRecorder),
                backend: None,
                provider_name: "synthetic",
                simulated: true,
                clock: Arc::new(clock),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    Rig {
        host: Some(h),
        base,
        rt,
        rec,
        input,
    }
}

const ALL: &[&str] = &[
    "metadata.list",
    "target.select",
    "ui.read",
    "input.control",
    "input.control.foreground",
    "screen.record",
];

/// A session with `caps`; returns the targets [A, B, C], A and B picked.
fn session(r: &Rig, name: &str, caps: &[&str]) -> (Client, Vec<String>) {
    let mut c = Client::connect(&r.rt, name).unwrap();
    c.call("session.open", json!({"request": caps})).unwrap();
    let t: Vec<String> = c
        .targets()
        .unwrap()
        .into_iter()
        .map(|t| t.target.0)
        .collect();
    for x in &t[..2] {
        c.pick(&TargetRef(x.clone())).unwrap();
    }
    (c, t)
}

#[allow(clippy::result_large_err)]
fn act(c: &mut Client, p: Value) -> Result<Value, ClientError> {
    c.call("input.act", p)
}

/// The lines the SIMULATED recorder got for `id` (after stop: the `.rec` directory).
fn forwarded(r: &Rig, id: &str) -> Vec<Value> {
    let f = ["rec", "partial"]
        .iter()
        .map(|e| {
            r.rec
                .join(format!("{id}.{e}"))
                .join("virtual-pointer.jsonl")
        })
        .find(|p| p.exists());
    match f {
        None => vec![],
        Some(p) => std::fs::read_to_string(p)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect(),
    }
}

#[test]
fn record_start_pointer_virtual_needs_separate_cursor_simulated() {
    let r = rig("vp-start", &["screen.record", "input.control"]);
    let (mut c, t) = session(&r, "vp-start", ALL);
    for p in [
        json!({"target": t[0], "pointer": "virtual"}),
        json!({"target": t[0], "pointer": "virtual", "cursor": "both"}),
        json!({"target": t[0], "pointer": "virtual", "cursor": "embedded"}),
    ] {
        let e = rpc_err(c.call("record.start", p.clone()));
        assert_eq!(e.code, ErrorCode::BadRequest, "{p}");
        assert_eq!(
            e.reason.as_deref(),
            Some("virtualPointerNeedsSeparateCursor"),
            "{p}"
        );
    }
    for p in [
        json!({"target": t[0], "cursor": "separate", "pointer": "mouse"}),
        json!({"target": t[0], "cursor": "separate", "pointer": 1}),
    ] {
        let e = rpc_err(c.call("record.start", p));
        assert_eq!(e.reason.as_deref(), Some("badParams"));
    }
    let v = c
        .call(
            "record.start",
            json!({"target": t[0], "cursor": "separate", "pointer": "virtual"}),
        )
        .unwrap();
    assert_eq!(v["pointer"], "virtual", "{v}");
    assert_eq!(v["cursor"], "separate");
    let id = v["recordingId"].as_str().unwrap().to_string();
    c.call("record.stop", json!({"recordingId": id})).unwrap();
    // Old clients: no `pointer` means sampled, reported as such.
    let v = c
        .call(
            "record.start",
            json!({"target": t[0], "cursor": "separate"}),
        )
        .unwrap();
    assert_eq!(v["pointer"], "sampled", "{v}");
}

#[test]
fn virtual_mode_forwards_owned_actions_inside_the_recorded_window_simulated() {
    let r = rig(
        "vp-fwd",
        &["ui.read", "input.control", "screen.record", "screen.read"],
    );
    let (mut c, t) = session(&r, "vp-owner", ALL);
    let (a, b) = (t[0].clone(), t[1].clone());
    // Before any virtual recording: explicit virtual is refused and nothing is dispatched; a plain action is
    // background and carries no cursor fields (old clients unaffected).
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": a, "x": 5, "y": 5, "cursorMode": "virtual"}),
    ));
    assert_eq!(e.code, ErrorCode::Conflict);
    assert_eq!(e.reason.as_deref(), Some("noVirtualRecording"));
    assert!(r.input.log().is_empty());
    let v = act(&mut c, json!({"op": "click", "target": a, "x": 5, "y": 5})).unwrap();
    assert!(
        v.get("cursorMode").is_none() && v.get("track").is_none(),
        "{v}"
    );
    let id = c
        .call(
            "record.start",
            json!({"target": a, "cursor": "separate", "pointer": "virtual"}),
        )
        .unwrap()["recordingId"]
        .as_str()
        .unwrap()
        .to_string();
    let n_log = r.input.log().len();
    // Default mode is now virtual: delivered in the background, location written in global points.
    let v = act(
        &mut c,
        json!({"op": "click", "target": a, "x": 10, "y": 20}),
    )
    .unwrap();
    assert_eq!(v["cursorMode"], "virtual", "{v}");
    assert_eq!(v["track"], "written", "{v}");
    assert_eq!(v["delivery"]["mode"], "pid-event");
    // Double right click, drag, scroll and a move by element: exact global locations.
    act(
        &mut c,
        json!({"op": "click", "target": a, "x": 30, "y": 40, "button": "right", "count": 2}),
    )
    .unwrap();
    act(
        &mut c,
        json!({"op": "drag", "target": a, "x": 1, "y": 2, "toX": 50, "toY": 60}),
    )
    .unwrap();
    act(
        &mut c,
        json!({"op": "scroll", "target": a, "x": 20, "y": 20, "dy": 120}),
    )
    .unwrap();
    let s = c.call("ui.snapshot", json!({"target": a})).unwrap();
    let el = &s["elements"][2];
    let mv = act(
        &mut c,
        json!({"op": "move", "elementToken": el["elementToken"], "cursorMode": "virtual"}),
    )
    .unwrap();
    assert_eq!(
        mv["delivery"],
        json!({"mode": "virtual", "effect": "none"}),
        "{mv}"
    );
    assert_eq!(mv["track"], "written");
    // A virtual move dispatches nothing; text and keys are delivered but never written.
    assert_eq!(r.input.log().len(), n_log + 4, "{:?}", r.input.log());
    let ty = act(
        &mut c,
        json!({"op": "type", "elementToken": s["elements"][5]["elementToken"], "text": "secret-ish"}),
    )
    .unwrap();
    assert!(ty.get("track").is_none(), "{ty}");
    act(&mut c, json!({"op": "key", "target": a, "key": "a"})).unwrap();
    // Window B is not the recorded window: delivered, not written.
    let v = act(&mut c, json!({"op": "click", "target": b, "x": 5, "y": 5}));
    // (B ignores background pixel events in the SIMULATED lab; virtual never falls back to the foreground.)
    assert_eq!(
        rpc_err(v).reason.as_deref(),
        Some("foregroundRequired"),
        "virtual keeps allowForeground off"
    );
    let v = act(&mut c, json!({"op": "move", "target": b, "x": 5, "y": 5})).unwrap();
    assert_eq!(v["track"], "otherTarget", "{v}");
    // Explicit background: delivered, never written.
    let v = act(
        &mut c,
        json!({"op": "click", "target": a, "x": 7, "y": 7, "cursorMode": "background"}),
    )
    .unwrap();
    assert!(v.get("track").is_none(), "{v}");
    // A move outside the window is refused like any pixel action.
    let e = rpc_err(act(
        &mut c,
        json!({"op": "move", "target": a, "x": 500, "y": 5}),
    ));
    assert_eq!(e.reason.as_deref(), Some("outsideWindow"));

    c.call("record.stop", json!({"recordingId": id})).unwrap();
    let lines = forwarded(&r, &id);
    let f = el["frame"].clone();
    let (cx, cy) = (
        f["x"].as_f64().unwrap() + f["w"].as_f64().unwrap() / 2.0,
        f["y"].as_f64().unwrap() + f["h"].as_f64().unwrap() / 2.0,
    );
    assert_eq!(
        lines,
        vec![
            json!({"op": "click", "x": 90.0, "y": 120.0, "button": "left", "count": 1}),
            json!({"op": "click", "x": 110.0, "y": 140.0, "button": "right", "count": 2}),
            json!({"op": "drag", "x": 81.0, "y": 102.0, "toX": 130.0, "toY": 160.0, "button": "left", "count": 1}),
            json!({"op": "scroll", "x": 100.0, "y": 120.0, "button": "left", "count": 1}),
            json!({"op": "move", "x": cx, "y": cy, "button": "left", "count": 1}),
        ],
        "only pointer locations, no text or keys"
    );
    let raw =
        std::fs::read_to_string(r.rec.join(format!("{id}.rec/virtual-pointer.jsonl"))).unwrap();
    assert!(!raw.contains("secret") && !raw.contains("key"), "{raw}");
}

#[test]
fn virtual_mode_only_writes_the_owning_sessions_actions_simulated() {
    let r = rig(
        "vp-own",
        &["ui.read", "input.control", "screen.record", "screen.read"],
    );
    let (mut owner, t) = session(&r, "vp-a", ALL);
    // Target ids are per session; both name the same native window A.
    let (mut other, t2) = session(&r, "vp-b", ALL);
    let id = owner
        .call(
            "record.start",
            json!({"target": t[0], "cursor": "separate", "pointer": "virtual"}),
        )
        .unwrap()["recordingId"]
        .as_str()
        .unwrap()
        .to_string();
    // The other session owns no virtual recording: its default is background and explicit virtual is refused.
    let v = act(
        &mut other,
        json!({"op": "click", "target": t2[0], "x": 5, "y": 5}),
    )
    .unwrap();
    assert!(v.get("track").is_none(), "{v}");
    let e = rpc_err(act(
        &mut other,
        json!({"op": "move", "target": t2[0], "x": 5, "y": 5, "cursorMode": "virtual"}),
    ));
    assert_eq!(e.reason.as_deref(), Some("noVirtualRecording"));
    act(
        &mut owner,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    )
    .unwrap();
    owner
        .call("record.stop", json!({"recordingId": id}))
        .unwrap();
    assert_eq!(forwarded(&r, &id).len(), 1, "only the owner's click");
    // After the recording ends the owner is back to background.
    let v = act(
        &mut owner,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    )
    .unwrap();
    assert!(v.get("cursorMode").is_none(), "{v}");
}

#[test]
fn background_move_and_bad_modes_are_refused_simulated() {
    let r = rig("vp-bad", &["ui.read", "input.control"]);
    let (mut c, t) = session(&r, "vp-bad", ALL);
    let e = rpc_err(act(
        &mut c,
        json!({"op": "move", "target": t[0], "x": 5, "y": 5}),
    ));
    assert_eq!(e.code, ErrorCode::BadRequest);
    assert_eq!(e.reason.as_deref(), Some("moveNeedsCursorMode"));
    let e = rpc_err(act(
        &mut c,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5, "cursorMode": "hover"}),
    ));
    assert_eq!(e.reason.as_deref(), Some("badParams"));
    let e = rpc_err(act(&mut c, json!({"op": "move", "target": t[0]})));
    assert_eq!(e.code, ErrorCode::BadRequest);
    assert!(r.input.log().is_empty());
}

#[test]
#[cfg(debug_assertions)]
fn foreground_mode_needs_the_capability_and_a_frontmost_target_simulated() {
    // Not granted by the host operator: refused even though the call asks for it.
    let r = rig("fg-ng", &["ui.read", "input.control"]);
    let (mut c, t) = session(&r, "fg-ng", ALL);
    for op in [
        json!({"op": "move", "target": t[0], "x": 5, "y": 5, "cursorMode": "foreground"}),
        json!({"op": "click", "target": t[0], "x": 5, "y": 5, "cursorMode": "foreground"}),
        json!({"op": "key", "target": t[0], "key": "a", "cursorMode": "foreground"}),
    ] {
        let e = rpc_err(act(&mut c, op));
        assert_eq!(e.code, ErrorCode::NotAuthorized);
        assert_eq!(e.reason.as_deref(), Some("notGranted"));
    }
    assert!(r.input.log().is_empty());
    assert_eq!(*r.input.pointer.lock().unwrap(), None);
    drop(c);
    drop(r);

    let r = rig(
        "fg-ok",
        &["ui.read", "input.control", "input.control.foreground"],
    );
    let (mut c, t) = session(&r, "fg-ok", ALL);
    // Granted but not asked for: background as before.
    let v = act(
        &mut c,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    )
    .unwrap();
    assert_eq!(v["delivery"]["mode"], "pid-event");
    // Asked for: activate, travel, act; the pointer stays where the action happened (no jump back).
    let v = act(
        &mut c,
        json!({"op": "move", "target": t[0], "x": 10, "y": 20, "cursorMode": "foreground"}),
    )
    .unwrap();
    assert_eq!(v["cursorMode"], "foreground", "{v}");
    assert_eq!(
        v["delivery"],
        json!({"mode": "foreground", "effect": "unverifiable"})
    );
    assert_eq!(*r.input.pointer.lock().unwrap(), Some([90.0, 120.0]));
    // Window B ignores background events, but foreground mode reaches it.
    act(
        &mut c,
        json!({"op": "click", "target": t[1], "x": 5, "y": 5, "cursorMode": "foreground"}),
    )
    .unwrap();
    assert_eq!(*r.input.pointer.lock().unwrap(), Some([445.0, 105.0]));
    // Another window covers the target: refused before anything is sent; nothing typed or clicked elsewhere.
    *r.input.frontmost.lock().unwrap() = Some("C".into());
    let before = r.input.log();
    for op in [
        json!({"op": "click", "target": t[0], "x": 5, "y": 5, "cursorMode": "foreground"}),
        json!({"op": "type", "target": t[0], "text": "x", "cursorMode": "foreground"}),
        json!({"op": "key", "target": t[0], "key": "a", "cursorMode": "foreground"}),
    ] {
        let e = rpc_err(act(&mut c, op));
        assert_eq!(e.code, ErrorCode::Conflict);
        assert_eq!(e.reason.as_deref(), Some("targetNotFrontmost"));
    }
    assert_eq!(r.input.log(), before);
    let log = before.join("\n");
    assert!(
        log.contains("A move foreground-mode travel 90,120"),
        "{log}"
    );
    assert!(
        log.contains("B click foreground-mode travel 445,105 left x1"),
        "{log}"
    );
}

#[test]
fn release_foreground_gate_refuses_cap_mode_and_legacy_flag() {
    let r = rig(
        "fg-rel",
        &[
            "ui.read",
            "input.control",
            "input.control.foreground",
            "screen.record",
        ],
    );
    #[cfg(debug_assertions)]
    r.host
        .as_ref()
        .unwrap()
        .set_foreground_enabled_for_test(false);

    let mut c = Client::connect(&r.rt, "fg-rel").unwrap();
    let opened = c.call("session.open", json!({"request": ALL})).unwrap();
    let granted: Vec<&str> = opened["granted"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!granted.contains(&"input.control.foreground"), "{opened}");
    assert_eq!(
        opened["deniedReasons"]["input.control.foreground"], "foregroundModeUnsupported",
        "{opened}"
    );
    let t: Vec<String> = c
        .targets()
        .unwrap()
        .into_iter()
        .map(|x| x.target.0)
        .collect();
    c.pick(&TargetRef(t[0].clone())).unwrap();
    c.pick(&TargetRef(t[1].clone())).unwrap();

    for op in [
        json!({"op": "move", "target": t[0], "x": 5, "y": 5, "cursorMode": "foreground"}),
        json!({"op": "click", "target": t[0], "x": 5, "y": 5, "cursorMode": "foreground"}),
        json!({"op": "click", "target": t[1], "x": 5, "y": 5, "allowForeground": true}),
    ] {
        let e = rpc_err(act(&mut c, op.clone()));
        assert_eq!(e.code, ErrorCode::Unsupported, "{op}");
        assert_eq!(
            e.reason.as_deref(),
            Some("foregroundModeUnsupported"),
            "{op}"
        );
    }
    assert!(r.input.log().is_empty());
    assert_eq!(*r.input.pointer.lock().unwrap(), None);

    // Non-foreground background mode continues to work.
    let v = act(
        &mut c,
        json!({"op": "click", "target": t[0], "x": 5, "y": 5}),
    )
    .unwrap();
    assert_eq!(v["delivery"]["mode"], "pid-event");
    // Unknown op error text includes `move`.
    let e = rpc_err(act(&mut c, json!({"op": "bogus", "target": t[0]})));
    assert_eq!(e.code, ErrorCode::BadRequest);
    assert!(e.message.contains("move"), "{}", e.message);
}

#[test]
fn r16_12_cursor_modes_and_move_respect_dialog_gate_and_target_policy() {
    use std::sync::mpsc;

    let base = scratch("r16-12");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    private_dir(&rec);
    let clock = FakeClock::default();
    let synth = Arc::new(Mutex::new(SyntheticRecorder::new(Arc::new(clock.clone()))));
    let input = Arc::new(SyntheticInput::lab());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let block_next = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let allow_flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let block_next_c = block_next.clone();
    let allow_flag_c = allow_flag.clone();
    let release_rx = Mutex::new(release_rx);

    let h = start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::None,
            granted_capabilities: vec![
                "ui.read".into(),
                "input.control".into(),
                "input.control.foreground".into(),
                "screen.record".into(),
            ],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: Some(Arc::new(move |_req| {
                if block_next_c.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    let _ = entered_tx.send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5));
                }
                allow_flag_c.load(std::sync::atomic::Ordering::SeqCst)
            })),
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            windows: Some(Arc::new(SyntheticWindows::lab())),
            ui: Some(Arc::new(SyntheticUiTree::lab())),
            input: Some(input.clone()),
            record: Some(RecordConfig {
                dir: Some(rec.clone()),
                limits: RecordLimits {
                    max_duration_s: 600,
                    max_bytes: 1 << 30,
                    min_free_bytes: 1,
                    max_concurrent: 1,
                },
                indicator: Some(Arc::new(|_| {})),
                detailed_indicator: None,
                provider: Some(synth as SharedRecorder),
                backend: None,
                provider_name: "synthetic",
                simulated: true,
                clock: Arc::new(clock),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let r = Rig {
        host: Some(h),
        base,
        rt: rt.clone(),
        rec,
        input,
    };

    let mut c = Client::connect(&rt, "r16-12-main").unwrap();
    c.call("session.open", json!({"request": ALL})).unwrap();
    let t: Vec<String> = c
        .targets()
        .unwrap()
        .into_iter()
        .map(|x| x.target.0)
        .collect();

    // Unapproved target under TargetPolicy: `move` is refused before any dialog.
    let e = rpc_err(act(
        &mut c,
        json!({"op": "move", "target": t[1], "x": 5, "y": 5, "cursorMode": "virtual"}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    assert_eq!(e.next_action.as_deref(), Some("targets.pick"));

    // Approve t[0] while policy allows it, wait out the 1.5 s post-dialog grace.
    allow_flag.store(true, std::sync::atomic::Ordering::SeqCst);
    c.pick(&TargetRef(t[0].clone())).unwrap();
    std::thread::sleep(Duration::from_millis(1650));

    let v = c
        .call(
            "record.start",
            json!({"target": t[0], "cursor": "separate", "pointer": "virtual"}),
        )
        .unwrap();
    let rec_id = v["recordingId"].as_str().unwrap().to_string();

    // Open a blocking consent dialog from another session.
    let mut c_ask = Client::connect(&rt, "r16-12-ask").unwrap();
    c_ask
        .open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let t0_ask = c_ask.targets().unwrap()[0].target.0.clone();
    block_next.store(true, std::sync::atomic::Ordering::SeqCst);
    let asker = std::thread::spawn(move || {
        c_ask
            .call("targets.pick", json!({"target": t0_ask}))
            .map_err(|e| format!("{e:?}"))
    });
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();

    // While dialog is open: move/click/foreground MUST fail with Busy/consentDialogActive/retryable
    // and write nothing to the input provider or virtual-pointer track.
    for op in [
        json!({"op": "move", "target": t[0], "x": 10, "y": 10, "cursorMode": "virtual"}),
        json!({"op": "click", "target": t[0], "x": 10, "y": 10, "cursorMode": "virtual"}),
        json!({"op": "move", "target": t[0], "x": 10, "y": 10, "cursorMode": "foreground"}),
    ] {
        let e = rpc_err(act(&mut c, op.clone()));
        assert_eq!(e.code, ErrorCode::Busy, "{op}");
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"), "{op}");
        assert!(e.retryable, "{op}");
    }
    assert!(r.input.log().is_empty());
    assert!(forwarded(&r, &rec_id).is_empty());

    // Release dialog and verify the 1.5 s grace window enforces the exact same refusal.
    release_tx.send(()).unwrap();
    asker.join().unwrap().unwrap();
    for op in [
        json!({"op": "move", "target": t[0], "x": 12, "y": 12, "cursorMode": "virtual"}),
        json!({"op": "click", "target": t[0], "x": 12, "y": 12, "cursorMode": "virtual"}),
        json!({"op": "move", "target": t[0], "x": 12, "y": 12, "cursorMode": "foreground"}),
    ] {
        let e = rpc_err(act(&mut c, op.clone()));
        assert_eq!(e.code, ErrorCode::Busy, "{op}");
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"), "{op}");
        assert!(e.retryable, "{op}");
    }
    assert!(r.input.log().is_empty());
    assert!(forwarded(&r, &rec_id).is_empty());

    // After grace window expires: policy denial blocks t[1] (ConsentNeeded), while approved t[0] works.
    std::thread::sleep(Duration::from_millis(1650));
    allow_flag.store(false, std::sync::atomic::Ordering::SeqCst);
    let e = rpc_err(c.call("targets.pick", json!({"target": t[1]})));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    let e = rpc_err(act(
        &mut c,
        json!({"op": "move", "target": t[1], "x": 5, "y": 5, "cursorMode": "virtual"}),
    ));
    assert_eq!(e.code, ErrorCode::Busy, "grace window after denied pick");
    assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
    assert!(forwarded(&r, &rec_id).is_empty());
    std::thread::sleep(Duration::from_millis(1650));
    let mv = act(
        &mut c,
        json!({"op": "move", "target": t[0], "x": 15, "y": 15, "cursorMode": "virtual"}),
    )
    .unwrap();
    assert_eq!(mv["cursorMode"], "virtual");
    assert_eq!(mv["track"], "written");
    assert_eq!(forwarded(&r, &rec_id).len(), 1);
    c.call("record.stop", json!({"recordingId": rec_id}))
        .unwrap();
}
