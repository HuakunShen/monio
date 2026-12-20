import CoreGraphics
import Foundation
import ImageIO
import MonioEditorCore
import MonioRecordManifest
import XCTest

@testable import MonioStudio

private struct NoFrames: PreviewBuilding {
  struct Missing: Error {}
  func build(recFolder: URL, project: EditProject) async throws -> any PreviewFrameRendering { throw Missing() }
}

private struct ClickLoader: PointerLoading {
  func load(recFolder: URL, manifest: RecordManifest) -> PointerPath? {
    try? PointerPath(sidecar: PointerTrackSidecar(
      coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true,
      samples: [PointerSample(tNs: "0", x: 0.5, y: 0.5, event: .move, visible: true)],
      clicks: [PointerClick(tNs: "2000000000", x: 0.2, y: 0.3, button: "left")]))
  }
}

@MainActor
final class StudioCursorEffectsTests: XCTestCase {
  private var folder: URL!
  private var model: EditModel!
  private let fm = FileManager.default

  override func setUp() async throws {
    folder = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("studio-fx-\(UUID().uuidString.prefix(8))")
    let rec = folder.appendingPathComponent("take.rec")
    try fm.createDirectory(at: rec, withIntermediateDirectories: true)
    try Data("""
      {"schema":"monio.recording","version":1,"recordingId":"take","createdAt":"2026-01-01T00:00:00Z","durationSec":10,
       "state":"done","complete":true,"tracks":[{"id":"v","kind":"video","file":"video.mp4","width":1920,"height":1080,
       "cursorInVideo":false},{"id":"p","kind":"pointer","file":"pointer.json"}]}
      """.utf8).write(to: rec.appendingPathComponent("manifest.json"))
    model = EditModel(pointers: ClickLoader(), preview: EditPreviewModel(builder: NoFrames()))
    XCTAssertTrue(model.open(recFolder: rec), model.status)
  }

  override func tearDown() async throws { try? fm.removeItem(at: folder) }

  func testDemoLookTurnsTheCursorEffectsAndFollowOnInOneStep() {
    model.addZoomRegion(atSourceTime: 4)
    XCTAssertEqual(model.zoomRegions.map(\.follow), [false])
    model.applyDemoLook()
    XCTAssertTrue(model.cursorLook.clickEffect)
    XCTAssertEqual(model.cursorLook.smoothing, CursorLook.demoSmoothing)
    XCTAssertEqual(model.zoomRegions.map(\.follow), [true])
    XCTAssertGreaterThan(model.render.padding, 0)
    model.undo()
    XCTAssertEqual(model.cursorLook, CursorLook())
    XCTAssertEqual(model.zoomRegions.map(\.follow), [false])
    XCTAssertEqual(model.render, RenderSettings())
  }

  func testGeneratedZoomsTurnThemOn() {
    model.generateAutoZoom()
    XCTAssertEqual(model.zoomRegions.map(\.follow), [true])
    XCTAssertTrue(model.cursorLook.clickEffect)
    XCTAssertGreaterThan(model.cursorLook.smoothing, 0)
    XCTAssertTrue(model.canExport)
  }

  func testWallpapersAreListedFromImageFilesOnly() throws {
    let pictures = folder.appendingPathComponent("pictures")
    try fm.createDirectory(at: pictures.appendingPathComponent("Solid"), withIntermediateDirectories: true)
    try fm.createDirectory(at: pictures.appendingPathComponent(".thumbnails"), withIntermediateDirectories: true)
    for name in ["b.heic", "a.jpg", "Solid/c.png", ".thumbnails/hidden.jpg", "stub.madesktop"] {
      try Data("x".utf8).write(to: pictures.appendingPathComponent(name))
    }
    let listed = WallpaperLibrary.list(in: [pictures, folder.appendingPathComponent("missing")])
    XCTAssertEqual(listed.map(\.url.lastPathComponent), ["a.jpg", "b.heic", "c.png"])
  }

  func testAChosenWallpaperIsCopiedAsADownscaledJPEG() throws {
    let source = folder.appendingPathComponent("big.png")
    let ctx = CGContext(data: nil, width: 6000, height: 3000, bitsPerComponent: 8, bytesPerRow: 0,
                        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    let dest = CGImageDestinationCreateWithURL(source as CFURL, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
    XCTAssertTrue(CGImageDestinationFinalize(dest))
    model.setWallpaper(from: source)
    XCTAssertEqual(model.render.backgroundImage, "take-backdrop.jpg", model.backdropNote)
    let copy = try XCTUnwrap(CGImageSourceCreateWithURL(folder.appendingPathComponent("take-backdrop.jpg") as CFURL, nil))
    let image = try XCTUnwrap(CGImageSourceCreateImageAtIndex(copy, 0, nil))
    XCTAssertEqual(image.width, WallpaperLibrary.maxPixels)
    model.setWallpaper(from: source)
    XCTAssertEqual(model.render.backgroundImage, "take-backdrop.jpg", "the same picture is reused")
    model.setWallpaper(from: folder.appendingPathComponent("nothing.heic"))
    XCTAssertFalse(model.backdropNote.isEmpty)
  }
}
