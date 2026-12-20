// RecordSession: idle -> starting -> recording <-> paused -> finalizing -> done | failed (design 05, section 2.1/2.2).
// Files go into `<dir>/<id>.partial/`; manifest.json is written last inside it; ONE atomic rename makes `<id>.rec`.
// The `.rec` name is the only "complete" signal. No capture API is used here: callers hand in buffers.
import Foundation
import AVFoundation
import CoreVideo
import MonioRecordManifest

public enum SessionState: String, Sendable { case idle, starting, recording, paused, finalizing, done, failed }

public struct SessionEvent: Sendable, Equatable {
  public let seq: Int
  public let state: SessionState
  public let reason: String?
}

public struct RecordOptions: Sendable {
  public var video = true
  public var fps = 30
  /// System audio goes into video.mp4 as a second track (or its own m4a when `video` is false).
  public var systemAudioSampleRate: Int?
  public var micSampleRate: Int?
  /// Movie-fragment interval; see FRAGMENT-RESULTS.md: a non-fragmented mp4/m4a is unreadable after SIGKILL.
  public var fragmentInterval: TimeInterval? = 1.0
  public var producer = ManifestProducer()
  /// Opt-in audio drift correction (R12). Off by default so existing sessions are unchanged.
  public var driftCorrection: Bool = false
  public var driftCorrectionConfig: DriftCorrector.Config = .init()
  /// Opt-in pointer track sidecar recording (`pointer.json`, R12 / design 05 D5). Off by default.
  public var pointerTrack: PointerTrackOptions? = nil
  /// Opt-in annotation event sidecar recording (`annotations.jsonl`, A4). Off by default.
  public var annotationTrack: AnnotationTrackOptions? = nil
  /// Whether the system cursor is burned into the video pixels; written on the video track. `nil` omits the key.
  public var cursorInVideo: Bool? = nil
  public init(video: Bool = true, fps: Int = 30, systemAudioSampleRate: Int? = nil, micSampleRate: Int? = nil, fragmentInterval: TimeInterval? = 1.0,
              driftCorrection: Bool = false, driftCorrectionConfig: DriftCorrector.Config = .init(),
              pointerTrack: PointerTrackOptions? = nil, annotationTrack: AnnotationTrackOptions? = nil,
              cursorInVideo: Bool? = nil) {
    self.video = video; self.fps = fps; self.systemAudioSampleRate = systemAudioSampleRate; self.micSampleRate = micSampleRate
    self.fragmentInterval = fragmentInterval
    self.driftCorrection = driftCorrection
    self.driftCorrectionConfig = driftCorrectionConfig
    self.pointerTrack = pointerTrack
    self.annotationTrack = annotationTrack
    self.cursorInVideo = cursorInVideo
  }
}

public struct SessionResult: Sendable {
  public let state: SessionState
  public let recURL: URL?
  public let manifest: RecordManifest?
}

public enum RecordSessionError: Error, Equatable { case wrongState(SessionState), cannotCreateDirectory, destinationExists }

public final class RecordSession: @unchecked Sendable {
  public let directory: URL
  public let recordingId: String
  public let options: RecordOptions
  public var partialURL: URL { directory.appendingPathComponent("\(recordingId).partial", isDirectory: true) }
  public var recURL: URL { directory.appendingPathComponent("\(recordingId).rec", isDirectory: true) }

  private let lock = NSLock()
  private let now: @Sendable () -> UInt64
  private var _state: SessionState = .idle
  private var seq = 0
  private var _events: [SessionEvent] = []
  private var clock = RecordingClock()
  private var movie: MovieWriter?
  private var sysAudioFile: AudioFileWriter?
  private var mic: AudioFileWriter?
  private var sysDriftCorrector: DriftCorrector?
  private var micDriftCorrector: DriftCorrector?
  private var pointerWriter: PointerTrackWriter?
  private var annotationWriter: AnnotationTrackWriter?
  private var lastVideoMediaNs: UInt64 = 0
  private var result: SessionResult?
  private var createdAt = ""
  public var onEvent: (@Sendable (SessionEvent) -> Void)?

