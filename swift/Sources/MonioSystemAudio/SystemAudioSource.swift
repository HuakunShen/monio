// System audio via ScreenCaptureKit audio output (rides the Screen Recording grant; excludes this process's own audio
// so the Sample never feeds itself). A Core Audio process tap backend (macOS 14.4+, own TCC) is the planned second
// backend for audio-only consumers; see native/DESIGN-obs-bridge.md D7.
import CoreMedia
import Foundation
import MonioConsent
import MonioMediaCore
import ScreenCaptureKit

public final class SystemAudioSource: NSObject, MediaSource, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
  public let info = TrackInfo(id: "system-audio", kind: .audio, label: "System audio", sampleRate: 48000, channels: 2)
  private var stream: SCStream?
  private let q = DispatchQueue(label: "monio.sysaudio")
  private var seq: UInt64 = 0
  private var sink: (@Sendable (AudioChunk) -> Void)?
  public override init() { super.init() }

  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    guard MonioConsent.check("screen.read").state == .granted else { throw MediaError.permissionDenied("screen.read") }
    sink = audio
    Task {
      do {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let d = content.displays.first else { return }
        let cfg = SCStreamConfiguration()
        cfg.capturesAudio = true; cfg.excludesCurrentProcessAudio = true
        cfg.sampleRate = 48000; cfg.channelCount = 2
        cfg.width = 2; cfg.height = 2  // video is unused; keep it minimal
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: 1)
        let s = SCStream(filter: SCContentFilter(display: d, excludingWindows: []), configuration: cfg, delegate: self)
        try s.addStreamOutput(self, type: .audio, sampleHandlerQueue: q)
        try await s.startCapture()
        self.stream = s
      } catch { }
    }
  }
  public func stop() { let s = stream; stream = nil; sink = nil; Task { try? await s?.stopCapture() } }

  public func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    guard type == .audio, sb.isValid, let sink else { return }
    var abl = AudioBufferList(); var bb: CMBlockBuffer?
    var size = 0
    CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: &size, bufferListOut: nil, bufferListSize: 0,
      blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: 0, blockBufferOut: nil)
    guard size > 0 else { return }
    let raw = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16); defer { raw.deallocate() }
    let list = raw.bindMemory(to: AudioBufferList.self, capacity: 1)
    guard CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: nil, bufferListOut: list, bufferListSize: size,
      blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, blockBufferOut: &bb) == noErr else { return }
    _ = abl
    let bufs = UnsafeMutableAudioBufferListPointer(list)
    let frames = CMSampleBufferGetNumSamples(sb)
    guard frames > 0, let fd = CMSampleBufferGetFormatDescription(sb), let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fd)?.pointee else { return }
    let ch = Int(asbd.mChannelsPerFrame)
    var out = [Float](repeating: 0, count: frames * 2)
    if bufs.count >= 2 {  // planar float32
      let l = bufs[0].mData!.bindMemory(to: Float.self, capacity: frames), r = bufs[1].mData!.bindMemory(to: Float.self, capacity: frames)
      for i in 0..<frames { out[i * 2] = l[i]; out[i * 2 + 1] = r[i] }
    } else if let m = bufs[0].mData {
      let p = m.bindMemory(to: Float.self, capacity: frames * ch)
      for i in 0..<frames { out[i * 2] = p[i * ch]; out[i * 2 + 1] = ch > 1 ? p[i * ch + 1] : p[i * ch] }
    }
    let pts = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sb))
    seq += 1
    sink(AudioChunk(seq: seq, ptsNs: UInt64(max(0, pts) * 1e9), sampleRate: 48000, channels: 2, frames: frames,
                    data: out.withUnsafeBufferPointer { Data(buffer: $0) }))
  }
}
