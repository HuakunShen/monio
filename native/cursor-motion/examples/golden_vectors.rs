//! Writes `testdata/golden-vectors.txt` from the Rust port.
//!
//! Usage: `cargo run -p monio-cursor-motion --example golden_vectors > native/cursor-motion/testdata/golden-vectors.txt`
//!
//! The file holds inputs (`case`, and the sample times in each `sample` line) and expected
//! outputs (`plan`, `sample`). The Rust test and the Swift check tool (`tools/swift/main.swift`)
//! both read the same file. A sample line uses either `s` (absolute seconds) or `f` (a fraction
//! of the planned travel time). A fraction is multiplied by each implementation's own travel
//! time, so `f 1.0` is exactly the end of the travel in both languages and does not depend on
//! whether the two maths libraries agree in the last bit.

use monio_cursor_motion::{MotionParams, MotionPlanner, MotionStyle, Pt};

struct Case {
    id: &'static str,
    style: MotionStyle,
    from: Pt,
    to: Pt,
    arc_size: f64,
    fixed_ms: Option<f64>,
    target_width: f64,
    min_ms: f64,
    max_ms: f64,
}

/// Absolute times in seconds (inputs, decimal literals).
const ABS_SECONDS: [f64; 8] = [-0.5, 0.0, 0.1, 0.25, 0.5, 1.0, 1.2, 2.0];
/// Fractions of the planned travel time (inputs). 1.0 is the exact end of travel.
const TRAVEL_FRACTIONS: [f64; 8] = [-0.5, 0.0, 0.25, 0.5, 0.67, 0.8, 1.0, 2.0];

fn case(id: &'static str) -> Case {
    let d = MotionParams::default();
    Case {
        id,
        style: d.style,
        from: Pt::new(0.0, 0.0),
        to: Pt::new(900.0, 500.0),
        arc_size: d.arc_size,
        fixed_ms: d.fixed_ms,
        target_width: d.target_width,
        min_ms: d.min_ms,
        max_ms: d.max_ms,
    }
}

fn cases() -> Vec<Case> {
    vec![
        case("arc_default_0_0_900_500"),
        Case {
            style: MotionStyle::SpringSettle,
            to: Pt::new(1000.0, 0.0),
            ..case("spring_0_0_1000_0")
        },
        Case {
            style: MotionStyle::Straight,
            to: Pt::new(1000.0, 0.0),
            ..case("straight_0_0_1000_0")
        },
        Case {
            arc_size: 0.0,
            to: Pt::new(1000.0, 0.0),
            ..case("arc_zero_size_0_0_1000_0")
        },
        Case {
            from: Pt::new(5.0, 5.0),
            to: Pt::new(5.0, 5.0),
            ..case("zero_distance")
        },
        Case {
            to: Pt::new(0.3, 0.0),
            style: MotionStyle::SpringSettle,
            ..case("sub_half_point_spring")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(100.0),
            ..case("fixed_100_clamps_to_280")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(5000.0),
            ..case("fixed_5000_clamps_to_1100")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(900.0),
            ..case("fixed_900")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(-50.0),
            ..case("fixed_negative_clamps_to_280")
        },
        Case {
            to: Pt::new(60.0, 0.0),
            ..case("fitts_near_60")
        },
        Case {
            to: Pt::new(1500.0, 0.0),
            ..case("fitts_far_1500_clamps_to_1100")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            target_width: 6.0,
            ..case("fitts_small_target")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            target_width: 200.0,
            ..case("fitts_large_target")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            target_width: -5.0,
            ..case("negative_target_width_uses_1")
        },
        Case {
            to: Pt::new(1000.0, 0.0),
            arc_size: -0.5,
            ..case("negative_arc_size_is_straight")
        },
        Case {
            to: Pt::new(1000.0, 0.0),
            arc_size: 2.0,
            ..case("oversized_arc_size_clamps_to_1")
        },
        Case {
            from: Pt::new(-300.0, -200.0),
            to: Pt::new(-10.0, -40.0),
            ..case("negative_coordinates")
        },
        // R-11 additions (review 19, MF-1).
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(100.0),
            min_ms: 50.0,
            ..case("custom_min_50_fixed_100")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(0.0),
            min_ms: 0.0,
            ..case("fixed_0_at_least_1ms")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(900.0),
            max_ms: 700.0,
            ..case("custom_max_700_fixed_900")
        },
        Case {
            to: Pt::new(500.0, 0.0),
            fixed_ms: Some(900.0),
            min_ms: 600.0,
            max_ms: 500.0,
            ..case("reversed_limits_max_wins")
        },
        Case {
            to: Pt::new(60.0, 0.0),
            target_width: 0.0,
            ..case("target_width_0_short_move")
        },
        Case {
            to: Pt::new(0.4, 0.0),
            ..case("distance_0_4_below_half_point")
        },
        Case {
            to: Pt::new(0.6, 0.0),
            ..case("distance_0_6_above_half_point")
        },
        Case {
            to: Pt::new(100.0, 0.0),
            style: MotionStyle::SpringSettle,
            fixed_ms: Some(900.0),
            ..case("settle_below_cap_100_spring")
        },
        Case {
            to: Pt::new(-500.0, 0.0),
            style: MotionStyle::Straight,
            ..case("straight_left_500")
        },
        Case {
            to: Pt::new(0.0, -500.0),
            style: MotionStyle::Straight,
            ..case("straight_up_500")
        },
        Case {
            to: Pt::new(0.0, 500.0),
            style: MotionStyle::Straight,
            ..case("straight_down_500")
        },
    ]
}

