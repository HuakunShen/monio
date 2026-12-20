// The parts of the backdrop beyond a solid colour: a linear gradient and an aspect-filled image. Both are drawn once, into
// the bitmap the frame renderer composites every frame over.
import CoreGraphics
import Foundation
import ImageIO
import MonioEditorCore

public enum BackdropImage {
  public static let maxFileBytes = 32 << 20
  /// Largest width or height accepted, in pixels.
  public static let maxSide = 8192

  /// Reads the image at `url`, scaled down (never up) to what covering `canvas` needs, with its orientation applied.
  /// `name` is the path the error reports.
  public static func load(_ url: URL, name: String, covering canvas: CGSize) throws -> CGImage {
    let unreadable = ExportError.backgroundImageUnreadable(name)
    let file = url.resolvingSymlinksInPath()
    // Only a regular file: opening a pipe or a device could block for ever.
    guard let attrs = try? FileManager.default.attributesOfItem(atPath: file.path),
      attrs[.type] as? FileAttributeType == .typeRegular else { throw unreadable }
    guard (attrs[.size] as? Int ?? .max) <= maxFileBytes else { throw ExportError.backgroundImageTooLarge(name) }
    guard let source = CGImageSourceCreateWithURL(file as CFURL, nil), CGImageSourceGetCount(source) > 0,
      let props = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
      var w = (props[kCGImagePropertyPixelWidth] as? NSNumber)?.doubleValue,
      var h = (props[kCGImagePropertyPixelHeight] as? NSNumber)?.doubleValue, w >= 1, h >= 1
    else { throw unreadable }
    // Checked before decoding: a small file can declare an enormous picture.
    guard w <= Double(maxSide), h <= Double(maxSide) else { throw ExportError.backgroundImageTooLarge(name) }
    if let o = (props[kCGImagePropertyOrientation] as? NSNumber)?.intValue, o >= 5 { swap(&w, &h) }
    let scale = min(1, max(Double(canvas.width) / w, Double(canvas.height) / h))
    let options: [CFString: Any] = [
      kCGImageSourceCreateThumbnailFromImageAlways: true,
      kCGImageSourceCreateThumbnailWithTransform: true,
      kCGImageSourceThumbnailMaxPixelSize: Int((max(w, h) * scale).rounded(.up)),
    ]
    guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary),
      CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete else { throw unreadable }
    return image
  }

  static func drawAspectFill(_ image: CGImage, in ctx: CGContext, size: CGSize) {
    let scale = max(size.width / CGFloat(image.width), size.height / CGFloat(image.height))
    let w = CGFloat(image.width) * scale, h = CGFloat(image.height) * scale
    ctx.saveGState()
    ctx.interpolationQuality = .high
    ctx.draw(image, in: CGRect(x: (size.width - w) / 2, y: (size.height - h) / 2, width: w, height: h))
    ctx.restoreGState()
  }

  /// Evenly spaced stops along `angle` (top-left based, so y is flipped here), long enough that two opposite corners
  /// get exactly the first and last colour.
  static func draw(_ gradient: BackdropGradient, in ctx: CGContext, size: CGSize, space: CGColorSpace) {
    let colors = gradient.colors.compactMap { CGColor(colorSpace: space, components: [$0.r, $0.g, $0.b, $0.a]) }
    guard colors.count >= 2, let g = CGGradient(colorsSpace: space, colors: colors as CFArray, locations: nil) else { return }
    let a = gradient.angle * .pi / 180
    let dx = cos(a), dy = -sin(a)
    let half = (abs(dx) * Double(size.width) + abs(dy) * Double(size.height)) / 2
    let mx = Double(size.width) / 2, my = Double(size.height) / 2
    ctx.drawLinearGradient(g, start: CGPoint(x: mx - dx * half, y: my - dy * half), end: CGPoint(x: mx + dx * half, y: my + dy * half),
                           options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
  }
}
