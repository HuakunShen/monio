// Test doubles for the host seams: a fake host process, a call-counting client that behaves like a record-capable host,
// and helpers. Nothing here starts a process, opens a socket or shows a window.

import Foundation
import MonioHostClient
import MonioHostHandle
import MonioRecordManifest
import XCTest

@testable import MonioStudio

func makeTempDir(_ name: String = "j2") -> URL {
  let base = URL(fileURLWithPath: "/Users/hk/.xross-tmp", isDirectory: true)
  let dir = base.appendingPathComponent("\(name)-\(UUID().uuidString.prefix(8))", isDirectory: true)
  try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  return dir
}

func makeExecutable(in dir: URL, name: String) -> URL {
  let url = dir.appendingPathComponent(name)
  try? "#!/bin/sh\nexit 0\n".write(to: url, atomically: true, encoding: .utf8)
  try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
  return url
}

/// A host whose replies a test scripts. Every call is recorded; `failures` makes a method throw a typed host error.
final class CountingClient: StudioHostClient, @unchecked Sendable {
  var hostId = "hostA"
  var hostVersion = "0.2"
  private let lock = NSLock()
  private var log: [String] = []
  private var params: [(String, [String: Any])] = []
  private(set) var closed = false
  var failures: [String: MonioHostError] = [:]
  var describeGroups: [[String: Any]] = [
    ["id": "core", "state": "available"],
    ["id": "screen", "state": "available", "simulated": true],
    ["id": "record", "state": "available", "simulated": true, "provider": "synthetic"],
    ["id": "trajectory", "state": "notCompiledIn"],
    ["id": "input-hook", "state": "backendUnavailable", "reason": "policyMissing", "detail": "no policy"],
  ]
  var deniedReasons: [String: String] = [:]
  var recordState = "idle"
  var recordReason: String?
  var recDir = ""
  var recordingId = "rec1"
  var trajId = "a1b2c3d4e5f60708"
  var trajState = "idle"
  var trajReason: String?
  var trajTurns = 0
  var trajBytes = 0
  var trajDroppedTurns = 0
  var trajRefusedAtLimit = 0
  var trajScreenshotsDroppedFrom: Int?
  var trajFull = false
  var trajMaxTurns = 500
  var trajMaxBytes = 200 * 1024 * 1024
  var trajExportDir = "/tmp/traj"
  var trajRetainNone = false
  var trajRecoverable: [[String: Any]] = []
  var trajOptions: [String: Any] = ["screenshots": "after", "typedText": "lengthOnly", "tree": "inline"]

  var calls: [String] { lock.lock(); defer { lock.unlock() }; return log }
  func paramsOf(_ method: String) -> [String: Any]? { lock.lock(); defer { lock.unlock() }; return params.last { $0.0 == method }?.1 }
  func count(_ method: String) -> Int { calls.filter { $0 == method }.count }

  func call(_ method: String, _ p: [String: Any]) throws -> Any {
    lock.lock()
    log.append(method)
    params.append((method, p))
    lock.unlock()
    if let failure = failures[method] { throw failure }
    switch method {
    case "host.describe":
      return ["protocol": ["major": 0, "minor": 2], "build": ["version": "0.3.0"], "groups": describeGroups] as [String: Any]
    case "session.open":
      let requested = p["request"] as? [String] ?? []
      let granted = requested.filter { deniedReasons[$0] == nil }
      return ["session": "hostA.s1", "granted": granted, "denied": requested.filter { deniedReasons[$0] != nil }, "deniedReasons": deniedReasons] as [String: Any]
    case "targets.list":
      return ["targets": [["target": "hostA.t1", "kind": "window", "app": "Notes", "title": "Draft"],
                          ["target": "hostA.t2", "kind": "window", "app": "Safari"]]] as [String: Any]
    case "targets.pick": return [:] as [String: Any]
    case "record.start":
      recordState = "recording"
      return stateReply()
    case "record.pause": recordState = "paused"; return stateReply()
    case "record.resume": recordState = "recording"; return stateReply()
    case "record.stop": recordState = "done"; return stateReply()
    case "record.state": return stateReply()
    case "record.release":
      return ["recordingId": recordingId, "dir": recDir, "manifest": recDir + "/manifest.json", "released": true] as [String: Any]
    case "trajectory.start":
      trajState = "active"
      trajReason = nil
      if let opts = p["options"] as? [String: Any] { trajOptions = opts }
      if let mt = (p["maxTurns"] as? NSNumber)?.intValue { trajMaxTurns = mt }
      if let mb = (p["maxBytes"] as? NSNumber)?.intValue { trajMaxBytes = mb }
      return trajStateReply()
    case "trajectory.state":
      return [
        "trajectory": trajState == "idle" ? NSNull() : trajStateReply(),
        "recoverable": trajRecoverable,
        "adoptPartial": "notSupported",
      ] as [String: Any]
    case "trajectory.stop":
      trajState = "stopped"
      trajReason = "requested"
      var out = trajStateReply()
      if trajRetainNone {
        out["deleted"] = true
        trajState = "idle"
      }
      return out
    case "trajectory.export":
      let dir = "\(trajExportDir)/\(trajId).traj"
      trajState = "idle"
      trajReason = "exported"
      return [
        "trajId": trajId, "dir": dir, "manifest": "\(dir)/trajectory.json",
        "exported": true, "turns": trajTurns, "bytes": trajBytes,
      ] as [String: Any]
    case "trajectory.discard":
      trajState = "idle"
      trajReason = nil
      return ["trajId": trajId, "discarded": true] as [String: Any]
    default: return [:] as [String: Any]
    }
  }

