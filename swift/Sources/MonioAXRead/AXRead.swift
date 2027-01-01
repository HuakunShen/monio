// Read-only accessibility walk shared by monio-ui-tree-helper (group `ui-tree`) and monio-input-helper (group
// `input-control`). Both helpers MUST walk identically: an element token is (snapshot, pre-order index under the
// snapshot's depth limit), and the input helper re-walks to that index. Only read calls live here; action calls
// (AXUIElementPerformAction, AXUIElementSetAttributeValue, CGEventPostToPid) live in the input helper alone.
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

#if MONIO_AX_PRIVATE_GET_WINDOW
// Private but long-stable HIServices call mapping an AX window to its CGWindowID.
// Excluded from the default `MonioAXRead` library build; enable explicitly with `-DMONIO_AX_PRIVATE_GET_WINDOW`.
@_silgen_name("_AXUIElementGetWindow")
func _AXUIElementGetWindow(_ element: AXUIElement, _ wid: UnsafeMutablePointer<CGWindowID>) -> AXError

public let privateGetWindowEnabled = true
public let defaultWindowIDLookup: (@Sendable (AXUIElement) -> CGWindowID?)? = { w in
  var id: CGWindowID = 0
  return _AXUIElementGetWindow(w, &id) == .success ? id : nil
}
#else
public let privateGetWindowEnabled = false
public let defaultWindowIDLookup: (@Sendable (AXUIElement) -> CGWindowID?)? = nil
#endif

public let maxText = 512
public let maxActions = 64
public let maxActionLength = 64
public let maxSubroleLength = 64

/// Caller-configurable bounds for `snapshotWindow` and `readElement`.
public struct AXReadLimits: Equatable, Sendable {
  public var maxDepth: Int
  public var maxElements: Int
  public var maxTextLength: Int
  public var timeoutSeconds: TimeInterval

  public init(
    maxDepth: Int = 32,
    maxElements: Int = 500,
    maxTextLength: Int = maxText,
    timeoutSeconds: TimeInterval = 3.0
  ) {
    self.maxDepth = min(max(maxDepth, 0), 64)
    self.maxElements = max(maxElements, 1)
    self.maxTextLength = max(maxTextLength, 1)
    self.timeoutSeconds = max(timeoutSeconds, 0.05)
  }
}

/// Errors raised by strictly validated AX reads.
public enum AXReadError: Error, Equatable, Sendable {
  case invalidPID(pid_t)
  case processStartTimeUnavailable(pid_t)
  case processIdentityMismatch(pid: pid_t, expected: String, actual: String)
  case windowOwnerMismatch(windowID: CGWindowID, expectedPID: pid_t, actualPID: pid_t)
  case windowNotFound
  case ambiguousWindowMatch(count: Int)
}

/// Result of reading a string accessibility attribute, distinguishing a legitimately absent
/// attribute (`.noValue` / `.attributeUnsupported`) from an AX read error.
public enum AXAttrResult: Equatable, Sendable {
  case value(String)
  case missing
  case error(Int32)
}

/// Three-state security classification for an accessibility element.
/// Fail-closed invariant: both `.secure` and `.unknown` MUST redact element value/url and block input.
public enum SecureState: String, Codable, Equatable, Sendable {
  case secure
  case notSecure
  case unknown

  /// True for both `.secure` and `.unknown` (fail-closed).
  public var isProtected: Bool { self != .notSecure }
}

public func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
  var v: CFTypeRef?
  return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}

public func attrResult(_ e: AXUIElement, _ name: String) -> AXAttrResult {
  var v: CFTypeRef?
  let err = AXUIElementCopyAttributeValue(e, name as CFString, &v)
  switch err {
  case .success:
    guard let s = text(v) else { return .error(err.rawValue) }
    return .value(s)
  case .noValue, .attributeUnsupported:
    return .missing
  default:
    return .error(err.rawValue)
  }
}

public func text(_ v: CFTypeRef?, maxLength: Int = maxText) -> String? {
  guard maxLength > 0, let v else { return nil }
  let s: String?
  if let x = v as? String { s = x } else if let n = v as? NSNumber { s = n.stringValue } else { s = nil }
  guard let s, !s.isEmpty else { return nil }
  return String(s.prefix(maxLength))
}

public func boolAttr(_ e: AXUIElement, _ name: String) -> Bool? {
  guard let v = attr(e, name) else { return nil }
  if let n = v as? NSNumber, CFGetTypeID(n) == CFBooleanGetTypeID() { return n.boolValue }
  return v as? Bool
}

