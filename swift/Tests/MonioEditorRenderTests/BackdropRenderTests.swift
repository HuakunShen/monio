import CoreGraphics
import ImageIO
import XCTest
@testable import MonioEditorRender
import MonioEditorCore

/// A solid picture, or two halves (left red, right blue) when `split`.
private func writePNG(_ url: URL, width: Int, height: Int, split: Bool = false, color: (Double, Double, Double) = (0, 1, 0)) throws {
  let space = CGColorSpace(name: CGColorSpace.sRGB)!
  let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  func fill(_ c: (Double, Double, Double), _ rect: CGRect) {
    ctx.setFillColor(CGColor(colorSpace: space, components: [c.0, c.1, c.2, 1])!)
    ctx.fill(rect)
  }
  if split {
    fill((1, 0, 0), CGRect(x: 0, y: 0, width: width / 2, height: height))
    fill((0, 0, 1), CGRect(x: width / 2, y: 0, width: width - width / 2, height: height))
  } else {
    fill(color, CGRect(x: 0, y: 0, width: width, height: height))
  }
  let dest = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)!
  CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
  XCTAssertTrue(CGImageDestinationFinalize(dest))
}

final class BackdropRenderTests: XCTestCase {
  /// Its own take: other classes remove the fixture folder, so the shared `Fixture.rec` must not be created first here.
  private static var rec: URL!
  private var folder: URL!

  override class func setUp() {
    super.setUp()
    rec = try! Fixture.make(id: "bd-\(UUID().uuidString.prefix(6))", seconds: 2, width: 320, height: 180)
  }

  override func setUpWithError() throws {
    folder = Fixture.root.appendingPathComponent("backdrop-\(UUID().uuidString.prefix(8))")
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
  }

  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: folder) }

  private func project(_ render: RenderSettings, recordingPath: String? = nil) -> EditProject {
    EditProject(recordingId: Self.rec.deletingPathExtension().lastPathComponent, recordingPath: recordingPath ?? Self.rec.lastPathComponent, render: render)
  }

  /// One lossless preview frame: 320x180 content in a canvas with 40 px around it (400x260).
  private func preview(_ render: RenderSettings, projectFolder: URL? = nil) async throws -> CGImage {
    let plan = try await RenderPlan.build(recFolder: Self.rec, project: project(render), projectFolder: projectFolder)
    return try await PreviewRenderer(plan: plan).image(atOutputTime: 1)
  }

  private func pixel(_ img: CGImage, _ x: Int, _ y: Int) -> (r: Double, g: Double, b: Double) {
    meanColor(img, x: (Double(x) + 0.5) / Double(img.width), y: (Double(y) + 0.5) / Double(img.height), w: 0, h: 0)
  }

  private let blue = RGBA(r: 0.2, g: 0.4, b: 0.8)

  func testColourOnlyBackdropIsExactlyTheColour() async throws {
    let img = try await preview(RenderSettings(background: blue, padding: 40))
    XCTAssertEqual(img.width, 400); XCTAssertEqual(img.height, 260)
    for (x, y) in [(2, 2), (397, 2), (2, 257), (397, 257), (200, 20)] {
      XCTAssertLessThan(colorDistance(pixel(img, x, y), (51, 102, 204)), 4, "\(x),\(y)")
    }
  }

  func testGradientFollowsItsAngleAndCoversTheColour() async throws {
    let across = try await preview(RenderSettings(background: blue, padding: 40,
                                                  gradient: BackdropGradient(colors: [.black, .white], angle: 0)))
    XCTAssertLessThan(pixel(across, 1, 20).r, 20)
    XCTAssertGreaterThan(pixel(across, 398, 20).r, 235)
    XCTAssertEqual(pixel(across, 200, 5).r, pixel(across, 200, 254).r, accuracy: 3)
    let down = try await preview(RenderSettings(background: blue, padding: 40, gradient: BackdropGradient(colors: [.black, .white])))
    XCTAssertLessThan(pixel(down, 20, 1).r, 20)
    XCTAssertGreaterThan(pixel(down, 20, 258).r, 235)
  }

  func testImageWinsOverGradientAndIsAspectFilled() async throws {
    // 800x100 into 400x260: scaled to the height, the middle shows, so left is red and right is blue with no bars.
    try writePNG(folder.appendingPathComponent("wide.png"), width: 800, height: 100, split: true)
    let img = try await preview(RenderSettings(padding: 40, gradient: BackdropGradient(colors: [.white, .white]),
                                               backgroundImage: "wide.png"), projectFolder: folder)
    for y in [2, 257] {
      XCTAssertLessThan(colorDistance(pixel(img, 5, y), (255, 0, 0)), 30, "left \(y)")
      XCTAssertLessThan(colorDistance(pixel(img, 394, y), (0, 0, 255)), 30, "right \(y)")
    }
  }

  func testImagePathStartsAtTheFolderOfTheProjectByDefault() async throws {
    let plan = RenderPlan.projectFolder(recFolder: URL(fileURLWithPath: "/a/b/takes/x.rec"),
                                        project: EditProject(recordingId: "x", recordingPath: "takes/x.rec"))
    XCTAssertEqual(plan.path, "/a/b")
    let name = "green-\(UUID().uuidString.prefix(6)).png"
    try writePNG(Fixture.root.appendingPathComponent(name), width: 40, height: 40)
    let img = try await preview(RenderSettings(padding: 40, backgroundImage: name))
    XCTAssertLessThan(colorDistance(pixel(img, 2, 2), (0, 255, 0)), 30)
  }

  private func buildError(_ image: String) async -> ExportError? {
    do {
      _ = try await RenderPlan.build(recFolder: Self.rec, project: project(RenderSettings(padding: 40, backgroundImage: image)),
                                     projectFolder: folder)
      return nil
    } catch { return error as? ExportError }
  }

  func testBadImagesGiveTypedErrors() async throws {
    var error = await buildError("missing.png")
    XCTAssertEqual(error, .backgroundImageUnreadable("missing.png"))
    try Data("not a picture".utf8).write(to: folder.appendingPathComponent("text.png"))
    error = await buildError("text.png")
    XCTAssertEqual(error, .backgroundImageUnreadable("text.png"))
    try FileManager.default.createDirectory(at: folder.appendingPathComponent("dir.png"), withIntermediateDirectories: true)
    error = await buildError("dir.png")
    XCTAssertEqual(error, .backgroundImageUnreadable("dir.png"))
    try writePNG(folder.appendingPathComponent("huge.png"), width: BackdropImage.maxSide + 1, height: 1)
    error = await buildError("huge.png")
    XCTAssertEqual(error, .backgroundImageTooLarge("huge.png"))
    let big = folder.appendingPathComponent("big.png")
    try Data().write(to: big)
    let handle = try FileHandle(forWritingTo: big)
    try handle.truncate(atOffset: UInt64(BackdropImage.maxFileBytes + 1))
    try handle.close()
    error = await buildError("big.png")
    XCTAssertEqual(error, .backgroundImageTooLarge("big.png"))
  }

  func testEscapingImagePathIsRefusedByExport() async throws {
    for bad in ["../x.png", "/etc/hosts"] {
      let out = Fixture.outURL()
      do {
        try await Exporter.export(recFolder: Self.rec, project: project(RenderSettings(backgroundImage: bad)),
                                  settings: ExportSettings(destination: out))
        XCTFail("\(bad) exported")
      } catch ExportError.invalidProject(let problems) {
        XCTAssertEqual(problems.map(\.code), ["badBackgroundImage"])
      }
      XCTAssertFalse(FileManager.default.fileExists(atPath: out.path))
    }
  }
}
