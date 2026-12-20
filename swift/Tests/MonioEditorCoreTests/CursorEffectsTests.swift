import XCTest
@testable import MonioEditorCore
import MonioRecordManifest

/// A jittery move to the right, a click, then a jump to the bottom right.
private func jitterPath() throws -> PointerPath {
  let samples = (0...480).map { i -> PointerSample in
    let t = Double(i) / 120
    let jitter = i % 2 == 0 ? 0.01 : -0.01
    let x = t < 2 ? 0.1 + 0.2 * t + jitter : 0.9, y = t < 2 ? 0.3 + jitter : 0.8
    return PointerSample(tNs: String(Int64((t * 1e9).rounded())), x: x, y: y, event: .move, visible: true)
  }
  return try PointerPath(sidecar: PointerTrackSidecar(
    coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, samples: samples,
    clicks: [PointerClick(tNs: "1000000000", x: 0.3, y: 0.31, button: "left")]))
}

final class CursorEffectsTests: XCTestCase {
  func testSmoothingRemovesJitterAndIsExactAtClicks() throws {
    let path = try jitterPath()
    let smooth = SmoothedPointerPath(path: path, smoothing: 0.5)
    func wobble(_ state: (Double) -> PointerState?) -> Double {
      (60..<72).map { abs(state(Double($0 + 1) / 120 + 0.4)!.y - state(Double($0) / 120 + 0.4)!.y) }.reduce(0, +)
    }
    XCTAssertLessThan(wobble(smooth.state(at:)), wobble(path.state(at:)) / 5)
    let click = try XCTUnwrap(smooth.state(at: 1.0))
    XCTAssertEqual(click.x, 0.3, accuracy: 1e-12)
    XCTAssertEqual(click.y, 0.31, accuracy: 1e-12)
    // No snap around the click.
    XCTAssertEqual(smooth.state(at: 1.0 - 1.0 / 240)!.x, 0.3, accuracy: 0.01)
    // The jump is eased rather than instant.
    let mid = smooth.state(at: 2.0)!
    XCTAssertGreaterThan(mid.x, 0.55)
    XCTAssertLessThan(mid.x, 0.85)
  }

  func testSmoothingIsDeterministicInAnyOrderAndOffIsThePathItself() throws {
    let path = try jitterPath()
    let a = SmoothedPointerPath(path: path, smoothing: 0.8), b = SmoothedPointerPath(path: path, smoothing: 0.8)
    let times = (0..<200).map { Double($0) * 0.0213 }
    XCTAssertEqual(times.map { a.state(at: $0) }, times.reversed().map { b.state(at: $0) }.reversed())
    let off = SmoothedPointerPath(path: path, smoothing: 0)
    XCTAssertEqual(times.map { off.state(at: $0) }, times.map { path.state(at: $0) })
  }

  func testFollowingCameraKeepsThePointerInTheViewportWithoutJumps() {
    // A sweep across the whole frame, slow enough to follow.
    let cursor: ZoomCamera.Cursor = { t in (min(max((t - 1) / 4, 0), 1), 0.5) }
    let region = ZoomRegion(start: 0.5, end: 6, scale: 2.5, cx: 0.1, cy: 0.5, follow: true)
    let camera = ZoomCamera(regions: [region], cursor: cursor)
    var last = camera.state(at: 0)
    for i in 1...420 {
      let t = Double(i) / 60
      let z = camera.state(at: t)
      let half = 0.5 / z.scale
      XCTAssertLessThanOrEqual(abs(cursor(t)!.x - min(max(z.cx, half), 1 - half)), half + 1e-9, "t=\(t)")
      if z.scale > 1.2 {
        XCTAssertGreaterThanOrEqual(z.cx, half - 1e-9)
        XCTAssertLessThanOrEqual(z.cx, 1 - half + 1e-9)
        XCTAssertLessThan(abs(z.cx - min(max(last.cx, half), 1 - half)), 0.02, "no jump at t=\(t)")
      }
      XCTAssertEqual(camera.state(at: t), z)
      last = z
    }
    XCTAssertGreaterThan(camera.state(at: 5.5).cx, 0.75, "the camera panned right")
  }

  func testSmallMovementsInsideTheDeadZoneDoNotPan() {
    let camera = ZoomCamera(
      regions: [ZoomRegion(start: 0, end: 4, scale: 2, cx: 0.5, cy: 0.5, follow: true)],
      cursor: { t in (0.5 + 0.05 * sin(t * 9), 0.5) })
    for i in 30...200 { XCTAssertEqual(camera.state(at: Double(i) / 60).cx, 0.5, accuracy: 1e-9) }
  }

  func testWithoutFollowTheCameraMatchesTheRegions() {
    let regions = [ZoomRegion(start: 1, end: 3, scale: 2, cx: 0.2, cy: 0.3), ZoomRegion(start: 3.2, end: 5, scale: 3, cx: 0.8, cy: 0.6)]
    let camera = ZoomCamera(regions: regions, cursor: { _ in (0.9, 0.9) })
    for i in 0...420 {
      let t = Double(i) / 60
      XCTAssertEqual(camera.state(at: t), ZoomRegions.state(at: t, regions: regions))
    }
  }

  func testNewFieldsAreAdditiveAndValidated() throws {
    let old = #"{"schema":"monio.edit","version":1,"recordingId":"rec1","recordingPath":"rec1.rec","ops":[{"kind":"cursor","scale":2},{"kind":"zoomRegion","id":"a","start":1,"end":2,"scale":2,"cx":0.5,"cy":0.5}]}"#
    let p = try EditProjectCodec.decode(Data(old.utf8))
    XCTAssertEqual(p.cursorLook, CursorLook(scale: 2))
    XCTAssertFalse(p.cursorLook!.clickEffect)
    XCTAssertEqual(p.cursorLook!.smoothing, 0)
    XCTAssertFalse(p.zoomRegions[0].follow)
    var on = p
    on.ops = [.cursor(CursorLook(clickEffect: true, smoothing: 0.4)),
              .zoomRegion(ZoomRegion(id: "a", start: 1, end: 2, scale: 2, cx: 0.5, cy: 0.5, follow: true))]
    XCTAssertEqual(try EditProjectCodec.decode(EditProjectCodec.encode(on)), on)
    XCTAssertEqual(EditOp.cursor(CursorLook(smoothing: 1.5)).problems().map(\.code), ["badCursorSmoothing"])
  }

  func testGeneratedZoomsFollowAndPolishTheCursorInOneStep() throws {
    let regions = AutoZoom.regions(clicks: [PointerClickPoint(t: 2, x: 0.2, y: 0.2)], duration: 10)
    XCTAssertEqual(regions.map(\.follow), [true])
    var session = EditSession(project: project([
      .zoomRegion(ZoomRegion(start: 2, end: 3, scale: 2, cx: 0.5, cy: 0.5, source: "auto")),
      .cursor(CursorLook(style: "dot", smoothing: 0.2)),
    ]))
    try session.apply(AutoZoom.replaceAutoCommands(in: session.project, with: regions, polishCursor: true))
    XCTAssertEqual(session.project.cursorLook, CursorLook(style: "dot", clickEffect: true, smoothing: 0.2))
    XCTAssertEqual(session.project.zoomRegions, regions)
    XCTAssertEqual(session.project.ops.count, 2)
    session.undo()
    XCTAssertEqual(session.project.cursorLook, CursorLook(style: "dot", smoothing: 0.2))
  }
}
