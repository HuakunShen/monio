// Test fixture generator for the OCR consumer. Nothing is checked in as a binary: the PNG is drawn with
// CoreText into a CGContext at test time, written into a fresh directory under the temporary directory
// (TMPDIR; the lane sets TMPDIR=/Users/hk/.xross-tmp), and removed by the test that made it.
import CoreGraphics
import CoreText
import Foundation
import ImageIO
import MonioPickerUI
@testable import ScreenshotTemplate

enum OCRFixture {
  static let width = 600
  static let height = 400
  /// Top line: black 44 pt bold text, baseline 110 rows from the top.
  static let line1 = "MONIO OCR 12345"
  /// Second line: baseline 300 rows from the top.
  static let line2 = "Hello Kunkun"
  static let line1Baseline = 110
  static let line2Baseline = 300

  /// Black text on white, drawn with CoreText. Nil only if CoreGraphics cannot create the context.
  static func makeImage() -> CGImage? {
    guard let context = CGContext(
      data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
      space: CGColorSpaceCreateDeviceRGB(),
      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    ) else { return nil }
    context.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
    context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    let font = CTFontCreateWithName("Helvetica-Bold" as CFString, 44, nil)
    let attributes: [NSAttributedString.Key: Any] = [
      NSAttributedString.Key(kCTFontAttributeName as String): font,
      NSAttributedString.Key(kCTForegroundColorAttributeName as String): CGColor(red: 0, green: 0, blue: 0, alpha: 1),
    ]
    for (text, baseline) in [(line1, line1Baseline), (line2, line2Baseline)] {
      let line = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes))
      // CoreGraphics origin is bottom-left: convert the top-down baseline.
      context.textPosition = CGPoint(x: 40, y: CGFloat(height - baseline))
      CTLineDraw(line, context)
    }
    return context.makeImage()
  }

  /// The same pixels in the template's BGRA layout (what the picker and StoredShot hold).
  static func bgra() -> Data? {
    guard let image = makeImage() else { return nil }
    return PickerImage.bgra(from: image)
  }

  /// A fresh, empty work directory under the temporary directory. The caller removes it.
  /// MONIO_OCR_TMP (the scripts set it to /Users/hk/.xross-tmp) wins; otherwise the temporary directory.
  static func makeWorkDir() throws -> URL {
    let base = ProcessInfo.processInfo.environment["MONIO_OCR_TMP"].map { URL(fileURLWithPath: $0) }
      ?? FileManager.default.temporaryDirectory
    let dir = base.appendingPathComponent("ocr-\(UUID().uuidString.prefix(8))")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir
  }

  static func writePNG(_ image: CGImage, to url: URL) throws {
    guard let destination = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
      throw CocoaError(.fileWriteUnknown)
    }
    CGImageDestinationAddImage(destination, image, nil)
    guard CGImageDestinationFinalize(destination) else { throw CocoaError(.fileWriteUnknown) }
  }

  /// A solid white BGRA buffer (no text): the blank-image case.
  static func whiteBGRA(width: Int, height: Int) -> Data {
    Data(repeating: 255, count: width * height * 4)
  }
}
