import AVFoundation
import CoreGraphics
import XCTest
@testable import MonioEditorRender
import MonioEditorCore

final class ZoomRenderTests: XCTestCase {
  override class func tearDown() { Fixture.cleanup(); super.tearDown() }

  private func project(_ rec: URL, _ ops: [EditOp] = [], render: RenderSettings = RenderSettings()) -> EditProject {
    EditProject(recordingId: rec.deletingPathExtension().lastPathComponent, recordingPath: rec.lastPathComponent, ops: ops, render: render)
  }

  @discardableResult
  private func run(_ rec: URL, _ ops: [EditOp] = [], render: RenderSettings = RenderSettings()) async throws -> URL {
    let out = Fixture.outURL()
    return try await Exporter.export(recFolder: rec, project: project(rec, ops, render: render), settings: ExportSettings(destination: out))
  }

  private func pointDiff(_ a: CGImage, _ b: CGImage, nx: Double, ny: Double, halfW: Double = 0.06, halfH: Double = 0.08) -> Double {
    let x = max(0, nx - halfW), y = max(0, ny - halfH)
    return colorDistance(meanColor(a, x: x, y: y, w: min(1 - x, 2 * halfW), h: min(1 - y, 2 * halfH)),
                         meanColor(b, x: x, y: y, w: min(1 - x, 2 * halfW), h: min(1 - y, 2 * halfH)))
  }

  /// A lossless frame from the same render plan as the export. Pixel-exact checks use it because two H.264 encodes of
  /// the same picture can differ by hundreds of pixels at the hard wrap edges of the test gradient.
  private func still(_ rec: URL, _ ops: [EditOp], render: RenderSettings, at t: Double) async throws -> CGImage {
    let plan = try await RenderPlan.build(recFolder: rec, project: project(rec, ops, render: render))
    return try await PreviewRenderer(plan: plan).image(atOutputTime: t)
  }

  func testZoomRegionMagnifiesAroundItsFocus() async throws {
    let rec = try Fixture.make(id: "zoom-\(UUID().uuidString.prefix(6))", seconds: 3, width: 320, height: 180)
    let t = 5.0 / 30.0  // exact frame 5: blue offset is small enough that the gradient does not wrap in the sampled range
    let base = try await frame(try await run(rec), at: t)
    // Short region [0, 0.2] so the hold (0.1...0.2 s) is reached before the frame gradient wraps.
    let zoomOut = try await run(rec, [.zoomRegion(ZoomRegion(start: 0, end: 0.2, scale: 3, cx: 0.25, cy: 0.25))])
    let zoomed = try await frame(zoomOut, at: t)
    // The focused source point (0.25, 0.25) sits at the centre of the zoomed frame.
    let zoomCentre = meanColor(zoomed, x: 0.45, y: 0.45, w: 0.1, h: 0.1)
    let focus = meanColor(base, x: 0.235, y: 0.235, w: 0.03, h: 0.03)
    XCTAssertLessThan(colorDistance(zoomCentre, focus), 35, "zoomed centre shows the focus \(zoomCentre) vs \(focus)")
    // The gradient is magnified: its blue spread over the same canvas span is about a third of the unzoomed spread.
    let zSpread = meanColor(zoomed, x: 0.7, y: 0.4, w: 0.05, h: 0.2).b - meanColor(zoomed, x: 0.1, y: 0.4, w: 0.05, h: 0.2).b
    let bSpread = meanColor(base, x: 0.7, y: 0.4, w: 0.05, h: 0.2).b - meanColor(base, x: 0.1, y: 0.4, w: 0.05, h: 0.2).b
    XCTAssertGreaterThan(bSpread, 100)
    XCTAssertLessThan(zSpread, bSpread * 0.55, "magnified blue spread \(zSpread) should be far below \(bSpread)")
    XCTAssertGreaterThan(zSpread, bSpread * 0.2)
  }

