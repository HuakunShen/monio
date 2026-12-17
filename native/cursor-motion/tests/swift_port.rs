//! The 7 Swift `MotionTests` ported 1:1 (swift/Tests/MonioAgentCursorTests/MotionTests.swift
//! at commit 3fd04df), plus the clamp checks for `fixed_ms` that the Swift tests do not cover.

use monio_cursor_motion::{MotionParams, MotionPlanner, MotionStyle, Pt};

fn close(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
}

fn assert_close(a: f64, b: f64, eps: f64) {
    assert!(close(a, b, eps), "{a} != {b} (eps {eps})");
}

#[test]
fn endpoints_and_monotone_progress() {
    let start = Pt::new(100.0, 100.0);
    let tr = MotionPlanner::plan(start, Pt::new(900.0, 500.0), MotionParams::default());
    let s0 = tr.sample(0.0);
    let s1 = tr.sample(tr.total_seconds());
    assert_close(s0.pos.x, 100.0, 1e-6);
    assert_close(s0.pos.y, 100.0, 1e-6);
    assert_close(s1.pos.x, 900.0, 1e-6);
    assert_close(s1.pos.y, 500.0, 1e-6);
    assert!(s1.finished);
    assert!(s1.arrived);
    // Distance travelled along the way never goes backwards (arc style has no overshoot).
    let mut last = -1.0_f64;
    for i in 0..=200 {
        let s = tr.sample(tr.total_seconds() * f64::from(i) / 200.0);
        let d = (s.pos - start).length();
        assert!(!d.is_nan());
        assert!(d >= last - 1.5, "distance went backwards: {d} < {last}");
        last = last.max(d);
    }
}

#[test]
fn slow_start_fast_middle_slow_arrival() {
    let params = MotionParams {
        arc_size: 0.0,
        ..MotionParams::default()
    };
    let tr = MotionPlanner::plan(Pt::new(0.0, 0.0), Pt::new(1000.0, 0.0), params);
    let a = tr.sample(0.02 * tr.travel_seconds).speed;
    let m = tr.sample(0.5 * tr.travel_seconds).speed;
    let z = tr.sample(0.98 * tr.travel_seconds).speed;
    assert!(m > a * 5.0);
    assert!(m > z * 5.0);
}

#[test]
fn fitts_duration_grows_with_distance_and_is_clamped() {
    let origin = Pt::new(0.0, 0.0);
    let near =
        MotionPlanner::plan(origin, Pt::new(60.0, 0.0), MotionParams::default()).travel_seconds;
    let far =
        MotionPlanner::plan(origin, Pt::new(1500.0, 0.0), MotionParams::default()).travel_seconds;
    assert!(near < far);
    assert!(near >= 0.28);
    assert!(far <= 1.1);
    let small = MotionParams {
        target_width: 6.0,
        ..MotionParams::default()
    };
    let big = MotionParams {
        target_width: 200.0,
        ..MotionParams::default()
    };
    let a = MotionPlanner::plan(origin, Pt::new(500.0, 0.0), small).travel_seconds;
    let b = MotionPlanner::plan(origin, Pt::new(500.0, 0.0), big).travel_seconds;
    assert!(a > b, "smaller target is approached more carefully");
    let fixed = MotionParams {
        fixed_ms: Some(900.0),
        ..MotionParams::default()
    };
    assert_close(
        MotionPlanner::plan(origin, Pt::new(500.0, 0.0), fixed).travel_seconds,
        0.9,
        1e-9,
    );
}

#[test]
fn arc_bulges_sideways_but_straight_does_not() {
    let params = MotionParams {
        arc_size: 0.3,
        ..MotionParams::default()
    };
    let arc = MotionPlanner::plan(Pt::new(0.0, 0.0), Pt::new(1000.0, 0.0), params.clone());
    let mid = arc.sample(arc.travel_seconds * 0.5).pos;
    assert!(mid.y.abs() > 40.0);
    let straight = MotionParams {
        style: MotionStyle::Straight,
        ..params
    };
    let line = MotionPlanner::plan(Pt::new(0.0, 0.0), Pt::new(1000.0, 0.0), straight);
    assert_close(line.sample(line.travel_seconds * 0.5).pos.y, 0.0, 1e-6);
}

#[test]
fn heading_follows_path_then_ends_upright() {
    let params = MotionParams {
        arc_size: 0.0,
        ..MotionParams::default()
    };
    // Moving right: tip points right (clockwise 90 degrees from up).
    let tr = MotionPlanner::plan(Pt::new(0.0, 0.0), Pt::new(1000.0, 0.0), params.clone());
    assert_close(
        tr.sample(tr.travel_seconds * 0.3).heading,
        std::f64::consts::FRAC_PI_2,
        0.05,
    );
    assert_close(tr.sample(tr.total_seconds()).heading, 0.0, 1e-9);
    // Moving down: tip points down (magnitude pi).
    let down = MotionPlanner::plan(Pt::new(0.0, 0.0), Pt::new(0.0, 1000.0), params);
    assert_close(
        down.sample(down.travel_seconds * 0.3).heading.abs(),
        std::f64::consts::PI,
        0.05,
    );
}

#[test]
fn spring_settle_overshoots_bounded_then_rests() {
    let params = MotionParams {
        style: MotionStyle::SpringSettle,
        ..MotionParams::default()
    };
    let max_pt = params.settle_max_pt;
    let tr = MotionPlanner::plan(Pt::new(0.0, 0.0), Pt::new(1000.0, 0.0), params);
    assert!(tr.settle_seconds > 0.0);
    let mut max_dev = 0.0_f64;
    for i in 0..=100 {
        let s = tr.sample(tr.travel_seconds + tr.settle_seconds * f64::from(i) / 100.0);
        max_dev = max_dev.max((s.pos.x - 1000.0).abs());
        assert!((s.pos.x - 1000.0).abs() <= max_pt + 1e-6);
    }
    assert!(max_dev > 1.0);
    let end = tr.sample(tr.total_seconds());
    assert_close(end.pos.x, 1000.0, 1e-6);
    assert!(end.finished);
}

#[test]
fn zero_distance_is_instant_and_finite() {
    let tr = MotionPlanner::plan(
        Pt::new(5.0, 5.0),
        Pt::new(5.0, 5.0),
        MotionParams::default(),
    );
    let s = tr.sample(0.0);
    assert!(s.finished);
    assert_eq!(s.pos, Pt::new(5.0, 5.0));
    assert_eq!(tr.total_seconds(), 0.0);
}

#[test]
fn fixed_ms_is_clamped_to_fitts_range_like_swift() {
    let origin = Pt::new(0.0, 0.0);
    let to = Pt::new(500.0, 0.0);
    let plan = |ms: f64| {
        let p = MotionParams {
            fixed_ms: Some(ms),
            ..MotionParams::default()
        };
        MotionPlanner::plan(origin, to, p).travel_seconds
    };
    assert_close(plan(100.0), 0.28, 1e-12);
    assert_close(plan(5000.0), 1.1, 1e-12);
    assert_close(plan(-50.0), 0.28, 1e-12);
    assert_close(plan(900.0), 0.9, 1e-12);
}
