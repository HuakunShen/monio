// COPY ME (5 of 5): consumer 2, headless. No window, no AppKit run loop, no host.
//   ScreenshotTemplate --headless-digest <png path>
// Same code runs on the in-memory shot (digest.json written after a pick) and on a PNG file.
import CryptoKit
import Foundation

struct ShotDigest: Codable, Equatable {
  var width: Int
  var height: Int
  /// SHA-256 of the BGRA pixel bytes (top-down, no row padding), lowercase hex.
  var sha256: String
  /// Mean colour over all pixels, 0...255, rounded to 3 decimals.
  var meanR: Double
  var meanG: Double
  var meanB: Double
  /// 16 rows x 16 columns of mean luminance (Rec. 709, integer 0...255), row 0 on top.
  var luminanceGrid: [[Int]]
}

enum Digest {
  static let gridSize = 16

  /// Deterministic: integer arithmetic only until the final rounding.
  static func compute(bgra: Data, width: Int, height: Int) -> ShotDigest? {
    guard width > 0, height > 0, bgra.count == width * height * 4 else { return nil }
    let hash = SHA256.hash(data: bgra).map { String(format: "%02x", $0) }.joined()
    var sumR = 0, sumG = 0, sumB = 0
    let n = gridSize
    var cellSum = [Int](repeating: 0, count: n * n)  // sum of (2126 R + 7152 G + 722 B)
    var cellCount = [Int](repeating: 0, count: n * n)
    bgra.withUnsafeBytes { raw in
      let p = raw.bindMemory(to: UInt8.self)
      for y in 0..<height {
        let gy = min(y * n / height, n - 1)
        for x in 0..<width {
          let o = (y * width + x) * 4
          let b = Int(p[o]), g = Int(p[o + 1]), r = Int(p[o + 2])
          sumR += r; sumG += g; sumB += b
          let cell = gy * n + min(x * n / width, n - 1)
          cellSum[cell] += 2126 * r + 7152 * g + 722 * b
          cellCount[cell] += 1
        }
      }
    }
    let total = Double(width * height)
    func mean(_ s: Int) -> Double { (Double(s) / total * 1000).rounded() / 1000 }
    var grid: [[Int]] = []
    for row in 0..<n {
      grid.append((0..<n).map { col in
        let c = cellCount[row * n + col]
        // Cells can be empty when the image is smaller than 16 px: reuse the nearest source pixel's cell.
        guard c > 0 else { return 0 }
        return (cellSum[row * n + col] + c * 5000) / (c * 10000)
      })
    }
    return ShotDigest(width: width, height: height, sha256: hash,
                      meanR: mean(sumR), meanG: mean(sumG), meanB: mean(sumB), luminanceGrid: grid)
  }

  static func compute(pngAt url: URL) throws -> ShotDigest {
    let data = try Data(contentsOf: url)
    guard let decoded = PNGCodec.decodeBGRA(data),
          let digest = compute(bgra: decoded.bgra, width: decoded.width, height: decoded.height) else {
      throw CocoaError(.fileReadCorruptFile)
    }
    return digest
  }

  static func json(_ digest: ShotDigest) throws -> Data {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try encoder.encode(digest)
  }
}
