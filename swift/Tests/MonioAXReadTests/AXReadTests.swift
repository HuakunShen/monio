import ApplicationServices
import CoreGraphics
import Foundation
import MonioAXRead
import XCTest

final class AXReadTests: XCTestCase {
  func testPrivateGetWindowDisabledByDefaultInMonioAXRead() {
    XCTAssertFalse(privateGetWindowEnabled)
    XCTAssertNil(defaultWindowIDLookup)
  }

  func testClassifySecureReturnsSecureWhenRoleOrSubroleIsSecureTextField() {
    XCTAssertEqual(
      classifySecure(role: .value("AXTextField"), subrole: .value("AXSecureTextField")),
      .secure
    )
    XCTAssertEqual(
      classifySecure(role: .value("AXSecureTextField"), subrole: .missing),
      .secure
    )
    XCTAssertEqual(
      classifySecure(role: .error(AXError.cannotComplete.rawValue), subrole: .value("AXSecureTextField")),
      .secure
    )
    XCTAssertEqual(
      classifySecure(role: .value("AXSecureTextField"), subrole: .error(AXError.apiDisabled.rawValue)),
      .secure
    )
    XCTAssertTrue(SecureState.secure.isProtected)
  }

  func testClassifySecureFailsClosedToUnknownOnAXErrorOrUnknownRole() {
    let errors: [AXError] = [.apiDisabled, .cannotComplete, .invalidUIElement, .failure, .notImplemented]
    for err in errors {
      let r = classifySecure(role: .value("AXTextField"), subrole: .error(err.rawValue))
      XCTAssertEqual(r, .unknown, "subrole error \(err.rawValue) must fail closed to .unknown")
      XCTAssertTrue(r.isProtected, "unknown must protect value/url")

      let r2 = classifySecure(role: .error(err.rawValue), subrole: .missing)
      XCTAssertEqual(r2, .unknown, "role error \(err.rawValue) must fail closed to .unknown")
      XCTAssertTrue(r2.isProtected)
    }
    XCTAssertEqual(classifySecure(role: .missing, subrole: .missing), .unknown)
    XCTAssertEqual(classifySecure(role: .value("AXUnknown"), subrole: .missing), .unknown)
    XCTAssertEqual(classifySecure(role: .value(""), subrole: .missing), .unknown)
    XCTAssertEqual(classifySecure(role: .value("AXTextField"), subrole: .value("")), .unknown)
    XCTAssertTrue(SecureState.unknown.isProtected)
  }

  func testClassifySecureReturnsNotSecureOnlyWhenConfirmed() {
    XCTAssertEqual(
      classifySecure(role: .value("AXTextField"), subrole: .missing),
      .notSecure
    )
    XCTAssertEqual(
      classifySecure(role: .value("AXTextField"), subrole: .value("AXSearchField")),
      .notSecure
    )
    XCTAssertEqual(
      classifySecure(role: .value("AXStaticText"), subrole: .missing),
      .notSecure
    )
    XCTAssertEqual(
      classifySecure(role: .value("AXButton"), subrole: .value("AXCloseButton")),
      .notSecure
    )
    XCTAssertFalse(SecureState.notSecure.isProtected)
  }

  func testSecureStateRawValuesMatchWireContract() {
    XCTAssertEqual(SecureState.secure.rawValue, "secure")
    XCTAssertEqual(SecureState.notSecure.rawValue, "notSecure")
    XCTAssertEqual(SecureState.unknown.rawValue, "unknown")
  }

