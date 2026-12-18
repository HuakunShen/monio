// Host status. Studio owns one monio-host child through a HostHandle (start, stop, restart, generation, events) and
// can also attach to a host somebody else started (MONIO_HOST_DIR, token file). Nothing starts by itself: the host is
// started by the Start button, and no recording, trajectory or hook is started by anything but an explicit click.

import AppKit
import Foundation
import MonioHostClient
import MonioHostHandle

@MainActor
final class HostStatusModel: ObservableObject {
  /// The runtime directory of a host started elsewhere (attach mode). Pre-filled from MONIO_HOST_DIR.
  @Published var runtimeDir: String
  @Published private(set) var state: HostState = .notChecked
  /// Shown until dismissed. Set when the owned host restarted or exited.
  @Published var banner: String?
  @Published private(set) var generation: UInt64 = 0
  @Published private(set) var hostId = ""
  @Published private(set) var hostVersion = ""
  @Published private(set) var pid: Int32 = 0
  @Published private(set) var ownsHost = false
  /// The socket directory of the owned host (its token is in memory only: no other process can connect to it).
  @Published private(set) var ownedRuntimeDir = ""
  /// Off by default. Changing it takes effect at the next start or restart of the host.
  @Published var grants = GrantSelection()
  @Published private(set) var launchArguments: [String] = []

  let synthetic: Bool
  let paths: StudioPaths
  private let factory: StudioHostFactory
  private let environment: [String: String]
  private let bundleURL: URL
  private var host: StudioHost?
  private(set) var client: StudioHostClient?
  private var handledGeneration: UInt64 = 0
  /// Called when the owned host is gone or replaced: sessions, tickets and recording state from before are void.
  private var dropObservers: [() -> Void] = []

  init(
    runtimeDir: String = ProcessInfo.processInfo.environment["MONIO_HOST_DIR"] ?? "",
    synthetic: Bool = false,
    paths: StudioPaths = .standard(),
    factory: StudioHostFactory = RealStudioHostFactory(),
    environment: [String: String] = ProcessInfo.processInfo.environment,
    bundleURL: URL = Bundle.main.bundleURL
  ) {
    self.runtimeDir = runtimeDir
    self.synthetic = synthetic
    self.paths = paths
    self.factory = factory
    self.environment = environment
    self.bundleURL = bundleURL
  }

  func onDrop(_ observer: @escaping () -> Void) { dropObservers.append(observer) }

  private func notifyDrop() { for observer in dropObservers { observer() } }

  var canStart: Bool {
    switch state {
    case .starting, .running, .checking: false
    default: true
    }
  }

  /// Runtime dir other parts of the app may connect to by token file: only a host somebody else started.
  var externalRuntimeDir: String { ownsHost ? "" : runtimeDir }

  /// Opens an isolated RPC client connection to whichever host is currently active (Studio-owned or external).
  func connectDedicatedClient(label: String) -> StudioHostClient? {
    if let host, ownsHost {
      return try? host.connect(label: label)
    }
    let dir = runtimeDir.trimmingCharacters(in: .whitespacesAndNewlines)
    if !dir.isEmpty {
      return try? MonioHostClient.connect(runtimeDir: dir, name: label)
    }
    return nil
  }

  /// The directory `monio --runtime-dir` would be given: the attached host's, else the owned host's.
  var mcpRuntimeDir: String { ownsHost ? ownedRuntimeDir : runtimeDir.trimmingCharacters(in: .whitespaces) }

  func dismissBanner() { banner = nil }

  // MARK: owned host

  /// Starts the Studio-owned host (explicit user action). A missing binary is a typed state, not a crash.
  func start() async {
    guard canStart else { return }
    guard let binary = HostBinaryLocator.hostBinary(environment: environment, bundleURL: bundleURL) else {
      state = .binaryNotFound
      return
    }
    state = .starting
    banner = nil
    let args: [String]
    let runtimeDirURL: URL
    do {
      runtimeDirURL = try paths.makeRuntimeDir()
      args = HostLaunchPlan.arguments(
        synthetic: synthetic, grants: grants, recordingsDir: paths.recordingsDir,
        recordHelper: HostBinaryLocator.recordHelper(environment: environment, bundleURL: bundleURL),
        cursorHelper: HostBinaryLocator.cursorHelper(environment: environment, bundleURL: bundleURL))
    } catch {
      state = .stopped("cannot prepare Studio's folders: \(error)")
      return
    }
    launchArguments = args
    let factory = self.factory
    do {
      let started = try await Task.detached { try factory.start(binary: binary, runtimeDir: runtimeDirURL, arguments: args) }.value
      host = started
      ownsHost = true
      ownedRuntimeDir = runtimeDirURL.path
      pid = started.pid
      generation = started.generation
      handledGeneration = started.generation
      started.onEvent { [weak self] event in
        Task { @MainActor in await self?.hostEvent(event) }
      }
      try await connectAndDescribe()
    } catch {
      host = nil
      ownsHost = false
      state = .stopped("\(error)")
    }
  }

