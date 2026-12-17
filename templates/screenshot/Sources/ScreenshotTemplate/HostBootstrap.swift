// COPY ME (1 of 5): start your private monio-host through HostHandle and react to restarts.
//
// REAL: the host is a real child process owned by this app (token over fd 3, never on disk).
// SIMULATED: with `synthetic == true` the host serves synthetic data (`--synthetic`).
// This template never asks the host for pixels: the picker captures in-process. The host is started
// to show the lifecycle an embedder needs (single start, describe, restart/exit handling, clean stop).
import Foundation
import MonioHostClient
import MonioHostHandle

/// What `host.describe` said, reduced to what a UI shows.
struct HostSummary: Equatable {
  var version: String
  var availableGroups: [String]

  static func parse(_ reply: Any) -> HostSummary? {
    guard let dict = reply as? [String: Any], let groups = dict["groups"] as? [[String: Any]] else { return nil }
    let available = groups.compactMap { g -> String? in
      (g["state"] as? String) == "available" ? g["id"] as? String : nil
    }
    let build = dict["build"] as? [String: Any]
    return HostSummary(version: build?["version"] as? String ?? "unknown", availableGroups: available)
  }
}

enum HostBootstrapError: Error, CustomStringConvertible {
  case hostBinaryNotFound
  var description: String {
    "monio-host not found: set MONIO_HOST_BIN or put it in <App>.app/Contents/Helpers/monio-host"
  }
}

@MainActor
final class HostBootstrap: ObservableObject {
  enum State: Equatable {
    case idle
    case starting
    case running(HostSummary)
    case failed(String)
    /// The host restarted or exited: every client, session and ticket from before is gone.
    case dropped(String)
  }

  @Published private(set) var state: State = .idle
  /// Shown by the UI until dismissed. Set on `.restarted` and `.exited`.
  @Published var banner: String?
  @Published private(set) var generation: UInt64 = 0
  private(set) var pid: Int32 = 0

  private var handle: HostHandle?
  private var client: MonioHostClient?
  private var runtimeDir: URL?

  /// MONIO_HOST_BIN wins (development); otherwise the helper inside the app bundle.
  nonisolated static func locateHostBinary(
    environment: [String: String] = ProcessInfo.processInfo.environment,
    bundleURL: URL = Bundle.main.bundleURL
  ) -> URL? {
    if let path = environment["MONIO_HOST_BIN"], !path.isEmpty { return URL(fileURLWithPath: path) }
    let bundled = bundleURL.appendingPathComponent("Contents/Helpers/monio-host")
    return FileManager.default.isExecutableFile(atPath: bundled.path) ? bundled : nil
  }

  /// A short, private (0700) directory: unix socket paths are limited to 104 bytes.
  nonisolated static func makeRuntimeDir(root: URL) throws -> URL {
    let fm = FileManager.default
    try fm.createDirectory(at: root, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    let dir = root.appendingPathComponent("rt-\(getpid())")
    try? fm.removeItem(at: dir)
    try fm.createDirectory(at: dir, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    return dir
  }

  func start(synthetic: Bool, runtimeRoot: URL) async {
    state = .starting
    do {
      guard let bin = Self.locateHostBinary() else { throw HostBootstrapError.hostBinaryNotFound }
      let dir = try Self.makeRuntimeDir(root: runtimeRoot)
      runtimeDir = dir
      // Real mode passes no grants: this app opens no capture session through the host.
      let extra = synthetic ? ["--synthetic", "--approve", "all", "--grant", "screen.read"] : []
      let options = HostOptions(hostBinary: bin, runtimeDir: dir, extraArguments: extra)
      let started = try await Task.detached { try HostHandle.start(options) }.value
      handle = started
      pid = started.pid
      generation = started.generation
      started.onEvent { [weak self] event in
        Task { @MainActor in self?.hostEvent(event) }
      }
      try await connectAndDescribe()
    } catch {
      state = .failed("\(error)")
    }
  }

  /// After `.restarted`, connect a fresh client. Old clients fail their next call by design.
  func reconnect() async {
    guard handle != nil else { return }
    do {
      try await connectAndDescribe()
      banner = nil
    } catch { state = .failed("\(error)") }
  }

  private func connectAndDescribe() async throws {
    guard let handle else { throw HostError.notRunning }
    let (newClient, reply) = try await Task.detached { () -> (MonioHostClient, Any) in
      let c = try handle.connect(label: "screenshot-template")
      return (c, try c.call("host.describe"))
    }.value
    client = newClient
    guard let summary = HostSummary.parse(reply) else { throw HostError.io("unexpected host.describe reply") }
    state = .running(summary)
  }

  func hostEvent(_ event: HostEvent) {
    // Embedder-side hostRestarted handling: drop clients, sessions, tickets; keep your own data (ShotStore).
    client?.close()
    client = nil
    switch event {
    case .restarted(let g):
      generation = g
      pid = handle?.pid ?? pid
      state = .dropped("host restarted (generation \(g))")
      banner = "The capture host restarted. Connections were dropped; your screenshots are kept."
    case .exited(let status):
      state = .dropped("host exited: \(status)")
      banner = "The capture host exited unexpectedly. Your screenshots are kept."
    }
  }

  /// Idempotent. Call before the process exits: `exit()` does not run deinit.
  func stop() {
    client?.close()
    client = nil
    try? handle?.stop()
    handle = nil
    if let runtimeDir { try? FileManager.default.removeItem(at: runtimeDir) }
    runtimeDir = nil
  }
}
