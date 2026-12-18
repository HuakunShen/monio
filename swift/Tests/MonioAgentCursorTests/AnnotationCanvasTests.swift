import XCTest
@testable import MonioAgentCursor

/// A clock the test moves by hand. The canvas reads it through its injected `now` closure.
@MainActor
private final class TestClock {
  var date = Date(timeIntervalSince1970: 1_000)
}

@MainActor
final class AnnotationCanvasTests: XCTestCase {
  private let display = CGRect(x: 0, y: 0, width: 1440, height: 900)

  private func rect(
    _ id: String,
    session: String = "s1",
    layer: String = "l1",
    revision: UInt64 = 1,
    expiresAt: Date? = nil
  ) throws -> AnnotationItem {
    try AnnotationItem(
      id: id, sessionId: session, layerId: layer, revision: revision, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: 0.1, y: 0.1, width: 0.2, height: 0.2)),
      expiresAt: expiresAt)
  }

  private func freehand(_ count: Int) throws -> AnnotationItem {
    let points = (0..<count).map { AnnotationPoint(Double($0) / Double(max(count, 1)), 0.5) }
    return try AnnotationItem(
      id: "f", sessionId: "s1", layerId: "l1", revision: 1, kind: .freehand, geometry: .polyline(points))
  }

  // MARK: geometry, finiteness, negatives, limits

  func testRejectsNonFiniteCoordinates() {
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: .nan, y: 0, width: 0.1, height: 0.1)))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .nonFiniteValue)
      }
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .arrow,
      geometry: .segment(from: AnnotationPoint(0, 0), to: AnnotationPoint(.infinity, 0.5)))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .nonFiniteValue)
      }
  }

  func testRejectsNegativeExtentsAndCoordinates() {
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: 0.1, y: 0.1, width: -0.1, height: 0.1)))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .negativeValue)
      }
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .laser,
      geometry: .point(AnnotationPoint(-0.01, 0.5)))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .negativeValue)
      }
  }

  func testRejectsCoordinatesOutsideUnitSquare() {
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: 0.9, y: 0.1, width: 0.2, height: 0.1)))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .outOfUnitRange)
      }
  }

  func testGeometryMustMatchShapeKind() {
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .arrow,
      geometry: .rect(AnnotationRect(x: 0, y: 0, width: 0.1, height: 0.1)))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .geometryMismatch(.arrow))
      }
  }

  func testStyleValidation() {
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: 0, y: 0, width: 0.1, height: 0.1)),
      style: AnnotationStyle(colorHex: "red"))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .invalidColor("red"))
      }
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: 0, y: 0, width: 0.1, height: 0.1)),
      style: AnnotationStyle(strokePt: 0))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .invalidStrokeWidth)
      }
    XCTAssertThrowsError(try AnnotationItem(
      id: "a", sessionId: "s", layerId: "l", revision: 1, kind: .rectangle,
      geometry: .rect(AnnotationRect(x: 0, y: 0, width: 0.1, height: 0.1)),
      style: AnnotationStyle(opacity: 1.5))) {
        XCTAssertEqual($0 as? AnnotationValidationError, .invalidOpacity)
      }
  }

  func testEmptyIdentifiersAreRejected() {
    XCTAssertThrowsError(try rect("", session: "s1")) {
      XCTAssertEqual($0 as? AnnotationValidationError, .emptyIdentifier)
    }
  }

  func testFreehandAcceptsExactlyMaxPointsAndRejectsMorePoints() throws {
    XCTAssertEqual(try freehand(AnnotationSceneLimits.maxFreehandPoints).geometry.pointCount, 512)
    XCTAssertThrowsError(try freehand(AnnotationSceneLimits.maxFreehandPoints + 1)) {
      XCTAssertEqual($0 as? AnnotationValidationError,
                     .pointCount(actual: 513, minimum: 2, maximum: 512))
    }
    XCTAssertThrowsError(try freehand(1)) {
      XCTAssertEqual($0 as? AnnotationValidationError,
                     .pointCount(actual: 1, minimum: 2, maximum: 512))
    }
  }

  func testShapeCapIs64PerSessionNotPerCanvas() throws {
    let canvas = AnnotationCanvas(displayFrame: display)
    defer { canvas.tearDown() }
    for i in 0..<AnnotationSceneLimits.maxShapesPerSession {
      try canvas.upsert(rect("r\(i)"))
    }
    XCTAssertEqual(canvas.itemCount, 64)
    XCTAssertThrowsError(try canvas.upsert(rect("overflow"))) {
      XCTAssertEqual($0 as? AnnotationValidationError, .shapeLimitExceeded(limit: 64))
    }
    // Another session has its own budget.
    XCTAssertEqual(try canvas.upsert(rect("other", session: "s2")), .inserted)
    XCTAssertEqual(canvas.itemCount, 65)
  }

  // MARK: revisions

  func testOnlyStrictlyNewerRevisionsApply() throws {
    let canvas = AnnotationCanvas(displayFrame: display)
    defer { canvas.tearDown() }
    XCTAssertEqual(try canvas.upsert(rect("a", revision: 2)), .inserted)
    XCTAssertEqual(try canvas.upsert(rect("a", revision: 1)), .ignoredStale)
    XCTAssertEqual(try canvas.upsert(rect("a", revision: 2)), .ignoredStale)
    XCTAssertEqual(try canvas.upsert(rect("a", revision: 3)), .replaced)
    XCTAssertEqual(canvas.items(sessionId: "s1").first?.revision, 3)
    XCTAssertEqual(canvas.itemCount, 1)
  }

  func testLaserUpdatesAreRateLimitedToMaxHz() throws {
    let clock = TestClock()
    let canvas = AnnotationCanvas(displayFrame: display, now: { clock.date })
    defer { canvas.tearDown() }
    func laser(_ revision: UInt64) throws -> AnnotationItem {
      try AnnotationItem(id: "dot", sessionId: "s1", layerId: "l1", revision: revision, kind: .laser,
                         geometry: .point(AnnotationPoint(0.5, 0.5)))
    }
    XCTAssertEqual(try canvas.upsert(laser(1)), .inserted)
    clock.date.addTimeInterval(0.01)  // faster than 30 Hz
    XCTAssertThrowsError(try canvas.upsert(laser(2))) {
      XCTAssertEqual($0 as? AnnotationValidationError, .laserRateExceeded(maxHz: 30))
    }
    clock.date.addTimeInterval(0.04)  // past the 1/30 s interval
    XCTAssertEqual(try canvas.upsert(laser(2)), .replaced)
  }

  // MARK: TTL against revisions

  func testTTLFromAnOlderRevisionNeverRemovesANewerRevision() throws {
    let clock = TestClock()
    let canvas = AnnotationCanvas(displayFrame: display, now: { clock.date })
    defer { canvas.tearDown() }
    let old = try rect("a", revision: 1, expiresAt: clock.date.addingTimeInterval(0.05))
    try canvas.upsert(old)
    try canvas.upsert(try rect("a", revision: 2))  // no expiry: the update owns the mark now

    // The old revision's timer fires. It must find revision 2 and leave it alone.
    canvas.expire(AnnotationKey(old), ifRevision: 1)
    XCTAssertEqual(canvas.items(sessionId: "s1").map(\.revision), [2])
  }

  func testRealTTLTimerRemovesExpiredMarkAndReleasesPanel() throws {
    let clock = TestClock()
    let canvas = AnnotationCanvas(displayFrame: display, now: { clock.date })
    defer { canvas.tearDown() }
    try canvas.upsert(try rect("a", expiresAt: clock.date.addingTimeInterval(0.1)))
    XCTAssertTrue(canvas.hasPanel)
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.4))
    XCTAssertEqual(canvas.itemCount, 0)
    XCTAssertFalse(canvas.hasPanel)
  }

  func testRealTTLTimerLeavesUpdatedMarkInPlace() throws {
    let clock = TestClock()
    let canvas = AnnotationCanvas(displayFrame: display, now: { clock.date })
    defer { canvas.tearDown() }
    try canvas.upsert(try rect("a", revision: 1, expiresAt: clock.date.addingTimeInterval(0.1)))
    try canvas.upsert(try rect("a", revision: 2, expiresAt: clock.date.addingTimeInterval(10)))
    RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.4))
    XCTAssertEqual(canvas.items(sessionId: "s1").map(\.revision), [2])
  }

  // MARK: isolation and clearing

  func testClearIsolatesSessionsAndLayers() throws {
    let canvas = AnnotationCanvas(displayFrame: display)
    defer { canvas.tearDown() }
    try canvas.upsert(try rect("a", session: "s1", layer: "l1"))
    try canvas.upsert(try rect("b", session: "s1", layer: "l2"))
    try canvas.upsert(try rect("c", session: "s2", layer: "l1"))

    XCTAssertEqual(canvas.clear(sessionId: "s1", layerId: "l1"), 1)
    XCTAssertEqual(canvas.items(sessionId: "s1").map(\.id), ["b"])
    XCTAssertEqual(canvas.items(sessionId: "s2").map(\.id), ["c"])
    XCTAssertTrue(canvas.hasPanel, "panel stays while other marks remain")
    XCTAssertEqual(canvas.renderedShapeCount, 2)
  }

  func testEmptySceneReleasesPanel() throws {
    let canvas = AnnotationCanvas(displayFrame: display)
    defer { canvas.tearDown() }
    try canvas.upsert(try rect("a"))
    XCTAssertTrue(canvas.hasPanel)
    canvas.clear(sessionId: "s1", layerId: "l1")
    XCTAssertFalse(canvas.hasPanel)
    XCTAssertEqual(canvas.renderedShapeCount, 0)
  }

  func testThousandCreateClearCyclesLeaveNothingBehind() throws {
    let canvas = AnnotationCanvas(displayFrame: display)
    defer { canvas.tearDown() }
    for cycle in 0..<1000 {
      try canvas.upsert(try rect("cycle", revision: UInt64(cycle + 1)))
      canvas.clear(sessionId: "s1", layerId: "l1")
    }
    XCTAssertEqual(canvas.itemCount, 0)
    XCTAssertEqual(canvas.renderedShapeCount, 0)
    XCTAssertFalse(canvas.hasPanel)
  }

  // MARK: coordinates

  func testCocoaConversionFlipsAroundPrimaryHeight() {
    let global = CGRect(x: 10, y: 20, width: 100, height: 50)
    let cocoa = OverlayCoordinates.cocoaRect(fromGlobal: global, primaryHeight: 900)
    XCTAssertEqual(cocoa, CGRect(x: 10, y: 830, width: 100, height: 50))
    XCTAssertEqual(OverlayCoordinates.globalRect(fromCocoa: cocoa, primaryHeight: 900), global)
  }

  func testNormalizedRectRoundTripsOnADisplayOffsetFromOrigin() {
    let display = CGRect(x: 1440, y: 0, width: 1920, height: 1080)
    let normalized = CGRect(x: 0.25, y: 0.5, width: 0.5, height: 0.25)
    let global = OverlayCoordinates.globalRect(fromNormalized: normalized, in: display)
    XCTAssertEqual(global, CGRect(x: 1440 + 480, y: 540, width: 960, height: 270))
    XCTAssertEqual(OverlayCoordinates.normalizedRect(global, in: display), normalized)
  }

  func testInteractiveBrushModeTogglesMouseCaptureAndRestoresClickThrough() {
    let canvas = AnnotationCanvas(displayFrame: display)
    defer { canvas.tearDown() }

    XCTAssertFalse(canvas.isBrushModeEnabled)
    XCTAssertTrue(canvas.ignoresMouseEvents)

    canvas.setBrushMode(true, sessionId: "brush-test", layerId: "brush", ttlSeconds: nil)
    XCTAssertTrue(canvas.isBrushModeEnabled)
    XCTAssertFalse(canvas.ignoresMouseEvents)
    XCTAssertTrue(canvas.hasPanel)

    canvas.handleBrushDrag(normalizedPoint: CGPoint(x: 0.1, y: 0.1), phase: .began)
    canvas.handleBrushDrag(normalizedPoint: CGPoint(x: 0.2, y: 0.2), phase: .changed)
    canvas.handleBrushDrag(normalizedPoint: CGPoint(x: 0.3, y: 0.3), phase: .ended)

    let items = canvas.items(sessionId: "brush-test", layerId: "brush")
    XCTAssertEqual(items.count, 1)
    XCTAssertEqual(items[0].kind, .freehand)
    XCTAssertGreaterThanOrEqual(items[0].geometry.pointCount, 3)

    canvas.setBrushMode(false)
    XCTAssertFalse(canvas.isBrushModeEnabled)
    XCTAssertTrue(canvas.ignoresMouseEvents, "exiting brush mode must restore click-through")
    XCTAssertEqual(canvas.itemCount, 1, "drawn marks stay visible after exiting brush mode")
  }
}

private extension AnnotationGeometry {
  var pointCount: Int {
    if case .polyline(let points) = self { return points.count }
    return 0
  }
}
