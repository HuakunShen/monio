// BGRA -> PNG or JPEG through ImageIO. No permission is involved.
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

struct ImageIOEncoder: ImageEncoder {
  func encode(_ image: RawImage, format: ImageFormat, quality: Double) throws -> Data {
    guard image.width > 0, image.height > 0, image.bgra.count == image.width * image.height * 4,
      let provider = CGDataProvider(data: Data(image.bgra) as CFData),
      let cg = CGImage(
        width: image.width, height: image.height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: image.width * 4,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue),
        provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
    else { throw HelperError(code: "internal", msg: "bad bitmap") }
    let out = NSMutableData()
    let type = (format == .png ? UTType.png : UTType.jpeg).identifier as CFString
    guard let dest = CGImageDestinationCreateWithData(out, type, 1, nil) else { throw HelperError(code: "internal", msg: "no encoder") }
    let props: [CFString: Any] = format == .jpeg ? [kCGImageDestinationLossyCompressionQuality: quality] : [:]
    CGImageDestinationAddImage(dest, cg, props as CFDictionary)
    guard CGImageDestinationFinalize(dest) else { throw HelperError(code: "internal", msg: "encode failed") }
    return out as Data
  }
}
