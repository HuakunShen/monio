// System audio for monio-host: ONE ScreenCaptureKit audio stream (own process excluded, so a host app never
// feeds itself), re-chunked to 20 ms of float32 interleaved 48 kHz stereo. Rides the Screen Recording grant and
// never prompts: refuses unless MonioConsent says screen.read is granted. Approach follows
// MonioSystemAudio/SystemAudioSource.swift.
import CoreMedia
import Foundation
import MonioConsent
import ScreenCaptureKit

final class HelperAudio: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
  typealias Emit = @Sendable ([String: Any], Data?) -> Void
  static let chunkFrames = 960  // 20 ms at 48 kHz
  private let emit: Emit
  private let gen: Int
  private var stream: SCStream?
  private let q = DispatchQueue(label: "monio.helper.audio")
  private var pending = [Float]()  // interleaved stereo
  private var pendingPtsNs: UInt64 = 0
  private var stopped = false

  init(gen: Int, emit: @escaping Emit) { self.gen = gen; self.emit = emit; super.init() }

  /// Starts the capture; throws (and emits nothing) on refusal. The caller reports audio_started / audio_error.
  func start() async throws {
    guard MonioConsent.check("screen.read").state == .granted else {
      throw NSError(domain: "monio.audio", code: 1, userInfo: [NSLocalizedDescriptionKey: "Screen Recording is not granted to the capture helper; system audio refused (not prompting)"])
    }
    let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
    guard let d = content.displays.first else {
      throw NSError(domain: "monio.audio", code: 2, userInfo: [NSLocalizedDescriptionKey: "no display"])
    }
    let cfg = SCStreamConfiguration()
    cfg.capturesAudio = true
    cfg.excludesCurrentProcessAudio = true
    cfg.sampleRate = 48000
    cfg.channelCount = 2
    cfg.width = 2; cfg.height = 2  // video is unused; keep it minimal
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: 1)
    let s = SCStream(filter: SCContentFilter(display: d, excludingWindows: []), configuration: cfg, delegate: self)
    try s.addStreamOutput(self, type: .audio, sampleHandlerQueue: q)
    try await s.startCapture()
    stream = s
  }

  func stop() async {
    q.sync { stopped = true }
    let s = stream; stream = nil
    try? await s?.stopCapture()
  }

  func stream(_ s: SCStream, didStopWithError error: Error) {
    let already = q.sync { () -> Bool in let a = stopped; stopped = true; return a }
    if !already { emit(["t": "audio_stopped", "gen": gen, "msg": "\(error)"], nil) }
  }

  func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    guard type == .audio, sb.isValid, !stopped else { return }
    var size = 0
    CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: &size, bufferListOut: nil, bufferListSize: 0,
      blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: 0, blockBufferOut: nil)
    guard size > 0 else { return }
    let raw = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16); defer { raw.deallocate() }
    let list = raw.bindMemory(to: AudioBufferList.self, capacity: 1)
    var bb: CMBlockBuffer?
    guard CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sb, bufferListSizeNeededOut: nil, bufferListOut: list, bufferListSize: size,
      blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, blockBufferOut: &bb) == noErr else { return }
    let bufs = UnsafeMutableAudioBufferListPointer(list)
    let frames = CMSampleBufferGetNumSamples(sb)
    guard frames > 0, let fd = CMSampleBufferGetFormatDescription(sb),
      let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fd)?.pointee else { return }
    let ch = Int(asbd.mChannelsPerFrame)
    var out = [Float](repeating: 0, count: frames * 2)
    if bufs.count >= 2 {  // planar float32
      guard let lm = bufs[0].mData, let rm = bufs[1].mData else { return }
      let l = lm.bindMemory(to: Float.self, capacity: frames), r = rm.bindMemory(to: Float.self, capacity: frames)
      for i in 0..<frames { out[i * 2] = l[i]; out[i * 2 + 1] = r[i] }
    } else if let m = bufs[0].mData {
      let p = m.bindMemory(to: Float.self, capacity: frames * ch)
      for i in 0..<frames { out[i * 2] = p[i * ch]; out[i * 2 + 1] = ch > 1 ? p[i * ch + 1] : p[i * ch] }
    } else { return }
    // Presentation time is on the host clock (mach uptime) in seconds; the Rust host re-bases it onto its own monotonic clock.
    let ptsNs = UInt64(max(0, CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sb))) * 1e9)
    let expected = pendingPtsNs + UInt64(pending.count / 2) * 1_000_000_000 / 48000
    if !pending.isEmpty && (ptsNs > expected ? ptsNs - expected : expected - ptsNs) > 10_000_000 {
      pending.removeAll(keepingCapacity: true)  // discontinuity: never splice across a gap
    }
    if pending.isEmpty { pendingPtsNs = ptsNs }
    pending.append(contentsOf: out)
    let n = Self.chunkFrames * 2
    while pending.count >= n {
      let chunk = Array(pending[0..<n])
      pending.removeFirst(n)
      let data = chunk.withUnsafeBufferPointer { Data(buffer: $0) }  // little-endian float32 on Apple silicon and x86
      emit(["t": "audio", "gen": gen, "ptsNs": pendingPtsNs, "frames": Self.chunkFrames, "sr": 48000, "ch": 2], data)
      pendingPtsNs += 20_000_000
    }
  }
}
