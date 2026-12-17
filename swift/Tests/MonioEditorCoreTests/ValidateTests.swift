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
}
