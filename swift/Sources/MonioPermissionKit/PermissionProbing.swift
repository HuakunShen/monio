// Ported from Xross `PermissionProbe.swift` (protocol and prompt policy), PERM-1.
// The one rule that matters: `readFreeStatuses`, `readFreeStatus` and `openSettings` never
// show a dialog. Only `request(_:)` may, and only an explicit caller reaches it.

import Foundation

/// Reading and requesting permissions, behind a protocol so the model can be driven in a
/// test with no TCC database and no window server.
@MainActor
public protocol PermissionProbing: AnyObject {
  /// Every permission whose status is free to read. Never prompts. Local Network is absent.
  func readFreeStatuses() -> [MonioPermission: PermissionState]
  /// One free read. Returns `.unknown` for a permission whose status is not free.
  func readFreeStatus(for permission: MonioPermission) -> PermissionState
  /// Explicit request: shows the system dialog once, or opens System Settings when the
  /// dialog is already spent. Only call this from a user action.
  func request(_ permission: MonioPermission) async -> PermissionState
  /// Open the permission's pane in System Settings.
  func openSettings(for permission: MonioPermission)
}

/// The one-shot prompt record, persisted in an injectable `UserDefaults`.
///
/// The system dialog is an onboarding affordance, not a polling mechanism. Once it has
/// been shown and answered, macOS will not show it again, so a UI that keeps offering
/// "Allow" turns one refusal into a button that does nothing.
public struct PermissionPromptRecord {
  public let defaults: UserDefaults

  public init(defaults: UserDefaults = .standard) {
    self.defaults = defaults
  }

  /// `monio.permissions.prompted.<raw value>`
  public static func key(for permission: MonioPermission) -> String {
    "monio.permissions.prompted.\(permission.rawValue)"
  }

  /// Whether the system dialog is used up, so the only honest route is System Settings.
  ///
  /// For permissions that report `notDetermined` themselves, the system's answer wins: a
  /// stale note saying "prompted" when no dialog ever appeared sends a person to an empty
  /// list. For one-bit permissions the note is the only evidence.
  public static func promptIsSpent(
    _ permission: MonioPermission,
    currentState: PermissionState,
    hasPrompted: Bool
  ) -> Bool {
    permission.statusDistinguishesUnasked
      ? currentState != .notDetermined
      : hasPrompted
  }

  public func hasPrompted(_ permission: MonioPermission) -> Bool {
    defaults.bool(forKey: Self.key(for: permission))
  }

  public func recordPrompt(_ permission: MonioPermission) {
    defaults.set(true, forKey: Self.key(for: permission))
  }
}
