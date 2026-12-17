// Ported from Xross `SystemPermission.swift:324-487` (presentation and summary), PERM-1.
// Pure functions returning plain structs. Each user-facing string has a stable key and an
// English default; no String Catalog is required. Xross's copy is dropped in favour of
// neutral wording; a host app maps the keys to its own localisation.

import Foundation

public enum PermissionIndicator: Equatable, Sendable {
  case ready
  case attention
  case checking
  case neutral

  public var symbolName: String {
    switch self {
    case .ready: "checkmark.shield.fill"
    case .attention: "exclamationmark.shield.fill"
    case .checking: "arrow.trianglehead.2.clockwise.rotate.90"
    case .neutral: "questionmark.diamond.fill"
    }
  }
}

/// What one row shows. Each string comes with its key so a host can localise it.
public struct PermissionRowPresentation: Equatable, Sendable {
  public var statusKey: String
  public var status: String
  /// Nil for the `couldNotCheck` case, where `detail` is a runtime reason.
  public var detailKey: String?
  public var detail: String
  public var indicator: PermissionIndicator
  public var actionKey: String?
  public var actionTitle: String?
  /// Link to the way back out on a granted row. Opens System Settings; an app cannot
  /// revoke its own grant.
  public var revokeKey: String?
  public var revokeTitle: String?
}

public enum PermissionPresentation {
  public static let revokeTitle = "Turn Off…"

  public static func row(
    for permission: MonioPermission,
    state: PermissionState
  ) -> PermissionRowPresentation {
    let purposeKey = "permission.purpose.\(permission.rawValue)"
    switch state {
    case .granted:
      return PermissionRowPresentation(
        statusKey: "permission.status.allowed", status: "Allowed",
        detailKey: purposeKey, detail: permission.purpose,
        indicator: .ready,
        actionKey: nil, actionTitle: nil,
        revokeKey: "permission.action.turnOff", revokeTitle: revokeTitle)
    case .denied:
      return PermissionRowPresentation(
        statusKey: "permission.status.denied", status: "Denied",
        detailKey: "permission.detail.blocked", detail: permission.purpose + " macOS is currently blocking it.",
        indicator: .attention,
        actionKey: "permission.action.openSettings", actionTitle: "Open Settings",
        revokeKey: nil, revokeTitle: nil)
    case .notDetermined:
      return PermissionRowPresentation(
        statusKey: "permission.status.notAsked", status: "Not asked",
        detailKey: purposeKey, detail: permission.purpose,
        indicator: .neutral,
        actionKey: "permission.action.allow", actionTitle: "Allow…",
        revokeKey: nil, revokeTitle: nil)
    case .checking:
      return PermissionRowPresentation(
        statusKey: "permission.status.checking", status: "Checking…",
        detailKey: purposeKey, detail: permission.purpose,
        indicator: .checking,
        actionKey: nil, actionTitle: nil,
        revokeKey: nil, revokeTitle: nil)
    case .unknown:
      let ask = permission.statusCheckIsFree ? "" : " Checking this one asks macOS, which shows the dialog."
      return PermissionRowPresentation(
        statusKey: "permission.status.notChecked", status: "Not checked",
        detailKey: purposeKey, detail: permission.purpose + ask,
        indicator: .neutral,
        actionKey: "permission.action.check", actionTitle: "Check",
        revokeKey: nil, revokeTitle: nil)
    case .couldNotCheck(let reason):
      let isFDA = permission == .fullDiskAccess
      return PermissionRowPresentation(
        statusKey: "permission.status.couldNotCheck", status: "Couldn’t check",
        detailKey: nil, detail: reason,
        indicator: .neutral,
        actionKey: isFDA ? "permission.action.openSettings" : "permission.action.tryAgain",
        actionTitle: isFDA ? "Open Settings" : "Try Again",
        revokeKey: nil, revokeTitle: nil)
    }
  }
}

/// The one line a sidebar or menu shows. It counts what is denied, not what is ungranted:
/// a permission nobody has asked for is not an issue to fix.
public struct PermissionSummary: Equatable, Sendable {
  public var titleKey: String
  public var title: String
  public var indicator: PermissionIndicator
  public var issueCount: Int
  public var grantedCount: Int
  public var totalCount: Int

  public static func make(from snapshot: PermissionSnapshot) -> PermissionSummary {
    let states = MonioPermission.allCases.map { snapshot[$0] }
    let total = MonioPermission.allCases.count
    let granted = states.filter(\.isGranted).count

    if states.contains(.checking) {
      return PermissionSummary(
        titleKey: "permission.summary.checking", title: "Checking permissions",
        indicator: .checking, issueCount: 0, grantedCount: granted, totalCount: total)
    }

    let denied = states.filter { $0 == .denied }.count
    if denied > 0 {
      return PermissionSummary(
        titleKey: denied == 1 ? "permission.summary.blockedOne" : "permission.summary.blockedMany",
        title: denied == 1
          ? "1 permission is blocked"
          : "\(denied) permissions are blocked",
        indicator: .attention, issueCount: denied, grantedCount: granted, totalCount: total)
    }

    if granted == total {
      return PermissionSummary(
        titleKey: "permission.summary.allAllowed", title: "All permissions allowed",
        indicator: .ready, issueCount: 0, grantedCount: granted, totalCount: total)
    }

    return PermissionSummary(
      titleKey: "permission.summary.partial",
      title: "\(granted) of \(total) permissions allowed",
      indicator: .ready, issueCount: 0, grantedCount: granted, totalCount: total)
  }
}