  private func trajStateReply() -> [String: Any] {
    var out: [String: Any] = [
      "trajId": trajId,
      "state": trajState,
      "turns": trajTurns,
      "bytes": trajBytes,
      "droppedTurns": trajDroppedTurns,
      "refusedAtLimit": trajRefusedAtLimit,
      "full": trajFull,
      "limits": ["maxTurns": trajMaxTurns, "maxBytes": trajMaxBytes],
      "options": trajOptions,
    ]
    if let trajReason { out["reason"] = trajReason }
    if let trajScreenshotsDroppedFrom { out["screenshotsDroppedFrom"] = trajScreenshotsDroppedFrom }
    return out
  }

  private func stateReply() -> [String: Any] {
    var out: [String: Any] = ["recordingId": recordingId, "state": recordState, "simulated": true, "eventSeq": 1,
      "limits": ["maxDurationS": 600, "maxBytes": 1_000_000, "minFreeBytes": 100_000]]
    if let recordReason { out["reason"] = recordReason }
    return out
  }

  func close() { closed = true }
}

func hostError(_ code: String, _ reason: String?) -> MonioHostError {
  MonioHostError(code: code, stage: "test", message: "x", retryable: false, reason: reason)
}

final class FakeStudioHost: StudioHost, @unchecked Sendable {
  private let lock = NSLock()
  private(set) var generation: UInt64 = 1
  var pid: Int32 = 4242
  private(set) var isRunning = true
  private(set) var stopCount = 0
  private var handlers: [@Sendable (HostEvent) -> Void] = []
  let clientFactory: () -> CountingClient
  private(set) var clients: [CountingClient] = []

  init(clientFactory: @escaping () -> CountingClient = { CountingClient() }) { self.clientFactory = clientFactory }

  func connect(label: String) throws -> StudioHostClient {
    let c = clientFactory()
    lock.lock(); clients.append(c); lock.unlock()
    return c
  }
  func restart() throws -> UInt64 {
    lock.lock(); generation += 1; let g = generation; let hs = handlers; lock.unlock()
    for h in hs { h(.restarted(generation: g)) }
    return g
  }
  func stop() throws { lock.lock(); isRunning = false; stopCount += 1; lock.unlock() }
  func onEvent(_ handler: @escaping @Sendable (HostEvent) -> Void) { lock.lock(); handlers.append(handler); lock.unlock() }
  func fire(_ event: HostEvent) { lock.lock(); let hs = handlers; lock.unlock(); for h in hs { h(event) } }
}

final class FakeStudioHostFactory: StudioHostFactory, @unchecked Sendable {
  var host = FakeStudioHost()
  var error: Error?
  private(set) var startedArguments: [[String]] = []
  private(set) var startedBinaries: [URL] = []
  func start(binary: URL, runtimeDir: URL, arguments: [String]) throws -> StudioHost {
    if let error { throw error }
    startedArguments.append(arguments)
    startedBinaries.append(binary)
    return host
  }
}

@MainActor
struct HostRig {
  let root: URL
  let factory: FakeStudioHostFactory
  let model: HostStatusModel

  init(synthetic: Bool = true, withBinary: Bool = true, helper: Bool = false) {
    root = makeTempDir()
    factory = FakeStudioHostFactory()
    var env: [String: String] = [:]
    if withBinary { env["MONIO_HOST_BIN"] = makeExecutable(in: root, name: "monio-host").path }
    if helper { env["MONIO_RECORD_HELPER"] = makeExecutable(in: root, name: "monio-record-helper").path }
    model = HostStatusModel(
      runtimeDir: "", synthetic: synthetic, paths: StudioPaths(root: root.appendingPathComponent("Studio")),
      factory: factory, environment: env, bundleURL: root.appendingPathComponent("NoApp.app"))
  }

  var client: CountingClient { factory.host.clients.last! }

  func cleanup() { try? FileManager.default.removeItem(at: root) }
}

/// Writes a complete manifest for a recording folder and returns the folder. When `pointer` is given, the manifest
/// lists a pointer track and the sidecar is written beside it.
func writeRecording(in dir: URL, id: String = "rec1", duration: Double = 10, complete: Bool = true,
                    pointer: PointerTrackSidecar? = nil, cursorInVideo: Bool? = nil) -> URL {
  let rec = dir.appendingPathComponent("\(id).rec", isDirectory: true)
  try? FileManager.default.createDirectory(at: rec, withIntermediateDirectories: true)
  var tracks = [ManifestTrack(id: "v0", kind: .video, file: "video.mp4", width: 320, height: 180, framesWritten: 300),
                ManifestTrack(id: "m0", kind: .audio, file: "mic.m4a", sampleRate: 48000)]
  tracks[0].cursorInVideo = cursorInVideo
  if pointer != nil { tracks.append(ManifestTrack(id: "p0", kind: .pointer, file: "pointer.json")) }
  let manifest = RecordManifest(
    recordingId: id, complete: complete, state: complete ? .done : .failed, reason: "requested", durationSec: duration,
    pausedSec: 1.5, tracks: tracks)
  try? ManifestCodec.encode(manifest).write(to: rec.appendingPathComponent("manifest.json"))
  if let pointer {
    try? PointerTrackCodec.encode(pointer).write(to: rec.appendingPathComponent("pointer.json"))
  }
  return rec
}
