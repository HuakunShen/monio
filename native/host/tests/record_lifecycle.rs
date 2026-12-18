#![cfg(all(unix, feature = "record"))]
//! Group `record` lifecycle in the host (design 05 section 2, slice R2). SIMULATED provider only
//! (`SyntheticRecorder`: placeholder bytes, valid manifest); the REAL helper recorder is NOT RUN here (slice R4).
#[path = "record_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::record::IndicatorEvent as I;
use serde_json::json;
use std::sync::atomic::Ordering;
use support::*;

#[test]
fn full_lifecycle_release_gives_a_decodable_manifest_without_paused_time() {
    let h = host("life", Opts::default());
    let mut c = h.client("life");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let mut seqs = vec![state(&mut c, &id)["eventSeq"].as_u64().unwrap()];
    h.clock.advance(3000);
    let r = c.call("record.pause", json!({"recordingId": id})).unwrap();
    assert_eq!(r["state"], "paused");
    seqs.push(r["eventSeq"].as_u64().unwrap());
    h.clock.advance(2000);
    let r = c.call("record.resume", json!({"recordingId": id})).unwrap();
    assert_eq!(r["state"], "recording");
    seqs.push(r["eventSeq"].as_u64().unwrap());
    h.clock.advance(3000);
    let r = c.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(
        (r["state"].clone(), r["reason"].clone()),
        (json!("done"), json!("requested"))
    );
    assert_eq!(
        r["durationMs"], 6000,
        "3 s + 3 s; the 2 s pause is excluded: {r}"
    );
    seqs.push(r["eventSeq"].as_u64().unwrap());
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "eventSeq strictly increases: {seqs:?}"
    );
    assert_eq!(
        h.events(),
        [I::Start, I::Pause, I::Resume, I::Stopping, I::Ended]
    );
    // No path is handed out before release.
    assert!(!r.to_string().contains(h.rec.to_str().unwrap()), "{r}");
    let rel = c
        .call("record.release", json!({"recordingId": id}))
        .unwrap();
    let dir = std::path::PathBuf::from(rel["dir"].as_str().unwrap());
    assert_eq!(dir, h.rec.join(format!("{id}.rec")));
    assert_eq!(
        rel["manifest"].as_str().unwrap(),
        dir.join("manifest.json").to_str().unwrap()
    );
    let m = manifest(&dir);
    assert!(m.validate().is_empty(), "{:?}", m.validate());
    assert!(m.complete && !m.recovered);
    assert_eq!((m.duration_sec, m.paused_sec), (6.0, 2.0));
    assert_eq!(m.recording_id, id);
    assert!(
        m.released_at.as_deref().is_some_and(|s| s.ends_with('Z')),
        "{:?}",
        m.released_at
    );
    assert!(entries(&h.rec, "partial").is_empty());
}

#[test]
fn release_hands_over_once_then_the_host_forgets_it() {
    let h = host("rel1", Opts::default());
    let mut c = h.client("rel1");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    c.call("record.stop", json!({"recordingId": id})).unwrap();
    c.call("record.release", json!({"recordingId": id}))
        .unwrap();
    for m in ["record.release", "record.state", "record.discard"] {
        let e = rpc_err(c.call(m, json!({"recordingId": id})));
        assert_eq!(e.code, ErrorCode::NotFound, "{m}: {e:?}");
    }
    assert!(
        h.rec.join(format!("{id}.rec")).is_dir(),
        "released dir belongs to the embedder now"
    );
}

#[test]
fn stop_is_idempotent() {
    let h = host("idem", Opts::default());
    let mut c = h.client("idem");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let a = c.call("record.stop", json!({"recordingId": id})).unwrap();
    let b = c.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(a, b);
    assert_eq!(h.events().iter().filter(|e| **e == I::Ended).count(), 1);
}