  public init(directory: URL, recordingId: String, options: RecordOptions = RecordOptions(), now: @escaping @Sendable () -> UInt64 = { hostNowNs() }) {
    self.directory = directory; self.recordingId = recordingId; self.options = options; self.now = now
  }

  public var state: SessionState { lock.lock(); defer { lock.unlock() }; return _state }
  public var eventSeq: Int { lock.lock(); defer { lock.unlock() }; return seq }
  public var events: [SessionEvent] { lock.lock(); defer { lock.unlock() }; return _events }
  public var droppedVideo: Int { lock.lock(); defer { lock.unlock() }; return movie?.droppedVideo ?? 0 }
  public var droppedAudio: Int { lock.lock(); defer { lock.unlock() }; return (movie?.droppedAudio ?? 0) + (sysAudioFile?.dropped ?? 0) + (mic?.dropped ?? 0) }
  public var pointerSampleCount: Int { lock.lock(); defer { lock.unlock() }; return pointerWriter?.sampleCount ?? 0 }
  public var pointerClickCount: Int { lock.lock(); defer { lock.unlock() }; return pointerWriter?.clickCount ?? 0 }
  public var droppedPointerSamples: Int { lock.lock(); defer { lock.unlock() }; return pointerWriter?.droppedSamples ?? 0 }
  public var annotationEventCount: Int { lock.lock(); defer { lock.unlock() }; return annotationWriter?.eventCount ?? 0 }
  public var droppedAnnotationEvents: Int { lock.lock(); defer { lock.unlock() }; return annotationWriter?.droppedEvents ?? 0 }
  /// Test seam: the movie writer, once the first frame created it.
  public var movieWriter: MovieWriter? { lock.lock(); defer { lock.unlock() }; return movie }

  private func transition(_ to: SessionState, _ reason: String? = nil) -> [() -> Void] {
    _state = to; seq += 1
    let e = SessionEvent(seq: seq, state: to, reason: reason)
    _events.append(e)
    let cb = onEvent
    return [{ cb?(e) }]
  }

