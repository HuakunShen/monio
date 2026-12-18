import AppKit
import MonioHostClient
import XCTest

@testable import MonioStudio

@MainActor
final class TrajectoryControllerTests: XCTestCase {
  private var client: CountingClient!
  private var controller: TrajectoryController!

  override func setUp() async throws {
    client = CountingClient()
    controller = TrajectoryController()
    controller.clientProvider = { [client] in client }
  }

  func testAppearingMakesNoCall() async throws {
    controller.onAppear()
    try await Task.sleep(nanoseconds: 80_000_000)
    XCTAssertEqual(client.calls, [])
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertEqual(controller.badgeText, "Trajectory idle")
    XCTAssertNil(controller.trajectoryId)
    XCTAssertTrue(controller.canStart)
    XCTAssertTrue(controller.canRefresh)
    XCTAssertFalse(controller.canStop)
    XCTAssertFalse(controller.canExport)
    XCTAssertFalse(controller.canDiscard)
  }

  func testStartPollStopExportLifecycleAndPayloads() async throws {
    controller.includeScreenshots = false
    controller.includeTrees = true
    controller.maxTurns = 42
    controller.maxBytes = 128_000
    client.trajExportDir = "/tmp/monio-traj-test"

    await controller.start()
    XCTAssertEqual(client.calls, ["session.open", "trajectory.start"])
    let openParams = try XCTUnwrap(client.paramsOf("session.open"))
    XCTAssertEqual(openParams["purpose"] as? String, "trajectory")
    XCTAssertEqual(openParams["hostId"] as? String, "hostA")
    XCTAssertEqual(openParams["protocolVersion"] as? String, monioProtocolVersion)
    XCTAssertEqual(Set(openParams["request"] as? [String] ?? []), ["artifact.export", "trajectory.record"])

    let startParams = try XCTUnwrap(client.paramsOf("trajectory.start"))
    let startOpts = try XCTUnwrap(startParams["options"] as? [String: String])
    XCTAssertEqual(startOpts["screenshots"], "none")
    XCTAssertEqual(startOpts["tree"], "inline")
    XCTAssertEqual(startOpts["typedText"], "lengthOnly")
    XCTAssertEqual(startParams["maxTurns"] as? Int, 42)
    XCTAssertEqual(startParams["maxBytes"] as? Int, 128_000)

    XCTAssertEqual(controller.phase, .recording)
    XCTAssertEqual(controller.badgeText, "Recording turns")
    XCTAssertEqual(controller.trajectoryId, client.trajId)
    XCTAssertEqual(controller.hostState, "active")
    XCTAssertEqual(controller.limits, TrajectoryLimitsInfo(maxTurns: 42, maxBytes: 128_000))
    XCTAssertTrue(controller.canStop)
    XCTAssertTrue(controller.canExport)
    XCTAssertTrue(controller.canDiscard)
    XCTAssertFalse(controller.canStart)

    // Poll updates turns, bytes, droppedTurns, screenshotsDroppedFrom, and recoverable list.
    client.trajTurns = 4
    client.trajDroppedTurns = 1
    client.trajBytes = 24_576
    client.trajScreenshotsDroppedFrom = 3
    client.trajRecoverable = [["trajId": "deadbeef01020304", "kind": "recoverable", "complete": false]]
    await controller.poll()
    XCTAssertEqual(client.calls.last, "trajectory.state")
    XCTAssertEqual(client.paramsOf("trajectory.state")?["trajId"] as? String, client.trajId)
    XCTAssertEqual(controller.turnCount, 4)
    XCTAssertEqual(controller.droppedTurns, 1)
    XCTAssertEqual(controller.bytesUsed, 24_576)
    XCTAssertEqual(controller.screenshotsDroppedFrom, 3)
    XCTAssertEqual(
      controller.recoverablePartials,
      [RecoverableTrajectory(trajId: "deadbeef01020304", kind: "recoverable", complete: false)])

    // Stop transitions to .stopped (unexported) while retaining trajectoryId for Export or Discard.
    await controller.stop()
    XCTAssertEqual(client.calls.last, "trajectory.stop")
    XCTAssertEqual(client.paramsOf("trajectory.stop")?["trajId"] as? String, client.trajId)
    XCTAssertEqual(controller.phase, .stopped)
    XCTAssertEqual(controller.badgeText, "Stopped (unexported)")
    XCTAssertEqual(controller.trajectoryId, client.trajId)
    XCTAssertFalse(controller.canStop)
    XCTAssertTrue(controller.canExport)
    XCTAssertTrue(controller.canDiscard)

    // Export sends trajectory.export and records the exported folder path.
    await controller.export()
    XCTAssertEqual(client.calls.last, "trajectory.export")
    XCTAssertEqual(client.paramsOf("trajectory.export")?["trajId"] as? String, client.trajId)
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertEqual(controller.badgeText, "Trajectory idle")
    XCTAssertNil(controller.trajectoryId)
    XCTAssertEqual(controller.exportedPath, "/tmp/monio-traj-test/\(client.trajId).traj")
    XCTAssertEqual(controller.exportedManifestPath, "/tmp/monio-traj-test/\(client.trajId).traj/trajectory.json")
    XCTAssertFalse(controller.canExport)
    XCTAssertFalse(controller.canDiscard)
  }

