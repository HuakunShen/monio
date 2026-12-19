// The Trajectory page's model. It talks to the host's `trajectory.*` RPCs through a StudioHostClient and nothing else.
//
// Nothing here runs by itself: `onAppear()` makes no call, and `trajectory.start` is reached only from `start()`, which
// only the Start button calls. Unexported trajectories belong to the session and are deleted by the host when the
// session or host stops unless explicitly exported (`trajectory.export`) or discarded (`trajectory.discard`).

import Foundation
import MonioHostClient

enum TrajectoryPhase: Equatable {
  case idle
  case recording
  case stopped

  var isLive: Bool { self == .recording }
}

struct TrajectoryLimitsInfo: Equatable {
  var maxTurns: Int
  var maxBytes: Int
}

struct TrajectoryOptionsInfo: Equatable {
  var screenshots: String
  var typedText: String
  var tree: String
}

struct RecoverableTrajectory: Equatable, Identifiable {
  var trajId: String
  var kind: String
  var complete: Bool

  var id: String { trajId }
}

@MainActor
final class TrajectoryController: ObservableObject {
  @Published var includeScreenshots = true
  @Published var includeTrees = true
  @Published var maxTurns: Int?
  @Published var maxBytes: Int?

  @Published private(set) var phase: TrajectoryPhase = .idle
  @Published private(set) var isBusy = false
  @Published private(set) var trajectoryId: String?
  @Published private(set) var hostState = "idle"
  @Published private(set) var reason: String?
  @Published private(set) var turnCount = 0
  @Published private(set) var droppedTurns = 0
  @Published private(set) var refusedAtLimit = 0
  @Published private(set) var bytesUsed = 0
  @Published private(set) var limits: TrajectoryLimitsInfo?
  @Published private(set) var options: TrajectoryOptionsInfo?
  @Published private(set) var screenshotsDroppedFrom: Int?
  @Published private(set) var full = false
  @Published private(set) var exportedPath: String?
  @Published private(set) var exportedManifestPath: String?
  @Published private(set) var recoverablePartials: [RecoverableTrajectory] = []
  @Published private(set) var adoptPartialPolicy: String?
  @Published private(set) var refusal: RecordRefusal?
  @Published private(set) var droppedNote: String?
  @Published private(set) var statusNote: String?

  /// Where the client comes from; the host model's connected client in the app, a fake in tests.
  var clientProvider: () -> StudioHostClient? = { nil }

  private var sessionClient: ObjectIdentifier?
  private var sessionCaps: Set<String> = []
  private var sessionDeniedReasons: [String: String] = [:]

  init() {}

  /// The page appeared. Deliberately empty: appearing must never call the host.
  func onAppear() {}

  var hasClient: Bool { clientProvider() != nil }
  var canStart: Bool { !isBusy && phase != .recording }
  var canRefresh: Bool { !isBusy }
  var canStop: Bool { !isBusy && phase == .recording && trajectoryId != nil }
  var canExport: Bool { !isBusy && (phase == .recording || phase == .stopped) && trajectoryId != nil }
  var canDiscard: Bool { !isBusy && (phase == .recording || phase == .stopped) && trajectoryId != nil }

  var badgeText: String {
    switch phase {
    case .idle: "Trajectory idle"
    case .recording: "Recording turns"
    case .stopped: "Stopped (unexported)"
    }
  }

  // MARK: rpc

  private func requireClient(stage: String) throws -> StudioHostClient {
    guard let client = clientProvider() else {
      throw MonioHostError(code: "stopped", stage: stage, message: "no host connection", retryable: false, reason: "sessionStopped")
    }
    return client
  }

  private func rpc(_ client: StudioHostClient, _ method: String, _ params: [String: Any] = [:]) async throws -> [String: Any] {
    let reply = try await Task.detached { try client.call(method, params) }.value
    return reply as? [String: Any] ?? [:]
  }