  public func start() throws {
    lock.lock()
    guard _state == .idle else { let s = _state; lock.unlock(); throw RecordSessionError.wrongState(s) }
    do { try FileManager.default.createDirectory(at: partialURL, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]) }
    catch { lock.unlock(); throw RecordSessionError.cannotCreateDirectory }
    createdAt = ISO8601DateFormatter().string(from: Date())
    if let sr = options.systemAudioSampleRate, options.driftCorrection {
      sysDriftCorrector = DriftCorrector(sampleRate: sr, channels: 2, config: options.driftCorrectionConfig)
    }
    if options.video {
      movie = MovieWriter(url: partialURL.appendingPathComponent("video.mp4"),
                          config: MovieWriterConfig(fps: options.fps, fragmentInterval: options.fragmentInterval,
                                                    audioSampleRate: options.systemAudioSampleRate, audioChannels: 2),
                          audioDriftCorrector: sysDriftCorrector)
    } else if let sr = options.systemAudioSampleRate {
      sysAudioFile = AudioFileWriter(url: partialURL.appendingPathComponent("system-audio.m4a"), container: .m4a(fragmentInterval: options.fragmentInterval), sampleRate: sr, channels: 2, driftCorrector: sysDriftCorrector)
    }
    if let sr = options.micSampleRate {
      if options.driftCorrection {
        micDriftCorrector = DriftCorrector(sampleRate: sr, channels: 1, config: options.driftCorrectionConfig)
      }
      mic = AudioFileWriter(url: partialURL.appendingPathComponent("mic.m4a"), container: .m4a(fragmentInterval: options.fragmentInterval), sampleRate: sr, channels: 1, driftCorrector: micDriftCorrector)
    }
    if let ptrOpts = options.pointerTrack {
      pointerWriter = PointerTrackWriter(url: partialURL.appendingPathComponent("pointer.json"), options: ptrOpts)
    }
    if let annOpts = options.annotationTrack {
      annotationWriter = AnnotationTrackWriter(url: partialURL.appendingPathComponent("annotations.jsonl"), options: annOpts)
    }
    let cbs = transition(.starting)
    lock.unlock()
    cbs.forEach { $0() }
  }

  private func firstSampleLocked() -> [() -> Void] { _state == .starting ? transition(.recording) : [] }

  /// A video frame taken at `hostNs` (default: now). Returns true when written.
  @discardableResult
  public func appendVideo(_ pb: CVPixelBuffer, hostNs: UInt64? = nil) -> Bool {
    lock.lock()
    guard _state == .starting || _state == .recording, let movie, let ms = clock.offer(hostNs: hostNs ?? now()) else { lock.unlock(); return false }
    let ok = movie.appendVideo(pb, mediaNs: ms)
    if ok { lastVideoMediaNs = ms }
    let cbs = ok ? firstSampleLocked() : []
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  @discardableResult
  public func appendSystemAudio(_ chunk: AudioChunk, hostNs: UInt64? = nil) -> Bool {
    lock.lock()
    let resolvedHost = hostNs ?? now()
    guard _state == .starting || _state == .recording, let ms = clockOfferMediaNs(resolvedHost) else { lock.unlock(); return false }
    let driftHostNs = (clock.t0HostNs ?? resolvedHost) &+ ms
    var ok = false
    if let movie { ok = movie.appendAudio(chunk, mediaNs: ms, driftHostNs: driftHostNs) } else if let f = sysAudioFile { ok = f.append(chunk, hostNs: driftHostNs) }
    if ok && !options.video { noteAudioEndLocked(chunk, ms) }
    let cbs = (ok && !options.video) ? firstSampleLocked() : []
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  @discardableResult
  public func appendMic(_ chunk: AudioChunk, hostNs: UInt64? = nil) -> Bool {
    lock.lock()
    let resolvedHost = hostNs ?? now()
    guard _state == .starting || _state == .recording, let mic, let ms = clockOfferMediaNs(resolvedHost) else { lock.unlock(); return false }
    let driftHostNs = (clock.t0HostNs ?? resolvedHost) &+ ms
    let ok = mic.append(chunk, hostNs: driftHostNs)
    // R5: with no video track the first microphone chunk is the first sample (a mic-only recording used to stay `starting`).
    var cbs: [() -> Void] = []
    if ok && !options.video { noteAudioEndLocked(chunk, ms); cbs = firstSampleLocked() }
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  /// Appends an opt-in pointer event sample when `options.pointerTrack` was configured. Returns false when disabled or paused.
  /// `visible: false` marks a sample taken while the pointer is outside the capture target; `kind` is the recorded cursor
  /// kind (omitted for an arrow).
  @discardableResult
  public func appendPointer(x: Double, y: Double, event: PointerEventKind, button: String? = nil, displayId: String? = nil,
                            visible: Bool? = nil, kind: String? = nil, hostNs: UInt64? = nil) -> Bool {
    lock.lock()
    let resolvedHost = hostNs ?? now()
    guard _state == .starting || _state == .recording, let pw = pointerWriter, let ms = clockOfferMediaNs(resolvedHost) else {
      lock.unlock(); return false
    }
    let ok = pw.appendSample(mediaNs: ms, x: x, y: y, event: event, button: button, displayId: displayId,
                             visible: visible, kind: kind)
    var cbs: [() -> Void] = []
    if ok && !options.video {
      if ms > lastVideoMediaNs { lastVideoMediaNs = ms }
      cbs = firstSampleLocked()
    }
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  /// Appends one real click (a time in the past) when `options.pointerTrack` was configured. Dropped while paused or
  /// before the first frame, like any other pointer sample.
  @discardableResult
  public func appendPointerClick(x: Double, y: Double, button: String? = "left", hostNs: UInt64) -> Bool {
    lock.lock()
    guard _state == .starting || _state == .recording, let pw = pointerWriter, let ms = clockOfferMediaNs(hostNs) else {
      lock.unlock(); return false
    }
    let ok = pw.appendClick(mediaNs: ms, x: x, y: y, button: button)
    lock.unlock()
    return ok
  }

  /// Appends an opt-in screen annotation sidecar event when `options.annotationTrack` was configured.
  @discardableResult
  public func appendAnnotation(
    event: AnnotationTrackEventKind,
    sessionId: String,
    layerId: String? = nil,
    annotationId: String? = nil,
    revision: UInt64? = nil,
    shape: String? = nil,
    geometry: JSONValue? = nil,
    style: JSONValue? = nil,
    ttlMs: UInt64? = nil,
    hostNs: UInt64? = nil
  ) -> Bool {
    lock.lock()
    let resolvedHost = hostNs ?? now()
    guard _state == .starting || _state == .recording, let aw = annotationWriter, let ms = clockOfferMediaNs(resolvedHost) else {
      lock.unlock(); return false
    }
    let ok = aw.appendSample(
      mediaNs: ms,
      event: event,
      sessionId: sessionId,
      layerId: layerId,
      annotationId: annotationId,
      revision: revision,
      shape: shape,
      geometry: geometry,
      style: style,
      ttlMs: ttlMs
    )
    var cbs: [() -> Void] = []
    if ok && !options.video {
      if ms > lastVideoMediaNs { lastVideoMediaNs = ms }
      cbs = firstSampleLocked()
    }
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  /// Audio-only recordings have no video frames to give the duration: it is the end of the last audio chunk.
  private func noteAudioEndLocked(_ chunk: AudioChunk, _ ms: UInt64) {
    let end = ms &+ UInt64(Double(chunk.frameCount) / Double(max(1, chunk.sampleRate)) * 1e9)
    if end > lastVideoMediaNs { lastVideoMediaNs = end }
  }

  // Secondary streams (audio, pointer) are offered to the same clock as video, so all tracks pause at the same host instant.
  private func clockOfferMediaNs(_ h: UInt64) -> UInt64? {
    if clock.isPaused { return nil }
    // With a video track the timeline starts at the first video frame; samples before it are skipped.
    guard let t0 = clock.t0HostNs else { return options.video ? nil : clock.offer(hostNs: h) }
    // Never let secondary streams start the timeline before video does and never move it backwards.
    return h >= t0 + clock.pausedTotalNs ? h - t0 - clock.pausedTotalNs : nil
  }

  public func pause() {
    lock.lock()
    guard _state == .recording else { lock.unlock(); return }
    clock.pause(atHostNs: now())
    let cbs = transition(.paused)
    lock.unlock(); cbs.forEach { $0() }
  }

  public func resume() {
    lock.lock()
    guard _state == .paused else { lock.unlock(); return }
    clock.resume(atHostNs: now())
    let cbs = transition(.recording)
    lock.unlock(); cbs.forEach { $0() }
  }

  /// Idempotent: a second call returns the first result (or the current state while the first is still finalizing).
  @discardableResult
  public func stop(reason: String = "requested") -> SessionResult {
    lock.lock()
    if let r = result { lock.unlock(); return r }
    switch _state {
    case .idle:
      lock.unlock(); return SessionResult(state: .idle, recURL: nil, manifest: nil)
    case .finalizing, .done, .failed:
      let s = _state; lock.unlock(); return SessionResult(state: s, recURL: nil, manifest: nil)
    case .starting, .recording, .paused: break
    }
    if _state == .paused { clock.resume(atHostNs: now()) }
    let cbs1 = transition(.finalizing, reason)
    let r = finalizeLocked(reason: reason)
    result = r
    let cbs2 = transition(r.state, r.state == .failed ? "writerFailed" : reason)
    lock.unlock()
    cbs1.forEach { $0() }; cbs2.forEach { $0() }
    return r
  }

  private func finalizeLocked(reason: String) -> SessionResult {
    let fm = FileManager.default
    var tracks: [ManifestTrack] = []
    var frames = 0, dropped = 0
    var ok = true, anyFile = false
    var failureText = ""
    /// Last pointer sample, when a pointer file was written: with a hidden cursor the tail of the take has no frames.
    var pointerLastMediaNs: UInt64?
    if let movie {
      frames = movie.framesWritten; dropped = movie.droppedVideo
      if movie.finish() != nil {
        anyFile = true
        tracks.append(ManifestTrack(id: "video", kind: .video, file: "video.mp4", trackIndex: 0, codec: "h264", width: movie.width, height: movie.height,
                                    fpsNominal: Double(options.fps), framesWritten: frames, framesDropped: dropped,
                                    cursorInVideo: options.cursorInVideo))
        if let sr = options.systemAudioSampleRate {
          tracks.append(Self.audioTrack(id: "system-audio", file: "video.mp4", trackIndex: 1, sampleRate: sr, channels: 2,
                                        chunksDropped: movie.droppedAudio, drift: sysDriftCorrector))
        }
      } else if frames > 0 {
        // Writer failed at finish: the footage may still be readable (fragments), so it is kept, never deleted.
        ok = false
        failureText = movie.failureDescription ?? "writer failed"
        tracks.append(ManifestTrack(id: "video", kind: .video, file: "video.mp4", trackIndex: 0, codec: "h264", width: movie.width, height: movie.height,
                                    fpsNominal: Double(options.fps), framesWritten: frames, framesDropped: dropped,
                                    cursorInVideo: options.cursorInVideo))
      }
    }
    if let f = sysAudioFile, f.finish() != nil, let sr = options.systemAudioSampleRate {
      anyFile = true
      tracks.append(Self.audioTrack(id: "system-audio", file: "system-audio.m4a", trackIndex: nil, sampleRate: sr, channels: 2,
                                    chunksDropped: f.dropped, drift: sysDriftCorrector))
    }
    if let m = mic, m.finish() != nil, let sr = options.micSampleRate {
      anyFile = true
      tracks.append(Self.audioTrack(id: "mic", file: "mic.m4a", trackIndex: nil, sampleRate: sr, channels: 1,
                                    chunksDropped: m.dropped, drift: micDriftCorrector))
    }
    if let pw = pointerWriter, pw.finish() != nil {
      anyFile = true
      pointerLastMediaNs = pw.lastSampleMediaNs
      tracks.append(ManifestTrack(id: "pointer", kind: .pointer, file: "pointer.json", sampleCount: pw.sampleCount,
                                  coordinateSpace: pw.coordinateSpace, includeClicks: pw.includeClicks, includeKeys: pw.includeKeys))
    }
    if let aw = annotationWriter, aw.finish() != nil {
      anyFile = true
      tracks.append(ManifestTrack(id: "annotations", kind: .annotation, file: "annotations.jsonl", sampleCount: aw.eventCount,
                                  coordinateSpace: aw.coordinateSpace, annotationCompositing: aw.compositingMode.rawValue))
    }
    if !ok {
      // Keep `.partial` as a recoverable recording with the failure reason in the manifest. It is never renamed to `.rec`.
      let m = RecordManifest(recordingId: recordingId, completeness: .recoveredPartial, state: .failed, reason: "writerFailed: \(failureText)",
                             createdAt: createdAt, clock: ManifestClock(t0HostNs: clock.t0HostNs.map(String.init)),
                             durationSec: Double(lastVideoMediaNs) / 1e9, pausedSec: Double(clock.pausedTotalNs) / 1e9, tracks: tracks,
                             droppedFrames: dropped, nonMonotonic: clock.nonMonotonic, producer: options.producer)
      if let data = try? ManifestCodec.encode(m) { try? data.write(to: partialURL.appendingPathComponent("manifest.json")) }
      return SessionResult(state: .failed, recURL: nil, manifest: m)
    }
    guard anyFile else {
      // Empty or failed: leave nothing that could be mistaken for a recording when there is nothing to keep.
      if !anyFile { try? fm.removeItem(at: partialURL) }
      return SessionResult(state: .failed, recURL: nil, manifest: nil)
    }
    var mediaEnd = Double(lastVideoMediaNs) / 1e9 + (options.video ? 1.0 / Double(max(1, options.fps)) : 0)
    // A hidden cursor produces no frames while the pointer moves: the take runs to the last pointer sample.
    if let lastPointerNs = pointerLastMediaNs, options.video {
      mediaEnd = max(mediaEnd, Double(lastPointerNs) / 1e9)
    }
    var segs: [ManifestSegment] = []
    var cursor = 0.0
    for p in clock.pauses {
      let at = Double(p.atMediaNs) / 1e9
      segs.append(ManifestSegment(mediaStartSec: cursor, mediaEndSec: at, hostStartNs: nil, hostEndNs: String(p.hostStartNs)))
      cursor = at
    }
    segs.append(ManifestSegment(mediaStartSec: cursor, mediaEndSec: mediaEnd))
    let pausedNs = clock.pausedTotalNs
    let manifest = RecordManifest(
      recordingId: recordingId, completeness: .complete, state: .done, reason: reason, createdAt: createdAt,
      clock: ManifestClock(t0HostNs: clock.t0HostNs.map(String.init)), durationSec: mediaEnd, pausedSec: Double(pausedNs) / 1e9,
      segments: segs,
      pauses: clock.pauses.map { PauseInterval(atMediaSec: Double($0.atMediaNs) / 1e9, hostStartNs: String($0.hostStartNs), hostEndNs: String($0.hostEndNs)) },
      tracks: tracks, droppedFrames: dropped, nonMonotonic: clock.nonMonotonic, producer: options.producer)
    do {
      let data = try ManifestCodec.encode(manifest)
      let tmp = partialURL.appendingPathComponent("manifest.json.tmp"), dst = partialURL.appendingPathComponent("manifest.json")
      try data.write(to: tmp)
      guard rename(tmp.path, dst.path) == 0 else { throw RecordSessionError.cannotCreateDirectory }
      if fm.fileExists(atPath: recURL.path) { throw RecordSessionError.destinationExists }
      // The single atomic step: same directory, so same filesystem.
      guard rename(partialURL.path, recURL.path) == 0 else { throw RecordSessionError.cannotCreateDirectory }
    } catch {
      return SessionResult(state: .failed, recURL: nil, manifest: nil)
    }
    return SessionResult(state: .done, recURL: recURL, manifest: manifest)
  }

  private static func audioTrack(
    id: String,
    file: String,
    trackIndex: Int?,
    sampleRate: Int,
    channels: Int,
    chunksDropped: Int,
    drift: DriftCorrector?
  ) -> ManifestTrack {
    let stats = drift?.stats
    let hasStats = (stats?.inputFrames ?? 0) > 0
    return ManifestTrack(
      id: id,
      kind: .audio,
      file: file,
      trackIndex: trackIndex,
      codec: "aac",
      sampleRate: sampleRate,
      channels: channels,
      chunksDropped: chunksDropped,
      firstHostNs: hasStats ? stats?.firstHostNs.map(String.init) : nil,
      lastHostNs: hasStats ? stats?.lastHostNs.map(String.init) : nil,
      lastHostFrame: hasStats ? stats?.outputFrames : nil,
      driftPpm: hasStats ? stats?.lastMeasuredDriftPpm : nil,
      driftCorrectedFrames: hasStats ? stats.map { Int($0.correctedFrames) } : nil,
      driftCorrectionApplied: hasStats ? stats?.correctionApplied : nil
    )
  }
}

/// Reads what a leftover (killed) file contains, without trusting any manifest.
public enum PartialInspector {
  public struct Info: Sendable { public let readable: Bool; public let durationSec: Double; public let videoTracks: Int; public let audioTracks: Int }
  public static func inspect(_ url: URL) -> Info {
    var out = Info(readable: false, durationSec: 0, videoTracks: 0, audioTracks: 0)
    let sem = DispatchSemaphore(value: 0)
    Task.detached {
      let a = AVURLAsset(url: url)
      if let r = try? await a.load(.isReadable), r, let d = try? await a.load(.duration) {
        let v = (try? await a.loadTracks(withMediaType: .video).count) ?? 0
        let au = (try? await a.loadTracks(withMediaType: .audio).count) ?? 0
        out = Info(readable: true, durationSec: d.seconds, videoTracks: v, audioTracks: au)
      }
      sem.signal()
    }
    sem.wait()
    return out
  }
}
