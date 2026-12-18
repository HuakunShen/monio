// Everything that decides HOW Studio starts its host, as pure values: which binary, which folders, which grants.
// Nothing here starts a process or an RPC.

import Foundation

enum RiskLevel: String, Equatable {
  case read, observe, act, export
}

/// A capability the user may hand to the Studio-owned host. All of them are OFF until the user turns them on.
struct StudioCapability: Identifiable, Equatable {
  let id: String
  let title: String
  /// What turning it on exposes, in plain words.
  let risk: String
  let level: RiskLevel
}

enum StudioCapabilities {
  static let all: [StudioCapability] = [
    StudioCapability(
      id: "screen.read", title: "Read window frames",
      risk: "Lets this app read the pixels of windows you approve. Screen Recording must be allowed for real frames.",
      level: .read),
    StudioCapability(
      id: "screen.record", title: "Record a window",
      risk: "Writes video of an approved window to the recordings folder. A recording indicator is shown in the window.",
      level: .export),
    StudioCapability(
      id: "audio.system", title: "Record system audio",
      risk: "Adds everything the Mac plays to a recording.", level: .observe),
    StudioCapability(
      id: "audio.mic", title: "Record the microphone",
      risk: "Adds your microphone to a recording. Microphone access must be allowed.", level: .observe),
    StudioCapability(
      id: "obs.publish", title: "Publish OBS browser source",
      risk: "Starts a loopback HTTP/WebSocket bridge on 127.0.0.1 for OBS Browser Source.", level: .export),
    StudioCapability(
      id: "input.hook.listen", title: "Listen to global input (hook)",
      risk: "Sees mouse and keyboard activity across all apps. Also needs a host-owner policy; Studio supplies none, so the host refuses it.",
      level: .observe),
    StudioCapability(
      id: "input.inject", title: "Send synthetic input (inject)",
      risk: "Types and clicks for you in any app. Also needs a host-owner policy; Studio supplies none, so the host refuses it.",
      level: .act),
  ]

  static func capability(_ id: String) -> StudioCapability? { all.first { $0.id == id } }
}

/// The capabilities the user turned on. The default is empty: the host is started with NO `--grant`.
struct GrantSelection: Equatable {
  private(set) var enabled: Set<String> = []

  init(enabled: Set<String> = []) {
    self.enabled = enabled.filter { StudioCapabilities.capability($0) != nil }
  }

  func isOn(_ capability: String) -> Bool { enabled.contains(capability) }

  mutating func set(_ capability: String, on: Bool) {
    guard StudioCapabilities.capability(capability) != nil else { return }
    if on { enabled.insert(capability) } else { enabled.remove(capability) }
  }

  var isEmpty: Bool { enabled.isEmpty }
  var wantsRecord: Bool { enabled.contains("screen.record") }
  var wantsObs: Bool { enabled.contains("obs.publish") }

  /// The value after `--grant`, or nil when nothing is on (then the flag is not passed at all).
  var grantArgument: String? { enabled.isEmpty ? nil : enabled.sorted().joined(separator: ",") }
}

/// Folders Studio owns. The recordings folder is created here, mode 0700, and handed to the host with `--recordings-dir`.
struct StudioPaths: Equatable {
  var root: URL

  var recordingsDir: URL { root.appendingPathComponent("Recordings", isDirectory: true) }
  var runtimeRoot: URL { root.appendingPathComponent("rt", isDirectory: true) }

  static func standard() -> StudioPaths {
    let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
      ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
    return StudioPaths(root: base.appendingPathComponent("Monio Studio", isDirectory: true))
  }

  /// Creates the folders (0700). A folder that already exists with looser permissions is tightened: it is Studio's own.
  func prepare() throws {
    let fm = FileManager.default
    for dir in [root, recordingsDir, runtimeRoot] {
      try fm.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
      try fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: dir.path)
    }
  }

  /// A short private directory for one host's socket (unix socket paths are limited to 104 bytes).
  func makeRuntimeDir(id: Int32 = getpid()) throws -> URL {
    try prepare()
    let dir = runtimeRoot.appendingPathComponent("h-\(id)", isDirectory: true)
    let fm = FileManager.default
    try? fm.removeItem(at: dir)
    try fm.createDirectory(at: dir, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    return dir
  }
}

