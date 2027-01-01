import ApplicationServices
import CoreGraphics
import Foundation
import MonioAXRead
import XCTest

/// Deterministic in-memory fake AX backend for unit tests (no TCC required).
private final class FakeAXBackend: AXElementReadable {
  final class Node {
    let id: String
    var pid: pid_t?
    var attrs: [String: AXRawResult]
    var actions: AXRawResult
    var children: AXRawResult

    init(
      id: String,
      pid: pid_t? = 42,
      attrs: [String: AXRawResult] = [:],
      actions: AXRawResult = .attributeAbsent,
      children: AXRawResult? = nil,
      childNodes: [Node] = []
    ) {
      self.id = id
      self.pid = pid
      self.attrs = attrs
      self.actions = actions
      if let children {
        self.children = children
      } else {
        self.children = childNodes.isEmpty ? .attributeAbsent : .success(childNodes as AnyObject)
      }
    }
  }

  typealias Handle = Node

  var timeoutsSet: [(node: String, seconds: Float)] = []
  var calls: [(node: String, kind: String)] = []
  var onBeforeCall: (() -> Void)?

  func setMessagingTimeout(_ element: Node, seconds: Float) {
    timeoutsSet.append((element.id, seconds))
  }

  func getPid(_ element: Node) -> pid_t? {
    element.pid
  }

  func copyAttribute(_ element: Node, name: String) -> AXRawResult {
    onBeforeCall?()
    calls.append((element.id, "attr:\(name)"))
    if name == kAXChildrenAttribute {
      return element.children
    }
    return element.attrs[name] ?? .attributeAbsent
  }

  func copyActionNames(_ element: Node) -> AXRawResult {
    onBeforeCall?()
    calls.append((element.id, "actions"))
    return element.actions
  }
}

private final class FakeClock: @unchecked Sendable {
  var nowNs: UInt64
  init(startNs: UInt64 = 1_000_000_000) { self.nowNs = startNs }
  func advance(ms: UInt64) { nowNs += ms * 1_000_000 }
  var clock: MonotonicClock { MonotonicClock { self.nowNs } }
}

private func axPoint(_ x: CGFloat, _ y: CGFloat) -> AnyObject {
  var p = CGPoint(x: x, y: y)
  return AXValueCreate(.cgPoint, &p)!
}

private func axSize(_ w: CGFloat, _ h: CGFloat) -> AnyObject {
  var z = CGSize(width: w, height: h)
  return AXValueCreate(.cgSize, &z)!
}

final class AXReadTests: XCTestCase {
  // MARK: - (c) 3-state isSecure & live-read redaction

  func testClassifySecureReturnsSecureWhenRoleOrSubroleIsSecureTextField() {
    XCTAssertEqual(classifySecure(role: .value("AXTextField"), subrole: .value("AXSecureTextField")), .secure)
    XCTAssertEqual(classifySecure(role: .value("AXSecureTextField"), subrole: .attributeAbsent), .secure)
    XCTAssertEqual(classifySecure(role: .readFailed(AXError.cannotComplete.rawValue), subrole: .value("AXSecureTextField")), .secure)
    XCTAssertEqual(classifySecure(role: .value("AXSecureTextField"), subrole: .readFailed(AXError.apiDisabled.rawValue)), .secure)
    XCTAssertTrue(SecureState.secure.isProtected)
  }

  func testClassifySecureFailsClosedToUnknownOnAXErrorOrUnknownRole() {
    let errors: [AXError] = [.apiDisabled, .cannotComplete, .invalidUIElement, .failure, .notImplemented]
    for err in errors {
      XCTAssertEqual(classifySecure(role: .value("AXTextField"), subrole: .readFailed(err.rawValue)), .unknown)
      XCTAssertEqual(classifySecure(role: .readFailed(err.rawValue), subrole: .attributeAbsent), .unknown)
    }
    XCTAssertEqual(classifySecure(role: .attributeAbsent, subrole: .attributeAbsent), .unknown)
    XCTAssertEqual(classifySecure(role: .value("AXUnknown"), subrole: .attributeAbsent), .unknown)
    XCTAssertEqual(classifySecure(role: .value(""), subrole: .attributeAbsent), .unknown)
    XCTAssertEqual(classifySecure(role: .value("AXTextField"), subrole: .value("")), .unknown)
    XCTAssertTrue(SecureState.unknown.isProtected)
  }

  func testClassifySecureReturnsNotSecureOnlyWhenConfirmed() {
    XCTAssertEqual(classifySecure(role: .value("AXTextField"), subrole: .attributeAbsent), .notSecure)
    XCTAssertEqual(classifySecure(role: .value("AXTextField"), subrole: .value("AXSearchField")), .notSecure)
    XCTAssertEqual(classifySecure(role: .value("AXStaticText"), subrole: .attributeAbsent), .notSecure)
    XCTAssertEqual(classifySecure(role: .value("AXButton"), subrole: .value("AXCloseButton")), .notSecure)
    XCTAssertFalse(SecureState.notSecure.isProtected)
  }

