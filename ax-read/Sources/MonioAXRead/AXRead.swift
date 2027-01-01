// Strictly read-only macOS accessibility library (`MonioAXRead`).
//
// Design guarantees (Batch 1, finalized):
// - Standalone package in `ax-read/` with zero external dependencies and 100% public APIs only
//   (no private window-ID SPI; Monio's own helpers import `MonioAXPrivateWindow` from `swift/`).
// - Only read calls live here; action calls live outside this module.
// - Traversal (`snapshotElement`) reads lightweight fields ONLY: `role`, `subrole`, `title`,
//   `description`, `frame`, `actions`, and retains the `AXUIElement` handle (plus `depth`, `index`,
//   `parentIndex`). `focused`, `selected`, `value`, and 3-state `isSecure` live on `readElementLive`
//   so a 250 ms traversal budget is not burned by extra per-element AX IPC calls.
// - `settable` and `url`/link are intentionally deferred out of Batch 1.
// - Every read kind (text, frame/bounds, focused, selected, actions, children) returns 3-state
//   `AXReadResult<T>`: `.value(T)` (including empty `""`), `.attributeAbsent` (`.noValue` /
//   `.attributeUnsupported`), or `.readFailed(AXError.rawValue)`. Unreadable frames are NEVER
//   collapsed to `[0, 0, 0, 0]`.
// - Fail-closed 3-state `isSecure` (`secure` / `notSecure` / `unknown`): when `.secure` or `.unknown`,
//   `value` is NEVER queried or returned.
// - Per-call `AXUIElementSetMessagingTimeout` computed from remaining monotonic clock budget
//   (`clock_gettime_nsec_np(CLOCK_UPTIME_RAW)`), refusing calls once budget reaches zero.
// - Supports breadth-first traversal (BFS) with `parentIndex` and unlimited depth (`maxDepth: nil`).
// - Optional `pid` + `expectedStartTime` (`proc_pidinfo(PROC_PIDTBSDINFO)`) verification when supplied.
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

public let maxText = 512
public let maxActions = 64
public let maxActionLength = 64
public let maxRoleLength = 64
public let maxSubroleLength = 64

/// Monotonic clock source (nanoseconds since arbitrary boot epoch; immune to wall-clock jumps).
public struct MonotonicClock: Sendable {
  public let nowNs: @Sendable () -> UInt64

  public init(nowNs: @escaping @Sendable () -> UInt64) {
    self.nowNs = nowNs
  }

  public static let system = MonotonicClock {
    clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
  }
}

/// Computes remaining budget in seconds for `AXUIElementSetMessagingTimeout`.
/// Returns `nil` when budget is exhausted (callers MUST stop and MUST NOT pass `0.0`, which macOS
/// interprets as the system default timeout).
public func remainingTimeoutSeconds(deadlineNs: UInt64, nowNs: UInt64) -> Float? {
  guard nowNs < deadlineNs else { return nil }
  let secs = Double(deadlineNs - nowNs) / 1_000_000_000.0
  return Float(max(secs, 0.001))
}

/// Computes a monotonic deadline `seconds` from `clock.nowNs()`, saturating on overflow or non-finite input.
public func deadlineFromNow(seconds: TimeInterval, clock: MonotonicClock = .system) -> UInt64 {
  guard seconds.isFinite, seconds <= 1e9 else { return UInt64.max }
  let clamped = max(seconds, 0.0)
  let deltaNs = UInt64((clamped * 1_000_000_000.0).rounded(.up))
  let (deadline, overflow) = clock.nowNs().addingReportingOverflow(deltaNs)
  return overflow ? UInt64.max : deadline
}

/// Traversal order for walking an AX tree.
public enum AXTraversalOrder: String, Equatable, Sendable {
  case depthFirst
  case breadthFirst
}

/// Caller-configurable bounds for AX reads and tree walks.
public struct AXReadLimits: Equatable, Sendable {
  /// Maximum traversal depth (`nil` = unlimited depth).
  public var maxDepth: Int?
  /// Maximum number of elements visited.
  public var maxElements: Int
  /// Maximum characters retained per text attribute (default `512`).
  public var maxTextLength: Int
  /// Wall-independent monotonic budget in seconds.
  public var timeoutSeconds: TimeInterval
  /// Traversal order (defaults to `.breadthFirst` so deep branches cannot starve shallow buttons).
  public var traversalOrder: AXTraversalOrder
  /// When `true`, traversal queries `kAXValueAttribute` ONLY on strictly `.notSecure` elements.
  /// Defaults to `false` so traversal stays lightweight.
  public var includeValues: Bool

  public init(
    maxDepth: Int? = nil,
    maxElements: Int = 500,
    maxTextLength: Int = maxText,
    timeoutSeconds: TimeInterval = 3.0,
    traversalOrder: AXTraversalOrder = .breadthFirst,
    includeValues: Bool = false
  ) {
    self.maxDepth = maxDepth.map { max($0, 0) }
    self.maxElements = max(maxElements, 1)
    self.maxTextLength = max(maxTextLength, 1)
    self.timeoutSeconds = max(timeoutSeconds, 0.001)
    self.traversalOrder = traversalOrder
    self.includeValues = includeValues
  }
}

/// Errors raised by validated AX operations.
public enum AXReadError: Error, Equatable, Sendable {
  case invalidPID(pid_t)
  case processStartTimeUnavailable(pid_t)
  case processIdentityMismatch(pid: pid_t, expected: String, actual: String)
  case elementPidUnavailable
  case windowOwnerMismatch(expectedPID: pid_t, actualPID: pid_t)
  case timeoutExhausted
  case windowListFailed(Int32)
}

