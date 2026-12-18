// design reference: Xross XrossAudio/AudioTrackWriter.swift (behaviour: AAC file, time advances only on success).
// Written fresh (decision D1). mic.m4a via AVAssetWriter; `.caf` via AVAudioFile (LPCM) for the crash-tolerant fallback.
import AVFoundation
import CoreMedia

public final class AudioFileWriter: @unchecked Sendable {
  public enum Container: Sendable, Equatable { case m4a(fragmentInterval: TimeInterval?), caf }
  public let url: URL
  private let container: Container
  private let sampleRate: Int
  private let channels: Int
  private let lock = NSLock()
  public let driftCorrector: DriftCorrector?
  private var writer: AVAssetWriter?
  private var input: AVAssetWriterInput?
  private var format: CMAudioFormatDescription?
  private var cafFile: AVAudioFile?
  private var framesWritten: Int64 = 0
  public private(set) var dropped = 0
  public var readyOverride: (@Sendable () -> Bool)?

  public init(url: URL, container: Container, sampleRate: Int = 48_000, channels: Int = 1, driftCorrector: DriftCorrector? = nil) {
    self.url = url; self.container = container; self.sampleRate = sampleRate; self.channels = channels
    self.driftCorrector = driftCorrector
  }

  public var frames: Int64 { lock.lock(); defer { lock.unlock() }; return framesWritten }

  private func startLocked() -> Bool {
    try? FileManager.default.removeItem(at: url)
    switch container {
    case .caf:
      let s: [String: Any] = [AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: sampleRate, AVNumberOfChannelsKey: channels,
                              AVLinearPCMBitDepthKey: 32, AVLinearPCMIsFloatKey: true, AVLinearPCMIsNonInterleaved: false]
      guard let f = try? AVAudioFile(forWriting: url, settings: s, commonFormat: .pcmFormatFloat32, interleaved: true) else { return false }
      cafFile = f; return true
    case .m4a(let frag):
      guard let wr = try? AVAssetWriter(outputURL: url, fileType: .m4a) else { return false }
      if let frag { wr.movieFragmentInterval = CMTime(seconds: frag, preferredTimescale: 600); wr.shouldOptimizeForNetworkUse = false }
      let ai = AVAssetWriterInput(mediaType: .audio, outputSettings: [
        AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: sampleRate, AVNumberOfChannelsKey: channels, AVEncoderBitRateKey: 96_000])
      ai.expectsMediaDataInRealTime = true
      guard wr.canAdd(ai) else { return false }
      wr.add(ai)
      guard wr.startWriting() else { return false }
      wr.startSession(atSourceTime: .zero)
      writer = wr; input = ai; format = AudioChunk.formatDescription(sampleRate: sampleRate, channels: channels)
      return true
    }
  }

  @discardableResult
  public func append(_ chunk: AudioChunk, hostNs: UInt64? = nil) -> Bool {
    lock.lock(); defer { lock.unlock() }
    guard chunk.sampleRate == sampleRate, chunk.channels == channels, chunk.frameCount > 0 else { dropped += 1; return false }
    if writer == nil && cafFile == nil { guard startLocked() else { dropped += 1; return false } }
    if let f = cafFile {
      let effective = driftCorrector?.process(chunk, hostNs: hostNs ?? hostNowNs()) ?? chunk
      guard effective.frameCount > 0 else { return true }
      guard let buf = AVAudioPCMBuffer(pcmFormat: f.processingFormat, frameCapacity: AVAudioFrameCount(effective.frameCount)) else { dropped += 1; return false }
      buf.frameLength = AVAudioFrameCount(effective.frameCount)
      effective.samples.withUnsafeBufferPointer { src in
        buf.floatChannelData![0].update(from: src.baseAddress!, count: effective.samples.count)
      }
      do { try f.write(from: buf) } catch { dropped += 1; return false }
      framesWritten += Int64(effective.frameCount); return true
    }
    guard let ai = input, let fmt = format, writer?.status == .writing, readyOverride?() ?? ai.isReadyForMoreMediaData else { dropped += 1; return false }
    let effective = driftCorrector?.process(chunk, hostNs: hostNs ?? hostNowNs()) ?? chunk
    guard effective.frameCount > 0 else { return true }
    guard let sb = effective.sampleBuffer(format: fmt, ptsFrames: framesWritten), ai.append(sb) else { dropped += 1; return false }
    framesWritten += Int64(effective.frameCount)
    return true
  }

  /// Finishes the file; nil (file removed) when nothing was written.
  public func finish() -> URL? {
    lock.lock()
    defer { lock.unlock() }
    if cafFile != nil { cafFile = nil; return url }  // AVAudioFile closes on release
    guard let wr = writer, framesWritten > 0 else { writer?.cancelWriting(); try? FileManager.default.removeItem(at: url); return nil }
    input?.markAsFinished()
    let sem = DispatchSemaphore(value: 0)
    wr.finishWriting { sem.signal() }
    sem.wait()
    if wr.status != .completed { try? FileManager.default.removeItem(at: url); return nil }
    return url
  }
}