  func testZoomAnimatesOverAStaticSource() async throws {
    // One video frame only, cursor hidden: the only thing changing is the zoom camera.
    let rec = try Fixture.makeCursorRec(id: "zmanim-\(UUID().uuidString.prefix(6))", seconds: 2, lastVideoSec: 1.0 / 30.0)
    let region = ZoomRegion(start: 0.3, end: 1.8, scale: 3, cx: 0.5, cy: 0.5)
    let out = try await run(rec, [.cursor(CursorLook(visible: false)), .zoomRegion(region)])
    // Inside the move-in [0.3, 0.9]: two different scales.
    let a = try await frame(out, at: 0.55), b = try await frame(out, at: 0.75)
    XCTAssertGreaterThan(diffPixelCount(a, b, threshold: 40), 1000,
                         "frames inside the move-in differ although the source has one frame")
    XCTAssertGreaterThan(pointDiff(a, b, nx: 0.1, ny: 0.5, halfW: 0.05, halfH: 0.2), 20)
    // Inside the hold [0.9, 1.8] the camera is still, so consecutive frames match.
    let c = try await frame(out, at: 1.2), d = try await frame(out, at: 1.6)
    XCTAssertLessThan(diffPixelCount(c, d, threshold: 40), 50, "the camera holds still between 1.2 and 1.6 s")
    XCTAssertLessThan(colorDistance(meanColor(c, x: 0, y: 0, w: 1, h: 1), meanColor(d, x: 0, y: 0, w: 1, h: 1)), 10)
  }

  func testCursorSizeIsConstantWhileZoomed() async throws {
    let rec = try Fixture.makeCursorRec(id: "zsize-\(UUID().uuidString.prefix(6))", seconds: 2)
    let r = RenderSettings(width: 640, height: 360)
    let look = CursorLook(visible: true, style: "arrow", scale: 3)
    // At t = 1.0 the pointer is at (0.5, 0.5) and the zoom focus is the same point: only the camera scale changes.
    let region = ZoomRegion(start: 0, end: 2, scale: 3, cx: 0.5, cy: 0.5)
    let plain = try await still(rec, [.cursor(look), .cursor(CursorLook(visible: false))], render: r, at: 1.0)
    let plainShown = try await still(rec, [.cursor(look)], render: r, at: 1.0)
    let zoomShown = try await still(rec, [.cursor(look), .zoomRegion(region)], render: r, at: 1.0)
    let zoomHidden = try await still(rec, [.cursor(CursorLook(visible: false)), .zoomRegion(region)], render: r, at: 1.0)
    XCTAssertLessThan(colorDistance(meanColor(plain, x: 0, y: 0, w: 1, h: 1), meanColor(plainShown, x: 0, y: 0, w: 1, h: 1)), 5)
    let b1 = try XCTUnwrap(diffPixelBounds(plainShown, plain, threshold: 40))
    let b2 = try XCTUnwrap(diffPixelBounds(zoomShown, zoomHidden, threshold: 40))
    XCTAssertGreaterThan(b1.height, 12)
    XCTAssertEqual(b1.height, b2.height, accuracy: 3, "cursor height in output pixels does not depend on zoom")
    XCTAssertEqual(b1.width, b2.width, accuracy: 4, "cursor width in output pixels does not depend on zoom")
    let c1 = diffPixelCount(plainShown, plain, threshold: 40), c2 = diffPixelCount(zoomShown, zoomHidden, threshold: 40)
    let ratio = Double(c2) / Double(max(1, c1))
    XCTAssertGreaterThan(ratio, 0.7); XCTAssertLessThan(ratio, 1.4)
  }