  func testVerifyProcessIdentityChecksStartTimeAndRejectsMismatchOrUnreadable() {
    let selfPid = ProcessInfo.processInfo.processIdentifier
    let liveStart = processStartTime(pid: selfPid)
    XCTAssertNotNil(liveStart)
    XCTAssertEqual(try? verifyProcessIdentity(pid: selfPid, expectedStartTime: liveStart!), liveStart)

    // Invalid PID
    XCTAssertThrowsError(try verifyProcessIdentity(pid: 0, expectedStartTime: "1.000000")) { err in
      XCTAssertEqual(err as? AXReadError, .invalidPID(0))
    }
    // Unreadable start time
    XCTAssertThrowsError(
      try verifyProcessIdentity(pid: 42, expectedStartTime: "1.000000", startTimeProvider: { _ in nil })
    ) { err in
      XCTAssertEqual(err as? AXReadError, .processStartTimeUnavailable(42))
    }
    // Empty expected start time
    XCTAssertThrowsError(
      try verifyProcessIdentity(pid: 42, expectedStartTime: "  ", startTimeProvider: { _ in "1.000000" })
    ) { err in
      XCTAssertEqual(err as? AXReadError, .processStartTimeUnavailable(42))
    }
    // Mismatch (PID reuse)
    XCTAssertThrowsError(
      try verifyProcessIdentity(pid: 42, expectedStartTime: "1.000000", startTimeProvider: { _ in "2.000000" })
    ) { err in
      XCTAssertEqual(err as? AXReadError, .processIdentityMismatch(pid: 42, expected: "1.000000", actual: "2.000000"))
    }
  }

  func testSelectUniqueWindowRejectsAmbiguousSameSizeAndSupportsMatchedElement() throws {
    struct FakeWin: Equatable {
      let name: String
      let wid: CGWindowID?
      let frame: [Double]
    }
    let bounds = CGRect(x: 100, y: 100, width: 400, height: 300)
    let w1 = FakeWin(name: "first", wid: 10, frame: [100, 100, 400, 300])
    let w2 = FakeWin(name: "second", wid: 11, frame: [100, 100, 400, 300])
    let w3 = FakeWin(name: "other", wid: 12, frame: [500, 100, 400, 300])

    // Unique frame match succeeds without private window-ID API.
    let unique = try selectUniqueWindow([w1, w3], bounds: bounds, frameOf: \.frame)
    XCTAssertEqual(unique, w1)

    // Ambiguous same-size match MUST throw (never pick `.first`).
    XCTAssertThrowsError(try selectUniqueWindow([w1, w2, w3], bounds: bounds, frameOf: \.frame)) { err in
      XCTAssertEqual(err as? AXReadError, .ambiguousWindowMatch(count: 2))
    }

    // Caller-supplied matchedWindow bypasses ambiguity when private API is disabled.
    let supplied = try selectUniqueWindow([w1, w2], bounds: bounds, matchedWindow: w2, frameOf: \.frame)
    XCTAssertEqual(supplied, w2)

    // Injected windowIDLookup disambiguates same-size windows.
    let byID = try selectUniqueWindow(
      [w1, w2],
      windowID: 11,
      bounds: bounds,
      windowIDLookup: { $0.wid },
      frameOf: \.frame
    )
    XCTAssertEqual(byID, w2)

    // Missing match throws .windowNotFound.
    XCTAssertThrowsError(
      try selectUniqueWindow([w3], bounds: bounds, frameOf: \.frame)
    ) { err in
      XCTAssertEqual(err as? AXReadError, .windowNotFound)
    }
  }

  func testSnapshotWindowRejectsProcessIdentityMismatchBeforeReadingAX() {
    XCTAssertThrowsError(
      try snapshotWindow(
        pid: 42,
        expectedStartTime: "100.000001",
        bounds: CGRect(x: 0, y: 0, width: 100, height: 100),
        startTimeProvider: { _ in "200.000002" }
      )
    ) { err in
      XCTAssertEqual(
        err as? AXReadError,
        .processIdentityMismatch(pid: 42, expected: "100.000001", actual: "200.000002")
      )
    }
  }

