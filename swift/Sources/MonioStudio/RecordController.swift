// The Record page's model. It talks to the host's `record.*` RPCs through a StudioHostClient and nothing else.
//
// Nothing here runs by itself: `onAppear()` makes no call, and `record.start` is reached only from `start()`, which
// only the Start button calls. After a stop the recording is released (`record.release`) and its manifest summarised.

import Foundation
import MonioHostClient
import MonioRecordManifest

enum RecordPhase: Equatable {
  case idle, starting, recording, paused, stopping, finished, failed

  var isLive: Bool { self == .starting || self == .recording || self == .paused || self == .stopping }
}

struct RecordTarget: Equatable, Identifiable {
  var id: String
  var app: String
  var title: String?
  var label: String { title.map { "\(app): \($0)" } ?? app }
}

struct RecordLimitsInfo: Equatable {
  var maxDurationS: Int?
  var maxBytes: Int?
  var minFreeBytes: Int?
}

/// What a pointer sidecar says about a finished take: how many samples it holds, how many of them are inside the
/// captured target, and how many clicks were recorded.
struct RecordedPointerSummary: Equatable {
  var samples: Int
  var visibleSamples: Int
  var clicks: Int

  /// The line shown under the recording's tracks.
  var line: String { "pointer track: \(countsText)" }
  /// The counts without the "pointer track:" prefix, for the label/value row.
  var countsText: String { "\(samples) samples, \(clicks) clicks" }

  /// Why automatic zooms cannot be generated from this track; nil when there is at least one click and one visible sample.
  /// A take recorded on another display has no visible samples, so it says so instead of leaving the user guessing.
  var zoomNote: String? {
    let noVisible = visibleSamples == 0
    let noClicks = clicks == 0
    switch (noClicks, noVisible) {
    case (true, true):
      return "Zooms cannot be generated: no clicks were recorded and the pointer was never inside the captured window (it may have been on another display)."
    case (true, false):
      return "Zooms cannot be generated: no clicks were recorded."
    case (false, true):
      return "Zooms cannot be generated: the pointer was never inside the captured window (it may have been on another display)."
    case (false, false):
      return nil
    }
  }
}

/// What a finished recording looks like to the user: where it is and what its manifest says.
struct RecordedSummary: Equatable {
  var path: String
  var recordingId: String
  var complete: Bool
  var state: String
  var reason: String?
  var durationSec: Double
  var pausedSec: Double
  var trackLines: [String]
  /// Set when the manifest could not be read: the path is still real, the summary is not.
  var note: String?
  /// Present when the manifest lists a pointer track and its sidecar could be read.
  var pointer: RecordedPointerSummary?
  /// Set when the manifest lists a pointer track whose sidecar could not be read.
  var pointerNote: String?

  static func load(recFolder: URL, fallbackId: String = "") -> RecordedSummary {
    let manifestURL = recFolder.appendingPathComponent("manifest.json")
    do {
      let manifest = try ManifestCodec.decode(Data(contentsOf: manifestURL))
      let tracks = manifest.tracks.map { track -> String in
        var line = "\(track.kind.rawValue): \(track.file)"
        if let w = track.width, let h = track.height { line += " \(w)x\(h)" }
        if let frames = track.framesWritten { line += ", \(frames) frames" }
        if let rate = track.sampleRate { line += ", \(rate) Hz" }
        return line
      }
      var pointer: RecordedPointerSummary?
      var pointerNote: String?
      if let track = manifest.tracks.first(where: { $0.kind == .pointer }) {
        let sidecarURL = recFolder.appendingPathComponent(track.file)
        do {
          let sidecar = try PointerTrackCodec.decode(Data(contentsOf: sidecarURL))
          pointer = RecordedPointerSummary(
            samples: sidecar.samples.count,
            visibleSamples: sidecar.samples.filter { $0.visible != false }.count,
            clicks: sidecar.clicks?.count ?? 0)
        } catch {
          pointerNote = "The pointer track could not be read: \(error)"
        }
      }
      return RecordedSummary(
        path: recFolder.path, recordingId: manifest.recordingId, complete: manifest.complete,
        state: manifest.state.rawValue, reason: manifest.reason, durationSec: manifest.durationSec,
        pausedSec: manifest.pausedSec, trackLines: tracks, note: nil, pointer: pointer, pointerNote: pointerNote)
    } catch {
      return RecordedSummary(
        path: recFolder.path, recordingId: fallbackId, complete: false, state: "unknown", reason: nil,
        durationSec: 0, pausedSec: 0, trackLines: [], note: "The manifest could not be read: \(error)",
        pointer: nil, pointerNote: nil)
    }
  }

