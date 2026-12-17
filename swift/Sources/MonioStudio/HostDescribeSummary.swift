// A `host.describe` reply reduced to what Studio shows: version and which capability groups are in the build.

import Foundation

struct HostDescribeSummary: Equatable {
  struct Group: Equatable {
    var id: String
    var state: String
    var simulated: Bool
    /// Why a group is not available (`reason` and `detail` of `host.describe`), when the host says.
    var reason: String? = nil
    var detail: String? = nil
    var provider: String? = nil
  }

  var version: String
  var protocolMajor: Int
  var groups: [Group]

  var available: [String] { groups.filter { $0.state == "available" }.map(\.id) }
  var notCompiledIn: [String] { groups.filter { $0.state == "notCompiledIn" }.map(\.id) }
  var backendUnavailable: [String] { groups.filter { $0.state == "backendUnavailable" }.map(\.id) }
  var anySimulated: Bool { groups.contains { $0.simulated && $0.state == "available" } }

  func group(_ id: String) -> Group? { groups.first { $0.id == id } }

  /// Nil when the reply has no `groups` array (not a describe reply).
  static func parse(_ reply: Any) -> HostDescribeSummary? {
    guard let dict = reply as? [String: Any], let raw = dict["groups"] as? [[String: Any]] else { return nil }
    let groups = raw.compactMap { entry -> Group? in
      guard let id = entry["id"] as? String, let state = entry["state"] as? String else { return nil }
      return Group(
        id: id, state: state, simulated: entry["simulated"] as? Bool ?? false,
        reason: entry["reason"] as? String, detail: entry["detail"] as? String, provider: entry["provider"] as? String)
    }
    let build = dict["build"] as? [String: Any]
    let proto = dict["protocol"] as? [String: Any]
    return HostDescribeSummary(
      version: build?["version"] as? String ?? "unknown",
      protocolMajor: (proto?["major"] as? NSNumber)?.intValue ?? 0,
      groups: groups)
  }
}

/// Where the host stands, from the Studio's point of view.
enum HostState: Equatable {
  case notChecked
  case checking
  /// The Studio-owned host is being launched.
  case starting
  /// Neither MONIO_HOST_BIN nor Contents/Helpers/monio-host names an executable. Typed, not a crash.
  case binaryNotFound
  case stopped(String)
  /// The owned host restarted or exited by itself: connections, sessions and tickets from before are gone.
  case dropped(String)
  case running(HostDescribeSummary)

  var isRunning: Bool { if case .running = self { return true } else { return false } }

  var headline: String {
    switch self {
    case .notChecked: "Host not checked"
    case .checking: "Checking host…"
    case .starting: "Starting host…"
    case .binaryNotFound: "Host binary not found"
    case .dropped: "Host connection dropped"
    case .stopped: "Host stopped"
    case .running: "Host running"
    }
  }
}
