use monio_record_manifest::*;
use serde_json::Value;

fn fx(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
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
    assert_eq!(m.validate(), Vec::<String>::new());
}

#[test]
fn golden_complete_reencodes_to_identical_json() {
    let orig: Value = serde_json::from_str(&fx("complete.json")).unwrap();
    let m = Manifest::decode(&fx("complete.json")).unwrap();
    let again: Value = serde_json::from_str(&m.encode()).unwrap();
    assert_eq!(orig, again);
}

#[test]
fn golden_recovered_partial_validates() {
    let m = Manifest::decode(&fx("recovered_partial.json")).unwrap();
    assert!(m.recovered && !m.complete);
    assert_eq!(m.completeness, Completeness::RecoveredPartial);
    assert!(m.validate().is_empty(), "{:?}", m.validate());
}

#[test]
fn round_trip_is_stable() {
    for f in [
        "complete.json",
        "recovered_partial.json",
        "unknown_fields.json",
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
    let m = Manifest::decode(&fx("unknown_fields.json")).unwrap();
    assert_eq!(m.recording_id, "ffeeddccbbaa9988");
    assert_eq!(
        m.extensions.get("vendor.x").and_then(Value::as_str),
        Some("y")
    );
}

#[test]
fn unknown_enum_strings_round_trip_as_other() {
    let m = Manifest::decode(&fx("unknown_fields.json")).unwrap();
    assert_eq!(m.state, ManifestState::Other("hibernating".into()));
    assert_eq!(m.completeness, Completeness::Other("somethingNew".into()));
    assert_eq!(m.tracks[0].kind, TrackKind::Other("hologram".into()));
    let v: Value = serde_json::from_str(&m.encode()).unwrap();
    assert_eq!(v["state"], "hibernating");
    assert_eq!(v["completeness"], "somethingNew");
    assert_eq!(v["tracks"][0]["kind"], "hologram");
}

#[test]
fn unknown_enum_values_are_reported_by_validate() {
    let m = Manifest::decode(&fx("unknown_fields.json")).unwrap();
    let p = m.validate();
    assert!(p.iter().any(|s| s.contains("unknown state")), "{p:?}");
    assert!(
        p.iter().any(|s| s.contains("unknown completeness")),
        "{p:?}"
    );
    assert!(p.iter().any(|s| s.contains("kind")), "{p:?}");
}

#[test]
fn missing_optional_keys_default() {
    let m = Manifest::decode(&fx("minimal.json")).unwrap();
    assert!(m.tracks.is_empty() && m.segments.is_empty());
    assert_eq!(m.duration_sec, 0.0);
    assert!(m.clock.is_none() && m.limits.is_none() && m.released_at.is_none());
    assert!(!m.complete);
    assert!(m.validate().is_empty(), "{:?}", m.validate());
}

#[test]
fn higher_major_version_is_refused() {
    assert_eq!(
        Manifest::decode(&fx("v2.json")),
        Err(DecodeError::UnsupportedManifestVersion(2))
    );
}

#[test]
fn malformed_json_is_refused() {
    assert!(matches!(
        Manifest::decode("{not json"),
        Err(DecodeError::Malformed(_))
    ));
    assert!(matches!(
        Manifest::decode(r#"{"tracks": 5}"#),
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
fn validate_flags_inconsistent_completeness() {
    let mut m = Manifest::decode(&fx("complete.json")).unwrap();
    m.state = ManifestState::Failed;
    assert!(m.validate().iter().any(|s| s.contains("state is not done")));
    let mut m = Manifest::decode(&fx("complete.json")).unwrap();
    m.recovered = true;
    assert!(m.validate().iter().any(|s| s.contains("both")));
    let mut m = Manifest::decode(&fx("recovered_partial.json")).unwrap();
    m.completeness = Completeness::Complete;
    assert!(!m.validate().is_empty());
}

#[test]
fn keys_are_camel_case() {
    let m = Manifest::decode(&fx("complete.json")).unwrap();
    let v: Value = serde_json::from_str(&m.encode()).unwrap();
    for k in [
        "recordingId",
        "createdAt",
        "durationSec",
        "pausedSec",
        "releasedAt",
    ] {
        if k != "releasedAt" {
            assert!(v.get(k).is_some(), "{k}");
        }
    }
    assert!(v["tracks"][1].get("lastHostFrame").is_some());
    assert!(v["clock"].get("t0HostNs").is_some());
    assert!(v.get("recording_id").is_none());
}

#[test]
fn enum_names_are_stable() {
    assert_eq!(ManifestState::from_name("done").as_str(), "done");
    assert_eq!(Completeness::from_name("complete"), Completeness::Complete);
    assert_eq!(TrackKind::from_name("audio"), TrackKind::Audio);
}