/// Raw outcome of a low-level AX query before type decoding.
public enum AXRawResult {
  case success(AnyObject?)
  case attributeAbsent
  case readFailed(Int32)
}

/// Three-state outcome for EVERY attribute read (text, frame, focused, selected, actions, children).
/// Distinguishes present/empty (`.value("")`) from `.attributeAbsent` (`.noValue` /
/// `.attributeUnsupported`) and `.readFailed(AXError.rawValue)` (all other errors or bad types).
public enum AXReadResult<T> {
  case value(T)
  case attributeAbsent
  case readFailed(Int32)

  /// Convenience value extraction (`nil` for `.attributeAbsent` and `.readFailed`).
  public var value: T? {
    if case .value(let v) = self { return v }
    return nil
  }

  public var isAbsent: Bool {
    if case .attributeAbsent = self { return true }
    return false
  }

  public var failureCode: Int32? {
    if case .readFailed(let code) = self { return code }
    return nil
  }
}

extension AXReadResult: Equatable where T: Equatable {}
extension AXReadResult: Sendable where T: Sendable {}

public typealias AXTextResult = AXReadResult<String>

/// Three-state security classification for an accessibility element.
/// Fail-closed invariant: both `.secure` and `.unknown` MUST redact element `value` and skip live reads.
public enum SecureState: String, Codable, Equatable, Sendable {
  case secure
  case notSecure
  case unknown

  /// True for both `.secure` and `.unknown` (fail-closed).
  public var isProtected: Bool { self != .notSecure }
}

/// Explicit cause when `SecureState` is `.unknown`. Both causes remain strictly fail-closed (`isProtected == true`).
public enum SecureUnknownReason: String, Codable, Equatable, Sendable {
  /// An AX read error (or invalid type / nil result) occurred while reading role or subrole.
  case readFailed
  /// The app answered, but role was absent/`"AXUnknown"`/`""`, or subrole was empty `""`.
  case ambiguousRoleOrSubrole
}

/// Detailed security classification preserving strict 3-state `SecureState` plus `unknownReason`.
public struct SecureClassification: Equatable, Sendable {
  public let state: SecureState
  public let unknownReason: SecureUnknownReason?

  /// Fail-closed: true for `.secure` and BOTH `.unknown` causes.
  public var isProtected: Bool { state.isProtected }

  public init(state: SecureState, unknownReason: SecureUnknownReason? = nil) {
    self.state = state
    self.unknownReason = state == .unknown ? unknownReason : nil
  }
}

/// Caller-selectable fields for `readElementLive` / `readLive`.
public struct AXLiveFields: OptionSet, Equatable, Sendable {
  public let rawValue: Int
  public init(rawValue: Int) { self.rawValue = rawValue }

  public static let value = AXLiveFields(rawValue: 1 << 0)
  public static let focused = AXLiveFields(rawValue: 1 << 1)
  public static let selected = AXLiveFields(rawValue: 1 << 2)
  public static let all: AXLiveFields = [.value, .focused, .selected]
}

/// Read-only backend seam enabling deterministic fake-based tests for errors, timeouts,
/// 3-state `isSecure`, empty/absent/failed reads on all kinds, and BFS traversal without live TCC.
public protocol AXElementReadable {
  associatedtype Handle
  func setMessagingTimeout(_ element: Handle, seconds: Float)
  func getPid(_ element: Handle) -> pid_t?
  func copyAttribute(_ element: Handle, name: String) -> AXRawResult
  func copyActionNames(_ element: Handle) -> AXRawResult
}

/// Production read-only backend backed exclusively by public macOS `ApplicationServices` APIs.
public struct SystemAXBackend: AXElementReadable, Sendable {
  public typealias Handle = AXUIElement
  public init() {}

  public func setMessagingTimeout(_ element: AXUIElement, seconds: Float) {
    AXUIElementSetMessagingTimeout(element, seconds)
  }

  public func getPid(_ element: AXUIElement) -> pid_t? {
    var pid: pid_t = 0
    return AXUIElementGetPid(element, &pid) == .success ? pid : nil
  }

  public func copyAttribute(_ element: AXUIElement, name: String) -> AXRawResult {
    var v: CFTypeRef?
    let err = AXUIElementCopyAttributeValue(element, name as CFString, &v)
    switch err {
    case .success:
      return .success(v)
    case .noValue, .attributeUnsupported:
      return .attributeAbsent
    default:
      return .readFailed(err.rawValue)
    }
  }

  public func copyActionNames(_ element: AXUIElement) -> AXRawResult {
    var actions: CFArray?
    let err = AXUIElementCopyActionNames(element, &actions)
    switch err {
    case .success:
      return .success(actions)
    case .noValue, .attributeUnsupported:
      return .attributeAbsent
    default:
      return .readFailed(err.rawValue)
    }
  }
}

// MARK: - Decoding Helpers

/// Strict string-only decoder for security-critical identifiers (`kAXRoleAttribute`, `kAXSubroleAttribute`).
/// Rejects `CFBoolean`, `NSNumber`, and any non-`String` value as `.readFailed(illegalArgument)` so a
/// malformed role/subrole can never stringify into a fake non-secure role (P2-2).
private func decodeStringAttr(_ raw: AXRawResult, maxLength: Int) -> AXTextResult {
  switch raw {
  case .attributeAbsent:
    return .attributeAbsent
  case .readFailed(let code):
    return .readFailed(code)
  case .success(let v):
    guard let s = v as? String else {
      return .readFailed(v == nil ? AXError.failure.rawValue : AXError.illegalArgument.rawValue)
    }
    if maxLength <= 0 { return .value("") }
    return .value(String(s.prefix(maxLength)))
  }
}