  var durationText: String { RecordClock.format(durationSec) }
}

enum RecordClock {
  /// `m:ss` below an hour, `h:mm:ss` above.
  static func format(_ seconds: TimeInterval) -> String {
    let total = max(0, Int(seconds.rounded(.down)))
    let h = total / 3600, m = (total % 3600) / 60, s = total % 60
    return h > 0 ? String(format: "%d:%02d:%02d", h, m, s) : String(format: "%d:%02d", m, s)
  }
}

@MainActor
final class RecordController: ObservableObject {
  @Published private(set) var phase: RecordPhase = .idle
  @Published private(set) var refusal: RecordRefusal?
  @Published private(set) var targets: [RecordTarget] = []
  @Published var selectedTarget: String?
  @Published var includeSystemAudio = false
  @Published var includeMic = false
  /// On by default: the pointer is recorded separately so the cursor and auto zooms can be edited afterwards.
  @Published var editableCursor = true
  /// The user's wish for real capture. It only ever yields a real source through `sourcePlan`.
  @Published var wantsRealSource = false
  @Published private(set) var recordingId: String?
  @Published private(set) var limits: RecordLimitsInfo?
  @Published private(set) var hostState = "idle"
  @Published private(set) var simulated = true
  @Published private(set) var endNote: String?
  @Published private(set) var summary: RecordedSummary?
  @Published private(set) var droppedNote: String?
  @Published private(set) var elapsed: TimeInterval = 0

  /// Where the client comes from; the host model's connected client in the app, a fake in tests.
  var clientProvider: () -> StudioHostClient? = { nil }
  var now: () -> Date = { Date() }

  private var sessionClient: ObjectIdentifier?
  private var sessionCaps: Set<String> = []
  private var accumulated: TimeInterval = 0
  private var runningSince: Date?

  init() {}

  /// The page appeared. Deliberately empty: appearing must never call the host.
  func onAppear() {}

  var canStart: Bool { !phase.isLive }
  var canPause: Bool { phase == .recording }
  var canResume: Bool { phase == .paused }
  var canStop: Bool { phase == .recording || phase == .paused }
  var hasClient: Bool { clientProvider() != nil }

  /// The in-window indicator is on exactly while the host is recording or paused.
  var indicatorText: String? {
    switch phase {
    case .recording: "RECORDING"
    case .paused: "PAUSED"
    case .starting: "STARTING"
    case .stopping: "FINISHING"
    default: nil
    }
  }

  func sourcePlan(screenGranted: Bool) -> RecordSourcePlan {
    RecordSourcePlan.decide(userWantsReal: wantsRealSource, screenRecordingGranted: screenGranted, hostCanUseRealSource: false)
  }

  /// Plain-words explanation of why the live source toggle yields Simulated vs Real, distinguishing the
  /// process-wide `--synthetic` launch flag from the live user toggle.
  func sourceUnavailableReason(screenGranted: Bool, launchSynthetic: Bool) -> String? {
    if !screenGranted {
      return "Real ScreenCaptureKit window is unavailable because Screen Recording permission is not granted for this build."
    }
    if launchSynthetic {
      return "Studio was launched with --synthetic, so the host provides simulated sources regardless of the live toggle."
    }
    if wantsRealSource {
      return "This host build cannot select a real ScreenCaptureKit window from its command line yet."
    }
    return nil
  }

  /// Elapsed recording time at `date` (pauses excluded), without changing any state.
  func elapsed(at date: Date) -> TimeInterval {
    if let runningSince { return accumulated + date.timeIntervalSince(runningSince) }
    return accumulated
  }

