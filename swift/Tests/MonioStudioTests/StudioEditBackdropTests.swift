import CoreGraphics
import Foundation
import ImageIO
import MonioEditorCore
import XCTest

@testable import MonioStudio

private struct NoFrames: PreviewBuilding {
  struct Missing: Error {}
  func build(recFolder: URL, project: EditProject) async throws -> any PreviewFrameRendering { throw Missing() }
}

@MainActor
final class StudioEditBackdropTests: XCTestCase {
  private var folder: URL!
  private var model: EditModel!
  private let fm = FileManager.default

  override func setUp() async throws {
    folder = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("studio-bd-\(UUID().uuidString.prefix(8))")
    let rec = folder.appendingPathComponent("take.rec")
    try fm.createDirectory(at: rec, withIntermediateDirectories: true)
    try Data("""
      {"schema":"monio.recording","version":1,"recordingId":"take","createdAt":"2026-01-01T00:00:00Z","durationSec":2,
       "state":"done","complete":true,"tracks":[{"id":"v","kind":"video","file":"video.mp4","width":1920,"height":1080}]}
      """.utf8).write(to: rec.appendingPathComponent("manifest.json"))
    model = EditModel(preview: EditPreviewModel(builder: NoFrames()))
    XCTAssertTrue(model.open(recFolder: rec), model.status)
  }

  override func tearDown() async throws { try? fm.removeItem(at: folder) }

  private func writePNG(_ name: String) throws -> URL {
    let url = folder.appendingPathComponent(name)
    let ctx = CGContext(data: nil, width: 8, height: 8, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    let dest = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
    XCTAssertTrue(CGImageDestinationFinalize(dest))
    return url
  }

  func testDemoLookIsOneUndoStepAndValid() {
    let before = model.render
    model.applyDemoLook()
    XCTAssertEqual(model.render.padding, 86)
    XCTAssertGreaterThan(model.render.cornerRadius, 0)
    XCTAssertTrue(model.render.shadow.isVisible)
    XCTAssertEqual(model.render.gradient, BackdropPreset.all[0].gradient)
    XCTAssertEqual(model.render.backdropProblems, [])
    model.undo()
    XCTAssertEqual(model.render, before)
    XCTAssertFalse(model.canUndo)
  }

  func testSlidersAndColourGoThroughTheSession() {
    model.setPadding(50)
    model.setCornerRadius(12)
    model.setShadowRadius(40)
    XCTAssertEqual(model.render.shadow, ShadowSettings(radius: 40, offsetY: 18, opacity: 0.45))
    model.setGradient(BackdropPreset.all[1].gradient)
    model.setBackgroundColor(.white)
    XCTAssertNil(model.render.gradient)
    XCTAssertEqual(model.render.background, .white)
    model.undo()
    XCTAssertEqual(model.render.gradient, BackdropPreset.all[1].gradient)
    XCTAssertEqual(model.render.padding, 50)
  }

  func testImageIsCopiedNextToTheRecordingWithoutOverwriting() throws {
    let elsewhere = folder.appendingPathComponent("pictures")
    try fm.createDirectory(at: elsewhere, withIntermediateDirectories: true)
    let source = try writePNG("pictures/mine.png")
    let taken = folder.appendingPathComponent("take-backdrop.png")
    try Data("keep me".utf8).write(to: taken)
    model.setBackgroundImage(from: source)
    XCTAssertEqual(model.render.backgroundImage, "take-backdrop-2.png", model.backdropNote)
    XCTAssertEqual(try Data(contentsOf: taken), Data("keep me".utf8))
    XCTAssertTrue(fm.contentsEqual(atPath: source.path, andPath: folder.appendingPathComponent("take-backdrop-2.png").path))
    model.setBackgroundImage(from: source)
    XCTAssertFalse(fm.fileExists(atPath: folder.appendingPathComponent("take-backdrop-3.png").path), "the same picture is reused")
    model.undo()
    XCTAssertNil(model.render.backgroundImage)
  }

  func testAnUnreadableImageIsNotUsed() throws {
    let source = folder.appendingPathComponent("broken.png")
    try Data("nope".utf8).write(to: source)
    model.setBackgroundImage(from: source)
    XCTAssertNil(model.render.backgroundImage)
    XCTAssertFalse(model.backdropNote.isEmpty)
    XCTAssertFalse(fm.fileExists(atPath: folder.appendingPathComponent("take-backdrop.png").path))
  }
}