  func testStartAndDiscardClearsActiveAndStoppedTrajectory() async throws {
    // Discard while active
    await controller.start()
    XCTAssertEqual(controller.phase, .recording)
    let id = try XCTUnwrap(controller.trajectoryId)
    await controller.discard()
    XCTAssertEqual(client.calls.last, "trajectory.discard")
    XCTAssertEqual(client.paramsOf("trajectory.discard")?["trajId"] as? String, id)
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertNil(controller.trajectoryId)
    XCTAssertEqual(controller.turnCount, 0)
    XCTAssertEqual(controller.bytesUsed, 0)

    // Discard after stop
    await controller.start()
    await controller.stop()
    XCTAssertEqual(controller.phase, .stopped)
    await controller.discard()
    XCTAssertEqual(client.calls.suffix(2), ["trajectory.stop", "trajectory.discard"])
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertNil(controller.trajectoryId)
  }

  func testIdleRefreshStateCallsWithoutTrajIdAndLoadsRecoverablePartials() async throws {
    client.trajRecoverable = [["trajId": "0011223344556677", "kind": "recoverable", "complete": false]]
    await controller.refreshState()
    XCTAssertEqual(client.calls, ["session.open", "trajectory.state"])
    XCTAssertNil(client.paramsOf("trajectory.state")?["trajId"])
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertEqual(controller.recoverablePartials.map(\.trajId), ["0011223344556677"])
    XCTAssertEqual(controller.adoptPartialPolicy, "notSupported")
  }

  func testStopWithRetainNoneClearsTrajectoryIdImmediately() async throws {
    client.trajRetainNone = true
    await controller.start()
    await controller.stop()
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertNil(controller.trajectoryId)
    XCTAssertFalse(controller.canExport)
    XCTAssertFalse(controller.canDiscard)
  }

  func testTypedRefusalMappingForAllRequiredReasons() async {
    let sessionDeniedCases: [(String, String)] = [
      ("notCompiledIn", "notCompiledIn"),
      ("notGranted", "notGranted"),
      ("storageUnavailable", "storageUnavailable"),
    ]
    for (reason, expectedReason) in sessionDeniedCases {
      let c = CountingClient()
      c.deniedReasons = ["trajectory.record": reason]
      let ctl = TrajectoryController()
      ctl.clientProvider = { c }
      await ctl.start()
      XCTAssertEqual(ctl.phase, .idle)
      XCTAssertEqual(ctl.refusal?.code, "notAuthorized")
      XCTAssertEqual(ctl.refusal?.reason, expectedReason)
      XCTAssertEqual(ctl.refusal?.text, RefusalText.describe(code: "notAuthorized", reason: expectedReason))
      XCTAssertEqual(c.count("trajectory.start"), 0, "denied session must not reach trajectory.start")
    }

    // Export denied when artifact.export is withheld from session.open
    do {
      let c = CountingClient()
      c.deniedReasons = ["artifact.export": "notGranted"]
      let ctl = TrajectoryController()
      ctl.clientProvider = { c }
      await ctl.start()
      XCTAssertEqual(ctl.phase, .recording)
      await ctl.export()
      XCTAssertEqual(ctl.refusal?.code, "notAuthorized")
      XCTAssertEqual(ctl.refusal?.reason, "notGranted")
      XCTAssertEqual(ctl.refusal?.text, RefusalText.describe(code: "notAuthorized", reason: "notGranted"))
      XCTAssertEqual(c.count("trajectory.export"), 0)
      XCTAssertEqual(ctl.phase, .recording, "failed export preserves active trajectory")
    }

    // Direct RPC failures: alreadyActive, exportDenied, hostRestarted, notCompiledIn, storageUnavailable
    let rpcCases: [(String, String, MonioHostError)] = [
      ("trajectory.start", "notCompiledIn", hostError("unsupported", "notCompiledIn")),
      ("trajectory.start", "storageUnavailable", hostError("internal", "storageUnavailable")),
      ("trajectory.start", "alreadyActive", hostError("busy", "alreadyActive")),
      ("trajectory.export", "exportDenied", hostError("notAuthorized", "exportDenied")),
      ("trajectory.state", "hostRestarted", hostError("stopped", "hostRestarted")),
    ]
    for (method, expectedReason, err) in rpcCases {
      let c = CountingClient()
      let ctl = TrajectoryController()
      ctl.clientProvider = { c }
      if method != "trajectory.start" {
        await ctl.start()
        XCTAssertEqual(ctl.phase, .recording)
      }
      c.failures[method] = err
      switch method {
      case "trajectory.start": await ctl.start()
      case "trajectory.export": await ctl.export()
      case "trajectory.state": await ctl.refreshState()
      default: XCTFail("unexpected method \(method)")
      }
      XCTAssertEqual(ctl.refusal?.code, err.code)
      XCTAssertEqual(ctl.refusal?.reason, expectedReason)
      XCTAssertEqual(ctl.refusal?.text, RefusalText.describe(code: err.code, reason: expectedReason))
      if expectedReason == "exportDenied" {
        XCTAssertEqual(ctl.phase, .recording, "exportDenied must not discard active trajectory")
        XCTAssertNotNil(ctl.trajectoryId)
      }
      if expectedReason == "hostRestarted" {
        XCTAssertEqual(ctl.phase, .idle, "hostRestarted clears stale active state")
        XCTAssertNil(ctl.trajectoryId)
      }
    }
  }

