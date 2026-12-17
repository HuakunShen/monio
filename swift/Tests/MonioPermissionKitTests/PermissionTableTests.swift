import Foundation
import XCTest

@testable import MonioPermissionKit

final class PermissionTableTests: XCTestCase {
  func testEightPermissionsAreModelled() {
    XCTAssertEqual(MonioPermission.allCases.count, 8)
  }

  func testSettingsURLTableForAllCases() {
    let expected: [MonioPermission: String] = [
      .screenRecording: "Privacy_ScreenCapture",
      .accessibility: "Privacy_Accessibility",
      .inputMonitoring: "Privacy_ListenEvent",
      .microphone: "Privacy_Microphone",
      .camera: "Privacy_Camera",
      .speechRecognition: "Privacy_SpeechRecognition",
      .fullDiskAccess: "Privacy_AllFiles",
      .localNetwork: "Privacy_LocalNetwork",
    ]
    XCTAssertEqual(expected.count, MonioPermission.allCases.count)
    for permission in MonioPermission.allCases {
      XCTAssertEqual(
        permission.settingsURL.absoluteString,
        "x-apple.systempreferences:com.apple.preference.security?\(expected[permission]!)",
        "\(permission)")
    }
  }

  func testEverySettingsURLUsesThePrivacyPrefix() {
    for permission in MonioPermission.allCases {
      XCTAssertTrue(
        permission.settingsURL.absoluteString.hasPrefix(
          "x-apple.systempreferences:com.apple.preference.security?Privacy_"),
        "\(permission)")
    }
  }

  func testOnlyLocalNetworkHasNoFreeStatusCheck() {
    for permission in MonioPermission.allCases {
      XCTAssertEqual(permission.statusCheckIsFree, permission != .localNetwork, "\(permission)")
    }
  }

  func testAddedByHandTable() {
    let byHand: Set<MonioPermission> = [.screenRecording, .accessibility, .inputMonitoring, .fullDiskAccess]
    for permission in MonioPermission.allCases {
      XCTAssertEqual(permission.isAddedByHand, byHand.contains(permission), "\(permission)")
    }
  }

  func testStatusDistinguishesUnaskedTable() {
    let distinguishes: Set<MonioPermission> = [
      .microphone, .camera, .speechRecognition, .inputMonitoring, .fullDiskAccess, .localNetwork,
    ]
    for permission in MonioPermission.allCases {
      XCTAssertEqual(
        permission.statusDistinguishesUnasked, distinguishes.contains(permission), "\(permission)")
    }
  }

  func testPurposesAreNonEmptyNeutralAndNotXross() {
    for permission in MonioPermission.allCases {
      XCTAssertFalse(permission.purpose.isEmpty, "\(permission)")
      XCTAssertFalse(permission.purpose.localizedCaseInsensitiveContains("xross"), "\(permission)")
    }
  }

  func testRawValuesAreStableIdentifiers() {
    XCTAssertEqual(
      MonioPermission.allCases.map(\.rawValue),
      [
        "screenRecording", "accessibility", "inputMonitoring", "microphone", "camera",
        "speechRecognition", "fullDiskAccess", "localNetwork",
      ])
  }
}

final class PermissionPresentationTests: XCTestCase {
  func testGrantedRowHasNoActionButHasRevoke() {
    let row = PermissionPresentation.row(for: .camera, state: .granted)
    XCTAssertEqual(row.status, "Allowed")
    XCTAssertEqual(row.indicator, .ready)
    XCTAssertNil(row.actionTitle)
    XCTAssertEqual(row.revokeTitle, "Turn Off…")
  }

  func testDeniedRowOpensSettingsAndNeedsAttention() {
    let row = PermissionPresentation.row(for: .accessibility, state: .denied)
    XCTAssertEqual(row.status, "Denied")
    XCTAssertEqual(row.indicator, .attention)
    XCTAssertEqual(row.actionTitle, "Open Settings")
    XCTAssertNil(row.revokeTitle)
  }

  func testNotDeterminedRowOffersAllow() {
    let row = PermissionPresentation.row(for: .microphone, state: .notDetermined)
    XCTAssertEqual(row.status, "Not asked")
    XCTAssertEqual(row.indicator, .neutral)
    XCTAssertEqual(row.actionTitle, "Allow…")
  }

  func testUnknownRowOffersCheck() {
    let row = PermissionPresentation.row(for: .camera, state: .unknown)
    XCTAssertEqual(row.status, "Not checked")
    XCTAssertEqual(row.actionTitle, "Check")
  }

  func testUnknownLocalNetworkSaysItAsksMacOS() {
    let row = PermissionPresentation.row(for: .localNetwork, state: .unknown)
    XCTAssertTrue(row.detail.contains("asks macOS"))
  }

  func testCheckingRowHasNoActionAndIsNeverANo() {
    let row = PermissionPresentation.row(for: .camera, state: .checking)
    XCTAssertEqual(row.status, "Checking…")
    XCTAssertEqual(row.indicator, .checking)
    XCTAssertNil(row.actionTitle)
  }

