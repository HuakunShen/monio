// A pointer track (pointer.json sidecar) as a queryable path in source seconds. Pure: no media, no CoreGraphics.
// Coordinates are `captureNormalized`: 0...1 of the captured content, origin top-left.
import Foundation
import MonioRecordManifest

public enum PointerPathError: Error, Equatable {
  /// Only `captureNormalized` is supported; legacy point spaces cannot be placed on a captured frame.
  case unsupportedSpace(String)
  case empty
  /// The sample at this index has a non-decimal `tNs` or non-finite coordinates.
  case badSample(Int)
}

public struct PointerState: Equatable, Sendable {
  /// Capture-normalized, top-left origin.
  public var x: Double
  public var y: Double
  public var pressed: Bool
  /// "arrow" when the sample did not record a kind.
  public var kind: String
  public init(x: Double, y: Double, pressed: Bool, kind: String) {
    self.x = x; self.y = y; self.pressed = pressed; self.kind = kind
  }
}

public struct PointerClickPoint: Equatable, Sendable {
  /// Source seconds.
  public var t: Double
  public var x: Double
  public var y: Double
  public init(t: Double, x: Double, y: Double) { self.t = t; self.x = x; self.y = y }
}

public struct PointerPath: Sendable, Equatable {
  /// Natural cursor height in points when no space says otherwise.
  public static let naturalHeightPt = 22.0
  /// Gaps longer than this are held, not interpolated (a pause cut must not be swept across).
  public static let maxInterpolationGapSec = 0.25

  /// 22 / space.heightPt; 0.03 without a usable space.
  public let naturalHeightNorm: Double
  public let sampleCount: Int
  public let visibleSampleCount: Int
  /// `sidecar.clicks`; falls back to the left-button `down` samples when the list is absent.
  public let clicks: [PointerClickPoint]
  /// Where a button went down or up (where a drag begins and ends).
  public let pressEdges: [PointerClickPoint]

  private struct Sample: Equatable, Sendable {
    var t: Double
    var x: Double
    var y: Double
    var visible: Bool
    var pressed: Bool
    var kind: String
  }
  private struct Raw {
    var t: Double
    var index: Int
    var sample: PointerSample
  }
  private let samples: [Sample]

  public init(sidecar: PointerTrackSidecar) throws {
    guard sidecar.coordinateSpace == PointerTrackSidecar.normalizedSpace else {
      throw PointerPathError.unsupportedSpace(sidecar.coordinateSpace)
    }
    guard !sidecar.samples.isEmpty else { throw PointerPathError.empty }

    var raw: [Raw] = []
    raw.reserveCapacity(sidecar.samples.count)
    for (i, s) in sidecar.samples.enumerated() {
      guard let ns = Self.nanoseconds(s.tNs), s.x.isFinite, s.y.isFinite else { throw PointerPathError.badSample(i) }
      raw.append(Raw(t: Double(ns) / 1e9, index: i, sample: s))
    }
    // Stable by time, then by file order.
    let sorted = raw.sorted { $0.t != $1.t ? $0.t < $1.t : $0.index < $1.index }

    var out: [Sample] = []
    out.reserveCapacity(sorted.count)
    var downPoints: [PointerClickPoint] = []
    var pressed = false
    var edges: [PointerClickPoint] = []
    for r in sorted {
      let s = r.sample
      if s.event == .down || s.event == .up { edges.append(PointerClickPoint(t: r.t, x: s.x, y: s.y)) }
      switch s.event {
      case .down, .drag: pressed = true
      case .up: pressed = false
      default: break
      }
      if s.event == .down, s.button == nil || s.button == "left" {
        downPoints.append(PointerClickPoint(t: r.t, x: s.x, y: s.y))
      }
      let kind = (s.kind?.isEmpty == false) ? s.kind! : "arrow"
      out.append(Sample(t: r.t, x: s.x, y: s.y, visible: s.visible ?? true, pressed: pressed, kind: kind))
    }
    samples = out
    pressEdges = edges
    sampleCount = out.count
    visibleSampleCount = out.filter(\.visible).count

    if let list = sidecar.clicks {
      clicks = list.compactMap { c -> PointerClickPoint? in
        guard let ns = Self.nanoseconds(c.tNs), c.x.isFinite, c.y.isFinite else { return nil }
        return PointerClickPoint(t: Double(ns) / 1e9, x: c.x, y: c.y)
      }.sorted { $0.t < $1.t }
    } else {
      clicks = downPoints
    }

    if let space = sidecar.space, space.heightPt.isFinite, space.heightPt > 0 {
      naturalHeightNorm = Self.naturalHeightPt / space.heightPt
    } else {
      naturalHeightNorm = 0.03
    }
  }

