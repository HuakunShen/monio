import MonioHostClient
import MonioHostHandle
import XCTest

@testable import MonioStudio

@MainActor
final class HostCardStateMachineTests: XCTestCase {
  func testMissingBinaryIsATypedStateNotACrash() async {
    let rig = HostRig(withBinary: false)
    defer { rig.cleanup() }
    await rig.model.start()
    XCTAssertEqual(rig.model.state, .binaryNotFound)
    XCTAssertEqual(rig.model.state.headline, "Host binary not found")
    XCTAssertTrue(rig.factory.startedBinaries.isEmpty, "nothing was spawned")
    XCTAssertTrue(HostCardText.detail(.binaryNotFound, synthetic: false).contains("MONIO_HOST_BIN"))
  }

  func testBinaryLocatorOrderEnvThenBundleThenNil() {
    let dir = makeTempDir()
    defer { try? FileManager.default.removeItem(at: dir) }
    let envBin = makeExecutable(in: dir, name: "env-host")
    let app = dir.appendingPathComponent("A.app")
    try? FileManager.default.createDirectory(at: app.appendingPathComponent("Contents/Helpers"), withIntermediateDirectories: true)
    let bundled = makeExecutable(in: app.appendingPathComponent("Contents/Helpers"), name: "monio-host")
    XCTAssertEqual(HostBinaryLocator.hostBinary(environment: ["MONIO_HOST_BIN": envBin.path], bundleURL: app)?.path, envBin.path)
    XCTAssertEqual(HostBinaryLocator.hostBinary(environment: [:], bundleURL: app)?.path, bundled.path)
    XCTAssertNil(HostBinaryLocator.hostBinary(environment: ["MONIO_HOST_BIN": "/nope/host"], bundleURL: dir.appendingPathComponent("None.app")))
  }

  func testStartDescribesAndShowsGenerationHostIdAndVersion() async {
    let rig = HostRig()
    defer { rig.cleanup() }
    await rig.model.start()
    guard case .running(let summary) = rig.model.state else { return XCTFail("state \(rig.model.state)") }
    XCTAssertEqual(summary.version, "0.3.0")
    XCTAssertEqual(rig.model.generation, 1)
    XCTAssertEqual(rig.model.hostId, "hostA")
    XCTAssertEqual(rig.model.hostVersion, "0.2")
    XCTAssertTrue(rig.model.ownsHost)
    XCTAssertEqual(rig.client.calls, ["host.describe"])
  }

  func testGroupsShowAvailableNotCompiledInAndBackendUnavailableWithReasons() async throws {
    let rig = HostRig()
    defer { rig.cleanup() }
    await rig.model.start()
    guard case .running(let summary) = rig.model.state else { return XCTFail() }
    XCTAssertEqual(summary.available, ["core", "screen", "record"])
    XCTAssertEqual(summary.notCompiledIn, ["trajectory"])
    XCTAssertEqual(summary.backendUnavailable, ["input-hook"])
    let hook = try XCTUnwrap(summary.group("input-hook"))
    XCTAssertEqual(hook.reason, "policyMissing")
    XCTAssertTrue(HostCardText.groupLine(hook).contains("no policy"))
    XCTAssertTrue(HostCardText.groupLine(hook).contains("owner policy"), "the reason is turned into words")
  }

  func testGrantsAreOffByDefaultAndHostGetsNoGrantFlag() async {
    let rig = HostRig(synthetic: false)
    defer { rig.cleanup() }
    for capability in StudioCapabilities.all { XCTAssertFalse(rig.model.grants.isOn(capability.id), capability.id) }
    XCTAssertNil(rig.model.grants.grantArgument)
    await rig.model.start()
    XCTAssertEqual(rig.factory.startedArguments, [[]], "real mode with nothing toggled: no --grant, no --approve, no record flags")
  }

  func testEveryRiskyGrantIsLabelledWithRisk() {
    for id in ["screen.read", "screen.record", "input.hook.listen", "input.inject"] {
      let capability = StudioCapabilities.capability(id)
      XCTAssertNotNil(capability, id)
      XCTAssertFalse(capability?.risk.isEmpty ?? true, id)
    }
  }

  func testSyntheticFlagPassesSyntheticAndApproveOnlyThen() async {
    let on = HostRig(synthetic: true)
    defer { on.cleanup() }
    await on.model.start()
    XCTAssertEqual(on.factory.startedArguments.first, ["--synthetic", "--approve", "all"])
    let off = HostRig(synthetic: false)
    defer { off.cleanup() }
    await off.model.start()
    XCTAssertFalse(off.factory.startedArguments.first?.contains("--synthetic") ?? true)
    XCTAssertFalse(off.factory.startedArguments.first?.contains("--approve") ?? true)
  }

