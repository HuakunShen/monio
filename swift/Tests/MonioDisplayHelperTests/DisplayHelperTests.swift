import CoreGraphics
import Foundation
import ImageIO
import XCTest

@testable import MonioDisplayHelper

// Fake capturer: three displays, pattern pixel (x, y) of display D = BGRA(tag(D), y & 255, x & 255, 255) in DISPLAY-LOCAL pixels.
final class FakeCapturer: DisplayCapturer {
  var captureCalls = 0
  var displayCalls = 0
  let list: [DisplayDesc] = [
    DisplayDesc(id: 1, x: 0, y: 0, w: 1440, h: 900, pixelWidth: 2880, pixelHeight: 1800, primary: true),
    DisplayDesc(id: 2, x: -1920, y: 0, w: 1920, h: 1080, pixelWidth: 1920, pixelHeight: 1080, primary: false),
    DisplayDesc(id: 3, x: 1440, y: 0, w: 100, h: 60, pixelWidth: 150, pixelHeight: 90, primary: false),  // scale 1.5
  ]
  func displays() throws -> [DisplayDesc] { displayCalls += 1; return list }
  static func tag(_ id: UInt32) -> UInt8 { id == 1 ? 0x40 : id == 2 ? 0x80 : 0xC0 }
  static func pixel(_ id: UInt32, _ x: Int, _ y: Int) -> [UInt8] { [tag(id), UInt8(y & 255), UInt8(x & 255), 255] }
  func capture(display: DisplayDesc, region: PixelRegion) throws -> RawImage {
    captureCalls += 1
    var px = [UInt8]()
    for row in 0..<region.h { for col in 0..<region.w { px += Self.pixel(display.id, region.x + col, region.y + row) } }
    return RawImage(width: region.w, height: region.h, bgra: px)
  }
}

struct Perm: ScreenPermission { let granted: Bool; func screenRecordingGranted() -> Bool { granted } }

/// Encoder stub: size depends on quality, so the maxBytes loop is observable.
final class SizedEncoder: ImageEncoder {
  var qualities: [Double] = []
  let sizeFor: (Double) -> Int
  init(_ f: @escaping (Double) -> Int) { sizeFor = f }
  func encode(_ image: RawImage, format: ImageFormat, quality: Double) throws -> Data {
    qualities.append(quality); return Data(count: sizeFor(quality))
  }
}

final class Out { var lines: [[String: Any]] = []
  func add(_ d: Data) { if let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] { lines.append(o) } }
  var last: [String: Any] { lines.last ?? [:] }
}

func makeCore(granted: Bool = true, cap: FakeCapturer = FakeCapturer(), enc: ImageEncoder = ImageIOEncoder()) -> (DisplayHelperCore, Out, FakeCapturer) {
  let out = Out()
  return (DisplayHelperCore(capturer: cap, permission: Perm(granted: granted), encoder: enc, send: { out.add($0) }), out, cap)
}

func send(_ core: DisplayHelperCore, _ o: [String: Any]) { core.handle(line: try! JSONSerialization.data(withJSONObject: o)) }

func cap(_ id: String, _ region: [String: Int]? = nil, format: String = "png", maxBytes: Int = 180_000) -> [String: Any] {
  var o: [String: Any] = ["id": 7, "cmd": "capture", "displayId": id, "format": format, "maxBytes": maxBytes]
  if let region { o["region"] = region }
  return o
}

func r(_ x: Int, _ y: Int, _ w: Int, _ h: Int) -> [String: Int] { ["x": x, "y": y, "w": w, "h": h] }

final class RegionMathTests: XCTestCase {
  let d1 = FakeCapturer().list[0], d2 = FakeCapturer().list[1], d3 = FakeCapturer().list[2]

  func testRetinaRegionToSourceRectPointsDividesByScale() {
    XCTAssertEqual(d1.scale, 2)
    let p = RegionMath.sourceRectPoints(PixelRegion(x: 2000, y: 1500, w: 10, h: 8), scale: d1.scale)
    XCTAssertEqual([p.x, p.y, p.w, p.h], [1000, 750, 5, 4])
  }