  /// Opens (or reuses) one session with trajectory capabilities. `trajectory.record` is always required;
  /// `artifact.export` is requested upfront so Export works later without re-opening, and checked only on Export.
  private func ensureSession(_ client: StudioHostClient, requireExport: Bool = false) async throws {
    if sessionClient != ObjectIdentifier(client) {
      let wanted = ["artifact.export", "trajectory.record"]
      let reply = try await rpc(client, "session.open", [
        "purpose": "trajectory", "request": wanted, "hostId": client.hostId, "protocolVersion": monioProtocolVersion,
      ])
      let granted = Set(reply["granted"] as? [String] ?? [])
      let reasons = reply["deniedReasons"] as? [String: String] ?? [:]
      if !granted.contains("trajectory.record") {
        throw MonioHostError(
          code: "notAuthorized", stage: "session.open", message: "trajectory.record denied", retryable: false,
          reason: reasons["trajectory.record"] ?? "notGranted")
      }
      sessionClient = ObjectIdentifier(client)
      sessionCaps = granted
      sessionDeniedReasons = reasons
    }
    if requireExport, !sessionCaps.contains("artifact.export") {
      throw MonioHostError(
        code: "notAuthorized", stage: "session.open", message: "artifact.export denied", retryable: false,
        reason: sessionDeniedReasons["artifact.export"] ?? "notGranted")
    }
  }

  // MARK: user actions

  /// The only caller of `trajectory.start`. Only the Start button calls it.
  func start() async {
    guard canStart else { return }
    refusal = nil
    droppedNote = nil
    statusNote = nil
    exportedPath = nil
    exportedManifestPath = nil
    isBusy = true
    defer { isBusy = false }
    do {
      let client = try requireClient(stage: "trajectory.start")
      try await ensureSession(client)
      var params: [String: Any] = [
        "options": [
          "screenshots": includeScreenshots ? "after" : "none",
          "tree": includeTrees ? "inline" : "reference",
          "typedText": "lengthOnly",
        ]
      ]
      if let maxTurns { params["maxTurns"] = maxTurns }
      if let maxBytes { params["maxBytes"] = maxBytes }
      let reply = try await rpc(client, "trajectory.start", params)
      applyTrajectoryState(reply)
    } catch {
      handleError(error)
    }
  }

  /// Explicit refresh of `trajectory.state` (active trajectory metrics + recoverable `.partial` folders).
  func refreshState() async {
    guard canRefresh else { return }
    refusal = nil
    isBusy = true
    defer { isBusy = false }
    await fetchState()
  }

  /// Periodic poll called by the page only while `phase == .recording`.
  func poll() async {
    guard !isBusy, phase == .recording, trajectoryId != nil else { return }
    await fetchState()
  }

  private func fetchState() async {
    do {
      let client = try requireClient(stage: "trajectory.state")
      try await ensureSession(client)
      let params: [String: Any] = trajectoryId.map { ["trajId": $0] } ?? [:]
      let reply = try await rpc(client, "trajectory.state", params)
      applyStateReply(reply)
    } catch {
      handleError(error)
    }
  }

  /// Stops an active trajectory (`trajectory.stop`). Unless host retain is `none`, the `.partial` folder remains
  /// until Export, Discard, or session/host end.
  func stop() async {
    guard canStop, let id = trajectoryId else { return }
    refusal = nil
    statusNote = nil
    isBusy = true
    defer { isBusy = false }
    do {
      let client = try requireClient(stage: "trajectory.stop")
      try await ensureSession(client)
      let reply = try await rpc(client, "trajectory.stop", ["trajId": id])
      let deleted = reply["deleted"] as? Bool ?? false
      applyTrajectoryState(reply)
      if deleted {
        trajectoryId = nil
        hostState = "idle"
        phase = .idle
        statusNote = "Trajectory stopped and deleted (host retain policy is none)."
      } else {
        phase = .stopped
      }
    } catch {
      handleError(error)
    }
  }

  /// Explicitly exports the trajectory (`trajectory.export`), finalizing its manifest and renaming `.partial` to `.traj`.
  func export() async {
    guard canExport, let id = trajectoryId else { return }
    refusal = nil
    statusNote = nil
    isBusy = true
    defer { isBusy = false }
    do {
      let client = try requireClient(stage: "trajectory.export")
      try await ensureSession(client, requireExport: true)
      let reply = try await rpc(client, "trajectory.export", ["trajId": id])
      if let turns = (reply["turns"] as? NSNumber)?.intValue { turnCount = turns }
      if let bytes = (reply["bytes"] as? NSNumber)?.intValue { bytesUsed = bytes }
      exportedPath = reply["dir"] as? String
      exportedManifestPath = reply["manifest"] as? String
      trajectoryId = nil
      hostState = "idle"
      reason = "exported"
      phase = .idle
      statusNote = exportedPath.map { "Exported trajectory to \($0)." } ?? "Exported trajectory."
    } catch {
      handleError(error)
    }
  }