  func testLiveReadNeverQueriesValueOnSecureOrUnknownElements() {
    let backend = FakeAXBackend()
    let clock = FakeClock()
    let deadline = deadlineFromNow(seconds: 1.0, clock: clock.clock)

    let pw = FakeAXBackend.Node(
      id: "pw",
      attrs: [
        kAXRoleAttribute: .success("AXTextField" as CFString),
        kAXSubroleAttribute: .success("AXSecureTextField" as CFString),
        kAXValueAttribute: .success("SUPER-SECRET" as CFString),
        kAXFocusedAttribute: .success(kCFBooleanTrue),
        kAXSelectedAttribute: .attributeAbsent,
      ]
    )
    let unk = FakeAXBackend.Node(
      id: "unk",
      attrs: [
        kAXRoleAttribute: .success("AXTextField" as CFString),
        kAXSubroleAttribute: .readFailed(AXError.cannotComplete.rawValue),
        kAXValueAttribute: .success("UNKNOWN-SECRET" as CFString),
        kAXFocusedAttribute: .readFailed(AXError.invalidUIElement.rawValue),
        kAXSelectedAttribute: .success(kCFBooleanFalse),
      ]
    )

    let pwLive = readElementLiveWithBackend(pw, deadlineNs: deadline, clock: clock.clock, backend: backend)
    XCTAssertEqual(pwLive.secure, .secure)
    XCTAssertNil(pwLive.secureUnknownReason)
    XCTAssertNil(pwLive.valueState)
    XCTAssertNil(pwLive.value)
    XCTAssertNil(pwLive.focusedState)
    XCTAssertNil(pwLive.focused)
    XCTAssertNil(pwLive.selectedState)
    XCTAssertNil(pwLive.selected)

    let unkLive = readElementLiveWithBackend(unk, deadlineNs: deadline, clock: clock.clock, backend: backend)
    XCTAssertEqual(unkLive.secure, .unknown)
    XCTAssertEqual(unkLive.secureUnknownReason, .readFailed)
    XCTAssertNil(unkLive.valueState)
    XCTAssertNil(unkLive.value)
    XCTAssertNil(unkLive.focusedState)
    XCTAssertNil(unkLive.focused)
    XCTAssertNil(unkLive.selectedState)
    XCTAssertNil(unkLive.selected)

    let unkAmbig = FakeAXBackend.Node(
      id: "unkAmbig",
      attrs: [
        kAXRoleAttribute: .success("AXUnknown" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success("AMBIG-SECRET" as CFString),
        kAXFocusedAttribute: .success(kCFBooleanTrue),
        kAXSelectedAttribute: .success(kCFBooleanTrue),
      ]
    )
    let ambigLive = readElementLiveWithBackend(unkAmbig, deadlineNs: deadline, clock: clock.clock, backend: backend)
    XCTAssertEqual(ambigLive.secure, .unknown)
    XCTAssertEqual(ambigLive.secureUnknownReason, .ambiguousRoleOrSubrole)
    XCTAssertNil(ambigLive.valueState)
    XCTAssertNil(ambigLive.focusedState)
    XCTAssertNil(ambigLive.selectedState)

    // Fail-closed: on `.secure` and BOTH `.unknown` causes, NOTHING besides role and subrole is queried.
    let extraQueries = backend.calls.filter {
      $0.kind != "attr:\(kAXRoleAttribute)" && $0.kind != "attr:\(kAXSubroleAttribute)"
    }
    XCTAssertTrue(extraQueries.isEmpty, "must read NOTHING besides role and subrole on protected/unknown elements: \(extraQueries)")
  }

  // MARK: - (a) & (d) 3-state outcome on ALL read kinds (text, frame, focused, selected, children)

  func testThreeStateOutcomesAcrossTextFrameFocusSelectionAndChildren() throws {
    let clock = FakeClock()
    let backend = FakeAXBackend()

    // Node with valid frame, empty title, absent description, failed actions, failed children.
    let n1 = FakeAXBackend.Node(
      id: "n1",
      attrs: [
        kAXRoleAttribute: .success("AXWindow" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXTitleAttribute: .success("" as CFString),
        kAXDescriptionAttribute: .attributeAbsent,
        kAXPositionAttribute: .success(axPoint(10, 20)),
        kAXSizeAttribute: .success(axSize(300, 200)),
      ],
      actions: .readFailed(AXError.cannotComplete.rawValue),
      children: .readFailed(AXError.apiDisabled.rawValue)
    )
    let snap = try snapshotElementWithBackend(n1, backend: backend, clock: clock.clock)
    XCTAssertEqual(snap.elements.count, 1)
    let r = snap.elements[0]
    XCTAssertEqual(r.titleState, .value(""))
    XCTAssertEqual(r.descriptionState, .attributeAbsent)
    XCTAssertEqual(r.frameState, .value([10, 20, 300, 200]))
    XCTAssertEqual(r.frame, [10, 20, 300, 200])
    XCTAssertEqual(r.actionsState, .readFailed(AXError.cannotComplete.rawValue))
    XCTAssertEqual(r.childrenCountState, .readFailed(AXError.apiDisabled.rawValue))

    // Unreadable frame MUST NOT collapse to [0, 0, 0, 0]!
    let badFrameWin = FakeAXBackend.Node(
      id: "badFrame",
      attrs: [
        kAXTitleAttribute: .success("BadFrame" as CFString),
        kAXPositionAttribute: .readFailed(AXError.cannotComplete.rawValue),
        kAXSizeAttribute: .success(axSize(100, 100)),
      ]
    )
    let absentFrameWin = FakeAXBackend.Node(
      id: "absentFrame",
      attrs: [
        kAXTitleAttribute: .readFailed(AXError.invalidUIElement.rawValue),
        kAXPositionAttribute: .attributeAbsent,
        kAXSizeAttribute: .success(axSize(100, 100)),
      ]
    )
    let app = FakeAXBackend.Node(
      id: "app",
      attrs: [kAXWindowsAttribute: .success([badFrameWin, absentFrameWin] as AnyObject)]
    )
    let wins = try listAppWindowsWithBackend(appElement: app, pid: 42, backend: backend, clock: clock.clock)
    XCTAssertEqual(wins.count, 2)
    XCTAssertEqual(wins[0].frameState, .readFailed(AXError.cannotComplete.rawValue))
    XCTAssertNil(wins[0].frame)
    XCTAssertEqual(wins[0].titleState, .value("BadFrame"))
    XCTAssertEqual(wins[1].frameState, .attributeAbsent)
    XCTAssertNil(wins[1].frame)
    XCTAssertEqual(wins[1].titleState, .readFailed(AXError.invalidUIElement.rawValue))

    // Live read distinguishes empty "", absent, and readFailed for value/focused/selected.
    let emptyField = FakeAXBackend.Node(
      id: "emptyField",
      attrs: [
        kAXRoleAttribute: .success("AXTextField" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success("" as CFString),
        kAXFocusedAttribute: .attributeAbsent,
        kAXSelectedAttribute: .readFailed(AXError.cannotComplete.rawValue),
      ]
    )
    let live = readElementLiveWithBackend(
      emptyField,
      deadlineNs: deadlineFromNow(seconds: 1.0, clock: clock.clock),
      clock: clock.clock,
      backend: backend
    )
    XCTAssertEqual(live.secure, .notSecure)
    XCTAssertEqual(live.valueState, .value(""))
    XCTAssertEqual(live.value, "")
    XCTAssertEqual(live.focusedState, .attributeAbsent)
    XCTAssertEqual(live.selectedState, .readFailed(AXError.cannotComplete.rawValue))
  }

  // MARK: - Narrowed traversal: does NOT query focused, selected, or value

  func testTraversalDoesNotQueryFocusedSelectedOrValue() throws {
    let backend = FakeAXBackend()
    let clock = FakeClock()
    let btn = FakeAXBackend.Node(
      id: "btn",
      attrs: [
        kAXRoleAttribute: .success("AXButton" as CFString),
        kAXSubroleAttribute: .success("AXCloseButton" as CFString),
        kAXTitleAttribute: .success("Close" as CFString),
        kAXValueAttribute: .success("ignored" as CFString),
        kAXFocusedAttribute: .success(kCFBooleanTrue),
        kAXSelectedAttribute: .success(kCFBooleanTrue),
      ],
      actions: .success(["AXPress"] as AnyObject)
    )
    let snap = try snapshotElementWithBackend(btn, backend: backend, clock: clock.clock)
    XCTAssertEqual(snap.elements.count, 1)
    XCTAssertEqual(snap.elements[0].subrole, "AXCloseButton")
    XCTAssertEqual(snap.elements[0].actions, ["AXPress"])
    XCTAssertTrue(backend.calls.filter {
      $0.kind == "attr:\(kAXFocusedAttribute)"
        || $0.kind == "attr:\(kAXSelectedAttribute)"
        || $0.kind == "attr:\(kAXValueAttribute)"
    }.isEmpty)
  }

  // MARK: - (b) Per-call remaining-time monotonic timeout

  func testPerCallRemainingTimeoutDecreasesAndStopsAtDeadline() throws {
    let clock = FakeClock(startNs: 10_000_000_000)
    let backend = FakeAXBackend()
    backend.onBeforeCall = { clock.advance(ms: 60) }

    let leaf = FakeAXBackend.Node(id: "leaf", attrs: [kAXRoleAttribute: .success("AXButton" as CFString)])
    let root = FakeAXBackend.Node(id: "root", attrs: [kAXRoleAttribute: .success("AXWindow" as CFString)], childNodes: [leaf])

    let limits = AXReadLimits(maxDepth: nil, maxElements: 50, maxTextLength: 100, timeoutSeconds: 0.25, traversalOrder: .breadthFirst)
    let snap = try snapshotElementWithBackend(root, limits: limits, backend: backend, clock: clock.clock)

    XCTAssertTrue(snap.truncated)
    XCTAssertTrue(snap.budgetExhausted)
    XCTAssertFalse(backend.timeoutsSet.isEmpty)
    for (_, t) in backend.timeoutsSet {
      XCTAssertGreaterThan(t, 0.0)
      XCTAssertLessThanOrEqual(t, 0.25)
    }
    for i in 1..<backend.timeoutsSet.count {
      XCTAssertLessThanOrEqual(backend.timeoutsSet[i].seconds, backend.timeoutsSet[i - 1].seconds)
    }
    XCTAssertNil(remainingTimeoutSeconds(deadlineNs: 1000, nowNs: 1000))
    XCTAssertNil(remainingTimeoutSeconds(deadlineNs: 1000, nowNs: 1200))
    XCTAssertEqual(remainingTimeoutSeconds(deadlineNs: 1_000_000_000, nowNs: 750_000_000)!, 0.25, accuracy: 0.0001)
  }

  // MARK: - (e) BFS order + parentIndex + unlimited depth + truncation cap

  func testBreadthFirstOrderParentIndicesAndUnlimitedDepth() throws {
    // Deep chain exceeding the old hard cap of 64!
    var cur = FakeAXBackend.Node(id: "d70", attrs: [kAXRoleAttribute: .success("AXStaticText" as CFString)])
    for i in stride(from: 69, through: 1, by: -1) {
      cur = FakeAXBackend.Node(id: "d\(i)", attrs: [kAXRoleAttribute: .success("AXGroup" as CFString)], childNodes: [cur])
    }
    let primaryBtn = FakeAXBackend.Node(
      id: "primaryBtn",
      attrs: [
        kAXRoleAttribute: .success("AXButton" as CFString),
        kAXTitleAttribute: .success("Save" as CFString),
      ]
    )
    let root = FakeAXBackend.Node(
      id: "win",
      attrs: [kAXRoleAttribute: .success("AXWindow" as CFString)],
      childNodes: [cur, primaryBtn]
    )

    let clock = FakeClock()
    let backend = FakeAXBackend()

    // Truncation at 4 keeps primaryBtn before going deep, and records exact parentIndex.
    let truncatedSnap = try snapshotElementWithBackend(
      root,
      limits: AXReadLimits(maxDepth: nil, maxElements: 4, maxTextLength: 512, timeoutSeconds: 5.0, traversalOrder: .breadthFirst),
      backend: backend,
      clock: clock.clock
    )
    XCTAssertTrue(truncatedSnap.truncated)
    XCTAssertEqual(truncatedSnap.traversalOrder, .breadthFirst)
    XCTAssertEqual(truncatedSnap.elements.map(\.element.id), ["win", "d1", "primaryBtn", "d2"])
    XCTAssertEqual(truncatedSnap.elements.map(\.depth), [0, 1, 1, 2])
    XCTAssertEqual(truncatedSnap.elements.map(\.parentIndex), [nil, 0, 0, 1])

    // Unlimited depth (maxDepth: nil) traverses past depth 64 all the way to d70!
    let fullSnap = try snapshotElementWithBackend(
      root,
      limits: AXReadLimits(maxDepth: nil, maxElements: 200, maxTextLength: 512, timeoutSeconds: 5.0, traversalOrder: .breadthFirst),
      backend: backend,
      clock: clock.clock
    )
    XCTAssertFalse(fullSnap.truncated)
    XCTAssertEqual(fullSnap.elements.count, 72)
    XCTAssertEqual(fullSnap.elements.last?.element.id, "d70")
    XCTAssertEqual(fullSnap.elements.last?.depth, 70)
  }

  // MARK: - (f) Optional pid + start-time verification rejects mismatch before any read

  func testOptionalPidAndStartTimeVerificationRejectsBeforeAnyRead() {
    let backend = FakeAXBackend()
    let clock = FakeClock()
    let win = FakeAXBackend.Node(id: "w", pid: 42, attrs: [kAXRoleAttribute: .success("AXWindow" as CFString)])

    XCTAssertThrowsError(
      try snapshotElementWithBackend(
        win,
        pid: 42,
        expectedStartTime: "100.000001",
        backend: backend,
        startTimeProvider: { _ in "200.000002" },
        clock: clock.clock
      )
    ) { err in
      XCTAssertEqual(err as? AXReadError, .processIdentityMismatch(pid: 42, expected: "100.000001", actual: "200.000002"))
    }
    XCTAssertThrowsError(
      try snapshotElementWithBackend(
        win,
        pid: 42,
        expectedStartTime: "100.000001",
        backend: backend,
        startTimeProvider: { _ in nil },
        clock: clock.clock
      )
    ) { err in
      XCTAssertEqual(err as? AXReadError, .processStartTimeUnavailable(42))
    }
    XCTAssertThrowsError(
      try snapshotElementWithBackend(
        FakeAXBackend.Node(id: "w2", pid: 99),
        pid: 42,
        expectedStartTime: "100.000001",
        backend: backend,
        startTimeProvider: { _ in "100.000001" },
        clock: clock.clock
      )
    ) { err in
      XCTAssertEqual(err as? AXReadError, .windowOwnerMismatch(expectedPID: 42, actualPID: 99))
    }
    XCTAssertTrue(backend.calls.isEmpty, "rejected identity must perform zero AX calls")
  }

  // MARK: - Item 6: configurable text cap

  func testConfigurableTextCap() {
    let long = String(repeating: "a", count: 5000) as CFString
    XCTAssertEqual(text(long)?.count, maxText)
    XCTAssertEqual(text(long, maxLength: 4096)?.count, 4096)
    XCTAssertEqual(text(long, maxLength: 16)?.count, 16)
    XCTAssertNil(text(long, maxLength: 0))
  }

  // MARK: - P2-1 regression: small maxTextLength must never truncate role/subrole or leak secure value

  func testSmallMaxTextLengthDoesNotTruncateSecureRoleOrSubrole() throws {
    let backend = FakeAXBackend()
    let clock = FakeClock()
    let deadline = deadlineFromNow(seconds: 1.0, clock: clock.clock)

    let secureByRole = FakeAXBackend.Node(
      id: "secRole",
      attrs: [
        kAXRoleAttribute: .success("AXSecureTextField" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success("ROLE-SECRET" as CFString),
      ]
    )
    let secureBySubrole = FakeAXBackend.Node(
      id: "secSubrole",
      attrs: [
        kAXRoleAttribute: .success("AXTextField" as CFString),
        kAXSubroleAttribute: .success("AXSecureTextField" as CFString),
        kAXValueAttribute: .success("SUBROLE-SECRET" as CFString),
      ]
    )
    let root = FakeAXBackend.Node(
      id: "root",
      attrs: [kAXRoleAttribute: .success("AXWindow" as CFString)],
      childNodes: [secureByRole, secureBySubrole]
    )

    // Live single-element reads with maxTextLength: 8 (< len("AXSecureTextField") == 17)
    let liveRole = readElementLiveWithBackend(
      secureByRole,
      maxTextLength: 8,
      deadlineNs: deadline,
      clock: clock.clock,
      backend: backend
    )
    XCTAssertEqual(liveRole.secure, .secure)
    XCTAssertNil(liveRole.valueState)
    XCTAssertNil(liveRole.value)

    let liveSubrole = readElementLiveWithBackend(
      secureBySubrole,
      maxTextLength: 8,
      deadlineNs: deadline,
      clock: clock.clock,
      backend: backend
    )
    XCTAssertEqual(liveSubrole.secure, .secure)
    XCTAssertNil(liveSubrole.valueState)
    XCTAssertNil(liveSubrole.value)

    // Traversal (readNodeWithChildren) with maxTextLength: 8 preserves full role and subrole strings
    let snap = try snapshotElementWithBackend(
      root,
      limits: AXReadLimits(maxDepth: nil, maxElements: 10, maxTextLength: 8, timeoutSeconds: 1.0, traversalOrder: .breadthFirst),
      backend: backend,
      clock: clock.clock
    )
    XCTAssertEqual(snap.elements[1].roleState, .value("AXSecureTextField"))
    XCTAssertEqual(snap.elements[1].role, "AXSecureTextField")
    XCTAssertEqual(snap.elements[2].roleState, .value("AXTextField"))
    XCTAssertEqual(snap.elements[2].subroleState, .value("AXSecureTextField"))
    XCTAssertEqual(snap.elements[2].subrole, "AXSecureTextField")

    let valueQueries = backend.calls.filter { $0.kind == "attr:\(kAXValueAttribute)" }
    XCTAssertTrue(valueQueries.isEmpty, "kAXValueAttribute must never be queried on AXSecureTextField even with maxTextLength: 8")
  }

  // MARK: - P3-1 regression: non-finite / huge timeout values saturate instead of trapping

  func testDeadlineFromNowHandlesNonFiniteAndHugeSeconds() {
    let clock = FakeClock(startNs: 1_000_000_000)
    XCTAssertEqual(deadlineFromNow(seconds: .infinity, clock: clock.clock), UInt64.max)
    XCTAssertEqual(deadlineFromNow(seconds: -.infinity, clock: clock.clock), UInt64.max)
    XCTAssertEqual(deadlineFromNow(seconds: .nan, clock: clock.clock), UInt64.max)
    XCTAssertEqual(deadlineFromNow(seconds: 2e9, clock: clock.clock), UInt64.max)
    XCTAssertEqual(deadlineFromNow(seconds: -5.0, clock: clock.clock), 1_000_000_000)
    XCTAssertEqual(deadlineFromNow(seconds: 0.5, clock: clock.clock), 1_500_000_000)
  }

  // MARK: - Pre-tag additions (includeValues, live field selection, CFBoolean text, unknown reason)

  func testIncludeValuesDefaultsFalseAndOnlyQueriesStrictlyNotSecureWhenTrue() throws {
    let clock = FakeClock()
    let okField = FakeAXBackend.Node(
      id: "ok",
      attrs: [
        kAXRoleAttribute: .success("AXTextField" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success("hello world" as CFString),
      ]
    )
    let secRole = FakeAXBackend.Node(
      id: "secRole",
      attrs: [
        kAXRoleAttribute: .success("AXSecureTextField" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success("ROLE-PW" as CFString),
      ]
    )
    let unkFail = FakeAXBackend.Node(
      id: "unkFail",
      attrs: [
        kAXRoleAttribute: .success("AXTextField" as CFString),
        kAXSubroleAttribute: .readFailed(AXError.cannotComplete.rawValue),
        kAXValueAttribute: .success("FAIL-PW" as CFString),
      ]
    )
    let unkAmbig = FakeAXBackend.Node(
      id: "unkAmbig",
      attrs: [
        kAXRoleAttribute: .success("AXUnknown" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success("AMBIG-PW" as CFString),
      ]
    )
    let root = FakeAXBackend.Node(
      id: "root",
      attrs: [kAXRoleAttribute: .success("AXWindow" as CFString)],
      childNodes: [okField, secRole, unkFail, unkAmbig]
    )

    // Default includeValues: false -> zero kAXValueAttribute queries
    let bDefault = FakeAXBackend()
    let sDefault = try snapshotElementWithBackend(root, backend: bDefault, clock: clock.clock)
    XCTAssertTrue(bDefault.calls.filter { $0.kind == "attr:\(kAXValueAttribute)" }.isEmpty)
    XCTAssertTrue(sDefault.elements.allSatisfy { $0.valueState == nil && $0.value == nil && $0.secureState == nil })

    // includeValues: true with maxTextLength: 8 -> queries kAXValueAttribute ONLY on okField (and root AXWindow),
    // NEVER on secRole, unkFail, or unkAmbig!
    let bWithVals = FakeAXBackend()
    let sWithVals = try snapshotElementWithBackend(
      root,
      limits: AXReadLimits(maxDepth: nil, maxElements: 10, maxTextLength: 8, timeoutSeconds: 1.0, traversalOrder: .breadthFirst, includeValues: true),
      backend: bWithVals,
      clock: clock.clock
    )
    let queriedNodes = Set(bWithVals.calls.filter { $0.kind == "attr:\(kAXValueAttribute)" }.map(\.node))
    XCTAssertFalse(queriedNodes.contains("secRole"))
    XCTAssertFalse(queriedNodes.contains("unkFail"))
    XCTAssertFalse(queriedNodes.contains("unkAmbig"))
    XCTAssertTrue(queriedNodes.contains("ok"))

    XCTAssertEqual(sWithVals.elements[1].secureState, .notSecure)
    XCTAssertEqual(sWithVals.elements[1].valueState, .value("hello wo"))
    XCTAssertEqual(sWithVals.elements[1].value, "hello wo")
    XCTAssertEqual(sWithVals.elements[2].secureState, .secure)
    XCTAssertEqual(sWithVals.elements[2].roleState, .value("AXSecureTextField"))
    XCTAssertNil(sWithVals.elements[2].valueState)
    XCTAssertEqual(sWithVals.elements[3].secureState, .unknown)
    XCTAssertEqual(sWithVals.elements[3].secureUnknownReason, .readFailed)
    XCTAssertNil(sWithVals.elements[3].valueState)
    XCTAssertEqual(sWithVals.elements[4].secureState, .unknown)
    XCTAssertEqual(sWithVals.elements[4].secureUnknownReason, .ambiguousRoleOrSubrole)
    XCTAssertNil(sWithVals.elements[4].valueState)
  }

  func testReadElementLiveRespectsCallerFieldSelection() {
    let clock = FakeClock()
    let deadline = deadlineFromNow(seconds: 1.0, clock: clock.clock)
    let field = FakeAXBackend.Node(
      id: "f",
      attrs: [
        kAXRoleAttribute: .success("AXCheckBox" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success(kCFBooleanTrue),
        kAXFocusedAttribute: .success(kCFBooleanTrue),
        kAXSelectedAttribute: .success(kCFBooleanFalse),
      ]
    )

    let bValOnly = FakeAXBackend()
    let rValOnly = readElementLiveWithBackend(field, fields: [.value], deadlineNs: deadline, clock: clock.clock, backend: bValOnly)
    XCTAssertEqual(rValOnly.secure, .notSecure)
    XCTAssertEqual(rValOnly.valueState, .value("1"))
    XCTAssertNil(rValOnly.focusedState)
    XCTAssertNil(rValOnly.selectedState)
    XCTAssertEqual(
      bValOnly.calls.map(\.kind),
      ["attr:\(kAXRoleAttribute)", "attr:\(kAXSubroleAttribute)", "attr:\(kAXValueAttribute)"]
    )

    let bFocusOnly = FakeAXBackend()
    let rFocusOnly = readElementLiveWithBackend(field, fields: [.focused], deadlineNs: deadline, clock: clock.clock, backend: bFocusOnly)
    XCTAssertNil(rFocusOnly.valueState)
    XCTAssertEqual(rFocusOnly.focusedState, .value(true))
    XCTAssertNil(rFocusOnly.selectedState)
    XCTAssertEqual(
      bFocusOnly.calls.map(\.kind),
      ["attr:\(kAXRoleAttribute)", "attr:\(kAXSubroleAttribute)", "attr:\(kAXFocusedAttribute)"]
    )

    let bNone = FakeAXBackend()
    let rNone = readElementLiveWithBackend(field, fields: [], deadlineNs: deadline, clock: clock.clock, backend: bNone)
    XCTAssertEqual(rNone.secure, .notSecure)
    XCTAssertNil(rNone.valueState)
    XCTAssertNil(rNone.focusedState)
    XCTAssertNil(rNone.selectedState)
    XCTAssertEqual(bNone.calls.map(\.kind), ["attr:\(kAXRoleAttribute)", "attr:\(kAXSubroleAttribute)"])
  }

  func testCFBooleanDecodesAsOneAndZeroInTextReads() {
    XCTAssertEqual(text(kCFBooleanTrue), "1")
    XCTAssertEqual(text(kCFBooleanFalse), "0")

    let backend = FakeAXBackend()
    let clock = FakeClock()
    let deadline = deadlineFromNow(seconds: 1.0, clock: clock.clock)
    let cbTrue = FakeAXBackend.Node(
      id: "cbTrue",
      attrs: [
        kAXRoleAttribute: .success("AXCheckBox" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success(kCFBooleanTrue),
      ]
    )
    let cbFalse = FakeAXBackend.Node(
      id: "cbFalse",
      attrs: [
        kAXRoleAttribute: .success("AXCheckBox" as CFString),
        kAXSubroleAttribute: .attributeAbsent,
        kAXValueAttribute: .success(kCFBooleanFalse),
      ]
    )
    XCTAssertEqual(
      readElementLiveWithBackend(cbTrue, fields: [.value], deadlineNs: deadline, clock: clock.clock, backend: backend).valueState,
      .value("1")
    )
    XCTAssertEqual(
      readElementLiveWithBackend(cbFalse, fields: [.value], deadlineNs: deadline, clock: clock.clock, backend: backend).valueState,
      .value("0")
    )
  }

  func testClassifySecureDetailDistinguishesUnknownCauses() {
    let roleErr = classifySecureDetail(role: .readFailed(AXError.cannotComplete.rawValue), subrole: .attributeAbsent)
    XCTAssertEqual(roleErr, SecureClassification(state: .unknown, unknownReason: .readFailed))
    XCTAssertTrue(roleErr.isProtected)

    let subroleErr = classifySecureDetail(role: .value("AXTextField"), subrole: .readFailed(AXError.apiDisabled.rawValue))
    XCTAssertEqual(subroleErr, SecureClassification(state: .unknown, unknownReason: .readFailed))
    XCTAssertTrue(subroleErr.isProtected)

    let ambigAndErr = classifySecureDetail(role: .value("AXUnknown"), subrole: .readFailed(AXError.failure.rawValue))
    XCTAssertEqual(ambigAndErr, SecureClassification(state: .unknown, unknownReason: .readFailed))
    XCTAssertTrue(ambigAndErr.isProtected)

    for (r, s) in [
      (AXTextResult.attributeAbsent, AXTextResult.attributeAbsent),
      (.value("AXUnknown"), .attributeAbsent),
      (.value(""), .attributeAbsent),
      (.value("AXTextField"), .value("")),
    ] {
      let d = classifySecureDetail(role: r, subrole: s)
      XCTAssertEqual(d, SecureClassification(state: .unknown, unknownReason: .ambiguousRoleOrSubrole))
      XCTAssertTrue(d.isProtected)
    }

    XCTAssertEqual(
      classifySecureDetail(role: .readFailed(AXError.failure.rawValue), subrole: .value("AXSecureTextField")),
      SecureClassification(state: .secure, unknownReason: nil)
    )
    XCTAssertEqual(
      classifySecureDetail(role: .value("AXTextField"), subrole: .attributeAbsent),
      SecureClassification(state: .notSecure, unknownReason: nil)
    )
  }

  // MARK: - P2-2 regression: CFBoolean / NSNumber on role or subrole must fail closed

  func testNonStringRoleOrSubroleFailsClosedInLiveAndTraversal() throws {
    let clock = FakeClock()
    let deadline = deadlineFromNow(seconds: 1.0, clock: clock.clock)

    let cases: [(String, AXRawResult, AXRawResult)] = [
      ("boolTrueRole", .success(kCFBooleanTrue), .attributeAbsent),
      ("boolFalseRole", .success(kCFBooleanFalse), .attributeAbsent),
      ("boolTrueSubrole", .success("AXTextField" as CFString), .success(kCFBooleanTrue)),
      ("boolFalseSubrole", .success("AXTextField" as CFString), .success(kCFBooleanFalse)),
      ("numRole", .success(NSNumber(value: 123)), .attributeAbsent),
      ("numSubrole", .success("AXTextField" as CFString), .success(NSNumber(value: 0))),
    ]

    for (id, roleVal, subroleVal) in cases {
      let node = FakeAXBackend.Node(
        id: id,
        attrs: [
          kAXRoleAttribute: roleVal,
          kAXSubroleAttribute: subroleVal,
          kAXValueAttribute: .success("NEVER-LEAK" as CFString),
          kAXFocusedAttribute: .success(kCFBooleanTrue),
          kAXSelectedAttribute: .success(kCFBooleanTrue),
        ]
      )

      // Live read must return .unknown(.readFailed) and make ZERO value/focused/selected queries.
      let bLive = FakeAXBackend()
      let live = readElementLiveWithBackend(node, fields: .all, deadlineNs: deadline, clock: clock.clock, backend: bLive)
      XCTAssertEqual(live.secure, .unknown, "\(id) live secure")
      XCTAssertEqual(live.secureUnknownReason, .readFailed, "\(id) live reason")
      XCTAssertNil(live.valueState, "\(id) live valueState")
      XCTAssertNil(live.focusedState, "\(id) live focusedState")
      XCTAssertNil(live.selectedState, "\(id) live selectedState")
      XCTAssertEqual(
        bLive.calls.map(\.kind),
        ["attr:\(kAXRoleAttribute)", "attr:\(kAXSubroleAttribute)"],
        "\(id) must query only role and subrole"
      )

      // Traversal with includeValues: true must classify .unknown(.readFailed) and NEVER query value.
      let bTrav = FakeAXBackend()
      let root = FakeAXBackend.Node(
        id: "root",
        attrs: [kAXRoleAttribute: .success("AXWindow" as CFString)],
        childNodes: [node]
      )
      let snap = try snapshotElementWithBackend(
        root,
        limits: AXReadLimits(maxDepth: nil, maxElements: 10, maxTextLength: 64, timeoutSeconds: 1.0, traversalOrder: .breadthFirst, includeValues: true),
        backend: bTrav,
        clock: clock.clock
      )
      XCTAssertEqual(snap.elements[1].secureState, .unknown, "\(id) traversal secureState")
      XCTAssertEqual(snap.elements[1].secureUnknownReason, .readFailed, "\(id) traversal reason")
      XCTAssertNil(snap.elements[1].valueState, "\(id) traversal valueState")
      let valueQueries = bTrav.calls.filter { $0.node == id && $0.kind == "attr:\(kAXValueAttribute)" }
      XCTAssertTrue(valueQueries.isEmpty, "\(id) must never query kAXValueAttribute during traversal")
    }
  }

  // MARK: - Pre-tag addition: kAXMinimizedAttribute 3-state on AXAppWindowRecord

  func testListAppWindowsMinimizedStateAndTimeout() throws {
    let clock = FakeClock(startNs: 1_000_000_000)
    let backend = FakeAXBackend()

    let wTrue = FakeAXBackend.Node(id: "wTrue", attrs: [kAXMinimizedAttribute: .success(kCFBooleanTrue)])
    let wFalse = FakeAXBackend.Node(id: "wFalse", attrs: [kAXMinimizedAttribute: .success(kCFBooleanFalse)])
    let wAbsent = FakeAXBackend.Node(id: "wAbsent", attrs: [kAXMinimizedAttribute: .attributeAbsent])
    let wFailed = FakeAXBackend.Node(id: "wFailed", attrs: [kAXMinimizedAttribute: .readFailed(AXError.cannotComplete.rawValue)])
    let wBadStr = FakeAXBackend.Node(id: "wBadStr", attrs: [kAXMinimizedAttribute: .success("false" as CFString)])
    let wBadNum = FakeAXBackend.Node(id: "wBadNum", attrs: [kAXMinimizedAttribute: .success(NSNumber(value: 1))])

    let app = FakeAXBackend.Node(
      id: "app",
      attrs: [kAXWindowsAttribute: .success([wTrue, wFalse, wAbsent, wFailed, wBadStr, wBadNum] as AnyObject)]
    )
    let wins = try listAppWindowsWithBackend(appElement: app, pid: 42, backend: backend, clock: clock.clock)
    XCTAssertEqual(wins.count, 6)
    XCTAssertEqual(wins[0].minimizedState, .value(true))
    XCTAssertEqual(wins[0].minimized, true)
    XCTAssertEqual(wins[1].minimizedState, .value(false))
    XCTAssertEqual(wins[1].minimized, false)
    XCTAssertEqual(wins[2].minimizedState, .attributeAbsent)
    XCTAssertNil(wins[2].minimized)
    XCTAssertEqual(wins[3].minimizedState, .readFailed(AXError.cannotComplete.rawValue))
    XCTAssertNil(wins[3].minimized)
    XCTAssertEqual(wins[4].minimizedState, .readFailed(AXError.illegalArgument.rawValue))
    XCTAssertNil(wins[4].minimized)
    XCTAssertEqual(wins[5].minimizedState, .readFailed(AXError.illegalArgument.rawValue))
    XCTAssertNil(wins[5].minimized)

    // Timeout exhaustion right before kAXMinimizedAttribute must yield .readFailed(cannotComplete), never false.
    let slowClock = FakeClock(startNs: 5_000_000_000)
    let slowBackend = FakeAXBackend()
    var callCount = 0
    slowBackend.onBeforeCall = {
      callCount += 1
      // 1=windows, 2=pos, 3=size, 4=title -> exhaust right before call 5 (minimized)
      if callCount == 4 { slowClock.advance(ms: 200) }
    }
    let slowApp = FakeAXBackend.Node(id: "slowApp", attrs: [kAXWindowsAttribute: .success([wFalse] as AnyObject)])
    let slowWins = try listAppWindowsWithBackend(
      appElement: slowApp,
      pid: 42,
      limits: AXReadLimits(timeoutSeconds: 0.1),
      backend: slowBackend,
      clock: slowClock.clock
    )
    XCTAssertEqual(slowWins.count, 1)
    XCTAssertEqual(slowWins[0].minimizedState, .readFailed(AXError.cannotComplete.rawValue))
    XCTAssertNil(slowWins[0].minimized)
    XCTAssertTrue(
      slowBackend.calls.filter { $0.kind == "attr:\(kAXMinimizedAttribute)" }.isEmpty,
      "kAXMinimizedAttribute must not be issued after monotonic deadline is exhausted"
    )
  }

  // MARK: - (g) Static check: zero _AXUIElementGetWindow references in ax-read/

  func testMonioAXReadHasZeroPrivateWindowIDReferences() throws {
    let thisFile = URL(fileURLWithPath: #filePath)
    let axReadSource = thisFile
      .deletingLastPathComponent() // MonioAXReadTests
      .deletingLastPathComponent() // Tests
      .deletingLastPathComponent() // ax-read
      .appendingPathComponent("Sources/MonioAXRead/AXRead.swift")
    let contents = try String(contentsOf: axReadSource, encoding: .utf8)
    let needle = "_AXUIElement" + "GetWindow"
    XCTAssertFalse(contents.contains(needle), "ax-read/Sources/MonioAXRead must not reference \(needle)")
  }
}
