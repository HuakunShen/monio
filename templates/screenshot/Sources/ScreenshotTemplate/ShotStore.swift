// COPY ME (4 of 5): the app's own copy of a Shot.
//
// A Shot is already a value, but this store copies it into app-owned types on purpose: the app must not
// depend on the picker, the frozen frames, or the host staying alive. It survives a host restart.
import CoreGraphics
import Foundation
import ImageIO
import MonioPicker
import MonioPickerUI

struct StoredShot: Equatable, Identifiable {
  let id: String
  let pixelWidth: Int
  let pixelHeight: Int
  /// BGRA, top-down, `pixelWidth * 4` bytes per row. Owned by this value.
  let bgra: Data
  let selectionInPoints: CGRect
  let selectionInPixels: CGRect
  let synthetic: Bool

  init(copying shot: Shot, synthetic: Bool) {
    id = shot.id
    pixelWidth = shot.pixelWidth
    pixelHeight = shot.pixelHeight
    bgra = Data(shot.bytes)  // a real copy
    selectionInPoints = shot.selection.rectInPoints
    selectionInPixels = shot.selection.rectInPixels
    self.synthetic = synthetic
  }

  init(id: String, pixelWidth: Int, pixelHeight: Int, bgra: Data, synthetic: Bool = false) {
    self.id = id
    self.pixelWidth = pixelWidth
    self.pixelHeight = pixelHeight
    self.bgra = bgra
    selectionInPoints = .zero
    selectionInPixels = CGRect(x: 0, y: 0, width: pixelWidth, height: pixelHeight)
    self.synthetic = synthetic
  }

  var cgImage: CGImage? { PickerImage.cgImage(bgra: bgra, width: pixelWidth, height: pixelHeight) }

  func pngData() -> Data? { PNGCodec.encode(cgImage) }
}

enum PNGCodec {
  static func encode(_ image: CGImage?) -> Data? {
    guard let image else { return nil }
    let out = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(out, "public.png" as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(dest, image, nil)
    return CGImageDestinationFinalize(dest) ? out as Data : nil
  }

  /// BGRA bytes of a PNG (drawn into the same layout the picker uses).
  static func decodeBGRA(_ png: Data) -> (bgra: Data, width: Int, height: Int)? {
    guard let src = CGImageSourceCreateWithData(png as CFData, nil),
          let image = CGImageSourceCreateImageAtIndex(src, 0, nil),
          let bytes = PickerImage.bgra(from: image) else { return nil }
    return (bytes, image.width, image.height)
  }
}

@MainActor
final class ShotStore: ObservableObject {
  @Published private(set) var latest: StoredShot?

  @discardableResult
  func keep(_ shot: Shot, synthetic: Bool) -> StoredShot {
    let stored = StoredShot(copying: shot, synthetic: synthetic)
    latest = stored
    return stored
  }
}
