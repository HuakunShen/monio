// Permission row -> what the Studio row draws. Pure mapping over MonioPermissionKit's presentation.
//
// Rule that matters: "Ask" appears ONLY for `.notDetermined`. It is the explicit user action; the library
// never asks on refresh. "Open Settings" is always offered, because System Settings is the only way back out.

import Foundation
import MonioPermissionKit

enum PermissionTone: Equatable {
  case granted, blocked, pending, unreadable
}

struct PermissionRowUI: Equatable, Identifiable {
  var permission: MonioPermission
  var title: String
  var symbol: String
  var status: String
  var detail: String
  var tone: PermissionTone
  var showsAsk: Bool
  var askTitle: String
  var showsOpenSettings: Bool

  var id: String { permission.rawValue }

  static func title(for permission: MonioPermission) -> String {
    switch permission {
    case .screenRecording: "Screen Recording"
    case .accessibility: "Accessibility"
    case .inputMonitoring: "Input Monitoring"
    case .microphone: "Microphone"
    case .camera: "Camera"
    case .speechRecognition: "Speech Recognition"
    case .fullDiskAccess: "Full Disk Access"
    case .localNetwork: "Local Network"
    }
  }

  static func symbol(for permission: MonioPermission) -> String {
    switch permission {
    case .screenRecording: "rectangle.dashed.badge.record"
    case .accessibility: "accessibility"
    case .inputMonitoring: "keyboard"
    case .microphone: "mic"
    case .camera: "camera"
    case .speechRecognition: "waveform"
    case .fullDiskAccess: "internaldrive"
    case .localNetwork: "network"
    }
  }

  static func tone(for state: PermissionState) -> PermissionTone {
    switch state {
    case .granted: .granted
    case .denied: .blocked
    case .couldNotCheck: .unreadable
    case .notDetermined, .unknown, .checking: .pending
    }
  }

  static func make(permission: MonioPermission, state: PermissionState) -> PermissionRowUI {
    let row = PermissionPresentation.row(for: permission, state: state)
    return PermissionRowUI(
      permission: permission,
      title: title(for: permission),
      symbol: symbol(for: permission),
      status: row.status,
      detail: row.detail,
      tone: tone(for: state),
      showsAsk: state == .notDetermined,
      askTitle: "Ask",
      showsOpenSettings: state != .checking)
  }

  static func rows(for snapshot: PermissionSnapshot) -> [PermissionRowUI] {
    MonioPermission.allCases.map { make(permission: $0, state: snapshot[$0]) }
  }
}
