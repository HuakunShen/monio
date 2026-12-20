import CoreGraphics
import CoreImage
import XCTest
@testable import MonioEditorRender

final class CursorGlyphTests: XCTestCase {
  private let space = CGColorSpace(name: CGColorSpace.sRGB)!

  private func alphaPlane(_ image: CIImage) -> (w: Int, h: Int, alpha: [UInt8]) {
    let e = image.extent.integral
    let w = Int(e.width), h = Int(e.height)
    var buf = [UInt8](repeating: 0, count: w * h * 4)
    let ctx = CIContext(options: [.workingColorSpace: space])
    ctx.render(image, toBitmap: &buf, rowBytes: w * 4, bounds: e, format: .RGBA8, colorSpace: space)
    var a = [UInt8](repeating: 0, count: w * h)
    for i in 0..<(w * h) { a[i] = buf[i * 4 + 3] }
    return (w, h, a)
  }

  private func alphaAt(_ p: (w: Int, h: Int, alpha: [UInt8]), x: Int, yFromTop: Int) -> UInt8 {
    guard x >= 0, x < p.w, yFromTop >= 0, yFromTop < p.h else { return 0 }
    return p.alpha[yFromTop * p.w + x]
  }

  func testHotSpots() throws {
    let arrow = try XCTUnwrap(CursorGlyph.make(.arrow, heightPx: 100, space: space))
    let hand = try XCTUnwrap(CursorGlyph.make(.hand, heightPx: 100, space: space))
    let ibeam = try XCTUnwrap(CursorGlyph.make(.iBeam, heightPx: 100, space: space))
    let dot = try XCTUnwrap(CursorGlyph.make(.dot, heightPx: 100, space: space))

    // Arrow tip: near the top-left corner, inside the bounds.
    XCTAssertEqual(arrow.image.extent.width, 72, accuracy: 1)
    XCTAssertEqual(arrow.image.extent.height, 100, accuracy: 1)
    XCTAssertEqual(arrow.hotSpot.x, 11, accuracy: 1.5)
    XCTAssertEqual(arrow.hotSpot.y, 93, accuracy: 1.5)
    XCTAssertLessThan(arrow.hotSpot.x, 18)
    XCTAssertGreaterThan(arrow.hotSpot.y, 80)

    // Hand fingertip: top of the upright index finger.
    let handP = alphaPlane(hand.image)
    XCTAssertEqual(hand.hotSpot.x, 31.5, accuracy: 2)
    XCTAssertEqual(hand.hotSpot.y, 92, accuracy: 2)
    XCTAssertGreaterThan(hand.hotSpot.y, hand.image.extent.height * 0.85)
    XCTAssertGreaterThan(alphaAt(handP, x: Int(hand.hotSpot.x.rounded()), yFromTop: handP.h - 1 - Int(hand.hotSpot.y.rounded())), 100)

    // I-beam and dot hot spots are the centre of their image.
    XCTAssertEqual(ibeam.hotSpot.x, ibeam.image.extent.width / 2, accuracy: 0.75)
    XCTAssertEqual(ibeam.hotSpot.y, ibeam.image.extent.height / 2, accuracy: 0.75)
    XCTAssertEqual(ibeam.hotSpot.x, 22, accuracy: 1)
    XCTAssertEqual(ibeam.hotSpot.y, 50, accuracy: 1)
    XCTAssertEqual(dot.hotSpot.x, dot.image.extent.width / 2, accuracy: 0.75)
    XCTAssertEqual(dot.hotSpot.y, dot.image.extent.height / 2, accuracy: 0.75)
    XCTAssertEqual(dot.hotSpot.x, 50, accuracy: 1)
    XCTAssertEqual(dot.hotSpot.y, 50, accuracy: 1)

    // The hot spot lies on painted pixels for every shape.
    for (name, g) in [("arrow", arrow), ("hand", hand), ("iBeam", ibeam), ("dot", dot)] {
      let p = alphaPlane(g.image)
      let px = Int(g.hotSpot.x.rounded(.down))
      let pyTop = p.h - 1 - Int(g.hotSpot.y.rounded(.down))
      XCTAssertGreaterThan(alphaAt(p, x: px, yFromTop: pyTop), 0, "\(name) hot spot must land on the glyph")
      XCTAssertGreaterThan(alphaAt(p, x: min(p.w - 1, max(0, px)), yFromTop: min(p.h - 1, max(0, pyTop))), 0)
    }

    // Smaller than 4 px draws nothing.
    XCTAssertNil(CursorGlyph.make(.arrow, heightPx: 3.9, space: space))
    XCTAssertNil(CursorGlyph.make(.dot, heightPx: 0, space: space))
    XCTAssertNil(CursorGlyph.make(.hand, heightPx: .nan, space: space))
    XCTAssertNotNil(CursorGlyph.make(.dot, heightPx: 4, space: space))
  }