enum HostBinaryLocator {
  private static func executable(_ url: URL) -> URL? {
    FileManager.default.isExecutableFile(atPath: url.path) ? url : nil
  }

  /// MONIO_HOST_BIN, then `Contents/Helpers/monio-host` in the app bundle, else nil (the card says so).
  static func hostBinary(
    environment: [String: String] = ProcessInfo.processInfo.environment,
    bundleURL: URL = Bundle.main.bundleURL
  ) -> URL? {
    if let path = environment["MONIO_HOST_BIN"], !path.isEmpty, let url = executable(URL(fileURLWithPath: path)) { return url }
    return executable(bundleURL.appendingPathComponent("Contents/Helpers/monio-host"))
  }

  /// MONIO_RECORD_HELPER, then `Contents/Helpers/monio-record-helper`. Nil: the host falls back to its SIMULATED recorder.
  static func recordHelper(
    environment: [String: String] = ProcessInfo.processInfo.environment,
    bundleURL: URL = Bundle.main.bundleURL
  ) -> URL? {
    if let path = environment["MONIO_RECORD_HELPER"], !path.isEmpty, let url = executable(URL(fileURLWithPath: path)) { return url }
    return executable(bundleURL.appendingPathComponent("Contents/Helpers/monio-record-helper"))
  }

  /// MONIO_CURSOR_HELPER, then `Contents/Helpers/monio-cursor-helper`.
  static func cursorHelper(
    environment: [String: String] = ProcessInfo.processInfo.environment,
    bundleURL: URL = Bundle.main.bundleURL
  ) -> URL? {
    if let path = environment["MONIO_CURSOR_HELPER"], !path.isEmpty, let url = executable(URL(fileURLWithPath: path)) { return url }
    return executable(bundleURL.appendingPathComponent("Contents/Helpers/monio-cursor-helper"))
  }
}

enum HostLaunchPlan {
  #if DEBUG
  static let debugBuild = true
  #else
  static let debugBuild = false
  #endif

  /// Flags after `--runtime-dir`, `--token-fd` and `--require-challenge` (the handle adds those).
  /// - `synthetic`: the host serves synthetic data and approves windows itself, so a SIMULATED run needs no approver.
  ///   A real run passes `--approve none`: window approval needs an approver the host owner installs.
  /// - No `--grant` unless the user turned something on.
  /// - Record flags only when the user turned `screen.record` on: they configure the group, they never start a recording.
  static func arguments(
    synthetic: Bool, grants: GrantSelection, recordingsDir: URL, recordHelper: URL?,
    cursorHelper: URL? = nil, debugIndicator: Bool = debugBuild
  ) -> [String] {
    var args: [String] = []
    if synthetic { args += ["--synthetic", "--approve", "all"] }
    if let grant = grants.grantArgument { args += ["--grant", grant] }
    if grants.wantsObs { args += ["--enable-obs"] }
    if let ch = cursorHelper { args += ["--cursor-helper", ch.path] }
    if grants.wantsRecord {
      if let helper = recordHelper {
        args += ["--record-helper", helper.path]
      } else {
        args += ["--record-provider", "synthetic"]
      }
      args += ["--recordings-dir", recordingsDir.path]
      if debugIndicator { args += ["--record-indicator", "stderr"] }
    }
    return args
  }
}

/// Which source a recording uses. The host's command line can start the helper only with synthetic sources today
/// (`HelperRecorder::with_source` is a library call), so a real source is never chosen; the decision is kept here
/// so the day the host exposes it, the rule is already tested: real only when the user asked AND Screen Recording is granted.
enum RecordSourcePlan: Equatable {
  case synthetic(String)
  case real

  static func decide(userWantsReal: Bool, screenRecordingGranted: Bool, hostCanUseRealSource: Bool) -> RecordSourcePlan {
    if !userWantsReal { return .synthetic("synthetic frames and tone (default)") }
    if !screenRecordingGranted { return .synthetic("Screen Recording is not allowed for this build") }
    if !hostCanUseRealSource { return .synthetic("this host build cannot select a real source from its command line") }
    return .real
  }

  var isSimulated: Bool { if case .synthetic = self { return true } else { return false } }
}
