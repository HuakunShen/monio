// design reference: Xross XrossRecordMac/MovieRecorder.swift (behaviour: lazy video input on the first frame, optional AAC
// second track, drop-and-count backpressure). Written fresh; no code copied (decision D1).
import AVFoundation
import CoreMedia
import CoreVideo

public struct MovieWriterConfig: Sendable {
  public var fps: Int = 30
  public var bitrate: Int = 4_000_000
  /// nil: default movie (moov written at finish). A value switches on movie fragments (crash tolerance, see FRAGMENT-RESULTS.md).
  public var fragmentInterval: TimeInterval?
  public var audioSampleRate: Int?  // non-nil adds an AAC track
  public var audioChannels: Int = 2
  /// H.264 B-frame reordering. Must stay false with fragments: with it on, about 45% of 3 s real-time runs fail at finish (-16341).
  public var allowFrameReordering = false
  public init(fps: Int = 30, bitrate: Int = 4_000_000, fragmentInterval: TimeInterval? = nil, audioSampleRate: Int? = nil, audioChannels: Int = 2, allowFrameReordering: Bool = false) {
    self.allowFrameReordering = allowFrameReordering
    self.fps = fps; self.bitrate = bitrate; self.fragmentInterval = fragmentInterval
    self.audioSampleRate = audioSampleRate; self.audioChannels = audioChannels
  }
}

/// Never blocks the producer: when an input is not ready the buffer is dropped and counted.
public final class MovieWriter: @unchecked Sendable {
  public let url: URL
  private let config: MovieWriterConfig
  public let audioDriftCorrector: DriftCorrector?
  private let lock = NSLock()
  private var writer: AVAssetWriter?
  private var videoInput: AVAssetWriterInput?
  private var adaptor: AVAssetWriterInputPixelBufferAdaptor?
  private var audioInput: AVAssetWriterInput?
  private var audioFormat: CMAudioFormatDescription?
  private var started = false
  private var failed = false
  private var audioFramesWritten: Int64 = 0
  private var audioBaseFrames: Int64?
  private var lastVideoNs: Int64 = -1

  public private(set) var framesWritten = 0
  public private(set) var droppedVideo = 0
  public private(set) var droppedAudio = 0
  public private(set) var width = 0
  public private(set) var height = 0
  /// The real AVFoundation error (writer.error) once a write or finish failed; nil otherwise.
  public private(set) var failureDescription: String?

  /// Test seam: when set and returning false, the matching input is treated as not ready.
  /// Test seam: make `finish()` report failure after the file was finished.
  var failFinishForTesting = false
  public var videoReadyOverride: (@Sendable () -> Bool)?
  public var audioReadyOverride: (@Sendable () -> Bool)?

  public init(url: URL, config: MovieWriterConfig = MovieWriterConfig(), audioDriftCorrector: DriftCorrector? = nil) {
    self.url = url; self.config = config; self.audioDriftCorrector = audioDriftCorrector
  }

  public var hasStarted: Bool { lock.lock(); defer { lock.unlock() }; return started }

