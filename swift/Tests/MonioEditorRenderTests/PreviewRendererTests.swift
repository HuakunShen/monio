import CoreGraphics
import XCTest
@testable import MonioEditorRender
import MonioEditorCore

final class PreviewRendererTests: XCTestCase {
  override class func tearDown() { Fixture.cleanup(); super.tearDown() }

  private func project(_ rec: URL, _ ops: [EditOp] = [], render: RenderSettings = RenderSettings()) -> EditProject {
    EditProject(recordingId: rec.deletingPathExtension().lastPathComponent, recordingPath: rec.lastPathComponent, ops: ops, render: render)
  }

  private func pointDiff(_ a: CGImage, _ b: CGImage, nx: Double, ny: Double, halfW: Double = 0.06, halfH: Double = 0.08) -> Double {
    let x = max(0, nx - halfW), y = max(0, ny - halfH)
    return colorDistance(meanColor(a, x: x, y: y, w: min(1 - x, 2 * halfW), h: min(1 - y, 2 * halfH)),
                         meanColor(b, x: x, y: y, w: min(1 - x, 2 * halfW), h: min(1 - y, 2 * halfH)))
  }

  func testPreviewFrameMatchesTheExportedFrame() async throws {
    let rec = try Fixture.makeCursorRec(id: "prev-\(UUID().uuidString.prefix(6))", seconds: 2)
    let ops: [EditOp] = [.cursor(CursorLook(visible: true, style: "arrow", scale: 3)),
                         .zoomRegion(ZoomRegion(start: 0, end: 2, scale: 2, cx: 0.4, cy: 0.5))]
    let project = project(rec, ops, render: RenderSettings(width: 640, height: 360))
    let plan = try await RenderPlan.build(recFolder: rec, project: project)
    XCTAssertNotNil(plan.videoComposition)
    let preview = PreviewRenderer(plan: plan, maxDimension: 1280)
    let out = Fixture.outURL()
    try await Exporter.export(recFolder: rec, project: project, settings: ExportSettings(destination: out))
    for t in [0.3, 0.8, 1.5] {
      let p = try await preview.image(atOutputTime: t)
      let e = try await frame(out, at: t)
      XCTAssertEqual(p.width, e.width); XCTAssertEqual(p.height, e.height)
      let d = colorDistance(meanColor(p, x: 0, y: 0, w: 1, h: 1), meanColor(e, x: 0, y: 0, w: 1, h: 1))
      XCTAssertLessThan(d, 25, "preview frame at \(t) differs from the export by \(d)")
    }
  }

  func testPreviewShowsTheCursorMovingOverAStaticSource() async throws {
    let rec = try Fixture.makeCursorRec(id: "prevcurs-\(UUID().uuidString.prefix(6))", seconds: 2, lastVideoSec: 1.0 / 30.0)
    let project = project(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 3))])
    let plan = try await RenderPlan.build(recFolder: rec, project: project)
    let preview = PreviewRenderer(plan: plan, maxDimension: 1280)
    let a = try await preview.image(atOutputTime: 0.5)
    let b = try await preview.image(atOutputTime: 1.5)
    let p1 = Fixture.cursorPoint(at: 0.5, seconds: 2)  // x = 0.35
    let p2 = Fixture.cursorPoint(at: 1.5, seconds: 2)  // x = 0.65
    XCTAssertGreaterThan(pointDiff(a, b, nx: p1.x, ny: p1.y), 15, "cursor at 0.5 s")
    XCTAssertGreaterThan(pointDiff(a, b, nx: p2.x, ny: p2.y), 15, "cursor at 1.5 s")
    XCTAssertLessThan(pointDiff(a, b, nx: 0.85, ny: 0.15), 8, "background is the held static frame")
  }

  func testPreviewOfAnOldProjectWorksWithoutAVideoComposition() async throws {
    let rec = try Fixture.make(id: "prevold-\(UUID().uuidString.prefix(6))", seconds: 2, width: 320, height: 180)
    let plan = try await RenderPlan.build(recFolder: rec, project: project(rec))
    XCTAssertNil(plan.videoComposition, "an old project with no visual edits uses no video composition")
    let preview = PreviewRenderer(plan: plan)
    let img = try await preview.image(atOutputTime: 0.5)
    XCTAssertEqual(img.width, 320); XCTAssertEqual(img.height, 180)
    let raw = try await frame(rec.appendingPathComponent("video.mp4"), at: 0.5)
    XCTAssertLessThan(colorDistance(meanColor(img, x: 0, y: 0, w: 1, h: 1), meanColor(raw, x: 0, y: 0, w: 1, h: 1)), 15)
  }

  func testPreviewClampsTimesOutsideTheDuration() async throws {
    let rec = try Fixture.makeCursorRec(id: "prevclamp-\(UUID().uuidString.prefix(6))", seconds: 1)
    let project = project(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 3))])
    let plan = try await RenderPlan.build(recFolder: rec, project: project)
    let preview = PreviewRenderer(plan: plan)
    XCTAssertEqual(preview.durationSec, 1.0, accuracy: 0.1)
    let first = try await preview.image(atOutputTime: 0)
    let before = try await preview.image(atOutputTime: -5)
    XCTAssertLessThan(colorDistance(meanColor(first, x: 0, y: 0, w: 1, h: 1), meanColor(before, x: 0, y: 0, w: 1, h: 1)), 8,
                      "negative time clamps to the first frame")
    let last = try await preview.image(atOutputTime: preview.durationSec)
    let after = try await preview.image(atOutputTime: 999)
    XCTAssertLessThan(colorDistance(meanColor(last, x: 0, y: 0, w: 1, h: 1), meanColor(after, x: 0, y: 0, w: 1, h: 1)), 8,
                      "times past the end clamp to the last frame")
  }
}
