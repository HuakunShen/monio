// Ported from Xross `PermissionsCoordinator.swift` (the single source of truth for state),
// PERM-1. The probe, the activation observer and the poll clock are injectable so every
// behaviour is testable without TCC, a window server or real sleeping.

import AppKit
import Combine
import Foundation

/// Waiting between polls. The real clock sleeps; a test clock records and returns at once.
public protocol PermissionPollClock: Sendable {
  func sleep(for duration: Duration) async
}

public struct SystemPermissionPollClock: PermissionPollClock {
  public init() {}

  public func sleep(for duration: Duration) async {
    try? await Task.sleep(for: duration)
  }
}

@MainActor
public final class PermissionsModel: ObservableObject {
  @Published public private(set) var snapshot: PermissionSnapshot = PermissionSnapshot()

  private let probe: any PermissionProbing
  private let clock: any PermissionPollClock
  private var activationObserver: NSObjectProtocol?

  /// - Parameters:
  ///   - notificationCenter: where the app-activation notification is observed. Injectable
  ///     so a test can post it without an `NSApplication`.
  public init(
    probe: any PermissionProbing,
    notificationCenter: NotificationCenter = .default,
    clock: any PermissionPollClock = SystemPermissionPollClock()
  ) {
    self.probe = probe
    self.clock = clock
    activationObserver = notificationCenter.addObserver(
      forName: NSApplication.didBecomeActiveNotification,
      object: nil,
      queue: nil
    ) { [weak self] _ in
      // Posted on the main thread by AppKit; the model is main-actor isolated.
      MainActor.assumeIsolated { self?.refresh() }
    }
  }

  public var summary: PermissionSummary {
    PermissionSummary.make(from: snapshot)
  }

  // MARK: Reading (never prompts)

  /// Read every free status. Safe on launch, on activation and after returning from System
  /// Settings. Never calls `request`, and never probes Local Network.
  public func refresh() {
    var states = snapshot.states
    for (permission, state) in probe.readFreeStatuses() {
      states[permission] = state
    }
    snapshot = PermissionSnapshot(states: states)
  }

  /// Read one permission, for example after a drag-to-list. Local Network is skipped.
  public func refresh(for permission: MonioPermission) {
    guard permission.statusCheckIsFree else { return }
    set(permission, to: probe.readFreeStatus(for: permission))
  }

  // MARK: Requesting (explicit user action only)

  /// Show the system dialog, or open System Settings when the dialog is spent.
  public func requestAccess(_ permission: MonioPermission) async {
    set(permission, to: .checking)
    let result = await probe.request(permission)
    set(permission, to: result)
  }

  /// Bounded poll after the person has been sent to System Settings: read the one free
  /// status each `interval` until it is granted or `duration` has elapsed. Returns the last
  /// state. Local Network is not polled, because its only read is the request itself.
  public func pollForGrant(
    _ permission: MonioPermission,
    interval: Duration = .seconds(1),
    duration: Duration = .seconds(30)
  ) async -> PermissionState {
    guard permission.statusCheckIsFree else { return snapshot[permission] }
    var elapsed = Duration.zero
    while true {
      refresh(for: permission)
      let state = snapshot[permission]
      if state == .granted || elapsed >= duration {
        return state
      }
      await clock.sleep(for: interval)
      elapsed += interval
    }
  }

  private func set(_ permission: MonioPermission, to state: PermissionState) {
    var states = snapshot.states
    states[permission] = state
    snapshot = PermissionSnapshot(states: states)
  }
}