  func testCursorStaysOnItsTargetWhileZoomed() async throws {
    let rec = try Fixture.makeCursorRec(id: "zfollow-\(UUID().uuidString.prefix(6))", seconds: 2)
    let r = RenderSettings(width: 640, height: 360)
    let look = CursorLook(visible: true, style: "arrow", scale: 3)
    // Zoom scale 2 focused at (0.4, 0.5). At t = 1.0 the pointer is at (0.5, 0.5): the visible viewport is
    // x 0.15...0.65, so the pointer appears at (0.5 - 0.15) * 2 = 0.7 across, centred vertically.
    let region = ZoomRegion(start: 0, end: 2, scale: 2, cx: 0.4, cy: 0.5)
    let shown = try await still(rec, [.cursor(look), .zoomRegion(region)], render: r, at: 1.0)
    let hidden = try await still(rec, [.cursor(CursorLook(visible: false)), .zoomRegion(region)], render: r, at: 1.0)
    XCTAssertGreaterThan(pointDiff(shown, hidden, nx: 0.7, ny: 0.5), 15, "cursor follows the zoom transform to the focus viewport")
    XCTAssertLessThan(pointDiff(shown, hidden, nx: 0.5, ny: 0.5), 10, "and is no longer at its unzoomed canvas position")
    // Pure check: the same point through FrameRenderer.canvasPoint.
    let renderer = FrameRenderer(source: CGSize(width: 320, height: 180), project: project(rec, [.zoomRegion(region)], render: r))
    let p = renderer.canvasPoint(nx: 0.5, ny: 0.5, sourceTime: 1.0)
    XCTAssertEqual(p.x / renderer.canvas.width, 0.7, accuracy: 0.01)
    XCTAssertEqual(p.y / renderer.canvas.height, 0.5, accuracy: 0.01)
  }

  func testRegionsShadowZoomPanKeyframes() async throws {
    let rec = try Fixture.make(id: "zshadow-\(UUID().uuidString.prefix(6))", seconds: 2, width: 320, height: 180)
    let region = ZoomRegion(start: 0, end: 2, scale: 2, cx: 0.5, cy: 0.5)
    let keyframes = ZoomKeyframe(time: 0, scale: 4, cx: 0.1, cy: 0.1)
    let both = try await frame(try await run(rec, [.zoomPan([keyframes]), .zoomRegion(region)]), at: 1.0)
    let regionOnly = try await frame(try await run(rec, [.zoomRegion(region)]), at: 1.0)
    let keyframesOnly = try await frame(try await run(rec, [.zoomPan([keyframes])]), at: 1.0)
    XCTAssertLessThan(colorDistance(meanColor(both, x: 0, y: 0, w: 1, h: 1), meanColor(regionOnly, x: 0, y: 0, w: 1, h: 1)), 10,
                      "when regions exist the zoomPan keyframes are ignored")
    XCTAssertGreaterThan(colorDistance(meanColor(both, x: 0, y: 0, w: 1, h: 1), meanColor(keyframesOnly, x: 0, y: 0, w: 1, h: 1)), 25,
                         "and must not match the keyframe camera")
  }

  func testOldProjectWithoutCursorOrZoomIsUnchanged() async throws {
    let rec = try Fixture.make(id: "zold-\(UUID().uuidString.prefix(6))", seconds: 6, width: 320, height: 180)
    let ops: [EditOp] = [.trim(inSec: 1, outSec: 5), .speed(start: 0, end: 6, factor: 2)]
    let out = try await run(rec, ops)
    let info = try await inspect(out)
    XCTAssertEqual(info.size, CGSize(width: 320, height: 180))
    XCTAssertEqual(info.duration, 2.0, accuracy: 0.05, "trim [1,5] at 2x lasts 2 s")
    let frames = try await videoFrameCount(out)
    XCTAssertEqual(frames, 120, "a 2x speed-up keeps every source frame, as before the refactor")

    // No videoComposition is built for a project with neither cursor nor zoom changes.
    let plan = try await RenderPlan.build(recFolder: rec, project: project(rec, ops))
    XCTAssertNil(plan.videoComposition)
    XCTAssertEqual(plan.frameRate, 30, accuracy: 0.5)
    XCTAssertEqual(plan.duration.seconds, 2.0, accuracy: 0.05)
  }
}
