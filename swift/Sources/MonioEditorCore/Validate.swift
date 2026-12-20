// Validation of ops (alone) and of a project against its recording's manifest.
import Foundation
import MonioRecordManifest

public struct EditProblem: Equatable, Sendable, CustomStringConvertible {
  public let code: String
  public let message: String
  /// Index into `project.ops`, when the problem belongs to one op.
  public let opIndex: Int?
  public init(code: String, message: String, opIndex: Int? = nil) { self.code = code; self.message = message; self.opIndex = opIndex }
  public var description: String { "\(code): \(message)" }
}

public extension EditOp {
  /// Problems that make this op invalid on its own (no source needed).
  func problems(index: Int? = nil) -> [EditProblem] {
    func p(_ code: String, _ msg: String) -> EditProblem { EditProblem(code: code, message: msg, opIndex: index) }
    func finite(_ xs: Double...) -> Bool { xs.allSatisfy { $0.isFinite } }
    switch self {
    case .trim(let i, let o):
      if !finite(i, o) || i < 0 || o <= i { return [p("badRange", "trim needs 0 <= in < out")] }
    case .cut(let s, let e):
      if !finite(s, e) || s < 0 || e <= s { return [p("badRange", "cut needs 0 <= start < end")] }
    case .speed(let s, let e, let f):
      var r: [EditProblem] = []
      if !finite(s, e, f) || s < 0 || e <= s { r.append(p("badRange", "speed needs 0 <= start < end")) }
      if !finite(f) || !EditOp.speedRange.contains(f) { r.append(p("speedOutOfRange", "speed factor \(f) is outside 0.25...8")) }
      return r
    case .crop(let r):
      if !finite(r.x, r.y, r.w, r.h) || !r.isValid { return [p("badRect", "crop must be a normalized rect inside 0...1")] }
    case .zoomPan(let ks):
      var r: [EditProblem] = []
      if ks.isEmpty { r.append(p("noKeyframes", "zoomPan needs at least one keyframe")) }
      for k in ks {
        if !finite(k.time, k.scale, k.cx, k.cy) || k.time < 0 { r.append(p("badKeyframe", "keyframe time must be >= 0")) }
        else if k.scale < 1 || k.scale > 16 { r.append(p("badKeyframe", "zoom scale must be 1...16")) }
        else if k.cx < 0 || k.cx > 1 || k.cy < 0 || k.cy > 1 { r.append(p("badKeyframe", "zoom centre must be inside 0...1")) }
      }
      return r
    case .annotation(let a):
      var r: [EditProblem] = []
      if !finite(a.start, a.end, a.x, a.y, a.w, a.h, a.x2, a.y2) || a.start < 0 || a.end <= a.start { r.append(p("badRange", "annotation needs 0 <= start < end")) }
      let inUnit: (Double) -> Bool = { $0 >= 0 && $0 <= 1 }
      switch a.shape {
      case .rect: if !NormRect(x: a.x, y: a.y, w: a.w, h: a.h).isValid { r.append(p("badRect", "annotation rect must be normalized inside 0...1")) }
      case .arrow: if ![a.x, a.y, a.x2, a.y2].allSatisfy(inUnit) { r.append(p("badRect", "arrow points must be inside 0...1")) }
      case .text:
        if !inUnit(a.x) || !inUnit(a.y) || a.h <= 0 || a.h > 1 { r.append(p("badRect", "text needs an anchor inside 0...1 and 0 < h <= 1")) }
        if a.text.isEmpty { r.append(p("emptyText", "text annotation has no text")) }
      }
      return r
    case .audio(let t, let g, _):
      if t.isEmpty { return [p("badTrack", "audio op needs a track id")] }
      if !finite(g) || g < 0 || g > EditOp.maxGain { return [p("badGain", "gain must be 0...\(EditOp.maxGain)")] }
    case .cursor(let look):
      var r: [EditProblem] = []
      if !look.scale.isFinite || !CursorLook.scaleRange.contains(look.scale) {
        r.append(p("badCursorScale", "cursor scale \(look.scale) is outside \(CursorLook.scaleRange.lowerBound)...\(CursorLook.scaleRange.upperBound)"))
      }
      if !look.smoothing.isFinite || !CursorLook.smoothingRange.contains(look.smoothing) {
        r.append(p("badCursorSmoothing", "cursor smoothing \(look.smoothing) is outside 0...1"))
      }
      if !CursorLook.knownStyles.contains(look.style) {
        r.append(p("unknownCursorStyle", "cursor style \"\(look.style)\" is not known; drawn as an arrow"))
      }
      return r
    case .zoomRegion(let z):
      if !finite(z.start, z.end, z.scale, z.cx, z.cy) || z.start < 0 || z.end <= z.start {
        return [p("badZoomRegion", "zoom region needs finite 0 <= start < end")]
      }
      if z.scale < 1 || z.scale > 16 { return [p("badZoomRegion", "zoom region scale \(z.scale) is outside 1...16")] }
      if z.cx < 0 || z.cx > 1 || z.cy < 0 || z.cy > 1 { return [p("badZoomRegion", "zoom region focus must be inside 0...1")] }
    case .unknown(let k, _):
      return [p("unknownOp", "op kind \"\(k)\" is not known to this version; kept but not applied")]
    }
    return []
  }

