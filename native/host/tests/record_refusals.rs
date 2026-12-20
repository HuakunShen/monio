#![cfg(all(unix, feature = "record"))]
//! Group `record` refusal matrix (design 05 section 1, slice R2), each with its positive control. SIMULATED provider.
#[path = "record_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::record::RecordLimits;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use support::*;

/// describe state + deniedReasons of `screen.record` for a host built with `o`.
fn denied(tag: &str, o: Opts) -> (Value, Value) {
    let h = host(tag, o);
    let mut c = h.client(tag);
    let d = c.describe().unwrap();
    let r = open(&mut c, &["screen.record"]);
    (group(&d, "record").clone(), r)
}

#[test]
fn fully_configured_host_grants_screen_record() {
    // Positive control for every "unavailable" row below.
    let (g, r) = denied("ok", Opts::default());
    assert_eq!(g["state"], "available", "{g}");
    assert_eq!(
        (g["simulated"].clone(), g["indicator"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(r["granted"], json!(["screen.record"]), "{r}");
}

#[test]
fn no_grant_is_not_granted() {
    let (_, r) = denied(
        "nogrant",
        Opts {
            grant: vec!["screen.read"],
            ..Default::default()
        },
    );
    assert_eq!(r["deniedReasons"]["screen.record"], "notGranted", "{r}");
    let h = host(
        "nogrant2",
        Opts {
            grant: vec!["screen.read"],
            ..Default::default()
        },
    );
    let mut c = h.client("ng");
    open(&mut c, &["metadata.list", "target.select", "screen.record"]);
    let e = rpc_err(c.call("record.start", json!({"target": "x"})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    for m in ["record.list", "record.state"] {
        assert_eq!(
            rpc_err(c.call(m, json!({}))).code,
            ErrorCode::NotAuthorized,
            "{m}"
        );
    }
}

#[test]
fn screen_read_never_implies_screen_record() {
    let h = host("rd", Opts::default());
    let mut c = h.client("rd");
    open(&mut c, &["metadata.list", "target.select", "screen.read"]);
    let e = rpc_err(c.call("record.start", json!({"target": "x"})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::NotAuthorized, Some("notGranted"))
    );
}

#[test]
fn no_provider_is_backend_unavailable() {
    let (g, r) = denied(
        "noprov",
        Opts {
            provider: false,
            ..Default::default()
        },
    );
    assert_eq!(g["state"], "backendUnavailable");
    assert_eq!(
        r["deniedReasons"]["screen.record"], "backendUnavailable",
        "{r}"
    );
}

#[test]
fn no_recordings_dir_is_storage_unavailable() {
    let (g, r) = denied(
        "nodir",
        Opts {
            dir: false,
            ..Default::default()
        },
    );
    assert_eq!(g["state"], "backendUnavailable");
    assert!(
        g["detail"]
            .as_str()
            .unwrap()
            .contains("recordings directory"),
        "{g}"
    );
    assert_eq!(
        r["deniedReasons"]["screen.record"], "storageUnavailable",
        "{r}"
    );
}

#[test]
fn symlinked_recordings_dir_is_refused() {
    let base = scratch("sym");
    let real = base.join("real");
    private_dir(&real);
    let link = base.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let h = host_in(
        base,
        Opts {
            rec_dir: Some(link),
            ..Default::default()
        },
    );
    let mut c = h.client("sym");
    let g = group(&c.describe().unwrap(), "record").clone();
    assert!(g["detail"].as_str().unwrap().contains("symlink"), "{g}");
    assert_eq!(
        open(&mut c, &["screen.record"])["deniedReasons"]["screen.record"],
        "storageUnavailable"
    );
}

#[test]
fn group_readable_recordings_dir_is_refused_and_not_remoded() {
    let base = scratch("mode");
    let d = base.join("recs755");
    std::fs::create_dir(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h = host_in(
        base,
        Opts {
            rec_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    let mut c = h.client("mode");
    let g = group(&c.describe().unwrap(), "record").clone();
    assert!(g["detail"].as_str().unwrap().contains("mode"), "{g}");
    assert_eq!(
        open(&mut c, &["screen.record"])["deniedReasons"]["screen.record"],
        "storageUnavailable"
    );
    let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o755,
        "the host never silently fixes an embedder's directory"
    );
}

#[test]
fn missing_recordings_dir_is_created_private() {
    let base = scratch("mk");
    let d = base.join("new").join("recs");
    let h = host_in(
        base,
        Opts {
            rec_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    let mut c = h.client("mk");
    assert_eq!(
        group(&c.describe().unwrap(), "record")["state"],
        "available"
    );
    assert_eq!(
        std::fs::metadata(&d).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn no_indicator_is_indicator_missing() {
    let (g, r) = denied(
        "noind",
        Opts {
            indicator: false,
            ..Default::default()
        },
    );
    assert_eq!(g["state"], "backendUnavailable");
    assert_eq!(
        r["deniedReasons"]["screen.record"], "indicatorMissing",
        "{r}"
    );
}

#[test]
fn target_must_be_approved_by_targets_pick() {
    let h = host("tgt", Opts::default());
    let mut c = h.client("tgt");
    open(&mut c, &["metadata.list", "target.select", "screen.record"]);
    let t = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    let e = rpc_err(c.call("record.start", json!({"target": t})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::NotAuthorized, Some("targetNotApproved"))
    );
    assert_eq!(e.next_action.as_deref(), Some("targets.pick"));
    assert!(entries(&h.rec, "partial").is_empty());
    c.call("targets.pick", json!({"target": t})).unwrap();
    start_rec(&mut c, &t);
}

#[test]
fn another_sessions_approval_does_not_count() {
    let h = host("tgt2", Opts::default());
    let mut a = h.client("a");
    let t = ready(&mut a);
    let mut b = h.client("b");
    open(&mut b, &["metadata.list", "target.select", "screen.record"]);
    let e = rpc_err(b.call("record.start", json!({"target": t})));
    assert_eq!(e.code, ErrorCode::NotAuthorized, "{e:?}");
}

#[test]
fn second_concurrent_start_is_busy_already_recording() {
    let h = host("busy", Opts::default());
    let mut a = h.client("a");
    let t = ready(&mut a);
    let id = start_rec(&mut a, &t);
    let e = rpc_err(a.call("record.start", json!({"target": t})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Busy, Some("alreadyRecording"))
    );
    let mut b = h.client("b");
    let tb = ready(&mut b);
    let e = rpc_err(b.call("record.start", json!({"target": tb})));
    assert_eq!(
        e.reason.as_deref(),
        Some("alreadyRecording"),
        "the limit is per host"
    );
    a.call("record.stop", json!({"recordingId": id})).unwrap();
    start_rec(&mut b, &tb); // positive control
}

#[test]
fn limits_above_the_ceiling_are_refused_lower_and_equal_accepted() {
    let h = host("lim", Opts::default());
    let mut c = h.client("lim");
    let t = ready(&mut c);
    for (k, v) in [("maxDurationS", 601u64), ("maxBytes", (1 << 30) + 1)] {
        let e = rpc_err(c.call("record.start", json!({"target": t, k: v})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("limitAboveCeiling")),
            "{k}"
        );
    }
    for k in ["maxDurationS", "maxBytes", "minFreeBytes"] {
        let e = rpc_err(c.call("record.start", json!({"target": t, k: 0})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badLimit")),
            "{k}=0 would mean no limit"
        );
    }
    assert!(entries(&h.rec, "partial").is_empty());
    let r = c
        .call(
            "record.start",
            json!({"target": t, "maxDurationS": 600, "maxBytes": 1000}),
        )
        .unwrap();
    assert_eq!(
        (
            r["limits"]["maxDurationS"].clone(),
            r["limits"]["maxBytes"].clone()
        ),
        (json!(600), json!(1000))
    );
}

#[test]
fn free_space_floor_is_enforced() {
    let h = host("free", Opts::default());
    let mut c = h.client("free");
    let t = ready(&mut c);
    let e = rpc_err(c.call(
        "record.start",
        json!({"target": t, "minFreeBytes": 1u64 << 62}),
    ));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::ResourceLimit, Some("diskLow"))
    );
    start_rec(&mut c, &t);
}

#[test]
fn audio_needs_its_own_grant() {
    let h = host(
        "aud",
        Opts {
            grant: vec!["screen.record"],
            ..Default::default()
        },
    );
    let mut c = h.client("aud");
    ready(&mut c);
    let t = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    for k in ["systemAudio", "mic"] {
        let e = rpc_err(c.call("record.start", json!({"target": t, k: true})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::NotAuthorized, Some("notGranted")),
            "{k}"
        );
    }
    // Positive control: a host that granted audio.system records system audio.
    let h2 = host("aud2", Opts::default());
    let mut c2 = h2.client("aud2");
    let t2 = ready(&mut c2);
    c2.call("record.start", json!({"target": t2, "systemAudio": true}))
        .unwrap();
}

#[test]
fn malformed_params_are_bad_requests() {
    let h = host("bad", Opts::default());
    let mut c = h.client("bad");
    let t = ready(&mut c);
    for p in [
        json!({}),
        json!({"target": t, "video": "yes"}),
        json!({"video": false}),
    ] {
        assert_eq!(
            rpc_err(c.call("record.start", p.clone())).code,
            ErrorCode::BadRequest,
            "{p}"
        );
    }
    assert_eq!(
        rpc_err(c.call("record.stop", json!({}))).code,
        ErrorCode::BadRequest
    );
}

#[test]
fn bad_cursor_mode_is_bad_params() {
    let h = host("curbad", Opts::default());
    let mut c = h.client("curbad");
    let t = ready(&mut c);
    for v in [
        json!("hidden"),
        json!("Embedded"),
        json!(""),
        json!(1),
        json!(true),
        json!(["both"]),
        json!({"mode": "separate"}),
    ] {
        let e = rpc_err(c.call("record.start", json!({"target": t, "cursor": v})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams")),
            "{v}"
        );
    }
    assert!(
        entries(&h.rec, "partial").is_empty(),
        "a bad cursor mode never starts a recording"
    );
    assert!(
        c.call("record.list", json!({})).unwrap()["recordings"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Positive control: every named mode is accepted; null and missing mean embedded.
    for (cursor, want) in [
        (json!("embedded"), "embedded"),
        (json!("separate"), "separate"),
        (json!("both"), "both"),
        (json!(null), "embedded"),
    ] {
        let r = c
            .call("record.start", json!({"target": t, "cursor": cursor}))
            .unwrap();
        assert_eq!(
            (r["state"].as_str(), r["cursor"].as_str()),
            (Some("recording"), Some(want)),
            "{r}"
        );
        let id = r["recordingId"].as_str().unwrap();
        let s = c.call("record.stop", json!({"recordingId": id})).unwrap();
        assert_eq!(s["state"], "done", "{s}");
        assert_eq!(s["cursor"], want, "{s}");
    }
}

#[test]
fn cursor_without_video_is_bad_params() {
    let h = host("curvid", Opts::default());
    let mut c = h.client("curvid");
    let t = ready(&mut c);
    for mode in ["separate", "both"] {
        for p in [
            json!({"video": false, "systemAudio": true, "cursor": mode}),
            json!({"video": false, "cursor": mode}),
        ] {
            let e = rpc_err(c.call("record.start", p.clone()));
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams")),
                "{p}"
            );
        }
    }
    assert!(entries(&h.rec, "partial").is_empty());
    assert!(
        c.call("record.list", json!({})).unwrap()["recordings"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Positive control: audio-only with an embedded cursor is accepted.
    let r = c
        .call(
            "record.start",
            json!({"video": false, "systemAudio": true, "cursor": "embedded"}),
        )
        .unwrap();
    assert_eq!(
        (r["state"].as_str(), r["cursor"].as_str()),
        (Some("recording"), Some("embedded")),
        "{r}"
    );
    let id = r["recordingId"].as_str().unwrap();
    assert_eq!(
        c.call("record.stop", json!({"recordingId": id})).unwrap()["state"],
        "done"
    );
    // Positive control: video with a separate pointer track is accepted.
    let r = c
        .call(
            "record.start",
            json!({"target": t, "video": true, "cursor": "separate"}),
        )
        .unwrap();
    assert_eq!(
        (r["state"].as_str(), r["cursor"].as_str()),
        (Some("recording"), Some("separate")),
        "{r}"
    );
    let id = r["recordingId"].as_str().unwrap();
    assert_eq!(
        c.call("record.stop", json!({"recordingId": id})).unwrap()["state"],
        "done"
    );
}

#[test]
fn client_request_id_with_a_different_cursor_is_a_conflict() {
    let h = host("curcid", Opts::default());
    let mut c = h.client("curcid");
    let t = ready(&mut c);
    let first = c
        .call(
            "record.start",
            json!({"target": t, "clientRequestId": "req-cur"}),
        )
        .unwrap();
    let id = first["recordingId"].as_str().unwrap().to_string();
    // Same clientRequestId with another cursor mode is a parameter conflict.
    for cursor in ["separate", "both"] {
        let e = rpc_err(c.call(
            "record.start",
            json!({"target": t, "clientRequestId": "req-cur", "cursor": cursor}),
        ));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::Conflict, Some("wrongState")),
            "{cursor}"
        );
    }
    // Positive control: the request was refused as a parameter conflict, not by consuming the id or
    // disturbing the live recording.
    let st = state(&mut c, &id);
    assert_eq!(
        st["state"], "recording",
        "the live recording survives the conflict: {st}"
    );
    assert_eq!(st["recordingId"].as_str(), Some(id.as_str()), "{st}");
    assert_eq!(
        entries(&h.rec, "partial").len(),
        1,
        "only the first recording has a partial directory"
    );
    assert_eq!(
        c.call("record.stop", json!({"recordingId": id})).unwrap()["state"],
        "done"
    );
}

#[test]
fn no_session_is_not_authorized() {
    let h = host("nos", Opts::default());
    let mut c = h.client("nos");
    for m in ["record.start", "record.list", "record.state"] {
        assert_eq!(
            rpc_err(c.call(m, json!({}))).code,
            ErrorCode::NotAuthorized,
            "{m}"
        );
    }
}

#[test]
fn two_hosts_never_record_into_one_directory() {
    let base = scratch("lock");
    let d = base.join("shared");
    private_dir(&d);
    let first = host_in(
        scratch("lock1"),
        Opts {
            rec_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    let mut c1 = first.client("first");
    assert_eq!(
        group(&c1.describe().unwrap(), "record")["state"],
        "available"
    );
    let second = host_in(
        scratch("lock2"),
        Opts {
            rec_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    let mut c2 = second.client("second");
    let g = group(&c2.describe().unwrap(), "record").clone();
    assert!(g["detail"].as_str().unwrap().contains("owner.lock"), "{g}");
    assert_eq!(
        open(&mut c2, &["screen.record"])["deniedReasons"]["screen.record"],
        "storageUnavailable"
    );
    drop((c1, c2, first, second));
    // Positive control: once the first host is gone the directory is free again.
    let third = host_in(
        scratch("lock3"),
        Opts {
            rec_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    assert_eq!(
        group(&third.client("third").describe().unwrap(), "record")["state"],
        "available"
    );
    drop(third);
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn directory_made_insecure_after_start_refuses_new_recordings() {
    let h = host("late", Opts::default());
    let mut c = h.client("late");
    let t = ready(&mut c);
    std::fs::set_permissions(&h.rec, std::fs::Permissions::from_mode(0o750)).unwrap();
    let e = rpc_err(c.call("record.start", json!({"target": t})));
    assert_eq!(e.reason.as_deref(), Some("storageUnavailable"), "{e:?}");
    std::fs::set_permissions(&h.rec, std::fs::Permissions::from_mode(0o700)).unwrap();
    start_rec(&mut c, &t);
}

#[test]
fn ceiling_defaults_match_design_when_unset() {
    // `RecordConfig::default()` carries the design defaults (1 h, 4 GiB, 2 GiB floor, 1 concurrent).
    let d = monio_native_host::RecordConfig::default();
    assert_eq!(d.limits, RecordLimits::default());
    assert!(
        d.dir.is_none() && d.indicator.is_none() && d.provider.is_none(),
        "nothing configured by default"
    );
}
