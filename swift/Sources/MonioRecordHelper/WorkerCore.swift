// WorkerCore (R3–R5): reusable multi-job media worker sharing SourcePool, non-blocking stdin dispatcher,
// per-job RecordSession isolation, and clean partial/rec lifecycle across concurrent recordings.
import Foundation
import MonioRecorder
import MonioRecordManifest

final class WorkerRecordJob: @unchecked Sendable {
  let recordingId: String
  private let launchDir: String?
  private let probe: PermissionProbe
  private let pool: SourcePool
  private let pointerFactory: PointerProbeFactory
  private let emit: @Sendable ([String: Any]) -> Void
  private let lock = NSLock()
  private let finLock = NSLock()
  private var session: RecordSession?
  private var pointerSampler: PointerSampler?
  private var virtualPointer: VirtualPointer?
  private var stopSource: (@Sendable () -> Void)?
  private var limitTimer: DispatchSourceTimer?
  private var outcome: [String: Any]?
  private var maxDurationNs: UInt64 = 0, maxBytes: UInt64 = 0
  private var startedNs: UInt64 = 0, pausedTotalNs: UInt64 = 0, pausedAtNs: UInt64?
  private var lastEmittedSeq: UInt64 = 0

  init(
    recordingId: String,
    launchDir: String?,
    probe: PermissionProbe,
    pool: SourcePool,
    pointerFactory: @escaping PointerProbeFactory = defaultPointerProbeFactory,
    emit: @escaping @Sendable ([String: Any]) -> Void
  ) {
    self.recordingId = recordingId
    self.launchDir = launchDir
    self.probe = probe
    self.pool = pool
    self.pointerFactory = pointerFactory
    self.emit = emit
  }

  var stateName: String {
    lock.lock(); defer { lock.unlock() }
    if let o = outcome, let s = o["state"] as? String { return s }
    return session?.state.rawValue ?? "idle"
  }