private func decodeText(_ raw: AXRawResult, maxLength: Int) -> AXTextResult {
  switch raw {
  case .attributeAbsent:
    return .attributeAbsent
  case .readFailed(let code):
    return .readFailed(code)
  case .success(let v):
    guard let v else { return .readFailed(AXError.failure.rawValue) }
    let s: String
    if CFGetTypeID(v) == CFBooleanGetTypeID() {
      s = CFBooleanGetValue((v as! CFBoolean)) ? "1" : "0"
    } else if let x = v as? String {
      s = x
    } else if let n = v as? NSNumber {
      s = n.stringValue
    } else {
      return .readFailed(AXError.illegalArgument.rawValue)
    }
    if maxLength <= 0 { return .value("") }
    return .value(String(s.prefix(maxLength)))
  }
}

private func decodeBool(_ raw: AXRawResult) -> AXReadResult<Bool> {
  switch raw {
  case .attributeAbsent:
    return .attributeAbsent
  case .readFailed(let code):
    return .readFailed(code)
  case .success(let v):
    guard let v else { return .readFailed(AXError.failure.rawValue) }
    if CFGetTypeID(v) == CFBooleanGetTypeID() {
      return .value(CFBooleanGetValue((v as! CFBoolean)))
    }
    return .readFailed(AXError.illegalArgument.rawValue)
  }
}

/// Decodes `[x, y, width, height]` with strict 3-state outcome.
/// NEVER collapses an absent or failed position/size read to `[0, 0, 0, 0]`.
private func decodeFrame(_ rawPos: AXRawResult, _ rawSize: AXRawResult) -> AXReadResult<[Double]> {
  if case .readFailed(let code) = rawPos { return .readFailed(code) }
  if case .readFailed(let code) = rawSize { return .readFailed(code) }
  if case .attributeAbsent = rawPos { return .attributeAbsent }
  if case .attributeAbsent = rawSize { return .attributeAbsent }
  guard case .success(let posObj?) = rawPos,
    CFGetTypeID(posObj) == AXValueGetTypeID(),
    case .success(let sizeObj?) = rawSize,
    CFGetTypeID(sizeObj) == AXValueGetTypeID()
  else {
    return .readFailed(AXError.illegalArgument.rawValue)
  }
  var p = CGPoint.zero
  var z = CGSize.zero
  guard AXValueGetValue(posObj as! AXValue, .cgPoint, &p),
    AXValueGetValue(sizeObj as! AXValue, .cgSize, &z)
  else {
    return .readFailed(AXError.illegalArgument.rawValue)
  }
  return .value([Double(p.x), Double(p.y), Double(z.width), Double(z.height)])
}

private func decodeActions(_ raw: AXRawResult) -> AXReadResult<[String]> {
  switch raw {
  case .attributeAbsent:
    return .attributeAbsent
  case .readFailed(let code):
    return .readFailed(code)
  case .success(let v):
    guard let arr = v as? [String] else {
      return .readFailed(AXError.illegalArgument.rawValue)
    }
    return .value(Array(arr.prefix(maxActions).map { String($0.prefix(maxActionLength)) }))
  }
}

private func decodeChildren<Handle>(_ raw: AXRawResult) -> AXReadResult<[Handle]> where Handle: AnyObject {
  switch raw {
  case .attributeAbsent:
    return .attributeAbsent
  case .readFailed(let code):
    return .readFailed(code)
  case .success(let v):
    guard let arr = v as? [Handle] else {
      return .readFailed(AXError.illegalArgument.rawValue)
    }
    return .value(arr)
  }
}

// MARK: - Per-Call Timeout Wrappers

private func applyTimeout<B: AXElementReadable>(
  _ element: B.Handle,
  deadlineNs: UInt64,
  clock: MonotonicClock,
  backend: B
) -> Bool {
  guard let rem = remainingTimeoutSeconds(deadlineNs: deadlineNs, nowNs: clock.nowNs()) else {
    return false
  }
  backend.setMessagingTimeout(element, seconds: rem)
  return true
}

private func timedCopyAttribute<B: AXElementReadable>(
  _ element: B.Handle,
  name: String,
  deadlineNs: UInt64,
  clock: MonotonicClock,
  backend: B
) -> AXRawResult {
  guard applyTimeout(element, deadlineNs: deadlineNs, clock: clock, backend: backend) else {
    return .readFailed(AXError.cannotComplete.rawValue)
  }
  return backend.copyAttribute(element, name: name)
}

private func timedCopyActionNames<B: AXElementReadable>(
  _ element: B.Handle,
  deadlineNs: UInt64,
  clock: MonotonicClock,
  backend: B
) -> AXRawResult {
  guard applyTimeout(element, deadlineNs: deadlineNs, clock: clock, backend: backend) else {
    return .readFailed(AXError.cannotComplete.rawValue)
  }
  return backend.copyActionNames(element)
}

// MARK: - Public Convenience Helpers (public API only)

public func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
  var v: CFTypeRef?
  return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}

public func text(_ v: CFTypeRef?, maxLength: Int = maxText) -> String? {
  guard maxLength > 0, let v else { return nil }
  let s: String?
  if CFGetTypeID(v) == CFBooleanGetTypeID() {
    s = CFBooleanGetValue((v as! CFBoolean)) ? "1" : "0"
  } else if let x = v as? String {
    s = x
  } else if let n = v as? NSNumber {
    s = n.stringValue
  } else {
    s = nil
  }
  guard let s, !s.isEmpty else { return nil }
  return String(s.prefix(maxLength))
}

