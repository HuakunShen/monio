import XCTest
@testable import MonioEditorCore
import MonioRecordManifest

final class ValidateTests: XCTestCase {
  private func codes(_ p: EditProject, _ m: RecordManifest = manifest()) -> [String] { EditValidator.validate(p, manifest: m).map(\.code) }

  func testCleanProjectHasNoProblems() {
    let p = project([.trim(inSec: 1, outSec: 9), .cut(start: 2, end: 3), .speed(start: 4, end: 6, factor: 2), .crop(NormRect(x: 0, y: 0, w: 0.5, h: 0.5)),
                     .zoomPan([ZoomKeyframe(time: 1, scale: 2)]), .audio(track: "mic", gain: 1.5, muted: false)])
    XCTAssertEqual(codes(p), [])
  }

  func testSpeedFactorRejectedOutsideRange() {
    for f in [0.1, 0.249, 8.01, 100, .nan, -1] { XCTAssertTrue(codes(project([.speed(start: 0, end: 1, factor: f)])).contains("speedOutOfRange"), "\(f)") }
    for f in [0.25, 1, 8] { XCTAssertFalse(codes(project([.speed(start: 0, end: 1, factor: f)])).contains("speedOutOfRange"), "\(f)") }
  }

  func testOpBeyondSourceDuration() {
    XCTAssertTrue(codes(project([.cut(start: 8, end: 12)])).contains("opBeyondDuration"))
    XCTAssertTrue(codes(project([.speed(start: 1, end: 11, factor: 2)])).contains("opBeyondDuration"))
    XCTAssertTrue(codes(project([.annotation(Annotation(shape: .rect, start: 9, end: 11, x: 0, y: 0, w: 0.1, h: 0.1))])).contains("opBeyondDuration"))
    XCTAssertTrue(codes(project([.zoomPan([ZoomKeyframe(time: 12, scale: 2)])])).contains("opBeyondDuration"))
  }

  func testTrimOutside() {
    XCTAssertTrue(codes(project([.trim(inSec: 2, outSec: 30)])).contains("trimOutside"))
    XCTAssertTrue(codes(project([.trim(inSec: 10, outSec: 12)])).contains("trimOutside"))
  }

  func testBadRangesAndRects() {
    XCTAssertTrue(codes(project([.trim(inSec: 5, outSec: 5)])).contains("badRange"))
    XCTAssertTrue(codes(project([.cut(start: 5, end: 2)])).contains("badRange"))
    XCTAssertTrue(codes(project([.crop(NormRect(x: 0.8, y: 0, w: 0.5, h: 1))])).contains("badRect"))
    XCTAssertTrue(codes(project([.crop(NormRect(x: 0, y: 0, w: 0, h: 1))])).contains("badRect"))
    XCTAssertTrue(codes(project([.annotation(Annotation(shape: .rect, start: 0, end: 1, x: 0.5, y: 0.5, w: 0.9, h: 0.1))])).contains("badRect"))
    XCTAssertTrue(codes(project([.annotation(Annotation(shape: .text, start: 0, end: 1, x: 0.1, y: 0.1, h: 0.05))])).contains("emptyText"))
    XCTAssertTrue(codes(project([.zoomPan([])])).contains("noKeyframes"))
    XCTAssertTrue(codes(project([.zoomPan([ZoomKeyframe(time: 1, scale: 0.5)])])).contains("badKeyframe"))
  }

  func testOverlappingCutsReportedButMerged() {
    let c = codes(project([.cut(start: 1, end: 4), .cut(start: 3, end: 5)]))
    XCTAssertEqual(c, ["overlappingCuts"])
    XCTAssertEqual(codes(project([.cut(start: 1, end: 3), .cut(start: 3, end: 5)])), [], "touching cuts are fine")
  }

  func testAudioOpNeedsKnownTrackAndSaneGain() {
    XCTAssertTrue(codes(project([.audio(track: "ghost", gain: 1, muted: false)])).contains("unknownTrack"))
    XCTAssertTrue(codes(project([.audio(track: "mic", gain: 9, muted: false)])).contains("badGain"))
    XCTAssertTrue(codes(project([.audio(track: "mic", gain: -1, muted: false)])).contains("badGain"))
  }

