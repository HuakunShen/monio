// Pointer sampling for recordings with a separate cursor track (design 05 D5): polling only, no event tap and no
// keyboard API, so it adds no permission prompt. Position, held state and click times come from CoreGraphics queries that
// need no grant; the cursor kind is read on the main queue at most every 200 ms and compared as raw image bytes.
// Everything is relative to the capture target: samples are normalized to the target rect (origin top-left), a pointer
// outside the target is one `visible: false` sample, and clicks outside the target are not recorded.
import AppKit
import CoreGraphics
import Foundation
import MonioRecorder
import MonioRecordManifest

/// One poll of the pointer, in global display points (origin top-left of the main display).
struct PointerReading: Equatable, Sendable {
  var x: Double
  var y: Double
  var leftDown: Bool
  /// Age of the last left-mouse-down event; `nil` = unknown (no click can be derived from it).
  var leftDownAgeSec: Double?
}

protocol PointerProbe: Sendable {
  func read() -> PointerReading?
}

/// The capture target rect in the same global display points; `nil` = unknown right now.
protocol CaptureGeometryProbe: Sendable {
  func rect() -> CGRect?
}

/// The cursor kind currently on screen; cached and never blocks the sampler queue.
protocol CursorKindProbe: Sendable {
  func currentKind() -> String?
}

struct SystemPointerProbe: PointerProbe {
  func read() -> PointerReading? {
    guard let loc = CGEvent(source: nil)?.location else { return nil }
    let down = CGEventSource.buttonState(.combinedSessionState, button: .left)
    let age = CGEventSource.secondsSinceLastEventType(.combinedSessionState, eventType: .leftMouseDown)
    return PointerReading(x: Double(loc.x), y: Double(loc.y), leftDown: down,
                          leftDownAgeSec: age.isFinite && age >= 0 ? age : nil)
  }
}

struct DisplayGeometryProbe: CaptureGeometryProbe {
  let displayID: UInt32
  func rect() -> CGRect? {
    let b = CGDisplayBounds(CGDirectDisplayID(displayID))
    return b.width > 0 && b.height > 0 ? b : nil
  }
}

struct WindowGeometryProbe: CaptureGeometryProbe {
  let windowID: UInt32
  func rect() -> CGRect? {
    guard let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(windowID)) as? [[String: Any]],
          let info = list.first, let bounds = info[kCGWindowBounds as String] as? [String: Any] else { return nil }
    var r = CGRect.zero
    return CGRectMakeWithDictionaryRepresentation(bounds as CFDictionary, &r) && r.width > 0 && r.height > 0 ? r : nil
  }
}

/// Main queue, at most every 200 ms: `NSApplication.shared` is touched once, then `NSCursor.currentSystem` is compared
/// with the five known cursors by image fingerprint (width, height, bitsPerPixel, bytesPerRow, pixels).
final class SystemCursorKindProbe: CursorKindProbe, @unchecked Sendable {
  static let refreshNs: UInt64 = 200_000_000

  private let lock = NSLock()
  private var cached: String?
  private var lastRequestNs: UInt64?
  private var appTouched = false

  func currentKind() -> String? {
    lock.lock()
    let now = hostNowNs()
    let due = lastRequestNs.map { now < $0 || now - $0 >= Self.refreshNs } ?? true
    let value = cached
    if due {
      lastRequestNs = now
      DispatchQueue.main.async { [weak self] in self?.refresh() }
    }
    lock.unlock()
    return value
  }

  private func refresh() {
    lock.lock()
    let touch = !appTouched
    appTouched = true
    lock.unlock()
    if touch { _ = NSApplication.shared }
    let kind = Self.classify(NSCursor.currentSystem?.image)
    lock.lock()
    cached = kind
    lock.unlock()
  }

  static func classify(_ image: NSImage?) -> String? {
    guard let current = fingerprint(image) else { return nil }
    let known: [(String, NSCursor)] = [
      ("arrow", NSCursor.arrow), ("iBeam", NSCursor.iBeam), ("hand", NSCursor.pointingHand),
      ("resizeHorizontal", NSCursor.resizeLeftRight), ("resizeVertical", NSCursor.resizeUpDown),
    ]
    for (name, cursor) in known where fingerprint(cursor.image) == current { return name }
    return nil
  }

  static func fingerprint(_ image: NSImage?) -> Data? {
    guard let image, let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil),
          cg.width > 0, cg.height > 0, let provider = cg.dataProvider, let cf = provider.data else { return nil }
    let pixels = cf as Data
    var out = Data(capacity: 16 + pixels.count)
    for v in [UInt32(cg.width), UInt32(cg.height), UInt32(cg.bitsPerPixel), UInt32(cg.bytesPerRow)] {
      withUnsafeBytes(of: v.littleEndian) { out.append(contentsOf: $0) }
    }
    out.append(pixels)
    return out
  }
}

