import AppKit
import Foundation
import XCTest

@testable import MonioPermissionKit

/// A probe that records every call. No TCC, no prompt, no window server.
@MainActor
final class FakePermissionProbe: PermissionProbing {
  var free: [MonioPermission: PermissionState] = [:]
  var requestResult: PermissionState = .granted
  /// When set, `readFreeStatus(for:)` reports `.granted` from this read onward.
  var grantOnSingleRead: Int?
  private(set) var log: [String] = []
  private(set) var requested: [MonioPermission] = []
  private(set) var settingsOpened: [MonioPermission] = []
  private(set) var singleReads = 0

  func readFreeStatuses() -> [MonioPermission: PermissionState] {
    log.append("readFreeStatuses")
    return free.filter { $0.key.statusCheckIsFree }
  }

  func readFreeStatus(for permission: MonioPermission) -> PermissionState {
    log.append("readFreeStatus:\(permission.rawValue)")
    guard permission.statusCheckIsFree else { return .unknown }
    singleReads += 1
    if let grantOnSingleRead, singleReads >= grantOnSingleRead {
      free[permission] = .granted
    }
    return free[permission] ?? .unknown
  }

  func request(_ permission: MonioPermission) async -> PermissionState {
    log.append("request:\(permission.rawValue)")
    requested.append(permission)
    return requestResult
  }

  func openSettings(for permission: MonioPermission) {
    log.append("openSettings:\(permission.rawValue)")
    settingsOpened.append(permission)
  }
}

/// Records sleeps instead of waiting, so poll tests take no real time.
final class FakePollClock: PermissionPollClock, @unchecked Sendable {
  private(set) var sleeps: [Duration] = []

  func sleep(for duration: Duration) async {
    sleeps.append(duration)
  }
}

@MainActor
final class PermissionModelTests: XCTestCase {
  private var probe: FakePermissionProbe!
  private var center: NotificationCenter!
  private var clock: FakePollClock!
  private var model: PermissionsModel!

  override func setUp() async throws {
    try await super.setUp()
    probe = FakePermissionProbe()
    center = NotificationCenter()
    clock = FakePollClock()
    model = PermissionsModel(probe: probe, notificationCenter: center, clock: clock)
  }

  func testRefreshNeverCallsRequest() {
    probe.free = [.screenRecording: .notDetermined, .microphone: .notDetermined]
    model.refresh()
    model.refresh()
    XCTAssertTrue(probe.requested.isEmpty, "refresh must never reach request(_:)")
    XCTAssertFalse(probe.log.contains { $0.hasPrefix("request:") })
  }

  func testRefreshNeverPollsLocalNetwork() {
    probe.free = [.localNetwork: .granted, .camera: .granted]
    model.refresh()
    XCTAssertEqual(model.snapshot[.localNetwork], .unknown)
    XCTAssertEqual(model.snapshot[.camera], .granted)
    XCTAssertFalse(probe.log.contains { $0.contains("localNetwork") })
  }

  func testRefreshMergesFreeStatusesIntoSnapshot() {
    probe.free = [.screenRecording: .granted, .accessibility: .denied]
    model.refresh()
    XCTAssertEqual(model.snapshot[.screenRecording], .granted)
    XCTAssertEqual(model.snapshot[.accessibility], .denied)
    XCTAssertEqual(model.snapshot[.camera], .unknown)
  }

  func testActivationNotificationTriggersExactlyOneRefresh() {
    center.post(name: NSApplication.didBecomeActiveNotification, object: nil)
    let reads = probe.log.filter { $0 == "readFreeStatuses" }.count
    XCTAssertEqual(reads, 1)
    XCTAssertTrue(probe.requested.isEmpty)
  }

  func testRefreshForOnePermissionReadsOnlyThatPermission() {
    probe.free = [.camera: .granted, .microphone: .denied]
    model.refresh(for: .camera)
    XCTAssertEqual(probe.log, ["readFreeStatus:camera"])
    XCTAssertEqual(model.snapshot[.camera], .granted)
    XCTAssertEqual(model.snapshot[.microphone], .unknown)
  }

  func testRefreshForLocalNetworkDoesNothing() {
    model.refresh(for: .localNetwork)
    XCTAssertTrue(probe.log.isEmpty)
  }