  private func connectAndDescribe() async throws {
    guard let host else { throw HostError.notRunning }
    let (connected, reply) = try await Task.detached { () -> (StudioHostClient, Any) in
      let c = try host.connect(label: "monio-studio")
      do { return (c, try c.call("host.describe", [:])) } catch { c.close(); throw error }
    }.value
    guard let summary = HostDescribeSummary.parse(reply) else {
      connected.close()
      throw HostError.io("host.describe gave an unexpected reply")
    }
    client?.close()
    client = connected
    hostId = connected.hostId
    hostVersion = connected.hostVersion
    pid = host.pid
    generation = host.generation
    state = .running(summary)
  }

  /// Restart button. The handle emits `.restarted`; both paths end in `applyRestart`, which runs once per generation.
  func restartHost() async {
    guard let host, ownsHost else { return }
    do {
      let generation = try await Task.detached { try host.restart() }.value
      await applyRestart(generation: generation)
    } catch {
      state = .stopped("restart failed: \(error)")
    }
  }

  /// Stop button, and the app's quit path. Idempotent.
  func stop() {
    client?.close()
    client = nil
    let hadHost = host != nil
    try? host?.stop()
    host = nil
    ownsHost = false
    ownedRuntimeDir = ""
    if hadHost {
      state = .stopped("stopped")
      notifyDrop()
      // The socket directory is Studio's own: remove it so no stale socket stays behind.
      try? FileManager.default.removeItem(at: paths.runtimeRoot)
    }
  }

  private func hostEvent(_ event: HostEvent) async {
    switch event {
    case .restarted(let generation):
      await applyRestart(generation: generation)
    case .exited(let status):
      client?.close()
      client = nil
      state = .dropped("host exited: \(status)")
      banner = "The host exited unexpectedly. Sessions and tickets are gone; start it again to continue."
      notifyDrop()
    }
  }

  private var reconnect: Task<Void, Never>?

  /// Runs once per generation. A second report of the same restart (the event and the button both deliver one) waits
  /// for the first one's reconnect instead of returning early.
  private func applyRestart(generation: UInt64) async {
    if generation > handledGeneration {
      handledGeneration = generation
      client?.close()
      client = nil
      self.generation = generation
      banner = "The host restarted (generation \(generation)). Sessions, tickets and any recording state were dropped."
      notifyDrop()
      state = .starting
      reconnect = Task { @MainActor in
        do { try await connectAndDescribe() } catch { state = .dropped("reconnect failed: \(error)") }
      }
    }
    await reconnect?.value
  }

  // MARK: attach to a host started elsewhere

  /// Connects to a running host through its token file. Blocking socket work runs off the main actor.
  func check() {
    let dir = runtimeDir.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !dir.isEmpty else {
      state = .stopped("no runtime directory chosen")
      return
    }
    guard !ownsHost else { return }
    state = .checking
    Task {
      let result: HostState = await Task.detached {
        do {
          let client = try MonioHostClient.connect(runtimeDir: dir, name: "studio")
          defer { client.close() }
          let reply = try client.call("host.describe")
          guard let summary = HostDescribeSummary.parse(reply) else { return HostState.stopped("host.describe gave an unexpected reply") }
          return HostState.running(summary)
        } catch {
          return HostState.stopped("\(error)")
        }
      }.value
      state = result
    }
  }

  func chooseDirectory() {
    guard !StudioLaunch.options.automated else { return }
    let panel = NSOpenPanel()
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.prompt = "Use this runtime directory"
    if panel.runModal() == .OK, let url = panel.url {
      runtimeDir = url.path
      check()
    }
  }
}