  /// Explicitly deletes an active or stopped unexported trajectory (`trajectory.discard`).
  func discard() async {
    guard canDiscard, let id = trajectoryId else { return }
    refusal = nil
    statusNote = nil
    isBusy = true
    defer { isBusy = false }
    do {
      let client = try requireClient(stage: "trajectory.discard")
      try await ensureSession(client)
      _ = try await rpc(client, "trajectory.discard", ["trajId": id])
      clearActiveFields()
      exportedPath = nil
      exportedManifestPath = nil
      statusNote = "Discarded trajectory \(id)."
    } catch {
      handleError(error)
    }
  }

  // MARK: state mapping

  private func applyStateReply(_ reply: [String: Any]) {
    let rawRecoverable = reply["recoverable"] as? [[String: Any]] ?? []
    recoverablePartials = rawRecoverable.compactMap { entry in
      guard let id = entry["trajId"] as? String else { return nil }
      return RecoverableTrajectory(
        trajId: id,
        kind: entry["kind"] as? String ?? "recoverable",
        complete: entry["complete"] as? Bool ?? false)
    }
    if let policy = reply["adoptPartial"] as? String { adoptPartialPolicy = policy }
    if let traj = reply["trajectory"] as? [String: Any] {
      applyTrajectoryState(traj)
    } else {
      clearActiveFields()
    }
  }

  private func applyTrajectoryState(_ reply: [String: Any]) {
    if let id = reply["trajId"] as? String { trajectoryId = id }
    hostState = reply["state"] as? String ?? hostState
    reason = reply["reason"] as? String
    turnCount = (reply["turns"] as? NSNumber)?.intValue ?? turnCount
    bytesUsed = (reply["bytes"] as? NSNumber)?.intValue ?? bytesUsed
    droppedTurns = (reply["droppedTurns"] as? NSNumber)?.intValue ?? droppedTurns
    refusedAtLimit = (reply["refusedAtLimit"] as? NSNumber)?.intValue ?? refusedAtLimit
    screenshotsDroppedFrom = (reply["screenshotsDroppedFrom"] as? NSNumber)?.intValue
    full = reply["full"] as? Bool ?? full
    if let rawLimits = reply["limits"] as? [String: Any],
      let maxT = (rawLimits["maxTurns"] as? NSNumber)?.intValue,
      let maxB = (rawLimits["maxBytes"] as? NSNumber)?.intValue
    {
      limits = TrajectoryLimitsInfo(maxTurns: maxT, maxBytes: maxB)
    }
    if let rawOpts = reply["options"] as? [String: Any] {
      options = TrajectoryOptionsInfo(
        screenshots: rawOpts["screenshots"] as? String ?? "after",
        typedText: rawOpts["typedText"] as? String ?? "lengthOnly",
        tree: rawOpts["tree"] as? String ?? "reference")
    }
    switch hostState {
    case "active": phase = .recording
    case "stopped": phase = .stopped
    default: phase = .idle
    }
  }

  private func clearActiveFields() {
    trajectoryId = nil
    hostState = "idle"
    phase = .idle
    reason = nil
    turnCount = 0
    droppedTurns = 0
    refusedAtLimit = 0
    bytesUsed = 0
    limits = nil
    options = nil
    screenshotsDroppedFrom = nil
    full = false
  }

  private func handleError(_ error: Error) {
    if let hostError = error as? MonioHostError, hostError.isHostRestarted {
      sessionClient = nil
      sessionCaps = []
      sessionDeniedReasons = [:]
      clearActiveFields()
      recoverablePartials = []
    }
    refusal = RefusalText.refusal(from: error)
  }

  /// The owned host restarted or exited: the session and any active/unexported trajectory are void.
  func hostDropped() {
    let wasActive = phase == .recording || phase == .stopped
    sessionClient = nil
    sessionCaps = []
    sessionDeniedReasons = [:]
    clearActiveFields()
    recoverablePartials = []
    exportedPath = nil
    exportedManifestPath = nil
    refusal = nil
    statusNote = nil
    droppedNote = wasActive
      ? "The host restarted or stopped while a trajectory was open. Unexported folders are deleted on clean exit or listed as recoverable partials after a crash."
      : "The host restarted. Refresh state before starting a trajectory."
  }
}
