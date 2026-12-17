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
  public init(video: Bool = true, fps: Int = 30, systemAudioSampleRate: Int? = nil, micSampleRate: Int? = nil, fragmentInterval: TimeInterval? = 1.0) {
    self.video = video; self.fps = fps; self.systemAudioSampleRate = systemAudioSampleRate; self.micSampleRate = micSampleRate
    self.fragmentInterval = fragmentInterval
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
    if options.video {
      movie = MovieWriter(url: partialURL.appendingPathComponent("video.mp4"),
                          config: MovieWriterConfig(fps: options.fps, fragmentInterval: options.fragmentInterval,
                                                    audioSampleRate: options.systemAudioSampleRate, audioChannels: 2))
    } else if let sr = options.systemAudioSampleRate {
      sysAudioFile = AudioFileWriter(url: partialURL.appendingPathComponent("system-audio.m4a"), container: .m4a(fragmentInterval: options.fragmentInterval), sampleRate: sr, channels: 2)
    }
    if let sr = options.micSampleRate {
      mic = AudioFileWriter(url: partialURL.appendingPathComponent("mic.m4a"), container: .m4a(fragmentInterval: options.fragmentInterval), sampleRate: sr, channels: 1)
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
    guard _state == .starting || _state == .recording, let ms = clockOfferAudio(hostNs) else { lock.unlock(); return false }
    var ok = false
    if let movie { ok = movie.appendAudio(chunk, mediaNs: ms) } else if let f = sysAudioFile { ok = f.append(chunk) }
    if ok && !options.video { noteAudioEndLocked(chunk, ms) }
    let cbs = (ok && !options.video) ? firstSampleLocked() : []
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  @discardableResult
  public func appendMic(_ chunk: AudioChunk, hostNs: UInt64? = nil) -> Bool {
    lock.lock()
    guard _state == .starting || _state == .recording, let mic, let ms = clockOfferAudio(hostNs) else { lock.unlock(); return false }
    let ok = mic.append(chunk)
    // R5: with no video track the first microphone chunk is the first sample (a mic-only recording used to stay `starting`).
    var cbs: [() -> Void] = []
    if ok && !options.video { noteAudioEndLocked(chunk, ms); cbs = firstSampleLocked() }
    lock.unlock(); cbs.forEach { $0() }
    return ok
  }

  /// Audio-only recordings have no video frames to give the duration: it is the end of the last audio chunk.
  private func noteAudioEndLocked(_ chunk: AudioChunk, _ ms: UInt64) {
    let end = ms &+ UInt64(Double(chunk.frameCount) / Double(max(1, chunk.sampleRate)) * 1e9)
    if end > lastVideoMediaNs { lastVideoMediaNs = end }
  }

  // Audio chunks are offered to the same clock as video, so both pause at the same host instant. A paused chunk is skipped.
  private func clockOfferAudio(_ hostNs: UInt64?) -> UInt64? {
    if clock.isPaused { return nil }
    let h = hostNs ?? now()
    // With a video track the timeline starts at the first video frame; audio before it is skipped.
    guard let t0 = clock.t0HostNs else { return options.video ? nil : clock.offer(hostNs: h) }
    // Never let audio start the timeline before video does and never move it backwards.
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
    if let movie {
      frames = movie.framesWritten; dropped = movie.droppedVideo
      if movie.finish() != nil {
        anyFile = true
        tracks.append(ManifestTrack(id: "video", kind: .video, file: "video.mp4", trackIndex: 0, codec: "h264", width: movie.width, height: movie.height,
                                    fpsNominal: Double(options.fps), framesWritten: frames, framesDropped: dropped))
        if let sr = options.systemAudioSampleRate {
          tracks.append(ManifestTrack(id: "system-audio", kind: .audio, file: "video.mp4", trackIndex: 1, codec: "aac", sampleRate: sr, channels: 2, chunksDropped: movie.droppedAudio))
        }
      } else if frames > 0 {
        // Writer failed at finish: the footage may still be readable (fragments), so it is kept, never deleted.
        ok = false
        failureText = movie.failureDescription ?? "writer failed"
        tracks.append(ManifestTrack(id: "video", kind: .video, file: "video.mp4", trackIndex: 0, codec: "h264", width: movie.width, height: movie.height,
                                    fpsNominal: Double(options.fps), framesWritten: frames, framesDropped: dropped))
      }
    }
    if let f = sysAudioFile, f.finish() != nil, let sr = options.systemAudioSampleRate {
      anyFile = true
      tracks.append(ManifestTrack(id: "system-audio", kind: .audio, file: "system-audio.m4a", codec: "aac", sampleRate: sr, channels: 2, chunksDropped: f.dropped))
    }
    if let m = mic, m.finish() != nil, let sr = options.micSampleRate {
      anyFile = true
      tracks.append(ManifestTrack(id: "mic", kind: .audio, file: "mic.m4a", codec: "aac", sampleRate: sr, channels: 1, chunksDropped: m.dropped))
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
    let mediaEnd = Double(lastVideoMediaNs) / 1e9 + (options.video ? 1.0 / Double(max(1, options.fps)) : 0)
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
