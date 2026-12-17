import XCTest
@testable import MonioRecordManifest

final class ManifestTests: XCTestCase {
  private func fixture(_ name: String) throws -> Data {
    let url = try XCTUnwrap(Bundle.module.url(forResource: name, withExtension: "json", subdirectory: "Fixtures"), "missing fixture \(name)")
    return try Data(contentsOf: url)
  }

  func testGoldenDecodesEveryField() throws {
    let m = try ManifestCodec.decode(fixture("golden-v1"))
    XCTAssertEqual(m.recordingId, "9f2c4a1be07d3c55")
    XCTAssertEqual(m.completeness, .complete)
    XCTAssertTrue(m.isComplete)
    XCTAssertEqual(m.state, .done)
    XCTAssertEqual(m.clock.t0HostNs, "123456789")
    XCTAssertEqual(m.clock.helperOffsetNs, "-42")
    XCTAssertEqual(m.durationSec, 61.2, accuracy: 1e-9)
    XCTAssertEqual(m.segments.count, 2)
    XCTAssertEqual(m.pauses.first?.atMediaSec, 30.1)
    XCTAssertEqual(m.tracks.map(\.id), ["video", "system-audio", "mic"])
    XCTAssertEqual(m.tracks[0].framesDropped, 3)
    XCTAssertEqual(m.tracks[1].lastHostFrame, 2_937_600)
    XCTAssertEqual(m.tracks[1].driftPpm, 12)
    XCTAssertEqual(m.droppedFrames, 3)
    XCTAssertEqual(m.limits.maxBytes, 4_294_967_296)
    XCTAssertNil(m.releasedAt)
    XCTAssertEqual(m.extensions["note"], "kept as is")
  }

  func testGoldenRoundTripIsStable() throws {
    let a = try ManifestCodec.decode(fixture("golden-v1"))
    let b = try ManifestCodec.decode(ManifestCodec.encode(a))
    XCTAssertEqual(a, b)
  }

  func testRoundTripBuiltInCode() throws {
    let m = RecordManifest(recordingId: "r1", tracks: [ManifestTrack(id: "video", kind: .video, file: "video.mp4", width: 640, height: 360)], droppedFrames: 2)
    XCTAssertEqual(try ManifestCodec.decode(ManifestCodec.encode(m)), m)
  }

  func testUnknownKeysAreIgnored() throws {
    let m = try ManifestCodec.decode(fixture("tolerant-unknown"))
    XCTAssertEqual(m.recordingId, "aaaa")
    XCTAssertEqual(m.tracks.count, 2)
    XCTAssertEqual(m.tracks[1].codec, "h264")
  }

  func testUnknownEnumValuesDecodeToOther() throws {
    let m = try ManifestCodec.decode(fixture("tolerant-unknown"))
    XCTAssertEqual(m.completeness, .other)
    XCTAssertEqual(m.state, .other)
    XCTAssertEqual(m.tracks[0].kind, .other)
    XCTAssertFalse(m.isComplete, "an unknown completeness must never read as complete")
  }

  func testMissingOptionalKeysAreDefaulted() throws {
    let m = try ManifestCodec.decode(fixture("minimal"))
    XCTAssertEqual(m.recordingId, "min1")
    XCTAssertEqual(m.tracks, [])
    XCTAssertEqual(m.segments, [])
    XCTAssertEqual(m.durationSec, 0)
    XCTAssertEqual(m.droppedFrames, 0)
    XCTAssertFalse(m.driftWarning)
    XCTAssertNil(m.releasedAt)
    XCTAssertEqual(m.clock.base, "hostMonotonicNs")
  }

  func testMissingCompletenessIsNeverComplete() throws {
    let m = try ManifestCodec.decode(fixture("minimal"))
    XCTAssertEqual(m.completeness, .recoveredPartial)
    XCTAssertFalse(m.isComplete)
  }

  func testRecoveredPartialFixture() throws {
    let m = try ManifestCodec.decode(fixture("recovered-partial"))
    XCTAssertEqual(m.completeness, .recoveredPartial)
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
