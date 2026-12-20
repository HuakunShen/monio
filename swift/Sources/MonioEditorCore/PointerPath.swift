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
    for r in sorted {
      let s = r.sample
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
