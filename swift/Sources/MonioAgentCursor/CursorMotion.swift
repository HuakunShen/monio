// Cursor motion planning: pure maths, no AppKit, fully testable.
//
// Same ingredients as the agent cursors in computer-use drivers (cua's `cua-cursor-motion`):
//   path     a gentle cubic-Bezier arc instead of a straight line,
//   ease     minimum-jerk speed curve (slow start, fast middle, slow arrival),
//   duration Fitts's law: longer and smaller-target moves take longer, clamped,
//   settle   a small damped overshoot after arrival (spring) or none,
//   heading  the arrow's tip follows the path tangent while moving and eases back upright on arrival.
// Coordinates are points in a y-down space (the same space as CGEvent / Accessibility), origin top-left.
import Foundation

public struct Pt: Equatable, Sendable {
  public var x: Double, y: Double
  public init(_ x: Double, _ y: Double) { self.x = x; self.y = y }
  public static func + (a: Pt, b: Pt) -> Pt { Pt(a.x + b.x, a.y + b.y) }
  public static func - (a: Pt, b: Pt) -> Pt { Pt(a.x - b.x, a.y - b.y) }
  public static func * (a: Pt, k: Double) -> Pt { Pt(a.x * k, a.y * k) }
  public var length: Double { (x * x + y * y).squareRoot() }
}

public enum MotionStyle: String, Sendable {
  case arc          // one confident arc, no bounce (default)
  case springSettle // arc that lands with a soft bounce
  case straight     // straight line, min-jerk speed
}

public struct MotionParams: Sendable {
  public var style: MotionStyle = .arc
  /// Arc bulge as a fraction of the distance (0 = straight line). Clamped to 0...1.
  public var arcSize: Double = 0.18
  /// Fitts's law `T = a + b * log2(D / W + 1)` in milliseconds, then clamped to `minMs...maxMs`.
  public var fittsA: Double = 170, fittsB: Double = 130, minMs: Double = 280, maxMs: Double = 1100
  /// Width of the target (points). Smaller targets are approached more carefully (longer).
  public var targetWidth: Double = 40
  /// When non-nil, overrides the Fitts duration.
  public var fixedMs: Double? = nil
  /// Spring settle amplitude as a fraction of the distance, capped at `settleMaxPt`.
  public var settleAmount: Double = 0.05, settleMaxPt: Double = 9
  public init() {}
}

/// A planned move. `sample(at:)` is a pure function of the elapsed seconds.
public struct Trajectory: Sendable {
  public struct Sample: Sendable {
    public var pos: Pt
    /// Heading of the arrow's tip in radians, 0 = pointing up, positive = clockwise. 0 when at rest.
    public var heading: Double
    /// Speed in points per second.
    public var speed: Double
    /// True once the tip has first reached the target.
    public var arrived: Bool
    /// True when the whole move, settle included, is over.
    public var finished: Bool
  }
  public let from: Pt, to: Pt
  public let travelSeconds: Double
  public let settleSeconds: Double
  let c1: Pt, c2: Pt
  let params: MotionParams
  public var totalSeconds: Double { travelSeconds + settleSeconds }

  static func minJerk(_ t: Double) -> Double { let u = min(max(t, 0), 1); return u * u * u * (10 - 15 * u + 6 * u * u) }
  static func bezier(_ p0: Pt, _ p1: Pt, _ p2: Pt, _ p3: Pt, _ t: Double) -> Pt {
    let u = 1 - t
    return p0 * (u * u * u) + p1 * (3 * u * u * t) + p2 * (3 * u * t * t) + p3 * (t * t * t)
  }
  static func bezierTangent(_ p0: Pt, _ p1: Pt, _ p2: Pt, _ p3: Pt, _ t: Double) -> Pt {
    let u = 1 - t
    return (p1 - p0) * (3 * u * u) + (p2 - p1) * (6 * u * t) + (p3 - p2) * (3 * t * t)
  }

  public func sample(at seconds: Double) -> Sample {
    if travelSeconds <= 0 || (to - from).length < 0.5 {
      return Sample(pos: to, heading: 0, speed: 0, arrived: true, finished: true)
    }
    let t = min(max(seconds / travelSeconds, 0), 1)
    let e = Trajectory.minJerk(t)
    var pos = Trajectory.bezier(from, c1, c2, to, e)
    // Speed: d(pos)/dt = tangent(e) * de/dt.
    let tan = Trajectory.bezierTangent(from, c1, c2, to, e)
    let dedt = (30 * t * t * (1 - t) * (1 - t)) / travelSeconds
    let speed = tan.length * dedt
    // Heading follows the path tangent, eased out to upright over the last 35% of the move.
    var heading = 0.0
    if tan.length > 1e-6 && t < 1 {
      let raw = atan2(tan.x, -tan.y)  // 0 = up, clockwise positive (y is down)
      let fade = t > 0.65 ? 1 - Trajectory.minJerk((t - 0.65) / 0.35) : 1
      heading = raw * fade
    }
    var arrived = t >= 1
    var finished = t >= 1 && params.style != .springSettle
    if params.style == .springSettle && t >= 1 && settleSeconds > 0 {
      let s = min((seconds - travelSeconds) / settleSeconds, 1)
      let dir = (to - from)
      let len = max(dir.length, 1e-6)
      let unit = dir * (1 / len)
      let amp = min(params.settleAmount * len, params.settleMaxPt)
      // Damped cosine: overshoot first, return, tiny undershoot, rest.
      let wobble = amp * exp(-4.5 * s) * cos(2 * .pi * 1.5 * s) * (1 - s)
      pos = to + unit * wobble
      finished = s >= 1 - 1e-9 || seconds >= totalSeconds
      arrived = true
    }
    return Sample(pos: pos, heading: heading, speed: speed, arrived: arrived, finished: finished)
  }
}

public enum MotionPlanner {
  public static func plan(from: Pt, to: Pt, params: MotionParams = MotionParams()) -> Trajectory {
    let d = (to - from).length
    var ms = params.fixedMs ?? (params.fittsA + params.fittsB * log2(d / max(params.targetWidth, 1) + 1))
    ms = min(max(ms, params.minMs), params.maxMs)
    if params.fixedMs != nil { ms = max(ms, 1) }
    if d < 0.5 { ms = 0 }
    // Control points: along the line at 1/3 and 2/3, pushed sideways by arcSize * distance (always the same
    // side for a given direction so a back-and-forth move does not trace the identical path).
    let line = to - from
    let n = d > 0 ? Pt(-line.y / d, line.x / d) : Pt(0, 0)  // unit normal
    let bulge = (params.style == .straight ? 0 : min(max(params.arcSize, 0), 1)) * d
    let c1 = from + line * (1.0 / 3.0) + n * (bulge * 0.9)
    let c2 = from + line * (2.0 / 3.0) + n * (bulge * 0.5)
    let settle = params.style == .springSettle && d >= 0.5 ? 0.42 : 0
    return Trajectory(from: from, to: to, travelSeconds: ms / 1000, settleSeconds: settle, c1: c1, c2: c2, params: params)
  }
}
