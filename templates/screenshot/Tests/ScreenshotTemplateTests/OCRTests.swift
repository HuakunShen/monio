import CoreGraphics
import Foundation
import MonioHostHandle
import MonioPicker
import MonioPickerUI
import XCTest
@testable import ScreenshotTemplate

// Consumer 3 (OCR). Recognition is REAL Apple Vision on this machine; the frames for the
// synthetic end-to-end tests are SIMULATED (SyntheticFrameProvider), as everywhere in this template.

private struct FixedFrames: FrameProvider {
  let frames: [FrozenFrame]
  func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame] { frames }
}

/// Drives a real PickerSession with the template's own auto-select inputs and returns the committed Shot.
private func pickRegion(provider: any FrameProvider, display: DisplayGeometry, autoSelect: CGRect) async throws -> Shot {
  let session = PickerSession(timeout: 60)
  await session.begin(displays: [display], provider: provider)
  for input in SelectionConvention.inputs(for: autoSelect) {
    switch input {
    case .pointerDown(let p): await session.pointerDown(at: p)
    case .pointerMoved(let p): await session.pointerMoved(to: p)
    case .pointerUp(let p): await session.pointerUp(at: p)
    case .key: break
    }
  }
  guard case .committed(let shot)? = await session.commit() else {
    XCTFail("session did not commit")
    throw CocoaError(.userCancelled)
  }
  return shot
}

/// A 1440x900 point display at 2x: 2880x1800 pixels (same geometry as the picker tests).
private let display2x = DisplayGeometry(
  displayID: 1, globalFrame: CGRect(x: 0, y: 0, width: 1440, height: 900), pixelWidth: 2880, pixelHeight: 1800)

/// The fixture as a 1x display: points equal pixels, so the AppKit point rect maps 1:1 to top-down rows.
private let fixtureDisplay = DisplayGeometry(
  displayID: 7, globalFrame: CGRect(x: 0, y: 0, width: 600, height: 400), pixelWidth: 600, pixelHeight: 400)

private func line(_ result: OCRResult, containing word: String) -> OCRLine? {
  result.lines.first { $0.text.lowercased().contains(word.lowercased()) }
}

private func fixtureResult() throws -> OCRResult {
  try OCRConsumer.recognize(cgImage: try XCTUnwrap(OCRFixture.makeImage()))
}

final class OCRTests: XCTestCase {
  // 1
  func testFixtureFindsTheExpectedWords() throws {
    let result = try fixtureResult()
    for word in ["MONIO", "OCR", "12345", "Hello", "Kunkun"] {
      let found = try XCTUnwrap(line(result, containing: word), "no line contains \(word); lines: \(result.lines.map(\.text))")
      XCTAssertGreaterThan(found.confidence, 0.5, "\(word) confidence")
    }
    XCTAssertTrue(result.fullText.lowercased().contains("hello kunkun"), result.fullText)
  }

  // 2 (the negative control breaks the y flip here)
  func testBoxesAreInsideTheImageAndOrderedTopToBottom() throws {
    let result = try fixtureResult()
    XCTAssertFalse(result.lines.isEmpty)
    for l in result.lines {
      XCTAssertGreaterThanOrEqual(l.box.x, 0)
      XCTAssertGreaterThanOrEqual(l.box.y, 0)
      XCTAssertGreaterThan(l.box.width, 0)
      XCTAssertGreaterThan(l.box.height, 0)
      XCTAssertLessThanOrEqual(l.box.x + l.box.width, 1 + 1e-6)
      XCTAssertLessThanOrEqual(l.box.y + l.box.height, 1 + 1e-6)
    }
    XCTAssertEqual(result.lines.map(\.box.y), result.lines.map(\.box.y).sorted(), "top-to-bottom order")
    let monio = try XCTUnwrap(line(result, containing: "monio"))
    let hello = try XCTUnwrap(line(result, containing: "hello"))
    // Top-left origin: the first line sits in the upper half of the 600x400 image, the second in the lower half.
    XCTAssertLessThan(monio.box.y, 0.5, "top-left origin: MONIO line is near the top")
    XCTAssertGreaterThan(hello.box.y, 0.5, "top-left origin: Hello line is near the bottom")
    XCTAssertLessThan(monio.box.x, 0.2, "left-to-right: text starts at x=40 px of 600")
  }

  // 3
  func testBlankImageHasNoLinesAndDoesNotCrash() throws {
    let result = try OCRConsumer.recognize(bgra: OCRFixture.whiteBGRA(width: 300, height: 200), width: 300, height: 200)
    XCTAssertEqual(result.lines, [])
    XCTAssertEqual(result.fullText, "")
  }

