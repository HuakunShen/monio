import AVFoundation
import CoreGraphics
import XCTest
@testable import MonioRecorder
import MonioRecordManifest

final class HandClock: @unchecked Sendable {
  private let lock = NSLock()
  private var ns: UInt64 = 5_000_000_000
  var value: UInt64 { lock.lock(); defer { lock.unlock() }; return ns }
  func advance(sec: Double) { lock.lock(); ns += UInt64(sec * 1e9); lock.unlock() }
}

/// Real encoder, synthetic sources (TestPatternVideo = SyntheticFrames gradient, TestToneAudio = AudioChunk.tone), driven by a hand clock.
enum Fixture {
  static let root: URL = {
    let u = URL(fileURLWithPath: "/Users/hk/.xross-tmp/rec-r9-\(UUID().uuidString.prefix(8))", isDirectory: true)
    try? FileManager.default.createDirectory(at: u, withIntermediateDirectories: true)
    return u
  }()
  /// 6 s, 320x180, 30 fps, system audio + mic.
  static let rec: URL = try! make(id: "src", seconds: 6, width: 320, height: 180)

  /// 30 s, 640x360: long enough that an export is still running when the first progress report arrives.
  static let long: URL = try! make(id: "long", seconds: 30, width: 640, height: 360)

  static func make(id: String, seconds: Double, width: Int, height: Int, fps: Int = 30) throws -> URL {
    let now = HandClock()
    let s = RecordSession(directory: root, recordingId: id, options: RecordOptions(fps: fps, systemAudioSampleRate: 48_000, micSampleRate: 48_000), now: { now.value })
    try s.start()
    for i in 0..<Int(seconds * Double(fps)) {
      if let pb = SyntheticFrames.gradient(width: width, height: height, index: i) { s.appendVideo(pb) }
      s.appendSystemAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 48_000 / fps, startFrame: i * (48_000 / fps)))
      s.appendMic(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: 48_000 / fps, startFrame: i * (48_000 / fps)))
      now.advance(sec: 1.0 / Double(fps))
    }
    let r = s.stop()
    guard let url = r.recURL, r.state == .done else { throw NSError(domain: "fixture", code: 1) }
    return url
  }

  /// Known pointer line of a cursor recording: horizontal at y = 0.5, x from 0.2 to 0.8 over `seconds`.
  static func cursorPoint(at t: Double, seconds: Double) -> (x: Double, y: Double) {
    let f = seconds > 0 ? min(1, max(0, t / seconds)) : 0
    return (0.2 + 0.6 * f, 0.5)
  }

  /// A `.rec` with the cursor NOT in the pixels (`cursorInVideo: false`) and a `captureNormalized` pointer track:
  /// gradient frames only up to `lastVideoSec`, samples every 1/120 s along `cursorPoint` until `seconds`, and `clicks`.
  static func makeCursorRec(id: String, seconds: Double, lastVideoSec: Double? = nil, clicks: [(t: Double, x: Double, y: Double)] = [],
                            kindAt: ((Double) -> String?)? = nil, width: Int = 320, height: Int = 180, fps: Int = 30) throws -> URL {
    let lastVideo = min(lastVideoSec ?? seconds, seconds)
    let now = HandClock()
    let t0 = now.value
    let pointer = PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, includeKeys: false,
                                      space: PointerSpace(kind: "display", widthPt: 400, heightPt: 225), sampleHz: 120)
    let options = RecordOptions(fps: fps, pointerTrack: pointer, cursorInVideo: false)
    let s = RecordSession(directory: root, recordingId: id, options: options, now: { now.value })
    try s.start()
    let frameCount = max(1, Int((lastVideo * Double(fps) + 1e-9).rounded(.down)))
    for i in 0..<frameCount {
      if let pb = SyntheticFrames.gradient(width: width, height: height, index: i) {
        s.appendVideo(pb, hostNs: t0 + UInt64((Double(i) / Double(fps) * 1e9).rounded()))
      }
    }
    let ticks = max(0, Int((seconds * 120 + 1e-9).rounded(.down)))
    for k in 0...ticks {
      let t = Double(k) / 120.0
      let p = cursorPoint(at: t, seconds: seconds)
      let ns = t0 + UInt64((t * 1e9).rounded())
      s.appendPointer(x: p.x, y: p.y, event: .move, visible: true, kind: kindAt?(t), hostNs: ns)
    }
    for c in clicks {
      let ns = t0 + UInt64((c.t * 1e9).rounded())
      s.appendPointerClick(x: c.x, y: c.y, button: "left", hostNs: ns)
    }
    let r = s.stop()
    guard let url = r.recURL, r.state == .done else { throw NSError(domain: "fixture", code: 1) }
    return url
  }

  static func copy(of rec: URL = Fixture.rec) throws -> URL {
    let dst = root.appendingPathComponent("copy-\(UUID().uuidString.prefix(6)).rec")
    try FileManager.default.copyItem(at: rec, to: dst)
    return dst
  }

  static func outURL(_ name: String = "out", ext: String = "mp4") -> URL { root.appendingPathComponent("\(name)-\(UUID().uuidString.prefix(6)).\(ext)") }
  static func cleanup() { try? FileManager.default.removeItem(at: root) }
}

