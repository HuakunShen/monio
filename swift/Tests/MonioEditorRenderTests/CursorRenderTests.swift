import AVFoundation
import CoreGraphics
import XCTest
@testable import MonioEditorRender
@testable import MonioEditorCore
import MonioRecordManifest

final class CursorRenderTests: XCTestCase {
  override class func tearDown() { Fixture.cleanup(); super.tearDown() }

  private let big = RenderSettings(width: 640, height: 360)

  private func project(_ rec: URL, _ ops: [EditOp] = [], render: RenderSettings = RenderSettings()) -> EditProject {
    EditProject(recordingId: (try? ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json"))))?.recordingId ?? "", recordingPath: rec.lastPathComponent, ops: ops, render: render)
  }

  @discardableResult
  private func run(_ rec: URL, _ ops: [EditOp] = [], render: RenderSettings = RenderSettings()) async throws -> URL {
    let out = Fixture.outURL()
    return try await Exporter.export(recFolder: rec, project: project(rec, ops, render: render), settings: ExportSettings(destination: out))
  }

  /// Colour distance between two frames over a normalized region centred on (nx, ny).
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

  func testSeparateCursorIsDrawnAtThePointerPosition() async throws {
    // No cursor op: a separate-cursor recording still draws the default cursor.
    let rec = try Fixture.makeCursorRec(id: "sep-\(UUID().uuidString.prefix(6))", seconds: 2)
    let shown = try await run(rec, render: big)
    let hidden = try await run(rec, [.cursor(CursorLook(visible: false))], render: big)
    let a = try await frame(shown, at: 1.0), b = try await frame(hidden, at: 1.0)
    let p = Fixture.cursorPoint(at: 1.0, seconds: 2)
    XCTAssertGreaterThan(pointDiff(a, b, nx: p.x, ny: p.y), 15, "cursor must be painted at its pointer position")
    XCTAssertLessThan(pointDiff(a, b, nx: 0.85, ny: 0.2), 10, "the rest of the frame is untouched")
  }

  func testCursorScaleChangesTheDrawnSize() async throws {
    let rec = try Fixture.makeCursorRec(id: "scale-\(UUID().uuidString.prefix(6))", seconds: 2)
    let hidden = try await frame(try await run(rec, [.cursor(CursorLook(visible: false))], render: big), at: 1.0)
    let small = try await frame(try await run(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 1.5))], render: big), at: 1.0)
    let large = try await frame(try await run(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 4))], render: big), at: 1.0)
    let nSmall = diffPixelCount(small, hidden, threshold: 40)
    let nLarge = diffPixelCount(large, hidden, threshold: 40)
    XCTAssertGreaterThan(nSmall, 10)
    XCTAssertGreaterThan(nLarge, nSmall * 2, "4x cursor is much larger than 1.5x (\(nLarge) vs \(nSmall))")
  }

  func testCursorMovesWhileTheSourceFrameIsStatic() async throws {
    // One video frame only; the rest of the take is the held frame with the pointer still moving.
    let rec = try Fixture.makeCursorRec(id: "static-\(UUID().uuidString.prefix(6))", seconds: 2, lastVideoSec: 1.0 / 30.0)
    let shown = try await run(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 3))], render: big)
    let hidden = try await run(rec, [.cursor(CursorLook(visible: false))], render: big)
    let s1 = try await frame(shown, at: 0.5), h1 = try await frame(hidden, at: 0.5)
    let s2 = try await frame(shown, at: 1.5), h2 = try await frame(hidden, at: 1.5)
    let p1 = Fixture.cursorPoint(at: 0.5, seconds: 2)  // x = 0.35
    let p2 = Fixture.cursorPoint(at: 1.5, seconds: 2)  // x = 0.65
    XCTAssertGreaterThan(pointDiff(s1, h1, nx: p1.x, ny: p1.y), 15)
    XCTAssertLessThan(pointDiff(s1, h1, nx: p2.x, ny: p2.y), 10)
    XCTAssertGreaterThan(pointDiff(s2, h2, nx: p2.x, ny: p2.y), 15)
    XCTAssertLessThan(pointDiff(s2, h2, nx: p1.x, ny: p1.y), 10)
    // The source stays static in both frames.
    XCTAssertLessThan(colorDistance(meanColor(h1, x: 0, y: 0, w: 1, h: 1), meanColor(h2, x: 0, y: 0, w: 1, h: 1)), 12)
  }

  func testTailBeyondTheVideoHoldsTheLastFrameAndKeepsTheCursorMoving() async throws {
    let rec = try Fixture.makeCursorRec(id: "tail-\(UUID().uuidString.prefix(6))", seconds: 2.5, lastVideoSec: 1.0)
    let shown = try await run(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 3))], render: big)
    let hidden = try await run(rec, [.cursor(CursorLook(visible: false))], render: big)
    let info = try await inspect(shown)
    XCTAssertEqual(info.duration, 2.5, accuracy: 0.15, "the tail beyond the video is held, not dropped")
    let h1 = try await frame(hidden, at: 1.2), h2 = try await frame(hidden, at: 2.3)
    XCTAssertLessThan(colorDistance(meanColor(h1, x: 0, y: 0, w: 1, h: 1), meanColor(h2, x: 0, y: 0, w: 1, h: 1)), 12, "the last frame is held")
    let s = try await frame(shown, at: 2.0), h = try await frame(hidden, at: 2.0)
    let p = Fixture.cursorPoint(at: 2.0, seconds: 2.5)  // x = 0.68
    XCTAssertGreaterThan(pointDiff(s, h, nx: p.x, ny: p.y), 15, "cursor keeps moving in the held tail")
    XCTAssertLessThan(pointDiff(s, h, nx: 0.35, ny: 0.5), 10)
  }

  func testRenderFpsIsHonouredWithFixedTiming() async throws {
    let rec = try Fixture.makeCursorRec(id: "fps-\(UUID().uuidString.prefix(6))", seconds: 1.5)
    let r = RenderSettings(width: 320, height: 180, fps: 15)
    let out = try await run(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 2))], render: r)
    let info = try await inspect(out)
    XCTAssertEqual(info.duration, 1.5, accuracy: 0.1)
    let asset = AVURLAsset(url: out)
    let videoTracks = try await asset.loadTracks(withMediaType: .video)
    let track = try XCTUnwrap(videoTracks.first)
    let fps = try await track.load(.nominalFrameRate)
    XCTAssertEqual(Double(fps), 15, accuracy: 0.75, "RenderSettings.fps is real when the cursor or a zoom is active")
    let frames = try await videoFrameCount(out)
    XCTAssertEqual(frames, 23, accuracy: 2)
  }

  func testHiddenCursorOpExportsWithoutCursor() async throws {
    let rec = try Fixture.makeCursorRec(id: "hid-\(UUID().uuidString.prefix(6))", seconds: 2)
    // Reference through the same pipeline: a copy of the take whose pointer is never visible, so nothing can be drawn.
    let ref = try Fixture.copy(of: rec)
    let pointerURL = ref.appendingPathComponent("pointer.json")
    var sidecar = try PointerTrackCodec.decode(Data(contentsOf: pointerURL))
    for i in sidecar.samples.indices { sidecar.samples[i].visible = false }
    try PointerTrackCodec.encode(sidecar).write(to: pointerURL)
    let a = try await still(rec, [.cursor(CursorLook(visible: false, style: "hand", scale: 4))], render: big, at: 1.0)
    let b = try await still(ref, [.cursor(CursorLook(visible: true, style: "hand", scale: 4))], render: big, at: 1.0)
    XCTAssertLessThan(diffPixelCount(a, b, threshold: 40), 10, "a hidden cursor op draws nothing")
  }

  func testMissingPointerTrackIsRefusedUnlessTheCursorIsHidden() async throws {
    let rec = try Fixture.makeCursorRec(id: "noptr-\(UUID().uuidString.prefix(6))", seconds: 1.5)
    let mURL = rec.appendingPathComponent("manifest.json")
    var m = try ManifestCodec.decode(Data(contentsOf: mURL))
    m.tracks.removeAll { $0.kind == .pointer }
    try ManifestCodec.encode(m).write(to: mURL)
    try? FileManager.default.removeItem(at: rec.appendingPathComponent("pointer.json"))
    do {
      _ = try await run(rec)
      XCTFail("a separate-cursor take without a pointer track must be refused")
    } catch {
      XCTAssertEqual(error as? ExportError, .sourceMissing("pointer track"))
    }
    let out = try await run(rec, [.cursor(CursorLook(visible: false))])
    let info = try await inspect(out)
    XCTAssertEqual(info.duration, 1.5, accuracy: 0.15)
  }

  func testEmbeddedCursorRecordingIgnoresTheCursorOp() async throws {
    let rec = try Fixture.make(id: "emb-\(UUID().uuidString.prefix(6))", seconds: 1.5, width: 320, height: 180)
    let plain = try await run(rec, [])
    let withOp = try await run(rec, [.cursor(CursorLook(visible: true, style: "hand", scale: 4))])
    let a = try await frame(plain, at: 1.0), b = try await frame(withOp, at: 1.0)
    XCTAssertLessThan(colorDistance(meanColor(a, x: 0, y: 0, w: 1, h: 1), meanColor(b, x: 0, y: 0, w: 1, h: 1)), 10,
                      "the cursor is in the pixels; the cursor op is ignored")
  }

  func testAutoStyleDrawsTheRecordedKind() async throws {
    let rec = try Fixture.makeCursorRec(id: "kind-\(UUID().uuidString.prefix(6))", seconds: 2, kindAt: { _ in "iBeam" })
    let auto = try await frame(try await run(rec, [.cursor(CursorLook(visible: true, style: "auto", scale: 3))], render: big), at: 1.0)
    let arrow = try await frame(try await run(rec, [.cursor(CursorLook(visible: true, style: "arrow", scale: 3))], render: big), at: 1.0)
    let hidden = try await frame(try await run(rec, [.cursor(CursorLook(visible: false))], render: big), at: 1.0)
    let between = diffPixelCount(auto, arrow, threshold: 40)
    XCTAssertGreaterThan(between, 20, "auto must draw the recorded I-beam instead of an arrow")
    let nAuto = diffPixelCount(auto, hidden, threshold: 40)
    let nArrow = diffPixelCount(arrow, hidden, threshold: 40)
    XCTAssertGreaterThan(nAuto, 20)
    XCTAssertLessThan(nAuto, nArrow, "the I-beam is narrower than the arrow")
  }

  func testCanvasPointMatchesCropAndZoom() throws {
    let source = CGSize(width: 320, height: 180)
    let crop = NormRect(x: 0.1, y: 0.2, w: 0.6, h: 0.5)
    let kfs = [ZoomKeyframe(time: 0, scale: 1), ZoomKeyframe(time: 0.5, scale: 2.5, cx: 0.3, cy: 0.7),
               ZoomKeyframe(time: 1.0, scale: 1.8, cx: 0.9, cy: 0.1), ZoomKeyframe(time: 2, scale: 1)]
    let project = EditProject(recordingId: "r", recordingPath: "r.rec", ops: [.crop(crop), .zoomPan(kfs)], render: RenderSettings(padding: 12))
    let r = FrameRenderer(source: source, project: project)
    let cw = r.contentSize.width, ch = r.contentSize.height
    XCTAssertEqual(cw, 192); XCTAssertEqual(ch, 90)
    let fit = r.contentRect.width / cw
    for t in [0.0, 0.25, 0.5, 0.8, 1.0, 2.0] {
      let z = r.zoomState(at: t)
      for (nx, ny) in [(0.2, 0.3), (0.5, 0.5), (0.8, 0.7), (0.05, 0.95)] {
        let got = r.canvasPoint(nx: nx, ny: ny, sourceTime: t)
        // Plan formula (top-left based until the last flip).
        let sx = nx * source.width, sy = ny * source.height
        let cx = sx - crop.x * source.width, cy = sy - crop.y * source.height
        let vw = cw / z.scale, vh = ch / z.scale
        let x0 = min(max(z.cx * cw - vw / 2, 0), cw - vw)
        let y0 = min(max(z.cy * ch - vh / 2, 0), ch - vh)
        let zx = (cx - x0) * z.scale, zy = (cy - y0) * z.scale
        let X = r.contentRect.minX + zx * fit
        let Y = r.contentRect.maxY - zy * fit
        XCTAssertEqual(got.x, X, accuracy: 1e-6, "x at t=\(t) (\(nx),\(ny))")
        XCTAssertEqual(got.y, Y, accuracy: 1e-6, "y at t=\(t) (\(nx),\(ny))")
        // The existing y-up render transform: same point.
        let y0Up = min(max((1 - z.cy) * ch - vh / 2, 0), ch - vh)
        let cyUp = ch - cy
        let zyUp = (cyUp - y0Up) * z.scale
        let YUp = r.contentRect.minY + zyUp * fit
        XCTAssertEqual(got.y, YUp, accuracy: 1e-6, "mirrors the y-up zoom transform")
      }
    }
  }

  func testHoldPlanArithmetic() {
    // A piece entirely in the tail at speed 2: insert the last 1/30 s of video and stretch it to the piece's output length.
    let tail = TimelinePiece(srcStart: 1.2, srcEnd: 2.2, speed: 2, outStart: 0)
    let h = try! XCTUnwrap(RenderPlan.holdPlan(piece: tail, videoEnd: 1.0))
    XCTAssertEqual(h.insertStart, 1.0 - 1.0 / 30.0, accuracy: 1e-9)
    XCTAssertEqual(h.insertEnd, 1.0, accuracy: 1e-9)
    XCTAssertEqual(h.holdOut, (1.0 / 30.0) / 2, accuracy: 1e-9)
    XCTAssertEqual(h.extraOut, (1.0 - 1.0 / 30.0) / 2, accuracy: 1e-9)
    XCTAssertEqual(h.holdOut + h.extraOut, tail.outLength, accuracy: 1e-9, "stretched hold equals the piece's output length")

    // A piece that starts inside the video and runs into the tail: insert the available part, stretch the missing tail/speed.
    let overlap = TimelinePiece(srcStart: 0.5, srcEnd: 2.0, speed: 2, outStart: 0)
    let h2 = try! XCTUnwrap(RenderPlan.holdPlan(piece: overlap, videoEnd: 1.0))
    XCTAssertEqual(h2.insertStart, 0.5, accuracy: 1e-9)
    XCTAssertEqual(h2.insertEnd, 1.0, accuracy: 1e-9)
    XCTAssertEqual(h2.holdOut, (1.0 / 30.0) / 2, accuracy: 1e-9)
    XCTAssertEqual(h2.extraOut, (2.0 - 1.0) / 2, accuracy: 1e-9)
    XCTAssertEqual((1.0 - 0.5) / 2 + h2.holdOut + h2.extraOut - h2.holdOut, overlap.outLength, accuracy: 1e-9)

    // Fully inside the video: no hold.
    XCTAssertNil(RenderPlan.holdPlan(piece: TimelinePiece(srcStart: 0, srcEnd: 1.0, speed: 1, outStart: 0), videoEnd: 1.0))
    XCTAssertNil(RenderPlan.holdPlan(piece: TimelinePiece(srcStart: 0, srcEnd: 0.5, speed: 2, outStart: 0), videoEnd: 1.0))
  }

  func testCursorWithSpeedAndCutFollowsSourceTime() async throws {
    let rec = try Fixture.makeCursorRec(id: "cut-\(UUID().uuidString.prefix(6))", seconds: 3)
    let ops: [EditOp] = [.cut(start: 1, end: 1.5), .speed(start: 0, end: 3, factor: 2),
                         .cursor(CursorLook(visible: true, style: "arrow", scale: 3))]
    let shown = try await run(rec, ops, render: big)
    let hidden = try await run(rec, ops + [.cursor(CursorLook(visible: false))], render: big)
    let info = try await inspect(shown)
    XCTAssertEqual(info.duration, 1.25, accuracy: 0.1)
    // output 0.25 -> source 0.5 -> x = 0.3; output 0.75 -> source 2.0 -> x = 0.6
    let s1 = try await frame(shown, at: 0.25), h1 = try await frame(hidden, at: 0.25)
    let s2 = try await frame(shown, at: 0.75), h2 = try await frame(hidden, at: 0.75)
    XCTAssertGreaterThan(pointDiff(s1, h1, nx: 0.3, ny: 0.5), 15)
    XCTAssertLessThan(pointDiff(s1, h1, nx: 0.6, ny: 0.5), 10)
    XCTAssertGreaterThan(pointDiff(s2, h2, nx: 0.6, ny: 0.5), 15)
    XCTAssertLessThan(pointDiff(s2, h2, nx: 0.3, ny: 0.5), 10)
  }

  // MARK: phase 1 gate

  func testSyntheticTakeToFinishedVideo() async throws {
    // Synthetic take with a click -> auto zoom from clicks -> hand cursor at 2x -> export -> the click frame is zoomed and shows the cursor.
    let rec = try Fixture.makeCursorRec(id: "e2e-\(UUID().uuidString.prefix(6))", seconds: 3,
                                        clicks: [(t: 1.5, x: 0.5, y: 0.5)])
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: rec.appendingPathComponent("pointer.json")))
    let path = try PointerPath(sidecar: sidecar)
    XCTAssertEqual(path.clicks.count, 1)
    let regions = AutoZoom.regions(clicks: path.clicks, duration: 3)
    XCTAssertFalse(regions.isEmpty, "a click generates at least one zoom region")
    let look = CursorLook(visible: true, style: "hand", scale: 2)
    let ops: [EditOp] = [.cursor(look)] + regions.map { .zoomRegion($0) }
    let out = try await run(rec, ops, render: big)
    let info = try await inspect(out)
    XCTAssertEqual(info.duration, 3.0, accuracy: 0.15)
    XCTAssertEqual(info.size, CGSize(width: 640, height: 360))

    // Plain take at the click time (no zoom) for comparison.
    let base = try await run(rec, [.cursor(CursorLook(visible: false))], render: big)
    // Same zoom with the cursor hidden, to isolate the drawn hand.
    let noCursor = try await run(rec, regions.map { .zoomRegion($0) } + [.cursor(CursorLook(visible: false))], render: big)
    let t = 1.5
    let finished = try await frame(out, at: t)
    let plain = try await frame(base, at: t)
    let bare = try await frame(noCursor, at: t)
    XCTAssertGreaterThan(colorDistance(meanColor(finished, x: 0, y: 0, w: 1, h: 1), meanColor(plain, x: 0, y: 0, w: 1, h: 1)), 30,
                         "auto zoom magnifies the frame around the click")
    XCTAssertGreaterThan(pointDiff(finished, bare, nx: 0.5, ny: 0.5), 15, "the hand cursor is drawn at the click")
  }
}