  /// End of the op's time reach in source seconds, when it has one.
  var sourceReach: Double? {
    switch self {
    case .trim(_, let o): return o
    case .cut(_, let e): return e
    case .speed(_, let e, _): return e
    case .annotation(let a): return a.end
    case .zoomPan(let k): return k.map(\.time).max()
    case .zoomRegion(let z): return z.end
    default: return nil
    }
  }
}

public enum EditValidator {
  /// Project-level problems against the recording's manifest. Order is deterministic (op order, then the project rules).
  public static func validate(_ project: EditProject, manifest: RecordManifest) -> [EditProblem] {
    var out: [EditProblem] = []
    if project.recordingId != manifest.recordingId {
      out.append(EditProblem(code: "recordingMismatch", message: "project is for \(project.recordingId), manifest is \(manifest.recordingId)"))
    }
    if project.recordingPath.hasPrefix("/") || project.recordingPath.split(separator: "/").contains("..") || project.recordingPath.isEmpty {
      out.append(EditProblem(code: "badPath", message: "recordingPath must be a relative path without .."))
    }
    if !manifest.isComplete { out.append(EditProblem(code: "sourceIncomplete", message: "the recording is not complete")) }
    let dur = manifest.durationSec
    let trackIds = Set(manifest.tracks.map(\.id))
    for (i, op) in project.ops.enumerated() {
      out += op.problems(index: i)
      if let reach = op.sourceReach, reach > dur + 1e-6 {
        switch op {
        case .trim: out.append(EditProblem(code: "trimOutside", message: "trim out \(reach) is beyond the source duration \(dur)", opIndex: i))
        default: out.append(EditProblem(code: "opBeyondDuration", message: "\(op.kindName) reaches \(reach) s, source is \(dur) s", opIndex: i))
        }
      }
      if case .trim(let a, _) = op, a >= dur { out.append(EditProblem(code: "trimOutside", message: "trim starts after the source ends", opIndex: i)) }
      if case .audio(let t, _, _) = op, !t.isEmpty, !trackIds.contains(t) {
        out.append(EditProblem(code: "unknownTrack", message: "no track \"\(t)\" in the manifest", opIndex: i))
      }
    }
    // overlapping cuts (they are merged when resolved; this is a warning for the editor UI)
    let cuts = project.ops.enumerated().compactMap { (i, op) -> (Int, Double, Double)? in
      if case .cut(let s, let e) = op, e > s { return (i, s, e) } else { return nil }
    }.sorted { $0.1 < $1.1 }
    var reach = -Double.infinity
    for c in cuts {
      if c.1 < reach { out.append(EditProblem(code: "overlappingCuts", message: "cuts overlap and are merged", opIndex: c.0)) }
      reach = max(reach, c.2)
    }
    if project.resolve(sourceDuration: dur).pieces.isEmpty && dur > 0 {
      out.append(EditProblem(code: "emptyOutput", message: "the edits leave nothing to export"))
    }
    out += project.render.backdropProblems
    // project rules against the recording
    if let look = project.cursorLook, look.visible {
      let videoHasCursor = manifest.tracks.first { $0.kind == .video }?.cursorInVideo ?? true
      if videoHasCursor {
        out.append(EditProblem(code: "cursorAlreadyInVideo", message: "the cursor is in the video pixels; the cursor op is not applied"))
      } else if !manifest.tracks.contains(where: { $0.kind == .pointer }) {
        out.append(EditProblem(code: "noPointerTrack", message: "the cursor is not in the video and the recording has no pointer track"))
      }
    }
    if !project.zoomRegions.isEmpty, !project.zoomKeyframes.isEmpty {
      let firstPan = project.ops.firstIndex { if case .zoomPan = $0 { return true } else { return false } }
      out.append(EditProblem(code: "zoomPanShadowed", message: "zoom regions drive the camera; zoomPan keyframes are ignored", opIndex: firstPan))
    }
    return out
  }
}
