// `monio-permissions`: a command-line view of MonioPermissionKit (PERM-1).
//
//   monio-permissions status [--json]     free reads only; never prompts
//   monio-permissions open <permission>   opens that permission's System Settings pane
//   monio-permissions identity [--json] [--record]
//                                         the running build's signing identity; --record
//                                         stores it as the last launch
//
// There is deliberately NO request subcommand. Permissions are granted by the owner in
// System Settings; requesting is an API for host apps, reached only from an explicit action.

import AppKit
import Foundation
import MonioPermissionKit

@main
@MainActor
enum MonioPermissionsCLI {
  static func main() {
    exit(run(Array(CommandLine.arguments.dropFirst())))
  }

  static func run(_ args: [String]) -> Int32 {
    let json = args.contains("--json")
    let positional = args.filter { !$0.hasPrefix("--") }
    guard let command = positional.first else {
      return usage()
    }
    switch command {
    case "status":
      return status(json: json)
    case "open":
      guard positional.count == 2, let permission = MonioPermission(rawValue: positional[1]) else {
        FileHandle.standardError.write(Data("usage: monio-permissions open <\(permissionNames)>\n".utf8))
        return 2
      }
      NSWorkspace.shared.open(permission.settingsURL)
      print("opened \(permission.rawValue) in System Settings")
      return 0
    case "identity":
      return identity(json: json, record: args.contains("--record"))
    default:
      return usage()
    }
  }

  private static var permissionNames: String {
    MonioPermission.allCases.map(\.rawValue).joined(separator: "|")
  }

  private static func usage() -> Int32 {
    FileHandle.standardError.write(Data("""
    usage:
      monio-permissions status [--json]
      monio-permissions open <\(permissionNames)>
      monio-permissions identity [--json] [--record]

    """.utf8))
    return 2
  }

  // MARK: status

  private struct StatusEntry: Codable {
    let permission: String
    let state: String
    let reason: String?
    let statusCheckIsFree: Bool
    let isAddedByHand: Bool
  }

  private struct StatusReport: Codable {
    let summary: String
    let grantedCount: Int
    let totalCount: Int
    let permissions: [StatusEntry]
  }

  private static func status(json: Bool) -> Int32 {
    let model = PermissionsModel(probe: SystemPermissionProbe())
    model.refresh()
    let snapshot = model.snapshot
    let entries: [StatusEntry] = MonioPermission.allCases.map { permission in
      let state = snapshot[permission]
      var reason: String?
      if case .couldNotCheck(let text) = state { reason = text }
      return StatusEntry(
        permission: permission.rawValue,
        state: state.label,
        reason: reason,
        statusCheckIsFree: permission.statusCheckIsFree,
        isAddedByHand: permission.isAddedByHand)
    }
    let summary = model.summary
    if json {
      let report = StatusReport(
        summary: summary.title,
        grantedCount: summary.grantedCount,
        totalCount: summary.totalCount,
        permissions: entries)
      return emit(report) ? 0 : 1
    }
    print(summary.title)
    for entry in entries {
      let name = entry.permission.padding(toLength: 18, withPad: " ", startingAt: 0)
      let state = entry.state.padding(toLength: 16, withPad: " ", startingAt: 0)
      print("\(name) \(state) \(entry.reason ?? "")")
    }
    print("local network is not read; check it from a host app's explicit action")
    return 0
  }

  // MARK: identity

  private struct IdentityReport: Codable {
    let bundleIdentifier: String?
    let path: String
    let signingIdentifier: String?
    let teamIdentifier: String?
    let cdHashHex: String?
    let changedSinceLastLaunch: Bool
  }

  private static func identity(json: Bool, record: Bool) -> Int32 {
    let current = RunningBundleIdentity.current()
    let ledger = IdentityLaunchRecord()
    let changed = ledger.identityChangedSinceLastLaunch(current)
    if record {
      ledger.recordLaunch(current)
    }
    if json {
      let report = IdentityReport(
        bundleIdentifier: current.bundleIdentifier,
        path: current.path,
        signingIdentifier: current.signingIdentifier,
        teamIdentifier: current.teamIdentifier,
        cdHashHex: current.cdHashHex,
        changedSinceLastLaunch: changed)
      return emit(report) ? 0 : 1
    }
    print("bundle id:          \(current.bundleIdentifier ?? "(none)")")
    print("path:               \(current.path)")
    print("signing identifier: \(current.signingIdentifier ?? "(none)")")
    print("team identifier:    \(current.teamIdentifier ?? "(none)")")
    print("cdhash:             \(current.cdHashHex ?? "(none)")")
    print("changed since last recorded launch: \(changed)")
    return 0
  }

  // MARK: output

  private static func emit<T: Encodable>(_ value: T) -> Bool {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
    guard let data = try? encoder.encode(value),
      let text = String(data: data, encoding: .utf8)
    else {
      return false
    }
    print(text)
    return true
  }
}
