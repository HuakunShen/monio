// monio-record-helper core (design 05, slice R4): the line-JSON protocol, path validation and the synthetic source.
// SOURCES in this slice are SYNTHETIC ONLY (gradient frames + a sine tone from MonioRecorder). The real ScreenCaptureKit
// source is slice R5: `--source screen|window` is accepted on the command line but every `start` is refused with
// `unsupportedSource` (see `RecordHelperCore.startSource`). Nothing here uses a permission API.
//
// Protocol, one JSON object per line, matched by "id":
//   -> {"id":1,"cmd":"start","spec":{"recordingId":"<id>","dir":"<recordings dir>","video":true,"systemAudio":false,
//        "mic":false,"maxDurationS":600,"maxBytes":N}}   <- {"id":1,"ok":true,"state":"recording"}
//   -> {"id":2,"cmd":"pause"|"resume"|"state"}            <- {"id":2,"ok":true,"state":"paused"|...}
//   -> {"id":3,"cmd":"stop"}   <- {"id":3,"ok":true,"state":"done"|"failed","reason":..,"durationMs":..,"dir":..}
//   <- {"id":N,"error":"badRequest|unknownCommand|wrongState|pathRefused|unsupportedSource|sourceFailed|lineTooLong","msg":".."}
//   <- unsolicited {"event":"state","state":..,"seq":n,"reason":..}; the terminal one also carries dir and durationMs.
// The helper records nothing until a valid `start` arrives; it finalizes on `stop`, on stdin close and on SIGTERM.
import Foundation
import CoreVideo
import MonioRecorder
import MonioRecordManifest

enum HelperSource: String { case synthetic, screen, window }

struct HelperError: Error {
  let code: String
  let msg: String
}

/// Splits stdin bytes into lines; a line over `maxLine` bytes is dropped (reported once) and the rest of it skipped.
struct LineSplitter {
  enum Item: Equatable { case line(Data), tooLong }
  let maxLine: Int
  private var buf = Data()
  private var discarding = false
  init(maxLine: Int = 64 * 1024) { self.maxLine = maxLine }
  mutating func feed(_ d: Data) -> [Item] {
    var out: [Item] = []
    for b in d {
      if b == 0x0A {
        if discarding { discarding = false } else { out.append(.line(buf)) }
        buf.removeAll(keepingCapacity: true)
      } else if !discarding {
        if buf.count >= maxLine { buf.removeAll(keepingCapacity: true); discarding = true; out.append(.tooLong) } else { buf.append(b) }
      }
    }
    return out
  }
}

enum PathCheck {
  static func validId(_ s: String) -> Bool {
    !s.isEmpty && s.utf8.count <= 64 && s.utf8.allSatisfy { ($0 >= 0x30 && $0 <= 0x39) || ($0 >= 0x41 && $0 <= 0x5A) || ($0 >= 0x61 && $0 <= 0x7A) || $0 == 0x2D || $0 == 0x5F }
  }

  /// The only directory the helper writes into is the one it was launched with (`--recordings-dir`); `dir` must be that
  /// exact path (no `..`, absolute), a plain 0700 directory owned by this uid and not a symlink, and neither
  /// `<id>.partial` nor `<id>.rec` may exist yet. Returns the directory URL.
  static func validate(dir: String, launchDir: String?, id: String) throws -> URL {
    func refuse(_ m: String) -> HelperError { HelperError(code: "pathRefused", msg: m) }
    guard validId(id) else { throw refuse("recordingId must be 1-64 characters of [A-Za-z0-9_-]") }
    guard dir.hasPrefix("/") else { throw refuse("dir must be absolute") }
    guard !dir.split(separator: "/", omittingEmptySubsequences: false).contains("..") else { throw refuse("dir must not contain ..") }
    guard let launchDir else { throw refuse("the helper was started without --recordings-dir") }
    func norm(_ p: String) -> String { p.count > 1 && p.hasSuffix("/") ? String(p.dropLast()) : p }
    guard norm(dir) == norm(launchDir) else { throw refuse("dir is not the recordings directory this helper was started with") }
    var st = stat()
    guard lstat(dir, &st) == 0 else { throw refuse("recordings directory does not exist") }
    guard (st.st_mode & S_IFMT) != S_IFLNK else { throw refuse("recordings directory is a symlink") }
    guard (st.st_mode & S_IFMT) == S_IFDIR else { throw refuse("recordings directory is not a directory") }
    guard st.st_uid == geteuid() else { throw refuse("recordings directory is not owned by this user") }
    guard st.st_mode & 0o077 == 0 else { throw refuse("recordings directory is accessible by group or others") }
    for ext in ["partial", "rec"] {
      var s2 = stat()
      if lstat("\(norm(dir))/\(id).\(ext)", &s2) == 0 { throw refuse("\(id).\(ext) already exists") }
    }
    return URL(fileURLWithPath: norm(dir), isDirectory: true)
  }
}

