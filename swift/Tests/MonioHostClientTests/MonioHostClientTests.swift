import XCTest
import Foundation
@testable import MonioHostClient
@testable import MonioHostSource
import ImageIO
import MonioMediaCore

final class Counter: @unchecked Sendable {
  private let l = NSLock(); private var n = 0
  func bump() -> Int { l.lock(); defer { l.unlock() }; n += 1; return n }
}

final class MonioHostClientTests: XCTestCase {
  static let hostBin = "/Volumes/Portable2TB/build/monio-target/debug/monio-host"
  var proc: Process?
  var dir = ""

  override func setUpWithError() throws {
    try XCTSkipUnless(FileManager.default.isExecutableFile(atPath: Self.hostBin), "build monio-host first")
    dir = "/Volumes/Portable2TB/tmp/mhc-\(UUID().uuidString.prefix(8))"
    let p = Process()
    p.executableURL = URL(fileURLWithPath: Self.hostBin)
    p.arguments = ["--runtime-dir", dir, "--synthetic", "--approve", "all", "--grant", "screen.read"]
    p.standardOutput = FileHandle.nullDevice; p.standardError = FileHandle.nullDevice
    try p.run(); proc = p
    for _ in 0..<100 {
      if FileManager.default.fileExists(atPath: dir + "/host.sock"), FileManager.default.fileExists(atPath: dir + "/host.token") { return }
      Thread.sleep(forTimeInterval: 0.05)
    }
    XCTFail("host did not start")
  }
  override func tearDown() {
    proc?.terminate(); proc?.waitUntilExit()
    try? FileManager.default.removeItem(atPath: dir)
  }

  func testProofVector() {
    // Deterministic and label-sensitive.
    XCTAssertEqual(monioProof(token: "t", label: "client", parts: ["a"]).count, 64)
    XCTAssertNotEqual(monioProof(token: "t", label: "client", parts: ["a"]), monioProof(token: "t", label: "host", parts: ["a"]))
    XCTAssertTrue(constantTimeEqual("ab", "ab")); XCTAssertFalse(constantTimeEqual("ab", "ac"))
  }

  func testFramesFromSyntheticHost() throws {
    let c = try MonioHostClient.connect(runtimeDir: dir)
    defer { c.close() }
    _ = try c.openSession()
    let targets = try c.targets()
    XCTAssertFalse(targets.isEmpty)
    try c.pick(targets[0].target)
    let sub = try c.subscribe(target: targets[0].target)
    let ch = try c.openDataChannel(subscription: sub)
    defer { ch.close() }
    var seqs: [UInt64] = []
    for _ in 0..<40 where seqs.count < 3 {
      do {
        let f = try ch.next(timeoutMs: 500)
        XCTAssertFalse(f.payload.isEmpty)
        if let last = seqs.last, f.meta.seq <= last { continue }
        seqs.append(f.meta.seq)
      } catch let e as MonioHostError where e.code == "freshUnavailable" { continue }
    }
    XCTAssertGreaterThanOrEqual(seqs.count, 3)
    XCTAssertEqual(seqs, seqs.sorted())
  }

  func testWrongTokenFails() throws {
    try "0000deadbeef".write(toFile: dir + "/host.token", atomically: false, encoding: .utf8)
    XCTAssertThrowsError(try MonioHostClient.connect(runtimeDir: dir))
  }

  /// The synthetic host serves non-image payloads ("synthetic-bgra-marker"), so the source must drop them without
  /// crashing, and stop() must be clean. Real JPEG delivery is checked against the real helper by hand.
  func testSourceDropsNonImageAndStops() throws {
    let src = HostWindowSource(runtimeDir: dir)
    let counter = Counter()
    try src.start(video: { _ in _ = counter.bump() }, audio: { _ in })
    Thread.sleep(forTimeInterval: 0.5)
    src.stop()
    XCTAssertEqual(counter.bump(), 1, "no image frame expected from the synthetic provider")
  }

  func testToJPEGPassThroughAndPNGConversion() throws {
    let meta = { (f: String) in HostFrameMeta(seq: 1, captureMonotonicNs: 1, format: f, width: 2, height: 2, status: "ok") }
    let jpeg = Data([0xFF, 0xD8, 0xFF, 0xD9])
    XCTAssertEqual(HostWindowSource.toJPEG(HostFrame(meta: meta("image/jpeg"), payload: jpeg)), jpeg)
    XCTAssertNil(HostWindowSource.toJPEG(HostFrame(meta: meta("synthetic-bgra-marker"), payload: jpeg)))
    // Build a real 2x2 PNG with ImageIO and convert it.
    let cs = CGColorSpaceCreateDeviceRGB()
    let ctx = CGContext(data: nil, width: 2, height: 2, bitsPerComponent: 8, bytesPerRow: 0, space: cs,
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.setFillColor(CGColor(red: 1, green: 0, blue: 0, alpha: 1)); ctx.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
    let png = NSMutableData()
    let d = CGImageDestinationCreateWithData(png, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(d, ctx.makeImage()!, nil); XCTAssertTrue(CGImageDestinationFinalize(d))
    let out = HostWindowSource.toJPEG(HostFrame(meta: meta("image/png"), payload: png as Data))
    XCTAssertEqual(out?.prefix(2), Data([0xFF, 0xD8]))
  }

  /// REAL: only with MONIO_REAL_HOST_DIR set to the runtime dir of a monio-host running the real helper with --helper-jpeg.
  func testRealHelperJPEG() throws {
    guard let real = ProcessInfo.processInfo.environment["MONIO_REAL_HOST_DIR"] else { throw XCTSkip("set MONIO_REAL_HOST_DIR") }
    let src = HostWindowSource(runtimeDir: real)
    let got = Counter()
    let first = FirstFrame()
    try src.start(video: { f in _ = got.bump(); first.set(f) }, audio: { _ in })
    Thread.sleep(forTimeInterval: 3)
    src.stop()
    let f = try XCTUnwrap(first.get(), "no JPEG frame arrived")
    print("REAL frames=\(got.bump() - 1) first: \(f.width)x\(f.height) \(f.format) bytes=\(f.data.count) magic=\(Array(f.data.prefix(2)))")
    XCTAssertEqual(Array(f.data.prefix(2)), [0xFF, 0xD8])
  }
}

final class FirstFrame: @unchecked Sendable {
  private let l = NSLock(); private var f: VideoFrame?
  func set(_ v: VideoFrame) { l.lock(); if f == nil { f = v }; l.unlock() }
  func get() -> VideoFrame? { l.lock(); defer { l.unlock() }; return f }
}
