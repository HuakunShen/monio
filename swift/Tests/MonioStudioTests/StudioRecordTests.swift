import MonioHostClient
import XCTest

@testable import MonioStudio

@MainActor
final class RecordControllerTests: XCTestCase {
  private var dir: URL!
  private var client: CountingClient!
  private var controller: RecordController!
  private var clock = Date(timeIntervalSince1970: 1_000)

  override func setUp() async throws {
    dir = makeTempDir("j2-rec")
    client = CountingClient()
    client.recDir = writeRecording(in: dir, id: "rec1", duration: 7).path
    controller = RecordController()
    controller.clientProvider = { [client] in client }
    controller.now = { [unowned self] in self.clock }
  }

  override func tearDown() async throws { try? FileManager.default.removeItem(at: dir) }

  private func advance(_ seconds: TimeInterval) { clock = clock.addingTimeInterval(seconds) }

  func testAppearingMakesNoCall() async throws {
    controller.onAppear()
    try await Task.sleep(nanoseconds: 80_000_000)  // a task spawned by the hook would have run by now
    XCTAssertEqual(client.calls, [])
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertTrue(controller.canStart)
    XCTAssertFalse(controller.canStop)
    XCTAssertNil(controller.indicatorText)
  }

  func testFullLifecycleStartPauseResumeStopRelease() async throws {
    await controller.start()
    XCTAssertEqual(controller.phase, .recording)
    XCTAssertEqual(controller.indicatorText, "RECORDING")
    XCTAssertEqual(controller.recordingId, "rec1")
    XCTAssertEqual(controller.limits, RecordLimitsInfo(maxDurationS: 600, maxBytes: 1_000_000, minFreeBytes: 100_000))
    XCTAssertTrue(controller.simulated)
    XCTAssertEqual(
      client.calls, ["session.open", "targets.list", "targets.pick", "record.start"],
      "start opens one session, lists, approves the window and starts")
    await controller.pause()
    XCTAssertEqual(controller.phase, .paused)
    XCTAssertEqual(controller.indicatorText, "PAUSED")
    XCTAssertTrue(controller.canResume)
    await controller.resume()
    XCTAssertEqual(controller.phase, .recording)
    await controller.stop()
    XCTAssertEqual(controller.phase, .finished)
    XCTAssertEqual(Array(client.calls.suffix(4)), ["record.pause", "record.resume", "record.stop", "record.release"])
  }

  func testStopReleasesAndSummarisesTheManifest() async throws {
    await controller.start()
    await controller.stop()
    XCTAssertEqual(Array(client.calls.suffix(2)), ["record.stop", "record.release"])
    let summary = try XCTUnwrap(controller.summary)
    XCTAssertEqual(summary.path, client.recDir)
    XCTAssertEqual(summary.recordingId, "rec1")
    XCTAssertTrue(summary.complete)
    XCTAssertEqual(summary.durationSec, 7)
    XCTAssertEqual(summary.durationText, "0:07")
    XCTAssertEqual(summary.trackLines.count, 2)
    XCTAssertTrue(summary.trackLines[0].contains("320x180"))
    XCTAssertNil(summary.note)
    XCTAssertNil(controller.recordingId, "released: the host forgot it")
  }

  func testUnreadableManifestStillShowsTheRealPath() async throws {
    client.recDir = dir.appendingPathComponent("missing.rec").path
    await controller.start()
    await controller.stop()
    let summary = try XCTUnwrap(controller.summary)
    XCTAssertEqual(summary.path, client.recDir)
    XCTAssertNotNil(summary.note)
    XCTAssertFalse(summary.complete)
  }

  func testElapsedTimeCountsOnlyWhileRecording() async {
    await controller.start()
    advance(3)
    XCTAssertEqual(controller.elapsed(at: clock), 3, accuracy: 0.001)
    await controller.pause()
    advance(10)
    XCTAssertEqual(controller.elapsed(at: clock), 3, accuracy: 0.001, "paused time is not counted")
    await controller.resume()
    advance(2)
    XCTAssertEqual(controller.elapsed(at: clock), 5, accuracy: 0.001)
    XCTAssertEqual(RecordClock.format(5), "0:05")
    XCTAssertEqual(RecordClock.format(3725), "1:02:05")
  }

  func testSessionRequestsOnlyWhatTheRecordingNeeds() async throws {
    await controller.start()
    let wanted = try XCTUnwrap(client.paramsOf("session.open")?["request"] as? [String])
    XCTAssertEqual(Set(wanted), ["metadata.list", "target.select", "screen.record"])
    XCTAssertEqual(client.paramsOf("session.open")?["hostId"] as? String, "hostA")
    let again = RecordController()
    again.clientProvider = { [client] in client }
    again.includeMic = true
    await again.start()
    let micWanted = try XCTUnwrap(client.paramsOf("session.open")?["request"] as? [String])
    XCTAssertTrue(micWanted.contains("audio.mic"))
    XCTAssertFalse(micWanted.contains("audio.system"))
  }

  func testDeniedRecordCapabilityShowsTheHostsOwnReason() async {
    client.deniedReasons = ["screen.record": "indicatorMissing"]
    await controller.start()
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertEqual(controller.refusal?.reason, "indicatorMissing")
    XCTAssertTrue(controller.refusal?.text.contains("indicator") ?? false)
    XCTAssertEqual(client.count("record.start"), 0, "a denied session never reaches record.start")
    XCTAssertTrue(controller.canStart)
  }