/// Synthetic frames and tone, paced in real time. Writes through `RecordSession.append*` like a real source would.
/// With video, audio is generated on the video tick, right after the frame it belongs to, from the wall clock (it
/// catches up after a late tick, so it is gapless). Audio on its own timer interleaved arbitrarily with video and made
/// the fragmented mp4 writer fail at finalize in about 1 run in 5; this ordering matches the R3 kill probe (measured
/// numbers in swift/Sources/MonioRecordHelper/README.md). Audio-only recordings use their own timer.
final class SyntheticSource: @unchecked Sendable {
  private let session: RecordSession
  private let video: Bool, system: Bool, mic: Bool
  private let q = DispatchQueue(label: "monio.recordhelper.synthetic")
  private var timer: DispatchSourceTimer?
  private var frame = 0, audioFrames = 0
  private var anchor: UInt64?   // media timeline zero: host time of the first written video frame (or first audio tick)
  static let fps = 30, width = 320, height = 180, rate = 48_000, chunk = 960
  init(session: RecordSession, video: Bool, system: Bool, mic: Bool) { self.session = session; self.video = video; self.system = system; self.mic = mic }

  private func tick() {
    if video {
      frame += 1
      let h = hostNowNs()
      if let pb = SyntheticFrames.gradient(width: Self.width, height: Self.height, index: frame), session.appendVideo(pb, hostNs: h), anchor == nil { anchor = h }
    } else if anchor == nil { anchor = hostNowNs() }
    guard let t0 = anchor, system || mic else { return }
    let due = Int(Double(hostNowNs() &- t0) / 1e9 * Double(Self.rate))
    // Whole chunks until the audio clock has caught up with the wall clock; the first chunk is stamped at t0.
    while audioFrames + Self.chunk <= due {
      let stamp: UInt64? = audioFrames == 0 ? t0 : nil
      if system { session.appendSystemAudio(AudioChunk.tone(sampleRate: Self.rate, channels: 2, frames: Self.chunk, startFrame: audioFrames), hostNs: stamp) }
      if mic { session.appendMic(AudioChunk.tone(sampleRate: Self.rate, channels: 1, frames: Self.chunk, startFrame: audioFrames, hz: 660), hostNs: stamp) }
      audioFrames += Self.chunk
    }
  }

  func start() {
    let t = DispatchSource.makeTimerSource(queue: q)
    t.schedule(deadline: .now(), repeating: .milliseconds(1000 / Self.fps), leeway: .milliseconds(1))
    t.setEventHandler { [self] in tick() }
    timer = t; t.resume()
  }
  func stop() { timer?.cancel(); timer = nil; q.sync { } }
}

final class RecordHelperCore: @unchecked Sendable {
  let source: HelperSource
  let launchDir: String?
  private let send: @Sendable (Data) -> Void
  private let lock = NSLock()      // protects the fields below
  private let finLock = NSLock()   // serialises finalize (stop command vs limit timer vs stdin close)
  private var session: RecordSession?
  private var synth: SyntheticSource?
  private var limitTimer: DispatchSourceTimer?
  private var outcome: [String: Any]?
  private var maxDurationNs: UInt64 = 0, maxBytes: UInt64 = 0
  private var startedNs: UInt64 = 0, pausedTotalNs: UInt64 = 0, pausedAtNs: UInt64?

  init(source: HelperSource, launchDir: String?, send: @escaping @Sendable (Data) -> Void) {
    self.source = source; self.launchDir = launchDir; self.send = send
  }

