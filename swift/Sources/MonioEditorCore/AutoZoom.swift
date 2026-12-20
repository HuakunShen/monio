// Automatic zoom regions from clicks. A pure generator, not a render mode: it returns regions marked `source = "auto"`,
// and `replaceAutoCommands` swaps them into a project without touching manual regions.
import Foundation

public struct AutoZoomOptions: Equatable, Sendable {
  public var scale = 1.9
  public var leadIn = 0.4
  public var holdAfter = 1.3
  public var mergeGap = 2.0
  public var mergeDistance = 0.28
  public var ignoreTailSec = 0.5
  /// Generated regions pan with the pointer.
  public var follow = true
  public init() {}
}

public enum AutoZoom {
  /// Regions shorter than this are dropped.
  public static let minimumRegionDuration = 0.3

  /// Clicks grouped by time AND distance to the group's running centroid; one region per group.
  ///
  /// Region: `start = max(0, first.t - leadIn)`, `end = min(duration, last.t + holdAfter)`, focus = centroid,
  /// `source = "auto"`. Clicks later than `duration - ignoreTailSec` are ignored.
  public static func regions(clicks: [PointerClickPoint], duration: Double, options: AutoZoomOptions = .init()) -> [ZoomRegion] {
    guard duration.isFinite, duration > 0 else { return [] }
    let usable = clicks.enumerated().filter { (_, c) in
      c.t.isFinite && c.x.isFinite && c.y.isFinite && c.t >= 0 && c.t <= duration - options.ignoreTailSec
    }.sorted { $0.element.t != $1.element.t ? $0.element.t < $1.element.t : $0.offset < $1.offset }.map(\.element)
    guard !usable.isEmpty else { return [] }

    // Group clicks: a click joins the current group when it is within mergeGap of the previous click in the group
    // and within mergeDistance of the group's running centroid.
    var groups: [[PointerClickPoint]] = []
    var sumX = 0.0, sumY = 0.0
    for c in usable {
      if let last = groups.last?.last {
        let n = Double(groups[groups.count - 1].count)
        let cx = sumX / n, cy = sumY / n
        let dt = c.t - last.t
        let dist = hypot(c.x - cx, c.y - cy)
        if dt <= options.mergeGap && dist <= options.mergeDistance {
          groups[groups.count - 1].append(c)
          sumX += c.x; sumY += c.y
          continue
        }
      }
      groups.append([c])
      sumX = c.x; sumY = c.y
    }

    var out: [ZoomRegion] = []
    for g in groups {
      guard let first = g.first, let last = g.last else { continue }
      let start = max(0, first.t - options.leadIn)
      let end = min(duration, last.t + options.holdAfter)
      guard end - start >= minimumRegionDuration else { continue }
      let n = Double(g.count)
      let cx = g.reduce(0.0) { $0 + $1.x } / n
      let cy = g.reduce(0.0) { $0 + $1.y } / n
      out.append(ZoomRegion(start: start, end: end, scale: options.scale, cx: cx, cy: cy, source: "auto", follow: options.follow))
    }
    return out
  }

  /// The edit commands that replace every `source == "auto"` region with `regions` (manual ones stay).
  /// Always a `.batch`, so applying it is one undo step.
  public static func replaceAutoCommands(in project: EditProject, with regions: [ZoomRegion], polishCursor: Bool = false) -> EditCommand {
    var cmds: [EditCommand] = []
    // First, while the indices of `project` still hold.
    if polishCursor { cmds.append(cursorPolishCommand(in: project)) }
    // Highest index first, so each removal leaves the earlier indices valid.
    for (i, op) in project.ops.enumerated().reversed() {
      if case .zoomRegion(let r) = op, r.source == "auto" { cmds.append(.remove(index: i)) }
    }
    let ordered = regions.enumerated().sorted {
      $0.element.start != $1.element.start ? $0.element.start < $1.element.start : $0.offset < $1.offset
    }.map(\.element)
    // A generated region never lands on top of one the user owns (typically an automatic one they edited).
    let manual = project.zoomRegions.filter { $0.source != "auto" }
    for r in ordered where !manual.contains(where: { r.start < $0.end && $0.start < r.end }) { cmds.append(.add(.zoomRegion(r))) }
    return .batch(cmds)
  }

  /// Turns the click effect and smoothing on in the cursor op that wins, adding one when there is none. For recordings
  /// whose cursor is drawn at render time.
  public static func cursorPolishCommand(in project: EditProject) -> EditCommand {
    let look = (project.cursorLook ?? CursorLook()).polished
    let last = project.ops.lastIndex { if case .cursor = $0 { return true } else { return false } }
    if let last { return .replace(index: last, .cursor(look)) }
    return .add(.cursor(look))
  }
}
