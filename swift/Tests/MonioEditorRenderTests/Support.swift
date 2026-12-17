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
