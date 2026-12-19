// Read-only accessibility walk shared by monio-ui-tree-helper (group `ui-tree`) and monio-input-helper (group
// `input-control`). Both helpers MUST walk identically: an element token is (snapshot, pre-order index under the
// snapshot's depth limit), and the input helper re-walks to that index. Only read calls live here; action calls
// (AXUIElementPerformAction, AXUIElementSetAttributeValue, CGEventPostToPid) live in the input helper alone.
import ApplicationServices
import CoreGraphics
import Foundation

// Private but long-stable HIServices call mapping an AX window to its CGWindowID (used by most window tools).
@_silgen_name("_AXUIElementGetWindow")
func _AXUIElementGetWindow(_ element: AXUIElement, _ wid: UnsafeMutablePointer<CGWindowID>) -> AXError

public let maxText = 512

public func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
  var v: CFTypeRef?
  return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}

public func text(_ v: CFTypeRef?) -> String? {
  guard let v else { return nil }
  let s: String?
  if let x = v as? String { s = x } else if let n = v as? NSNumber { s = n.stringValue } else { s = nil }
  guard let s, !s.isEmpty else { return nil }
  return String(s.prefix(maxText))
}

public func frame(_ e: AXUIElement) -> [Double] {
  var p = CGPoint.zero
  var z = CGSize.zero
  if let v = attr(e, kAXPositionAttribute), CFGetTypeID(v) == AXValueGetTypeID() {
    AXValueGetValue(v as! AXValue, .cgPoint, &p)
  }
  if let v = attr(e, kAXSizeAttribute), CFGetTypeID(v) == AXValueGetTypeID() {
    AXValueGetValue(v as! AXValue, .cgSize, &z)
  }
  return [p.x, p.y, z.width, z.height].map(Double.init)
}

public func role(_ e: AXUIElement) -> String { text(attr(e, kAXRoleAttribute)) ?? "AXUnknown" }

/// A password field: its value is never read out, typed into or set.
public func isSecure(_ e: AXUIElement) -> Bool {
  text(attr(e, kAXSubroleAttribute)) == "AXSecureTextField" || role(e) == "AXSecureTextField"
}

public struct WindowInfo {
  public let pid: pid_t
  public let bounds: CGRect
  public let onScreen: Bool
}

/// Owner pid, bounds (global, top-left origin) and on-screen state of one window (no permission needed).
public func owner(_ wid: CGWindowID) -> WindowInfo? {
  guard let l = CGWindowListCopyWindowInfo([.optionIncludingWindow], wid) as? [[String: Any]],
    let w = l.first, let pid = w[kCGWindowOwnerPID as String] as? Int,
    let b = w[kCGWindowBounds as String] as? [String: Any],
    let r = CGRect(dictionaryRepresentation: b as CFDictionary)
  else { return nil }
  return WindowInfo(pid: pid_t(pid), bounds: r, onScreen: (w[kCGWindowIsOnscreen as String] as? Bool) ?? false)
}

public func axWindow(_ wid: CGWindowID) -> AXUIElement? {
  guard let o = owner(wid) else { return nil }
  let app = AXUIElementCreateApplication(o.pid)
  AXUIElementSetMessagingTimeout(app, 1.0)
  guard let ws = attr(app, kAXWindowsAttribute) as? [AXUIElement] else { return nil }
  for w in ws {
    var id: CGWindowID = 0
    if _AXUIElementGetWindow(w, &id) == .success, id == wid { return w }
  }
  // Fallback: same frame (the private call failed or is unavailable).
  return ws.first { w in
    let f = frame(w)
    return abs(f[0] - o.bounds.origin.x) < 1 && abs(f[1] - o.bounds.origin.y) < 1
      && abs(f[2] - o.bounds.width) < 1 && abs(f[3] - o.bounds.height) < 1
  }
}

/// Pre-order walk from `root`. `visit(element, depth, index)` returns false to stop. Children of an element at
/// `maxDepth` are not visited (`truncated`). Stops at `deadline`.
@discardableResult
public func walk(
  _ root: AXUIElement, maxDepth: Int, deadline: Date, _ visit: (AXUIElement, Int, Int) -> Bool
) -> (truncated: Bool, stopped: Bool) {
  var stack: [(AXUIElement, Int)] = [(root, 0)]
  var i = 0
  var truncated = false
  while let (e, d) = stack.popLast() {
    if Date() > deadline { return (true, true) }
    if !visit(e, d, i) { return (truncated, true) }
    i += 1
    guard let kids = attr(e, kAXChildrenAttribute) as? [AXUIElement], !kids.isEmpty else { continue }
    if d >= maxDepth { truncated = true; continue }
    for k in kids.reversed() { stack.append((k, d + 1)) }
  }
  return (truncated, false)
}

public func emit(_ o: [String: Any]) {
  guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
  FileHandle.standardOutput.write(d + Data([10]))
}