  func tick() {
    if let runningSince { elapsed = accumulated + now().timeIntervalSince(runningSince) } else { elapsed = accumulated }
  }

  // MARK: rpc

  private func requireClient() throws -> StudioHostClient {
    guard let client = clientProvider() else {
      throw MonioHostError(code: "stopped", stage: "record", message: "no host connection", retryable: false, reason: "sessionStopped")
    }
    return client
  }

  private func rpc(_ client: StudioHostClient, _ method: String, _ params: [String: Any] = [:]) async throws -> [String: Any] {
    let reply = try await Task.detached { try client.call(method, params) }.value
    return reply as? [String: Any] ?? [:]
  }

  /// Opens (or reuses) one session holding what a recording needs. A capability the host denies becomes a refusal
  /// with the host's own reason (`indicatorMissing`, `storageUnavailable`, `notGranted`, ...).
  private func ensureSession(_ client: StudioHostClient) async throws {
    var wanted: Set<String> = ["metadata.list", "target.select", "screen.record"]
    if includeSystemAudio { wanted.insert("audio.system") }
    if includeMic { wanted.insert("audio.mic") }
    if sessionClient == ObjectIdentifier(client), wanted.isSubset(of: sessionCaps) { return }
    let reply = try await rpc(client, "session.open", [
      "purpose": "record", "request": wanted.sorted(), "hostId": client.hostId, "protocolVersion": monioProtocolVersion,
    ])
    let granted = Set(reply["granted"] as? [String] ?? [])
    let reasons = reply["deniedReasons"] as? [String: String] ?? [:]
    for capability in ["screen.record", "audio.system", "audio.mic"] where wanted.contains(capability) && !granted.contains(capability) {
      throw MonioHostError(
        code: "notAuthorized", stage: "session.open", message: "\(capability) denied", retryable: false,
        reason: reasons[capability] ?? "notGranted")
    }
    sessionClient = ObjectIdentifier(client)
    sessionCaps = granted
  }

  /// Lists the windows the host can record (explicit button).
  func refreshTargets() async {
    refusal = nil
    do {
      let client = try requireClient()
      try await ensureSession(client)
      let reply = try await rpc(client, "targets.list")
      let raw = reply["targets"] as? [[String: Any]] ?? []
      targets = raw.compactMap { entry in
        guard let id = entry["target"] as? String else { return nil }
        return RecordTarget(id: id, app: entry["app"] as? String ?? "?", title: entry["title"] as? String)
      }
      if selectedTarget == nil || !targets.contains(where: { $0.id == selectedTarget }) { selectedTarget = targets.first?.id }
    } catch {
      refusal = RefusalText.refusal(from: error)
    }
  }

  // MARK: user actions

  /// The only caller of `record.start`. Only the Start button calls it.
  func start() async {
    guard canStart else { return }
    refusal = nil
    endNote = nil
    summary = nil
    droppedNote = nil
    phase = .starting
    do {
      let client = try requireClient()
      try await ensureSession(client)
      if targets.isEmpty { await refreshTargetsInsideStart(client) }
      guard let target = selectedTarget ?? targets.first?.id else {
        throw MonioHostError(code: "notFound", stage: "record.start", message: "no window", retryable: false, reason: "targetNotApproved")
      }
      selectedTarget = target
      _ = try await rpc(client, "targets.pick", ["target": target])
      let reply = try await rpc(client, "record.start", [
        "target": target, "video": true, "systemAudio": includeSystemAudio, "mic": includeMic,
        "cursor": editableCursor ? "separate" : "embedded",
      ])
      accumulated = 0
      runningSince = nil
      apply(state: reply)
    } catch {
      refusal = RefusalText.refusal(from: error)
      phase = .idle
    }
  }

  private func refreshTargetsInsideStart(_ client: StudioHostClient) async {
    if let reply = try? await rpc(client, "targets.list") {
      let raw = reply["targets"] as? [[String: Any]] ?? []
      targets = raw.compactMap { entry in
        guard let id = entry["target"] as? String else { return nil }
        return RecordTarget(id: id, app: entry["app"] as? String ?? "?", title: entry["title"] as? String)
      }
    }
  }

