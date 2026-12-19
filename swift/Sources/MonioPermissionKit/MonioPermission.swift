// Ported from Xross `apps/apple/Xross/Features/Permissions/SystemPermission.swift`
// (origin: Xross repo, branch dev, PERM-1). Xross-only wording, capability mapping and
// localisation were dropped; the flags and deep links are kept as they were.
//
// Nothing here performs I/O.

import Foundation

/// One macOS privacy permission a Monio app may need. Eight cases; Notifications is not
/// modelled (its status read is not free in the same way, see README).
public enum MonioPermission: String, CaseIterable, Identifiable, Sendable {
  case screenRecording
  case accessibility
  case inputMonitoring
  case microphone
  case camera
  case speechRecognition
  case fullDiskAccess
  case localNetwork

  public var id: String { rawValue }

  /// `x-apple.systempreferences:` deep link to this permission's own pane.
  /// These are the strings Xross and the POCs use; a wrong one opens the front page of
  /// System Settings silently.
  public var settingsURL: URL {
    let prefix = "x-apple.systempreferences:com.apple.preference.security?"
    let pane: String
    switch self {
    case .screenRecording: pane = "Privacy_ScreenCapture"
    case .accessibility: pane = "Privacy_Accessibility"
    case .inputMonitoring: pane = "Privacy_ListenEvent"
    case .microphone: pane = "Privacy_Microphone"
    case .camera: pane = "Privacy_Camera"
    case .speechRecognition: pane = "Privacy_SpeechRecognition"
    case .fullDiskAccess: pane = "Privacy_AllFiles"
    case .localNetwork: pane = "Privacy_LocalNetwork"
    }
    // The strings above are literals; a failure here is a programming error in this file.
    guard let url = URL(string: prefix + pane) else {
      preconditionFailure("invalid System Settings deep link for \(rawValue)")
    }
    return url
  }

  /// Whether reading this permission's status is free. Local Network has no status API:
  /// the only answer is starting a Bonjour browser, and that is the request itself.
  public var statusCheckIsFree: Bool {
    self != .localNetwork
  }

  /// Whether macOS's own status API can tell "never asked" from "refused". When false, a
  /// local note of having prompted is the only evidence (Screen Recording, Accessibility).
  public var statusDistinguishesUnasked: Bool {
    switch self {
    case .microphone, .camera, .speechRecognition, .inputMonitoring, .fullDiskAccess, .localNetwork:
      true
    case .screenRecording, .accessibility:
      false
    }
  }

  /// Whether System Settings expects the app to be added to a list by hand (`+`), rather
  /// than showing a switch that appears on its own after the first prompt.
  public var isAddedByHand: Bool {
    switch self {
    case .screenRecording, .accessibility, .inputMonitoring, .fullDiskAccess: true
    case .localNetwork, .microphone, .camera, .speechRecognition: false
    }
  }

  /// A neutral English sentence saying what the permission is for. Monio-generic: a host
  /// app that needs different wording should supply its own.
  public var purpose: String {
    switch self {
    case .screenRecording:
      "Capture the screen or a single window."
    case .accessibility:
      "Move the pointer and type into other apps on this Mac."
    case .inputMonitoring:
      "Read keyboard and pointer events while the app is running."
    case .microphone:
      "Record audio from the microphone."
    case .camera:
      "Record video from the camera."
    case .speechRecognition:
      "Transcribe speech on this device."
    case .fullDiskAccess:
      "Read files in protected locations, including other apps' data folders."
    case .localNetwork:
      "Find other devices and services on the local network."
    }
  }
}
