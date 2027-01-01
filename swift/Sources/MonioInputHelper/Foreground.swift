// Foreground MODE for monio-input-helper (`"foreground": true`, sent only when the call asked for cursorMode
// "foreground" AND the session holds input.control.foreground). Unlike the foreground fallback in main.swift it
//   1. activates the app and raises the window,
//   2. moves the REAL pointer along an eased path (Bezier arc, minimum-jerk speed: MonioAgentCursor.MotionPlanner)
//      from wherever it is to the point, so hover states appear and a screen recorder samples a natural motion,
//   3. before EVERY button, wheel or key event checks that the target window is still the frontmost window under
//      the point (keys: the front window of the frontmost app) and otherwise stops with `notFrontmost`, so nothing
//      is ever clicked or typed into another window,
//   4. leaves the pointer where the action happened (no jump back).
// Intermediate travel moves are not checked (passing over another window only hovers it); drag points after the
// press go to the window that took the press (the system's implicit grab), the release point is checked again.
// All system access goes through `ForegroundSystem`, so the sequencing is tested with a fake (no real event).
import AppKit
import CoreGraphics
import Foundation
import MonioAgentCursor
import MonioAXPrivateWindow
import MonioAXRead

struct ForegroundRefusal: Error, Equatable {
  let code: String
  let msg: String
}

protocol ForegroundSystem: AnyObject {
  /// Activate the app and raise the window.
  func activate(pid: pid_t, window: CGWindowID)
  /// Real pointer location, global points (top-left origin).
  func pointer() -> CGPoint?
  /// The topmost normal (layer 0) on-screen window that contains the point.
  func windowAt(_ p: CGPoint) -> CGWindowID?
  /// The frontmost application and its frontmost normal window.
  func frontWindow() -> (pid: pid_t, window: CGWindowID)?
  /// Post through the HID tap (moves the real pointer for mouse events).
  func post(_ e: CGEvent)
  func sleep(ns: UInt64)
}

final class ForegroundDriver {
  let sys: ForegroundSystem
  let pid: pid_t
  let wid: CGWindowID
  let hz: Int
  private let source = CGEventSource(stateID: .privateState)

  init(sys: ForegroundSystem, pid: pid_t, wid: CGWindowID, hz: Int = 120) {
    self.sys = sys; self.pid = pid; self.wid = wid; self.hz = max(1, hz)
  }

  static func notFrontmost() -> ForegroundRefusal {
    ForegroundRefusal(code: "notFrontmost", msg: "the target window is not the frontmost window under the point")
  }

  /// Step 1: activate and give the window server time to bring the window forward (every event is checked after).
  func prepare() throws {
    sys.activate(pid: pid, window: wid)
    sys.sleep(ns: 200_000_000)
  }

  func checkUnder(_ p: CGPoint) throws {
    guard sys.windowAt(p) == wid else { throw Self.notFrontmost() }
  }

  func checkKeys() throws {
    guard let f = sys.frontWindow(), f.pid == pid, f.window == wid else { throw Self.notFrontmost() }
  }

  /// Eased travel of the real pointer to `p` (mouseMoved events; `dragging`: leftMouseDragged with the button held).
  func travel(to p: CGPoint, dragging: Bool = false, params: MotionParams = ForegroundDriver.travelParams) {
    let from = sys.pointer() ?? p
    let traj = MotionPlanner.plan(from: Pt(Double(from.x), Double(from.y)), to: Pt(Double(p.x), Double(p.y)), params: params)
    let tick = 1.0 / Double(hz)
    var t = 0.0
    var last = Double(0)
    repeat {
      t = min(t + tick, traj.travelSeconds)
      let s = traj.sample(at: t).pos
      if t > last { sys.sleep(ns: UInt64((t - last) * 1e9)) }
      last = t
      mouse(dragging ? .leftMouseDragged : .mouseMoved, CGPoint(x: s.x, y: s.y), .left, clicks: dragging ? 1 : 0)
    } while t < traj.travelSeconds
  }

  static var travelParams: MotionParams {
    var m = MotionParams()
    m.maxMs = 900
    return m
  }

