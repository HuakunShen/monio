// monio-record-helper core (design 05, slices R4 and R5): the line-JSON protocol, path validation and the sources.
// SOURCES: `synthetic` (gradient frames + a sine tone from MonioRecorder, no capture API) and, since R5, `screen` / `window`
// (ScreenCaptureKit, SCKSource.swift) plus the microphone. The helper only READS permission state (Permissions.swift) and
// refuses `start` with `screenRecordingNotGranted` / `microphoneNotGranted`; it never asks and never starts by itself.
// `start` spec for real sources adds: target {kind: display|window, id}, fps (30), pixelScale (1.0; native screen pixels when cursor is "separate"), showsCursor (true).
//
// Protocol, one JSON object per line, matched by "id":
//   -> {"id":1,"cmd":"start","spec":{"recordingId":"<id>","dir":"<recordings dir>","video":true,"systemAudio":false,
//        "mic":false,"maxDurationS":600,"maxBytes":N}}   <- {"id":1,"ok":true,"state":"recording"}
//   -> {"id":2,"cmd":"pause"|"resume"|"state"}            <- {"id":2,"ok":true,"state":"paused"|...}
//   -> {"id":3,"cmd":"stop"}   <- {"id":3,"ok":true,"state":"done"|"failed","reason":..,"durationMs":..,"dir":..}
//   -> {"id":4,"cmd":"pointer","op":"move|click|drag|scroll","x":gx,"y":gy,"toX":..,"toY":..,"button":"left|right","count":1|2}
//        (spec "pointer":"virtual" only; global points) <- {"id":4,"ok":true,"written":n}; refusals noVirtualPointer, outsideTarget
//   <- {"id":N,"error":"badRequest|unknownCommand|wrongState|pathRefused|unsupportedSource|sourceFailed|lineTooLong|
//        screenRecordingNotGranted|microphoneNotGranted|targetNotFound","msg":".."}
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
  private var stopSource: (() -> Void)?
  private let probe: PermissionProbe
  private let factory: SourceFactory
  private let pointerFactory: PointerProbeFactory
  private var pointerSampler: PointerSampler?
  private var virtualPointer: VirtualPointer?
  private var limitTimer: DispatchSourceTimer?
  private var outcome: [String: Any]?
  private var maxDurationNs: UInt64 = 0, maxBytes: UInt64 = 0
  private var startedNs: UInt64 = 0, pausedTotalNs: UInt64 = 0, pausedAtNs: UInt64?

  init(source: HelperSource, launchDir: String?, probe: PermissionProbe = SystemPermissionProbe(), factory: @escaping SourceFactory = defaultSourceFactory,
       pointerFactory: @escaping PointerProbeFactory = defaultPointerProbeFactory,
       send: @escaping @Sendable (Data) -> Void) {
    self.source = source; self.launchDir = launchDir; self.send = send; self.probe = probe; self.factory = factory
    self.pointerFactory = pointerFactory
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
      case "pointer":
        lock.lock(); let vp = virtualPointer; lock.unlock()
        reply(id, try VirtualPointer.handle(vp, obj))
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
    guard let rid = spec["recordingId"] as? String, let dir = spec["dir"] as? String else { throw HelperError(code: "badRequest", msg: "spec needs recordingId and dir") }
    let video = spec["video"] as? Bool ?? true, system = spec["systemAudio"] as? Bool ?? false, mic = spec["mic"] as? Bool ?? false
    guard video || system || mic else { throw HelperError(code: "badRequest", msg: "nothing to record") }
    var plan = try Self.parsePlan(spec, source: source, video: video, system: system, mic: mic)
    // Real sources: the permission state is read first; a missing grant refuses the start before anything exists.
    if source != .synthetic { try PermissionGate.check(plan, probe: probe) }
    let dirURL = try PathCheck.validate(dir: dir, launchDir: launchDir, id: rid)
    let cursor = Self.resolveCursor(&plan, source: source, factory: pointerFactory)
    try Self.refuseVirtualFallback(plan, cursor.fallback)
    let synthetic = source == .synthetic
    var pointerOptions: PointerTrackOptions? = nil
    if plan.wantsPointerTrack, let space = cursor.space {
      pointerOptions = PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, includeKeys: false,
                                           space: space, sampleHz: Double(plan.pointerHz))
    }
    let opts = RecordOptions(video: video, fps: synthetic ? SyntheticSource.fps : plan.fps,
                             systemAudioSampleRate: system ? (synthetic ? SyntheticSource.rate : SampleIngest.audioRate) : nil,
                             micSampleRate: mic ? (synthetic ? SyntheticSource.rate : SampleIngest.audioRate) : nil,
                             pointerTrack: pointerOptions,
                             cursorInVideo: plan.wantsPointerTrack ? plan.showsCursor : nil)
    let s = RecordSession(directory: dirURL, recordingId: rid, options: opts)
    s.onEvent = { [weak self] e in
      guard let self, e.state != .done, e.state != .failed else { return }
      self.emit(["event": "state", "state": e.state.rawValue, "seq": e.seq, "reason": e.reason ?? NSNull()])
    }
    do { try s.start() } catch { throw HelperError(code: "pathRefused", msg: "cannot create the partial directory") }
    lock.lock()
    session = s
    maxDurationNs = UInt64(spec["maxDurationS"] as? Int ?? 0) &* 1_000_000_000
    maxBytes = UInt64(max(0, spec["maxBytes"] as? Int ?? 0))
    startedNs = hostNowNs(); pausedTotalNs = 0; pausedAtNs = nil
    lock.unlock()
    if synthetic {
      let src = SyntheticSource(session: s, video: video, system: system, mic: mic)
      lock.lock(); stopSource = { src.stop() }; lock.unlock()
      src.start()
    } else {
      let ingest = SampleIngest(session: s, video: video, systemAudio: system, mic: mic, onEnded: { [weak self] _ in
        // Off the capture queue: finalize stops the source, which must not happen inside its own callback.
        DispatchQueue.global().async { _ = self?.finalize(reason: "sourceEnded", requireStarted: false) }
      })
      let src = factory(plan)
      lock.lock(); stopSource = { src.stop() }; lock.unlock()
      do { try src.start(sink: ingest) } catch {
        _ = finalize(reason: "sourceFailed", requireStarted: false)
        if let e = error as? HelperError { throw e }
        throw HelperError(code: "sourceFailed", msg: "\(error)")
      }
    }
    // First sample moves the session to recording (video frame, system audio, or the microphone when video is off); bounded wait, then fail closed.
    let deadline = Date().addingTimeInterval(synthetic ? 3 : 5)
    while s.state == .starting && Date() < deadline { usleep(5_000) }
    guard s.state == .recording else {
      _ = finalize(reason: "sourceFailed", requireStarted: false)
      throw HelperError(code: "sourceFailed", msg: "no first sample within \(synthetic ? 3 : 5) s")
    }
    if plan.wantsPointerTrack, let probes = cursor.probes {
      if plan.pointerSource == .virtual {
        let vp = VirtualPointer(session: s, geometry: probes.geometry, hz: plan.pointerHz)
        lock.lock(); virtualPointer = vp; lock.unlock()
      } else {
        let sampler = PointerSampler(session: s, probes: probes, hz: plan.pointerHz)
        lock.lock(); pointerSampler = sampler; lock.unlock()
        sampler.start()
      }
    }
    armLimits()
    var replyObj: [String: Any] = ["ok": true, "state": s.state.rawValue, "cursor": plan.cursorMode.rawValue]
    if plan.pointerSource == .virtual { replyObj["pointer"] = "virtual" }
    if let fb = cursor.fallback { replyObj["cursorFallback"] = fb }
    reply(id, replyObj)
  }

  /// A virtual-pointer recording never falls back to the embedded (real) cursor: without the target rect it is refused.
  static func refuseVirtualFallback(_ plan: SourcePlan, _ fallback: String?) throws {
    guard plan.pointerSource == .virtual, fallback != nil else { return }
    throw HelperError(code: "pointerUnavailable", msg: "the target rect cannot be read; a virtual pointer needs it")
  }

  /// Decides the effective cursor mode. Falls back to `.embedded` (`showsCursor = true`) when the pointer or the target
  /// rect cannot be read once. Never throws: a recording must not fail because of the pointer.
  static func resolveCursor(_ plan: inout SourcePlan, source: HelperSource, factory: PointerProbeFactory)
    -> (probes: PointerProbes?, space: PointerSpace?, fallback: String?) {
    guard plan.wantsPointerTrack else { return (nil, nil, nil) }
    func fallback() -> (probes: PointerProbes?, space: PointerSpace?, fallback: String?) {
      plan.cursorMode = .embedded
      plan.showsCursor = true
      return (nil, nil, "pointerUnavailable")
    }
    guard let probes = factory(plan, source) else { return fallback() }
    // Virtual: the real pointer is never read, not even once; only the target rect matters.
    if plan.pointerSource != .virtual {
      guard let reading = probes.pointer.read(), reading.x.isFinite, reading.y.isFinite else { return fallback() }
    }
    guard let rect = probes.geometry.rect(), rect.width > 0, rect.height > 0,
          rect.width.isFinite, rect.height.isFinite else { return fallback() }
    let kind = source == .synthetic ? "synthetic" : (plan.targetKind?.rawValue ?? "display")
    let space = PointerSpace(kind: kind, widthPt: Double(rect.width), heightPt: Double(rect.height))
    return (probes, space, nil)
  }

  /// Parses and validates the part of the spec that names the source. Touches no capture API.
  static func parsePlan(_ spec: [String: Any], source: HelperSource, video: Bool, system: Bool, mic: Bool) throws -> SourcePlan {
    func bad(_ m: String) -> HelperError { HelperError(code: "badRequest", msg: m) }
    let fps = min(60, max(1, spec["fps"] as? Int ?? 30))
    var scale = (spec["pixelScale"] as? NSNumber)?.doubleValue ?? 1.0
    guard scale.isFinite, scale > 0 else { throw bad("pixelScale must be a positive number") }
    scale = min(4, max(0.25, scale))
    let scaleGiven = spec["pixelScale"] != nil
    var cursorMode: CursorMode = .embedded
    if let rawCursor = spec["cursor"] {
      guard let s = rawCursor as? String, let mode = CursorMode(rawValue: s) else {
        throw bad("cursor must be embedded, separate, or both")
      }
      guard spec["showsCursor"] == nil else { throw bad("cursor and showsCursor cannot both be set") }
      cursorMode = mode
    }
    let showsCursor = cursorMode == .separate ? false : (spec["showsCursor"] as? Bool ?? true)
    if cursorMode != .embedded, !video { throw bad("cursor \(cursorMode.rawValue) requires video") }
    var pointerHz = 120
    if let rawHz = spec["pointerHz"] as? NSNumber { pointerHz = min(125, max(30, rawHz.intValue)) }
    var excludedWindowIDs: [UInt32] = []
    if let rawEx = spec["excludedWindowIds"] {
      guard let arr = rawEx as? [Int] else { throw bad("excludedWindowIds must be an array of integers") }
      for wid in arr {
        guard wid >= 0, wid <= Int(UInt32.max) else { throw bad("excludedWindowIds entries must be unsigned 32-bit integers") }
        excludedWindowIDs.append(UInt32(wid))
      }
    }
    var annotationMode: String? = nil
    if let rawMode = spec["annotationMode"] {
      guard let s = rawMode as? String, ["exclude", "burn-in", "sidecar"].contains(s) else {
        throw bad("annotationMode must be exclude, burn-in, or sidecar")
      }
      annotationMode = s
    }
    var pointerSource: PointerSourceKind = .sampled
    if let rawPointer = spec["pointer"] {
      guard let s = rawPointer as? String, let p = PointerSourceKind(rawValue: s) else {
        throw bad("pointer must be sampled or virtual")
      }
      pointerSource = p
    }
    // Virtual locations replace the real cursor, so only a clean video (cursor `separate`) can take them.
    if pointerSource == .virtual, cursorMode != .separate { throw bad("pointer virtual needs cursor separate") }
    // A recording kept for editing (separate cursor) is zoomed later, so it defaults to the screen's own pixels (0).
    if !scaleGiven && cursorMode == .separate { scale = 0 }
    var plan = SourcePlan(targetKind: nil, targetId: nil, video: video, systemAudio: system, mic: mic, fps: fps, pixelScale: scale,
                          showsCursor: showsCursor, cursorMode: cursorMode, pointerHz: pointerHz,
                          excludedWindowIDs: excludedWindowIDs, annotationMode: annotationMode, pointerSource: pointerSource)
    guard source != .synthetic, plan.needsScreenRecording else { return plan }   // microphone-only needs no target
    guard let t = spec["target"] as? [String: Any], let k = t["kind"] as? String, let kind = SourcePlan.TargetKind(rawValue: k) else {
      throw bad("spec needs target {kind: display|window, id}")
    }
    guard let n = t["id"] as? Int, n >= 0, n <= Int(UInt32.max) else { throw bad("target.id must be an unsigned 32-bit integer") }
    guard (source == .screen && kind == .display) || (source == .window && kind == .window) else {
      throw bad("target.kind \(k) does not match --source \(source.rawValue)")
    }
    plan.targetKind = kind; plan.targetId = UInt32(n)
    return plan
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
    let stopper = stopSource; stopSource = nil; let lt = limitTimer; limitTimer = nil
    let sampler = pointerSampler; pointerSampler = nil
    lock.unlock()
    lt?.cancel()
    stopper?()
    sampler?.stop()
    let r = s.stop(reason: reason)
    var o: [String: Any] = ["ok": true]
    if r.state == .done, let rec = r.recURL {
      o["state"] = "done"; o["reason"] = reason; o["dir"] = rec.path
      o["durationMs"] = Int(((r.manifest?.durationSec ?? 0) * 1000).rounded())
    } else {
      o["state"] = "failed"; o["reason"] = reason == "sourceEnded" ? "sourceEnded" : "writerFailed"; o["dir"] = s.partialURL.path; o["durationMs"] = 0
    }
    lock.lock(); outcome = o; lock.unlock()
    var ev = o; ev["event"] = "state"; ev.removeValue(forKey: "ok"); ev["seq"] = s.eventSeq + 1
    emit(ev)
    return o
  }

  /// stdin closed, SIGTERM: nothing keeps recording without its host. Never starts anything.
  func shutdown(reason: String) { _ = finalize(reason: reason, requireStarted: false) }
}
