// Virtual pointer track (spec `pointer: "virtual"`, cursor `separate`): the real pointer is never read. The host forwards
// each successful agent action of the session that owns this recording (`pointer` command: op, global point, drag end,
// button, count; never text or keys) and this file turns it into pointer samples: an eased travel from the last
// position (Bezier arc with minimum-jerk speed, `MonioAgentCursor.MotionPlanner`), then down/up at the exact point
// (plus one `clicks` entry per click), drag samples, or one scroll sample. Every location must lie inside the recorded
// window or display, else the whole action is refused (`outsideTarget`) and nothing is written.
//
// Timing: the action has already happened when the command arrives, so the choreography is stamped to END at the
// arrival time (`now`), starting no earlier than just after the last written sample or the recording's start (samples
// stay monotonic; a burst of fast actions, or one right after the start, is shifted later instead of dropped).
import CoreGraphics
import Foundation
import MonioAgentCursor
import MonioRecorder
import MonioRecordManifest

/// One planned sample, relative to the start of the choreography, in global display points.
struct VirtualStep: Equatable {
  var offsetNs: UInt64
  var x: Double
  var y: Double
  var event: PointerEventKind
  var button: String?
  /// Also recorded as a click (exact location and time).
  var click: Bool = false
}

enum VirtualPointerPlanner {
  static let clickHoldNs: UInt64 = 70_000_000
  static let clickGapNs: UInt64 = 90_000_000
  static let dragMs: Double = 450

  /// Eased travel `from` -> `to`: samples at `hz` after the start, the last one exactly `to`. Empty for no distance.
  static func travel(from: Pt, to: Pt, hz: Int, params: MotionParams = travelParams) -> [(UInt64, Pt)] {
    let traj = MotionPlanner.plan(from: from, to: to, params: params)
    guard traj.travelSeconds > 0 else { return [] }
    let tick = 1.0 / Double(max(1, hz))
    var out: [(UInt64, Pt)] = []
    var t = tick
    while t < traj.travelSeconds {
      out.append((UInt64(t * 1e9), traj.sample(at: t).pos))
      t += tick
    }
    out.append((UInt64(traj.travelSeconds * 1e9), to))
    return out
  }

  static var travelParams: MotionParams {
    var p = MotionParams()
    p.maxMs = 900
    return p
  }

  static var dragParams: MotionParams {
    var p = MotionParams()
    p.style = .straight
    p.fixedMs = dragMs
    return p
  }

  /// The whole choreography for one action.
  static func plan(op: String, from: Pt, at: Pt, to: Pt?, button: String, count: Int, hz: Int) throws -> [VirtualStep] {
    var steps = travel(from: from, to: at, hz: hz).map { VirtualStep(offsetNs: $0.0, x: $0.1.x, y: $0.1.y, event: .move, button: nil) }
    var t = steps.last?.offsetNs ?? 0
    switch op {
    case "move":
      if steps.isEmpty { steps.append(VirtualStep(offsetNs: 0, x: at.x, y: at.y, event: .move, button: nil)) }
    case "click":
      for n in 0..<min(max(count, 1), 2) {
        if n > 0 { t += clickGapNs }
        t += 1_000_000
        steps.append(VirtualStep(offsetNs: t, x: at.x, y: at.y, event: .down, button: button, click: true))
        t += clickHoldNs
        steps.append(VirtualStep(offsetNs: t, x: at.x, y: at.y, event: .up, button: button))
      }
    case "drag":
      guard let to else { throw HelperError(code: "badRequest", msg: "drag needs toX and toY") }
      t += steps.isEmpty ? 0 : 1_000_000
      steps.append(VirtualStep(offsetNs: t, x: at.x, y: at.y, event: .down, button: "left"))
      for (dt, p) in travel(from: at, to: to, hz: hz, params: dragParams) {
        steps.append(VirtualStep(offsetNs: t + dt, x: p.x, y: p.y, event: .drag, button: "left"))
      }
      t = steps.last?.offsetNs ?? t
      steps.append(VirtualStep(offsetNs: t + 1_000_000, x: to.x, y: to.y, event: .up, button: "left"))
    case "scroll":
      steps.append(VirtualStep(offsetNs: t + 1_000_000, x: at.x, y: at.y, event: .scroll, button: nil))
    default:
      throw HelperError(code: "badRequest", msg: "op must be move, click, drag or scroll")
    }
    return steps
  }
}

