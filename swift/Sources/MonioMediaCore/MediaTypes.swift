// Media core: platform-neutral track types, a media clock and a fan-out hub.
// Nothing here imports camera, microphone, screen, networking or OBS code, so a consumer that only needs
// screenshots (the "cua" profile) never links it.
import Foundation

public enum TrackKind: String, Sendable { case video, audio }

public struct TrackInfo: Sendable, Equatable {
  public let id: String
  public let kind: TrackKind
  public let label: String
  /// Video: pixel size. Audio: 0x0.
  public let width: Int, height: Int
  /// Audio: sample rate and channels. Video: 0.
  public let sampleRate: Int, channels: Int
  public init(id: String, kind: TrackKind, label: String, width: Int = 0, height: Int = 0, sampleRate: Int = 0, channels: Int = 0) {
    self.id = id; self.kind = kind; self.label = label
    self.width = width; self.height = height; self.sampleRate = sampleRate; self.channels = channels
  }
}

/// One encoded video picture. Immutable and reference-free so many consumers can hold it without copying.
public struct VideoFrame: Sendable {
  public let seq: UInt64
  /// Capture time on the host monotonic clock, nanoseconds (see `MediaClock`).
  public let ptsNs: UInt64
  public let width: Int, height: Int
  /// "image/jpeg" in phase 1.
  public let format: String
  public let data: Data
  public init(seq: UInt64, ptsNs: UInt64, width: Int, height: Int, format: String, data: Data) {
    self.seq = seq; self.ptsNs = ptsNs; self.width = width; self.height = height; self.format = format; self.data = data
  }
}

/// A block of interleaved 32-bit float PCM.
public struct AudioChunk: Sendable {
  public let seq: UInt64
  public let ptsNs: UInt64
  public let sampleRate: Int, channels: Int
  public let frames: Int
  public let data: Data  // frames * channels * 4 bytes, little-endian float32
  public init(seq: UInt64, ptsNs: UInt64, sampleRate: Int, channels: Int, frames: Int, data: Data) {
    self.seq = seq; self.ptsNs = ptsNs; self.sampleRate = sampleRate; self.channels = channels; self.frames = frames; self.data = data
  }
  /// Peak and RMS (0...1) over the chunk, for level meters.
  public func levels() -> (peak: Float, rms: Float) {
    var peak: Float = 0, sum: Float = 0
    let n = data.count / 4
    data.withUnsafeBytes { raw in
      let p = raw.bindMemory(to: Float.self)
      for i in 0..<n { let v = abs(p[i]); peak = max(peak, v); sum += v * v }
    }
    return (peak, n > 0 ? (sum / Float(n)).squareRoot() : 0)
  }
}

public enum MediaClock {
  /// Monotonic nanoseconds since boot, the one timebase every source stamps with.
  public static func nowNs() -> UInt64 { DispatchTime.now().uptimeNanoseconds }
}