  func testTogglingGrantsPassesExactlyThoseAndRecordFlagsOnlyForRecord() async throws {
    let rig = HostRig(synthetic: true, helper: true)
    defer { rig.cleanup() }
    rig.model.grants.set("screen.read", on: true)
    rig.model.grants.set("screen.record", on: true)
    await rig.model.start()
    let args = try XCTUnwrap(rig.factory.startedArguments.first)
    let grantIndex = try XCTUnwrap(args.firstIndex(of: "--grant"))
    XCTAssertEqual(args[grantIndex + 1], "screen.read,screen.record")
    XCTAssertTrue(args.contains("--record-helper"))
    XCTAssertEqual(args[try XCTUnwrap(args.firstIndex(of: "--recordings-dir")) + 1], rig.model.paths.recordingsDir.path)
    var isDir: ObjCBool = false
    XCTAssertTrue(FileManager.default.fileExists(atPath: rig.model.paths.recordingsDir.path, isDirectory: &isDir) && isDir.boolValue)
    let mode = try FileManager.default.attributesOfItem(atPath: rig.model.paths.recordingsDir.path)[.posixPermissions] as? Int
    XCTAssertEqual(mode, 0o700, "Studio creates the recordings folder private")
  }

  func testWithoutHelperTheHostFallsBackToItsSimulatedRecorder() {
    let args = HostLaunchPlan.arguments(
      synthetic: true, grants: GrantSelection(enabled: ["screen.record"]), recordingsDir: URL(fileURLWithPath: "/r"),
      recordHelper: nil, debugIndicator: false)
    XCTAssertTrue(args.contains("--record-provider"))
    XCTAssertFalse(args.contains("--record-helper"))
    XCTAssertFalse(args.contains("--record-indicator"), "release builds pass no indicator flag; the host then reports indicatorMissing")
    let debug = HostLaunchPlan.arguments(
      synthetic: true, grants: GrantSelection(enabled: ["screen.record"]), recordingsDir: URL(fileURLWithPath: "/r"),
      recordHelper: nil, debugIndicator: true)
    XCTAssertTrue(zip(debug, debug.dropFirst()).contains { $0 == "--record-indicator" && $1 == "stderr" })
  }

  func testUnknownCapabilityCannotBeGranted() {
    var grants = GrantSelection()
    grants.set("fs.everything", on: true)
    XCTAssertTrue(grants.isEmpty)
    XCTAssertTrue(GrantSelection(enabled: ["screen.read", "bogus"]).isOn("screen.read"))
    XCTAssertFalse(GrantSelection(enabled: ["bogus"]).isOn("bogus"))
  }

  func testRuntimeDirIsPrivateAndShortEnoughForAUnixSocket() throws {
    let root = makeTempDir()
    defer { try? FileManager.default.removeItem(at: root) }
    let dir = try StudioPaths(root: root.appendingPathComponent("Monio Studio")).makeRuntimeDir(id: 99999)
    let mode = try FileManager.default.attributesOfItem(atPath: dir.path)[.posixPermissions] as? Int
    XCTAssertEqual(mode, 0o700)
    XCTAssertLessThan((dir.path + "/host.sock").utf8.count, 104)
  }

  func testRestartShowsBannerBumpsGenerationDropsSessionAndReconnects() async {
    let rig = HostRig()
    defer { rig.cleanup() }
    var drops = 0
    rig.model.onDrop { drops += 1 }
    await rig.model.start()
    let first = rig.client
    await rig.model.restartHost()
    XCTAssertEqual(rig.model.generation, 2)
    XCTAssertNotNil(rig.model.banner)
    XCTAssertTrue(rig.model.banner?.contains("restarted") ?? false)
    XCTAssertEqual(drops, 1, "one drop for one restart, even though the event and the button both report it")
    XCTAssertTrue(first.closed, "the old client is closed")
    XCTAssertTrue(rig.model.state.isRunning, "a new client reconnected and described")
    XCTAssertTrue(rig.client !== first)
    // The same event arriving late does nothing.
    rig.factory.host.fire(.restarted(generation: 2))
    await Task.yield()
    XCTAssertEqual(drops, 1)
    rig.model.dismissBanner()
    XCTAssertNil(rig.model.banner)
  }

  func testExitedEventShowsBannerAndDropsState() async {
    let rig = HostRig()
    defer { rig.cleanup() }
    var drops = 0
    rig.model.onDrop { drops += 1 }
    await rig.model.start()
    rig.factory.host.fire(.exited(status: .signaled(signal: 9)))
    for _ in 0..<50 where rig.model.banner == nil { try? await Task.sleep(nanoseconds: 20_000_000) }
    guard case .dropped = rig.model.state else { return XCTFail("state \(rig.model.state)") }
    XCTAssertEqual(drops, 1)
    XCTAssertTrue(rig.model.banner?.contains("exited") ?? false)
    XCTAssertTrue(rig.model.canStart, "the user can start again")
  }