  func testCouldNotCheckShowsReasonAndTryAgain() {
    let row = PermissionPresentation.row(
      for: .localNetwork, state: .couldNotCheck("Probe timed out."))
    XCTAssertEqual(row.status, "Couldn’t check")
    XCTAssertEqual(row.detail, "Probe timed out.")
    XCTAssertEqual(row.actionTitle, "Try Again")
  }

  func testCouldNotCheckFullDiskAccessOpensSettingsInstead() {
    let row = PermissionPresentation.row(
      for: .fullDiskAccess, state: .couldNotCheck("unreadable"))
    XCTAssertEqual(row.actionTitle, "Open Settings")
  }

  func testEveryStateGivesARowWithAKey() {
    let states: [PermissionState] = [
      .granted, .denied, .notDetermined, .unknown, .checking, .couldNotCheck("x"),
    ]
    for state in states {
      let row = PermissionPresentation.row(for: .screenRecording, state: state)
      XCTAssertFalse(row.statusKey.isEmpty)
      XCTAssertFalse(row.status.isEmpty)
    }
  }
}

final class PermissionSummaryTests: XCTestCase {
  private func snapshot(_ states: [MonioPermission: PermissionState]) -> PermissionSnapshot {
    PermissionSnapshot(states: states)
  }

  func testAllGrantedSummary() {
    var states: [MonioPermission: PermissionState] = [:]
    for permission in MonioPermission.allCases { states[permission] = .granted }
    let summary = PermissionSummary.make(from: snapshot(states))
    XCTAssertEqual(summary.title, "All permissions allowed")
    XCTAssertEqual(summary.indicator, .ready)
    XCTAssertEqual(summary.issueCount, 0)
    XCTAssertEqual(summary.grantedCount, 8)
  }

  func testOneDeniedIsSingularTitle() {
    let summary = PermissionSummary.make(from: snapshot([.camera: .denied]))
    XCTAssertEqual(summary.title, "1 permission is blocked")
    XCTAssertEqual(summary.issueCount, 1)
    XCTAssertEqual(summary.indicator, .attention)
  }

  func testTwoDeniedIsPluralTitle() {
    let summary = PermissionSummary.make(from: snapshot([.camera: .denied, .microphone: .denied]))
    XCTAssertEqual(summary.title, "2 permissions are blocked")
    XCTAssertEqual(summary.issueCount, 2)
  }

  func testNotAskedIsNotAnIssue() {
    let summary = PermissionSummary.make(from: snapshot([.camera: .notDetermined, .microphone: .unknown]))
    XCTAssertEqual(summary.issueCount, 0)
    XCTAssertEqual(summary.title, "0 of 8 permissions allowed")
  }

  func testCheckingWinsOverDenials() {
    let summary = PermissionSummary.make(from: snapshot([.camera: .checking, .microphone: .denied]))
    XCTAssertEqual(summary.title, "Checking permissions")
    XCTAssertEqual(summary.indicator, .checking)
    XCTAssertEqual(summary.issueCount, 0)
  }

  func testPartialGrantCountsAllowed() {
    let summary = PermissionSummary.make(from: snapshot([.camera: .granted, .microphone: .granted]))
    XCTAssertEqual(summary.title, "2 of 8 permissions allowed")
    XCTAssertEqual(summary.grantedCount, 2)
    XCTAssertEqual(summary.totalCount, 8)
  }

  func testEmptySnapshotIsQuiet() {
    let summary = PermissionSummary.make(from: PermissionSnapshot())
    XCTAssertEqual(summary.issueCount, 0)
    XCTAssertEqual(summary.grantedCount, 0)
  }
}

@MainActor
final class SystemPermissionProbeTests: XCTestCase {
  private var suiteName: String!
  private var defaults: UserDefaults!

  override func setUp() {
    super.setUp()
    suiteName = "MonioPermissionKitProbeTests-\(UUID().uuidString)"
    defaults = UserDefaults(suiteName: suiteName)!
  }

  override func tearDown() {
    defaults.removePersistentDomain(forName: suiteName)
    super.tearDown()
  }

  func testFullDiskAccessMissingDatabaseIsCouldNotCheckNotDenied() {
    let missing = URL(fileURLWithPath: "/nonexistent-monio-test-root/TCC.db")
    let probe = SystemPermissionProbe(defaults: defaults, tccDatabaseURL: missing)
    let state = probe.readFreeStatus(for: .fullDiskAccess)
    guard case .couldNotCheck = state else {
      return XCTFail("a failed FDA read must not be reported as denied: \(state)")
    }
  }

  func testFullDiskAccessReadableFileIsGranted() {
    // A file that exists and is readable in the checkout; the probe only opens it.
    let readable = URL(fileURLWithPath: #filePath)
      .deletingLastPathComponent()
      .deletingLastPathComponent()
      .deletingLastPathComponent()
      .appendingPathComponent("Package.swift")
    let probe = SystemPermissionProbe(defaults: defaults, tccDatabaseURL: readable)
    XCTAssertEqual(probe.readFreeStatus(for: .fullDiskAccess), .granted)
  }

  func testLocalNetworkIsNeverReadFree() {
    let probe = SystemPermissionProbe(defaults: defaults)
    XCTAssertEqual(probe.readFreeStatus(for: .localNetwork), .unknown)
    XCTAssertNil(probe.readFreeStatuses()[.localNetwork])
  }
}