  // MARK: output
  func emit(_ o: [String: Any]) {
    guard var d = try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys, .withoutEscapingSlashes]) else { return }
    d.append(0x0A); send(d)
  }
  private func reply(_ id: Any, _ extra: [String: Any]) { var o = extra; o["id"] = id; emit(o) }
  private func fail(_ id: Any, _ e: HelperError) { emit(["id": id, "error": e.code, "msg": e.msg]) }

  var hasStarted: Bool { lock.lock(); defer { lock.unlock() }; return session != nil }

  // MARK: input
  func handle(line: Data) {
    guard let obj = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] else {
      emit(["id": NSNull(), "error": "badRequest", "msg": "not a JSON object"]); return
    }
    let id: Any = obj["id"] ?? NSNull()
    guard let cmd = obj["cmd"] as? String else { fail(id, HelperError(code: "badRequest", msg: "missing cmd")); return }
    do {
      switch cmd {
      case "start": try start(id, obj["spec"])
      case "pause": try pause(id)
      case "resume": try resume(id)
      case "stop": reply(id, finalize(reason: "requested", requireStarted: true) ?? ["ok": false])
      case "state": reply(id, ["ok": true, "state": currentState()])
      default: fail(id, HelperError(code: "unknownCommand", msg: "unknown command"))
      }
    } catch let e as HelperError { fail(id, e) } catch { fail(id, HelperError(code: "sourceFailed", msg: "\(error)")) }
  }

  func lineTooLong() { emit(["id": NSNull(), "error": "lineTooLong", "msg": "command line exceeds the limit and was dropped"]) }

  func currentState() -> String {
    lock.lock(); defer { lock.unlock() }
    if let o = outcome, let s = o["state"] as? String { return s }
    return session?.state.rawValue ?? "idle"
  }

  // MARK: commands
  private func start(_ id: Any, _ rawSpec: Any?) throws {
    lock.lock()
    if session != nil { lock.unlock(); throw HelperError(code: "wrongState", msg: "a recording was already started in this helper") }
    lock.unlock()
    guard let spec = rawSpec as? [String: Any] else { throw HelperError(code: "badRequest", msg: "missing spec") }
    // R5 will add the ScreenCaptureKit sources here; until then nothing but the synthetic source can record.
    guard source == .synthetic else { throw HelperError(code: "unsupportedSource", msg: "source \(source.rawValue) arrives in slice R5; only synthetic records") }
    guard let rid = spec["recordingId"] as? String, let dir = spec["dir"] as? String else { throw HelperError(code: "badRequest", msg: "spec needs recordingId and dir") }
    let video = spec["video"] as? Bool ?? true, system = spec["systemAudio"] as? Bool ?? false, mic = spec["mic"] as? Bool ?? false
    guard video || system || mic else { throw HelperError(code: "badRequest", msg: "nothing to record") }
    guard video || system else { throw HelperError(code: "badRequest", msg: "a microphone-only recording is not supported yet") }
    let dirURL = try PathCheck.validate(dir: dir, launchDir: launchDir, id: rid)
    let opts = RecordOptions(video: video, fps: SyntheticSource.fps, systemAudioSampleRate: system ? SyntheticSource.rate : nil,
                             micSampleRate: mic ? SyntheticSource.rate : nil)
    let s = RecordSession(directory: dirURL, recordingId: rid, options: opts)
    s.onEvent = { [weak self] e in
      guard let self, e.state != .done, e.state != .failed else { return }
      self.emit(["event": "state", "state": e.state.rawValue, "seq": e.seq, "reason": e.reason ?? NSNull()])
    }
    do { try s.start() } catch { throw HelperError(code: "pathRefused", msg: "cannot create the partial directory") }
    let src = SyntheticSource(session: s, video: video, system: system, mic: mic)
    lock.lock()
    session = s; synth = src
    maxDurationNs = UInt64(spec["maxDurationS"] as? Int ?? 0) &* 1_000_000_000
    maxBytes = UInt64(max(0, spec["maxBytes"] as? Int ?? 0))
    startedNs = hostNowNs(); pausedTotalNs = 0; pausedAtNs = nil
    lock.unlock()
    src.start()
    // First frame moves the session to recording; bounded wait, then fail closed.
    let deadline = Date().addingTimeInterval(3)
    while s.state == .starting && Date() < deadline { usleep(5_000) }
    guard s.state == .recording else {
      _ = finalize(reason: "sourceFailed", requireStarted: false)
      throw HelperError(code: "sourceFailed", msg: "no first sample within 3 s")
    }
    armLimits()
    reply(id, ["ok": true, "state": s.state.rawValue])
  }

  private func pause(_ id: Any) throws {
    lock.lock(); let s = session; lock.unlock()
    guard let s, s.state == .recording else { throw HelperError(code: "wrongState", msg: "not recording (\(currentState()))") }
    s.pause()
    lock.lock(); pausedAtNs = hostNowNs(); lock.unlock()
    reply(id, ["ok": true, "state": s.state.rawValue])
  }

  private func resume(_ id: Any) throws {
    lock.lock(); let s = session; lock.unlock()
    guard let s, s.state == .paused else { throw HelperError(code: "wrongState", msg: "not paused (\(currentState()))") }
    s.resume()
    lock.lock(); if let p = pausedAtNs { pausedTotalNs += hostNowNs() - p; pausedAtNs = nil }; lock.unlock()
    reply(id, ["ok": true, "state": s.state.rawValue])
  }

  /// Limits run inside the helper too, so a recording ends even while the host is busy (media time, pauses excluded).
  private func armLimits() {
    lock.lock(); defer { lock.unlock() }
    guard maxDurationNs > 0 || maxBytes > 0 else { return }
    let t = DispatchSource.makeTimerSource(queue: .global())
    t.schedule(deadline: .now() + .milliseconds(100), repeating: .milliseconds(100))
    t.setEventHandler { [weak self] in self?.checkLimits() }
    limitTimer = t; t.resume()
  }

  func checkLimits() {
    lock.lock()
    let now = hostNowNs()
    let active = now &- startedNs &- pausedTotalNs &- (pausedAtNs.map { now &- $0 } ?? 0)
    let overTime = maxDurationNs > 0 && active >= maxDurationNs
    let dir = session?.partialURL
    let mb = maxBytes
    lock.unlock()
    if overTime { _ = finalize(reason: "maxDuration", requireStarted: false); return }
    if mb > 0, let dir, Self.size(of: dir) >= mb { _ = finalize(reason: "maxBytes", requireStarted: false) }
  }

  static func size(of dir: URL) -> UInt64 {
    let fm = FileManager.default
    var total: UInt64 = 0
    for n in (try? fm.contentsOfDirectory(atPath: dir.path)) ?? [] {
      if let a = try? fm.attributesOfItem(atPath: dir.appendingPathComponent(n).path), let s = a[.size] as? NSNumber { total += s.uint64Value }
    }
    return total
  }

  /// Idempotent: the first call finalizes, later calls return the stored outcome. nil when nothing was ever started
  /// and `requireStarted` is false; with it true, "stop before start" is an error reply.
  @discardableResult
  func finalize(reason: String, requireStarted: Bool) -> [String: Any]? {
    finLock.lock(); defer { finLock.unlock() }
    lock.lock()
    if let o = outcome { lock.unlock(); return o }
    guard let s = session else {
      lock.unlock()
      return requireStarted ? ["error": "wrongState", "msg": "nothing was started"] : nil
    }
    let src = synth; let lt = limitTimer; limitTimer = nil
    lock.unlock()
    lt?.cancel()
    src?.stop()
    let r = s.stop(reason: reason)
    var o: [String: Any] = ["ok": true]
    if r.state == .done, let rec = r.recURL {
      o["state"] = "done"; o["reason"] = reason; o["dir"] = rec.path
      o["durationMs"] = Int(((r.manifest?.durationSec ?? 0) * 1000).rounded())
    } else {
      o["state"] = "failed"; o["reason"] = "writerFailed"; o["dir"] = s.partialURL.path; o["durationMs"] = 0
    }
    lock.lock(); outcome = o; lock.unlock()
    var ev = o; ev["event"] = "state"; ev.removeValue(forKey: "ok"); ev["seq"] = s.eventSeq + 1
    emit(ev)
    return o
  }

  /// stdin closed, SIGTERM: nothing keeps recording without its host. Never starts anything.
  func shutdown(reason: String) { _ = finalize(reason: reason, requireStarted: false) }
}