  func begin(spec: [String: Any], source: HelperSource) throws -> [String: Any] {
    guard let dir = spec["dir"] as? String else {
      throw HelperError(code: "badRequest", msg: "spec needs dir")
    }
    let video = spec["video"] as? Bool ?? true
    let system = spec["systemAudio"] as? Bool ?? false
    let mic = spec["mic"] as? Bool ?? false
    guard video || system || mic else {
      throw HelperError(code: "badRequest", msg: "nothing to record")
    }
    var plan = try RecordHelperCore.parsePlan(spec, source: source, video: video, system: system, mic: mic)
    if source != .synthetic { try PermissionGate.check(plan, probe: probe) }
    let dirURL = try PathCheck.validate(dir: dir, launchDir: launchDir, id: recordingId)
    let cursor = RecordHelperCore.resolveCursor(&plan, source: source, factory: pointerFactory)
    try RecordHelperCore.refuseVirtualFallback(plan, cursor.fallback)
    let synthetic = source == .synthetic
    var pointerOptions: PointerTrackOptions? = nil
    if plan.wantsPointerTrack, let space = cursor.space {
      pointerOptions = PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, includeKeys: false,
                                           space: space, sampleHz: Double(plan.pointerHz))
    }
    let opts = RecordOptions(
      video: video,
      fps: synthetic ? SyntheticSource.fps : plan.fps,
      systemAudioSampleRate: system ? (synthetic ? SyntheticSource.rate : SampleIngest.audioRate) : nil,
      micSampleRate: mic ? (synthetic ? SyntheticSource.rate : SampleIngest.audioRate) : nil,
      pointerTrack: pointerOptions,
      cursorInVideo: plan.wantsPointerTrack ? plan.showsCursor : nil
    )
    let s = RecordSession(directory: dirURL, recordingId: recordingId, options: opts)
    let rid = recordingId
    s.onEvent = { [weak self] e in
      guard let self, e.state != .done, e.state != .failed else { return }
      self.lock.lock()
      let seq = UInt64(e.seq)
      if seq > self.lastEmittedSeq { self.lastEmittedSeq = seq }
      self.lock.unlock()
      self.emit([
        "event": "state",
        "recordingId": rid,
        "state": e.state.rawValue,
        "seq": e.seq,
        "reason": e.reason ?? NSNull(),
      ])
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
      let ingest = SampleIngest(session: s, video: video, systemAudio: system, mic: mic, onEnded: { [weak self] reason in
        let r = reason == "queueOverflow" ? "writerFailed" : "sourceEnded"
        DispatchQueue.global().async { _ = self?.finalize(reason: r, requireStarted: false) }
      })
      let key = SourceKey(sourceKind: source.rawValue, plan: plan)
      do {
        let lease = try pool.acquire(key: key, plan: plan, sink: ingest)
        lock.lock(); stopSource = { lease.stop() }; lock.unlock()
      } catch {
        _ = finalize(reason: "sourceFailed", requireStarted: false)
        if let e = error as? HelperError { throw e }
        throw HelperError(code: "sourceFailed", msg: "\(error)")
      }
    }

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
    var res: [String: Any] = ["ok": true, "recordingId": recordingId, "state": s.state.rawValue, "cursor": plan.cursorMode.rawValue]
    if plan.pointerSource == .virtual { res["pointer"] = "virtual" }
    if let fb = cursor.fallback { res["cursorFallback"] = fb }
    return res
  }

  /// `pointer` command (virtual-pointer recordings only).
  func pointer(_ obj: [String: Any]) throws -> [String: Any] {
    lock.lock(); let vp = virtualPointer; lock.unlock()
    var r = try VirtualPointer.handle(vp, obj)
    r["recordingId"] = recordingId
    return r
  }

  func pause() throws -> [String: Any] {
    lock.lock(); let s = session; lock.unlock()
    guard let s, s.state == .recording else {
      throw HelperError(code: "wrongState", msg: "not recording (\(stateName))")
    }
    s.pause()
    lock.lock(); pausedAtNs = hostNowNs(); lock.unlock()
    return ["ok": true, "recordingId": recordingId, "state": s.state.rawValue]
  }

  func resume() throws -> [String: Any] {
    lock.lock(); let s = session; lock.unlock()
    guard let s, s.state == .paused else {
      throw HelperError(code: "wrongState", msg: "not paused (\(stateName))")
    }
    s.resume()
    lock.lock(); if let p = pausedAtNs { pausedTotalNs += hostNowNs() - p; pausedAtNs = nil }; lock.unlock()
    return ["ok": true, "recordingId": recordingId, "state": s.state.rawValue]
  }

  private func armLimits() {
    lock.lock(); defer { lock.unlock() }
    guard maxDurationNs > 0 || maxBytes > 0 else { return }
    let t = DispatchSource.makeTimerSource(queue: .global())
    t.schedule(deadline: .now() + .milliseconds(100), repeating: .milliseconds(100))
    t.setEventHandler { [weak self] in self?.checkLimits() }
    limitTimer = t; t.resume()
  }

  private func checkLimits() {
    lock.lock()
    let now = hostNowNs()
    let active = now &- startedNs &- pausedTotalNs &- (pausedAtNs.map { now &- $0 } ?? 0)
    let overTime = maxDurationNs > 0 && active >= maxDurationNs
    let dir = session?.partialURL
    let mb = maxBytes
    lock.unlock()
    if overTime { _ = finalize(reason: "maxDuration", requireStarted: false); return }
    if mb > 0, let dir, RecordHelperCore.size(of: dir) >= mb {
      _ = finalize(reason: "maxBytes", requireStarted: false)
    }
  }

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
    var o: [String: Any] = ["ok": true, "recordingId": recordingId]
    if r.state == .done, let rec = r.recURL {
      o["state"] = "done"; o["reason"] = reason; o["dir"] = rec.path
      o["durationMs"] = Int(((r.manifest?.durationSec ?? 0) * 1000).rounded())
    } else {
      o["state"] = "failed"
      o["reason"] = reason == "sourceEnded" ? "sourceEnded" : "writerFailed"
      o["dir"] = s.partialURL.path
      o["durationMs"] = 0
    }
    lock.lock()
    outcome = o
    let seq = max(UInt64(s.eventSeq + 1), lastEmittedSeq + 1)
    lastEmittedSeq = seq
    lock.unlock()
    var ev = o
    ev["event"] = "state"
    ev.removeValue(forKey: "ok")
    ev["seq"] = seq
    emit(ev)
    return o
  }
}

final class RecordWorkerCore: @unchecked Sendable {
  let defaultSource: HelperSource
  let launchDir: String?
  let maxConcurrent: Int
  private let probe: PermissionProbe
  let pool: SourcePool
  private let pointerFactory: PointerProbeFactory
  private let send: @Sendable (Data) -> Void
  private let jobsLock = NSLock()
  private var jobs: [String: WorkerRecordJob] = [:]
  private let dispatchQueue = DispatchQueue(label: "monio.recordhelper.v2.dispatch", attributes: .concurrent)

  init(
    defaultSource: HelperSource,
    launchDir: String?,
    maxConcurrent: Int = 2,
    probe: PermissionProbe = SystemPermissionProbe(),
    factory: @escaping SourceFactory = defaultSourceFactory,
    pointerFactory: @escaping PointerProbeFactory = defaultPointerProbeFactory,
    send: @escaping @Sendable (Data) -> Void
  ) {
    self.defaultSource = defaultSource
    self.launchDir = launchDir
    self.maxConcurrent = max(1, maxConcurrent)
    self.probe = probe
    self.pool = SourcePool(factory: factory)
    self.pointerFactory = pointerFactory
    self.send = send
  }

