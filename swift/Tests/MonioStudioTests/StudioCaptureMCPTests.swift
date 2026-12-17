import AppKit
import XCTest

@testable import MonioStudio

final class MCPCatalogTests: XCTestCase {
  func testCatalogMatchesTheCapabilityTableExactly() {
    let toml = RustSources.text("native/capabilities.toml")
    let listed = RustSources.matches(#"mcp_tools = \[([^\]]*)\]"#, in: toml)
      .flatMap { RustSources.matches(#""([a-z_]+)""#, in: $0) }
    XCTAssertGreaterThan(listed.count, 15)
    XCTAssertEqual(Set(MCPToolCatalog.all.map(\.name)), Set(listed), "Studio's tool list must equal native/capabilities.toml")
  }

  func testInputHookAndInjectAreNeverMCPTools() {
    for tool in MCPToolCatalog.all {
      XCTAssertFalse(tool.name.contains("hook"), tool.name)
      XCTAssertFalse(tool.name.contains("inject"), tool.name)
      XCTAssertNotEqual(tool.group, "input-hook")
      XCTAssertNotEqual(tool.group, "input-inject")
    }
    XCTAssertTrue(MCPToolCatalog.hookAndInjectNote.contains("never MCP tools"))
  }

  func testNarrowedCommandIsExact() {
    let config = MCPConfig(runtimeDir: "/run/x", tools: ["monio_describe", "monio_record_state"])
    XCTAssertEqual(config.stdioCommandLine, "monio --runtime-dir /run/x mcp --tools monio_describe,monio_record_state")
    XCTAssertEqual(MCPConfig(runtimeDir: "/run/x").stdioCommandLine, "monio --runtime-dir /run/x mcp")
  }
}

final class CaptureSourceAndAnnotationTests: XCTestCase {
  func testRealFramesNeedGrantAndNoSyntheticChoice() {
    XCTAssertEqual(CaptureSourcePlan.decide(forceSynthetic: false, screenGranted: true), .screenCaptureKit)
    XCTAssertFalse(CaptureSourcePlan.decide(forceSynthetic: true, screenGranted: true).isReal)
    XCTAssertFalse(CaptureSourcePlan.decide(forceSynthetic: false, screenGranted: false).isReal)
    XCTAssertTrue(CaptureSourcePlan.decide(forceSynthetic: false, screenGranted: false).badge.contains("SIMULATED"))
    XCTAssertEqual(CaptureSourcePlan.screenCaptureKit.badge, "ScreenCaptureKit")
  }

  private func blankPNG(width: Int = 40, height: Int = 30) -> Data {
    let ctx = CGContext(
      data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
    let data = NSMutableData()
    let dest = CGImageDestinationCreateWithData(data, "public.png" as CFString, 1, nil)!
    CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
    CGImageDestinationFinalize(dest)
    return data as Data
  }

  /// RGB 0...1 of the pixel at (x, y), y counted from the TOP of the image.
  private func pixel(_ png: Data, _ x: Int, _ y: Int) -> (r: Double, g: Double, b: Double)? {
    guard let image = AnnotationRenderer.cgImage(png: png),
      let ctx = CGContext(
        data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: image.width * 4,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
      let base = ctx.data
    else { return nil }
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    let p = base.bindMemory(to: UInt8.self, capacity: image.width * image.height * 4)
    let i = (y * image.width + x) * 4  // memory row 0 is the top row
    return (Double(p[i]) / 255, Double(p[i + 1]) / 255, Double(p[i + 2]) / 255)
  }

  func testRectangleIsDrawnWhereTheUserDrewItTopLeftOrigin() throws {
    let png = blankPNG()
    let out = try XCTUnwrap(AnnotationRenderer.renderPNG(png: png, shapes: [.rectangle(CGRect(x: 5, y: 4, width: 20, height: 10))], lineWidth: 2))
    let edge = try XCTUnwrap(pixel(out, 5, 8))  // left edge, inside the vertical extent
    XCTAssertGreaterThan(edge.r, 0.9)
    XCTAssertLessThan(edge.g, 0.5)
    let outside = try XCTUnwrap(pixel(out, 5, 25))  // below the rectangle: still white
    XCTAssertGreaterThan(outside.g, 0.9)
    let inside = try XCTUnwrap(pixel(out, 15, 9))  // interior is not filled
    XCTAssertGreaterThan(inside.g, 0.9)
  }

  func testBlankFixtureIsWhite() throws {
    XCTAssertGreaterThan(try XCTUnwrap(pixel(blankPNG(), 10, 10)).g, 0.99, "fixture sanity")
  }

  func testNoShapesLeavesPixelsUnchanged() throws {
    let out = try XCTUnwrap(AnnotationRenderer.renderPNG(png: blankPNG(), shapes: []))
    XCTAssertGreaterThan(try XCTUnwrap(pixel(out, 10, 10)).g, 0.99)
    XCTAssertNil(AnnotationRenderer.renderPNG(png: Data([1, 2, 3]), shapes: []), "garbage in, nil out")
  }

  @MainActor
  func testDragCommitUndoClearAndPanelGate() {
    let model = AnnotationModel()
    model.drag(from: CGPoint(x: 10, y: 10), to: CGPoint(x: 2, y: 4))
    XCTAssertEqual(model.draft, .rectangle(CGRect(x: 2, y: 4, width: 8, height: 6)))
    model.commitDraft()
    model.tool = .arrow
    model.drag(from: .zero, to: CGPoint(x: 3, y: 3))
    model.commitDraft()
    XCTAssertEqual(model.shapes.count, 2)
    model.undo()
    XCTAssertEqual(model.shapes.count, 1)
    model.clear()
    XCTAssertTrue(model.shapes.isEmpty)
  }

  func testFitMappingRoundTrips() {
    let fit = FitMapping(imageSize: CGSize(width: 200, height: 100), container: CGSize(width: 400, height: 400))
    XCTAssertEqual(fit.scale, 2)
    let p = CGPoint(x: 30, y: 40)
    XCTAssertEqual(fit.toImage(fit.toView(p)).x, p.x, accuracy: 0.0001)
    XCTAssertEqual(fit.toImage(fit.toView(p)).y, p.y, accuracy: 0.0001)
  }
}