  /// State at source time `t`. `nil` = nothing to draw (the sample at or before `t` is not visible).
  /// Before the first sample and after the last one the path holds; a gap longer than `maxInterpolationGapSec` holds.
  public func state(at t: Double) -> PointerState? {
    guard let first = samples.first else { return nil }
    if !(t > first.t) { return first.visible ? Self.plain(first) : nil }  // also catches NaN
    var lo = 0
    var hi = samples.count - 1
    while lo < hi {
      let mid = (lo + hi + 1) / 2
      if samples[mid].t <= t { lo = mid } else { hi = mid - 1 }
    }
    let a = samples[lo]
    guard a.visible else { return nil }
    guard lo + 1 < samples.count else { return Self.plain(a) }
    let b = samples[lo + 1]
    let gap = b.t - a.t
    if gap <= 0 || gap > Self.maxInterpolationGapSec { return Self.plain(a) }
    let f = min(1, max(0, (t - a.t) / gap))
    let base = Self.plain(a)
    return PointerState(x: a.x + (b.x - a.x) * f, y: a.y + (b.y - a.y) * f, pressed: base.pressed, kind: base.kind)
  }

  private static func plain(_ s: Sample) -> PointerState {
    PointerState(x: s.x, y: s.y, pressed: s.pressed, kind: s.kind)
  }

  /// Decimal nanosecond string (optional leading '-') to Int64.
  private static func nanoseconds(_ s: String) -> Int64? {
    let digits = s.hasPrefix("-") ? s.dropFirst() : Substring(s)
    guard !digits.isEmpty, digits.allSatisfy({ $0 >= "0" && $0 <= "9" }) else { return nil }
    return Int64(s)
  }
}

/// A pointer path with its jitter and sharp turns eased out: a zero-lag low-pass of `PointerPath`, evaluated from the
/// samples around `t` alone, so preview, export and random access agree. At every click (and button press or release)
/// the recorded position is returned exactly. With `smoothing` 0 it is the path itself.
public struct SmoothedPointerPath: Sendable {
  /// Standard deviation of the filter at smoothing 1, in seconds.
  static let maxSigma = 0.12
  private static let step = 1.0 / 120

  public let path: PointerPath
  private let sigma: Double
  /// How far around an anchor its correction reaches.
  private let reach: Double
  private var anchors: [(t: Double, ex: Double, ey: Double)] = []

  public init(path: PointerPath, smoothing: Double) {
    self.path = path
    sigma = smoothing.isFinite ? min(max(smoothing, 0), 1) * Self.maxSigma : 0
    reach = max(3 * sigma, 0.15)
    guard sigma > 0 else { return }
    // Clicks first, so that a click wins over a press edge at the same moment.
    let all = path.clicks.map { (0, $0) } + path.pressEdges.map { (1, $0) }
    var kept: [PointerClickPoint] = []
    for (_, p) in all.sorted(by: { $0.0 != $1.0 ? $0.0 < $1.0 : $0.1.t < $1.1.t }) {
      var lo = 0, hi = kept.count
      while lo < hi { let mid = (lo + hi) / 2; if kept[mid].t < p.t { lo = mid + 1 } else { hi = mid } }
      if lo > 0, p.t - kept[lo - 1].t < 0.01 { continue }
      if lo < kept.count, kept[lo].t - p.t < 0.01 { continue }
      kept.insert(p, at: lo)
    }
    anchors = kept.compactMap { p in mean(at: p.t).map { (p.t, p.x - $0.x, p.y - $0.y) } }
  }

  public func state(at t: Double) -> PointerState? {
    guard var state = path.state(at: t) else { return nil }
    guard sigma > 0, t.isFinite, let m = mean(at: t) else { return state }
    let e = correction(at: t)
    state.x = m.x + e.x
    state.y = m.y + e.y
    return state
  }

  private func mean(at t: Double) -> (x: Double, y: Double)? {
    let n = Int((3 * sigma / Self.step).rounded(.up))
    var x = 0.0, y = 0.0, total = 0.0
    for k in -n...n {
      let d = Double(k) * Self.step
      guard let s = path.state(at: t + d) else { continue }
      let w = exp(-d * d / (2 * sigma * sigma))
      x += s.x * w; y += s.y * w; total += w
    }
    return total > 0 ? (x / total, y / total) : nil
  }

  /// What to add to the filtered position so that it passes through the anchors.
  private func correction(at t: Double) -> (x: Double, y: Double) {
    var lo = 0, hi = anchors.count
    while lo < hi { let mid = (lo + hi) / 2; if anchors[mid].t <= t { lo = mid + 1 } else { hi = mid } }
    let before = lo > 0 ? anchors[lo - 1] : nil
    let after = lo < anchors.count ? anchors[lo] : nil
    func ease(_ f: Double) -> Double { let c = min(max(f, 0), 1); return c * c * (3 - 2 * c) }
    if let a = before, let b = after, b.t - a.t <= 2 * reach {
      let f = ease((t - a.t) / (b.t - a.t))
      return (a.ex + (b.ex - a.ex) * f, a.ey + (b.ey - a.ey) * f)
    }
    var x = 0.0, y = 0.0
    for p in [before, after] {
      guard let p else { continue }
      let w = 1 - ease(abs(t - p.t) / reach)
      x += p.ex * w; y += p.ey * w
    }
    return (x, y)
  }
}
