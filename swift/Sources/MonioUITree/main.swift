// monio-ui-tree-helper: group `ui-tree` provider process for monio-host on macOS (`--ui-tree-helper PATH`).
// Line JSON over stdio, matched by "id" (see native/host/src/line_helper.rs):
//   {"id":1,"cmd":"trusted"} -> {"id":1,"trusted":true|false}
//   {"id":2,"cmd":"snapshot","window":"<CGWindowID>","maxDepth":32,"maxElements":500}
//     -> {"id":2,"elements":[{"depth","role","label","value","frame":[x,y,w,h],"actionable"}],"truncated":bool}
//     -> {"id":2,"error":"consentNeeded"|"notFound"|"unsupported","msg":"..."}
// Never prompts: AXIsProcessTrusted() is the read-only check; without the Accessibility grant every snapshot is
// refused with consentNeeded. The host only asks for windows approved for the session and applies the limits again.
// One product per group: a build without `ui-tree` does not ship this binary or its AX symbols.
import ApplicationServices
import CoreGraphics
import Foundation

// Private but long-stable HIServices call mapping an AX window to its CGWindowID (used by most window tools).
@_silgen_name("_AXUIElementGetWindow")
func _AXUIElementGetWindow(_ element: AXUIElement, _ wid: UnsafeMutablePointer<CGWindowID>) -> AXError

let maxText = 512
let budget: TimeInterval = 3.0

func emit(_ o: [String: Any]) {
  guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
  FileHandle.standardOutput.write(d + Data([10]))
}

func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
  var v: CFTypeRef?
  return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}

func text(_ v: CFTypeRef?) -> String? {
  guard let v else { return nil }
  let s: String?
  if let x = v as? String { s = x } else if let n = v as? NSNumber { s = n.stringValue } else { s = nil }
  guard let s, !s.isEmpty else { return nil }
  return String(s.prefix(maxText))
}

func frame(_ e: AXUIElement) -> [Double] {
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

/// Owner pid and bounds of one window (no permission needed).
func owner(_ wid: CGWindowID) -> (pid_t, CGRect)? {
  guard let l = CGWindowListCopyWindowInfo([.optionIncludingWindow], wid) as? [[String: Any]],
    let w = l.first, let pid = w[kCGWindowOwnerPID as String] as? Int,
    let b = w[kCGWindowBounds as String] as? [String: Any],
    let r = CGRect(dictionaryRepresentation: b as CFDictionary)
  else { return nil }
  return (pid_t(pid), r)
}

func axWindow(_ wid: CGWindowID) -> AXUIElement? {
  guard let (pid, bounds) = owner(wid) else { return nil }
  let app = AXUIElementCreateApplication(pid)
  AXUIElementSetMessagingTimeout(app, 1.0)
  guard let ws = attr(app, kAXWindowsAttribute) as? [AXUIElement] else { return nil }
  for w in ws {
    var id: CGWindowID = 0
    if _AXUIElementGetWindow(w, &id) == .success, id == wid { return w }
  }
  // Fallback: same frame (the private call failed or is unavailable).
  return ws.first { w in
    let f = frame(w)
    return abs(f[0] - bounds.origin.x) < 1 && abs(f[1] - bounds.origin.y) < 1
      && abs(f[2] - bounds.width) < 1 && abs(f[3] - bounds.height) < 1
  }
}

func snapshot(_ wid: CGWindowID, maxDepth: Int, maxElements: Int) -> [String: Any] {
  guard let root = axWindow(wid) else { return ["error": "notFound", "msg": "window has no accessibility element"] }
  let deadline = Date().addingTimeInterval(budget)
  var out: [[String: Any]] = []
  var truncated = false
  var stack: [(AXUIElement, Int)] = [(root, 0)]
  while let (e, d) = stack.popLast() {
    if out.count >= maxElements || Date() > deadline { truncated = true; break }
    var actions: CFArray?
    let actionable = AXUIElementCopyActionNames(e, &actions) == .success && ((actions as? [String])?.isEmpty == false)
    var el: [String: Any] = [
      "depth": d, "role": text(attr(e, kAXRoleAttribute)) ?? "AXUnknown",
      "frame": frame(e), "actionable": actionable,
    ]
    if let l = text(attr(e, kAXTitleAttribute)) ?? text(attr(e, kAXDescriptionAttribute)) { el["label"] = l }
    if let v = text(attr(e, kAXValueAttribute)) { el["value"] = v }
    out.append(el)
    guard let kids = attr(e, kAXChildrenAttribute) as? [AXUIElement], !kids.isEmpty else { continue }
    if d >= maxDepth { truncated = true; continue }
    for k in kids.reversed() { stack.append((k, d + 1)) }
  }
  return ["elements": out, "truncated": truncated]
}

while let line = readLine() {
  guard let d = line.data(using: .utf8),
    let cmd = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
    let id = cmd["id"] as? Int
  else { continue }
  switch cmd["cmd"] as? String {
  case "trusted":
    emit(["id": id, "trusted": AXIsProcessTrusted()])
  case "snapshot":
    guard AXIsProcessTrusted() else {
      emit(["id": id, "error": "consentNeeded", "msg": "Accessibility is not granted to the process that runs the helper"])
      continue
    }
    guard let s = cmd["window"] as? String, let wid = CGWindowID(s) else {
      emit(["id": id, "error": "unsupported", "msg": "bad window id"])
      continue
    }
    var r = snapshot(
      wid, maxDepth: min(max((cmd["maxDepth"] as? Int) ?? 32, 0), 64),
      maxElements: min(max((cmd["maxElements"] as? Int) ?? 500, 1), 2000))
    r["id"] = id
    emit(r)
  default:
    emit(["id": id, "error": "unsupported", "msg": "unknown command"])
  }
}