  func testFractionalScaleAndPixelSizeRounding() {
    XCTAssertEqual(d3.scale, 1.5)
    let p = RegionMath.sourceRectPoints(PixelRegion(x: 15, y: 30, w: 45, h: 60), scale: d3.scale)
    XCTAssertEqual([p.x, p.y, p.w, p.h], [10, 20, 30, 40])
    XCTAssertEqual(RegionMath.pixelSize(points: 1440, scale: 2), 2880)
    XCTAssertEqual(RegionMath.pixelSize(points: 100, scale: 1.5), 150)
    XCTAssertEqual(RegionMath.pixelSize(points: 0.2, scale: 1), 1, "never a zero-sized bitmap")
  }

  func testNegativeOriginDisplayRegionIsDisplayLocal() throws {
    XCTAssertLessThan(d2.x, 0)
    // (0,0) is the display's own top-left pixel; the global x of -1920 plays no part.
    XCTAssertEqual(try RegionMath.validate(PixelRegion(x: 0, y: 0, w: 4, h: 4), in: d2), PixelRegion(x: 0, y: 0, w: 4, h: 4))
    XCTAssertThrowsError(try RegionMath.validate(PixelRegion(x: -1920, y: 0, w: 4, h: 4), in: d2)) {
      XCTAssertEqual(($0 as? HelperError)?.reason, "regionOutsideDisplay")
    }
    let p = RegionMath.sourceRectPoints(PixelRegion(x: 0, y: 0, w: 4, h: 4), scale: d2.scale)
    XCTAssertEqual([p.x, p.y], [0, 0])
  }

  func testRegionOutsideIsRefusedNeverClamped() {
    for reg in [PixelRegion(x: 2879, y: 0, w: 2, h: 1), PixelRegion(x: 0, y: 1799, w: 1, h: 2), PixelRegion(x: -1, y: 0, w: 1, h: 1),
                PixelRegion(x: 0, y: -1, w: 1, h: 1), PixelRegion(x: 2880, y: 0, w: 1, h: 1)] {
      XCTAssertThrowsError(try RegionMath.validate(reg, in: d1), "\(reg)") {
        XCTAssertEqual(($0 as? HelperError)?.reason, "regionOutsideDisplay")
        XCTAssertEqual(($0 as? HelperError)?.code, "badRequest")
      }
    }
    XCTAssertNoThrow(try RegionMath.validate(PixelRegion(x: 2879, y: 1799, w: 1, h: 1), in: d1))
    XCTAssertEqual(try RegionMath.validate(nil, in: d1), PixelRegion(x: 0, y: 0, w: 2880, h: 1800))
  }

  func testEmptyAndOversizedRegions() {
    XCTAssertThrowsError(try RegionMath.validate(PixelRegion(x: 0, y: 0, w: 0, h: 5), in: d1)) { XCTAssertEqual(($0 as? HelperError)?.reason, "emptyRegion") }
    XCTAssertThrowsError(try RegionMath.validate(PixelRegion(x: 0, y: 0, w: 40_000, h: 1), in: d1)) {
      XCTAssertEqual(($0 as? HelperError)?.code, "resourceLimit"); XCTAssertEqual(($0 as? HelperError)?.reason, "regionTooLarge")
    }
  }

  func testCropOfAFullBitmapMatchesTheCapturersRegion() throws {
    let f = FakeCapturer()
    let full = try f.capture(display: d1, region: PixelRegion(x: 0, y: 0, w: 64, h: 48))
    let want = try f.capture(display: d1, region: PixelRegion(x: 10, y: 5, w: 6, h: 4))
    XCTAssertEqual(try RegionMath.crop(full, to: PixelRegion(x: 10, y: 5, w: 6, h: 4)), want)
    XCTAssertThrowsError(try RegionMath.crop(full, to: PixelRegion(x: 60, y: 0, w: 8, h: 1)))
  }
}

final class DisplayProtocolTests: XCTestCase {
  func testDisplaysCommandReportsFramesPixelsScaleAndNoNames() {
    let (core, out, _) = makeCore()
    send(core, ["id": 1, "cmd": "displays"])
    let ds = out.last["displays"] as! [[String: Any]]
    XCTAssertEqual(ds.count, 3)
    for d in ds { XCTAssertEqual(Set(d.keys), ["id", "x", "y", "w", "h", "pixelWidth", "pixelHeight", "scale", "primary"]) }
    XCTAssertEqual(ds[0]["scale"] as? Double, 2)
    XCTAssertEqual(ds[1]["x"] as? Double, -1920)
    XCTAssertEqual(ds.filter { $0["primary"] as? Bool == true }.count, 1)
    XCTAssertEqual(out.last["id"] as? Int, 1)
  }