  func testRequestAccessCallsRequestOnceAndStoresResult() async {
    probe.requestResult = .denied
    await model.requestAccess(.microphone)
    XCTAssertEqual(probe.requested, [.microphone])
    XCTAssertEqual(model.snapshot[.microphone], .denied)
  }

  func testPollStopsWhenGranted() async {
    probe.grantOnSingleRead = 3
    probe.free = [.screenRecording: .notDetermined]
    let result = await model.pollForGrant(
      .screenRecording, interval: .seconds(1), duration: .seconds(30))
    XCTAssertEqual(result, .granted)
    XCTAssertEqual(clock.sleeps.count, 2, "two sleeps before the third read grants")
  }

  func testPollStopsAtDeadlineWithLastState() async {
    probe.free = [.screenRecording: .notDetermined]
    let result = await model.pollForGrant(
      .screenRecording, interval: .seconds(1), duration: .seconds(3))
    XCTAssertEqual(result, .notDetermined)
    XCTAssertEqual(clock.sleeps.count, 3)
    XCTAssertEqual(probe.singleReads, 4, "one read at start plus one after each sleep")
  }

  func testPollOfLocalNetworkDoesNotSpin() async {
    let result = await model.pollForGrant(.localNetwork, interval: .seconds(1), duration: .seconds(5))
    XCTAssertEqual(result, .unknown)
    XCTAssertTrue(clock.sleeps.isEmpty)
    XCTAssertTrue(probe.log.isEmpty)
  }

  func testSummaryCountsFromModel() {
    probe.free = [
      .screenRecording: .granted, .accessibility: .denied, .inputMonitoring: .denied,
      .microphone: .granted,
    ]
    model.refresh()
    XCTAssertEqual(model.summary.issueCount, 2)
    XCTAssertEqual(model.summary.title, "2 permissions are blocked")
  }
}

final class PermissionPromptPolicyTests: XCTestCase {
  private var suiteName: String!
  private var defaults: UserDefaults!

  override func setUp() {
    super.setUp()
    suiteName = "MonioPermissionKitTests-\(UUID().uuidString)"
    defaults = UserDefaults(suiteName: suiteName)!
  }

  override func tearDown() {
    defaults.removePersistentDomain(forName: suiteName)
    super.tearDown()
  }

  func testPromptKeyFollowsContractPattern() {
    XCTAssertEqual(
      PermissionPromptRecord.key(for: .camera), "monio.permissions.prompted.camera")
    XCTAssertEqual(
      PermissionPromptRecord.key(for: .fullDiskAccess),
      "monio.permissions.prompted.fullDiskAccess")
  }

  func testPromptRecordRoundTripsPerPermission() {
    let record = PermissionPromptRecord(defaults: defaults)
    XCTAssertFalse(record.hasPrompted(.camera))
    record.recordPrompt(.camera)
    XCTAssertTrue(record.hasPrompted(.camera))
    XCTAssertFalse(record.hasPrompted(.microphone), "records are per permission")
  }

  func testPromptRecordIsPersistedInTheInjectedStore() {
    PermissionPromptRecord(defaults: defaults).recordPrompt(.speechRecognition)
    let reopened = PermissionPromptRecord(defaults: defaults)
    XCTAssertTrue(reopened.hasPrompted(.speechRecognition))
  }

  func testSystemAuthoritativePermissionIgnoresStaleNote() {
    // Microphone reports notDetermined itself, so a note saying "prompted" must not spend the prompt.
    XCTAssertFalse(
      PermissionPromptRecord.promptIsSpent(
        .microphone, currentState: .notDetermined, hasPrompted: true))
  }

  func testSystemAuthoritativePermissionSpentWhenSystemAnswered() {
    XCTAssertTrue(
      PermissionPromptRecord.promptIsSpent(
        .microphone, currentState: .denied, hasPrompted: false))
    XCTAssertTrue(
      PermissionPromptRecord.promptIsSpent(
        .camera, currentState: .granted, hasPrompted: false))
  }