  // 4
  func testTinyImagesAreRefusedWithATypedError() throws {
    XCTAssertThrowsError(try OCRConsumer.recognize(bgra: Data(count: 7 * 50 * 4), width: 7, height: 50)) { error in
      XCTAssertEqual(error as? OCRError, .imageTooSmall(width: 7, height: 50))
    }
    XCTAssertThrowsError(try OCRConsumer.recognize(bgra: Data(count: 50 * 4 * 4), width: 50, height: 4)) { error in
      XCTAssertEqual(error as? OCRError, .imageTooSmall(width: 50, height: 4))
    }
    XCTAssertNoThrow(try OCRConsumer.recognize(bgra: OCRFixture.whiteBGRA(width: 8, height: 8), width: 8, height: 8))
  }

  // 5
  func testOrderIsDeterministicAcrossRuns() throws {
    let a = try fixtureResult()
    let b = try fixtureResult()
    XCTAssertEqual(a.lines, b.lines)
    XCTAssertEqual(a.fullText, b.fullText)
    XCTAssertEqual(a.lines.map(\.text), b.lines.map(\.text))
  }

  // 6
  func testJSONRoundTripKeepsEveryField() throws {
    let result = try fixtureResult()
    let data = try OCRConsumer.json(result)
    let text = String(decoding: data, as: UTF8.self)
    for key in ["\"lines\"", "\"text\"", "\"confidence\"", "\"box\"", "\"fullText\"", "\"languageHint\"", "\"durationMs\""] {
      XCTAssertTrue(text.contains(key), "JSON has \(key)")
    }
    XCTAssertEqual(try JSONDecoder().decode(OCRResult.self, from: data), result)
    XCTAssertEqual(result.languageHint, "en-US")
  }

  // 7
  func testHeadlessCLIOverAFileMatchesTheInProcessResult() throws {
    let dir = try OCRFixture.makeWorkDir()
    defer { try? FileManager.default.removeItem(at: dir) }
    let png = dir.appendingPathComponent("fixture.png")
    try OCRFixture.writePNG(try XCTUnwrap(OCRFixture.makeImage()), to: png)
    let out = dir.appendingPathComponent("ocr.json")
    let binary = ProcessInfo.processInfo.environment["MONIO_OCR_CLI"].map { URL(fileURLWithPath: $0) }
      ?? Bundle(for: OCRTests.self).bundleURL.deletingLastPathComponent().appendingPathComponent("ScreenshotTemplate")
    XCTAssertTrue(FileManager.default.isExecutableFile(atPath: binary.path), "CLI binary built by swift test: \(binary.path)")
    let process = Process()
    process.executableURL = binary
    process.arguments = ["--headless-ocr", png.path, "--ocr-out", out.path]
    let exited = DispatchSemaphore(value: 0)
    process.terminationHandler = { _ in exited.signal() }
    try process.run()
    // Hard timeout: a regression must fail, never hang the run. The child is killed on expiry.
    if exited.wait(timeout: .now() + 60) == .timedOut {
      process.terminate()
      _ = exited.wait(timeout: .now() + 5)
      XCTFail("headless OCR did not exit within 60 s")
      return
    }
    XCTAssertEqual(process.terminationStatus, 0)
    let fromCLI = try JSONDecoder().decode(OCRResult.self, from: Data(contentsOf: out))
    let inProcess = try fixtureResult()
    XCTAssertEqual(fromCLI.lines, inProcess.lines, "headless CLI over the PNG equals the in-process OCR")
    XCTAssertEqual(fromCLI.fullText, inProcess.fullText)
  }

  // 8
  func testPNGFileAndPixelsGiveTheSameLines() throws {
    let dir = try OCRFixture.makeWorkDir()
    defer { try? FileManager.default.removeItem(at: dir) }
    let png = dir.appendingPathComponent("fixture.png")
    try OCRFixture.writePNG(try XCTUnwrap(OCRFixture.makeImage()), to: png)
    let fromFile = try OCRConsumer.recognize(pngAt: png)
    let fromPixels = try OCRConsumer.recognize(bgra: try XCTUnwrap(OCRFixture.bgra()), width: 600, height: 400)
    XCTAssertEqual(fromFile.lines, fromPixels.lines)
  }