#[test]
fn wrong_state_transitions_are_conflict_wrong_state() {
    let h = host("wrong", Opts::default());
    let mut c = h.client("wrong");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let conflict = |c: &mut monio_native_client::Client, m: &str| {
        let e = rpc_err(c.call(m, json!({"recordingId": id})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::Conflict, Some("wrongState")),
            "{m}"
        );
    };
    conflict(&mut c, "record.resume"); // recording, not paused
    conflict(&mut c, "record.release"); // not finished
    conflict(&mut c, "record.discard"); // live
    c.call("record.pause", json!({"recordingId": id})).unwrap(); // positive control
    conflict(&mut c, "record.pause"); // already paused
    c.call("record.stop", json!({"recordingId": id})).unwrap();
    conflict(&mut c, "record.pause");
    conflict(&mut c, "record.resume");
}

#[test]
fn another_session_gets_not_found_for_everything() {
    let h = host("other", Opts::default());
    let mut a = h.client("owner");
    let t = ready(&mut a);
    let id = start_rec(&mut a, &t);
    let mut b = h.client("intruder");
    ready(&mut b);
    for m in [
        "record.state",
        "record.pause",
        "record.resume",
        "record.stop",
        "record.release",
        "record.discard",
    ] {
        let e = rpc_err(b.call(m, json!({"recordingId": id})));
        assert_eq!(e.code, ErrorCode::NotFound, "{m}: {e:?}");
        assert!(!e.message.contains(&id));
    }
    let l = b.call("record.list", json!({})).unwrap();
    assert_eq!(l["recordings"], json!([]), "{l}");
    assert!(!l.to_string().contains(&id));
    let e = rpc_err(b.call("record.state", json!({})));
    assert_eq!(e.code, ErrorCode::NotFound);
    // Positive control: the owner can do all of it.
    assert_eq!(state(&mut a, &id)["state"], "recording");
    a.call("record.stop", json!({"recordingId": id})).unwrap();
    assert_eq!(
        rpc_err(b.call("record.discard", json!({"recordingId": id}))).code,
        ErrorCode::NotFound
    );
    a.call("record.discard", json!({"recordingId": id}))
        .unwrap();
}

#[test]
fn discard_deletes_only_the_callers_finished_recording() {
    let h = host("disc", Opts::default());
    let mut c = h.client("disc");
    let t = ready(&mut c);
    let id1 = start_rec(&mut c, &t);
    c.call("record.stop", json!({"recordingId": id1})).unwrap();
    let id2 = start_rec(&mut c, &t);
    c.call("record.stop", json!({"recordingId": id2})).unwrap();
    let unrelated = h.rec.join("keep-me.rec");
    std::fs::create_dir(&unrelated).unwrap();
    let r = c
        .call("record.discard", json!({"recordingId": id1}))
        .unwrap();
    assert_eq!(r["discarded"], true);
    assert!(!h.rec.join(format!("{id1}.rec")).exists());
    assert!(
        h.rec.join(format!("{id2}.rec")).is_dir(),
        "the other recording stays"
    );
    assert!(unrelated.is_dir(), "files the host did not make stay");
    assert_eq!(
        rpc_err(c.call("record.state", json!({"recordingId": id1}))).code,
        ErrorCode::NotFound
    );
}

#[test]
fn session_stop_mid_recording_finalizes_a_valid_rec() {
    let h = host("sstop", Opts::default());
    let mut c = h.client("sstop");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    h.clock.advance(1500);
    c.call("session.stop", json!({})).unwrap();
    let dir = h.rec.join(format!("{id}.rec"));
    assert!(dir.is_dir(), "session.stop finalized the recording");
    let m = manifest(&dir);
    assert!(m.complete && m.validate().is_empty());
    assert_eq!(m.reason.as_deref(), Some("sessionEnded"));
    assert_eq!(m.duration_sec, 1.5);
    let s = state(&mut c, &id);
    assert_eq!(
        (s["state"].clone(), s["reason"].clone()),
        (json!("done"), json!("sessionEnded"))
    );
    // Stopped is terminal: nothing new starts, nothing is handed out.
    let e = rpc_err(c.call("record.start", json!({"target": t})));
    assert_eq!(e.code, ErrorCode::Stopped);
    assert_eq!(
        rpc_err(c.call("record.release", json!({"recordingId": id}))).code,
        ErrorCode::Stopped
    );
}