  func emit(_ o: [String: Any]) {
    guard var d = try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys, .withoutEscapingSlashes]) else {
      return
    }
    d.append(0x0A)
    send(d)
  }

  private func reply(_ id: Any, _ extra: [String: Any]) {
    var o = extra; o["id"] = id; emit(o)
  }

  private func fail(_ id: Any, _ code: String, _ msg: String) {
    emit(["id": id, "error": code, "msg": msg])
  }

  func lineTooLong() {
    emit(["id": NSNull(), "error": "lineTooLong", "msg": "command line exceeds the limit and was dropped"])
  }

  /// Parses & returns control immediately from the reader thread; async work runs off-thread.
  func handle(line: Data) {
    guard let obj = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] else {
      emit(["id": NSNull(), "error": "badRequest", "msg": "not a JSON object"])
      return
    }
    let id: Any = obj["id"] ?? NSNull()
    guard let cmd = obj["cmd"] as? String else {
      fail(id, "badRequest", "missing cmd")
      return
    }
    switch cmd {
    case "hello":
      reply(id, [
        "version": 2,
        "capabilities": ["record.worker.v2", "source.pool.v1"],
        "maxConcurrent": maxConcurrent,
        "sources": ["synthetic", "screen", "window", "audioOnly"],
      ])
    case "pool.stats":
      reply(id, ["ok": true, "activeSources": pool.activeSourceCount])
    case "start", "pause", "resume", "stop", "state", "pointer":
      dispatchQueue.async { [self] in
        executeJobCommand(id: id, cmd: cmd, obj: obj)
      }
    default:
      fail(id, "unknownCommand", "unknown command")
    }
  }

  private func executeJobCommand(id: Any, cmd: String, obj: [String: Any]) {
    do {
      switch cmd {
      case "start":
        guard let spec = obj["spec"] as? [String: Any] else {
          throw HelperError(code: "badRequest", msg: "missing spec")
        }
        guard let rid = (obj["recordingId"] as? String) ?? (spec["recordingId"] as? String), !rid.isEmpty else {
          throw HelperError(code: "badRequest", msg: "spec needs recordingId")
        }
        let jobSource: HelperSource
        if let rawSrc = spec["source"] as? String {
          guard let parsed = HelperSource(rawValue: rawSrc) else {
            throw HelperError(code: "badRequest", msg: "unknown source \(rawSrc)")
          }
          jobSource = parsed
        } else {
          jobSource = defaultSource
        }

        let job = WorkerRecordJob(
          recordingId: rid,
          launchDir: launchDir,
          probe: probe,
          pool: pool,
          pointerFactory: pointerFactory,
          emit: { [weak self] ev in self?.emit(ev) }
        )
        jobsLock.lock()
        if jobs[rid] != nil {
          jobsLock.unlock()
          throw HelperError(code: "wrongState", msg: "duplicate recordingId \(rid)")
        }
        let liveCount = jobs.values.filter {
          let st = $0.stateName
          return st != "done" && st != "failed"
        }.count
        if liveCount >= maxConcurrent {
          jobsLock.unlock()
          throw HelperError(code: "wrongState", msg: "worker maxConcurrent (\(maxConcurrent)) reached")
        }
        jobs[rid] = job
        jobsLock.unlock()

        do {
          let res = try job.begin(spec: spec, source: jobSource)
          reply(id, res)
        } catch {
          jobsLock.lock(); jobs.removeValue(forKey: rid); jobsLock.unlock()
          throw error
        }

      case "pause", "resume", "stop", "state", "pointer":
        guard let rid = obj["recordingId"] as? String, !rid.isEmpty else {
          throw HelperError(code: "badRequest", msg: "missing recordingId")
        }
        jobsLock.lock(); let job = jobs[rid]; jobsLock.unlock()
        guard let job else {
          throw HelperError(code: "wrongState", msg: "unknown recordingId \(rid)")
        }
        switch cmd {
        case "pause": reply(id, try job.pause())
        case "pointer": reply(id, try job.pointer(obj))
        case "resume": reply(id, try job.resume())
        case "stop":
          reply(id, job.finalize(reason: "requested", requireStarted: true) ?? ["ok": false])
        case "state":
          reply(id, ["ok": true, "recordingId": rid, "state": job.stateName])
        default:
          break
        }
      default:
        throw HelperError(code: "unknownCommand", msg: "unknown command")
      }
    } catch let e as HelperError {
      fail(id, e.code, e.msg)
    } catch {
      fail(id, "sourceFailed", "\(error)")
    }
  }

  func shutdown(reason: String) {
    jobsLock.lock()
    let all = Array(jobs.values)
    jobsLock.unlock()
    let grp = DispatchGroup()
    for job in all {
      grp.enter()
      dispatchQueue.async {
        _ = job.finalize(reason: reason, requireStarted: false)
        grp.leave()
      }
    }
    _ = grp.wait(timeout: .now() + 10)
  }
}