  // 9
  func testRegionCropThenOCRFindsOnlyTheSecondLine() async throws {
    let bgra = try XCTUnwrap(OCRFixture.bgra())
    let frame = FrozenFrame(id: "fixture", displayID: 7, pixelWidth: 600, pixelHeight: 400, bytes: bgra)
    // Top-down pixel rect x 20, y 240, 400x100 (covers the second line, not the first):
    // AppKit points, bottom-left origin: y = 400 - (240 + 100) = 60.
    let shot = try await pickRegion(provider: FixedFrames(frames: [frame]), display: fixtureDisplay,
                                    autoSelect: CGRect(x: 20, y: 60, width: 400, height: 100))
    XCTAssertEqual(shot.selection.rectInPixels, CGRect(x: 20, y: 240, width: 400, height: 100))
    XCTAssertEqual(shot.pixelWidth, 400)
    XCTAssertEqual(shot.pixelHeight, 100)
    let result = try OCRConsumer.recognize(shot: StoredShot(copying: shot, synthetic: false))
    XCTAssertFalse(result.lines.isEmpty, "the second line is found in the crop")
    XCTAssertNil(line(result, containing: "monio"), "the first line is outside the crop")
    XCTAssertNotNil(line(result, containing: "hello"))
    for l in result.lines {
      XCTAssertTrue(l.text.lowercased().contains("hello") || l.text.lowercased().contains("kunkun"), l.text)
    }
  }

  // 10 (SIMULATED frames with REAL Vision): the grid labels are "x,y" pixel coordinates.
  func testSyntheticFramesGridLabelIsReadByVision() async throws {
    let shot = try await pickRegion(provider: SyntheticFrameProvider(), display: display2x,
                                    autoSelect: CGRect(x: 100, y: 100, width: 300, height: 200))
    let result = try OCRConsumer.recognize(shot: StoredShot(copying: shot, synthetic: true))
    let hasLabel = result.lines.contains { $0.text.range(of: #"\d{3,}"#, options: .regularExpression) != nil }
    XCTAssertTrue(hasLabel, "a numeric label token in \(result.lines.map(\.text))")
  }

  // 11 (SIMULATED frames through the real synthetic host, REAL Vision). Skips without MONIO_HOST_BIN; the script sets it.
  @MainActor func testOCRAfterRealSyntheticHostStopsCleanly() async throws {
    guard let bin = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !bin.isEmpty else {
      throw XCTSkip("MONIO_HOST_BIN unset: the real-host variant is skipped (the empty-dir script sets it)")
    }
    let root = URL(fileURLWithPath: ProcessInfo.processInfo.environment["MONIO_RUNTIME_ROOT"]
                   ?? NSTemporaryDirectory()).appendingPathComponent("ocr-host-\(getpid())")
    let dir = try HostBootstrap.makeRuntimeDir(root: root)
    defer { try? FileManager.default.removeItem(at: root) }
    let host = try HostHandle.start(HostOptions(hostBinary: URL(fileURLWithPath: bin), runtimeDir: dir,
                                                extraArguments: ["--synthetic"]))
    let pid = host.pid
    let shot = try await pickRegion(provider: SyntheticFrameProvider(), display: display2x,
                                    autoSelect: CGRect(x: 100, y: 100, width: 300, height: 200))
    let store = ShotStore()
    let kept = store.keep(shot, synthetic: true)
    let result = try OCRConsumer.recognize(shot: kept)
    try host.stop()
    XCTAssertFalse(host.isRunning)
    XCTAssertEqual(kill(pid, 0), -1, "the host child is gone")
    XCTAssertTrue(result.lines.contains { $0.text.range(of: #"\d{3,}"#, options: .regularExpression) != nil },
                  "numeric label after the host round trip: \(result.lines.map(\.text))")
  }

  // 12
  func testStoredShotGivesTheSameLinesAsTheRawPixels() throws {
    let bgra = try XCTUnwrap(OCRFixture.bgra())
    let stored = StoredShot(id: "fixture", pixelWidth: 600, pixelHeight: 400, bgra: bgra)
    XCTAssertEqual(try OCRConsumer.recognize(shot: stored).lines, try fixtureResult().lines)
  }

  // 13
  func testWrongByteCountIsAnInvalidPixelsError() {
    XCTAssertThrowsError(try OCRConsumer.recognize(bgra: Data(count: 10), width: 8, height: 8)) { error in
      XCTAssertEqual(error as? OCRError, .invalidPixels)
    }
  }

  // 14
  func testOCRFlagsParse() throws {
    let o = try LaunchOptions.parse(["x", "--synthetic", "--auto-select", "100,100,300,200", "--out", "shot.png",
                                     "--ocr-out", "ocr.json", "--quit-after-pick"])
    XCTAssertEqual(o.ocrOut, "ocr.json")
    XCTAssertNil(o.headlessOCR)
    let headless = try LaunchOptions.parse(["x", "--headless-ocr", "p.png", "--ocr-out", "o.json"])
    XCTAssertEqual(headless.headlessOCR, "p.png")
    XCTAssertEqual(headless.ocrOut, "o.json")
    XCTAssertThrowsError(try LaunchOptions.parse(["x", "--ocr-out"]))
  }
}