#[test]
fn client_disconnect_finalizes_and_leaves_an_unreleased_leftover() {
    let h = host("disc2", Opts::default());
    let mut c = h.client("gone");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    drop(c);
    let dir = h.rec.join(format!("{id}.rec"));
    eventually("finalized after disconnect", || dir.is_dir());
    assert_eq!(manifest(&dir).reason.as_deref(), Some("sessionEnded"));
    let mut b = h.client("next");
    ready(&mut b);
    eventually("listed as leftover", || {
        b.call("record.list", json!({})).unwrap()["recoverable"]
            .to_string()
            .contains(&id)
    });
    let l = b.call("record.list", json!({})).unwrap();
    let e = &l["recoverable"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["recordingId"] == id.as_str())
        .unwrap();
    assert_eq!(e["kind"], "unreleased");
    // Listing is not adopting: another session cannot take it.
    assert_eq!(
        rpc_err(b.call("record.release", json!({"recordingId": id}))).code,
        ErrorCode::NotFound
    );
    let e = rpc_err(b.call(
        "record.release",
        json!({"recordingId": id, "adoptPartial": true}),
    ));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Unsupported, Some("notSupported"))
    );
    assert!(dir.is_dir());
}

#[test]
fn lease_expiry_finalizes() {
    let h = host(
        "lease",
        Opts {
            lease_ms: 200,
            ..Default::default()
        },
    );
    let mut c = h.client("lease");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    let dir = h.rec.join(format!("{id}.rec"));
    eventually("lease reaper finalized the idle owner's recording", || {
        dir.is_dir()
    });
    assert_eq!(manifest(&dir).reason.as_deref(), Some("sessionEnded"));
    assert!(h.events().contains(&I::Ended));
}

#[test]
fn host_shutdown_finalizes_with_host_exit() {
    let mut h = host("shut", Opts::default());
    let mut c = h.client("shut");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    h.shutdown();
    let dir = h.rec.join(format!("{id}.rec"));
    assert!(dir.is_dir(), "shutdown finalized the recording");
    assert_eq!(manifest(&dir).reason.as_deref(), Some("hostExit"));
    assert!(entries(&h.rec, "partial").is_empty());
}

#[test]
fn indicator_panic_on_pause_stops_the_recording() {
    let h = host("indp", Opts::default());
    let mut c = h.client("indp");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    h.panic_indicator.store(true, Ordering::SeqCst);
    let e = rpc_err(c.call("record.pause", json!({"recordingId": id})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Internal, Some("indicatorFailed"))
    );
    h.panic_indicator.store(false, Ordering::SeqCst);
    let s = state(&mut c, &id);
    assert_eq!(
        (s["state"].clone(), s["reason"].clone()),
        (json!("done"), json!("indicatorFailed")),
        "fail closed: {s}"
    );
    let dir = h.rec.join(format!("{id}.rec"));
    assert_eq!(manifest(&dir).reason.as_deref(), Some("indicatorFailed"));
}

#[test]
fn indicator_panic_on_resume_stops_the_recording() {
    let h = host("indr", Opts::default());
    let mut c = h.client("indr");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    c.call("record.pause", json!({"recordingId": id})).unwrap();
    h.panic_indicator.store(true, Ordering::SeqCst);
    let e = rpc_err(c.call("record.resume", json!({"recordingId": id})));
    assert_eq!(e.reason.as_deref(), Some("indicatorFailed"));
    h.panic_indicator.store(false, Ordering::SeqCst);
    assert_eq!(state(&mut c, &id)["state"], "done");
}