  private func startLocked(width w: Int, height h: Int) -> Bool {
    try? FileManager.default.removeItem(at: url)
    guard let wr = try? AVAssetWriter(outputURL: url, fileType: .mp4) else { return false }
    if let f = config.fragmentInterval {
      wr.movieFragmentInterval = CMTime(seconds: f, preferredTimescale: 600)
      wr.shouldOptimizeForNetworkUse = false
    }
    let ew = w & ~1, eh = h & ~1
    let settings: [String: Any] = [
      AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: ew, AVVideoHeightKey: eh,
      AVVideoCompressionPropertiesKey: [AVVideoAverageBitRateKey: config.bitrate, AVVideoMaxKeyFrameIntervalKey: config.fps * 2,
                                        AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
                                        // Root cause of the fragmented-writer flake (-16341): B-frame reordering. See FRAGMENT-RESULTS.md.
                                        AVVideoAllowFrameReorderingKey: config.allowFrameReordering],
    ]
    let vi = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
    vi.expectsMediaDataInRealTime = true
    let ad = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: vi, sourcePixelBufferAttributes: [
      kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA, kCVPixelBufferWidthKey as String: w, kCVPixelBufferHeightKey as String: h])
    guard wr.canAdd(vi) else { return false }
    wr.add(vi)
    if let sr = config.audioSampleRate {
      let ai = AVAssetWriterInput(mediaType: .audio, outputSettings: [
        AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: sr, AVNumberOfChannelsKey: config.audioChannels, AVEncoderBitRateKey: 128_000])
      ai.expectsMediaDataInRealTime = true
      if wr.canAdd(ai) { wr.add(ai); audioInput = ai; audioFormat = AudioChunk.formatDescription(sampleRate: sr, channels: config.audioChannels) }
    }
    guard wr.startWriting() else { return false }
    wr.startSession(atSourceTime: .zero)
    writer = wr; videoInput = vi; adaptor = ad; width = ew; height = eh; started = true
    return true
  }

  /// Appends a BGRA frame at `mediaNs` (from RecordingClock). The writer and the video input are created on the first call, so
  /// the size is the real frame size. Returns true when the frame was written.
  @discardableResult
  public func appendVideo(_ pixelBuffer: CVPixelBuffer, mediaNs: UInt64) -> Bool {
    lock.lock(); defer { lock.unlock() }
    if failed { droppedVideo += 1; return false }
    if !started {
      guard startLocked(width: CVPixelBufferGetWidth(pixelBuffer), height: CVPixelBufferGetHeight(pixelBuffer)) else { failed = true; droppedVideo += 1; return false }
    }
    guard let vi = videoInput, let ad = adaptor else { return false }
    let ready = videoReadyOverride?() ?? vi.isReadyForMoreMediaData
    if let w = writer, w.status != .writing, failureDescription == nil { failureDescription = "writer status \(w.status.rawValue) at video frame \(framesWritten) (mediaNs \(mediaNs)): \(String(describing: w.error))" }
    guard ready, writer?.status == .writing, Int64(mediaNs) > lastVideoNs else { droppedVideo += 1; return false }
    let t = CMTime(value: CMTimeValue(mediaNs), timescale: 1_000_000_000)
    if ad.append(pixelBuffer, withPresentationTime: t) { framesWritten += 1; lastVideoNs = Int64(mediaNs); return true }
    droppedVideo += 1
    if failureDescription == nil, let e = writer?.error { failureDescription = "video append: \(e)" }
    return false
  }

  /// Appends audio. Chunks before the first video frame, or while the input is not ready, are dropped and counted.
  /// Audio time advances by frames written (gapless), starting at the first chunk's media time.
  @discardableResult
  public func appendAudio(_ chunk: AudioChunk, mediaNs: UInt64, driftHostNs: UInt64? = nil) -> Bool {
    lock.lock(); defer { lock.unlock() }
    guard started, !failed, let ai = audioInput, let fmt = audioFormat, chunk.sampleRate == config.audioSampleRate else { droppedAudio += 1; return false }
    let ready = audioReadyOverride?() ?? ai.isReadyForMoreMediaData
    guard ready, writer?.status == .writing else { droppedAudio += 1; return false }
    let effective = audioDriftCorrector?.process(chunk, hostNs: driftHostNs ?? mediaNs) ?? chunk
    guard effective.frameCount > 0 else { return true }
    if audioBaseFrames == nil { audioBaseFrames = Int64(Double(mediaNs) / 1e9 * Double(effective.sampleRate)) }
    guard let sb = effective.sampleBuffer(format: fmt, ptsFrames: audioBaseFrames! + audioFramesWritten), ai.append(sb) else { droppedAudio += 1; return false }
    audioFramesWritten += Int64(effective.frameCount)
    return true
  }

  /// Finishes the file. Returns the URL, or nil (and removes any file) when nothing was written or the writer failed.
  public func finish() -> URL? {
    lock.lock()
    guard let wr = writer, started, !failed, framesWritten > 0 else {
      let wr = writer
      lock.unlock()
      wr?.cancelWriting()
      try? FileManager.default.removeItem(at: url)
      return nil
    }
    videoInput?.markAsFinished(); audioInput?.markAsFinished()
    lock.unlock()
    let sem = DispatchSemaphore(value: 0)
    wr.finishWriting { sem.signal() }
    sem.wait()
    if failFinishForTesting || wr.status != .completed {
      // Keep the file: a fragmented mp4 that failed at finish is usually still readable up to the last fragment.
      failureDescription = "finish: \(failFinishForTesting ? "injected failure" : String(describing: wr.error))"
      return nil
    }
    return url
  }
}

