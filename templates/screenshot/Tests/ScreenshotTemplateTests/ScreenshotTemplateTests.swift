import CoreGraphics
import Foundation
import MonioHostHandle
import MonioPermissionKit
import MonioPicker
import MonioPickerUI
import XCTest
@testable import ScreenshotTemplate

// MARK: helpers

/// A fixed 40x30 BGRA image with a known pattern. No randomness, no screen.
private func fixedPixels(width: Int = 40, height: Int = 30) -> Data {
  var data = Data(count: width * height * 4)
  data.withUnsafeMutableBytes { raw in
    let p = raw.bindMemory(to: UInt8.self)
    for y in 0..<height {
      for x in 0..<width {
        let o = (y * width + x) * 4
        p[o] = UInt8((x * 6) % 256)           // B
        p[o + 1] = UInt8((y * 8) % 256)       // G
        p[o + 2] = UInt8(((x + y) * 4) % 256) // R
        p[o + 3] = 255
      }
    }
  }
  return data
}

private func solid(width: Int, height: Int, r: UInt8, g: UInt8, b: UInt8) -> Data {
  var data = Data(count: width * height * 4)
  data.withUnsafeMutableBytes { raw in
    let p = raw.bindMemory(to: UInt8.self)
    for i in 0..<(width * height) { p[i * 4] = b; p[i * 4 + 1] = g; p[i * 4 + 2] = r; p[i * 4 + 3] = 255 }
  }
  return data
}

/// A 1440x900 point display at 2x: 2880x1800 pixels.
private let display2x = DisplayGeometry(
  displayID: 1, globalFrame: CGRect(x: 0, y: 0, width: 1440, height: 900), pixelWidth: 2880, pixelHeight: 1800)

/// Drives a real PickerSession with the synthetic provider and the template's own auto-select inputs.
private func commitShot(autoSelect: CGRect, display: DisplayGeometry = display2x) async throws -> (Shot, FrozenFrame) {
  let provider = SyntheticFrameProvider()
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
  let retained = await session.retainedFrameCount
  XCTAssertEqual(retained, 0, "terminal session releases frames")
  let frame = try await provider.freeze(displays: [display])[0]  // deterministic: same bytes as the frozen one
  return (shot, frame)
}

private func pixel(_ bgra: Data, width: Int, x: Int, y: Int) -> [UInt8] {
  let o = (y * width + x) * 4
  return [bgra[o + 2], bgra[o + 1], bgra[o]]  // r, g, b
}

// MARK: digest (consumer 2)

final class DigestTests: XCTestCase {
  func testDigestIsDeterministicOnFixedShot() throws {
    let a = try XCTUnwrap(Digest.compute(bgra: fixedPixels(), width: 40, height: 30))
    let b = try XCTUnwrap(Digest.compute(bgra: fixedPixels(), width: 40, height: 30))
    XCTAssertEqual(a, b)
    XCTAssertEqual(try Digest.json(a), try Digest.json(b), "JSON bytes are stable too")
    XCTAssertEqual(a.sha256, "de8713a20a01d46f5ef0f95f8c15adc1a25925f86cbd4bda4d50d546cd4605c5")
    XCTAssertEqual(a.width, 40)
    XCTAssertEqual(a.height, 30)
    XCTAssertEqual(a.luminanceGrid.count, 16)
    XCTAssertTrue(a.luminanceGrid.allSatisfy { $0.count == 16 })
  }

  func testSolidColourMeanAndGrid() throws {
    let d = try XCTUnwrap(Digest.compute(bgra: solid(width: 32, height: 32, r: 255, g: 0, b: 0), width: 32, height: 32))
    XCTAssertEqual(d.meanR, 255); XCTAssertEqual(d.meanG, 0); XCTAssertEqual(d.meanB, 0)
    // Rec. 709: 0.2126 * 255 = 54.2 -> 54
    XCTAssertTrue(d.luminanceGrid.joined().allSatisfy { $0 == 54 })
  }

  func testDigestRejectsWrongByteCountAndHandlesTinyImages() throws {
    XCTAssertNil(Digest.compute(bgra: Data(count: 10), width: 4, height: 4))
    XCTAssertNil(Digest.compute(bgra: Data(), width: 0, height: 0))
    XCTAssertNotNil(Digest.compute(bgra: solid(width: 3, height: 2, r: 9, g: 9, b: 9), width: 3, height: 2))
  }

