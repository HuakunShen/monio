// The About / Evidence page: which parts of what Studio shows are REAL, SIMULATED or NOT RUN right now.

import Foundation
import MonioPermissionKit

enum EvidenceStatus: String, Equatable {
  case real = "REAL"
  case simulated = "SIMULATED"
  case notRun = "NOT RUN"
}

struct EvidenceRow: Equatable, Identifiable {
  var name: String
  var status: EvidenceStatus
  var note: String
  var id: String { name }

  /// - Parameters:
  ///   - screenAllowed: Screen Recording is granted, so the capture page uses ScreenCaptureKit.
  ///   - host: the last host state.
  ///   - glass: the OS has Liquid Glass.
  ///   - obsPublishing: a Browser Source publication is running.
  static func rows(screenAllowed: Bool, host: HostState, glass: Bool, obsPublishing: Bool) -> [EvidenceRow] {
    var rows: [EvidenceRow] = []
    rows.append(EvidenceRow(
      name: "Permission status", status: .real,
      note: "Free reads through MonioPermissionKit's SystemPermissionProbe. Nothing is requested on refresh."))
    rows.append(
      screenAllowed
        ? EvidenceRow(name: "Region capture", status: .real, note: "ScreenCaptureKit frames (Screen Recording is allowed).")
        : EvidenceRow(
          name: "Region capture", status: .simulated,
          note: "Synthetic frames: Screen Recording is not allowed for this build."))
    switch host {
    case .running(let summary):
      rows.append(
        summary.anySimulated
          ? EvidenceRow(name: "Host", status: .simulated, note: "Connected; at least one available group reports a simulated provider.")
          : EvidenceRow(name: "Host", status: .real, note: "Connected and host.describe answered (monio-host \(summary.version))."))
    case .stopped(let reason):
      rows.append(EvidenceRow(name: "Host", status: .notRun, note: "Not connected: \(reason)"))
    case .notChecked, .checking, .starting:
      rows.append(EvidenceRow(name: "Host", status: .notRun, note: "Not started yet. Start it on Overview."))
    case .binaryNotFound:
      rows.append(EvidenceRow(name: "Host", status: .notRun, note: "No monio-host binary: set MONIO_HOST_BIN or bundle it in Contents/Helpers."))
    case .dropped(let reason):
      rows.append(EvidenceRow(name: "Host", status: .notRun, note: "Connection dropped: \(reason)"))
    }
    rows.append(
      obsPublishing
        ? EvidenceRow(name: "OBS Browser Source", status: .real, note: "A loopback publication is running.")
        : EvidenceRow(name: "OBS Browser Source", status: .notRun, note: "Nothing is published."))
    rows.append(EvidenceRow(
      name: "Glass material", status: glass ? .real : .simulated,
      note: glass
        ? "Liquid Glass is selected on this OS. Offscreen renders do not draw it."
        : "Fallback materials (macOS 13 to 25 path)."))
    return rows
  }
}

/// What the "drag me into the list" helper drags: the `.app` bundle when there is one, else the executable.
enum DragTarget {
  static func url(bundlePath: String, executablePath: String?) -> URL {
    if bundlePath.hasSuffix(".app") { return URL(fileURLWithPath: bundlePath) }
    return URL(fileURLWithPath: executablePath ?? bundlePath)
  }

  /// Plain-words stale-grant warning for the identity card. Nil when there is nothing to say.
  static func staleGrantWarning(identity: RunningBundleIdentity, changedSinceLastLaunch: Bool) -> String? {
    if changedSinceLastLaunch {
      return "This build's signing identity changed since the last launch. A grant shown in System Settings may belong to an older build with the same name: remove it and add this one."
    }
    if identity.teamIdentifier == nil {
      return "This build has no team identifier (ad-hoc or unsigned). Every rebuild gets a new identity, so a grant given to an earlier build will not apply."
    }
    return nil
  }
}