#[test]
fn indicator_panic_on_start_starts_nothing() {
    let h = host("inds", Opts::default());
    let mut c = h.client("inds");
    let t = ready(&mut c);
    h.panic_indicator.store(true, Ordering::SeqCst);
    let e = rpc_err(c.call("record.start", json!({"target": t})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Internal, Some("indicatorFailed"))
    );
    assert!(
        entries(&h.rec, "partial").is_empty() && entries(&h.rec, "rec").is_empty(),
        "nothing captured"
    );
    assert_eq!(
        c.call("record.list", json!({})).unwrap()["recordings"],
        json!([])
    );
    // Positive control: with a working indicator the same call starts.
    h.panic_indicator.store(false, Ordering::SeqCst);
    start_rec(&mut c, &t);
}

#[test]
fn paused_past_twice_max_duration_ends_done_limit_reached() {
    let o = Opts {
        limits: monio_native_core::record::RecordLimits {
            max_duration_s: 10,
            ..Opts::default().limits
        },
        ..Default::default()
    };
    let h = host("pwall", o);
    let mut c = h.client("pwall");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    h.clock.advance(3000);
    c.call("record.pause", json!({"recordingId": id})).unwrap();
    h.clock.advance(16_999); // wall 19.999 s <= 20 s
    assert_eq!(
        state(&mut c, &id)["state"],
        "paused",
        "control: under the wall limit"
    );
    h.clock.advance(2);
    let s = state(&mut c, &id);
    assert_eq!(
        (s["state"].clone(), s["reason"].clone()),
        (json!("done"), json!("limitReached")),
        "{s}"
    );
    assert_eq!(s["durationMs"], 3000, "media time only");
    let dir = h.rec.join(format!("{id}.rec"));
    assert_eq!(manifest(&dir).reason.as_deref(), Some("limitReached"));
}

#[test]
fn paused_wall_limit_is_enforced_without_any_client_call() {
    let o = Opts {
        limits: monio_native_core::record::RecordLimits {
            max_duration_s: 1,
            ..Opts::default().limits
        },
        ..Default::default()
    };
    let h = host("pwall2", o);
    let mut c = h.client("pwall2");
    let t = ready(&mut c);
    let id = start_rec(&mut c, &t);
    c.call("record.pause", json!({"recordingId": id})).unwrap();
    h.clock.advance(60_000);
    let dir = h.rec.join(format!("{id}.rec"));
    eventually("reaper finalized the forgotten paused recording", || {
        dir.is_dir()
    });
}

#[test]
fn provider_media_limit_ends_done_limit_reached() {
    let h = host("media", Opts::default());
    let mut c = h.client("media");
    let t = ready(&mut c);
    let r = c
        .call("record.start", json!({"target": t, "maxDurationS": 5}))
        .unwrap();
    let id = r["recordingId"].as_str().unwrap().to_string();
    assert_eq!(r["limits"]["maxDurationS"], 5);
    h.clock.advance(5500);
    let s = state(&mut c, &id);
    assert_eq!(
        (s["state"].clone(), s["reason"].clone()),
        (json!("done"), json!("limitReached")),
        "{s}"
    );
    assert_eq!(h.events().last(), Some(&I::Ended));
}

#[test]
fn list_and_state_without_id_show_the_callers_newest() {
    let h = host("list", Opts::default());
    let mut c = h.client("list");
    let t = ready(&mut c);
    let id1 = start_rec(&mut c, &t);
    c.call("record.stop", json!({"recordingId": id1})).unwrap();
    let id2 = start_rec(&mut c, &t); // positive control for Busy: a finished recording frees the slot
    assert_eq!(
        c.call("record.state", json!({})).unwrap()["recordingId"],
        id2.as_str()
    );
    let l = c.call("record.list", json!({})).unwrap();
    let ids: Vec<&str> = l["recordings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["recordingId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [id1.as_str(), id2.as_str()]);
    assert_eq!(l["adoptPartial"], "notSupported");
}
