import XCTest
@testable import MonioRecorder
import MonioRecordManifest

final class PointerTrackWriterTests: XCTestCase {
  var dir: URL!
  override func setUpWithError() throws { dir = try makeTempDir() }
  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: dir) }

  func testDefaultsKeepKeysOffAndClicksOn() {
    let opts = PointerTrackOptions()
    XCTAssertEqual(opts.coordinateSpace, "display")
    XCTAssertTrue(opts.includeClicks)
    XCTAssertFalse(opts.includeKeys, "keyboard capture must default to false (D5)")

    let w = PointerTrackWriter(url: dir.appendingPathComponent("pointer.json"))
    XCTAssertTrue(w.includeClicks)
    XCTAssertFalse(w.includeKeys)
  }

  func testPauseAndResumeNeverAdvanceTimestampAndWriteAtomically() throws {
    let url = dir.appendingPathComponent("pointer.json")
    let w = PointerTrackWriter(url: url, coordinateSpace: "display", includeClicks: true, includeKeys: false)
    let s: UInt64 = 1_000_000_000

    XCTAssertTrue(w.append(x: 10, y: 20, event: .move, displayId: "1", hostNs: 10 * s))
    XCTAssertTrue(w.append(x: 12, y: 24, event: .down, button: "left", displayId: "1", hostNs: 10 * s + s / 2))

    w.pause(atHostNs: 11 * s)
    XCTAssertTrue(w.isPaused)
    XCTAssertFalse(w.append(x: 99, y: 99, event: .move, hostNs: 12 * s))
    XCTAssertFalse(w.append(x: 100, y: 100, event: .up, button: "left", hostNs: 15 * s))
    XCTAssertEqual(w.sampleCount, 2)

    w.resume(atHostNs: 16 * s) // paused 5s
    XCTAssertFalse(w.isPaused)
    XCTAssertTrue(w.append(x: 14, y: 28, event: .up, button: "left", displayId: "1", hostNs: 16 * s + 200_000_000))

    XCTAssertEqual(w.finish(), url)
    XCTAssertFalse(FileManager.default.fileExists(atPath: url.appendingPathExtension("tmp").path))

    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: url))
    XCTAssertEqual(sidecar.schema, "monio.pointer")
    XCTAssertEqual(sidecar.version, 1)
    XCTAssertEqual(sidecar.coordinateSpace, "display")
    XCTAssertTrue(sidecar.includeClicks)
    XCTAssertFalse(sidecar.includeKeys)
    XCTAssertEqual(sidecar.samples.map(\.tNs), ["0", "500000000", "1200000000"])
    XCTAssertEqual(sidecar.samples.map(\.event), [.move, .down, .up])
  }

  func testFiltersClicksAndKeysAccordingToOptions() {
    let url = dir.appendingPathComponent("filtered.json")
    let w = PointerTrackWriter(url: url, coordinateSpace: "window", includeClicks: false, includeKeys: false)
    let s: UInt64 = 1_000_000_000

    XCTAssertTrue(w.append(x: 1, y: 2, event: .move, hostNs: s))
    XCTAssertFalse(w.append(x: 1, y: 2, event: .down, button: "left", hostNs: s + 10))
    XCTAssertFalse(w.append(x: 1, y: 2, event: .up, button: "left", hostNs: s + 20))
    XCTAssertFalse(w.append(x: 1, y: 2, event: .other("keyDown"), hostNs: s + 30))
    XCTAssertTrue(w.append(x: 3, y: 4, event: .drag, button: "left", hostNs: s + 40))
    XCTAssertTrue(w.append(x: 3, y: 4, event: .scroll, hostNs: s + 50))
    XCTAssertEqual(w.sampleCount, 3)

    let optInKeys = PointerTrackWriter(url: dir.appendingPathComponent("keys.json"), coordinateSpace: "window", includeClicks: true, includeKeys: true)
    XCTAssertTrue(optInKeys.append(x: 0, y: 0, event: .other("keyDown"), hostNs: s))
    XCTAssertEqual(optInKeys.sampleCount, 1)
  }

  func testEnforcesBoundedMaxSamples() throws {
    let url = dir.appendingPathComponent("bounded.json")
    let w = PointerTrackWriter(url: url, coordinateSpace: "display", maxSamples: 5)
    for i in 0..<20 {
      let ok = w.append(x: Double(i), y: Double(i * 2), event: .move, hostNs: UInt64(i + 1) * 10_000_000)
      XCTAssertEqual(ok, i < 5)
    }
    XCTAssertEqual(w.sampleCount, 5)
    XCTAssertEqual(w.droppedSamples, 15)
    XCTAssertEqual(w.finish(), url)

    let decoded = try PointerTrackCodec.decode(Data(contentsOf: url))
    XCTAssertEqual(decoded.samples.count, 5)
    XCTAssertEqual(decoded.samples.last?.x, 4.0)
  }

  func testEmptyWriterFinishReturnsNilAndLeavesNoFile() {
    let url = dir.appendingPathComponent("empty-pointer.json")
    let w = PointerTrackWriter(url: url)
    XCTAssertNil(w.finish())
    XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
  }

  func testWritesSpaceHzVisibleAndKind() throws {
    let defaults = PointerTrackOptions()
    XCTAssertEqual(defaults.coordinateSpace, "display", "the default coordinate space is unchanged")
    XCTAssertNil(defaults.space)
    XCTAssertNil(defaults.sampleHz)

    let space = PointerSpace(kind: "display", widthPt: 1440, heightPt: 900)
    let opts = PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, includeKeys: false,
                                   space: space, sampleHz: 120)
    let url = dir.appendingPathComponent("normalized.json")
    let w = PointerTrackWriter(url: url, options: opts)
    let s: UInt64 = 1_000_000_000

    XCTAssertTrue(w.append(x: 0.25, y: 0.5, event: .move, hostNs: s, visible: nil, kind: "iBeam"))
    XCTAssertTrue(w.append(x: 1.0, y: 1.0, event: .move, hostNs: s + s / 2, visible: false))
    XCTAssertEqual(w.appendSample(mediaNs: 1_200_000_000, x: 0.4, y: 0.6, event: .drag, button: "left", visible: nil, kind: "hand"), true)

    XCTAssertEqual(w.finish(), url)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: url))
    XCTAssertEqual(sidecar.coordinateSpace, "captureNormalized")
    XCTAssertEqual(sidecar.space, space)
    XCTAssertEqual(sidecar.sampleHz, 120)
    XCTAssertNil(sidecar.clicks, "no clicks were recorded")

    XCTAssertEqual(sidecar.samples.count, 3)
    XCTAssertEqual(sidecar.samples[0].kind, "iBeam")
    XCTAssertNil(sidecar.samples[0].visible)
    XCTAssertEqual(sidecar.samples[1].visible, false)
    XCTAssertNil(sidecar.samples[1].kind)
    XCTAssertEqual(sidecar.samples[2].kind, "hand")
    XCTAssertEqual(sidecar.samples[2].event, .drag)
    XCTAssertEqual(sidecar.problemCodes, [], "the written sidecar has no problems")

    let raw = try String(contentsOf: url, encoding: .utf8)
    XCTAssertFalse(raw.contains("\"visible\" : null"), "nil visible is not encoded")
    XCTAssertFalse(raw.contains("\"kind\" : null"), "nil kind is not encoded")
  }

  func testClicksAreSortedAndIndependentOfSampleOrder() throws {
    let url = dir.appendingPathComponent("clicks.json")
    let w = PointerTrackWriter(url: url, coordinateSpace: PointerTrackSidecar.normalizedSpace)
    let s: UInt64 = 1_000_000_000

    XCTAssertTrue(w.append(x: 0.1, y: 0.2, event: .move, hostNs: s))
    XCTAssertTrue(w.appendClick(mediaNs: 1_500_000_000, x: 0.3, y: 0.4, button: "left"))
    XCTAssertTrue(w.append(x: 0.2, y: 0.3, event: .move, hostNs: s + 2 * s))
    // A click older than the last sample is still accepted: click times are in the past.
    XCTAssertTrue(w.appendClick(mediaNs: 500_000_000, x: 0.5, y: 0.6, button: "left"))
    XCTAssertEqual(w.sampleCount, 2)
    XCTAssertEqual(w.clickCount, 2)

    XCTAssertEqual(w.finish(), url)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: url))
    let clicks = try XCTUnwrap(sidecar.clicks)
    XCTAssertEqual(clicks.map(\.tNs), ["500000000", "1500000000"])
    XCTAssertEqual(clicks.map(\.x), [0.5, 0.3])
    XCTAssertEqual(clicks.map(\.y), [0.6, 0.4])
    XCTAssertEqual(clicks.map(\.button), ["left", "left"])
  }

  func testClicksRefusedWhenIncludeClicksIsFalse() throws {
    let url = dir.appendingPathComponent("noclicks.json")
    let w = PointerTrackWriter(url: url, coordinateSpace: "display", includeClicks: false, includeKeys: false)
    let s: UInt64 = 1_000_000_000
    XCTAssertTrue(w.append(x: 1, y: 2, event: .move, hostNs: s))
    XCTAssertFalse(w.appendClick(mediaNs: 500_000_000, x: 0.5, y: 0.5))
    XCTAssertEqual(w.clickCount, 0)

    let withClicks = PointerTrackWriter(url: dir.appendingPathComponent("clicks.json"))
    XCTAssertFalse(withClicks.appendClick(mediaNs: 1, x: .nan, y: 0.5), "non-finite coordinates are refused")
    XCTAssertFalse(withClicks.appendClick(mediaNs: 1, x: 0.5, y: .infinity), "non-finite coordinates are refused")
    XCTAssertEqual(withClicks.clickCount, 0)
    XCTAssertTrue(withClicks.appendClick(mediaNs: 1, x: 0.1, y: 0.2))
    XCTAssertEqual(withClicks.appendClick(mediaNs: 2, x: 0.1, y: 0.2), true, "no monotonic rule for clicks")
    XCTAssertEqual(withClicks.clickCount, 2)

    XCTAssertEqual(w.finish(), url)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: url))
    XCTAssertNil(sidecar.clicks)
  }
}
