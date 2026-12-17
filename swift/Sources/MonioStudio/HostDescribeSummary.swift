// A `host.describe` reply reduced to what Studio shows: version and which capability groups are in the build.

import Foundation

struct HostDescribeSummary: Equatable {
  struct Group: Equatable {
    var id: String
    var state: String
    var simulated: Bool
  }

  var version: String
  var protocolMajor: Int
  var groups: [Group]

  var available: [String] { groups.filter { $0.state == "available" }.map(\.id) }
  var notCompiledIn: [String] { groups.filter { $0.state == "notCompiledIn" }.map(\.id) }
  var backendUnavailable: [String] { groups.filter { $0.state == "backendUnavailable" }.map(\.id) }
  var anySimulated: Bool { groups.contains { $0.simulated && $0.state == "available" } }

  /// Nil when the reply has no `groups` array (not a describe reply).
  static func parse(_ reply: Any) -> HostDescribeSummary? {
    guard let dict = reply as? [String: Any], let raw = dict["groups"] as? [[String: Any]] else { return nil }
    let groups = raw.compactMap { entry -> Group? in
      guard let id = entry["id"] as? String, let state = entry["state"] as? String else { return nil }
      return Group(id: id, state: state, simulated: entry["simulated"] as? Bool ?? false)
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
  case stopped(String)
  case running(HostDescribeSummary)

  var isRunning: Bool { if case .running = self { return true } else { return false } }

  var headline: String {
    switch self {
    case .notChecked: "Host not checked"
    case .checking: "Checking host…"
    case .stopped: "Host stopped"
    case .running: "Host running"
    }
  }
}
