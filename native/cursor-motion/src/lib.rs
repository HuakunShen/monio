//! Cursor motion planning: pure maths, no OS, graphics, window or input APIs.
//!
//! Line-by-line port of `swift/Sources/MonioAgentCursor/CursorMotion.swift`
//! (source blob `e76eb54a2060a93060b7ded833c0720860ff19ba` at commit `3fd04df`
//! on `origin/feat/native-host`). Same names (snake_case), same defaults, same
//! clamps, same evaluation order for floating-point expressions.
//!
//! Coordinates are points in a y-down space, origin top-left.
//! `Trajectory::sample` is a pure function of the elapsed seconds.
//!
//! Behaviour notes that the design text must match:
//! - `fixed_ms` is clamped to `min_ms..=max_ms` like the Fitts duration (so the
//!   default 280..=1100 ms range applies): `Some(100.0)` gives 280 ms and
//!   `Some(5000.0)` gives 1100 ms.
//! - A distance under half a point gives zero duration and is finished at once.

#![forbid(unsafe_code)]

use std::f64::consts::PI;
use std::ops::{Add, Mul, Sub};

/// A point or vector in the y-down coordinate space.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

impl Pt {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn length(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

impl Add for Pt {
    type Output = Pt;
    fn add(self, rhs: Pt) -> Pt {
        Pt::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for Pt {
    type Output = Pt;
    fn sub(self, rhs: Pt) -> Pt {
        Pt::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f64> for Pt {
    type Output = Pt;
    fn mul(self, k: f64) -> Pt {
        Pt::new(self.x * k, self.y * k)
    }
}

/// Mirrors Swift `MotionStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MotionStyle {
    /// One confident arc, no bounce (default).
    #[default]
    Arc,
    /// Arc that lands with a soft bounce.
    SpringSettle,
    /// Straight line, minimum-jerk speed.
    Straight,
}

/// Mirrors Swift `MotionParams` with the same defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct MotionParams {
    pub style: MotionStyle,
    /// Arc bulge as a fraction of the distance (0 = straight line). Clamped to 0..=1.
    pub arc_size: f64,
    /// Fitts's law `T = a + b * log2(D / W + 1)` in milliseconds, then clamped to `min_ms..=max_ms`.
    pub fitts_a: f64,
    pub fitts_b: f64,
    pub min_ms: f64,
    pub max_ms: f64,
    /// Width of the target (points). Smaller targets are approached more carefully (longer).
    pub target_width: f64,
    /// When `Some`, overrides the Fitts duration (still clamped to `min_ms..=max_ms`).
    pub fixed_ms: Option<f64>,
    /// Spring settle amplitude as a fraction of the distance, capped at `settle_max_pt`.
    pub settle_amount: f64,
    pub settle_max_pt: f64,
}

impl Default for MotionParams {
    fn default() -> Self {
        Self {
            style: MotionStyle::Arc,
            arc_size: 0.18,
            fitts_a: 170.0,
            fitts_b: 130.0,
            min_ms: 280.0,
            max_ms: 1100.0,
            target_width: 40.0,
            fixed_ms: None,
            settle_amount: 0.05,
            settle_max_pt: 9.0,
        }
    }
}

/// One sampled point of a planned move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub pos: Pt,
    /// Heading of the arrow's tip in radians, 0 = pointing up, positive = clockwise. 0 when at rest.
    pub heading: f64,
    /// Speed in points per second.
    pub speed: f64,
    /// True once the tip has first reached the target.
    pub arrived: bool,
    /// True when the whole move, settle included, is over.
    pub finished: bool,
}

/// A planned move. `sample` is a pure function of the elapsed seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Trajectory {
    pub from: Pt,
    pub to: Pt,
    pub travel_seconds: f64,
    pub settle_seconds: f64,
    c1: Pt,
    c2: Pt,
    params: MotionParams,
}

impl Trajectory {
    pub fn total_seconds(&self) -> f64 {
        self.travel_seconds + self.settle_seconds
    }

    fn min_jerk(t: f64) -> f64 {
        let u = t.clamp(0.0, 1.0);
        u * u * u * (10.0 - 15.0 * u + 6.0 * u * u)
    }

    fn bezier(p0: Pt, p1: Pt, p2: Pt, p3: Pt, t: f64) -> Pt {
        let u = 1.0 - t;
        p0 * (u * u * u) + p1 * (3.0 * u * u * t) + p2 * (3.0 * u * t * t) + p3 * (t * t * t)
    }

    fn bezier_tangent(p0: Pt, p1: Pt, p2: Pt, p3: Pt, t: f64) -> Pt {
        let u = 1.0 - t;
        (p1 - p0) * (3.0 * u * u) + (p2 - p1) * (6.0 * u * t) + (p3 - p2) * (3.0 * t * t)
    }

    pub fn sample(&self, seconds: f64) -> Sample {
        if self.travel_seconds <= 0.0 || (self.to - self.from).length() < 0.5 {
            return Sample {
                pos: self.to,
                heading: 0.0,
                speed: 0.0,
                arrived: true,
                finished: true,
            };
        }
        let t = (seconds / self.travel_seconds).clamp(0.0, 1.0);
        let e = Self::min_jerk(t);
        let mut pos = Self::bezier(self.from, self.c1, self.c2, self.to, e);
        // Speed: d(pos)/dt = tangent(e) * de/dt.
        let tan = Self::bezier_tangent(self.from, self.c1, self.c2, self.to, e);
        let dedt = (30.0 * t * t * (1.0 - t) * (1.0 - t)) / self.travel_seconds;
        let speed = tan.length() * dedt;
        // Heading follows the path tangent, eased out to upright over the last 35% of the move.
        let mut heading = 0.0;
        if tan.length() > 1e-6 && t < 1.0 {
            let raw = tan.x.atan2(-tan.y); // 0 = up, clockwise positive (y is down)
            let fade = if t > 0.65 {
                1.0 - Self::min_jerk((t - 0.65) / 0.35)
            } else {
                1.0
            };
            heading = raw * fade;
        }
        let mut arrived = t >= 1.0;
        let mut finished = t >= 1.0 && self.params.style != MotionStyle::SpringSettle;
        if self.params.style == MotionStyle::SpringSettle && t >= 1.0 && self.settle_seconds > 0.0 {
            let s = ((seconds - self.travel_seconds) / self.settle_seconds).min(1.0);
            let dir = self.to - self.from;
            let len = dir.length().max(1e-6);
            let unit = dir * (1.0 / len);
            let amp = (self.params.settle_amount * len).min(self.params.settle_max_pt);
            // Damped cosine: overshoot first, return, tiny undershoot, rest.
            let wobble = amp * (-4.5 * s).exp() * (2.0 * PI * 1.5 * s).cos() * (1.0 - s);
            pos = self.to + unit * wobble;
            finished = s >= 1.0 - 1e-9 || seconds >= self.total_seconds();
            arrived = true;
        }
        Sample {
            pos,
            heading,
            speed,
            arrived,
            finished,
        }
    }
}

/// Plans a move between two points.
pub struct MotionPlanner;

impl MotionPlanner {
    pub fn plan(from: Pt, to: Pt, params: MotionParams) -> Trajectory {
        let d = (to - from).length();
        let mut ms = match params.fixed_ms {
            Some(fixed) => fixed,
            None => {
                params.fitts_a + params.fitts_b * (d / params.target_width.max(1.0) + 1.0).log2()
            }
        };
        ms = ms.max(params.min_ms).min(params.max_ms);
        if params.fixed_ms.is_some() {
            ms = ms.max(1.0);
        }
        if d < 0.5 {
            ms = 0.0;
        }
        // Control points: along the line at 1/3 and 2/3, pushed sideways by arc_size * distance
        // (always the same side for a given direction so a back-and-forth move does not trace
        // the identical path).
        let line = to - from;
        let n = if d > 0.0 {
            Pt::new(-line.y / d, line.x / d) // unit normal
        } else {
            Pt::new(0.0, 0.0)
        };
        let arc = if params.style == MotionStyle::Straight {
            0.0
        } else {
            params.arc_size.clamp(0.0, 1.0)
        };
        let bulge = arc * d;
        let c1 = from + line * (1.0 / 3.0) + n * (bulge * 0.9);
        let c2 = from + line * (2.0 / 3.0) + n * (bulge * 0.5);
        let settle_seconds = if params.style == MotionStyle::SpringSettle && d >= 0.5 {
            0.42
        } else {
            0.0
        };
        Trajectory {
            from,
            to,
            travel_seconds: ms / 1000.0,
            settle_seconds,
            c1,
            c2,
            params,
        }
    }
}