  func testGlyphIsSharpAtLargeSizes() throws {
    // At 400 px the I-beam stem's white/dark edge goes from transparent to opaque within 3 px (no upscaled bitmap).
    let g = try XCTUnwrap(CursorGlyph.make(.iBeam, heightPx: 400, space: space))
    let p = alphaPlane(g.image)
    XCTAssertGreaterThanOrEqual(p.h, 400)
    var found = false
    for y in 0..<p.h where !found {
      for x in 0..<p.w {
        let a0 = alphaAt(p, x: x, yFromTop: y)
        guard a0 <= 12 else { continue }  // under 5%
        for dx in 1...3 where x + dx < p.w {
          if alphaAt(p, x: x + dx, yFromTop: y) >= 243 { found = true; break }  // over 95%
        }
        if found { break }
      }
    }
    XCTAssertTrue(found, "alpha must cross from under 5% to over 95% within 3 px at 400 px")

    // The dot's ring edge is equally sharp, and its centre is translucent rather than opaque.
    let dot = try XCTUnwrap(CursorGlyph.make(.dot, heightPx: 400, space: space))
    let dp = alphaPlane(dot.image)
    let centre = alphaAt(dp, x: dp.w / 2, yFromTop: dp.h / 2)
    XCTAssertGreaterThan(centre, 120)
    XCTAssertLessThan(centre, 240)
    var dotFound = false
    let row = dp.h / 2
    for x in 0..<dp.w {
      if alphaAt(dp, x: x, yFromTop: row) <= 12 {
        for dx in 1...3 where x + dx < dp.w && alphaAt(dp, x: x + dx, yFromTop: row) >= 243 { dotFound = true }
      }
    }
    XCTAssertTrue(dotFound, "dot ring edge must be sharp at 400 px")
  }

  func testUnknownStyleFallsBackToArrow() {
    XCTAssertEqual(CursorGlyph.shape(style: "sparkle", recordedKind: "arrow"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "sparkle", recordedKind: "iBeam"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "", recordedKind: "hand"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "ARROW", recordedKind: "iBeam"), .arrow)
  }

  func testAutoStyleMapping() {
    XCTAssertEqual(CursorShape.allCases, [.arrow, .hand, .iBeam, .dot])
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: "iBeam"), .iBeam)
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: "hand"), .hand)
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: "arrow"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: "other"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: "resizeHorizontal"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: "resizeVertical"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "auto", recordedKind: ""), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "hand", recordedKind: "iBeam"), .hand)
    XCTAssertEqual(CursorGlyph.shape(style: "arrow", recordedKind: "hand"), .arrow)
    XCTAssertEqual(CursorGlyph.shape(style: "dot", recordedKind: "hand"), .dot)

    // The cache keys by shape and rounded height.
    let cache = CursorGlyphCache()
    let a = cache.glyph(.arrow, heightPx: 20.2)
    let b = cache.glyph(.arrow, heightPx: 20.4)
    let c = cache.glyph(.iBeam, heightPx: 20)
    XCTAssertNotNil(a); XCTAssertNotNil(b); XCTAssertNotNil(c)
    XCTAssertTrue(a?.image === b?.image)
    XCTAssertFalse(a?.image === c?.image)
    XCTAssertNil(cache.glyph(.arrow, heightPx: 3))
  }
}