public func urlAttr(_ e: AXUIElement, maxLength: Int = maxText) -> String? {
  guard maxLength > 0, let v = attr(e, kAXURLAttribute) else { return nil }
  let s: String?
  if let u = v as? URL {
    s = u.absoluteString
  } else if let u = v as? NSURL {
    s = u.absoluteString
  } else {
    s = v as? String
  }
  guard let s, !s.isEmpty else { return nil }
  return String(s.prefix(maxLength))
}

public func subrole(_ e: AXUIElement) -> String? {
  guard let s = text(attr(e, kAXSubroleAttribute)) else { return nil }
  return String(s.prefix(maxSubroleLength))
}

public func actionNames(_ e: AXUIElement) -> [String] {
  var actions: CFArray?
  guard AXUIElementCopyActionNames(e, &actions) == .success, let arr = actions as? [String] else {
    return []
  }
  return Array(arr.prefix(maxActions).map { String($0.prefix(maxActionLength)) })
}

public func isValueSettable(_ e: AXUIElement) -> Bool? {
  var settable: DarwinBoolean = false
  let err = AXUIElementIsAttributeSettable(e, kAXValueAttribute as CFString, &settable)
  guard err == .success else { return nil }
  return settable.boolValue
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

/// Pure 3-state fail-closed classifier for `isSecure`.
/// - If either `role` or `subrole` is `"AXSecureTextField"`, returns `.secure`.
/// - If `role` cannot be read, is missing, is empty, or is `"AXUnknown"`, returns `.unknown`.
/// - If `subrole` read failed with an AX error (anything other than `.noValue`/`.attributeUnsupported`), returns `.unknown`.
/// - Only when `role` is positively known (not `"AXUnknown"`) and `subrole` is either a confirmed
///   non-secure string or legitimately `.missing` (e.g. `AXStaticText`, `AXButton`, plain `NSTextField`),
///   returns `.notSecure`.
public func classifySecure(role: AXAttrResult, subrole: AXAttrResult) -> SecureState {
  if case .value("AXSecureTextField") = role { return .secure }
  if case .value("AXSecureTextField") = subrole { return .secure }
  guard case .value(let r) = role, !r.isEmpty, r != "AXUnknown" else {
    return .unknown
  }
  switch subrole {
  case .value(let s):
    return s.isEmpty ? .unknown : .notSecure
  case .missing:
    return .notSecure
  case .error:
    return .unknown
  }
}

/// A password field (or an element whose security status cannot be confirmed):
/// its value and url are never read out, and it is never typed into or set.
public func isSecure(_ e: AXUIElement) -> SecureState {
  classifySecure(
    role: attrResult(e, kAXRoleAttribute),
    subrole: attrResult(e, kAXSubroleAttribute)
  )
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

/// Reads process start time (`sec.usec`) via `proc_pidinfo(PROC_PIDTBSDINFO)` to detect PID reuse.
public func processStartTime(pid: pid_t) -> String? {
  guard pid > 0 else { return nil }
  var info = proc_bsdinfo()
  let expected = Int32(MemoryLayout<proc_bsdinfo>.stride)
  let rc = proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, expected)
  guard rc == expected else { return nil }
  return String(format: "%llu.%06llu", info.pbi_start_tvsec, info.pbi_start_tvusec)
}

/// Validates caller-supplied `pid` and `expectedStartTime` before reading AX attributes.
/// Fails closed on invalid PID, unreadable start time, or start-time mismatch.
@discardableResult
public func verifyProcessIdentity(
  pid: pid_t,
  expectedStartTime: String,
  startTimeProvider: (pid_t) -> String? = processStartTime
) throws -> String {
  guard pid > 0 else { throw AXReadError.invalidPID(pid) }
  let trimmed = expectedStartTime.trimmingCharacters(in: .whitespacesAndNewlines)
  guard !trimmed.isEmpty, let actual = startTimeProvider(pid) else {
    throw AXReadError.processStartTimeUnavailable(pid)
  }
  guard actual == trimmed else {
    throw AXReadError.processIdentityMismatch(pid: pid, expected: trimmed, actual: actual)
  }
  return actual
}

/// One read element snapshot retaining the live `AXUIElement` handle for single-element re-reading.
public struct AXElementRecord {
  public let element: AXUIElement
  public let depth: Int
  public let index: Int
  public let role: String
  public let subrole: String?
  public let label: String?
  /// Always `nil` when `secure.isProtected` (`.secure` or `.unknown`).
  public let value: String?
  public let frame: [Double]
  public let actions: [String]
  public var actionable: Bool { !actions.isEmpty }
  public let secure: SecureState
  /// Always `nil` when `secure.isProtected` (`.secure` or `.unknown`).
  public let settable: Bool?
  public let focused: Bool?
  public let selected: Bool?
  /// Always `nil` when `secure.isProtected` (`.secure` or `.unknown`).
  public let url: String?

  public init(
    element: AXUIElement,
    depth: Int,
    index: Int,
    role: String,
    subrole: String? = nil,
    label: String? = nil,
    value: String? = nil,
    frame: [Double],
    actions: [String] = [],
    secure: SecureState,
    settable: Bool? = nil,
    focused: Bool? = nil,
    selected: Bool? = nil,
    url: String? = nil
  ) {
    self.element = element
    self.depth = depth
    self.index = index
    self.role = role
    self.subrole = subrole
    self.label = label
    self.value = secure.isProtected ? nil : value
    self.frame = frame
    self.actions = actions
    self.secure = secure
    self.settable = secure.isProtected ? nil : settable
    self.focused = focused
    self.selected = selected
    self.url = secure.isProtected ? nil : url
  }

  /// Live re-read of this single retained `AXUIElement`. Re-evaluates `isSecure` from scratch.
  public func refresh(maxTextLength: Int = maxText) -> AXElementRecord {
    readElement(element, depth: depth, index: index, maxTextLength: maxTextLength)
  }

  /// Wire-friendly dictionary representation (never contains `value`/`settable`/`url` when protected).
  public func toDictionary() -> [String: Any] {
    let protected = secure.isProtected
    var el: [String: Any] = [
      "depth": depth,
      "role": role,
      "frame": frame,
      "actionable": actionable,
      "secure": protected,
      "secureState": secure.rawValue,
    ]
    if let label { el["label"] = label }
    if let subrole { el["subrole"] = subrole }
    if !actions.isEmpty { el["actions"] = actions }
    if let focused { el["focused"] = focused }
    if let selected { el["selected"] = selected }
    if !protected {
      if let value { el["value"] = value }
      if let settable { el["settable"] = settable }
      if let url { el["url"] = url }
    }
    return el
  }
}

/// Result of a validated, strictly read-only AX window snapshot.
public struct AXTreeSnapshot {
  public let pid: pid_t
  public let procStartTime: String
  public let windowID: CGWindowID?
  public let windowElement: AXUIElement
  public let elements: [AXElementRecord]
  public let truncated: Bool
}

/// Reads one `AXUIElement` with fail-closed 3-state security handling and retains its handle.
public func readElement(
  _ e: AXUIElement,
  depth: Int = 0,
  index: Int = 0,
  maxTextLength: Int = maxText
) -> AXElementRecord {
  let cap = max(maxTextLength, 1)
  let sec = isSecure(e)
  let protected = sec.isProtected
  let acts = actionNames(e)
  let elRole = role(e)
  let elSubrole = subrole(e)
  let elLabel = text(attr(e, kAXTitleAttribute), maxLength: cap)
    ?? text(attr(e, kAXDescriptionAttribute), maxLength: cap)
  let elFrame = frame(e)
  let elFocused = boolAttr(e, kAXFocusedAttribute)
  let elSelected = boolAttr(e, kAXSelectedAttribute)
  // Fail-closed invariant: never query value, settable, or url on `.secure` or `.unknown` elements.
  let elValue = protected ? nil : text(attr(e, kAXValueAttribute), maxLength: cap)
  let elSettable = protected ? nil : isValueSettable(e)
  let elUrl = protected ? nil : urlAttr(e, maxLength: cap)
  return AXElementRecord(
    element: e,
    depth: depth,
    index: index,
    role: elRole,
    subrole: elSubrole,
    label: elLabel,
    value: elValue,
    frame: elFrame,
    actions: acts,
    secure: sec,
    settable: elSettable,
    focused: elFocused,
    selected: elSelected,
    url: elUrl
  )
}

public func framesMatch(_ a: [Double], _ b: CGRect, tolerance: Double = 1.0) -> Bool {
  guard a.count == 4 else { return false }
  return abs(a[0] - Double(b.origin.x)) < tolerance
    && abs(a[1] - Double(b.origin.y)) < tolerance
    && abs(a[2] - Double(b.size.width)) < tolerance
    && abs(a[3] - Double(b.size.height)) < tolerance
}

/// Pure strict window matcher:
/// - Returns `matchedWindow` when supplied by the caller (e.g. when private window-ID API is disabled).
/// - When `windowID` and `windowIDLookup` are supplied, requires a unique ID match.
/// - Otherwise matches by `bounds` ONLY when **exactly one** candidate matches; ambiguous same-size
///   matches are rejected with `.ambiguousWindowMatch` (never picks `.first`).
public func selectUniqueWindow<W>(
  _ candidates: [W],
  windowID: CGWindowID? = nil,
  bounds: CGRect? = nil,
  matchedWindow: W? = nil,
  windowIDLookup: ((W) -> CGWindowID?)? = nil,
  frameOf: (W) -> [Double]
) throws -> W {
  if let matchedWindow {
    return matchedWindow
  }
  if let wid = windowID, let lookup = windowIDLookup {
    let byID = candidates.filter { lookup($0) == wid }
    if byID.count == 1 { return byID[0] }
    if byID.count > 1 { throw AXReadError.ambiguousWindowMatch(count: byID.count) }
  }
  guard let bounds else {
    throw AXReadError.windowNotFound
  }
  let byFrame = candidates.filter { framesMatch(frameOf($0), bounds) }
  guard !byFrame.isEmpty else {
    throw AXReadError.windowNotFound
  }
  guard byFrame.count == 1 else {
    throw AXReadError.ambiguousWindowMatch(count: byFrame.count)
  }
  return byFrame[0]
}

/// Resolves an AX window strictly. Never calls `_AXUIElementGetWindow` unless compiled with
/// `MONIO_AX_PRIVATE_GET_WINDOW` or supplied via `windowIDLookup`. Rejects ambiguous same-size matches.
public func axWindow(
  _ wid: CGWindowID,
  windowIDLookup: ((AXUIElement) -> CGWindowID?)? = defaultWindowIDLookup
) -> AXUIElement? {
  guard let o = owner(wid) else { return nil }
  let app = AXUIElementCreateApplication(o.pid)
  AXUIElementSetMessagingTimeout(app, 1.0)
  guard let ws = attr(app, kAXWindowsAttribute) as? [AXUIElement] else { return nil }
  return try? selectUniqueWindow(
    ws,
    windowID: wid,
    bounds: o.bounds,
    matchedWindow: nil,
    windowIDLookup: windowIDLookup,
    frameOf: frame
  )
}

/// Strictly read-only AX snapshot with caller-supplied `pid` + `expectedStartTime` verification
/// (checked before window lookup, before walk, and after walk to catch PID reuse).
public func snapshotWindow(
  pid: pid_t,
  expectedStartTime: String,
  windowID: CGWindowID? = nil,
  bounds: CGRect? = nil,
  matchedWindow: AXUIElement? = nil,
  limits: AXReadLimits = AXReadLimits(),
  windowIDLookup: ((AXUIElement) -> CGWindowID?)? = defaultWindowIDLookup,
  startTimeProvider: (pid_t) -> String? = processStartTime
) throws -> AXTreeSnapshot {
  let actualStart = try verifyProcessIdentity(
    pid: pid,
    expectedStartTime: expectedStartTime,
    startTimeProvider: startTimeProvider
  )
  let root: AXUIElement
  if let matchedWindow {
    var elemPid: pid_t = 0
    if AXUIElementGetPid(matchedWindow, &elemPid) == .success, elemPid != pid {
      throw AXReadError.windowOwnerMismatch(
        windowID: windowID ?? 0,
        expectedPID: pid,
        actualPID: elemPid
      )
    }
    root = matchedWindow
  } else {
    var targetBounds = bounds
    if let wid = windowID, let info = owner(wid) {
      if info.pid != pid {
        throw AXReadError.windowOwnerMismatch(
          windowID: wid,
          expectedPID: pid,
          actualPID: info.pid
        )
      }
      if targetBounds == nil { targetBounds = info.bounds }
    }
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, 1.0)
    guard let ws = attr(app, kAXWindowsAttribute) as? [AXUIElement] else {
      throw AXReadError.windowNotFound
    }
    root = try selectUniqueWindow(
      ws,
      windowID: windowID,
      bounds: targetBounds,
      matchedWindow: nil,
      windowIDLookup: windowIDLookup,
      frameOf: frame
    )
  }
  _ = try verifyProcessIdentity(
    pid: pid,
    expectedStartTime: actualStart,
    startTimeProvider: startTimeProvider
  )
  var records: [AXElementRecord] = []
  records.reserveCapacity(min(limits.maxElements, 64))
  let r = walk(
    root,
    maxDepth: limits.maxDepth,
    deadline: Date().addingTimeInterval(limits.timeoutSeconds)
  ) { e, d, idx in
    if records.count >= limits.maxElements { return false }
    records.append(readElement(e, depth: d, index: idx, maxTextLength: limits.maxTextLength))
    return true
  }
  _ = try verifyProcessIdentity(
    pid: pid,
    expectedStartTime: actualStart,
    startTimeProvider: startTimeProvider
  )
  return AXTreeSnapshot(
    pid: pid,
    procStartTime: actualStart,
    windowID: windowID,
    windowElement: root,
    elements: records,
    truncated: r.truncated || r.stopped
  )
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
