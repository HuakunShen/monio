// COPY ME (optional, consumer 3): screenshot -> text with Apple Vision, on device.
//   ScreenshotTemplate --headless-ocr <png> --ocr-out <json>
// No network. No permission API: Vision reads pixels the app already holds. Works on the app's own StoredShot.
import CoreGraphics
import Foundation
import ImageIO
import MonioPickerUI
import Vision

/// Normalized 0...1 of the image size, TOP-LEFT origin: `y = 0` is the top row.
/// Vision reports bottom-left boxes; `OCRConsumer` flips them once, here.
struct OCRBox: Codable, Equatable {
  var x: Double
  var y: Double
  var width: Double
  var height: Double
}

struct OCRLine: Codable, Equatable {
  var text: String
  var confidence: Double
  var box: OCRBox
}

struct OCRResult: Codable, Equatable {
  var lines: [OCRLine]
  /// The lines joined by "\n", in the same order.
  var fullText: String
  /// The recognition language that was requested (en-US by default).
  var languageHint: String
  var durationMs: Double
}

enum OCRError: Error, Equatable {
  case imageTooSmall(width: Int, height: Int)
  case invalidPixels
  case unreadablePNG
  case recognitionFailed(String)
}

enum OCRConsumer {
  static let minimumSide = 8
  static let defaultLanguage = "en-US"

  /// BGRA pixels (top-down, `width * 4` bytes per row), as held by `StoredShot`.
  static func recognize(bgra: Data, width: Int, height: Int, language: String = defaultLanguage) throws -> OCRResult {
    try checkSize(width: width, height: height)
    guard let image = PickerImage.cgImage(bgra: bgra, width: width, height: height) else { throw OCRError.invalidPixels }
    return try recognize(cgImage: image, language: language)
  }

  static func recognize(shot: StoredShot, language: String = defaultLanguage) throws -> OCRResult {
    try recognize(bgra: shot.bgra, width: shot.pixelWidth, height: shot.pixelHeight, language: language)
  }

  static func recognize(pngAt url: URL, language: String = defaultLanguage) throws -> OCRResult {
    let data = try Data(contentsOf: url)
    guard let source = CGImageSourceCreateWithData(data as CFData, nil),
          let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
      throw OCRError.unreadablePNG
    }
    return try recognize(cgImage: image, language: language)
  }

  static func recognize(cgImage image: CGImage, language: String = defaultLanguage) throws -> OCRResult {
    try checkSize(width: image.width, height: image.height)
    let started = Date()
    let request = VNRecognizeTextRequest()
    request.recognitionLevel = .accurate
    request.recognitionLanguages = [language]
    request.usesLanguageCorrection = true
    do {
      try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
    } catch {
      throw OCRError.recognitionFailed("\(error)")
    }
    var lines: [OCRLine] = []
    for observation in request.results ?? [] {
      guard let candidate = observation.topCandidates(1).first else { continue }
      let b = observation.boundingBox  // normalized, bottom-left origin
      let box = OCRBox(x: Double(b.minX), y: Double(1 - b.maxY), width: Double(b.width), height: Double(b.height))
      lines.append(OCRLine(text: candidate.string, confidence: Double(candidate.confidence), box: box))
    }
    lines = ordered(lines)
    let elapsedMs = (Date().timeIntervalSince(started) * 1000 * 1000).rounded() / 1000
    return OCRResult(lines: lines, fullText: lines.map(\.text).joined(separator: "\n"),
                     languageHint: language, durationMs: elapsedMs)
  }

  /// Top-to-bottom, then left-to-right, with the text as the last tie-break: the same pixels always give the same order.
  static func ordered(_ lines: [OCRLine]) -> [OCRLine] {
    lines.sorted { a, b in
      if a.box.y != b.box.y { return a.box.y < b.box.y }
      if a.box.x != b.box.x { return a.box.x < b.box.x }
      return a.text < b.text
    }
  }

  static func json(_ result: OCRResult) throws -> Data {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try encoder.encode(result)
  }

  private static func checkSize(width: Int, height: Int) throws {
    guard width >= minimumSide, height >= minimumSide else { throw OCRError.imageTooSmall(width: width, height: height) }
  }
}