  func testStopIsIdempotentAndDropsSessions() async {
    let rig = HostRig()
    defer { rig.cleanup() }
    var drops = 0
    rig.model.onDrop { drops += 1 }
    await rig.model.start()
    rig.model.stop()
    rig.model.stop()
    XCTAssertEqual(rig.factory.host.stopCount, 1)
    XCTAssertEqual(drops, 1)
    XCTAssertFalse(rig.model.ownsHost)
    XCTAssertEqual(rig.model.state, .stopped("stopped"))
  }

  func testStartFailureIsShownNotThrown() async {
    let rig = HostRig()
    defer { rig.cleanup() }
    rig.factory.error = HostError.startTimeout
    await rig.model.start()
    guard case .stopped(let why) = rig.model.state else { return XCTFail() }
    XCTAssertTrue(why.contains("10 s"))
    XCTAssertFalse(rig.model.ownsHost)
  }

  func testStartingTwiceWhileRunningSpawnsOnce() async {
    let rig = HostRig()
    defer { rig.cleanup() }
    await rig.model.start()
    await rig.model.start()
    XCTAssertEqual(rig.factory.startedArguments.count, 1)
  }
}

@MainActor
final class NoAutoStartTests: XCTestCase {
  /// Launching every page (as `--page X --auto-quit-seconds N` would) must make zero start calls: no recording, no
  /// trajectory, no hook. Rendering builds each page and fires its appearance hooks.
  func testLaunchingEveryPagePerformsZeroStartCalls() async throws {
    let rig = HostRig()
    defer { rig.cleanup() }
    await rig.model.start()
    let counting = rig.client
    let state = StudioState(page: .overview, recordLaunch: false, host: rig.model)
    let out = makeTempDir("j2-zero")
    defer { try? FileManager.default.removeItem(at: out) }
    for page in StudioPage.allCases {
      state.go(page)
      XCTAssertTrue(StudioRender.renderPNG(state: state, dark: false, to: out.appendingPathComponent("\(page.rawValue).png").path), page.title)
      // The appearance hooks, called directly in case the offscreen window does not deliver onAppear.
      state.record.onAppear()
      state.trajectory.onAppear()
    }
    try await Task.sleep(nanoseconds: 150_000_000)  // let any task an appearance hook spawned run
    let calls = counting.calls
    XCTAssertEqual(calls, ["host.describe"], "only the describe that Start made; got \(calls)")
    for method in calls {
      XCTAssertFalse(method.hasSuffix(".start"), method)
      XCTAssertFalse(method.hasPrefix("record."), method)
      XCTAssertFalse(method.hasPrefix("trajectory."), method)
      XCTAssertFalse(method.hasPrefix("inputhook."), method)
      XCTAssertFalse(method.hasPrefix("inputinject."), method)
      XCTAssertFalse(method.hasPrefix("session."), "no session opens by itself either")
    }
    XCTAssertEqual(counting.count("record.start"), 0)
  }

  func testStudioStateStartsNoHostByItself() {
    let rig = HostRig()
    defer { rig.cleanup() }
    _ = StudioState(page: .record, recordLaunch: false, host: rig.model)
    XCTAssertTrue(rig.factory.startedArguments.isEmpty, "creating the app state starts nothing")
    XCTAssertEqual(rig.model.state, .notChecked)
  }

  func testAutomatedFlagsDisablePanels() {
    XCTAssertTrue(StudioOptions.parse(["x", "--auto-quit-seconds", "3"]).automated)
    XCTAssertTrue(StudioOptions.parse(["x", "--render-png", "/a.png"]).automated)
    XCTAssertFalse(StudioOptions.parse(["x", "--page", "record"]).automated)
    XCTAssertTrue(StudioOptions.parse(["x", "--synthetic"]).synthetic)
  }

  func testObsPublishAndCursorHelperArguments() {
    let cursor = URL(fileURLWithPath: "/h/monio-cursor-helper")
    let args = HostLaunchPlan.arguments(
      synthetic: true, grants: GrantSelection(enabled: ["obs.publish"]), recordingsDir: URL(fileURLWithPath: "/r"),
      recordHelper: nil, cursorHelper: cursor, debugIndicator: false)
    XCTAssertTrue(args.contains("--enable-obs"))
    XCTAssertTrue(zip(args, args.dropFirst()).contains { $0 == "--cursor-helper" && $1 == cursor.path })
  }
}
