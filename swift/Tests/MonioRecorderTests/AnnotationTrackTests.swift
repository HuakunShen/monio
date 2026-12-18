import XCTest
@testable import MonioRecorder
import MonioRecordManifest

final class AnnotationTrackTests: XCTestCase {
  var dir: URL!
  override func setUpWithError() throws { dir = try makeTempDir() }
  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: dir) }

  func testRecordSessionWritesAnnotationsJsonlAndSubtractsPauseGaps() throws {
    let clk = FakeNow()
    let opts = RecordOptions(
      video: true,
      fps: 30,
      annotationTrack: AnnotationTrackOptions(coordinateSpace: "display", compositingMode: .exclude)
    )
    let s = RecordSession(directory: dir, recordingId: "ann0001", options: opts, now: { clk.value })
    try s.start()

    let t0 = clk.value // 5_000_000_000
    let pb1 = try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 0))
    XCTAssertTrue(s.appendVideo(pb1, hostNs: t0))
    XCTAssertTrue(s.appendAnnotation(
      event: .upsert,
      sessionId: "s1",
      layerId: "l1",
      annotationId: "rect-1",
      revision: 1,
      shape: "rectangle",
      geometry: .object(["x": .number(0.1), "y": .number(0.1), "w": .number(0.2), "h": .number(0.2)]),
      hostNs: t0 + 200_000_000
    ))

    s.pause()
    clk.advance(sec: 5.0) // 5s paused gap -> now 10_000_000_000
    XCTAssertFalse(s.appendAnnotation(
      event: .upsert,
      sessionId: "s1",
      layerId: "l1",
      annotationId: "during-pause",
      revision: 1,
      shape: "laser",
      hostNs: t0 + 2_000_000_000
    ))

    s.resume()
    let pb2 = try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 1))
    XCTAssertTrue(s.appendVideo(pb2, hostNs: t0 + 5_100_000_000))
    XCTAssertTrue(s.appendAnnotation(
      event: .remove,
      sessionId: "s1",
      layerId: "l1",
      annotationId: "rect-1",
      revision: 2,
      hostNs: t0 + 5_250_000_000
    ))

    let res = s.stop(reason: "requested")
    XCTAssertEqual(res.state, .done)
    let rec = try XCTUnwrap(res.recURL)
    let manifest = try XCTUnwrap(res.manifest)
    let track = try XCTUnwrap(manifest.tracks.first(where: { $0.kind == .annotation }))
    XCTAssertEqual(track.file, "annotations.jsonl")
    XCTAssertEqual(track.annotationCompositing, "exclude")
    XCTAssertEqual(track.sampleCount, 2)

    let loaded = try AnnotationTrackReader.read(from: rec.appendingPathComponent("annotations.jsonl"))
    XCTAssertEqual(loaded.count, 2)
    XCTAssertEqual(loaded[0].mediaNs, 200_000_000)
    XCTAssertEqual(loaded[0].event, .upsert)
    XCTAssertEqual(loaded[0].annotationId, "rect-1")
    // (t0 + 5.25s) - t0 - 5.0s paused = 0.25s (250_000_000 ns)
    XCTAssertEqual(loaded[1].mediaNs, 250_000_000)
    XCTAssertEqual(loaded[1].event, .remove)
  }

  func testBurnInCompositingModeRoundTripsThroughManifest() throws {
    let clk = FakeNow()
    let opts = RecordOptions(
      video: true,
      fps: 30,
      annotationTrack: AnnotationTrackOptions(coordinateSpace: "display", compositingMode: .burnIn)
    )
    let s = RecordSession(directory: dir, recordingId: "ann0002", options: opts, now: { clk.value })
    try s.start()
    let pb = try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 0))
    XCTAssertTrue(s.appendVideo(pb, hostNs: clk.value))
    let res = s.stop()
    let rec = try XCTUnwrap(res.recURL)
    let decoded = try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json")))
    let track = try XCTUnwrap(decoded.tracks.first(where: { $0.kind == .annotation }))
    XCTAssertEqual(track.annotationCompositing, "burn-in")
  }
}