  func mouse(_ type: CGEventType, _ p: CGPoint, _ b: CGMouseButton, clicks: Int) {
    guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: b) else { return }
    e.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
    sys.post(e)
  }

  func move(_ p: CGPoint) throws {
    try prepare()
    travel(to: p)
    try checkUnder(p)
  }

  func click(_ p: CGPoint, right: Bool, count: Int) throws {
    try prepare()
    travel(to: p)
    let (down, up, b): (CGEventType, CGEventType, CGMouseButton) =
      right ? (.rightMouseDown, .rightMouseUp, .right) : (.leftMouseDown, .leftMouseUp, .left)
    for n in 1...min(max(count, 1), 2) {
      try checkUnder(p)
      mouse(down, p, b, clicks: n)
      sys.sleep(ns: 40_000_000)
      try checkUnder(p)
      mouse(up, p, b, clicks: n)
      sys.sleep(ns: 60_000_000)
    }
  }

  func drag(from a: CGPoint, to b: CGPoint) throws {
    try prepare()
    travel(to: a)
    try checkUnder(a)
    mouse(.leftMouseDown, a, .left, clicks: 1)
    sys.sleep(ns: 60_000_000)
    var p = MotionParams(); p.style = .straight; p.fixedMs = 450
    travel(to: b, dragging: true, params: p)
    try checkUnder(b)
    mouse(.leftMouseUp, b, .left, clicks: 1)
  }

  func scroll(_ p: CGPoint, dx: Double, dy: Double) throws {
    try prepare()
    travel(to: p)
    try checkUnder(p)
    guard let e = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: Int32(-dy), wheel2: Int32(-dx), wheel3: 0)
    else { throw ForegroundRefusal(code: "unsupported", msg: "cannot create a scroll event") }
    e.location = p
    sys.post(e)
  }

  /// Key events (a typed text's chunks or one key down/up pair), each one checked first.
  func keys(_ events: [CGEvent]) throws {
    try prepare()
    for e in events {
      try checkKeys()
      sys.post(e)
      sys.sleep(ns: 10_000_000)
    }
  }

  /// Unicode key events for `s`, 16 UTF-16 units per down/up pair.
  func textEvents(_ s: String) -> [CGEvent] {
    let units = Array(s.utf16)
    var out: [CGEvent] = []
    var i = 0
    while i < units.count {
      let chunk = Array(units[i..<min(i + 16, units.count)])
      for down in [true, false] {
        guard let e = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down) else { continue }
        e.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: chunk)
        out.append(e)
      }
      i += 16
    }
    return out
  }

  func keyEvents(code: CGKeyCode, flags: CGEventFlags) -> [CGEvent] {
    [true, false].compactMap { down in
      let e = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)
      e?.flags = flags
      return e
    }
  }
}

/// The real system: NSRunningApplication activation, AX raise, CGWindowList front-to-back order, HID tap posting.
final class SystemForeground: ForegroundSystem {
  func activate(pid: pid_t, window: CGWindowID) {
    NSRunningApplication(processIdentifier: pid)?.activate()
    if let w = axWindow(window, windowIDLookup: privateAXWindowID) {
      AXUIElementPerformAction(w, kAXRaiseAction as CFString)
    }
  }
  func pointer() -> CGPoint? { CGEvent(source: nil)?.location }
  private func normalWindows() -> [[String: Any]] {
    (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? [])
      .filter { ($0[kCGWindowLayer as String] as? Int) == 0 }
  }
  func windowAt(_ p: CGPoint) -> CGWindowID? {
    // Front-to-back order: the first normal window whose bounds contain the point is the one on top there.
    for w in normalWindows() {
      var r = CGRect.zero
      guard let b = w[kCGWindowBounds as String] as? [String: Any], CGRectMakeWithDictionaryRepresentation(b as CFDictionary, &r),
        r.contains(p), let n = w[kCGWindowNumber as String] as? Int
      else { continue }
      return CGWindowID(n)
    }
    return nil
  }
  func frontWindow() -> (pid: pid_t, window: CGWindowID)? {
    guard let front = NSWorkspace.shared.frontmostApplication?.processIdentifier else { return nil }
    for w in normalWindows() where (w[kCGWindowOwnerPID as String] as? Int).map(pid_t.init) == front {
      if let n = w[kCGWindowNumber as String] as? Int { return (front, CGWindowID(n)) }
    }
    return nil
  }
  func post(_ e: CGEvent) { e.post(tap: .cghidEventTap) }
  func sleep(ns: UInt64) { usleep(useconds_t(min(ns / 1000, UInt64(UInt32.max)))) }
}
