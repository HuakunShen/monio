// Synthetic BGRA frames for tests and the kill probe (no capture API, no permission).
import CoreVideo
import Foundation

public enum SyntheticFrames {
  /// A gradient frame; `index` shifts the gradient so consecutive frames differ (the encoder cannot skip them).
  public static func gradient(width: Int, height: Int, index: Int) -> CVPixelBuffer? {
    var pb: CVPixelBuffer?
    let attrs: [CFString: Any] = [kCVPixelBufferIOSurfacePropertiesKey: [:]]
    guard CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_32BGRA, attrs as CFDictionary, &pb) == kCVReturnSuccess, let pb else { return nil }
    CVPixelBufferLockBaseAddress(pb, [])
    defer { CVPixelBufferUnlockBaseAddress(pb, []) }
    guard let base = CVPixelBufferGetBaseAddress(pb) else { return nil }
    let stride = CVPixelBufferGetBytesPerRow(pb)
    for y in 0..<height {
      let row = base.advanced(by: y * stride).assumingMemoryBound(to: UInt8.self)
      for x in 0..<width {
        row[x * 4 + 0] = UInt8((x * 255 / max(1, width) + index * 7) & 0xFF)
        row[x * 4 + 1] = UInt8((y * 255 / max(1, height) + index * 3) & 0xFF)
        row[x * 4 + 2] = UInt8((index * 11) & 0xFF)
        row[x * 4 + 3] = 255
      }
    }
    return pb
  }
}

public func hostNowNs() -> UInt64 { DispatchTime.now().uptimeNanoseconds }
