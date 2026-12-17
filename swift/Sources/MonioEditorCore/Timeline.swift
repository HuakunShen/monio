// Time mapping through trim, cut and speed. Pure and total: any input gives a deterministic answer.
// Normalization rules (so overlapping edits resolve the same way every time):
//  - several trims intersect; the result is clamped to [0, sourceDuration];
//  - cuts are clamped to the kept range and merged when they overlap or touch;
//  - speed ranges that overlap: the LATER op in the list wins on the overlap; a factor outside 0.25...8 is ignored
//    here (validate reports it).
import Foundation

public struct TimelinePiece: Equatable, Sendable {
  public var srcStart: Double
  public var srcEnd: Double
  public var speed: Double
  public var outStart: Double
  public var srcLength: Double { srcEnd - srcStart }
  public var outLength: Double { srcLength / speed }
  public var outEnd: Double { outStart + outLength }
}

public struct ResolvedTimeline: Equatable, Sendable {
  public let sourceDuration: Double
  public let pieces: [TimelinePiece]

  static let eps = 1e-9

  public init(ops: [EditOp], sourceDuration: Double) {
    let dur = max(0, sourceDuration)
    self.sourceDuration = dur
    var lo = 0.0, hi = dur
    var cuts: [(Double, Double)] = []
    var speeds: [(Double, Double, Double)] = []
    for op in ops {
      switch op {
      case .trim(let i, let o): lo = max(lo, i); hi = min(hi, o)
      case .cut(let s, let e): if e > s { cuts.append((s, e)) }
      case .speed(let s, let e, let f): if e > s, EditOp.speedRange.contains(f) { speeds.append((s, e, f)) }
      default: break
      }
    }
    guard hi - lo > Self.eps else { pieces = []; return }
    // merge cuts
    var merged: [(Double, Double)] = []
    for c in cuts.map({ (max($0.0, lo), min($0.1, hi)) }).filter({ $0.1 > $0.0 }).sorted(by: { $0.0 < $1.0 }) {
      if let l = merged.last, c.0 <= l.1 + Self.eps { merged[merged.count - 1].1 = max(l.1, c.1) } else { merged.append(c) }
    }
    // kept segments
    var kept: [(Double, Double)] = []
    var cursor = lo
    for c in merged { if c.0 > cursor { kept.append((cursor, c.0)) }; cursor = max(cursor, c.1) }
    if hi > cursor { kept.append((cursor, hi)) }
    // split by speed boundaries and pick the speed per sub-interval
    var raw: [(Double, Double, Double)] = []
    let bounds = Set(speeds.flatMap { [$0.0, $0.1] }).sorted()
    for k in kept {
      var points = [k.0] + bounds.filter { $0 > k.0 + Self.eps && $0 < k.1 - Self.eps } + [k.1]
      points = points.sorted()
      for j in 0..<(points.count - 1) {
        let a = points[j], b = points[j + 1]
        if b - a <= Self.eps { continue }
        let mid = (a + b) / 2
        let f = speeds.last(where: { $0.0 <= mid && mid <= $0.1 })?.2 ?? 1
        if let l = raw.last, abs(l.1 - a) < Self.eps, l.2 == f { raw[raw.count - 1].1 = b } else { raw.append((a, b, f)) }
      }
    }
    var out = 0.0
    var ps: [TimelinePiece] = []
    for r in raw {
      let p = TimelinePiece(srcStart: r.0, srcEnd: r.1, speed: r.2, outStart: out)
      ps.append(p); out = p.outEnd
    }
    pieces = ps
  }

  public var duration: Double { pieces.last?.outEnd ?? 0 }

  /// Source time shown at output time `t` (clamped to 0...duration).
  public func sourceTime(forOutputTime t: Double) -> Double {
    guard let first = pieces.first, let last = pieces.last else { return 0 }
    if t <= 0 { return first.srcStart }
    if t >= last.outEnd { return last.srcEnd }
    let p = pieces.last(where: { $0.outStart <= t }) ?? first
    return p.srcStart + (t - p.outStart) * p.speed
  }

  /// Output time of source time `s`. A source time inside a cut maps to the cut point; before the trim to 0; after, to the end.
  public func outputTime(forSourceTime s: Double) -> Double {
    guard let first = pieces.first, let last = pieces.last else { return 0 }
    if s <= first.srcStart { return 0 }
    if s >= last.srcEnd { return last.outEnd }
    for (i, p) in pieces.enumerated() {
      if s >= p.srcStart && s <= p.srcEnd { return p.outStart + (s - p.srcStart) / p.speed }
      if i + 1 < pieces.count, s > p.srcEnd, s < pieces[i + 1].srcStart { return pieces[i + 1].outStart }
    }
    return last.outEnd
  }
}
