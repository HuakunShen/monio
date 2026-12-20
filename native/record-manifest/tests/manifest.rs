use monio_record_manifest::*;
use serde_json::Value;

/// Reads a shared fixture (single source of truth, see `shared-fixtures/`).
fn fx(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/shared-fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn golden_complete_decodes_and_validates() {
    let m = Manifest::decode(&fx("complete.json")).unwrap();
    assert_eq!(m.recording_id, "9f2c0a11b3d4e5f6");
    assert_eq!(m.tracks.len(), 3);
    assert_eq!(m.tracks[1].last_host_frame, Some(2937600));
    assert_eq!(m.state, ManifestState::Done);
    assert!(m.complete && !m.recovered);
    assert_eq!(m.validate(), Vec::<String>::new());
}

#[test]
fn golden_recovered_partial_validates() {
    let m = Manifest::decode(&fx("recovered-partial.json")).unwrap();
    assert!(m.recovered && !m.complete);
    assert!(m.validate().is_empty(), "{:?}", m.validate());
}

#[test]
fn round_trip_is_stable() {
    for f in [
        "complete.json",
        "recovered-partial.json",
        "unknown-fields.json",
        "minimal.json",
    ] {
        let a = Manifest::decode(&fx(f)).unwrap();
        let b = Manifest::decode(&a.encode()).unwrap();
        assert_eq!(a, b, "{f}");
        assert_eq!(a.encode(), b.encode(), "{f}");
    }
}

#[test]
fn unknown_top_level_and_track_keys_are_ignored() {
    let m = Manifest::decode(&fx("unknown-fields.json")).unwrap();
    assert_eq!(m.recording_id, "ffeeddccbbaa9988");
    assert_eq!(
        m.extensions.get("vendor.x").and_then(Value::as_str),
        Some("y")
    );
    let v: Value = serde_json::from_str(&m.encode()).unwrap();
    assert!(
        v.get("futureTopLevel").is_none(),
        "unknown keys are not written back"
    );
}

#[test]
fn unknown_enum_strings_round_trip_as_other() {
    let m = Manifest::decode(&fx("unknown-fields.json")).unwrap();
    assert_eq!(m.state, ManifestState::Other("hibernating".into()));
    assert_eq!(m.tracks[1].kind, TrackKind::Other("hologram".into()));
    let v: Value = serde_json::from_str(&m.encode()).unwrap();
    assert_eq!(v["state"], "hibernating");
    assert_eq!(v["tracks"][1]["kind"], "hologram");
}

#[test]
fn unknown_enum_values_are_reported_by_validate() {
    let m = Manifest::decode(&fx("unknown-fields.json")).unwrap();
    let p = m.validate();
    assert!(p.iter().any(|s| s.contains("unknown state")), "{p:?}");
    assert!(p.iter().any(|s| s.contains("kind")), "{p:?}");
}

#[test]
fn missing_optional_keys_default() {
    let m = Manifest::decode(&fx("minimal.json")).unwrap();
    assert!(m.tracks.is_empty() && m.segments.is_empty());
    assert_eq!(m.duration_sec, 0.0);
    assert!(m.clock.is_none() && m.limits.is_none() && m.released_at.is_none());
    assert!(!m.complete && !m.recovered);
    assert!(m.validate().is_empty(), "{:?}", m.validate());
}

#[test]
fn higher_major_version_is_refused() {
    assert_eq!(
        Manifest::decode(&fx("future-v2.json")),
        Err(DecodeError::UnsupportedManifestVersion(2))
    );
}

#[test]
fn not_a_manifest_is_refused() {
    assert_eq!(
        Manifest::decode(&fx("not-a-manifest.json")),
        Err(DecodeError::NotAManifest)
    );
    assert_eq!(
        Manifest::decode(r#"{"tracks": []}"#),
        Err(DecodeError::NotAManifest)
    );
}

#[test]
fn malformed_json_is_refused() {
    assert!(matches!(
        Manifest::decode("{not json"),
        Err(DecodeError::Malformed(_))
    ));
    assert!(matches!(
        Manifest::decode(r#"{"schema": "monio.recording", "tracks": 5}"#),
        Err(DecodeError::Malformed(_))
    ));
}

#[test]
fn validate_reports_every_problem() {
    let mut m = Manifest::decode(&fx("complete.json")).unwrap();
    m.schema = "other".into();
    m.recording_id = "../evil".into();
    m.created_at.clear();
    m.duration_sec = -1.0;
    m.tracks[0].file = "../x.mp4".into();
    m.tracks[1].id = "video".into();
    m.tracks[1].first_host_ns = Some("12x".into());
    m.segments[0].media_end_sec = -5.0;
    let p = m.validate();
    for needle in [
        "schema",
        "recordingId",
        "createdAt",
        "durationSec",
        "plain file name",
        "duplicated",
        "firstHostNs",
        "segments[0]",
    ] {
        assert!(
            p.iter().any(|s| s.contains(needle)),
            "missing {needle}: {p:?}"
        );
    }
}

#[test]
fn validate_flags_inconsistent_flags() {
    let mut m = Manifest::decode(&fx("complete.json")).unwrap();
    m.state = ManifestState::Failed;
    assert!(m.validate().iter().any(|s| s.contains("state is not done")));
    let mut m = Manifest::decode(&fx("complete.json")).unwrap();
    m.recovered = true;
    assert!(m.validate().iter().any(|s| s.contains("both")));
    let mut m = Manifest::decode(&fx("recovered-partial.json")).unwrap();
    m.complete = true;
    assert!(!m.validate().is_empty());
}

#[test]
fn keys_are_camel_case() {
    let m = Manifest::decode(&fx("complete.json")).unwrap();
    let v: Value = serde_json::from_str(&m.encode()).unwrap();
    for k in ["recordingId", "createdAt", "durationSec", "pausedSec"] {
        assert!(v.get(k).is_some(), "{k}");
    }
    assert!(v["tracks"][1].get("lastHostFrame").is_some());
    assert!(v["clock"].get("t0HostNs").is_some());
    assert!(v.get("recording_id").is_none());
}

#[test]
fn enum_names_are_stable() {
    assert_eq!(ManifestState::from_name("done").as_str(), "done");
    assert_eq!(TrackKind::from_name("audio"), TrackKind::Audio);
    assert_eq!(TrackKind::from_name("pointer"), TrackKind::Pointer);
    assert_eq!(TrackKind::Pointer.as_str(), "pointer");
    assert_eq!(PointerEventKind::from_name("move"), PointerEventKind::Move);
    assert_eq!(PointerEventKind::from_name("down"), PointerEventKind::Down);
    assert_eq!(PointerEventKind::from_name("up"), PointerEventKind::Up);
    assert_eq!(PointerEventKind::from_name("drag"), PointerEventKind::Drag);
    assert_eq!(
        PointerEventKind::from_name("scroll"),
        PointerEventKind::Scroll
    );
}

#[test]
fn pointer_track_and_drift_fields_round_trip() {
    let mut m = Manifest {
        recording_id: "ab12cd34".into(),
        complete: true,
        state: ManifestState::Done,
        created_at: "2026-12-18T10:00:00Z".into(),
        duration_sec: 4.0,
        tracks: vec![
            Track {
                id: "mic".into(),
                kind: TrackKind::Audio,
                file: "mic.m4a".into(),
                sample_rate: Some(48_000),
                channels: Some(1),
                drift_ppm: Some(725.5),
                drift_corrected_frames: Some(140),
                drift_correction_applied: Some(true),
                cursor_in_video: None,
                ..Track::default()
            },
            Track {
                id: "pointer".into(),
                kind: TrackKind::Pointer,
                file: "pointer.json".into(),
                sample_count: Some(2),
                coordinate_space: Some("display".into()),
                include_clicks: Some(true),
                include_keys: Some(false),
                cursor_in_video: None,
                ..Track::default()
            },
        ],
        ..Manifest::default()
    };
    assert!(m.validate().is_empty(), "{:?}", m.validate());
    let encoded = m.encode();
    let v: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(v["tracks"][0]["driftCorrectedFrames"], 140);
    assert_eq!(v["tracks"][0]["driftCorrectionApplied"], true);
    assert_eq!(v["tracks"][1]["kind"], "pointer");
    assert_eq!(v["tracks"][1]["sampleCount"], 2);
    assert_eq!(v["tracks"][1]["coordinateSpace"], "display");
    assert_eq!(v["tracks"][1]["includeClicks"], true);
    assert_eq!(v["tracks"][1]["includeKeys"], false);
    let decoded = Manifest::decode(&encoded).unwrap();
    assert_eq!(m, decoded);
    m.tracks[1].kind = TrackKind::Other("custom".into());
    assert!(
        m.problem_codes()
            .contains(&"track_kind_unknown".to_string())
    );
}

#[test]
fn pointer_sidecar_round_trip_and_defaults() {
    let d = PointerTrackSidecar::default();
    assert_eq!(d.schema, "monio.pointer");
    assert_eq!(d.version, 1);
    assert!(!d.include_keys);
    assert!(!d.include_clicks);

    let minimal = PointerTrackSidecar::from_json_slice(br#"{"schema":"monio.pointer"}"#).unwrap();
    assert_eq!(minimal.version, 1);
    assert!(!minimal.include_keys);
    assert!(!minimal.include_clicks);
    assert!(minimal.samples.is_empty());

    let raw = br#"{
      "schema": "monio.pointer",
      "version": 1,
      "coordinateSpace": "window",
      "includeClicks": true,
      "futureField": 123,
      "samples": [
        { "tNs": "0", "x": 10.5, "y": 20.25, "event": "move", "extra": true },
        { "tNs": "5000000", "x": 12.0, "y": 22.0, "event": "hover", "button": "left", "displayId": "1" }
      ]
    }"#;
    let decoded = PointerTrackSidecar::from_json_slice(raw).unwrap();
    assert!(!decoded.include_keys, "includeKeys must default to false");
    assert_eq!(
        decoded.samples[1].event,
        PointerEventKind::Other("hover".into())
    );
    assert_eq!(
        decoded.problem_codes(),
        vec!["sample_event_unknown".to_string()]
    );
    let bytes = decoded.to_json_vec();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(v.get("futureField").is_none());
    assert!(v["samples"][0].get("extra").is_none());
    assert_eq!(v["samples"][1]["event"], "hover");
    let redecoded = PointerTrackSidecar::from_json_slice(&bytes).unwrap();
    assert_eq!(decoded, redecoded);
}

#[test]
fn pointer_sidecar_refuses_wrong_schema_version_or_bad_json() {
    assert_eq!(
        PointerTrackSidecar::from_json_slice(br#"{"schema":"monio.recording","version":1}"#),
        Err(DecodeError::NotAManifest)
    );
    assert_eq!(
        PointerTrackSidecar::from_json_slice(br#"{"schema":"monio.pointer","version":2}"#),
        Err(DecodeError::UnsupportedManifestVersion(2))
    );
    assert!(matches!(
        PointerTrackSidecar::from_json_slice(b"{not json"),
        Err(DecodeError::Malformed(_))
    ));
    let mut bad = PointerTrackSidecar::new("display");
    bad.samples.push(PointerSample {
        t_ns: "bad".into(),
        x: f64::NAN,
        y: 1.0,
        event: PointerEventKind::Move,
        button: None,
        display_id: None,
        visible: None,
        kind: None,
    });
    assert_eq!(
        bad.problem_codes(),
        vec![
            "sample_coord_invalid".to_string(),
            "sample_ns_invalid".to_string()
        ]
    );
}

#[test]
fn cursor_in_video_round_trips() {
    let mut video = Track {
        id: "video".into(),
        kind: TrackKind::Video,
        file: "video.mp4".into(),
        ..Track::default()
    };
    assert_eq!(video.cursor_in_video, None);
    let m = Manifest {
        recording_id: "ab12cd34".into(),
        complete: true,
        state: ManifestState::Done,
        created_at: "2026-12-18T10:00:00Z".into(),
        duration_sec: 4.0,
        tracks: vec![video.clone()],
        ..Manifest::default()
    };
    let v: Value = serde_json::from_str(&m.encode()).unwrap();
    assert!(
        v["tracks"][0].get("cursorInVideo").is_none(),
        "missing cursorInVideo must stay omitted"
    );

    video.cursor_in_video = Some(false);
    let m = Manifest {
        tracks: vec![video],
        ..m
    };
    let encoded = m.encode();
    let v: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(v["tracks"][0]["cursorInVideo"], false);
    let decoded = Manifest::decode(&encoded).unwrap();
    assert_eq!(decoded.tracks[0].cursor_in_video, Some(false));
    assert_eq!(decoded, m);

    let from_fixture = Manifest::decode(&fx("cursor-separate.json")).unwrap();
    assert_eq!(from_fixture.tracks[0].cursor_in_video, Some(false));
    assert!(from_fixture.validate().is_empty());
}

#[test]
fn pointer_space_clicks_and_kind_round_trip() {
    let sidecar = PointerTrackSidecar {
        coordinate_space: "captureNormalized".into(),
        include_clicks: true,
        space: Some(PointerSpace {
            kind: "display".into(),
            width_pt: 1728.0,
            height_pt: 1117.0,
        }),
        sample_hz: Some(120.0),
        samples: vec![
            PointerSample {
                t_ns: "0".into(),
                x: 0.25,
                y: 0.5,
                event: PointerEventKind::Move,
                visible: Some(true),
                kind: Some("iBeam".into()),
                ..PointerSample::default()
            },
            PointerSample {
                t_ns: "8333333".into(),
                x: 1.0,
                y: 1.0,
                event: PointerEventKind::Move,
                visible: Some(false),
                ..PointerSample::default()
            },
        ],
        clicks: Some(vec![
            PointerClick {
                t_ns: "16666667".into(),
                x: 0.25,
                y: 0.5,
                button: Some("left".into()),
            },
            PointerClick {
                t_ns: "33333333".into(),
                x: 0.4,
                y: 0.6,
                button: None,
            },
        ]),
        ..PointerTrackSidecar::default()
    };
    assert!(
        sidecar.problem_codes().is_empty(),
        "{:?}",
        sidecar.problem_codes()
    );
    let encoded = sidecar.to_json_vec();
    let v: Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(v["space"]["widthPt"], 1728.0);
    assert_eq!(v["space"]["heightPt"], 1117.0);
    assert_eq!(v["sampleHz"], 120.0);
    assert_eq!(v["samples"][0]["kind"], "iBeam");
    assert_eq!(v["samples"][0]["visible"], true);
    assert_eq!(v["samples"][1]["visible"], false);
    assert_eq!(v["clicks"][0]["tNs"], "16666667");
    assert_eq!(v["clicks"][0]["button"], "left");
    assert!(v["clicks"][1].get("button").is_none());
    let decoded = PointerTrackSidecar::from_json_slice(&encoded).unwrap();
    assert_eq!(decoded, sidecar);

    let minimal = PointerTrackSidecar::new("captureNormalized");
    let v: Value = serde_json::from_slice(&minimal.to_json_vec()).unwrap();
    for key in ["space", "sampleHz", "clicks"] {
        assert!(v.get(key).is_none(), "{key} must be omitted when absent");
    }
    let decoded = PointerTrackSidecar::decode(
        r#"{"schema":"monio.pointer","coordinateSpace":"captureNormalized",
            "samples":[{"tNs":"0","x":0.5,"y":0.5,"event":"move","visible":false,"kind":"customKind"}]}"#,
    )
    .unwrap();
    assert_eq!(decoded.samples[0].visible, Some(false));
    assert_eq!(decoded.samples[0].kind.as_deref(), Some("customKind"));
    assert!(
        decoded.problem_codes().is_empty(),
        "unknown kind is kept verbatim"
    );
}