/// Deterministic pointer for the synthetic source and tests: a circle inside 320x180 with a click every 2 s (derived
/// from the event age, never from the held state, like a trackpad tap). The first click lands 0.5 s after the probe's
/// first reading, so the read that checks availability before the recording starts never consumes the first click.
struct SyntheticPointerProbe: PointerProbe {
  private final class State: @unchecked Sendable {
    let lock = NSLock()
    var startNs: UInt64?
  }
  private let state = State()
  static let clickPhaseSec = 0.5
  static let clickPeriodSec = 2.0

  func read() -> PointerReading? {
    state.lock.lock()
    let now = hostNowNs()
    if state.startNs == nil { state.startNs = now }
    let t0 = state.startNs ?? now
    state.lock.unlock()
    let elapsed = Double(now &- t0) / 1e9
    let angle = elapsed * 2 * Double.pi / 4.0   // one lap every 4 s
    let x = 160.0 + 100.0 * cos(angle)
    let y = 90.0 + 60.0 * sin(angle)
    let age = (elapsed + Self.clickPeriodSec - Self.clickPhaseSec).truncatingRemainder(dividingBy: Self.clickPeriodSec)
    return PointerReading(x: x, y: y, leftDown: false, leftDownAgeSec: age)
  }
}

struct FixedGeometryProbe: CaptureGeometryProbe {
  let fixed: CGRect
  func rect() -> CGRect? { fixed }
}

struct FixedCursorKindProbe: CursorKindProbe {
  let kind: String?
  func currentKind() -> String? { kind }
}

struct PointerProbes {
  var pointer: PointerProbe
  var geometry: CaptureGeometryProbe
  var kind: CursorKindProbe
}

typealias PointerProbeFactory = @Sendable (SourcePlan, HelperSource) -> PointerProbes?

/// Real probes for screen/window sources; the synthetic source gets a deterministic probe with no system API at all.
let defaultPointerProbeFactory: PointerProbeFactory = { plan, source in
  if source == .synthetic {
    return PointerProbes(pointer: SyntheticPointerProbe(),
                         geometry: FixedGeometryProbe(fixed: CGRect(x: 0, y: 0, width: 320, height: 180)),
                         kind: FixedCursorKindProbe(kind: nil))
  }
  switch plan.targetKind {
  case .display:
    guard let id = plan.targetId else { return nil }
    return PointerProbes(pointer: SystemPointerProbe(), geometry: DisplayGeometryProbe(displayID: id), kind: SystemCursorKindProbe())
  case .window:
    guard let id = plan.targetId else { return nil }
    return PointerProbes(pointer: SystemPointerProbe(), geometry: WindowGeometryProbe(windowID: id), kind: SystemCursorKindProbe())
  case nil:
    return nil
  }
}

/// Polls the pointer at `hz` on its own serial queue and feeds `RecordSession.appendPointer` / `appendPointerClick`.
/// Idle readings are skipped; the last skipped reading is written before the next change so interpolation over an idle
/// gap never invents a drift. `tick(hostNs:)` is the single step, internal so tests drive it without a timer.
final class PointerSampler: @unchecked Sendable {
  struct Counters: Equatable {
    var ticks = 0, written = 0, skippedIdle = 0, noReading = 0, noGeometry = 0, refused = 0, clicks = 0
  }

  private struct Reading: Equatable {
    var x: Double
    var y: Double
    var leftDown: Bool
    var kind: String?
    var visible: Bool
  }

  static let geometryCacheNs: UInt64 = 20_000_000

  private let session: RecordSession
  private let probes: PointerProbes
  private let hz: Int
  private let now: @Sendable () -> UInt64
  private let queue = DispatchQueue(label: "monio.recordhelper.pointer")
  private let lock = NSLock()

  private var timer: DispatchSourceTimer?
  private var _counters = Counters()
  private var lastRect: CGRect?
  private var lastRectNs: UInt64 = 0
  private var lastWritten: Reading?
  private var pending: (Reading, UInt64)?
  private var outside = false
  private var needsKeySample = false
  private var startHostNs: UInt64?
  private var lastClickHostNs: UInt64?

  init(session: RecordSession, probes: PointerProbes, hz: Int = 120, now: @escaping @Sendable () -> UInt64 = { hostNowNs() }) {
    self.session = session
    self.probes = probes
    self.hz = max(1, hz)
    self.now = now
  }

  var counters: Counters { lock.lock(); defer { lock.unlock() }; return _counters }

  private var tickNs: UInt64 { UInt64(1_000_000_000) / UInt64(max(1, hz)) }

  func start() {
    let t = DispatchSource.makeTimerSource(queue: queue)
    let intervalNs = Int(tickNs)
    t.schedule(deadline: .now(), repeating: .nanoseconds(intervalNs), leeway: .milliseconds(1))
    t.setEventHandler { [weak self] in
      guard let self else { return }
      self.tick(hostNs: self.now())
    }
    lock.lock()
    timer = t
    lock.unlock()
    t.resume()
  }

  /// Cancels the timer, drains the queue and writes the held sample at the stop time so the track covers the recording.
  func stop() {
    lock.lock()
    let t = timer
    timer = nil
    lock.unlock()
    t?.cancel()
    queue.sync {}
    lock.lock()
    defer { lock.unlock() }
    guard !outside, let (reading, _) = pending else { return }
    pending = nil
    emit(reading, event: reading.leftDown ? .drag : .move, stamp: now())
  }

