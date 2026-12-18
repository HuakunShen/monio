//! Shared manifest fixtures (single source of truth, also read by the Swift `MonioRecordManifestTests`).
//!
//! Every `<name>.json` in `shared-fixtures/` has a sibling `<name>.expect.json` describing what BOTH
//! languages must conclude. Cross-language runs use the env var `MONIO_COMPAT_DIR`:
//! - Rust writes its re-encoded fixtures to `$MONIO_COMPAT_DIR/rust/` (`compat_write_rust_encoded`).
//! - Swift decodes `$MONIO_COMPAT_DIR/rust/` and writes `$MONIO_COMPAT_DIR/swift/`.
//! - Rust decodes `$MONIO_COMPAT_DIR/swift/` (`compat_read_swift_encoded`).

use monio_record_manifest::{DecodeError, Manifest, PointerTrackSidecar};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn shared_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("shared-fixtures")
}

/// Fixture names (without `.json`), found by scanning the directory. Fails loudly if the dir is missing.
fn fixture_names() -> Vec<String> {
    let dir = shared_dir();
    let entries = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("shared fixtures missing at {}: {e}", dir.display()));
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".json") && !f.ends_with(".expect.json"))
        .map(|f| f.trim_end_matches(".json").to_string())
        .collect();
    names.sort();
    assert!(
        names.len() >= 6,
        "expected at least 6 shared fixtures, found {names:?}"
    );
    names
}

fn read_fixture(name: &str) -> String {
    let p = shared_dir().join(format!("{name}.json"));
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

fn read_expect(name: &str) -> Value {
    let p = shared_dir().join(format!("{name}.expect.json"));
    let text = std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("expectation file missing {}: {e}", p.display()));
    serde_json::from_str(&text).unwrap()
}

/// Maps a Rust decode error onto the refusal names used in the expectation files.
fn refusal_name(e: &DecodeError) -> &'static str {
    match e {
        DecodeError::Malformed(_) | DecodeError::NotAManifest => "notAManifest",
        DecodeError::UnsupportedManifestVersion(_) => "unsupportedManifestVersion",
    }
}