struct MediaInfo { var duration: Double; var size: CGSize; var video: Int; var audio: Int; var codec: String; var audioDurations: [Double] }

func inspect(_ url: URL) async throws -> MediaInfo {
  let a = AVURLAsset(url: url)
  let v = try await a.loadTracks(withMediaType: .video)
  let au = try await a.loadTracks(withMediaType: .audio)
  var size = CGSize.zero, codec = ""
  if let t = v.first {
    let n = try await t.load(.naturalSize), tr = try await t.load(.preferredTransform)
    let s = n.applying(tr); size = CGSize(width: abs(s.width), height: abs(s.height))
    if let fd = try await t.load(.formatDescriptions).first {
      let st = CMFormatDescriptionGetMediaSubType(fd)
      codec = String(bytes: [UInt8((st >> 24) & 0xFF), UInt8((st >> 16) & 0xFF), UInt8((st >> 8) & 0xFF), UInt8(st & 0xFF)], encoding: .ascii) ?? ""
    }
  }
  var ad: [Double] = []
  for t in au { ad.append(try await t.load(.timeRange).duration.seconds) }
  return MediaInfo(duration: try await a.load(.duration).seconds, size: size, video: v.count, audio: au.count, codec: codec, audioDurations: ad)
}

func frame(_ url: URL, at t: Double) async throws -> CGImage {
  let g = AVAssetImageGenerator(asset: AVURLAsset(url: url))
  g.appliesPreferredTrackTransform = true
  g.requestedTimeToleranceBefore = CMTime(seconds: 0.02, preferredTimescale: 600)
  g.requestedTimeToleranceAfter = CMTime(seconds: 0.02, preferredTimescale: 600)
  return try await g.image(at: CMTime(seconds: t, preferredTimescale: 600)).image
}