  func testConfigurableTextCapAndLimits() {
    let long = String(repeating: "a", count: 1200) as CFString
    XCTAssertEqual(text(long)?.count, maxText)
    XCTAssertEqual(text(long, maxLength: 16)?.count, 16)
    XCTAssertEqual(text(long, maxLength: 1000)?.count, 1000)
    XCTAssertNil(text(long, maxLength: 0))

    let lim = AXReadLimits(maxDepth: 99, maxElements: 0, maxTextLength: 0, timeoutSeconds: 0.0)
    XCTAssertEqual(lim.maxDepth, 64)
    XCTAssertEqual(lim.maxElements, 1)
    XCTAssertEqual(lim.maxTextLength, 1)
    XCTAssertEqual(lim.timeoutSeconds, 0.05)

    let custom = AXReadLimits(maxDepth: 8, maxElements: 42, maxTextLength: 2048, timeoutSeconds: 5.0)
    XCTAssertEqual(custom.maxDepth, 8)
    XCTAssertEqual(custom.maxElements, 42)
    XCTAssertEqual(custom.maxTextLength, 2048)
    XCTAssertEqual(custom.timeoutSeconds, 5.0)
  }

  func testElementRecordDictionaryRedactsProtectedElementsAndPreservesRetainedHandle() {
    let selfEl = AXUIElementCreateApplication(ProcessInfo.processInfo.processIdentifier)
    let protectedRec = AXElementRecord(
      element: selfEl,
      depth: 1,
      index: 2,
      role: "AXTextField",
      subrole: "AXSecureTextField",
      label: "Password",
      value: "SHOULD-NOT-APPEAR",
      frame: [1, 2, 3, 4],
      actions: ["AXConfirm"],
      secure: .secure,
      settable: true,
      focused: true,
      selected: false,
      url: "https://secret.example/pw"
    )
    let pDict = protectedRec.toDictionary()
    XCTAssertEqual(pDict["secure"] as? Bool, true)
    XCTAssertEqual(pDict["secureState"] as? String, "secure")
    XCTAssertNil(pDict["value"])
    XCTAssertNil(pDict["settable"])
    XCTAssertNil(pDict["url"])
    XCTAssertEqual(pDict["subrole"] as? String, "AXSecureTextField")
    XCTAssertEqual(pDict["actions"] as? [String], ["AXConfirm"])
    XCTAssertEqual(pDict["focused"] as? Bool, true)
    XCTAssertEqual(pDict["selected"] as? Bool, false)
    XCTAssertTrue(CFEqual(protectedRec.element, selfEl))

    let unknownRec = AXElementRecord(
      element: selfEl,
      depth: 1,
      index: 3,
      role: "AXTextField",
      subrole: nil,
      label: "Unknown",
      value: "NEVER",
      frame: [1, 2, 3, 4],
      actions: [],
      secure: .unknown,
      settable: true,
      focused: false,
      selected: false,
      url: "https://unknown.example"
    )
    let uDict = unknownRec.toDictionary()
    XCTAssertEqual(uDict["secure"] as? Bool, true)
    XCTAssertEqual(uDict["secureState"] as? String, "unknown")
    XCTAssertNil(uDict["value"])
    XCTAssertNil(uDict["settable"])
    XCTAssertNil(uDict["url"])

    let okRec = AXElementRecord(
      element: selfEl,
      depth: 1,
      index: 4,
      role: "AXLink",
      subrole: "AXTextLink",
      label: "Docs",
      value: "Open",
      frame: [1, 2, 3, 4],
      actions: ["AXPress", "AXShowMenu"],
      secure: .notSecure,
      settable: false,
      focused: false,
      selected: true,
      url: "https://example.com/docs"
    )
    let oDict = okRec.toDictionary()
    XCTAssertEqual(oDict["secure"] as? Bool, false)
    XCTAssertEqual(oDict["secureState"] as? String, "notSecure")
    XCTAssertEqual(oDict["value"] as? String, "Open")
    XCTAssertEqual(oDict["settable"] as? Bool, false)
    XCTAssertEqual(oDict["url"] as? String, "https://example.com/docs")
    XCTAssertEqual(oDict["actions"] as? [String], ["AXPress", "AXShowMenu"])
    XCTAssertEqual(oDict["selected"] as? Bool, true)
  }
}