  func testDigestOfPNGMatchesDigestOfPixels() throws {
    let stored = StoredShot(id: "t", pixelWidth: 40, pixelHeight: 30, bgra: fixedPixels())
    let png = try XCTUnwrap(stored.pngData())
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("digest-\(getpid()).png")
    try png.write(to: url)
    defer { try? FileManager.default.removeItem(at: url) }
    let fromPNG = try Digest.compute(pngAt: url)
    let fromPixels = try XCTUnwrap(Digest.compute(bgra: fixedPixels(), width: 40, height: 30))
    XCTAssertEqual(fromPNG, fromPixels, "headless digest of the saved PNG equals the in-memory digest")
  }
}

// MARK: annotate (consumer 1)

final class AnnotateTests: XCTestCase {
  private func black(_ w: Int = 100, _ h: Int = 80) -> StoredShot {
    StoredShot(id: "b", pixelWidth: w, pixelHeight: h, bgra: solid(width: w, height: h, r: 0, g: 0, b: 0))
  }

  func testShapesRenderToNonEmptyPNG() throws {
    let png = try XCTUnwrap(AnnotationRenderer.renderPNG(
      shot: black(), shapes: [.rectangle(CGRect(x: 10, y: 10, width: 50, height: 30)),
                              .arrow(from: CGPoint(x: 5, y: 70), to: CGPoint(x: 90, y: 70))]))
    XCTAssertGreaterThan(png.count, 100)
    XCTAssertEqual(Array(png.prefix(4)), [0x89, 0x50, 0x4E, 0x47], "PNG signature")
    let decoded = try XCTUnwrap(PNGCodec.decodeBGRA(png))
    XCTAssertEqual(decoded.width, 100); XCTAssertEqual(decoded.height, 80)
  }

  func testRectanglePixelAtExpectedPosition() throws {
    // y grows downward. Stroke width 4 is centred on the edge, so the left edge covers x 8..11.
    let png = try XCTUnwrap(AnnotationRenderer.renderPNG(
      shot: black(), shapes: [.rectangle(CGRect(x: 10, y: 10, width: 50, height: 30))], lineWidth: 4))
    let d = try XCTUnwrap(PNGCodec.decodeBGRA(png))
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 10, y: 25), [255, 46, 46], "on the left edge: red")
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 35, y: 10), [255, 46, 46], "on the top edge (top-down y)")
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 35, y: 25), [0, 0, 0], "inside the rectangle: untouched")
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 80, y: 70), [0, 0, 0], "outside: untouched")
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 35, y: 40), [255, 46, 46], "bottom edge at y 40, not mirrored")
  }

  func testArrowTouchesItsLine() throws {
    let png = try XCTUnwrap(AnnotationRenderer.renderPNG(
      shot: black(), shapes: [.arrow(from: CGPoint(x: 5, y: 40), to: CGPoint(x: 90, y: 40))], lineWidth: 4))
    let d = try XCTUnwrap(PNGCodec.decodeBGRA(png))
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 40, y: 40)[0], 255)
    XCTAssertEqual(pixel(d.bgra, width: d.width, x: 40, y: 5), [0, 0, 0])
  }

  func testFitMappingRoundTrips() {
    let fit = FitMapping(imageSize: CGSize(width: 200, height: 100), container: CGSize(width: 400, height: 400))
    XCTAssertEqual(fit.scale, 2)
    XCTAssertEqual(fit.origin, CGPoint(x: 0, y: 100))
    let p = CGPoint(x: 37, y: 61)
    let back = fit.toImage(fit.toView(p))
    XCTAssertEqual(back.x, p.x, accuracy: 1e-9); XCTAssertEqual(back.y, p.y, accuracy: 1e-9)
  }

  @MainActor func testModelUndoAndDraft() {
    let m = AnnotationModel()
    m.drag(from: CGPoint(x: 5, y: 5), to: CGPoint(x: 1, y: 9))
    m.commitDraft()
    XCTAssertEqual(m.shapes, [.rectangle(CGRect(x: 1, y: 5, width: 4, height: 4))])
    m.undo()
    XCTAssertTrue(m.shapes.isEmpty)
  }
}

// MARK: coordinate convention (pinned)