  /// Maps a global display point into the target rect: unit square, origin top-left; outside points are clamped.
  static func normalize(x: Double, y: Double, in rect: CGRect) -> (x: Double, y: Double, inside: Bool) {
    guard rect.width > 0, rect.height > 0, x.isFinite, y.isFinite else { return (0, 0, false) }
    let nx = (x - Double(rect.origin.x)) / Double(rect.width)
    let ny = (y - Double(rect.origin.y)) / Double(rect.height)
    let inside = nx >= 0 && nx <= 1 && ny >= 0 && ny <= 1
    return (min(1, max(0, nx)), min(1, max(0, ny)), inside)
  }

  /// A click is new only when it is later than the last accepted one by more than `minGapNs` and not before the
  /// sampler started. `t - age` crosses two clocks, so one click is seen again with microsecond noise.
  static func acceptsClick(atHostNs: UInt64, lastHostNs: UInt64?, startHostNs: UInt64, minGapNs: UInt64) -> Bool {
    guard atHostNs >= startHostNs else { return false }
    if let last = lastHostNs {
      guard atHostNs > last, atHostNs - last > minGapNs else { return false }
    }
    return true
  }

  func tick(hostNs: UInt64) {
    lock.lock()
    defer { lock.unlock() }
    _counters.ticks += 1
    if startHostNs == nil { startHostNs = hostNs }
    guard let reading = probes.pointer.read() else { _counters.noReading += 1; return }

    if lastRect == nil || hostNs < lastRectNs || hostNs - lastRectNs >= Self.geometryCacheNs {
      lastRect = probes.geometry.rect()
      lastRectNs = hostNs
    }
    guard let rect = lastRect, rect.width > 0, rect.height > 0 else { _counters.noGeometry += 1; return }

    let n = Self.normalize(x: reading.x, y: reading.y, in: rect)
    let rawKind = probes.kind.currentKind()
    let kind: String? = (rawKind == nil || rawKind == "arrow" || rawKind == "") ? nil : rawKind
    let current = Reading(x: n.x, y: n.y, leftDown: reading.leftDown, kind: kind, visible: n.inside)

    // Click: derived from the age of the last mouse-down event, never from the held state (trackpad taps never hold).
    if let age = reading.leftDownAgeSec, age.isFinite, age >= 0 {
      let ageNs = UInt64(min(age * 1e9, Double(hostNs)))
      let clickHost = hostNs - ageNs
      let accepts = Self.acceptsClick(atHostNs: clickHost, lastHostNs: lastClickHostNs,
                                      startHostNs: startHostNs ?? hostNs, minGapNs: tickNs / 2)
      if accepts {
        lastClickHostNs = clickHost
        if n.inside, session.appendPointerClick(x: n.x, y: n.y, hostNs: clickHost) { _counters.clicks += 1 }
      }
    }

    if !n.inside {
      if outside { return }
      outside = true
      flushPending()
      emit(current, event: .move, stamp: hostNs)
      return
    }
    outside = false
    guard let last = lastWritten else {
      pending = nil
      emit(current, event: reading.leftDown ? .down : .move, stamp: hostNs)
      return
    }

    let heldChanged = last.leftDown != current.leftDown
    let moved = last.x != current.x || last.y != current.y
    let visibleChanged = last.visible != current.visible
    let kindChanged = last.kind != current.kind
    if !heldChanged && !moved && !visibleChanged && !kindChanged && !needsKeySample {
      // While paused the session refuses every append; still offer the reading so the refusal sets needsKeySample
      // and the first tick after the resume writes a fresh sample even if nothing moved.
      if session.state == .paused {
        emit(current, event: current.leftDown ? .drag : .move, stamp: hostNs)
        return
      }
      pending = (current, hostNs)
      _counters.skippedIdle += 1
      return
    }

    flushPending()
    let event: PointerEventKind
    if heldChanged { event = current.leftDown ? .down : .up }
    else if moved || visibleChanged { event = current.leftDown ? .drag : .move }
    else if kindChanged { event = .move }
    else { event = current.leftDown ? .drag : .move }
    emit(current, event: event, stamp: hostNs)
  }

  /// Writes the last skipped reading with its own stamp before the next change.
  private func flushPending() {
    guard let (p, stamp) = pending else { return }
    pending = nil
    emit(p, event: p.leftDown ? .drag : .move, stamp: stamp)
  }

  private func emit(_ r: Reading, event: PointerEventKind, stamp: UInt64) {
    let button: String? = (event == .down || event == .up || event == .drag) ? "left" : nil
    let ok = session.appendPointer(x: r.x, y: r.y, event: event, button: button, displayId: nil,
                                   visible: r.visible ? nil : false, kind: r.kind, hostNs: stamp)
    if ok {
      _counters.written += 1
      lastWritten = r
      needsKeySample = false
    } else {
      // Paused, before the first frame or capped: the next accepted tick writes even when nothing changed.
      _counters.refused += 1
      needsKeySample = true
    }
  }
}
