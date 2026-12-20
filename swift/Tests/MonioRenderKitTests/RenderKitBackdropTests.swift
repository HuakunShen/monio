import CoreGraphics
import Foundation
import ImageIO
import MonioRecordManifest
import XCTest

@testable import MonioRecorder
@testable import MonioRenderKit

final class RenderKitBackdropTests: XCTestCase {
  /// `base/root` is served; `base/outside` is not.
  private var base: URL!
  private var root: URL!
  private var outside: URL!
  private let fm = FileManager.default

  override func setUpWithError() throws {
    base = URL(fileURLWithPath: try PathPolicy.realPath(NSTemporaryDirectory() + "render-bd-\(UUID().uuidString.prefix(8))", base: "/"))
    root = base.appendingPathComponent("root")
    outside = base.appendingPathComponent("outside")
    try fm.createDirectory(at: root, withIntermediateDirectories: true)
    try fm.createDirectory(at: outside, withIntermediateDirectories: true)
    let session = RecordSession(directory: root, recordingId: "take", options: RecordOptions(fps: 30))
    try session.start()
    for i in 0..<30 {
      if let pb = SyntheticFrames.gradient(width: 320, height: 180, index: i) { session.appendVideo(pb, hostNs: 5_000_000_000 + UInt64(i) * 33_333_333) }
    }
    XCTAssertEqual(session.stop().state, .done)
  }

  override func tearDown() { try? fm.removeItem(at: base) }

  private func service() throws -> RenderService { RenderService(paths: try .confined(to: root.path)) }

  private func edit(_ image: String) throws -> Data {
    try JSONSerialization.data(withJSONObject: [
      "schema": "monio.edit", "version": 1, "recordingId": "take", "recordingPath": "take.rec", "ops": [],
      "render": ["padding": 20, "backgroundImage": image],
    ] as [String: Any])
  }

  private func writePNG(_ url: URL) throws {
    let ctx = CGContext(data: nil, width: 8, height: 8, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    let dest = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
    XCTAssertTrue(CGImageDestinationFinalize(dest))
  }

  private func code(_ body: () async throws -> Void) async -> FailureCode? {
    do { try await body() } catch { return Failure.from(error).code }
    return nil
  }

  private var projectFile: URL { root.appendingPathComponent("take.edit.json") }

  func testSetProjectRefusesImagesThatLeaveTheRoot() async throws {
    let service = try service()
    try writePNG(outside.appendingPathComponent("secret.png"))
    try fm.createSymbolicLink(at: root.appendingPathComponent("link.png"), withDestinationURL: outside.appendingPathComponent("secret.png"))
    try fm.createSymbolicLink(at: root.appendingPathComponent("away"), withDestinationURL: outside)
    for image in ["link.png", "away/secret.png", "away/not-there.png"] {
      let found = await code { _ = try service.setProject(recording: "take.rec", data: try self.edit(image)) }
      XCTAssertEqual(found, .pathOutsideRoot, image)
    }
    for image in ["/etc/hosts", "../outside/secret.png"] {
      let found = await code { _ = try service.setProject(recording: "take.rec", data: try self.edit(image)) }
      XCTAssertEqual(found, .invalidProject, image)
    }
    XCTAssertFalse(fm.fileExists(atPath: projectFile.path))
  }

  func testAStoredProjectWithAnEscapingLinkIsNotRendered() async throws {
    let service = try service()
    try writePNG(outside.appendingPathComponent("secret.png"))
    try edit("pic.png").write(to: projectFile)
    try fm.createSymbolicLink(at: root.appendingPathComponent("pic.png"), withDestinationURL: outside.appendingPathComponent("secret.png"))
    var found = await code { _ = try await service.framePNG(recording: "take.rec", at: 0) }
    XCTAssertEqual(found, .pathOutsideRoot)
    found = await code { _ = try await service.export(recording: "take.rec", out: "out.mp4") }
    XCTAssertEqual(found, .pathOutsideRoot)
    XCTAssertFalse(fm.fileExists(atPath: root.appendingPathComponent("out.mp4").path))
  }

  func testImageInsideTheRootRendersAndAMissingOneIsTyped() async throws {
    let service = try service()
    try writePNG(root.appendingPathComponent("pic.png"))
    let saved = try service.setProject(recording: "take.rec", data: try edit("pic.png"))
    XCTAssertEqual((saved["warnings"] as? [[String: Any]])?.count, 0, "the new field is read, not ignored")
    let frame = try await service.framePNG(recording: "take.rec", at: 0)
    XCTAssertEqual(frame.info["width"] as? Int, 360)
    try fm.removeItem(at: root.appendingPathComponent("pic.png"))
    let found = await code { _ = try await service.framePNG(recording: "take.rec", at: 0) }
    XCTAssertEqual(found, .backgroundImageUnreadable)
  }
}