  func pause() async { await lifecycle("record.pause") }
  func resume() async { await lifecycle("record.resume") }

  private func lifecycle(_ method: String) async {
    guard let id = recordingId else { return }
    do {
      let reply = try await rpc(try requireClient(), method, ["recordingId": id])
      apply(state: reply)
    } catch {
      refusal = RefusalText.refusal(from: error)
    }
  }

  /// Stop, then release the finished recording and summarise its manifest.
  func stop() async {
    guard let id = recordingId, canStop else { return }
    phase = .stopping
    do {
      let client = try requireClient()
      let reply = try await rpc(client, "record.stop", ["recordingId": id])
      apply(state: reply)
      if hostState == "done" { await release(client: client, id: id) }
    } catch {
      refusal = RefusalText.refusal(from: error)
      phase = .idle
    }
  }

  /// Asks the host where things stand (called once a second by the page while a recording is live).
  func poll() async {
    guard let id = recordingId, phase.isLive else { return }
    do {
      let client = try requireClient()
      let reply = try await rpc(client, "record.state", ["recordingId": id])
      apply(state: reply)
      if hostState == "done", summary == nil { await release(client: client, id: id) }
    } catch {
      refusal = RefusalText.refusal(from: error)
    }
  }

  private func release(client: StudioHostClient, id: String) async {
    do {
      let reply = try await rpc(client, "record.release", ["recordingId": id])
      let dir = reply["dir"] as? String ?? ""
      summary = RecordedSummary.load(recFolder: URL(fileURLWithPath: dir), fallbackId: id)
      phase = .finished
      recordingId = nil
    } catch {
      refusal = RefusalText.refusal(from: error)
      phase = .finished
    }
  }

  // MARK: host state

  private func apply(state reply: [String: Any]) {
    if let id = reply["recordingId"] as? String { recordingId = id }
    hostState = reply["state"] as? String ?? hostState
    simulated = reply["simulated"] as? Bool ?? simulated
    if let l = reply["limits"] as? [String: Any] {
      limits = RecordLimitsInfo(
        maxDurationS: (l["maxDurationS"] as? NSNumber)?.intValue, maxBytes: (l["maxBytes"] as? NSNumber)?.intValue,
        minFreeBytes: (l["minFreeBytes"] as? NSNumber)?.intValue)
    }
    let reason = reply["reason"] as? String
    let at = now()
    switch hostState {
    case "starting":
      phase = .starting
    case "recording":
      if phase != .recording {
        runningSince = at
        phase = .recording
      }
    case "paused":
      if let runningSince { accumulated += at.timeIntervalSince(runningSince) }
      runningSince = nil
      phase = .paused
    case "finalizing":
      if let runningSince { accumulated += at.timeIntervalSince(runningSince) }
      runningSince = nil
      phase = .stopping
    case "done":
      if let runningSince { accumulated += at.timeIntervalSince(runningSince) }
      runningSince = nil
      endNote = RefusalText.endReason(reason)
      phase = .stopping  // becomes `.finished` once released
    case "failed":
      runningSince = nil
      endNote = RefusalText.endReason(reason) ?? "The recording failed."
      refusal = RecordRefusal(code: "internal", reason: reason, text: endNote ?? "The recording failed.")
      phase = .failed
    default:
      break
    }
    tick()
  }

  /// The owned host restarted or exited: the session, target list and recording id are void.
  func hostDropped() {
    let wasLive = phase.isLive
    sessionClient = nil
    sessionCaps = []
    targets = []
    selectedTarget = nil
    recordingId = nil
    runningSince = nil
    accumulated = 0
    elapsed = 0
    hostState = "idle"
    phase = .idle
    droppedNote = wasLive
      ? "The host restarted while a recording was live. The host finalizes or keeps a recoverable partial; check the recordings folder."
      : "The host restarted. List the windows again before recording."
  }
}
