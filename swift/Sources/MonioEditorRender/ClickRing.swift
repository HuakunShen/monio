// The click effect: a ring that grows out of the click point and fades. Its size follows the drawn cursor's (output
// pixels), never the zoom.
import CoreGraphics
import Foundation

enum ClickRing {
  /// Seconds of output.
  static let duration = 0.45

  /// The ring at `progress` 0..<1, centred in a square bitmap.
  static func image(progress: Double, cursorHeightPx h: Double, space: CGColorSpace) -> CGImage? {
    guard h.isFinite, h >= 4, h <= 4096 else { return nil }
    let grown = 1 - (1 - progress) * (1 - progress)
    let radius = h * (0.3 + 0.8 * grown)
    let width = max(1.5, h * 0.09)
    let alpha = 1 - progress * progress
    let side = Int((2 * (radius + 2 * width)).rounded(.up))
    guard let ctx = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let c = Double(side) / 2
    let circle = CGRect(x: c - radius, y: c - radius, width: 2 * radius, height: 2 * radius)
    func color(_ white: Double, _ a: Double) -> CGColor { CGColor(colorSpace: space, components: [white, white, white, a])! }
    ctx.setFillColor(color(1, 0.18 * (1 - progress)))
    ctx.fillEllipse(in: circle)
    // A dark edge under the white line keeps the ring visible on light and dark content.
    ctx.setStrokeColor(color(0, 0.35 * alpha)); ctx.setLineWidth(width * 1.9); ctx.strokeEllipse(in: circle)
    ctx.setStrokeColor(color(1, 0.95 * alpha)); ctx.setLineWidth(width); ctx.strokeEllipse(in: circle)
    return ctx.makeImage()
  }
}
