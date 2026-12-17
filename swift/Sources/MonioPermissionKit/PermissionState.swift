// Ported from Xross `SystemPermission.swift` (state and snapshot), PERM-1.

import Foundation

/// What is known about one permission at one instant.
public enum PermissionState: Equatable, Sendable {
  /// Not read yet.
  case unknown
  /// A probe is in flight. Never a "no".
  case checking
  case granted
  /// The person refused, or the system has it switched off.
  case denied
  /// Nobody has decided; the system dialog has not been answered.
  case notDetermined
  /// The check itself failed. Not the same as a denial.
  case couldNotCheck(String)

  public var isGranted: Bool { self == .granted }

  /// Stable machine-readable label for CLI and JSON output.
  public var label: String {
    switch self {
    case .unknown: "unknown"
    case .checking: "checking"
    case .granted: "granted"
    case .denied: "denied"
    case .notDetermined: "notDetermined"
    case .couldNotCheck: "couldNotCheck"
    }
  }
}

/// The status of every permission at one instant.
public struct PermissionSnapshot: Equatable, Sendable {
  public var states: [MonioPermission: PermissionState]

  public init(states: [MonioPermission: PermissionState] = [:]) {
    self.states = states
  }

  public subscript(permission: MonioPermission) -> PermissionState {
    states[permission] ?? .unknown
  }
}
