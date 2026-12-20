// Zoom regions whose camera follows the pointer. A dead-zone follower is stateful, so each following region's path is
// computed once, on a fixed time grid, when the camera is built; `state(at:)` is then pure and safe in any order.
import Foundation

public struct ZoomCamera: Sendable {
  /// The pointer at a source time, normalized to the CROPPED frame (top-left origin); nil when there is none.
  public typealias Cursor = @Sendable (Double) -> (x: Double, y: Double)?

  /// The pointer moves this far (of the half viewport) from the centre before the camera follows.
  static let deadZone = 0.4
  /// The pointer is never further than this (of the half viewport) from the centre.
  static let margin = 0.85
  private static let step = 1.0 / 60
  private static let maxSteps = 60 * 60 * 60 * 4
  private static let easeSigma = 0.18

  private let regions: [ZoomRegion]
  private let keyframes: [ZoomRegions.Tagged]
  private let cursor: Cursor
  private var tracks: [Int: [(x: Double, y: Double)]] = [:]

  public init(regions: [ZoomRegion], transition: Double = ZoomRegions.defaultTransition, cursor: @escaping Cursor) {
    let sorted = ZoomRegions.sorted(regions)
    self.regions = sorted
    self.cursor = cursor
    keyframes = ZoomRegions.tagged(regions: sorted, transition: transition)
    for (i, r) in sorted.enumerated() where r.follow {
      tracks[i] = Self.track(r, length: r.end - r.start + max(0, transition), cursor: cursor)
    }
  }

  private static func track(_ r: ZoomRegion, length: Double, cursor: Cursor) -> [(x: Double, y: Double)] {
    let count = length.isFinite ? min(maxSteps, max(0, Int((length / step).rounded(.up)))) + 1 : 1
    let half = 0.5 / max(1, r.scale)
    func clamp(_ v: Double, _ lo: Double, _ hi: Double) -> Double { min(max(v, lo), hi) }
    func inFrame(_ v: Double) -> Double { clamp(v, half, 1 - half) }
    var points: [(x: Double, y: Double)?] = []
    var raw: [(x: Double, y: Double)] = []
    var at = (x: inFrame(r.cx), y: inFrame(r.cy))
    let dz = half * deadZone
    for k in 0..<count {
      let p = cursor(r.start + Double(k) * step)
      if let p { at = (inFrame(clamp(at.x, p.x - dz, p.x + dz)), inFrame(clamp(at.y, p.y - dz, p.y + dz))) }
      points.append(p)
      raw.append(at)
    }
    // Ease the follower without lag (it starts moving just before the pointer leaves the dead zone).
    let n = Int((3 * easeSigma / step).rounded(.up))
    let weights = (-n...n).map { exp(-pow(Double($0) * step, 2) / (2 * easeSigma * easeSigma)) }
    let total = weights.reduce(0, +)
    let m = half * margin
    return (0..<count).map { k in
      var x = 0.0, y = 0.0
      for j in -n...n {
        let s = raw[min(max(k + j, 0), count - 1)]
        x += s.x * weights[j + n]; y += s.y * weights[j + n]
      }
      x /= total; y /= total
      if let p = points[k] { x = inFrame(clamp(x, p.x - m, p.x + m)); y = inFrame(clamp(y, p.y - m, p.y + m)) }
      return (x, y)
    }
  }

  private func focus(_ k: ZoomRegions.Tagged, at t: Double) -> (x: Double, y: Double) {
    guard let i = k.owner, let track = tracks[i] else { return (k.keyframe.cx, k.keyframe.cy) }
    let f = min(max((t - regions[i].start) / Self.step, 0), Double(track.count - 1))
    let a = Int(f), b = min(a + 1, track.count - 1)
    let u = f - Double(a)
    return (track[a].x + (track[b].x - track[a].x) * u, track[a].y + (track[b].y - track[a].y) * u)
  }

  public func state(at t: Double) -> ZoomState {
    guard let first = keyframes.first, let last = keyframes.last else { return .identity }
    var out: ZoomState
    if t <= first.keyframe.time {
      let c = focus(first, at: t)
      out = ZoomState(scale: first.keyframe.scale, cx: c.x, cy: c.y)
    } else if t >= last.keyframe.time {
      let c = focus(last, at: t)
      out = ZoomState(scale: last.keyframe.scale, cx: c.x, cy: c.y)
    } else {
      let i = keyframes.firstIndex { t <= $0.keyframe.time } ?? keyframes.count - 1
      let a = keyframes[i - 1], b = keyframes[i]
      let span = b.keyframe.time - a.keyframe.time
      let f = span <= 0 ? 1 : b.keyframe.easing.apply((t - a.keyframe.time) / span)
      let p = focus(a, at: t), q = focus(b, at: t)
      out = ZoomState(scale: a.keyframe.scale + (b.keyframe.scale - a.keyframe.scale) * f,
                      cx: p.x + (q.x - p.x) * f, cy: p.y + (q.y - p.y) * f)
    }
    // While a following region drives the camera (including its ramps), the pointer stays in the viewport.
    if let i = regions.lastIndex(where: { $0.start <= t }), regions[i].follow, out.scale > 1, let p = cursor(t) {
      let half = 0.5 / out.scale, m = half * Self.margin
      out.cx = min(max(min(max(out.cx, p.x - m), p.x + m), half), 1 - half)
      out.cy = min(max(min(max(out.cy, p.y - m), p.y + m), half), 1 - half)
    }
    return out
  }
}