final class CoordinateConventionTests: XCTestCase {
  func testAutoSelectIsParsedAsAppKitGlobalPoints() {
    XCTAssertEqual(SelectionConvention.parse("100,100,300,200"), CGRect(x: 100, y: 100, width: 300, height: 200))
    XCTAssertNil(SelectionConvention.parse("100,100,0,200"))
    XCTAssertNil(SelectionConvention.parse("1,2,3"))
    let inputs = SelectionConvention.inputs(for: CGRect(x: 100, y: 100, width: 300, height: 200))
    XCTAssertEqual(inputs, [.pointerDown(CGPoint(x: 100, y: 100)), .pointerMoved(CGPoint(x: 400, y: 300)),
                            .pointerUp(CGPoint(x: 400, y: 300)), .key(36)])
  }

  /// Bottom-left origin: y=100 is 100 points ABOVE the bottom edge, so on a 900 pt display the region's
  /// top edge (y=300) is 600 pt below the top: pixel row 1200 at 2x.
  func testGeometryMapsBottomLeftPointsToTopDownPixels() {
    let px = display2x.globalRectToPixelRect(CGRect(x: 100, y: 100, width: 300, height: 200))
    XCTAssertEqual(px, CGRect(x: 200, y: 1200, width: 600, height: 400))
    // A region touching the top of the display lands on pixel row 0.
    let top = display2x.globalRectToPixelRect(CGRect(x: 0, y: 700, width: 100, height: 200))
    XCTAssertEqual(top.minY, 0)
  }

  func testSessionCropComesFromTheTopDownPixelRow() async throws {
    let (shot, frame) = try await commitShot(autoSelect: CGRect(x: 100, y: 100, width: 300, height: 200))
    XCTAssertEqual(shot.selection.rectInPoints, CGRect(x: 100, y: 100, width: 300, height: 200))
    XCTAssertEqual(shot.selection.rectInPixels, CGRect(x: 200, y: 1200, width: 600, height: 400))
    XCTAssertEqual(shot.pixelWidth, 600); XCTAssertEqual(shot.pixelHeight, 400)
    // First pixel of the crop is frame pixel (200, 1200); last is (799, 1599).
    XCTAssertEqual(pixel(shot.bytes, width: 600, x: 0, y: 0), pixel(frame.bytes, width: 2880, x: 200, y: 1200))
    XCTAssertEqual(pixel(shot.bytes, width: 600, x: 599, y: 399), pixel(frame.bytes, width: 2880, x: 799, y: 1599))
  }
}

// MARK: ShotStore

final class ShotStoreTests: XCTestCase {
  @MainActor func testStoreKeepsBytesAfterSessionAndFramesAreGone() async throws {
    let (shot, _) = try await commitShot(autoSelect: CGRect(x: 100, y: 100, width: 300, height: 200))
    let store = ShotStore()
    let kept = store.keep(shot, synthetic: true)
    XCTAssertEqual(kept.bgra, shot.bytes)
    XCTAssertTrue(kept.synthetic)
    XCTAssertEqual(store.latest?.pixelWidth, 600)
    XCTAssertNotNil(store.latest?.pngData())
  }

  @MainActor func testStoreKeepsBytesAfterSourceHostIsGone() async throws {
    guard let bin = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !bin.isEmpty else {
      throw XCTSkip("MONIO_HOST_BIN unset: the real-host variant is skipped (the empty-dir script sets it)")
    }
    let root = URL(fileURLWithPath: ProcessInfo.processInfo.environment["MONIO_RUNTIME_ROOT"]
                   ?? NSTemporaryDirectory()).appendingPathComponent("ss-test-\(getpid())")
    let dir = try HostBootstrap.makeRuntimeDir(root: root)
    defer { try? FileManager.default.removeItem(at: root) }
    let host = try HostHandle.start(HostOptions(hostBinary: URL(fileURLWithPath: bin), runtimeDir: dir,
                                                extraArguments: ["--synthetic"]))
    let pid = host.pid
    let (shot, _) = try await commitShot(autoSelect: CGRect(x: 100, y: 100, width: 300, height: 200))
    let store = ShotStore()
    let kept = store.keep(shot, synthetic: true)
    try host.stop()
    XCTAssertFalse(host.isRunning)
    XCTAssertEqual(kill(pid, 0), -1, "the host child is gone")
    XCTAssertEqual(store.latest?.bgra, kept.bgra)
    XCTAssertEqual(store.latest?.bgra.count, 600 * 400 * 4)
  }
}