  func testOneBitPermissionDependsOnNoteOnly() {
    // Screen Recording and Accessibility report one bit, so the note is the only evidence.
    for state in [PermissionState.notDetermined, .denied, .granted] {
      XCTAssertFalse(
        PermissionPromptRecord.promptIsSpent(
          .screenRecording, currentState: state, hasPrompted: false))
      XCTAssertTrue(
        PermissionPromptRecord.promptIsSpent(
          .accessibility, currentState: state, hasPrompted: true))
    }
  }

  func testPromptIsSpentTruthTableForStatusDistinguishingPermissions() {
    let states: [PermissionState] = [.notDetermined, .denied, .granted]
    for permission in [MonioPermission.microphone, .camera, .speechRecognition, .inputMonitoring] {
      for state in states {
        for hasPrompted in [false, true] {
          let expected = state != .notDetermined
          XCTAssertEqual(
            PermissionPromptRecord.promptIsSpent(
              permission, currentState: state, hasPrompted: hasPrompted),
            expected,
            "\(permission) \(state) hasPrompted=\(hasPrompted)")
        }
      }
    }
  }

  func testPromptIsSpentForOneBitPermissionsIgnoresCurrentState() {
    for permission in [MonioPermission.screenRecording, .accessibility] {
      for state in [PermissionState.notDetermined, .denied, .granted] {
        XCTAssertFalse(
          PermissionPromptRecord.promptIsSpent(
            permission, currentState: state, hasPrompted: false))
        XCTAssertTrue(
          PermissionPromptRecord.promptIsSpent(
            permission, currentState: state, hasPrompted: true))
      }
    }
  }
}

final class IdentityLaunchRecordTests: XCTestCase {
  private var suiteName: String!
  private var defaults: UserDefaults!

  override func setUp() {
    super.setUp()
    suiteName = "MonioPermissionKitIdentityTests-\(UUID().uuidString)"
    defaults = UserDefaults(suiteName: suiteName)!
  }

  override func tearDown() {
    defaults.removePersistentDomain(forName: suiteName)
    super.tearDown()
  }

  private func identity(cdHash: String? = "aa11", identifier: String? = "one.monio.app") -> RunningBundleIdentity {
    RunningBundleIdentity(
      bundleIdentifier: identifier,
      path: "/Applications/Monio.app",
      signingIdentifier: identifier,
      teamIdentifier: nil,
      cdHashHex: cdHash)
  }

  func testNoPreviousRecordIsNotAChange() {
    let record = IdentityLaunchRecord(defaults: defaults)
    XCTAssertFalse(record.identityChangedSinceLastLaunch(identity()))
  }

  func testChangedStoredValueIsReportedAsChange() {
    let record = IdentityLaunchRecord(defaults: defaults)
    record.recordLaunch(identity())
    defaults.set("a different build", forKey: IdentityLaunchRecord.key)
    XCTAssertTrue(record.identityChangedSinceLastLaunch(identity()))
  }

  func testRecordingTheCurrentIdentityClearsTheChange() {
    let record = IdentityLaunchRecord(defaults: defaults)
    record.recordLaunch(identity(cdHash: "old"))
    XCTAssertTrue(record.identityChangedSinceLastLaunch(identity(cdHash: "new")))
    record.recordLaunch(identity(cdHash: "new"))
    XCTAssertFalse(record.identityChangedSinceLastLaunch(identity(cdHash: "new")))
  }

  func testChangedCDHashAloneCountsAsChange() {
    let record = IdentityLaunchRecord(defaults: defaults)
    record.recordLaunch(identity(cdHash: "one"))
    XCTAssertTrue(record.identityChangedSinceLastLaunch(identity(cdHash: "two")))
  }

  func testChangedBundleIdentifierCountsAsChange() {
    let record = IdentityLaunchRecord(defaults: defaults)
    record.recordLaunch(identity(identifier: "dev.example.old"))
    XCTAssertTrue(record.identityChangedSinceLastLaunch(identity(identifier: "one.monio.app")))
  }

  func testFingerprintIsStableForEqualIdentities() {
    XCTAssertEqual(identity().fingerprint, identity().fingerprint)
    XCTAssertNotEqual(identity(cdHash: "a").fingerprint, identity(cdHash: "b").fingerprint)
  }

  func testCurrentIdentityHasAPath() {
    let current = RunningBundleIdentity.current()
    XCTAssertFalse(current.path.isEmpty)
  }
}
