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

  func testPointerAndDriftManifestFixture() throws {
    let m = try ManifestCodec.decode(fixture("pointer-and-drift"))
    XCTAssertEqual(m.tracks.count, 4)
    XCTAssertEqual(m.tracks[1].driftCorrectedFrames, 0)
    XCTAssertEqual(m.tracks[1].driftCorrectionApplied, false)
    XCTAssertEqual(m.tracks[2].driftCorrectedFrames, 490)
    XCTAssertEqual(m.tracks[2].driftCorrectionApplied, true)
    XCTAssertEqual(m.tracks[3].kind, .pointer)
    XCTAssertEqual(m.tracks[3].file, "pointer.json")
    XCTAssertEqual(m.tracks[3].sampleCount, 5)
    XCTAssertEqual(m.tracks[3].coordinateSpace, "display")
    XCTAssertEqual(m.tracks[3].includeClicks, true)
    XCTAssertEqual(m.tracks[3].includeKeys, false)
    XCTAssertEqual(m.problemCodes, [])
    XCTAssertEqual(try ManifestCodec.decode(ManifestCodec.encode(m)), m)
  }

  func testPointerSidecarDecodeRoundTripAndValidation() throws {
    let s = try PointerTrackCodec.decode(fixture("pointer-sidecar"))
    XCTAssertEqual(s.schema, "monio.pointer")
    XCTAssertEqual(s.version, 1)
    XCTAssertEqual(s.coordinateSpace, "display")
    XCTAssertTrue(s.includeClicks)
    XCTAssertFalse(s.includeKeys)
    XCTAssertEqual(s.samples.count, 5)
    XCTAssertEqual(s.samples.map(\.event), [.move, .down, .drag, .up, .scroll])
    XCTAssertEqual(s.samples[1].button, "left")
    XCTAssertNil(s.samples[4].button)
    XCTAssertEqual(s.problemCodes, [])
    XCTAssertEqual(try PointerTrackCodec.decode(PointerTrackCodec.encode(s)), s)

    // Defaults + unknown keys/enum preservation
    let raw = Data("""
    {
      "schema": "monio.pointer",
      "coordinateSpace": "window",
      "unknownTop": 1,
      "samples": [{ "tNs": "42", "x": 1.5, "y": 2.5, "event": "hover", "extra": "x" }]
    }
    """.utf8)
    let custom = try PointerTrackCodec.decode(raw)
    XCTAssertEqual(custom.version, 1)
    XCTAssertFalse(custom.includeClicks)
    XCTAssertFalse(custom.includeKeys)
    XCTAssertEqual(custom.samples[0].event, .other("hover"))
    XCTAssertEqual(custom.problemCodes, ["sample_event_unknown"])
    let reencoded = String(decoding: try PointerTrackCodec.encode(custom), as: UTF8.self)
    XCTAssertFalse(reencoded.contains("unknownTop"))
    XCTAssertTrue(reencoded.contains("\"hover\""))

    // Refusals
    XCTAssertThrowsError(try PointerTrackCodec.decode(fixture("complete"))) {
      XCTAssertEqual($0 as? ManifestError, .notAManifest)
    }
    XCTAssertThrowsError(try PointerTrackCodec.decode(Data(#"{"schema":"monio.pointer","version":2}"#.utf8))) {
      XCTAssertEqual($0 as? ManifestError, .unsupportedManifestVersion(2))
    }
    XCTAssertThrowsError(try PointerTrackCodec.decode(Data("not json".utf8))) {
      XCTAssertEqual($0 as? ManifestError, .notAManifest)
    }
  }

  func testCursorInVideoRoundTripsAndDefaultsToNil() throws {
    let m = try ManifestCodec.decode(fixture("cursor-separate"))
    XCTAssertTrue(m.complete)
    XCTAssertEqual(m.tracks.count, 2)
    XCTAssertEqual(m.tracks[0].kind, .video)
    XCTAssertEqual(m.tracks[0].cursorInVideo, false)
    XCTAssertEqual(m.tracks[1].kind, .pointer)
    XCTAssertEqual(m.tracks[1].coordinateSpace, PointerTrackSidecar.normalizedSpace)
    XCTAssertEqual(m.problemCodes, [])
    let encoded = try ManifestCodec.encode(m)
    let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
    let tracks = try XCTUnwrap(obj["tracks"] as? [[String: Any]])
    XCTAssertEqual(tracks[0]["cursorInVideo"] as? Bool, false)
    XCTAssertNil(tracks[1]["cursorInVideo"])
    XCTAssertEqual(try ManifestCodec.decode(encoded), m)

    // A track without cursorInVideo decodes as nil and is written without the key.
    let old = try ManifestCodec.decode(fixture("pointer-and-drift"))
    XCTAssertNil(old.tracks[0].cursorInVideo)
    let oldObj = try XCTUnwrap(JSONSerialization.jsonObject(with: ManifestCodec.encode(old)) as? [String: Any])
    let oldTracks = try XCTUnwrap(oldObj["tracks"] as? [[String: Any]])
    XCTAssertNil(oldTracks[0]["cursorInVideo"])
    let built = ManifestTrack(id: "video", kind: .video, file: "video.mp4")
    XCTAssertNil(built.cursorInVideo)
    let explicit = ManifestTrack(id: "video", kind: .video, file: "video.mp4", cursorInVideo: true)
    XCTAssertEqual(explicit.cursorInVideo, true)
    let m2 = RecordManifest(recordingId: "cursor1", tracks: [explicit])
    XCTAssertEqual(try ManifestCodec.decode(ManifestCodec.encode(m2)), m2)
  }

  func testPointerSidecarSpaceClicksKindAndVisibleRoundTrip() throws {
    let s = try PointerTrackCodec.decode(fixture("pointer-normalized"))
    XCTAssertEqual(s.coordinateSpace, "captureNormalized")
    XCTAssertEqual(s.coordinateSpace, PointerTrackSidecar.normalizedSpace)
    XCTAssertEqual(s.space, PointerSpace(kind: "display", widthPt: 1728, heightPt: 1117))
    XCTAssertEqual(s.sampleHz, 120)
    XCTAssertEqual(s.samples.count, 5)
    XCTAssertEqual(s.samples.filter { $0.visible == false }.count, 1)
    XCTAssertEqual(s.samples[2].visible, false)
    XCTAssertEqual(s.samples.filter { $0.kind == "iBeam" }.count, 1)
    XCTAssertEqual(s.samples[1].kind, "iBeam")
    XCTAssertEqual(s.clicks?.count, 2)
    XCTAssertEqual(s.clicks?[0].button, "left")
    XCTAssertNil(s.clicks?[1].button)
    XCTAssertEqual(s.problemCodes, [])
    XCTAssertEqual(try PointerTrackCodec.decode(PointerTrackCodec.encode(s)), s)

    XCTAssertEqual(PointerSample.cursorKinds,
                   ["arrow", "iBeam", "hand", "resizeHorizontal", "resizeVertical", "other"])

    // Missing optional keys are omitted on the wire.
    let minimal = PointerTrackSidecar(coordinateSpace: "captureNormalized",
                                      samples: [PointerSample(tNs: "0", x: 0.5, y: 0.5, event: .move)])
    let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: PointerTrackCodec.encode(minimal)) as? [String: Any])
    for key in ["space", "sampleHz", "clicks"] {
      XCTAssertNil(obj[key], "\(key) must be omitted when nil")
    }
    let samples = try XCTUnwrap(obj["samples"] as? [[String: Any]])
    XCTAssertNil(samples[0]["visible"])
    XCTAssertNil(samples[0]["kind"])

    // Missing keys inside the new nested types default rather than throwing.
    let sparse = Data("""
    {
      "schema": "monio.pointer",
      "coordinateSpace": "captureNormalized",
      "space": {},
      "clicks": [{}]
    }
    """.utf8)
    let decoded = try PointerTrackCodec.decode(sparse)
    XCTAssertEqual(decoded.space, PointerSpace(kind: "", widthPt: 0, heightPt: 0))
    XCTAssertEqual(decoded.clicks, [PointerClick(tNs: "", x: 0, y: 0, button: nil)])
    XCTAssertEqual(decoded.problemCodes, ["click_ns_invalid", "space_invalid"])
  }

  func testPointerSpaceAndClickProblems() throws {
    func codes(space: PointerSpace? = nil, clicks: [PointerClick]? = nil,
               samples: [PointerSample] = []) -> [String] {
      PointerTrackSidecar(coordinateSpace: "captureNormalized", samples: samples,
                          space: space, sampleHz: 120, clicks: clicks).problemCodes
    }
    XCTAssertEqual(codes(space: PointerSpace(kind: "display", widthPt: 1728, heightPt: 1117)), [])
    XCTAssertEqual(codes(space: PointerSpace(kind: "window", widthPt: 800, heightPt: 600)), [])
    XCTAssertEqual(codes(space: PointerSpace(kind: "synthetic", widthPt: 320, heightPt: 180)), [])
    XCTAssertEqual(codes(space: PointerSpace(kind: "unknownKind", widthPt: 800, heightPt: 600)), [],
                   "unknown space kind is kept verbatim, not a problem")
    for bad in [
      PointerSpace(kind: "display", widthPt: 0, heightPt: 600),
      PointerSpace(kind: "display", widthPt: -1, heightPt: 600),
      PointerSpace(kind: "display", widthPt: 800, heightPt: 0),
      PointerSpace(kind: "display", widthPt: 800, heightPt: -0.5),
      PointerSpace(kind: "display", widthPt: .nan, heightPt: 600),
      PointerSpace(kind: "display", widthPt: 800, heightPt: .infinity),
    ] {
      XCTAssertEqual(codes(space: bad), ["space_invalid"], "\(bad)")
    }

    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "0", x: 0, y: 0, button: "left")]), [])
    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "bad", x: 0.5, y: 0.5)]), ["click_ns_invalid"])
    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "", x: 0.5, y: 0.5)]), ["click_ns_invalid"])
    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "-25", x: 0.5, y: 0.5)]), [])
    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "0", x: .nan, y: 0.5)]), ["click_coord_invalid"])
    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "0", x: 0.5, y: .infinity)]), ["click_coord_invalid"])
    XCTAssertEqual(codes(clicks: [PointerClick(tNs: "x", x: .infinity, y: 0.5)]),
                   ["click_coord_invalid", "click_ns_invalid"])
    XCTAssertEqual(codes(space: PointerSpace(kind: "display", widthPt: 0, heightPt: 0),
                         clicks: [PointerClick(tNs: "x", x: .nan, y: 0)]),
                   ["click_coord_invalid", "click_ns_invalid", "space_invalid"])

    // kind is a closed vocabulary but an unknown value is kept, not a problem.
    let sample = PointerSample(tNs: "0", x: 0.5, y: 0.5, event: .move, visible: false, kind: "resizeDiagonal")
    XCTAssertEqual(codes(samples: [sample]), [])
    let encoded = try PointerTrackCodec.encode(PointerTrackSidecar(coordinateSpace: "captureNormalized", samples: [sample]))
    XCTAssertTrue(String(decoding: encoded, as: UTF8.self).contains("\"resizeDiagonal\""))
  }
}