public func textResult(_ e: AXUIElement, _ name: String, maxLength: Int = maxText) -> AXTextResult {
  decodeText(SystemAXBackend().copyAttribute(e, name: name), maxLength: maxLength)
}

/// Three-state frame read (`[x, y, width, height]`). Never returns `[0, 0, 0, 0]` on error or absence.
public func frameResult(_ e: AXUIElement) -> AXReadResult<[Double]> {
  let b = SystemAXBackend()
  return decodeFrame(
    b.copyAttribute(e, name: kAXPositionAttribute),
    b.copyAttribute(e, name: kAXSizeAttribute)
  )
}

public func role(_ e: AXUIElement) -> String {
  guard let s = attr(e, kAXRoleAttribute) as? String, !s.isEmpty else { return "AXUnknown" }
  return String(s.prefix(maxRoleLength))
}

public func subrole(_ e: AXUIElement) -> String? {
  guard let s = attr(e, kAXSubroleAttribute) as? String, !s.isEmpty else { return nil }
  return String(s.prefix(maxSubroleLength))
}

public func actionNames(_ e: AXUIElement) -> [String] {
  decodeActions(SystemAXBackend().copyActionNames(e)).value ?? []
}

public func boolAttr(_ e: AXUIElement, _ name: String) -> Bool? {
  decodeBool(SystemAXBackend().copyAttribute(e, name: name)).value
}

// MARK: - 3-State Fail-Closed Security Classifier

/// Detailed 3-state fail-closed classifier distinguishing the two causes of `.unknown`:
/// - `.readFailed`: AX returned an error / invalid type / nil while reading `role` or `subrole`.
/// - `.ambiguousRoleOrSubrole`: app answered, but `role` was absent/`"AXUnknown"`/`""`, or `subrole` was `""`.
/// Both `.unknown` causes remain strictly protected (`isProtected == true`).
public func classifySecureDetail(role: AXTextResult, subrole: AXTextResult) -> SecureClassification {
  if case .value("AXSecureTextField") = role { return SecureClassification(state: .secure) }
  if case .value("AXSecureTextField") = subrole { return SecureClassification(state: .secure) }
  if case .readFailed = role {
    return SecureClassification(state: .unknown, unknownReason: .readFailed)
  }
  if case .readFailed = subrole {
    return SecureClassification(state: .unknown, unknownReason: .readFailed)
  }
  guard case .value(let r) = role, !r.isEmpty, r != "AXUnknown" else {
    return SecureClassification(state: .unknown, unknownReason: .ambiguousRoleOrSubrole)
  }
  if case .value(let s) = subrole {
    return s.isEmpty
      ? SecureClassification(state: .unknown, unknownReason: .ambiguousRoleOrSubrole)
      : SecureClassification(state: .notSecure)
  }
  return SecureClassification(state: .notSecure)
}

/// Pure 3-state fail-closed classifier for `isSecure` (returns `.secure`, `.notSecure`, or `.unknown`).
public func classifySecure(role: AXTextResult, subrole: AXTextResult) -> SecureState {
  classifySecureDetail(role: role, subrole: subrole).state
}

/// Evaluates `isSecure` for an `AXUIElement` using 3-state fail-closed semantics.
public func isSecure(_ e: AXUIElement) -> SecureState {
  let b = SystemAXBackend()
  return classifySecure(
    role: decodeStringAttr(b.copyAttribute(e, name: kAXRoleAttribute), maxLength: maxRoleLength),
    subrole: decodeStringAttr(b.copyAttribute(e, name: kAXSubroleAttribute), maxLength: maxSubroleLength)
  )
}

// MARK: - Optional Process Identity Helpers

/// Reads process start time (`sec.usec`) via `proc_pidinfo(PROC_PIDTBSDINFO)` to detect PID reuse.
public func processStartTime(pid: pid_t) -> String? {
  guard pid > 0 else { return nil }
  var info = proc_bsdinfo()
  let expected = Int32(MemoryLayout<proc_bsdinfo>.stride)
  let rc = proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, expected)
  guard rc == expected else { return nil }
  return String(format: "%llu.%06llu", info.pbi_start_tvsec, info.pbi_start_tvusec)
}

/// Optional check validating caller-supplied `pid` and `expectedStartTime`.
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

