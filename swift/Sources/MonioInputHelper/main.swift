// monio-input-helper: group `input-control` provider process for monio-host on macOS (`--input-helper PATH`).
// Line JSON over stdio, matched by "id" (see native/host/src/line_helper.rs, HelperInput):
//   {"id":1,"cmd":"trusted"} -> {"id":1,"trusted":true|false}
//   {"id":2,"cmd":"act","op":"click|drag|scroll|type|key|set_value","window":"<CGWindowID>",
//    "element":{"index","maxDepth","role","frame"}|null,"point":[x,y]|null,"to":[x,y]|null,"button","count",
//    "text","key","modifiers":[...],"delta":[dx,dy],"value","foregroundAllowed":bool,"foreground":bool}
//     -> {"id":2,"mode":"ax"|"pid-event"|"foreground","effect":"confirmed"|"unverifiable"}
//     -> {"id":2,"error":"consentNeeded"|"notFound"|"stale"|"secureField"|"outsideWindow"|"foregroundRequired"|"notFrontmost"|
//         "badRequest"|"unsupported","msg":"..."}
// Background first: element tokens use AX actions and attributes (AXPress, AXShowMenu, AXValue); pixels and keys are
// CGEvents posted to the window's process (CGEventPostToPid), which neither raises the window nor moves the real
// pointer. The foreground path (activate the app, post through the HID tap, then put the pointer back) runs only when
// the host passed foregroundAllowed (call flag AND capability input.control.foreground); otherwise the helper refuses
// with foregroundRequired. Never prompts: AXIsProcessTrusted() and CGPreflightPostEventAccess() are the read-only
// checks, and without both every action is refused with consentNeeded. The host has already checked approval, element ownership and secure flags;
// this helper re-checks what only the live UI can show (element still the same, secure focus, window bounds).
// "foreground": true is foreground MODE (Foreground.swift): eased real-pointer travel, frontmost check before each
// event, the pointer is left in place; ops move|click|drag|scroll|type|key (set_value stays an AX attribute).
// One product per group: a build without `input-control` does not ship this binary or its action symbols.
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import MonioAXPrivateWindow
import MonioAXRead

struct Refusal: Error {
  let code: String
  let msg: String
}
func refuse(_ code: String, _ msg: String) -> Refusal { Refusal(code: code, msg: msg) }

/// Both halves of the grant, read without prompting: AX actions (AXIsProcessTrusted) and posting events
/// (CGPreflightPostEventAccess). Never AXIsProcessTrustedWithOptions or CGRequestPostEventAccess.
func trusted() -> Bool { AXIsProcessTrusted() && CGPreflightPostEventAccess() }

// The helper is single-threaded (one request at a time on the main thread).
nonisolated(unsafe) let src = CGEventSource(stateID: .privateState)
let windowUnderPointer = CGEventField(rawValue: 91)!
let windowThatCanHandle = CGEventField(rawValue: 92)!

