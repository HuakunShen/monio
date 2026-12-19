// Ported from Xross `PermissionProbe.swift` (the macOS branch), PERM-1. The read calls are
// the same ones Xross and the POCs make. Differences: an injectable TCC database URL,
// an injectable Local Network service type and timeout, and no logging.
//
// Every read is side-effect free except Local Network, which is only reached from `request`.

import AppKit
import ApplicationServices
import AVFoundation
import CoreGraphics
import Foundation
import IOKit.hid
import Network
import Speech

@MainActor
public final class SystemPermissionProbe: PermissionProbing {
  /// Default per-user TCC database. Read-opened only; no rows are read.
  public static let defaultTCCDatabaseURL: URL = FileManager.default.homeDirectoryForCurrentUser
    .appending(path: "Library/Application Support/com.apple.TCC/TCC.db")

  public let promptRecord: PermissionPromptRecord
  private let tccDatabaseURL: URL
  private let localNetworkServiceType: String
  private let localNetworkTimeout: Duration

  /// - Parameters:
  ///   - localNetworkServiceType: Bonjour type the Local Network browse uses. Defaults to a
  ///     Monio-specific one so the browse is not mistaken for any other project's traffic.
  ///   - localNetworkTimeout: how long the browse may run before the answer is "could not check".
  public init(
    defaults: UserDefaults = .standard,
    tccDatabaseURL: URL = SystemPermissionProbe.defaultTCCDatabaseURL,
    localNetworkServiceType: String = "_monio-permissions._udp",
    localNetworkTimeout: Duration = .seconds(5)
  ) {
    self.promptRecord = PermissionPromptRecord(defaults: defaults)
    self.tccDatabaseURL = tccDatabaseURL
    self.localNetworkServiceType = localNetworkServiceType
    self.localNetworkTimeout = localNetworkTimeout
  }

  // MARK: Reading

  public func readFreeStatuses() -> [MonioPermission: PermissionState] {
    var states: [MonioPermission: PermissionState] = [:]
    for permission in MonioPermission.allCases where permission.statusCheckIsFree {
      states[permission] = readFree(permission)
    }
    return states
  }

  public func readFreeStatus(for permission: MonioPermission) -> PermissionState {
    guard permission.statusCheckIsFree else { return .unknown }
    return readFree(permission)
  }

  private func readFree(_ permission: MonioPermission) -> PermissionState {
    switch permission {
    case .screenRecording:
      return CGPreflightScreenCaptureAccess() ? .granted : denialOrUnasked(permission)
    case .accessibility:
      return AXIsProcessTrusted() ? .granted : denialOrUnasked(permission)
    case .inputMonitoring:
      return Self.state(fromIOHID: IOHIDCheckAccess(kIOHIDRequestTypeListenEvent))
    case .microphone:
      return Self.state(fromAV: AVCaptureDevice.authorizationStatus(for: .audio))
    case .camera:
      return Self.state(fromAV: AVCaptureDevice.authorizationStatus(for: .video))
    case .speechRecognition:
      return Self.state(fromSpeech: SFSpeechRecognizer.authorizationStatus())
    case .fullDiskAccess:
      return readFullDiskAccess()
    case .localNetwork:
      return .unknown
    }
  }

  /// Screen Recording and Accessibility report one bit. With no note of having prompted,
  /// the honest state is `notDetermined`, so the row offers "Allow…" rather than accusing
  /// the person of a refusal.
  private func denialOrUnasked(_ permission: MonioPermission) -> PermissionState {
    promptRecord.hasPrompted(permission) ? .denied : .notDetermined
  }

  /// FDA has no status API. A successful read-open of the TCC database is effective-access
  /// evidence. Failure cannot establish a denial, so it is `couldNotCheck`, never `denied`.
  private func readFullDiskAccess() -> PermissionState {
    if FileManager.default.fileExists(atPath: tccDatabaseURL.path) {
      if let handle = try? FileHandle(forReadingFrom: tccDatabaseURL) {
        try? handle.close()
        return .granted
      }
    }
    return .couldNotCheck(
      "Full Disk Access could not be verified. If it is enabled in System Settings, you do not need to grant it again."
    )
  }

  private static func state(fromAV status: AVAuthorizationStatus) -> PermissionState {
    switch status {
    case .authorized: .granted
    case .denied, .restricted: .denied
    case .notDetermined: .notDetermined
    @unknown default: unknownStatus
    }
  }

