//! Golden vectors: `testdata/golden-vectors.txt` holds the inputs (`case`) and the expected
//! outputs (`plan`, `sample`). This test recomputes every output with the Rust port and
//! requires agreement within 1e-9. Flags (`arrived`, `finished`) must match exactly.
//! The same file is the input of the Swift check tool (tools/swift/main.swift).

use std::collections::HashMap;

use monio_cursor_motion::{MotionParams, MotionPlanner, MotionStyle, Pt, Trajectory};

const VECTORS: &str = include_str!("../testdata/golden-vectors.txt");
const EPS: f64 = 1e-9;

struct Spec {
    from: Pt,
    to: Pt,
    params: MotionParams,
}

fn parse_f(s: &str) -> f64 {
    s.parse::<f64>()
        .unwrap_or_else(|e| panic!("bad number {s:?}: {e}"))
}

fn parse_style(s: &str) -> MotionStyle {
    match s {
        "arc" => MotionStyle::Arc,
        "springSettle" => MotionStyle::SpringSettle,
        "straight" => MotionStyle::Straight,
        other => panic!("unknown style {other:?}"),
    }
}

fn parse_case(fields: &[&str]) -> (String, Spec) {
    assert_eq!(
        fields.len(),
        12,
        "case line needs 11 fields after the keyword: {fields:?}"
    );
    let fixed_ms = match fields[8] {
        "none" => None,
        v => Some(parse_f(v)),
    };
    let params = MotionParams {
        style: parse_style(fields[2]),
        arc_size: parse_f(fields[7]),
        fixed_ms,
        target_width: parse_f(fields[9]),
        min_ms: parse_f(fields[10]),
        max_ms: parse_f(fields[11]),
        ..MotionParams::default()
    };
    let spec = Spec {
        from: Pt::new(parse_f(fields[3]), parse_f(fields[4])),
        to: Pt::new(parse_f(fields[5]), parse_f(fields[6])),
        params,
    };
    (fields[1].to_string(), spec)
}

fn assert_close(what: &str, got: f64, want: f64) {
    assert!(
        (got - want).abs() <= EPS,
        "{what}: got {got:?}, expected {want:?} (eps {EPS})"
    );
}

fn plan_of(specs: &HashMap<String, Spec>, id: &str) -> Trajectory {
    let s = specs
        .get(id)
        .unwrap_or_else(|| panic!("plan/sample for unknown case {id}"));
    MotionPlanner::plan(s.from, s.to, s.params.clone())
}

#[test]
fn golden_vectors_match_rust_port() {
    let mut specs: HashMap<String, Spec> = HashMap::new();
    let (mut plans, mut samples) = (0usize, 0usize);
    for line in VECTORS.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields[0] {
            "case" => {
                let (id, spec) = parse_case(&fields);
                assert!(
                    specs.insert(id.clone(), spec).is_none(),
                    "duplicate case {id}"
                );
            }
            "plan" => {
                plans += 1;
                assert_eq!(fields.len(), 5, "plan line: {line}");
                let tr = plan_of(&specs, fields[1]);
                let id = fields[1];
                assert_close(
                    &format!("{id} travel"),
                    tr.travel_seconds,
                    parse_f(fields[2]),
                );
                assert_close(
                    &format!("{id} settle"),
                    tr.settle_seconds,
                    parse_f(fields[3]),
                );
                assert_close(
                    &format!("{id} total"),
                    tr.total_seconds(),
                    parse_f(fields[4]),
                );
            }
            "sample" => {
                samples += 1;
                assert_eq!(fields.len(), 10, "sample line: {line}");
                let id = fields[1];
                let tr = plan_of(&specs, id);
                let value = parse_f(fields[3]);
                let seconds = match fields[2] {
                    "s" => value,
                    "f" => value * tr.travel_seconds,
                    other => panic!("unknown sample mode {other:?}"),
                };
                let s = tr.sample(seconds);
                let what = |k: &str| format!("{id} {}={} {k}", fields[2], fields[3]);
                assert_close(&what("x"), s.pos.x, parse_f(fields[4]));
                assert_close(&what("y"), s.pos.y, parse_f(fields[5]));
                assert_close(&what("heading"), s.heading, parse_f(fields[6]));
                assert_close(&what("speed"), s.speed, parse_f(fields[7]));
                assert_eq!(s.arrived, fields[8] == "1", "{}", what("arrived"));
                assert_eq!(s.finished, fields[9] == "1", "{}", what("finished"));
            }
            other => panic!("unknown vector keyword {other:?}"),
        }
    }
    assert_eq!(specs.len(), 29, "golden file must hold the 29 v2 cases");
    assert_eq!(plans, specs.len(), "every case needs one plan line");
    assert_eq!(
        samples,
        specs.len() * 16,
        "every case needs 8 absolute and 8 fraction sample lines"
    );
}

#[test]
fn fixed_ms_clamp_literal_values() {
    // Independent of the vector file: these are the design-text values that must hold.
    let to = Pt::new(500.0, 0.0);
    let at = |ms: f64| {
        let p = MotionParams {
            fixed_ms: Some(ms),
            ..MotionParams::default()
        };
        MotionPlanner::plan(Pt::new(0.0, 0.0), to, p).travel_seconds
    };
    assert_eq!(at(100.0), 0.28);
    assert_eq!(at(5000.0), 1.1);
    assert_eq!(at(900.0), 0.9);
}
