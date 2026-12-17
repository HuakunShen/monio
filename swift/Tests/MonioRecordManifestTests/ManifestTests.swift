import XCTest
import Foundation
@testable import MonioRecordManifest

/// Unit tests for the Swift decoder. The vectors come from the shared fixtures (see SharedFixturesTests).
final class ManifestTests: XCTestCase {
  private func fixture(_ name: String) throws -> Data {
    try SharedFixtureLocation.data(name)
  }

  func testCompleteDecodesEveryField() throws {
    let m = try ManifestCodec.decode(fixture("complete"))
    XCTAssertEqual(m.recordingId, "9f2c0a11b3d4e5f6")
    XCTAssertTrue(m.complete)
    XCTAssertFalse(m.recovered)
    XCTAssertEqual(m.completeness, .complete)
    XCTAssertTrue(m.isComplete)
    XCTAssertEqual(m.state, .done)
    XCTAssertEqual(m.clock?.t0HostNs, "123456789")
    XCTAssertEqual(m.clock?.helperOffsetNs, "-42")
    XCTAssertEqual(m.durationSec, 61.2, accuracy: 1e-9)
    XCTAssertEqual(m.segments.count, 2)
    XCTAssertEqual(m.tracks.map(\.id), ["video", "system-audio", "mic"])
    XCTAssertEqual(m.tracks[0].framesDropped, 3)
    XCTAssertEqual(m.tracks[1].lastHostFrame, 2_937_600)
    XCTAssertEqual(m.tracks[1].driftPpm, 12)
    XCTAssertEqual(m.tracks[0].source, .object(["type": .string("window"), "app": .string("Safari")]))
    XCTAssertEqual(m.limits?.maxBytes, 4_294_967_296)
    XCTAssertNil(m.releasedAt)
    XCTAssertEqual(m.extensions["note"], .string("kept as is"))
  }

  func testCompleteRoundTripIsStable() throws {
    let a = try ManifestCodec.decode(fixture("complete"))
    let b = try ManifestCodec.decode(ManifestCodec.encode(a))
    XCTAssertEqual(a, b)
  }

  func testRoundTripBuiltInCode() throws {
    let m = RecordManifest(recordingId: "r1", tracks: [ManifestTrack(id: "video", kind: .video, file: "video.mp4", width: 640, height: 360)], nonMonotonic: 2)
    XCTAssertEqual(try ManifestCodec.decode(ManifestCodec.encode(m)), m)
  }

  func testUnknownKeysAreIgnored() throws {
    let m = try ManifestCodec.decode(fixture("unknown-fields"))
    XCTAssertEqual(m.recordingId, "ffeeddccbbaa9988")
    XCTAssertEqual(m.tracks.count, 2)
    XCTAssertEqual(m.tracks[0].id, "video")
    let text = String(decoding: try ManifestCodec.encode(m), as: UTF8.self)
    XCTAssertFalse(text.contains("futureTopLevel"), "unknown keys are not written back")
  }

  func testUnknownEnumValuesRoundTripVerbatim() throws {
    let m = try ManifestCodec.decode(fixture("unknown-fields"))
    XCTAssertEqual(m.state, .other("hibernating"))
    XCTAssertEqual(m.tracks[1].kind, .other("hologram"))
    XCTAssertFalse(m.isComplete, "an unknown state must never read as complete")
    let text = String(decoding: try ManifestCodec.encode(m), as: UTF8.self)
    XCTAssertTrue(text.contains("\"hibernating\""))
    XCTAssertTrue(text.contains("\"hologram\""))
  }

  func testMissingOptionalKeysAreDefaulted() throws {
    let m = try ManifestCodec.decode(fixture("minimal"))
    XCTAssertEqual(m.recordingId, "min1")
    XCTAssertEqual(m.tracks, [])
    XCTAssertEqual(m.segments, [])
    XCTAssertEqual(m.durationSec, 0)
    XCTAssertFalse(m.driftWarning)
    XCTAssertNil(m.releasedAt)
    XCTAssertNil(m.clock)
  }

  func testMissingFlagsAreNeverComplete() throws {
    let m = try ManifestCodec.decode(fixture("minimal"))
    XCTAssertFalse(m.complete)
    XCTAssertFalse(m.recovered)
    XCTAssertEqual(m.completeness, .recoveredPartial)
    XCTAssertFalse(m.isComplete)
  }

  func testRecoveredPartialFixture() throws {
    let m = try ManifestCodec.decode(fixture("recovered-partial"))
    XCTAssertTrue(m.recovered)
    XCTAssertFalse(m.complete)
    XCTAssertEqual(m.state, .failed)
    XCTAssertEqual(try ManifestCodec.decode(ManifestCodec.encode(m)), m)
  }

  func testHigherMajorVersionRefused() throws {
    XCTAssertThrowsError(try ManifestCodec.decode(fixture("future-v2"))) {
      XCTAssertEqual($0 as? ManifestError, .unsupportedManifestVersion(2))
    }
  }

  func testWrongSchemaRefused() throws {
    XCTAssertThrowsError(try ManifestCodec.decode(fixture("not-a-manifest"))) { XCTAssertEqual($0 as? ManifestError, .notAManifest) }
  }

  func testGarbageRefused() {
    XCTAssertThrowsError(try ManifestCodec.decode(Data("not json".utf8))) { XCTAssertEqual($0 as? ManifestError, .notAManifest) }
  }

  func testNanosecondsAreEncodedAsStrings() throws {
    let m = RecordManifest(recordingId: "r", clock: ManifestClock(t0HostNs: "9007199254740993"))
    let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: ManifestCodec.encode(m)) as? [String: Any])
    let clock = try XCTUnwrap(obj["clock"] as? [String: Any])
    XCTAssertEqual(clock["t0HostNs"] as? String, "9007199254740993")
    XCTAssertEqual(obj["schema"] as? String, "monio.recording")
    XCTAssertEqual(obj["version"] as? Int, 1)
  }
}
