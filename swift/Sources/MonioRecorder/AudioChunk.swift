// A block of interleaved Float32 PCM plus a helper that wraps it in a CMSampleBuffer for AVAssetWriter.
import AVFoundation
import CoreMedia

public struct AudioChunk: @unchecked Sendable {
  public var sampleRate: Int
  public var channels: Int
  public var samples: [Float]  // interleaved
  public init(sampleRate: Int, channels: Int, samples: [Float]) {
    self.sampleRate = sampleRate; self.channels = channels; self.samples = samples
  }
  public var frameCount: Int { channels > 0 ? samples.count / channels : 0 }

  /// A sine tone, for tests and synthetic sources.
  public static func tone(sampleRate: Int, channels: Int, frames: Int, startFrame: Int, hz: Double = 440) -> AudioChunk {
    var s = [Float](repeating: 0, count: frames * channels)
    for i in 0..<frames {
      let v = Float(0.3 * sin(2 * Double.pi * hz * Double(startFrame + i) / Double(sampleRate)))
      for c in 0..<channels { s[i * channels + c] = v }
    }
    return AudioChunk(sampleRate: sampleRate, channels: channels, samples: s)
  }

  static func formatDescription(sampleRate: Int, channels: Int) -> CMAudioFormatDescription? {
    var asbd = AudioStreamBasicDescription(
      mSampleRate: Float64(sampleRate), mFormatID: kAudioFormatLinearPCM,
      mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
      mBytesPerPacket: UInt32(4 * channels), mFramesPerPacket: 1, mBytesPerFrame: UInt32(4 * channels),
      mChannelsPerFrame: UInt32(channels), mBitsPerChannel: 32, mReserved: 0)
    var fd: CMAudioFormatDescription?
    CMAudioFormatDescriptionCreate(allocator: nil, asbd: &asbd, layoutSize: 0, layout: nil, magicCookieSize: 0,
                                   magicCookie: nil, extensions: nil, formatDescriptionOut: &fd)
    return fd
  }

  func sampleBuffer(format: CMAudioFormatDescription, ptsFrames: Int64) -> CMSampleBuffer? {
    let frames = frameCount
    guard frames > 0 else { return nil }
    let byteCount = samples.count * MemoryLayout<Float>.size
    var block: CMBlockBuffer?
    guard CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: byteCount, blockAllocator: nil,
                                              customBlockSource: nil, offsetToData: 0, dataLength: byteCount, flags: 0,
                                              blockBufferOut: &block) == noErr, let block else { return nil }
    let ok = samples.withUnsafeBytes { CMBlockBufferReplaceDataBytes(with: $0.baseAddress!, blockBuffer: block, offsetIntoDestination: 0, dataLength: byteCount) }
    guard ok == noErr else { return nil }
    var sb: CMSampleBuffer?
    let pts = CMTime(value: ptsFrames, timescale: CMTimeScale(sampleRate))
    guard CMAudioSampleBufferCreateReadyWithPacketDescriptions(
      allocator: nil, dataBuffer: block, formatDescription: format, sampleCount: frames, presentationTimeStamp: pts,
      packetDescriptions: nil, sampleBufferOut: &sb) == noErr else { return nil }
    return sb
  }
}