  func testManifestMismatchAndIncomplete() {
    XCTAssertTrue(codes(project(), manifest(id: "other")).contains("recordingMismatch"))
    XCTAssertTrue(codes(project(), manifest(complete: false)).contains("sourceIncomplete"))
  }

  func testPathMustBeRelative() {
    for bad in ["/abs/rec1.rec", "../rec1.rec", "a/../b.rec", ""] {
      var p = project(); p.recordingPath = bad
      XCTAssertTrue(codes(p).contains("badPath"), bad)
    }
    var ok = project(); ok.recordingPath = "takes/rec1.rec"
    XCTAssertFalse(codes(ok).contains("badPath"))
  }

  func testEverythingCutIsEmptyOutput() {
    XCTAssertTrue(codes(project([.cut(start: 0, end: 10)])).contains("emptyOutput"))
  }

  func testUnknownOpReportedNotFatal() {
    let p = project([.unknown(kind: "wipe", raw: .object(["kind": .string("wipe")]))])
    XCTAssertEqual(codes(p), ["unknownOp"])
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 10, accuracy: 1e-9, "unknown ops do not change the timeline")
  }

  func testValidationOrderIsDeterministic() {
    let p = project([.speed(start: 0, end: 20, factor: 99), .cut(start: 8, end: 12), .trim(inSec: 2, outSec: 40)])
    XCTAssertEqual(EditValidator.validate(p, manifest: manifest()), EditValidator.validate(p, manifest: manifest()))
  }

  // MARK: cursor and zoom

  private func withPointerTrack(videoHasCursor: Bool? = false) -> RecordManifest {
    manifest(tracks: [
      ManifestTrack(id: "video", kind: .video, file: "video.mp4", cursorInVideo: videoHasCursor),
      ManifestTrack(id: "pointer", kind: .pointer, file: "pointer.json"),
    ])
  }

  func testCursorScaleOutOfRangeBlocks() {
    for s in [0.1, 0.249, 8.01, 100, .nan, .infinity, -.infinity] {
      XCTAssertTrue(codes(project([.cursor(CursorLook(scale: s))])).contains("badCursorScale"), "\(s)")
    }
    for s in [0.25, 1, 1.5, 8] {
      XCTAssertFalse(codes(project([.cursor(CursorLook(scale: s))])).contains("badCursorScale"), "\(s)")
    }
  }

  func testUnknownCursorStyleWarns() {
    XCTAssertTrue(codes(project([.cursor(CursorLook(style: "laser"))])).contains("unknownCursorStyle"))
    for s in CursorLook.knownStyles {
      XCTAssertFalse(codes(project([.cursor(CursorLook(style: s))])).contains("unknownCursorStyle"), s)
    }
  }

  func testBadZoomRegionBlocks() {
    let good = ZoomRegion(id: "r1", start: 1, end: 3, scale: 2, cx: 0.5, cy: 0.5)
    XCTAssertFalse(codes(project([.zoomRegion(good)])).contains("badZoomRegion"))

    let bad: [(String, ZoomRegion)] = [
      ("negative start", ZoomRegion(id: "r", start: -0.5, end: 2, scale: 2, cx: 0.5, cy: 0.5)),
      ("end equals start", ZoomRegion(id: "r", start: 2, end: 2, scale: 2, cx: 0.5, cy: 0.5)),
      ("end before start", ZoomRegion(id: "r", start: 2, end: 1, scale: 2, cx: 0.5, cy: 0.5)),
      ("scale below 1", ZoomRegion(id: "r", start: 1, end: 3, scale: 0.9, cx: 0.5, cy: 0.5)),
      ("scale above 16", ZoomRegion(id: "r", start: 1, end: 3, scale: 16.5, cx: 0.5, cy: 0.5)),
      ("nan scale", ZoomRegion(id: "r", start: 1, end: 3, scale: .nan, cx: 0.5, cy: 0.5)),
      ("infinite end", ZoomRegion(id: "r", start: 1, end: .infinity, scale: 2, cx: 0.5, cy: 0.5)),
      ("cx above 1", ZoomRegion(id: "r", start: 1, end: 3, scale: 2, cx: 1.1, cy: 0.5)),
      ("cx below 0", ZoomRegion(id: "r", start: 1, end: 3, scale: 2, cx: -0.1, cy: 0.5)),
      ("cy above 1", ZoomRegion(id: "r", start: 1, end: 3, scale: 2, cx: 0.5, cy: 1.01)),
      ("nan focus", ZoomRegion(id: "r", start: 1, end: 3, scale: 2, cx: 0.5, cy: .nan)),
    ]
    for (name, r) in bad {
      XCTAssertTrue(codes(project([.zoomRegion(r)])).contains("badZoomRegion"), name)
    }
    for r in [ZoomRegion(id: "r", start: 1, end: 3, scale: 1, cx: 0, cy: 0), ZoomRegion(id: "r", start: 1, end: 3, scale: 16, cx: 1, cy: 1)] {
      XCTAssertFalse(codes(project([.zoomRegion(r)])).contains("badZoomRegion"), "boundaries are valid: \(r)")
    }
  }

  func testZoomRegionBeyondDurationIsReported() {
    let beyond = ZoomRegion(id: "r", start: 8, end: 12, scale: 2, cx: 0.5, cy: 0.5)
    XCTAssertTrue(codes(project([.zoomRegion(beyond)])).contains("opBeyondDuration"))
    let inside = ZoomRegion(id: "r", start: 8, end: 9.5, scale: 2, cx: 0.5, cy: 0.5)
    XCTAssertFalse(codes(project([.zoomRegion(inside)])).contains("opBeyondDuration"))
  }

  func testCursorOpWithoutPointerTrackWarns() {
    let m = manifest(tracks: [ManifestTrack(id: "video", kind: .video, file: "video.mp4", cursorInVideo: false)])
    XCTAssertEqual(codes(project([.cursor(CursorLook())]), m), ["noPointerTrack"])
    XCTAssertEqual(codes(project([.cursor(CursorLook())]), withPointerTrack()), [], "a pointer track is enough")
    XCTAssertEqual(codes(project([.cursor(CursorLook(visible: false))]), m), [], "hiding the cursor needs no track")
  }

  func testCursorOpOnEmbeddedCursorVideoWarns() {
    XCTAssertEqual(codes(project([.cursor(CursorLook())]), manifest()), ["cursorAlreadyInVideo"])
    // Still a warning when the recording also stored a pointer track: the cursor is in the pixels.
    XCTAssertEqual(codes(project([.cursor(CursorLook())]), withPointerTrack(videoHasCursor: true)), ["cursorAlreadyInVideo"])
    XCTAssertEqual(codes(project([.cursor(CursorLook())]), withPointerTrack(videoHasCursor: nil)), ["cursorAlreadyInVideo"])
    // No cursor op, no warning; a hidden cursor is fine either way.
    XCTAssertEqual(codes(project([.trim(inSec: 0, outSec: 5)]), manifest()), [])
    XCTAssertEqual(codes(project([.cursor(CursorLook(visible: false))]), manifest()), [])
  }

  func testZoomPanShadowedWarns() {
    let region = ZoomRegion(id: "r", start: 1, end: 3, scale: 2, cx: 0.5, cy: 0.5)
    let both = project([.zoomPan([ZoomKeyframe(time: 1, scale: 2)]), .zoomRegion(region)])
    let problems = EditValidator.validate(both, manifest: manifest())
    XCTAssertEqual(problems.map(\.code), ["zoomPanShadowed"])
    XCTAssertEqual(problems.first?.opIndex, 0)
    XCTAssertEqual(codes(project([.zoomRegion(region)])), [], "regions alone are fine")
    XCTAssertEqual(codes(project([.zoomPan([ZoomKeyframe(time: 1, scale: 2)])])), [], "keyframes alone are fine")
  }
}
