// The part of the screen/window/mic path that sits AFTER the capture API (slice R5): CMSampleBuffers in, RecordSession
// calls out. It has no ScreenCaptureKit dependency, so the same code is unit-tested with a FrameSource fake (SIMULATED)
// and used by the real sources (not run in the test suite; see README "owner-run real checks").
//   pixel path: CVPixelBuffer (BGRA) goes straight to MovieWriter; no JPEG, no MediaHub.
//   clock: sample presentation timestamps are mapped to host ns (the same origin as RecordingClock), so a late first
//   frame (writer init 0.1-0.2 s) and any queueing delay do not shift the timeline; audio and video share the origin.
import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import MonioRecorder
import ScreenCaptureKit  // types only (frame status keys); no stream is created here

/// Receives what a capture source produces. Called from the source's own queues.
protocol FrameSink: AnyObject, Sendable {
  func video(_ sb: CMSampleBuffer)
  func systemAudio(_ sb: CMSampleBuffer)
  func mic(_ sb: CMSampleBuffer)
  /// The stream ended by itself (display disconnected, window closed, SCStreamError). nil = no detail.
  func ended(_ detail: String?)
}

/// Test seam and the real implementations' common shape.
protocol FrameSource: AnyObject {
  func start(sink: FrameSink) throws
  func stop()
}

typealias SourceFactory = @Sendable (SourcePlan) -> FrameSource

/// Capture timestamps -> host ns. ScreenCaptureKit and the audio devices stamp samples on the host time clock, which is
/// the clock `hostNowNs()` reads, so the PTS is used as is. A timestamp that is far from "now" (a different clock, for
/// example zero-based) is mapped through ONE offset taken at the first sample, shared by every stream.
final class TimestampMapper: @unchecked Sendable {
  static let hostClockTolerance: UInt64 = 10 * 1_000_000_000
  private let now: @Sendable () -> UInt64
  private let lock = NSLock()
  private var foreignOffset: Int64?
  /// Test seam: the negative control replaces the PTS mapping with the arrival time.
  var useArrivalTimeForTesting = false
  init(now: @escaping @Sendable () -> UInt64 = { hostNowNs() }) { self.now = now }

  func hostNs(pts: CMTime) -> UInt64 {
    let arrival = now()
    if useArrivalTimeForTesting { return arrival }
    guard pts.isValid, pts.isNumeric, !pts.isIndefinite else { return arrival }
    let ns = CMTimeConvertScale(pts, timescale: 1_000_000_000, method: .default)
    guard ns.value >= 0 else { return arrival }
    let p = UInt64(ns.value)
    let diff = p > arrival ? p - arrival : arrival - p
    lock.lock(); defer { lock.unlock() }
    if foreignOffset == nil && diff <= Self.hostClockTolerance { return p }
    if foreignOffset == nil { foreignOffset = Int64(arrival) - Int64(p) }
    return UInt64(max(0, Int64(p) + foreignOffset!))
  }
}

enum AudioConversion {
  /// Interleaved Float32 chunk at `rate`/`channels` from a PCM sample buffer (Float32 interleaved or planar, or Int16
  /// interleaved). Mono<->stereo is converted; any other mismatch returns nil (the caller counts it).
  static func chunk(from sb: CMSampleBuffer, rate: Int, channels: Int) -> AudioChunk? {
    guard let fd = CMSampleBufferGetFormatDescription(sb), let asbdp = CMAudioFormatDescriptionGetStreamBasicDescription(fd) else { return nil }
    let asbd = asbdp.pointee
    guard asbd.mFormatID == kAudioFormatLinearPCM, Int(asbd.mSampleRate) == rate else { return nil }
    let frames = CMSampleBufferGetNumSamples(sb)
    let srcCh = Int(asbd.mChannelsPerFrame)
    guard frames > 0, srcCh >= 1, srcCh <= 2 else { return nil }
    let isFloat = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
    let planar = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
    guard (isFloat && asbd.mBitsPerChannel == 32) || (!isFloat && asbd.mBitsPerChannel == 16) else { return nil }
    var sizeNeeded = 0
    var block: CMBlockBuffer?
    guard CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: &sizeNeeded, bufferListOut: nil, bufferListSize: 0,
        blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: 0, blockBufferOut: nil) == noErr, sizeNeeded > 0 else { return nil }
    let raw = UnsafeMutableRawPointer.allocate(byteCount: sizeNeeded, alignment: MemoryLayout<AudioBufferList>.alignment)
    defer { raw.deallocate() }
    let abl = raw.bindMemory(to: AudioBufferList.self, capacity: 1)
    guard CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: nil, bufferListOut: abl, bufferListSize: sizeNeeded,
        blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
        blockBufferOut: &block) == noErr else { return nil }
    let bufs = UnsafeMutableAudioBufferListPointer(abl)
    func sample(_ ch: Int, _ i: Int) -> Float? {
      let b = planar ? (ch < bufs.count ? bufs[ch] : nil) : bufs.first
      guard let b, let data = b.mData else { return nil }
      let idx = planar ? i : i * srcCh + ch
      if isFloat {
        guard (idx + 1) * 4 <= Int(b.mDataByteSize) else { return nil }
        return data.assumingMemoryBound(to: Float.self)[idx]
      }
      guard (idx + 1) * 2 <= Int(b.mDataByteSize) else { return nil }
      return Float(data.assumingMemoryBound(to: Int16.self)[idx]) / 32768
    }
    var out = [Float](repeating: 0, count: frames * channels)
    for i in 0..<frames {
      guard let l = sample(0, i) else { return nil }
      let r = srcCh == 2 ? (sample(1, i) ?? l) : l
      if channels == 1 { out[i] = srcCh == 2 ? (l + r) / 2 : l }
      else if channels == 2 { out[i * 2] = l; out[i * 2 + 1] = r }
      else { return nil }
    }
    return AudioChunk(sampleRate: rate, channels: channels, samples: out)
  }
}