/// Optional check verifying `element` belongs to `pid` (and matches `expectedStartTime` if supplied).
public func verifyElementIdentity<B: AXElementReadable>(
  _ element: B.Handle,
  pid: pid_t,
  expectedStartTime: String? = nil,
  backend: B,
  startTimeProvider: (pid_t) -> String? = processStartTime
) throws -> String? {
  guard pid > 0 else { throw AXReadError.invalidPID(pid) }
  let verifiedStart: String?
  if let expectedStartTime {
    verifiedStart = try verifyProcessIdentity(
      pid: pid,
      expectedStartTime: expectedStartTime,
      startTimeProvider: startTimeProvider
    )
  } else {
    verifiedStart = nil
  }
  guard let actualPid = backend.getPid(element) else {
    throw AXReadError.elementPidUnavailable
  }
  guard actualPid == pid else {
    throw AXReadError.windowOwnerMismatch(expectedPID: pid, actualPID: actualPid)
  }
  return verifiedStart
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

// MARK: - Item 7: Public App Window Listing

/// One AX window listed via public APIs only (element handle, 3-state frame, 3-state title, 3-state minimized).
public struct AXAppWindowRecord<Handle> {
  public let element: Handle
  /// Three-state `[x, y, width, height]`. Never collapses unreadable bounds to `[0, 0, 0, 0]`.
  public let frameState: AXReadResult<[Double]>
  public let titleState: AXTextResult
  /// Three-state `kAXMinimizedAttribute`. Never collapses absent or failed reads to `false`.
  public let minimizedState: AXReadResult<Bool>

  public var frame: [Double]? { frameState.value }
  public var title: String? { titleState.value }
  public var minimized: Bool? { minimizedState.value }

  public init(
    element: Handle,
    frameState: AXReadResult<[Double]>,
    titleState: AXTextResult,
    minimizedState: AXReadResult<Bool> = .attributeAbsent
  ) {
    self.element = element
    self.frameState = frameState
    self.titleState = titleState
    self.minimizedState = minimizedState
  }
}

public typealias AXAppWindow = AXAppWindowRecord<AXUIElement>

/// Lists an application's AX windows using public APIs only (no private window-ID calls).
/// Enforces per-call remaining monotonic timeout before every AX call.
/// `expectedStartTime` is optional (Kunkun verifies pid + start time itself).
public func listAppWindowsWithBackend<B: AXElementReadable>(
  appElement: B.Handle,
  pid: pid_t,
  expectedStartTime: String? = nil,
  limits: AXReadLimits = AXReadLimits(),
  backend: B,
  startTimeProvider: (pid_t) -> String? = processStartTime,
  clock: MonotonicClock = .system
) throws -> [AXAppWindowRecord<B.Handle>] {
  let verifiedStart = try verifyElementIdentity(
    appElement,
    pid: pid,
    expectedStartTime: expectedStartTime,
    backend: backend,
    startTimeProvider: startTimeProvider
  )
  let deadlineNs = deadlineFromNow(seconds: limits.timeoutSeconds, clock: clock)
  let rawWindows = timedCopyAttribute(
    appElement,
    name: kAXWindowsAttribute,
    deadlineNs: deadlineNs,
    clock: clock,
    backend: backend
  )
  let windows: [B.Handle]
  switch rawWindows {
  case .attributeAbsent:
    windows = []
  case .readFailed(let code):
    throw AXReadError.windowListFailed(code)
  case .success(let obj):
    guard let arr = obj as? [B.Handle] else {
      throw AXReadError.windowListFailed(AXError.illegalArgument.rawValue)
    }
    windows = arr
  }
  var out: [AXAppWindowRecord<B.Handle>] = []
  out.reserveCapacity(windows.count)
  for w in windows {
    guard clock.nowNs() < deadlineNs else {
      throw AXReadError.timeoutExhausted
    }
    let rawPos = timedCopyAttribute(w, name: kAXPositionAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    let rawSize = timedCopyAttribute(w, name: kAXSizeAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    let rawTitle = timedCopyAttribute(w, name: kAXTitleAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    let rawMinimized = timedCopyAttribute(w, name: kAXMinimizedAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    out.append(
      AXAppWindowRecord(
        element: w,
        frameState: decodeFrame(rawPos, rawSize),
        titleState: decodeText(rawTitle, maxLength: limits.maxTextLength),
        minimizedState: decodeBool(rawMinimized)
      )
    )
  }
  if let verifiedStart {
    _ = try verifyProcessIdentity(
      pid: pid,
      expectedStartTime: verifiedStart,
      startTimeProvider: startTimeProvider
    )
  }
  return out
}

/// Public API convenience for listing an application's AX windows on macOS.
public func listAppWindows(
  pid: pid_t,
  expectedStartTime: String? = nil,
  limits: AXReadLimits = AXReadLimits(),
  startTimeProvider: (pid_t) -> String? = processStartTime,
  clock: MonotonicClock = .system
) throws -> [AXAppWindow] {
  try listAppWindowsWithBackend(
    appElement: AXUIElementCreateApplication(pid),
    pid: pid,
    expectedStartTime: expectedStartTime,
    limits: limits,
    backend: SystemAXBackend(),
    startTimeProvider: startTimeProvider,
    clock: clock
  )
}

/// Resolves an AX window via caller-supplied `windowIDLookup` (provided by Monio's separate
/// `MonioAXPrivateWindow` target for Monio's own helpers) or by unique frame fallback when `nil`.
public func axWindow(
  _ wid: CGWindowID,
  windowIDLookup: ((AXUIElement) -> CGWindowID?)? = nil
) -> AXUIElement? {
  guard let o = owner(wid) else { return nil }
  let app = AXUIElementCreateApplication(o.pid)
  AXUIElementSetMessagingTimeout(app, 1.0)
  guard let ws = attr(app, kAXWindowsAttribute) as? [AXUIElement] else { return nil }
  if let lookup = windowIDLookup, let hit = ws.first(where: { lookup($0) == wid }) {
    return hit
  }
  let matches = ws.filter { w in
    guard let f = frameResult(w).value else { return false }
    return abs(f[0] - o.bounds.origin.x) < 1 && abs(f[1] - o.bounds.origin.y) < 1
      && abs(f[2] - o.bounds.width) < 1 && abs(f[3] - o.bounds.height) < 1
  }
  return matches.count == 1 ? matches[0] : nil
}

// MARK: - Narrowed Traversal Node + Live Single-Element Re-Read

/// Lightweight element record captured during tree traversal (fast path for 250 ms budget).
/// Holds ONLY `role`, `subrole`, `title`, `description`, `frame`, `actions`, `childrenState`,
/// `depth`, `index`, `parentIndex`, and the retained element handle.
/// `focused`, `selected`, `value`, and 3-state `isSecure` are read via `readElementLive(...)`.
public struct AXNodeRecordGeneric<Handle> {
  public let element: Handle
  public let depth: Int
  public let index: Int
  public let parentIndex: Int?
  public let roleState: AXTextResult
  public let subroleState: AXTextResult
  public let titleState: AXTextResult
  public let descriptionState: AXTextResult
  /// Three-state `[x, y, width, height]`. Never collapses unreadable bounds to `[0, 0, 0, 0]`.
  public let frameState: AXReadResult<[Double]>
  public let actionsState: AXReadResult<[String]>
  /// Outcome of reading `kAXChildrenAttribute` for this node (`.attributeAbsent` / `.value(count)` / `.readFailed(code)`).
  public let childrenCountState: AXReadResult<Int>
  /// Populated ONLY when `includeValues == true` on traversal.
  public let secureState: SecureState?
  /// Explicit reason when `secureState == .unknown`.
  public let secureUnknownReason: SecureUnknownReason?
  /// Populated ONLY when `includeValues == true` AND `secureState == .notSecure`; `nil` otherwise.
  public let valueState: AXTextResult?

  public var role: String {
    guard case .value(let r) = roleState, !r.isEmpty else { return "AXUnknown" }
    return r
  }
  public var subrole: String? {
    guard case .value(let s) = subroleState, !s.isEmpty else { return nil }
    return s
  }
  public var label: String? {
    if case .value(let t) = titleState, !t.isEmpty { return t }
    if case .value(let d) = descriptionState, !d.isEmpty { return d }
    return nil
  }
  public var frame: [Double]? { frameState.value }
  public var actions: [String] { actionsState.value ?? [] }
  public var actionable: Bool { !actions.isEmpty }
  /// Convenience value (`nil` when not queried, protected, absent, or failed).
  public var value: String? { secureState == .notSecure ? valueState?.value : nil }

  public init(
    element: Handle,
    depth: Int,
    index: Int,
    parentIndex: Int? = nil,
    roleState: AXTextResult,
    subroleState: AXTextResult = .attributeAbsent,
    titleState: AXTextResult = .attributeAbsent,
    descriptionState: AXTextResult = .attributeAbsent,
    frameState: AXReadResult<[Double]> = .attributeAbsent,
    actionsState: AXReadResult<[String]> = .value([]),
    childrenCountState: AXReadResult<Int> = .attributeAbsent,
    secureState: SecureState? = nil,
    secureUnknownReason: SecureUnknownReason? = nil,
    valueState: AXTextResult? = nil
  ) {
    self.element = element
    self.depth = depth
    self.index = index
    self.parentIndex = parentIndex
    self.roleState = roleState
    self.subroleState = subroleState
    self.titleState = titleState
    self.descriptionState = descriptionState
    self.frameState = frameState
    self.actionsState = actionsState
    self.childrenCountState = childrenCountState
    self.secureState = secureState
    self.secureUnknownReason = secureState == .unknown ? secureUnknownReason : nil
    self.valueState = secureState == .notSecure ? valueState : nil
  }
}

public typealias AXNodeRecord = AXNodeRecordGeneric<AXUIElement>

/// Live single-element read result: 3-state `isSecure` (with explicit `unknownReason`),
/// and caller-selected optional `value`, `focused`, and `selected` states.
/// Fail-closed: when `secure.isProtected`, NONE of `value`, `focused`, or `selected` are queried (`nil`).
public struct AXLiveElementState: Equatable, Sendable {
  public let secure: SecureState
  public let secureUnknownReason: SecureUnknownReason?
  /// `nil` means not queried (protected element OR omitted from caller `fields`).
  public let valueState: AXTextResult?
  /// `nil` means not queried (protected element OR omitted from caller `fields`).
  public let focusedState: AXReadResult<Bool>?
  /// `nil` means not queried (protected element OR omitted from caller `fields`).
  public let selectedState: AXReadResult<Bool>?

  /// Convenience value (`nil` when protected, not queried, absent, or failed; `""` when confirmed non-secure and empty).
  public var value: String? { secure.isProtected ? nil : valueState?.value }
  public var focused: Bool? { secure.isProtected ? nil : focusedState?.value }
  public var selected: Bool? { secure.isProtected ? nil : selectedState?.value }

  public init(
    secure: SecureState,
    secureUnknownReason: SecureUnknownReason? = nil,
    valueState: AXTextResult?,
    focusedState: AXReadResult<Bool>?,
    selectedState: AXReadResult<Bool>?
  ) {
    self.secure = secure
    self.secureUnknownReason = secure == .unknown ? secureUnknownReason : nil
    self.valueState = secure.isProtected ? nil : valueState
    self.focusedState = secure.isProtected ? nil : focusedState
    self.selectedState = secure.isProtected ? nil : selectedState
  }
}

/// Live single-element re-read with per-call monotonic remaining-time timeout.
/// Evaluates `isSecure` fresh every call; when `.secure` or either `.unknown` cause, reads NOTHING
/// besides `role` and `subrole` (never queries `kAXValueAttribute`, `kAXFocusedAttribute`, or `kAXSelectedAttribute`).
public func readElementLiveWithBackend<B: AXElementReadable>(
  _ element: B.Handle,
  fields: AXLiveFields = .all,
  maxTextLength: Int = maxText,
  deadlineNs: UInt64,
  clock: MonotonicClock = .system,
  backend: B
) -> AXLiveElementState {
  let cap = max(maxTextLength, 1)
  let roleRes = decodeStringAttr(
    timedCopyAttribute(element, name: kAXRoleAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
    maxLength: maxRoleLength
  )
  let subroleRes = decodeStringAttr(
    timedCopyAttribute(element, name: kAXSubroleAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
    maxLength: maxSubroleLength
  )
  let secDetail = classifySecureDetail(role: roleRes, subrole: subroleRes)
  // Fail-closed invariant: on `.secure` or either `.unknown` cause, read NOTHING besides role and subrole.
  guard !secDetail.isProtected else {
    return AXLiveElementState(
      secure: secDetail.state,
      secureUnknownReason: secDetail.unknownReason,
      valueState: nil,
      focusedState: nil,
      selectedState: nil
    )
  }
  let focusedRes: AXReadResult<Bool>? = fields.contains(.focused)
    ? decodeBool(
      timedCopyAttribute(element, name: kAXFocusedAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    )
    : nil
  let selectedRes: AXReadResult<Bool>? = fields.contains(.selected)
    ? decodeBool(
      timedCopyAttribute(element, name: kAXSelectedAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    )
    : nil
  let valueRes: AXTextResult? = fields.contains(.value)
    ? decodeText(
      timedCopyAttribute(element, name: kAXValueAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
      maxLength: cap
    )
    : nil
  return AXLiveElementState(
    secure: secDetail.state,
    secureUnknownReason: nil,
    valueState: valueRes,
    focusedState: focusedRes,
    selectedState: selectedRes
  )
}

public func readElementLive(
  _ element: AXUIElement,
  fields: AXLiveFields = .all,
  maxTextLength: Int = maxText,
  timeoutSeconds: TimeInterval = 1.0,
  clock: MonotonicClock = .system
) -> AXLiveElementState {
  readElementLiveWithBackend(
    element,
    fields: fields,
    maxTextLength: maxTextLength,
    deadlineNs: deadlineFromNow(seconds: timeoutSeconds, clock: clock),
    clock: clock,
    backend: SystemAXBackend()
  )
}

extension AXNodeRecordGeneric where Handle == AXUIElement {
  /// Re-reads caller-selected live fields (`value`, `focused`, `selected`) plus fresh 3-state `isSecure`.
  public func readLive(
    fields: AXLiveFields = .all,
    maxTextLength: Int = maxText,
    timeoutSeconds: TimeInterval = 1.0,
    clock: MonotonicClock = .system
  ) -> AXLiveElementState {
    readElementLive(
      element,
      fields: fields,
      maxTextLength: maxTextLength,
      timeoutSeconds: timeoutSeconds,
      clock: clock
    )
  }
}

/// Result of a strictly read-only AX tree snapshot.
public struct AXTreeSnapshotGeneric<Handle> {
  public let rootElement: Handle
  public let elements: [AXNodeRecordGeneric<Handle>]
  public let truncated: Bool
  public let budgetExhausted: Bool
  public let traversalOrder: AXTraversalOrder
}

public typealias AXTreeSnapshot = AXTreeSnapshotGeneric<AXUIElement>

/// Reads a lightweight traversal node + its children using per-call monotonic remaining-time timeout.
private func readNodeWithChildren<B: AXElementReadable>(
  _ e: B.Handle,
  depth: Int,
  index: Int,
  parentIndex: Int?,
  maxTextLength: Int,
  includeValues: Bool,
  deadlineNs: UInt64,
  clock: MonotonicClock,
  backend: B
) -> (node: AXNodeRecordGeneric<B.Handle>, children: [B.Handle]) where B.Handle: AnyObject {
  let cap = max(maxTextLength, 1)
  let roleRes = decodeStringAttr(
    timedCopyAttribute(e, name: kAXRoleAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
    maxLength: maxRoleLength
  )
  let subroleRes = decodeStringAttr(
    timedCopyAttribute(e, name: kAXSubroleAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
    maxLength: maxSubroleLength
  )
  let secDetail: SecureClassification? = includeValues
    ? classifySecureDetail(role: roleRes, subrole: subroleRes)
    : nil
  let valueRes: AXTextResult?
  if let secDetail, !secDetail.isProtected {
    valueRes = decodeText(
      timedCopyAttribute(e, name: kAXValueAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
      maxLength: cap
    )
  } else {
    valueRes = nil
  }
  let titleRes = decodeText(
    timedCopyAttribute(e, name: kAXTitleAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
    maxLength: cap
  )
  let descRes = decodeText(
    timedCopyAttribute(e, name: kAXDescriptionAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend),
    maxLength: cap
  )
  let posRaw = timedCopyAttribute(e, name: kAXPositionAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
  let sizeRaw = timedCopyAttribute(e, name: kAXSizeAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
  let actionsRes = decodeActions(
    timedCopyActionNames(e, deadlineNs: deadlineNs, clock: clock, backend: backend)
  )
  let rawKids = timedCopyAttribute(e, name: kAXChildrenAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
  let kidsState: AXReadResult<[B.Handle]> = decodeChildren(rawKids)
  let countState: AXReadResult<Int>
  let kids: [B.Handle]
  switch kidsState {
  case .value(let arr):
    countState = .value(arr.count)
    kids = arr
  case .attributeAbsent:
    countState = .attributeAbsent
    kids = []
  case .readFailed(let code):
    countState = .readFailed(code)
    kids = []
  }
  let node = AXNodeRecordGeneric(
    element: e,
    depth: depth,
    index: index,
    parentIndex: parentIndex,
    roleState: roleRes,
    subroleState: subroleRes,
    titleState: titleRes,
    descriptionState: descRes,
    frameState: decodeFrame(posRaw, sizeRaw),
    actionsState: actionsRes,
    childrenCountState: countState,
    secureState: secDetail?.state,
    secureUnknownReason: secDetail?.unknownReason,
    valueState: valueRes
  )
  return (node, kids)
}

/// Strictly read-only AX tree snapshot starting from a caller-matched `rootElement`.
/// - Defaults to BFS traversal with `parentIndex` and unlimited depth (`maxDepth: nil`).
/// - Traversal does NOT query `focused` or `selected`; `kAXValueAttribute` is queried only when
///   `limits.includeValues == true` AND `classifySecureDetail(role:subrole:)` returns `.notSecure`.
/// - Optional `pid` + `expectedStartTime` verification runs before and after walking when supplied.
public func snapshotElementWithBackend<B: AXElementReadable>(
  _ rootElement: B.Handle,
  pid: pid_t? = nil,
  expectedStartTime: String? = nil,
  limits: AXReadLimits = AXReadLimits(),
  backend: B,
  startTimeProvider: (pid_t) -> String? = processStartTime,
  clock: MonotonicClock = .system
) throws -> AXTreeSnapshotGeneric<B.Handle> where B.Handle: AnyObject {
  let verifiedStart: String?
  if let pid {
    verifiedStart = try verifyElementIdentity(
      rootElement,
      pid: pid,
      expectedStartTime: expectedStartTime,
      backend: backend,
      startTimeProvider: startTimeProvider
    )
  } else {
    verifiedStart = nil
  }

  let deadlineNs = deadlineFromNow(seconds: limits.timeoutSeconds, clock: clock)
  var records: [AXNodeRecordGeneric<B.Handle>] = []
  records.reserveCapacity(min(limits.maxElements, 64))
  var truncated = false
  var budgetExhausted = false

  var frontier: [(element: B.Handle, depth: Int, parentIndex: Int?)] = [(rootElement, 0, nil)]
  var head = 0

  func nextEntry() -> (element: B.Handle, depth: Int, parentIndex: Int?)? {
    switch limits.traversalOrder {
    case .breadthFirst:
      guard head < frontier.count else { return nil }
      let e = frontier[head]
      head += 1
      return e
    case .depthFirst:
      return frontier.popLast()
    }
  }

  while let entry = nextEntry() {
    if clock.nowNs() >= deadlineNs {
      truncated = true
      budgetExhausted = true
      break
    }
    if records.count >= limits.maxElements {
      truncated = true
      break
    }
    let idx = records.count
    let (node, kids) = readNodeWithChildren(
      entry.element,
      depth: entry.depth,
      index: idx,
      parentIndex: entry.parentIndex,
      maxTextLength: limits.maxTextLength,
      includeValues: limits.includeValues,
      deadlineNs: deadlineNs,
      clock: clock,
      backend: backend
    )
    records.append(node)
    if clock.nowNs() >= deadlineNs {
      truncated = true
      budgetExhausted = true
      break
    }
    if !kids.isEmpty {
      if let maxDepth = limits.maxDepth, entry.depth >= maxDepth {
        truncated = true
        continue
      }
      if records.count >= limits.maxElements {
        truncated = true
        break
      }
      switch limits.traversalOrder {
      case .breadthFirst:
        for k in kids {
          frontier.append((k, entry.depth + 1, idx))
        }
      case .depthFirst:
        for k in kids.reversed() {
          frontier.append((k, entry.depth + 1, idx))
        }
      }
    }
  }

  if let pid, let verifiedStart {
    _ = try verifyProcessIdentity(
      pid: pid,
      expectedStartTime: verifiedStart,
      startTimeProvider: startTimeProvider
    )
  }

  return AXTreeSnapshotGeneric(
    rootElement: rootElement,
    elements: records,
    truncated: truncated,
    budgetExhausted: budgetExhausted,
    traversalOrder: limits.traversalOrder
  )
}

/// Public macOS entry point for reading a caller-matched AX window element.
public func snapshotElement(
  _ rootElement: AXUIElement,
  pid: pid_t? = nil,
  expectedStartTime: String? = nil,
  limits: AXReadLimits = AXReadLimits(),
  startTimeProvider: (pid_t) -> String? = processStartTime,
  clock: MonotonicClock = .system
) throws -> AXTreeSnapshot {
  try snapshotElementWithBackend(
    rootElement,
    pid: pid,
    expectedStartTime: expectedStartTime,
    limits: limits,
    backend: SystemAXBackend(),
    startTimeProvider: startTimeProvider,
    clock: clock
  )
}

/// Pre-order DFS walk from `root` (kept for Monio helper compatibility: `monio-ui-tree-helper` and
/// `monio-input-helper` MUST walk identically). Enforces per-call monotonic remaining-time timeout.
@discardableResult
public func walk(
  _ root: AXUIElement,
  maxDepth: Int,
  deadline: Date,
  _ visit: (AXUIElement, Int, Int) -> Bool
) -> (truncated: Bool, stopped: Bool) {
  let remaining = max(deadline.timeIntervalSinceNow, 0.0)
  let clock = MonotonicClock.system
  let deadlineNs = deadlineFromNow(seconds: remaining, clock: clock)
  let backend = SystemAXBackend()
  var stack: [(AXUIElement, Int)] = [(root, 0)]
  var i = 0
  var truncated = false
  while let (e, d) = stack.popLast() {
    if clock.nowNs() >= deadlineNs { return (true, true) }
    if !visit(e, d, i) { return (truncated, true) }
    i += 1
    let rawKids = timedCopyAttribute(e, name: kAXChildrenAttribute, deadlineNs: deadlineNs, clock: clock, backend: backend)
    guard case .success(let obj) = rawKids, let kids = obj as? [AXUIElement], !kids.isEmpty else {
      continue
    }
    if d >= maxDepth { truncated = true; continue }
    for k in kids.reversed() { stack.append((k, d + 1)) }
  }
  return (truncated, false)
}

public func emit(_ o: [String: Any]) {
  guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
  FileHandle.standardOutput.write(d + Data([10]))
}
