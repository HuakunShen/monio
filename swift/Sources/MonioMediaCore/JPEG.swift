import CoreImage
import CoreVideo
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Pixel buffer -> JPEG, shared by every video source so each one encodes once and consumers share the bytes.
public final class JPEGEncoder: @unchecked Sendable {
  private let ctx = CIContext(options: [.useSoftwareRenderer: false])
  private let space = CGColorSpace(name: CGColorSpace.sRGB)!
  public let quality: Double
  private let maxWidth: Int
  public init(quality: Double = 0.7, maxWidth: Int = 1920) { self.quality = quality; self.maxWidth = maxWidth }
  public func encode(_ pb: CVPixelBuffer) -> (data: Data, width: Int, height: Int)? {
    var img = CIImage(cvPixelBuffer: pb)
    let w = Int(img.extent.width), h = Int(img.extent.height)
    var ow = w, oh = h
    if w > maxWidth {
      let s = CGFloat(maxWidth) / CGFloat(w)
      img = img.transformed(by: CGAffineTransform(scaleX: s, y: s)); ow = maxWidth; oh = Int(CGFloat(h) * s)
    }
    guard let d = ctx.jpegRepresentation(of: img, colorSpace: space,
                                         options: [kCGImageDestinationLossyCompressionQuality as CIImageRepresentationOption: quality])
    else { return nil }
    return (d, ow, oh)
  }
}