  func testDisplaysJsonContractMatchesRustParserFixture() throws {
    // Emit flat geometry keys (no nested `frame`), matching Rust `parse_helper_displays`.
    final class ContractCapturer: DisplayCapturer {
      func displays() throws -> [DisplayDesc] {
        [
          DisplayDesc(id: 1, x: 0, y: 0, w: 1024, h: 768, pixelWidth: 2048, pixelHeight: 1536, primary: true),
          DisplayDesc(id: 2, x: -1920, y: -120, w: 1920, h: 1080, pixelWidth: 2880, pixelHeight: 1620, primary: false),
        ]
      }
      func capture(display: DisplayDesc, region: PixelRegion) throws -> RawImage {
        throw HelperError(code: "unsupported", msg: "not used")
      }
    }
    let out = Out()
    let core = DisplayHelperCore(capturer: ContractCapturer(), permission: Perm(granted: true), encoder: ImageIOEncoder(), send: { out.add($0) })
    send(core, ["id": 1, "cmd": "displays"])
    let ds = try XCTUnwrap(out.last["displays"] as? [[String: Any]])
    XCTAssertEqual(ds.count, 2)
    XCTAssertEqual(Set(ds[0].keys), ["id", "x", "y", "w", "h", "pixelWidth", "pixelHeight", "scale", "primary"])
    XCTAssertNil(ds[0]["frame"], "helper wire output uses flat x/y/w/h keys")
    XCTAssertEqual(ds[0]["id"] as? String, "1")
    XCTAssertEqual(ds[0]["x"] as? Double, 0)
    XCTAssertEqual(ds[0]["y"] as? Double, 0)
    XCTAssertEqual(ds[0]["w"] as? Double, 1024)
    XCTAssertEqual(ds[0]["h"] as? Double, 768)
    XCTAssertEqual(ds[0]["pixelWidth"] as? Int, 2048)
    XCTAssertEqual(ds[0]["pixelHeight"] as? Int, 1536)
    XCTAssertEqual(ds[0]["scale"] as? Double, 2)
    XCTAssertEqual(ds[0]["primary"] as? Bool, true)
    XCTAssertEqual(ds[1]["id"] as? String, "2")
    XCTAssertEqual(ds[1]["x"] as? Double, -1920)
    XCTAssertEqual(ds[1]["y"] as? Double, -120)
    XCTAssertEqual(ds[1]["scale"] as? Double, 1.5)
    XCTAssertEqual(ds[1]["primary"] as? Bool, false)
  }