  func testStorageUnavailableAndConsentAndAlreadyRecordingAreHumanReadable() async {
    let cases: [(MonioHostError, String)] = [
      (hostError("internal", "storageUnavailable"), "recordings folder"),
      (hostError("consentNeeded", "consentNeeded"), "System Settings"),
      (hostError("busy", "alreadyRecording"), "already running"),
      (hostError("resourceLimit", "diskLow"), "disk space"),
      (hostError("badRequest", "limitAboveCeiling"), "lowered"),
    ]
    for (error, fragment) in cases {
      let c = CountingClient()
      c.failures["record.start"] = error
      let ctl = RecordController()
      ctl.clientProvider = { c }
      await ctl.start()
      XCTAssertEqual(ctl.phase, .idle, "\(error)")
      XCTAssertTrue(ctl.refusal?.text.contains(fragment) ?? false, "\(error.reason ?? "") -> \(ctl.refusal?.text ?? "nil")")
    }
  }

  func testNoHostConnectionIsARefusalNotACrash() async {
    let none = RecordController()
    await none.start()
    XCTAssertEqual(none.phase, .idle)
    XCTAssertNotNil(none.refusal)
    XCTAssertFalse(none.hasClient)
  }

  func testOnlyStartCallsRecordStartAndOnlyOnce() async {
    await controller.start()
    await controller.pause()
    await controller.resume()
    await controller.poll()
    await controller.stop()
    XCTAssertEqual(client.count("record.start"), 1)
    await controller.start()  // a second recording is a second explicit click
    XCTAssertEqual(client.count("record.start"), 2)
  }

  func testPollNoticesAHostSideLimitEndAndReleases() async throws {
    await controller.start()
    client.recordState = "done"
    client.recordReason = "maxDuration"
    await controller.poll()
    XCTAssertEqual(controller.phase, .finished)
    XCTAssertEqual(controller.endNote, "The maximum duration was reached.")
    XCTAssertEqual(client.count("record.release"), 1)
    XCTAssertNotNil(controller.summary)
  }

  func testPollNoticesAFailedRecording() async {
    await controller.start()
    client.recordState = "failed"
    client.recordReason = "writerFailed"
    await controller.poll()
    XCTAssertEqual(controller.phase, .failed)
    XCTAssertEqual(controller.refusal?.reason, "writerFailed")
    XCTAssertTrue(controller.refusal?.text.contains("writer") ?? false)
    XCTAssertEqual(client.count("record.release"), 0, "a failed recording is not released")
  }

  func testEveryHostStateMapsToAPhase() async {
    let map: [(String, RecordPhase)] = [
      ("starting", .starting), ("recording", .recording), ("paused", .paused), ("finalizing", .stopping), ("failed", .failed),
    ]
    for (host, phase) in map {
      let c = CountingClient()
      c.recDir = client.recDir
      let ctl = RecordController()
      ctl.clientProvider = { c }
      await ctl.start()
      c.recordState = host
      await ctl.poll()
      XCTAssertEqual(ctl.phase, phase, "host state \(host)")
    }
  }

  func testHostDroppedClearsSessionRecordingAndSaysSo() async {
    await controller.start()
    controller.hostDropped()
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertNil(controller.recordingId)
    XCTAssertTrue(controller.targets.isEmpty)
    XCTAssertTrue(controller.droppedNote?.contains("recording was live") ?? false)
    let before = client.count("session.open")
    await controller.start()
    XCTAssertEqual(client.count("session.open"), before + 1, "the session is opened again after a drop")
  }

  func testButtonsFollowThePhase() async {
    XCTAssertTrue(controller.canStart && !controller.canPause && !controller.canResume && !controller.canStop)
    await controller.start()
    XCTAssertTrue(!controller.canStart && controller.canPause && !controller.canResume && controller.canStop)
    await controller.pause()
    XCTAssertTrue(!controller.canStart && !controller.canPause && controller.canResume && controller.canStop)
  }

  func testRefreshTargetsSelectsTheFirstWindow() async {
    await controller.refreshTargets()
    XCTAssertEqual(controller.targets.map(\.app), ["Notes", "Safari"])
    XCTAssertEqual(controller.selectedTarget, "hostA.t1")
    XCTAssertEqual(controller.targets.first?.label, "Notes: Draft")
    XCTAssertEqual(client.count("record.start"), 0, "listing windows never starts anything")
  }

  func testRealSourceOnlyWhenAskedAndGrantedAndHostCan() {
    let synthetic = { (want: Bool, granted: Bool, host: Bool) in RecordSourcePlan.decide(userWantsReal: want, screenRecordingGranted: granted, hostCanUseRealSource: host) }
    XCTAssertTrue(synthetic(false, true, true).isSimulated, "default is synthetic")
    XCTAssertTrue(synthetic(true, false, true).isSimulated, "no Screen Recording: synthetic")
    XCTAssertTrue(synthetic(true, true, false).isSimulated, "host cannot select it: synthetic")
    XCTAssertEqual(synthetic(true, true, true), .real)
    XCTAssertTrue(controller.sourcePlan(screenGranted: true).isSimulated, "today's host CLI cannot pick a real source")
  }

  func testSourceUnavailableReasonDistinguishesPermissionLaunchFlagAndToggle() {
    XCTAssertTrue(
      controller.sourceUnavailableReason(screenGranted: false, launchSynthetic: false)?.contains("Screen Recording") ?? false)
    XCTAssertTrue(
      controller.sourceUnavailableReason(screenGranted: true, launchSynthetic: true)?.contains("--synthetic") ?? false)
    XCTAssertNil(controller.sourceUnavailableReason(screenGranted: true, launchSynthetic: false))
    controller.wantsRealSource = true
    XCTAssertTrue(
      controller.sourceUnavailableReason(screenGranted: true, launchSynthetic: false)?.contains("command line") ?? false)
  }
}
