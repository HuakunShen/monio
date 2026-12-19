// Synthetic sources: colour bars with a frame counter (video) and a 440 Hz tone that pulses once per second (audio).
// They never touch a real device, so they are always SIMULATED evidence.
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

/// The sync probe lives on the SHARED capture clock, not on per-source counters: video flashes and audio clicks both
/// occupy the first 100 ms of each wall-clock second of `MediaClock`, so a perfect pipeline shows ~0 offset between them.
public enum SyncProbe {
  public static let windowNs: UInt64 = 100_000_000
  public static func isOn(ptsNs: UInt64) -> Bool { ptsNs % 1_000_000_000 < windowNs }
}

public final class TestPatternVideo: MediaSource, @unchecked Sendable {
  public let info: TrackInfo
  private let fps: Int
  private var timer: DispatchSourceTimer?
  private let q = DispatchQueue(label: "monio.testvideo")
  private var seq: UInt64 = 0
  public init(id: String = "test-video", width: Int = 1280, height: Int = 720, fps: Int = 30) {
    info = TrackInfo(id: id, kind: .video, label: "Test pattern \(width)x\(height)", width: width, height: height)
    self.fps = fps
  }
  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    let t = DispatchSource.makeTimerSource(queue: q)
    t.schedule(deadline: .now(), repeating: .nanoseconds(1_000_000_000 / fps))
    t.setEventHandler { [weak self] in
      guard let self else { return }
      self.seq += 1
      let pts = MediaClock.nowNs()
      if let d = Self.jpeg(width: self.info.width, height: self.info.height, seq: self.seq, flash: SyncProbe.isOn(ptsNs: pts)) {
        video(VideoFrame(seq: self.seq, ptsNs: pts, width: self.info.width, height: self.info.height, format: "image/jpeg", data: d))
      }
    }
    timer = t; t.resume()
  }
  public func stop() { timer?.cancel(); timer = nil }

  /// Colour bars, a moving white bar and a flash on every whole second (sync probe), plus the frame number.
  static func jpeg(width: Int, height: Int, seq: UInt64, flash: Bool) -> Data? {
    guard let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let bars: [(CGFloat, CGFloat, CGFloat)] = [(1, 1, 1), (1, 1, 0), (0, 1, 1), (0, 1, 0), (1, 0, 1), (1, 0, 0), (0, 0, 1), (0, 0, 0)]
    let bw = CGFloat(width) / CGFloat(bars.count)
    for (i, c) in bars.enumerated() {
      ctx.setFillColor(CGColor(red: c.0, green: c.1, blue: c.2, alpha: 1))
      ctx.fill(CGRect(x: CGFloat(i) * bw, y: 0, width: bw + 1, height: CGFloat(height)))
    }
    let x = CGFloat(Int(seq) * 12 % width)
    ctx.setFillColor(CGColor(gray: 1, alpha: 1)); ctx.fill(CGRect(x: x, y: CGFloat(height) * 0.35, width: 28, height: CGFloat(height) * 0.3))
    if flash {  // flash during the first 100 ms of each second of the shared clock
      ctx.setFillColor(CGColor(gray: 1, alpha: 1)); ctx.fill(CGRect(x: 0, y: 0, width: width, height: 40))
    }
    // frame number as a binary strip (decodable without OCR): 24 cells along the bottom
    for b in 0..<24 {
      ctx.setFillColor(CGColor(gray: (seq >> UInt64(b)) & 1 == 1 ? 1 : 0, alpha: 1))
      ctx.fill(CGRect(x: CGFloat(b * 24), y: CGFloat(height) - 40, width: 22, height: 36))
    }
    guard let img = ctx.makeImage() else { return nil }
    let out = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(dest, img, [kCGImageDestinationLossyCompressionQuality: 0.7] as CFDictionary)
    guard CGImageDestinationFinalize(dest) else { return nil }
    return out as Data
  }
}

public final class TestToneAudio: MediaSource, @unchecked Sendable {
  public let info: TrackInfo
  private var timer: DispatchSourceTimer?
  private let q = DispatchQueue(label: "monio.testaudio")
  private var seq: UInt64 = 0
  private var phase = 0.0
  private var sampleIndex = 0
  public init(id: String = "test-audio", sampleRate: Int = 48000) {
    info = TrackInfo(id: id, kind: .audio, label: "440 Hz test tone", sampleRate: sampleRate, channels: 2)
  }
  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    let rate = info.sampleRate, frames = rate / 100  // 10 ms blocks
    let t = DispatchSource.makeTimerSource(queue: q)
    t.schedule(deadline: .now(), repeating: .milliseconds(10), leeway: .milliseconds(1))
    t.setEventHandler { [weak self] in
      guard let self else { return }
      var buf = [Float](repeating: 0, count: frames * 2)
      let blockPts = MediaClock.nowNs()
      for i in 0..<frames {
        // 1 kHz click while the shared clock is in the first 100 ms of a second (same window as the video flash), 440 Hz hum otherwise
        let click = SyncProbe.isOn(ptsNs: blockPts &+ UInt64(i) * 1_000_000_000 / UInt64(rate))
        let f = click ? 1000.0 : 440.0, amp: Float = click ? 0.6 : 0.08
        let v = Float(sin(self.phase)) * amp
        self.phase += 2 * .pi * f / Double(rate)
        if self.phase > 2 * .pi { self.phase -= 2 * .pi }
        buf[i * 2] = v; buf[i * 2 + 1] = v
        self.sampleIndex += 1
      }
      self.seq += 1
      let data = buf.withUnsafeBufferPointer { Data(buffer: $0) }
      audio(AudioChunk(seq: self.seq, ptsNs: blockPts, sampleRate: rate, channels: 2, frames: frames, data: data))
    }
    timer = t; t.resume()
  }
  public func stop() { timer?.cancel(); timer = nil }
}