  func testCaptureReturnsPngOfTheRegionSize() throws {
    let (core, out, c) = makeCore()
    send(core, cap("1", r(2000, 1500, 10, 8)))
    XCTAssertEqual(out.last["error"] as? String, nil, "\(out.last)")
    XCTAssertEqual(out.last["width"] as? Int, 10); XCTAssertEqual(out.last["height"] as? Int, 8)
    let png = Data(base64Encoded: out.last["dataB64"] as! String)!
    XCTAssertEqual(Array(png.prefix(8)), [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
    let src = CGImageSourceCreateWithData(png as CFData, nil)!
    let img = CGImageSourceCreateImageAtIndex(src, 0, nil)!
    XCTAssertEqual([img.width, img.height], [10, 8])
    XCTAssertEqual(c.captureCalls, 1)
  }

  func testJpegIsAJpegOfTheRegionSize() throws {
    let (core, out, _) = makeCore()
    send(core, cap("2", r(0, 0, 16, 16), format: "jpeg"))
    let d = Data(base64Encoded: out.last["dataB64"] as! String)!
    XCTAssertEqual(Array(d.prefix(2)), [0xFF, 0xD8])
    XCTAssertEqual(out.last["format"] as? String, "jpeg")
  }

  func testMissingScreenRecordingIsConsentNeededAndTheCapturerIsNeverTouched() {
    let (core, out, c) = makeCore(granted: false)
    send(core, cap("1", r(0, 0, 4, 4)))
    XCTAssertEqual(out.last["error"] as? String, "consentNeeded")
    XCTAssertEqual(out.last["reason"] as? String, "screenRecordingNotGranted")
    XCTAssertEqual(c.captureCalls, 0, "no capture API (and so no system prompt) without the grant")
    send(core, ["id": 2, "cmd": "trusted"])
    XCTAssertEqual(out.last["screenRecording"] as? Bool, false)
    // Listing displays needs no permission.
    send(core, ["id": 3, "cmd": "displays"])
    XCTAssertEqual((out.last["displays"] as? [Any])?.count, 3)
  }

  func testRegionOutsideIsRefusedBeforePermissionAndCapture() {
    let (core, out, c) = makeCore()
    send(core, cap("3", r(100, 0, 100, 10)))
    XCTAssertEqual(out.last["error"] as? String, "badRequest"); XCTAssertEqual(out.last["reason"] as? String, "regionOutsideDisplay")
    XCTAssertEqual(c.captureCalls, 0)
  }

  func testUnknownDisplayAndBadParameters() {
    let (core, out, _) = makeCore()
    send(core, cap("99")); XCTAssertEqual(out.last["error"] as? String, "notFound")
    send(core, cap("abc")); XCTAssertEqual(out.last["error"] as? String, "badRequest")
    send(core, cap("1", format: "gif")); XCTAssertEqual(out.last["error"] as? String, "badRequest")
    send(core, cap("1", maxBytes: 0)); XCTAssertEqual(out.last["error"] as? String, "badRequest")
    send(core, cap("1", ["x": 0, "y": 0] as [String: Int])); XCTAssertEqual(out.last["reason"] as? String, "badRegion")
  }

  func testMaxBytesLoopLowersJpegQualityThenRefuses() throws {
    let enc = SizedEncoder { q in Int(q * 1000) }
    let (core, out, _) = makeCore(enc: enc)
    send(core, cap("3", r(0, 0, 8, 8), format: "jpeg", maxBytes: 300))
    XCTAssertEqual(enc.qualities, [0.85, 0.6, 0.4, 0.25], "stops at the first quality that fits (250 bytes)")
    XCTAssertEqual(out.last["error"] as? String, nil)
    let enc2 = SizedEncoder { _ in 5000 }
    let (core2, out2, _) = makeCore(enc: enc2)
    send(core2, cap("3", r(0, 0, 8, 8), format: "png", maxBytes: 100))
    XCTAssertEqual(out2.last["error"] as? String, "resourceLimit"); XCTAssertEqual(out2.last["reason"] as? String, "maxBytesExceeded")
    XCTAssertEqual(enc2.qualities.count, 1, "png is encoded once")
    XCTAssertNil(out2.last["dataB64"])
  }

  func testGarbageAndUnknownCommandsKeepTheHelperServing() {
    let (core, out, _) = makeCore()
    core.handle(line: Data("not json".utf8)); XCTAssertEqual(out.last["error"] as? String, "badRequest")
    send(core, ["id": 5, "cmd": "explode"]); XCTAssertEqual(out.last["error"] as? String, "unsupported"); XCTAssertEqual(out.last["id"] as? Int, 5)
    core.lineTooLong(); XCTAssertEqual(out.last["error"] as? String, "badRequest")
    send(core, ["id": 6, "cmd": "trusted"]); XCTAssertEqual(out.last["screenRecording"] as? Bool, true)
  }

  func testLineSplitterDropsOversizedLinesAndResyncs() {
    var s = LineSplitter(maxLine: 8)
    let items = s.feed(Data("ok\nxxxxxxxxxxxxxxxx\nnext\n".utf8))
    XCTAssertEqual(items, [.line(Data("ok".utf8)), .tooLong, .line(Data("next".utf8))])
  }
}

final class DisplayHelperSourceTests: XCTestCase {
  private var dir: URL {
    URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
      .appendingPathComponent("Sources/MonioDisplayHelper")
  }

  func testHelperSourcesNeverCallARequestOrTccApi() throws {
    // Static guard (as R5 did for the record helper): the request-permission API names must not appear in the sources.
    let forbidden = ["CGRequest" + "ScreenCaptureAccess", "request" + "Access(", "tcc" + "util", "TCC" + ".db", "AXIsProcessTrustedWithOptions"]
    var scanned = 0
    for f in try FileManager.default.contentsOfDirectory(atPath: dir.path) where f.hasSuffix(".swift") {
      let text = try String(contentsOf: dir.appendingPathComponent(f), encoding: .utf8)
      scanned += 1
      for w in forbidden { XCTAssertFalse(text.contains(w), "\(f) mentions \(w)") }
    }
    XCTAssertGreaterThanOrEqual(scanned, 5)
  }

  func testCaptureApisAreConfinedToTheOneRealCapturerFile() throws {
    for f in ["DisplayCore.swift", "Permissions.swift", "ImageEncoding.swift", "main.swift"] {
      let text = try String(contentsOf: dir.appendingPathComponent(f), encoding: .utf8)
      for w in ["SCShareableContent", "SCScreenshotManager", "import ScreenCaptureKit"] { XCTAssertFalse(text.contains(w), "\(f) mentions \(w)") }
    }
    let real = try String(contentsOf: dir.appendingPathComponent("SCKDisplayCapturer.swift"), encoding: .utf8)
    XCTAssertTrue(real.contains("SCScreenshotManager"))
    // The permission read is a preflight only.
    let perm = try String(contentsOf: dir.appendingPathComponent("Permissions.swift"), encoding: .utf8)
    XCTAssertTrue(perm.contains("CGPreflightScreenCaptureAccess"))
  }

  func testSystemPermissionReadReturnsWithoutPrompting() {
    _ = SystemScreenPermission().screenRecordingGranted()  // read-only; the value depends on the machine
  }
}

/// OWNER-RUN ONLY: one real ScreenCaptureKit screenshot of the main display's top-left 64x64 pixels. Skipped unless
/// MONIO_REAL_SCK=1 AND Screen Recording is already granted (preflight, read-only). Never asks for the permission.
final class RealDisplayCaptureTests: XCTestCase {
  func testRealMainDisplayRegion() throws {
    try XCTSkipUnless(ProcessInfo.processInfo.environment["MONIO_REAL_SCK"] == "1", "MONIO_REAL_SCK=1 not set (owner-run only)")
    try XCTSkipUnless(SystemScreenPermission().screenRecordingGranted(), "Screen Recording is not granted to this process; this test never asks for it")
    let out = Out()
    let core = DisplayHelperCore(capturer: makeSystemCapturer(), permission: SystemScreenPermission(), encoder: ImageIOEncoder(), send: { out.add($0) })
    send(core, ["id": 1, "cmd": "displays"])
    let main = (out.last["displays"] as! [[String: Any]]).first { $0["primary"] as? Bool == true }!
    send(core, cap(main["id"] as! String, r(0, 0, 64, 64)))
    XCTAssertEqual(out.last["error"] as? String, nil, "\(out.last)")
    XCTAssertEqual([out.last["width"] as? Int, out.last["height"] as? Int], [64, 64])
  }

  func testHelloAndV2BinarySnapshotRoundTrip() throws {
    let out = Out()
    var frames: [(UInt64, Data)] = []
    let core = DisplayHelperCore(
      capturer: FakeCapturer(),
      permission: Perm(granted: true),
      encoder: ImageIOEncoder(),
      send: { out.add($0) },
      binarySend: { reqId, data in frames.append((reqId, data)) }
    )
    send(core, ["id": 1, "cmd": "hello"])
    XCTAssertEqual(out.last["version"] as? Int, 2)
    XCTAssertEqual(out.last["capabilities"] as? [String], ["display.capture", "display.snapshot.v1"])

    send(core, ["id": 2, "cmd": "snapshot", "requestId": 77, "displayId": "1", "region": r(0, 0, 10, 10), "encoding": "bgra8-premul"])
    XCTAssertEqual(out.last["error"] as? String, nil)
    XCTAssertEqual(out.last["length"] as? Int, 400)
    XCTAssertEqual(frames.count, 1)
    XCTAssertEqual(frames[0].0, 77)
    XCTAssertEqual(frames[0].1.count, 400)

    send(core, ["id": 3, "cmd": "snapshot", "requestId": 78, "displayId": "1", "region": r(0, 0, 10, 10), "encoding": "png"])
    XCTAssertEqual(out.last["encoding"] as? String, "png")
    XCTAssertEqual(frames.count, 2)
  }
}