fn style_name(s: MotionStyle) -> &'static str {
    match s {
        MotionStyle::Arc => "arc",
        MotionStyle::SpringSettle => "springSettle",
        MotionStyle::Straight => "straight",
    }
}

fn params_of(c: &Case) -> MotionParams {
    MotionParams {
        style: c.style,
        arc_size: c.arc_size,
        fixed_ms: c.fixed_ms,
        target_width: c.target_width,
        min_ms: c.min_ms,
        max_ms: c.max_ms,
        ..MotionParams::default()
    }
}

fn fixed_text(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{x:?}"),
        None => "none".to_string(),
    }
}

fn main() {
    println!("# monio cursor-motion golden vectors, format v2");
    println!("# generator: monio-cursor-motion Rust port (examples/golden_vectors.rs)");
    println!("# Swift cross-check: the v1 file (18 cases) passed on a Mac: checks 918 failures 0");
    println!("#   (MBP report task_191212ae3479). The cases added in v2 are NOT yet cross-checked");
    println!("#   by Swift; that run is pending (see README.md).");
    println!(
        "# case <id> <style> <from_x> <from_y> <to_x> <to_y> <arc_size> <fixed_ms|none> <target_width> <min_ms> <max_ms>"
    );
    println!("# plan <id> <travel_seconds> <settle_seconds> <total_seconds>");
    println!(
        "# sample <id> s <seconds> <pos_x> <pos_y> <heading> <speed> <arrived 0|1> <finished 0|1>"
    );
    println!(
        "# sample <id> f <travel_fraction> <pos_x> <pos_y> <heading> <speed> <arrived 0|1> <finished 0|1>"
    );
    println!(
        "#   f: seconds = travel_fraction * the plan's travel_seconds, computed by each implementation"
    );
    for c in cases() {
        println!(
            "case {} {} {:?} {:?} {:?} {:?} {:?} {} {:?} {:?} {:?}",
            c.id,
            style_name(c.style),
            c.from.x,
            c.from.y,
            c.to.x,
            c.to.y,
            c.arc_size,
            fixed_text(c.fixed_ms),
            c.target_width,
            c.min_ms,
            c.max_ms
        );
        let tr = MotionPlanner::plan(c.from, c.to, params_of(&c));
        println!(
            "plan {} {:?} {:?} {:?}",
            c.id,
            tr.travel_seconds,
            tr.settle_seconds,
            tr.total_seconds()
        );
        for t in ABS_SECONDS {
            print_sample(c.id, "s", t, tr.sample(t));
        }
        for f in TRAVEL_FRACTIONS {
            let s = tr.sample(f * tr.travel_seconds);
            print_sample(c.id, "f", f, s);
        }
    }
}

fn print_sample(id: &str, mode: &str, value: f64, s: monio_cursor_motion::Sample) {
    println!(
        "sample {} {} {:?} {:?} {:?} {:?} {:?} {} {}",
        id,
        mode,
        value,
        s.pos.x,
        s.pos.y,
        s.heading,
        s.speed,
        u8::from(s.arrived),
        u8::from(s.finished)
    );
}
