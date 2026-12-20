// Original vector cursor shapes (arrow, hand, iBeam, dot), drawn with CoreGraphics at the exact output pixel height
// and cached per (shape, integer height). No bitmaps are scaled up: a glyph is rasterised once at the size it is drawn.
// Hot spots are in pixels from the image's bottom-left corner with y pointing up.
import CoreGraphics
import CoreImage
import Foundation

struct CursorGlyphImage {
  let image: CIImage
  let hotSpot: CGPoint
}

enum CursorShape: String, CaseIterable {
  case arrow, hand, iBeam, dot
}

enum CursorGlyph {
  /// Nominal width / height of each drawing.
  private static func aspect(_ shape: CursorShape) -> Double {
    switch shape {
    case .arrow: return 0.72
    case .hand: return 0.70
    case .iBeam: return 0.44
    case .dot: return 1.0
    }
  }

  /// nil under 4 px (or non-finite input).
  static func make(_ shape: CursorShape, heightPx: Double, space: CGColorSpace) -> CursorGlyphImage? {
    guard heightPx.isFinite, heightPx >= 4 else { return nil }
    let h = Int(heightPx.rounded())
    guard h >= 4 else { return nil }
    let w = max(4, Int((aspect(shape) * Double(h)).rounded(.up)))
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    ctx.setAllowsAntialiasing(true)
    ctx.setShouldAntialias(true)
    ctx.interpolationQuality = .high
    let s = Double(h)
    let hot: CGPoint
    switch shape {
    case .arrow:
      hot = drawArrow(ctx, s: s, space: space)
    case .hand:
      hot = drawHand(ctx, s: s, space: space)
    case .iBeam:
      hot = drawIBeam(ctx, s: s, space: space)
    case .dot:
      hot = drawDot(ctx, s: s, space: space)
    }
    guard let cg = ctx.makeImage() else { return nil }
    return CursorGlyphImage(image: CIImage(cgImage: cg), hotSpot: hot)
  }

  /// Which shape to draw for a look and a recorded kind.
  static func shape(style: String, recordedKind: String) -> CursorShape {
    switch style {
    case "auto":
      switch recordedKind {
      case "iBeam": return .iBeam
      case "hand": return .hand
      default: return .arrow
      }
    case "arrow": return .arrow
    case "hand": return .hand
    case "dot": return .dot
    default: return .arrow
    }
  }

  // MARK: drawings (coordinates are fractions of the pixel height; y-up in CGContext space)

  private static func color(_ space: CGColorSpace, _ r: Double, _ g: Double, _ b: Double, _ a: Double = 1) -> CGColor {
    CGColor(colorSpace: space, components: [r, g, b, a])!
  }

  /// Point from a top-down fraction (x from left, yDown from top) to CG y-up pixels.
  private static func pt(_ x: Double, _ yDown: Double, _ s: Double) -> CGPoint {
    CGPoint(x: x * s, y: (1 - yDown) * s)
  }