/// Checks one document (text) against its expectation. `label` names the source in failures.
fn assert_expectation(label: &str, text: &str, expect: &Value) {
    let decodes = expect["decodes"].as_bool().expect("expect.decodes");
    if expect["schema"].as_str() == Some(PointerTrackSidecar::SCHEMA) {
        // A pointer sidecar is not a recording manifest (`NotAManifest`).
        assert_eq!(
            Manifest::decode(text),
            Err(DecodeError::NotAManifest),
            "{label}: pointer sidecar must not decode as recording manifest"
        );
        match PointerTrackSidecar::from_json_slice(text.as_bytes()) {
            Err(e) => {
                assert!(
                    !decodes,
                    "{label}: expected pointer sidecar to decode, got {e}"
                );
                assert_eq!(
                    Some(refusal_name(&e)),
                    expect["refusal"].as_str(),
                    "{label}: refusal mismatch"
                );
            }
            Ok(s) => {
                assert!(
                    decodes,
                    "{label}: expected pointer sidecar refusal, but it decoded"
                );
                assert_eq!(
                    s.coordinate_space,
                    expect["coordinateSpace"].as_str().unwrap(),
                    "{label}: coordinateSpace"
                );
                assert_eq!(
                    s.include_clicks,
                    expect["includeClicks"].as_bool().unwrap(),
                    "{label}: includeClicks"
                );
                assert_eq!(
                    s.include_keys,
                    expect["includeKeys"].as_bool().unwrap(),
                    "{label}: includeKeys"
                );
                assert_eq!(
                    s.samples.len(),
                    expect["sampleCount"].as_u64().unwrap() as usize,
                    "{label}: sampleCount"
                );
                let mut want: Vec<String> = expect["problemCodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                want.sort();
                assert_eq!(s.problem_codes(), want, "{label}: problemCodes");
            }
        }
        return;
    }
    match Manifest::decode(text) {
        Err(e) => {
            assert!(!decodes, "{label}: expected to decode, got {e}");
            assert_eq!(
                Some(refusal_name(&e)),
                expect["refusal"].as_str(),
                "{label}: refusal mismatch"
            );
        }
        Ok(m) => {
            assert!(decodes, "{label}: expected refusal, but it decoded");
            assert_eq!(
                m.complete,
                expect["complete"].as_bool().unwrap(),
                "{label}: complete"
            );
            assert_eq!(
                m.recovered,
                expect["recovered"].as_bool().unwrap(),
                "{label}: recovered"
            );
            assert_eq!(
                m.state.as_str(),
                expect["state"].as_str().unwrap(),
                "{label}: state"
            );
            assert!(
                (m.duration_sec - expect["durationSec"].as_f64().unwrap()).abs() < 1e-9,
                "{label}: durationSec {}",
                m.duration_sec
            );
            assert_eq!(
                m.tracks.len(),
                expect["trackCount"].as_u64().unwrap() as usize,
                "{label}: trackCount"
            );
            let mut want: Vec<String> = expect["problemCodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            want.sort();
            assert_eq!(m.problem_codes(), want, "{label}: problemCodes");
            let mut keys: Vec<String> = m.extensions.keys().cloned().collect();
            keys.sort();
            let mut want_keys: Vec<String> = expect["extensionKeys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            want_keys.sort();
            assert_eq!(keys, want_keys, "{label}: extensionKeys");
        }
    }
}

#[test]
fn every_shared_fixture_matches_its_expectation() {
    for name in fixture_names() {
        assert_expectation(&name, &read_fixture(&name), &read_expect(&name));
    }
}

#[test]
fn every_decodable_fixture_round_trips() {
    for name in fixture_names() {
        let expect = read_expect(&name);
        if expect["decodes"] != Value::Bool(true) {
            continue;
        }
        if expect["schema"].as_str() == Some(PointerTrackSidecar::SCHEMA) {
            let a = PointerTrackSidecar::from_json_slice(read_fixture(&name).as_bytes()).unwrap();
            let once = a.to_json_vec();
            let b = PointerTrackSidecar::from_json_slice(&once).unwrap();
            assert_eq!(a, b, "{name}: decode(encode(x)) != x");
            assert_eq!(once, b.to_json_vec(), "{name}: encoding is not stable");
            assert_expectation(
                &format!("{name} re-encoded"),
                std::str::from_utf8(&once).unwrap(),
                &expect,
            );
            continue;
        }
        let a = Manifest::decode(&read_fixture(&name)).unwrap();
        let once = a.encode();
        let b = Manifest::decode(&once).unwrap();
        assert_eq!(a, b, "{name}: decode(encode(x)) != x");
        assert_eq!(once, b.encode(), "{name}: encoding is not stable");
        assert_expectation(&format!("{name} re-encoded"), &once, &expect);
    }
}

#[test]
fn compat_write_rust_encoded() {
    let Some(dir) = std::env::var_os("MONIO_COMPAT_DIR") else {
        eprintln!("MONIO_COMPAT_DIR unset: skipping Rust write side");
        return;
    };
    let out = PathBuf::from(dir).join("rust");
    std::fs::create_dir_all(&out).unwrap();
    for name in fixture_names() {
        let expect = read_expect(&name);
        if expect["decodes"] != Value::Bool(true) {
            continue;
        }
        if expect["schema"].as_str() == Some(PointerTrackSidecar::SCHEMA) {
            let encoded = PointerTrackSidecar::from_json_slice(read_fixture(&name).as_bytes())
                .unwrap()
                .to_json_vec();
            std::fs::write(out.join(format!("{name}.json")), encoded).unwrap();
            continue;
        }
        let encoded = Manifest::decode(&read_fixture(&name)).unwrap().encode();
        std::fs::write(out.join(format!("{name}.json")), encoded).unwrap();
    }
}

#[test]
fn compat_read_swift_encoded() {
    let Some(dir) = std::env::var_os("MONIO_COMPAT_DIR") else {
        eprintln!("MONIO_COMPAT_DIR unset: skipping Rust read side");
        return;
    };
    let swift = PathBuf::from(dir).join("swift");
    for name in fixture_names() {
        if read_expect(&name)["decodes"] != Value::Bool(true) {
            continue;
        }
        let p = swift.join(format!("{name}.json"));
        let text = std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("Swift-encoded file missing {}: {e}", p.display()));
        assert_expectation(&format!("swift-encoded {name}"), &text, &read_expect(&name));
    }
}