/// Mean RGB (0...255) over a normalized top-left rect of `img`.
func meanColor(_ img: CGImage, x: Double, y: Double, w: Double, h: Double) -> (r: Double, g: Double, b: Double) {
  let W = img.width, H = img.height
  var data = [UInt8](repeating: 0, count: W * H * 4)
  let ctx = CGContext(data: &data, width: W, height: H, bitsPerComponent: 8, bytesPerRow: W * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  ctx.draw(img, in: CGRect(x: 0, y: 0, width: W, height: H))
  let x0 = max(0, Int(x * Double(W))), x1 = min(W, max(x0 + 1, Int((x + w) * Double(W))))
  let y0 = max(0, Int(y * Double(H))), y1 = min(H, max(y0 + 1, Int((y + h) * Double(H))))
  var r = 0.0, g = 0.0, b = 0.0, n = 0.0
  for yy in y0..<y1 { for xx in x0..<x1 { let o = (yy * W + xx) * 4; r += Double(data[o]); g += Double(data[o + 1]); b += Double(data[o + 2]); n += 1 } }
  return (r / n, g / n, b / n)
}

func colorDistance(_ a: (r: Double, g: Double, b: Double), _ b: (r: Double, g: Double, b: Double)) -> Double { abs(a.r - b.r) + abs(a.g - b.g) + abs(a.b - b.b) }

/// RGBA bytes in top-left row order, laid out like `meanColor` reads them.
func rgbaBytes(_ img: CGImage) -> (w: Int, h: Int, data: [UInt8]) {
  let W = img.width, H = img.height
  var data = [UInt8](repeating: 0, count: W * H * 4)
  data.withUnsafeMutableBytes { raw in
    let ctx = CGContext(data: raw.baseAddress, width: W, height: H, bitsPerComponent: 8, bytesPerRow: W * 4,
                        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.draw(img, in: CGRect(x: 0, y: 0, width: W, height: H))
  }
  return (W, H, data)
}

/// Number of pixels whose summed RGB difference exceeds `threshold`.
func diffPixelCount(_ a: CGImage, _ b: CGImage, threshold: Int = 30) -> Int {
  let A = rgbaBytes(a), B = rgbaBytes(b)
  guard A.w == B.w, A.h == B.h else { return 0 }
  var n = 0
  for i in stride(from: 0, to: A.data.count, by: 4) {
    let d = abs(Int(A.data[i]) - Int(B.data[i])) + abs(Int(A.data[i + 1]) - Int(B.data[i + 1])) + abs(Int(A.data[i + 2]) - Int(B.data[i + 2]))
    if d > threshold { n += 1 }
  }
  return n
}

/// Pixel bounding box (top-left origin, x/y min then size) of the pixels that differ by more than `threshold`.
func diffPixelBounds(_ a: CGImage, _ b: CGImage, threshold: Int = 30) -> CGRect? {
  let A = rgbaBytes(a), B = rgbaBytes(b)
  guard A.w == B.w, A.h == B.h else { return nil }
  var minX = A.w, minY = A.h, maxX = -1, maxY = -1
  for y in 0..<A.h {
    for x in 0..<A.w {
      let i = (y * A.w + x) * 4
      let d = abs(Int(A.data[i]) - Int(B.data[i])) + abs(Int(A.data[i + 1]) - Int(B.data[i + 1])) + abs(Int(A.data[i + 2]) - Int(B.data[i + 2]))
      if d > threshold {
        minX = min(minX, x); minY = min(minY, y); maxX = max(maxX, x); maxY = max(maxY, y)
      }
    }
  }
  guard maxX >= minX else { return nil }
  return CGRect(x: minX, y: minY, width: maxX - minX + 1, height: maxY - minY + 1)
}

func videoFrameCount(_ url: URL) async throws -> Int {
  let a = AVURLAsset(url: url)
  guard let t = try await a.loadTracks(withMediaType: .video).first else { return 0 }
  let r = try AVAssetReader(asset: a)
  let out = AVAssetReaderTrackOutput(track: t, outputSettings: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA])
  r.add(out); r.startReading()
  var n = 0
  while out.copyNextSampleBuffer() != nil { n += 1 }
  return n
}

/// Peak absolute sample over all audio tracks of `url`, decoded to float PCM.
func audioPeak(_ url: URL) async throws -> Float {
  let a = AVURLAsset(url: url)
  let tracks = try await a.loadTracks(withMediaType: .audio)
  guard !tracks.isEmpty else { return 0 }
  let r = try AVAssetReader(asset: a)
  let out = AVAssetReaderAudioMixOutput(audioTracks: tracks, audioSettings: [
    AVFormatIDKey: kAudioFormatLinearPCM, AVLinearPCMBitDepthKey: 32, AVLinearPCMIsFloatKey: true, AVLinearPCMIsBigEndianKey: false, AVLinearPCMIsNonInterleaved: false])
  r.add(out); r.startReading()
  var peak: Float = 0
  while let sb = out.copyNextSampleBuffer(), let bb = CMSampleBufferGetDataBuffer(sb) {
    var len = 0; var ptr: UnsafeMutablePointer<Int8>?
    CMBlockBufferGetDataPointer(bb, atOffset: 0, lengthAtOffsetOut: nil, totalLengthOut: &len, dataPointerOut: &ptr)
    if let ptr { ptr.withMemoryRebound(to: Float.self, capacity: len / 4) { p in for i in 0..<(len / 4) { peak = max(peak, abs(p[i])) } } }
  }
  return peak
}