  private static func drawArrow(_ ctx: CGContext, s: Double, space: CGColorSpace) -> CGPoint {
    // Seven-point pointer with its own proportions: tip top-left, straight left flank, notch and angled tail.
    let topDown: [(Double, Double)] = [
      (0.11, 0.07), (0.11, 0.76), (0.26, 0.63), (0.37, 0.88), (0.49, 0.82), (0.37, 0.57), (0.62, 0.57),
    ]
    let path = CGMutablePath()
    for (i, p) in topDown.enumerated() {
      let q = pt(p.0, p.1, s)
      if i == 0 { path.move(to: q) } else { path.addLine(to: q) }
    }
    path.closeSubpath()

    let dark = color(space, 0.10, 0.11, 0.13)
    let white = color(space, 1, 1, 1)

    // Soft shadow under the dark fill.
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: -0.012 * s, height: -0.02 * s), blur: 0.03 * s,
                  color: color(space, 0, 0, 0, 0.35))
    ctx.addPath(path)
    ctx.setFillColor(dark)
    ctx.fillPath()
    ctx.restoreGState()

    // White outline, 6% of the height.
    ctx.addPath(path)
    ctx.setStrokeColor(white)
    ctx.setLineWidth(0.06 * s)
    ctx.setLineJoin(.round)
    ctx.strokePath()

    // Dark fill on top of the inner half of the outline.
    ctx.addPath(path)
    ctx.setFillColor(dark)
    ctx.fillPath()

    return pt(0.11, 0.07, s)
  }

  private static func roundedPath(_ x: Double, _ yDown: Double, _ w: Double, _ h: Double, _ radius: Double, _ s: Double,
                                  rotate: Double = 0) -> CGPath {
    let r = CGRect(x: x * s, y: (1 - yDown - h) * s, width: w * s, height: h * s)
    let rad = radius * s
    let base = CGPath(roundedRect: r, cornerWidth: rad, cornerHeight: rad, transform: nil)
    guard rotate != 0 else { return base }
    let c = CGPoint(x: r.midX, y: r.midY)
    var t = CGAffineTransform(translationX: c.x, y: c.y).rotated(by: rotate).translatedBy(x: -c.x, y: -c.y)
    return base.copy(using: &t) ?? base
  }

  private static func drawHand(_ ctx: CGContext, s: Double, space: CGColorSpace) -> CGPoint {
    // Fresh geometric hand: palm, upright index finger, three folded fingers and an angled thumb.
    let shapes: [CGPath] = [
      roundedPath(0.24, 0.44, 0.38, 0.44, 0.10, s),
      roundedPath(0.25, 0.08, 0.13, 0.44, 0.065, s),
      roundedPath(0.38, 0.25, 0.11, 0.30, 0.055, s),
      roundedPath(0.49, 0.31, 0.10, 0.26, 0.05, s),
      roundedPath(0.59, 0.38, 0.09, 0.22, 0.045, s),
      roundedPath(0.145, 0.45, 0.13, 0.30, 0.065, s, rotate: 0.42),
    ]
    let dark = color(space, 0.10, 0.11, 0.13)
    let white = color(space, 1, 1, 1)
    for p in shapes { ctx.addPath(p); ctx.setFillColor(white); ctx.fillPath() }
    for p in shapes {
      ctx.addPath(p)
      ctx.setStrokeColor(dark)
      ctx.setLineWidth(0.05 * s)
      ctx.setLineJoin(.round)
      ctx.strokePath()
    }
    for p in shapes { ctx.addPath(p); ctx.setFillColor(white); ctx.fillPath() }
    return pt(0.315, 0.08, s)
  }

  private static func drawIBeam(_ ctx: CGContext, s: Double, space: CGColorSpace) -> CGPoint {
    let topDown: [(Double, Double)] = [
      (0.06, 0.06), (0.38, 0.06), (0.38, 0.14), (0.27, 0.14), (0.27, 0.86), (0.38, 0.86), (0.38, 0.94),
      (0.06, 0.94), (0.06, 0.86), (0.17, 0.86), (0.17, 0.14), (0.06, 0.14),
    ]
    let path = CGMutablePath()
    for (i, p) in topDown.enumerated() {
      let q = pt(p.0, p.1, s)
      if i == 0 { path.move(to: q) } else { path.addLine(to: q) }
    }
    path.closeSubpath()
    let dark = color(space, 0.10, 0.11, 0.13)
    ctx.addPath(path)
    ctx.setStrokeColor(color(space, 1, 1, 1))
    ctx.setLineWidth(0.06 * s)
    ctx.setLineJoin(.round)
    ctx.strokePath()
    ctx.addPath(path)
    ctx.setFillColor(dark)
    ctx.fillPath()
    return CGPoint(x: 0.22 * s, y: 0.5 * s)
  }

  private static func drawDot(_ ctx: CGContext, s: Double, space: CGColorSpace) -> CGPoint {
    let c = CGPoint(x: 0.5 * s, y: 0.5 * s)
    let r = 0.34 * s
    let disc = CGPath(ellipseIn: CGRect(x: c.x - r, y: c.y - r, width: 2 * r, height: 2 * r), transform: nil)
    ctx.addPath(disc)
    ctx.setFillColor(color(space, 1, 1, 1, 0.72))
    ctx.fillPath()
    ctx.addPath(disc)
    ctx.setStrokeColor(color(space, 0.10, 0.11, 0.13))
    ctx.setLineWidth(0.08 * s)
    ctx.strokePath()
    return c
  }
}

/// Thread-safe glyph cache keyed by shape and integer pixel height; cleared when it grows past 128 entries.
final class CursorGlyphCache: @unchecked Sendable {
  private let lock = NSLock()
  private var cache: [String: CursorGlyphImage] = [:]
  private let space = CGColorSpace(name: CGColorSpace.sRGB)!

  func glyph(_ shape: CursorShape, heightPx: Double) -> CursorGlyphImage? {
    guard heightPx.isFinite, heightPx >= 4 else { return nil }
    let h = Int(heightPx.rounded())
    guard h >= 4 else { return nil }
    let key = "\(shape.rawValue):\(h)"
    lock.lock()
    defer { lock.unlock() }
    if let hit = cache[key] { return hit }
    if cache.count > 128 { cache.removeAll() }
    guard let g = CursorGlyph.make(shape, heightPx: Double(h), space: space) else { return nil }
    cache[key] = g
    return g
  }
}