  private static func state(fromSpeech status: SFSpeechRecognizerAuthorizationStatus) -> PermissionState {
    switch status {
    case .authorized: .granted
    case .denied, .restricted: .denied
    case .notDetermined: .notDetermined
    @unknown default: unknownStatus
    }
  }

  private static func state(fromIOHID status: IOHIDAccessType) -> PermissionState {
    switch status {
    case kIOHIDAccessTypeGranted: .granted
    case kIOHIDAccessTypeDenied: .denied
    case kIOHIDAccessTypeUnknown: .notDetermined
    default: unknownStatus
    }
  }

  private static var unknownStatus: PermissionState {
    .couldNotCheck("macOS reported a status this build does not know. Try again after updating.")
  }

  // MARK: Requesting

  /// Explicit request only. Shows the system dialog once; afterwards the route is System
  /// Settings. Local Network is the Bonjour browse, which is the request itself.
  public func request(_ permission: MonioPermission) async -> PermissionState {
    if permission == .localNetwork {
      return await probeLocalNetwork()
    }
    let spent = PermissionPromptRecord.promptIsSpent(
      permission,
      currentState: readFree(permission),
      hasPrompted: promptRecord.hasPrompted(permission)
    )
    guard !spent else {
      openSettings(for: permission)
      return readFree(permission)
    }
    promptRecord.recordPrompt(permission)

    switch permission {
    case .screenRecording:
      _ = CGRequestScreenCaptureAccess()
    case .accessibility:
      let options = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
      _ = AXIsProcessTrustedWithOptions(options)
    case .inputMonitoring:
      _ = IOHIDRequestAccess(kIOHIDRequestTypeListenEvent)
    case .microphone:
      _ = await AVCaptureDevice.requestAccess(for: .audio)
    case .camera:
      _ = await AVCaptureDevice.requestAccess(for: .video)
    case .speechRecognition:
      await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
        SFSpeechRecognizer.requestAuthorization { _ in continuation.resume() }
      }
    case .fullDiskAccess:
      // macOS offers no dialog for FDA; the honest answer is the Settings pane.
      openSettings(for: permission)
    case .localNetwork:
      break
    }
    return readFree(permission)
  }

  public func openSettings(for permission: MonioPermission) {
    NSWorkspace.shared.open(permission.settingsURL)
  }

  // MARK: Local Network

  /// Start a Bonjour browser and read its state. `.ready` means allowed; a DNS policy
  /// refusal means denied. Anything else within the timeout is "could not check", which is
  /// deliberately not a denial: a LAN with no peers is silent, not refused.
  public func probeLocalNetwork() async -> PermissionState {
    let serviceType = localNetworkServiceType
    let timeout = localNetworkTimeout
    return await withCheckedContinuation { (continuation: CheckedContinuation<PermissionState, Never>) in
      let browser = NWBrowser(for: .bonjour(type: serviceType, domain: nil), using: .udp)
      let box = LocalNetworkContinuationBox(continuation: continuation)

      browser.stateUpdateHandler = { state in
        switch state {
        case .ready:
          box.finish(.granted, cancelling: browser)
        case .waiting(let error), .failed(let error):
          if case .dns(let code) = error, code == dnsPolicyDeniedCode {
            box.finish(.denied, cancelling: browser)
          } else if case .failed = state {
            box.finish(
              .couldNotCheck("Local Network access could not be checked just now. Try again."),
              cancelling: browser)
          }
        case .setup, .cancelled:
          break
        @unknown default:
          break
        }
      }
      browser.start(queue: .main)

      Task { @MainActor in
        try? await Task.sleep(for: timeout)
        box.finish(
          .couldNotCheck("macOS did not report a Local Network result in time."),
          cancelling: browser)
      }
    }
  }

}

/// `kDNSServiceErr_PolicyDenied` from dnssd.h. File scope so the Sendable browser handler can read it.
private let dnsPolicyDeniedCode: Int32 = -65570

/// Resume-once wrapper for the browser probe: whichever of ready, failure or timeout lands
/// first wins, and the browser is cancelled exactly once.
private final class LocalNetworkContinuationBox: @unchecked Sendable {
  private var continuation: CheckedContinuation<PermissionState, Never>?
  private let lock = NSLock()

  init(continuation: CheckedContinuation<PermissionState, Never>) {
    self.continuation = continuation
  }

  func finish(_ state: PermissionState, cancelling browser: NWBrowser) {
    lock.lock()
    let pending = continuation
    continuation = nil
    lock.unlock()
    guard let pending else { return }
    browser.stateUpdateHandler = nil
    browser.cancel()
    pending.resume(returning: state)
  }
}
