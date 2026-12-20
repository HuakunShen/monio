import CoreGraphics
import XCTest
@testable import MonioEditorRender
@testable import MonioEditorCore
import MonioRecordManifest

/// All frames are lossless PreviewRenderer frames.
final class CursorEffectsRenderTests: XCTestCase {
  override class func tearDown() { Fixture.cleanup(); super.tearDown() }

  private let big = RenderSettings(width: 640, height: 360)

  private func take(_ name: String, seconds: Double = 3, clicks: [(t: Double, x: Double, y: Double)] = []) throws -> URL {
    try Fixture.makeCursorRec(id: "\(name)-\(UUID().uuidString.prefix(6))", seconds: seconds, clicks: clicks)
  }

  private func still(_ rec: URL, _ ops: [EditOp], at t: Double) async throws -> CGImage {
    let id = try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json"))).recordingId
    let project = EditProject(recordingId: id, recordingPath: rec.lastPathComponent, ops: ops, render: big)
    return try await PreviewRenderer(plan: RenderPlan.build(recFolder: rec, project: project)).image(atOutputTime: t)
  }

  func testClickRingAppearsAtTheClickExpandsAndEnds() async throws {
    let rec = try take("ring", clicks: [(1.0, 0.5, 0.5)])
    let off: [EditOp] = [.cursor(CursorLook(visible: false))]
    let on: [EditOp] = [.cursor(CursorLook(visible: false, scale: 3, clickEffect: true))]
    func ring(_ t: Double) async throws -> CGRect? {
      diffPixelBounds(try await still(rec, on, at: t), try await still(rec, off, at: t))
    }
    let before = try await ring(0.9), after = try await ring(1.6)
    XCTAssertNil(before)
    XCTAssertNil(after)
    let early = try await ring(1.05), late = try await ring(1.3)
    let a = try XCTUnwrap(early), b = try XCTUnwrap(late)
    XCTAssertGreaterThan(b.width, a.width * 1.3)
    XCTAssertEqual(a.midX, 320, accuracy: 2)
    XCTAssertEqual(a.midY, 180, accuracy: 2)
  }

  func testClickRingKeepsItsSizeUnderZoomAndSitsUnderTheCursor() async throws {
    let rec = try take("ringzoom", clicks: [(1.5, 0.5, 0.5)])
    let zoom = EditOp.zoomRegion(ZoomRegion(start: 0, end: 3, scale: 2.5, cx: 0.5, cy: 0.5))
    func width(_ ops: [EditOp]) async throws -> CGFloat {
      let a = try await still(rec, ops + [.cursor(CursorLook(visible: false, scale: 3, clickEffect: true))], at: 1.65)
      let b = try await still(rec, ops + [.cursor(CursorLook(visible: false))], at: 1.65)
      return try XCTUnwrap(diffPixelBounds(a, b)).width
    }
    let plain = try await width([]), zoomed = try await width([zoom])
    XCTAssertEqual(zoomed, plain, accuracy: 2)
    // With the cursor shown, the pixels it paints opaquely are the same with and without the ring.
    let withRing = try await still(rec, [.cursor(CursorLook(style: "arrow", scale: 4, clickEffect: true))], at: 1.5)
    let without = try await still(rec, [.cursor(CursorLook(style: "arrow", scale: 4))], at: 1.5)
    let cursorOnly = CGRect(x: 323, y: 188, width: 3, height: 6)
    XCTAssertGreaterThan(diffPixelCount(withRing, without), 20)
    XCTAssertEqual(
      diffPixelCount(try XCTUnwrap(withRing.cropping(to: cursorOnly)), try XCTUnwrap(without.cropping(to: cursorOnly)), threshold: 6), 0)
  }

  func testSmoothingMovesTheDrawnCursorExceptAtTheClick() async throws {
    // A zigzag, so smoothing has a corner to round off.
    let rec = try take("smooth", seconds: 2, clicks: [(1.0, 0.5, 0.2)])
    let url = rec.appendingPathComponent("pointer.json")
    var sidecar = try PointerTrackCodec.decode(Data(contentsOf: url))
    for i in sidecar.samples.indices {
      let t = Double(i) / 120
      sidecar.samples[i].x = 0.2 + 0.3 * t
      sidecar.samples[i].y = 0.2 + 0.6 * abs(t - 1)
    }
    try PointerTrackCodec.encode(sidecar).write(to: url)
    let raw: [EditOp] = [.cursor(CursorLook(scale: 3))]
    let smooth: [EditOp] = [.cursor(CursorLook(scale: 3, smoothing: 1))]
    let atClick = diffPixelCount(try await still(rec, raw, at: 1.0), try await still(rec, smooth, at: 1.0))
    XCTAssertEqual(atClick, 0, "exact at the click")
    // A corner away from any click is rounded off.
    sidecar.clicks = []
    try PointerTrackCodec.encode(sidecar).write(to: url)
    let corner = diffPixelCount(try await still(rec, raw, at: 1.0), try await still(rec, smooth, at: 1.0))
    XCTAssertGreaterThan(corner, 20)
  }

  func testFollowPansTheZoomSoTheCursorStaysInTheFrame() async throws {
    // The fixture pointer runs from x 0.2 to 0.8; the region looks at the left.
    let rec = try take("follow")
    func ops(follow: Bool, cursor: Bool) -> [EditOp] {
      [.zoomRegion(ZoomRegion(start: 0, end: 3, scale: 3, cx: 0.2, cy: 0.5, follow: follow)),
       .cursor(CursorLook(visible: cursor, scale: 2))]
    }
    func cursorPixels(follow: Bool) async throws -> CGRect? {
      diffPixelBounds(try await still(rec, ops(follow: follow, cursor: true), at: 2.6),
                      try await still(rec, ops(follow: follow, cursor: false), at: 2.6))
    }
    let fixed = try await cursorPixels(follow: false), followed = try await cursorPixels(follow: true)
    XCTAssertNil(fixed, "without follow the pointer has left the viewport")
    let box = try XCTUnwrap(followed)
    XCTAssertGreaterThan(box.midX, 320)
    XCTAssertLessThan(box.maxX, 640)
  }

  func testOffIsPixelIdenticalToAnOldProject() async throws {
    let rec = try take("off", clicks: [(1.0, 0.5, 0.5)])
    let old = #"[{"kind":"cursor","scale":3},{"kind":"zoomRegion","id":"a","start":0.2,"end":2.5,"scale":2,"cx":0.4,"cy":0.5}]"#
    let ops = try JSONDecoder().decode([EditOp].self, from: Data(old.utf8))
    let explicit: [EditOp] = [.cursor(CursorLook(scale: 3, clickEffect: false, smoothing: 0)),
                              .zoomRegion(ZoomRegion(id: "a", start: 0.2, end: 2.5, scale: 2, cx: 0.4, cy: 0.5, follow: false))]
    for t in [0.3, 1.1, 2.8] {
      let n = diffPixelCount(try await still(rec, ops, at: t), try await still(rec, explicit, at: t), threshold: 0)
      XCTAssertEqual(n, 0)
    }
  }
}