  func testHostDroppedClearsActiveTrajectoryStateCleanly() async throws {
    await controller.start()
    client.trajTurns = 3
    client.trajBytes = 1024
    client.trajDroppedTurns = 1
    await controller.poll()
    XCTAssertEqual(controller.phase, .recording)
    XCTAssertNotNil(controller.trajectoryId)
    XCTAssertEqual(controller.turnCount, 3)

    controller.hostDropped()
    XCTAssertEqual(controller.phase, .idle)
    XCTAssertNil(controller.trajectoryId)
    XCTAssertEqual(controller.turnCount, 0)
    XCTAssertEqual(controller.droppedTurns, 0)
    XCTAssertEqual(controller.bytesUsed, 0)
    XCTAssertNil(controller.limits)
    XCTAssertTrue(controller.recoverablePartials.isEmpty)
    XCTAssertNotNil(controller.droppedNote)

    let beforeOpens = client.count("session.open")
    await controller.start()
    XCTAssertEqual(client.count("session.open"), beforeOpens + 1, "opens a fresh session after host drop")
  }

  func testStudioStateHostRestartDropsTrajectorySessionAndClearsState() async throws {
    let rig = HostRig(synthetic: true, helper: true)
    defer { rig.cleanup() }
    await rig.model.start()
    let state = StudioState(page: .trajectory, recordLaunch: false, host: rig.model)
    await state.trajectory.start()
    XCTAssertEqual(state.trajectory.phase, .recording)
    XCTAssertNotNil(state.trajectory.trajectoryId)

    await rig.model.restartHost()
    XCTAssertEqual(state.trajectory.phase, .idle)
    XCTAssertNil(state.trajectory.trajectoryId)
    XCTAssertNotNil(state.trajectory.droppedNote)
  }

  func testTrajectoryPageRendersCleanlyInLightAndDark() async throws {
    let out = makeTempDir("traj-render")
    defer { try? FileManager.default.removeItem(at: out) }
    let rig = HostRig(synthetic: true, helper: true)
    defer { rig.cleanup() }
    await rig.model.start()

    let state = StudioState(page: .trajectory, recordLaunch: false, host: rig.model)
    rig.client.trajTurns = 5
    rig.client.trajDroppedTurns = 1
    rig.client.trajBytes = 12_345
    rig.client.trajRecoverable = [["trajId": "0123456789abcdef", "kind": "recoverable", "complete": false]]
    await state.trajectory.start()
    await state.trajectory.refreshState()

    for dark in [false, true] {
      let path = out.appendingPathComponent("trajectory-\(dark ? "dark" : "light").png").path
      XCTAssertTrue(StudioRender.renderPNG(state: state, dark: dark, to: path))
      let data = try Data(contentsOf: URL(fileURLWithPath: path))
      XCTAssertEqual(Array(data.prefix(4)), [0x89, 0x50, 0x4E, 0x47], "PNG signature")
      let rep = try XCTUnwrap(NSBitmapImageRep(data: data))
      var colours = Set<UInt32>()
      let step = max(1, min(rep.pixelsWide, rep.pixelsHigh) / 40)
      for x in stride(from: 0, to: rep.pixelsWide, by: step) {
        for y in stride(from: 0, to: rep.pixelsHigh, by: step) {
          guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { continue }
          colours.insert(UInt32(c.redComponent * 31) << 10 | UInt32(c.greenComponent * 31) << 5 | UInt32(c.blueComponent * 31))
        }
      }
      XCTAssertGreaterThanOrEqual(colours.count, 6, "trajectory \(dark ? "dark" : "light") render must not be blank")
    }
  }
}