/// Writes forwarded actions into one recording's pointer track. Thread-safe; one per virtual recording.
final class VirtualPointer: @unchecked Sendable {
  private let session: RecordSession
  private let geometry: CaptureGeometryProbe
  private let hz: Int
  private let now: @Sendable () -> UInt64
  private let lock = NSLock()
  /// Last position, normalized to the target (so a moved window keeps the cursor on the same spot of it).
  private var last: (x: Double, y: Double)?
  private var lastStampNs: UInt64?

  init(session: RecordSession, geometry: CaptureGeometryProbe, hz: Int = 120, now: @escaping @Sendable () -> UInt64 = { hostNowNs() }) {
    self.session = session
    self.geometry = geometry
    self.hz = max(1, hz)
    self.now = now
    // Created once the recording runs (after its first frame): nothing is stamped before that, where the session
    // would drop it.
    self.lastStampNs = now()
  }

  /// The `pointer` command: refused `noVirtualPointer` for a recording without a virtual pointer.
  static func handle(_ vp: VirtualPointer?, _ obj: [String: Any]) throws -> [String: Any] {
    guard let vp else { throw HelperError(code: "noVirtualPointer", msg: "this recording does not take virtual pointer locations") }
    func num(_ k: String) -> Double? { (obj[k] as? NSNumber)?.doubleValue }
    guard let op = obj["op"] as? String, let x = num("x"), let y = num("y") else {
      throw HelperError(code: "badRequest", msg: "pointer needs op, x and y")
    }
    let to: CGPoint? = num("toX").flatMap { tx in num("toY").map { CGPoint(x: tx, y: $0) } }
    let button = (obj["button"] as? String) == "right" ? "right" : "left"
    let n = try vp.apply(op: op, at: CGPoint(x: x, y: y), to: to, button: button, count: obj["count"] as? Int ?? 1)
    return ["ok": true, "written": n]
  }

  /// Plans and writes one action; returns the samples written (0 while paused). Throws `outsideTarget` (nothing
  /// written) when a location is outside the target, `pointerUnavailable` when the target rect cannot be read.
  @discardableResult
  func apply(op: String, at: CGPoint, to: CGPoint?, button: String, count: Int) throws -> Int {
    guard let rect = geometry.rect(), rect.width > 0, rect.height > 0 else {
      throw HelperError(code: "pointerUnavailable", msg: "the target rect cannot be read")
    }
    for p in [at] + (to.map { [$0] } ?? []) {
      guard PointerSampler.normalize(x: Double(p.x), y: Double(p.y), in: rect).inside else {
        throw HelperError(code: "outsideTarget", msg: "the location is outside the recorded target")
      }
    }
    let w = Double(rect.width), h = Double(rect.height), ox = Double(rect.origin.x), oy = Double(rect.origin.y)
    lock.lock()
    defer { lock.unlock() }
    // From the last position (re-anchored to the current rect), or the target's centre for the first action.
    let from = last.map { Pt(ox + $0.x * w, oy + $0.y * h) } ?? Pt(ox + w / 2, oy + h / 2)
    let steps = try VirtualPointerPlanner.plan(op: op, from: from, at: Pt(Double(at.x), Double(at.y)), to: to.map { Pt(Double($0.x), Double($0.y)) },
                                               button: button, count: count, hz: hz)
    let end = to ?? at
    last = ((Double(end.x) - ox) / w, (Double(end.y) - oy) / h)
    guard session.state == .recording, let total = steps.last?.offsetNs else { return 0 }
    let t = now()
    var start = t > total ? t - total : 0
    if let l = lastStampNs, start <= l { start = l + 1 }
    var written = 0
    for s in steps {
      let n = PointerSampler.normalize(x: s.x, y: s.y, in: rect)
      let stamp = start + s.offsetNs
      if session.appendPointer(x: n.x, y: n.y, event: s.event, button: s.button, displayId: nil, visible: nil, kind: nil, hostNs: stamp) {
        written += 1
        lastStampNs = stamp
      }
      if s.click { session.appendPointerClick(x: n.x, y: n.y, button: s.button, hostNs: stamp) }
    }
    return written
  }
}