final class SampleIngest: FrameSink, @unchecked Sendable {
  static let audioRate = 48_000
  struct Counters: Equatable {
    var videoOffered = 0, videoSkippedNotComplete = 0, videoSkippedNoImage = 0, videoSkippedFormat = 0, videoSkippedSize = 0
    var audioOffered = 0, audioConvertFailed = 0
  }
  private let session: RecordSession
  private let mapper: TimestampMapper
  private let onEnded: @Sendable (String?) -> Void
  private let wantVideo: Bool, wantSystem: Bool, wantMic: Bool
  private let lock = NSLock()
  private var _c = Counters()
  private var size: (Int, Int)?
  private var endedFired = false
  var counters: Counters { lock.lock(); defer { lock.unlock() }; return _c }

  init(session: RecordSession, video: Bool, systemAudio: Bool, mic: Bool, mapper: TimestampMapper = TimestampMapper(), onEnded: @escaping @Sendable (String?) -> Void) {
    self.session = session; self.mapper = mapper; self.onEnded = onEnded
    wantVideo = video; wantSystem = systemAudio; wantMic = mic
  }

  private func bump(_ f: (inout Counters) -> Void) { lock.lock(); f(&_c); lock.unlock() }

  func video(_ sb: CMSampleBuffer) {
    guard wantVideo, sb.isValid else { return }
    // ScreenCaptureKit marks idle/blank/suspended frames in an attachment; only `complete` carries a new picture (rawValue 0).
    if let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
       let raw = arr.first?[.status] as? Int, SCFrameStatus(rawValue: raw) != .complete { bump { $0.videoSkippedNotComplete += 1 }; return }
    guard let pb = CMSampleBufferGetImageBuffer(sb) else { bump { $0.videoSkippedNoImage += 1 }; return }
    guard CVPixelBufferGetPixelFormatType(pb) == kCVPixelFormatType_32BGRA else { bump { $0.videoSkippedFormat += 1 }; return }
    let dims = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb))
    lock.lock()
    if size == nil { size = dims }
    let same = size! == dims
    lock.unlock()
    // The movie has one size, fixed by its first frame (a resized window must not corrupt it): other sizes are dropped, counted.
    guard same else { bump { $0.videoSkippedSize += 1 }; return }
    bump { $0.videoOffered += 1 }
    session.appendVideo(pb, hostNs: mapper.hostNs(pts: CMSampleBufferGetPresentationTimeStamp(sb)))
  }

  func systemAudio(_ sb: CMSampleBuffer) {
    guard wantSystem, sb.isValid else { return }
    guard let c = AudioConversion.chunk(from: sb, rate: Self.audioRate, channels: 2) else { bump { $0.audioConvertFailed += 1 }; return }
    bump { $0.audioOffered += 1 }
    session.appendSystemAudio(c, hostNs: mapper.hostNs(pts: CMSampleBufferGetPresentationTimeStamp(sb)))
  }

  func mic(_ sb: CMSampleBuffer) {
    guard wantMic, sb.isValid else { return }
    guard let c = AudioConversion.chunk(from: sb, rate: Self.audioRate, channels: 1) else { bump { $0.audioConvertFailed += 1 }; return }
    bump { $0.audioOffered += 1 }
    session.appendMic(c, hostNs: mapper.hostNs(pts: CMSampleBufferGetPresentationTimeStamp(sb)))
  }

  func ended(_ detail: String?) {
    lock.lock(); let first = !endedFired; endedFired = true; lock.unlock()
    if first { onEnded(detail) }
  }
}