let keyCodes: [String: CGKeyCode] = [
  "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14,
  "r": 15, "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27,
  "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "return": 36, "enter": 36, "l": 37, "j": 38,
  "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "tab": 48, "space": 49, "`": 50,
  "delete": 51, "backspace": 51, "escape": 53, "esc": 53, "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96,
  "f6": 97, "f7": 98, "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111, "home": 115, "pageup": 116,
  "forwarddelete": 117, "end": 119, "pagedown": 121, "left": 123, "right": 124, "down": 125, "up": 126,
]
let modifierFlags: [String: CGEventFlags] = [
  "cmd": .maskCommand, "shift": .maskShift, "alt": .maskAlternate, "ctrl": .maskControl, "fn": .maskSecondaryFn,
]

/// Where and how events go: to the process (background) or through the HID tap after activating it (foreground).
struct Route {
  let pid: pid_t
  let wid: CGWindowID
  let foreground: Bool
  func post(_ e: CGEvent) {
    if foreground { e.post(tap: .cghidEventTap) } else { e.postToPid(pid) }
  }
}

func mouse(_ r: Route, _ type: CGEventType, _ p: CGPoint, _ b: CGMouseButton, clicks: Int) {
  guard let e = CGEvent(mouseEventSource: src, mouseType: type, mouseCursorPosition: p, mouseButton: b) else { return }
  e.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
  e.setIntegerValueField(windowUnderPointer, value: Int64(r.wid))
  e.setIntegerValueField(windowThatCanHandle, value: Int64(r.wid))
  r.post(e)
}

func click(_ r: Route, _ p: CGPoint, right: Bool, count: Int) {
  let (down, up, b): (CGEventType, CGEventType, CGMouseButton) =
    right ? (.rightMouseDown, .rightMouseUp, .right) : (.leftMouseDown, .leftMouseUp, .left)
  for n in 1...count {
    mouse(r, down, p, b, clicks: n)
    usleep(15_000)
    mouse(r, up, p, b, clicks: n)
    usleep(30_000)
  }
}

func typeText(_ r: Route, _ s: String) {
  let units = Array(s.utf16)
  var i = 0
  while i < units.count {
    let chunk = Array(units[i..<min(i + 16, units.count)])
    for down in [true, false] {
      guard let e = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: down) else { continue }
      e.keyboardSetUnicodeString(stringLength: chunk.count, unicodeString: chunk)
      r.post(e)
    }
    usleep(10_000)
    i += 16
  }
}

/// Re-walk the window to the snapshot's element and check it is still the same one (role and frame).
func resolve(_ wid: CGWindowID, _ el: [String: Any]) throws -> AXUIElement {
  guard let root = axWindow(wid, windowIDLookup: privateAXWindowID) else {
    throw refuse("notFound", "window has no accessibility element")
  }
  guard let index = el["index"] as? Int, let maxDepth = el["maxDepth"] as? Int, let wantRole = el["role"] as? String,
    let wantFrame = el["frame"] as? [Double], wantFrame.count == 4
  else { throw refuse("badRequest", "bad element reference") }
  var found: AXUIElement?
  walk(root, maxDepth: min(max(maxDepth, 0), 64), deadline: Date().addingTimeInterval(3)) { e, _, i in
    if i == index { found = e; return false }
    return true
  }
  guard let e = found, role(e) == wantRole,
    let curFrame = frameResult(e).value,
    zip(curFrame, wantFrame).allSatisfy({ abs($0 - $1) < 2 })
  else { throw refuse("stale", "the element changed since the snapshot; take a new ui.snapshot") }
  return e
}

func actions(_ e: AXUIElement) -> [String] {
  var a: CFArray?
  return AXUIElementCopyActionNames(e, &a) == .success ? (a as? [String] ?? []) : []
}

func value(_ e: AXUIElement) -> String? { attr(e, kAXValueAttribute) as? String }

func centre(_ e: AXUIElement) -> CGPoint {
  guard let f = frameResult(e).value, f.count == 4 else { return .zero }
  return CGPoint(x: f[0] + f[2] / 2, y: f[1] + f[3] / 2)
}

@MainActor
func act(_ c: [String: Any]) throws -> [String: Any] {
  guard trusted() else {
    throw refuse("consentNeeded", "Accessibility is not granted to the process that runs the helper")
  }
  guard let ws = c["window"] as? String, let wid = CGWindowID(ws), let win = owner(wid) else {
    throw refuse("notFound", "window is gone")
  }
  let op = c["op"] as? String ?? ""
  let element = try (c["element"] as? [String: Any]).map { try resolve(wid, $0) }
  if let e = element, ["type", "set_value"].contains(op), isSecure(e).isProtected {
    throw refuse("secureField", "secure text fields are never typed into or set")
  }
  let fgAllowed = c["foregroundAllowed"] as? Bool == true
  let pt = { (k: String) -> CGPoint? in
    guard let a = c[k] as? [Double], a.count == 2 else { return nil }
    return CGPoint(x: a[0], y: a[1])
  }
  // Window-relative point -> global point, inside the window or refused.
  func global(_ p: CGPoint) throws -> CGPoint {
    guard p.x >= 0, p.y >= 0, p.x < win.bounds.width, p.y < win.bounds.height else {
      throw refuse("outsideWindow", "point is outside the window")
    }
    return CGPoint(x: win.bounds.minX + p.x, y: win.bounds.minY + p.y)
  }
  func inside(_ g: CGPoint) throws -> CGPoint {
    guard win.bounds.contains(g) else { throw refuse("outsideWindow", "element is outside the visible window") }
    return g
  }
  if c["foreground"] as? Bool == true {
    return try foregroundMode(c, op: op, wid: wid, win: win, element: element, point: pt, global: global, inside: inside)
  }
  // Events: posted to the process while the window is on screen unless foreground fallback was explicitly allowed;
  // when foreground fallback is allowed, activate & raise the window and deliver through the HID tap.
  var usedForeground = false
  func route() throws -> Route {
    if fgAllowed {
      NSRunningApplication(processIdentifier: win.pid)?.activate()
      if let w = axWindow(wid, windowIDLookup: privateAXWindowID) {
        AXUIElementPerformAction(w, kAXRaiseAction as CFString)
      }
      usleep(200_000)
      usedForeground = true
      return Route(pid: win.pid, wid: wid, foreground: true)
    }
    if win.onScreen { return Route(pid: win.pid, wid: wid, foreground: false) }
    throw refuse("foregroundRequired", "the window is not on screen; only a foreground delivery would land")
  }
  func done(_ r: Route, _ effect: String = "unverifiable") -> [String: Any] {
    ["mode": r.foreground ? "foreground" : "pid-event", "effect": effect]
  }
  // The foreground path moves the real pointer; put it back afterwards.
  let pointerBefore = CGEvent(source: nil)?.location
  defer {
    if let p = pointerBefore, usedForeground, let now = CGEvent(source: nil)?.location, now != p {
      CGWarpMouseCursorPosition(p)
    }
  }
  let right = (c["button"] as? String) == "right"
  let count = min(max(c["count"] as? Int ?? 1, 1), 2)
  switch op {
  case "click":
    if let e = element {
      let acts = actions(e)
      if !right, count == 1, acts.contains(kAXPressAction as String) {
        if AXUIElementPerformAction(e, kAXPressAction as CFString) == .success {
          return ["mode": "ax", "effect": "unverifiable"]
        }
        if !fgAllowed {
          throw refuse("unsupported", "AXPress failed")
        }
      }
      if right, count == 1, acts.contains(kAXShowMenuAction as String) {
        if AXUIElementPerformAction(e, kAXShowMenuAction as CFString) == .success {
          return ["mode": "ax", "effect": "unverifiable"]
        }
        if !fgAllowed {
          throw refuse("unsupported", "AXShowMenu failed")
        }
      }
      let g = try inside(centre(e))
      let r = try route()
      click(r, g, right: right, count: count)
      return done(r)
    }
    guard let p = pt("point") else { throw refuse("badRequest", "click needs an element or a point") }
    let g = try global(p)
    let r = try route()
    click(r, g, right: right, count: count)
    return done(r)
  case "scroll":
    let g = try element.map { try inside(centre($0)) } ?? global(pt("point") ?? CGPoint(x: -1, y: -1))
    let d = c["delta"] as? [Double] ?? [0, 0]
    let r = try route()
    guard
      let e = CGEvent(
        scrollWheelEvent2Source: src, units: .pixel, wheelCount: 2, wheel1: Int32(-(d.count > 1 ? d[1] : 0)),
        wheel2: Int32(-(d.first ?? 0)), wheel3: 0)
    else { throw refuse("unsupported", "cannot create a scroll event") }
    e.location = g
    e.setIntegerValueField(windowUnderPointer, value: Int64(wid))
    r.post(e)
    return done(r)
  case "drag":
    guard let p = pt("point"), let q = pt("to") else { throw refuse("badRequest", "drag needs point and to") }
    let (a, b) = (try global(p), try global(q))
    let r = try route()
    if r.foreground {
      mouse(r, .mouseMoved, a, .left, clicks: 0)
      usleep(10_000)
    }
    mouse(r, .leftMouseDown, a, .left, clicks: 1)
    for i in 1...10 {
      let t = CGFloat(i) / 10
      usleep(15_000)
      mouse(r, .leftMouseDragged, CGPoint(x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t), .left, clicks: 1)
    }
    mouse(r, .leftMouseUp, b, .left, clicks: 1)
    return done(r)
  case "type":
    guard let s = c["text"] as? String else { throw refuse("badRequest", "type needs text") }
    let app = AXUIElementCreateApplication(win.pid)
    if let e = element {
      let before = value(e) ?? ""
      AXUIElementSetAttributeValue(e, kAXFocusedAttribute as CFString, kCFBooleanTrue)
      usleep(50_000)
      let r = Route(pid: win.pid, wid: wid, foreground: false)
      typeText(r, s)
      usleep(200_000)
      if let now = value(e), now.contains(s), now != before { return done(r, "confirmed") }
      // Key events did not land (a background app may route keys elsewhere): append through the value attribute.
      var settable: DarwinBoolean = false
      if AXUIElementIsAttributeSettable(e, kAXValueAttribute as CFString, &settable) == .success, settable.boolValue {
        AXUIElementSetAttributeValue(e, kAXValueAttribute as CFString, (before + s) as CFString)
        return ["mode": "ax", "effect": value(e) == before + s ? "confirmed" : "unverifiable"]
      }
      if fgAllowed {
        let fgRoute = try route()
        AXUIElementSetAttributeValue(e, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        usleep(50_000)
        typeText(fgRoute, s)
        usleep(200_000)
        let confirmed = value(e).map { $0.contains(s) && $0 != before } ?? false
        return done(fgRoute, confirmed ? "confirmed" : "unverifiable")
      }
      return done(r)
    }
    // No element: the app's focused element receives the text; refuse when that is a password field.
    if let f = attr(app, kAXFocusedUIElementAttribute), CFGetTypeID(f) == AXUIElementGetTypeID(),
      isSecure(f as! AXUIElement).isProtected
    {
      throw refuse("secureField", "the focused element is a secure text field")
    }
    let r = try route()
    typeText(r, s)
    return done(r)
  case "key":
    guard let k = (c["key"] as? String)?.lowercased(), let code = keyCodes[k] else {
      throw refuse("badRequest", "unknown key name")
    }
    var flags: CGEventFlags = []
    for m in c["modifiers"] as? [String] ?? [] {
      guard let f = modifierFlags[m] else { throw refuse("badRequest", "unknown modifier") }
      flags.insert(f)
    }
    let r = try route()
    for down in [true, false] {
      guard let e = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: down) else { continue }
      e.flags = flags
      r.post(e)
      usleep(10_000)
    }
    return done(r)
  case "set_value":
    guard let e = element, let v = c["value"] as? String else {
      throw refuse("badRequest", "set_value needs an element and a value")
    }
    var settable: DarwinBoolean = false
    guard AXUIElementIsAttributeSettable(e, kAXValueAttribute as CFString, &settable) == .success, settable.boolValue
    else { throw refuse("badRequest", "the element's value is not settable") }
    guard AXUIElementSetAttributeValue(e, kAXValueAttribute as CFString, v as CFString) == .success else {
      throw refuse("unsupported", "setting the value failed")
    }
    return ["mode": "ax", "effect": value(e) == v ? "confirmed" : "unverifiable"]
  default:
    throw refuse("badRequest", "unknown op")
  }
}

/// Foreground mode (see Foreground.swift). The host has checked the capability and the call flag.
@MainActor
func foregroundMode(
  _ c: [String: Any], op: String, wid: CGWindowID, win: WindowInfo, element: AXUIElement?,
  point pt: (String) -> CGPoint?, global: (CGPoint) throws -> CGPoint, inside: (CGPoint) throws -> CGPoint
) throws -> [String: Any] {
  let drv = ForegroundDriver(sys: SystemForeground(), pid: win.pid, wid: wid)
  func at() throws -> CGPoint {
    if let e = element { return try inside(centre(e)) }
    guard let p = pt("point") else { throw refuse("badRequest", "needs an element or a point") }
    return try global(p)
  }
  let done: [String: Any] = ["mode": "foreground", "effect": "unverifiable"]
  do {
    switch op {
    case "move":
      try drv.move(try at())
    case "click":
      try drv.click(try at(), right: (c["button"] as? String) == "right", count: min(max(c["count"] as? Int ?? 1, 1), 2))
    case "scroll":
      let d = c["delta"] as? [Double] ?? [0, 0]
      try drv.scroll(try at(), dx: d.first ?? 0, dy: d.count > 1 ? d[1] : 0)
    case "drag":
      guard let p = pt("point"), let q = pt("to") else { throw refuse("badRequest", "drag needs point and to") }
      try drv.drag(from: try global(p), to: try global(q))
    case "type":
      guard let s = c["text"] as? String else { throw refuse("badRequest", "type needs text") }
      if element == nil, let f = attr(AXUIElementCreateApplication(win.pid), kAXFocusedUIElementAttribute),
        CFGetTypeID(f) == AXUIElementGetTypeID(), isSecure(f as! AXUIElement).isProtected
      {
        throw refuse("secureField", "the focused element is a secure text field")
      }
      if let e = element { AXUIElementSetAttributeValue(e, kAXFocusedAttribute as CFString, kCFBooleanTrue) }
      try drv.keys(drv.textEvents(s))
    case "key":
      guard let k = (c["key"] as? String)?.lowercased(), let code = keyCodes[k] else {
        throw refuse("badRequest", "unknown key name")
      }
      var flags: CGEventFlags = []
      for m in c["modifiers"] as? [String] ?? [] {
        guard let f = modifierFlags[m] else { throw refuse("badRequest", "unknown modifier") }
        flags.insert(f)
      }
      try drv.keys(drv.keyEvents(code: code, flags: flags))
    case "set_value":
      throw refuse("badRequest", "set_value is an accessibility attribute; use the background mode")
    default:
      throw refuse("badRequest", "unknown op")
    }
  } catch let r as ForegroundRefusal {
    throw refuse(r.code, r.msg)
  }
  return done
}

while let line = readLine() {
  guard let d = line.data(using: .utf8),
    let cmd = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
    let id = cmd["id"] as? Int
  else { continue }
  switch cmd["cmd"] as? String {
  case "trusted":
    emit(["id": id, "trusted": trusted()])
  case "act":
    do {
      var r = try act(cmd)
      r["id"] = id
      emit(r)
    } catch let e as Refusal {
      emit(["id": id, "error": e.code, "msg": e.msg])
    } catch {
      emit(["id": id, "error": "unsupported", "msg": "\(error)"])
    }
  default:
    emit(["id": id, "error": "unsupported", "msg": "unknown command"])
  }
}