// MARK: shell pieces

private final class CountingProbe: PermissionProbing {
  var reads = 0, requests = 0, opened: [MonioPermission] = []
  var status: PermissionState = .notDetermined
  func readFreeStatuses() -> [MonioPermission: PermissionState] { [:] }
  func readFreeStatus(for permission: MonioPermission) -> PermissionState { reads += 1; return status }
  func request(_ permission: MonioPermission) async -> PermissionState { requests += 1; return .granted }
  func openSettings(for permission: MonioPermission) { opened.append(permission) }
}

final class ShellTests: XCTestCase {
  @MainActor func testPermissionGateNeverRequests() {
    let probe = CountingProbe()
    let gate = PermissionGate(probe: probe)
    gate.refresh(); gate.refresh()
    XCTAssertEqual(probe.reads, 2)
    XCTAssertEqual(probe.requests, 0)
    XCTAssertFalse(gate.isGranted)
    gate.openSettings()
    XCTAssertEqual(probe.opened, [.screenRecording])
    XCTAssertEqual(probe.requests, 0)
    probe.status = .granted
    gate.refresh()
    XCTAssertTrue(gate.isGranted)
  }

  func testSourceChoiceNeverPicksRealWithoutPermission() {
    XCTAssertEqual(CaptureFlow.chooseSource(forceSynthetic: false, permissionGranted: true), .screenCaptureKit)
    XCTAssertTrue(CaptureFlow.chooseSource(forceSynthetic: false, permissionGranted: false).isSynthetic)
    XCTAssertTrue(CaptureFlow.chooseSource(forceSynthetic: true, permissionGranted: true).isSynthetic)
  }

  func testOptionsParse() throws {
    let o = try LaunchOptions.parse(["x", "--synthetic", "--auto-select", "100,100,300,200", "--out", "a.png",
                                     "--digest-out", "d.json", "--quit-after-pick"])
    XCTAssertTrue(o.synthetic && o.quitAfterPick && o.autoPick)
    XCTAssertEqual(o.autoSelect, CGRect(x: 100, y: 100, width: 300, height: 200))
    XCTAssertEqual(o.out, "a.png"); XCTAssertEqual(o.digestOut, "d.json")
    XCTAssertEqual(try LaunchOptions.parse(["x", "--headless-digest", "p.png"]).headlessDigest, "p.png")
    XCTAssertThrowsError(try LaunchOptions.parse(["x", "--nope"]))
    XCTAssertThrowsError(try LaunchOptions.parse(["x", "--auto-select", "1,2"]))
  }

  func testHostBinaryLookup() throws {
    XCTAssertEqual(HostBootstrap.locateHostBinary(environment: ["MONIO_HOST_BIN": "/x/monio-host"],
                                                  bundleURL: URL(fileURLWithPath: "/nope"))?.path, "/x/monio-host")
    XCTAssertNil(HostBootstrap.locateHostBinary(environment: [:], bundleURL: URL(fileURLWithPath: "/nope")))
  }

  @MainActor func testHostExitDropsStateButNotShots() async throws {
    let host = HostBootstrap()
    let store = ShotStore()
    store.keep(try await commitShot(autoSelect: CGRect(x: 100, y: 100, width: 300, height: 200)).0, synthetic: true)
    host.hostEvent(.exited(status: .signaled(signal: 9)))
    XCTAssertNotNil(host.banner)
    if case .dropped = host.state {} else { XCTFail("state should be dropped") }
    host.hostEvent(.restarted(generation: 2))
    XCTAssertEqual(host.generation, 2)
    XCTAssertNotNil(store.latest, "restart handling never touches the app's own screenshots")
  }

  func testHostDescribeSummary() {
    let reply: [String: Any] = ["build": ["version": "0.1"], "groups": [
      ["id": "screen", "state": "available"], ["id": "audio", "state": "notCompiledIn"]]]
    XCTAssertEqual(HostSummary.parse(reply), HostSummary(version: "0.1", availableGroups: ["screen"]))
    XCTAssertNil(HostSummary.parse(["nope": 1]))
  }
}
