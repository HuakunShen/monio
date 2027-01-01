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
    XCTAssertNil(pwLive.valueState)
    XCTAssertNil(pwLive.value)
    XCTAssertEqual(pwLive.focusedState, .value(true))
    XCTAssertEqual(pwLive.selectedState, .attributeAbsent)

    let unkLive = readElementLiveWithBackend(unk, deadlineNs: deadline, clock: clock.clock, backend: backend)
    XCTAssertEqual(unkLive.secure, .unknown)
    XCTAssertNil(unkLive.valueState)
    XCTAssertNil(unkLive.value)
    XCTAssertEqual(unkLive.focusedState, .readFailed(AXError.invalidUIElement.rawValue))
    XCTAssertEqual(unkLive.selectedState, .value(false))

    let valueQueries = backend.calls.filter { $0.kind == "attr:\(kAXValueAttribute)" }
    XCTAssertTrue(valueQueries.isEmpty, "kAXValueAttribute must never be queried on protected elements")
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
