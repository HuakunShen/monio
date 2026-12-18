import ApplicationServices
import CoreGraphics
import Foundation

#if canImport(AppKit)
  import AppKit
#endif

/// Permission model shared with the Rust host (`native/core/src/permissions.rs`).
public enum MonioPermissionState: String, Sendable, Codable {
  case granted, denied, notDetermined, unknown, unsupported
}

public enum MonioEvidence: String, Sendable, Codable {
  /// Asked the OS without side effects.
  case osQuery
  /// Actually performed the operation successfully.
  case exercised
  case inferred
  case unknown
}

public struct MonioPermissionStatus: Sendable, Codable, Equatable {
  public let capability: String
  public let supported: Bool
  public let state: MonioPermissionState
  public let evidence: MonioEvidence
  /// The process the OS attributes the grant to. This is the *checking* process; whether
  /// the OS attributes a helper's grant to it or to its launcher is what M02 measures.
  public let owner: String
  public let canRequest: Bool
  public let nextActions: [String]
}

/// Read-only checks plus explicit, user-initiated requests. `check` never prompts and has
/// no side effects; only `request` and `openSettings` may show system UI, and callers must
/// invoke them from a user gesture.
public enum MonioConsent {
  public static let capabilities = [
    "target.select", "metadata.list", "screen.read", "screen.record", "audio.mic",
    "audio.playback", "camera.read", "input.observe", "input.grab", "input.control", "input.control.foreground",
    "ui.read", "ui.act", "window.list", "window.manage", "artifact.export",
  ]

  static var owner: String {
    Bundle.main.bundleIdentifier ?? ProcessInfo.processInfo.processName
  }

  public static func check(_ capability: String) -> MonioPermissionStatus {
    func status(
      _ s: MonioPermissionState, _ e: MonioEvidence, request: Bool, actions: [String] = []
    ) -> MonioPermissionStatus {
      MonioPermissionStatus(
        capability: capability, supported: capabilities.contains(capability), state: s,
        evidence: e, owner: owner, canRequest: request, nextActions: actions)
    }
    switch capability {
    case "target.select", "metadata.list", "window.list":
      // Host-policy capabilities: no OS permission involved (window titles stay hidden until a window is approved).
      return status(.granted, .inferred, request: false)
    case "screen.read", "screen.record":
      if CGPreflightScreenCaptureAccess() {
        return status(.granted, .osQuery, request: false)
      }
      // Preflight cannot tell "denied" from "never asked": keep that honest.
      return status(.unknown, .osQuery, request: true, actions: ["request", "openSettings"])
    case "input.observe", "input.grab", "input.control", "input.control.foreground", "ui.read", "ui.act", "window.manage":
      // AXIsProcessTrusted() without options never prompts.
      if AXIsProcessTrusted() {
        return status(.granted, .osQuery, request: false)
      }
      return status(.unknown, .osQuery, request: true, actions: ["request", "openSettings"])
    case _ where capabilities.contains(capability):
      return status(.unknown, .unknown, request: false)
    default:
      return MonioPermissionStatus(
        capability: capability, supported: false, state: .unsupported, evidence: .inferred,
        owner: owner, canRequest: false, nextActions: [])
    }
  }

  /// Localizable text key plus the reason the OS needs this permission.
  public static func explain(_ capability: String) -> (key: String, reason: String) {
    switch capability {
    case "screen.read", "screen.record":
      return ("monio.consent.screen", "Needed to see the content of the windows you choose.")
    case "input.observe", "input.grab", "input.control", "input.control.foreground", "ui.read", "ui.act", "window.manage":
      return ("monio.consent.accessibility", "Needed to read or operate other apps' windows.")
    default:
      return ("monio.consent.generic", "This capability needs your approval.")
    }
  }

  /// INTERACTIVE. May show a system prompt. Call only from a user gesture.
  @discardableResult
  public static func request(_ capability: String) -> Bool {
    switch capability {
    case "screen.read", "screen.record":
      return CGRequestScreenCaptureAccess()
    case "input.observe", "input.grab", "input.control", "input.control.foreground", "ui.read", "ui.act", "window.manage":
      let key = "AXTrustedCheckOptionPrompt" as CFString
      return AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
    default:
      return false
    }
  }

  /// INTERACTIVE. Opens the matching System Settings pane.
  public static func openSettings(_ capability: String) {
    #if canImport(AppKit)
      let pane =
        capability.hasPrefix("screen") ? "Privacy_ScreenCapture" : "Privacy_Accessibility"
      if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)") {
        NSWorkspace.shared.open(url)
      }
    #endif
  }
}
