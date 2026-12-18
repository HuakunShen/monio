import MonioPermissionKit
import MonioPicker
import XCTest

@testable import MonioStudio

final class PageRoutingTests: XCTestCase {
  // Ten pages: Trajectory after Edit, Command-1...9 and Command-0 for About.
  func testTenPagesInOrder() {
    XCTAssertEqual(
      StudioPage.allCases.map(\.rawValue),
      ["overview", "permissions", "capture", "record", "edit", "trajectory", "sources", "obs", "mcp", "about"])
  }

  func testShortcutDigitsAreOneThroughNineThenZero() {
    XCTAssertEqual(StudioPage.allCases.map(\.shortcutDigit), [1, 2, 3, 4, 5, 6, 7, 8, 9, 0])
    XCTAssertEqual(StudioPage.allCases.map(\.shortcutCharacter), ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"])
  }

  func testShortcutMapsToPageAndBack() {
    for page in StudioPage.allCases {
      XCTAssertEqual(StudioPage.page(forShortcut: page.shortcutCharacter), page)
    }
    XCTAssertEqual(StudioPage.page(forShortcut: "2"), .permissions)
    XCTAssertEqual(StudioPage.page(forShortcut: "6"), .trajectory)
    XCTAssertEqual(StudioPage.page(forShortcut: "0"), .about)
  }

  func testShortcutOutsideRangeIsNil() {
    XCTAssertNil(StudioPage.page(forShortcut: "a"))
    XCTAssertEqual(StudioPage.page(forShortcut: "4"), .record)
    XCTAssertNil(StudioPage.page(forShortcut: "x"))
    XCTAssertNil(StudioPage.page(forShortcut: "-"))
  }

  func testOptionsParsePageAppearanceAndRender() {
    let o = StudioOptions.parse(["monio-studio", "--page", "trajectory", "--appearance", "dark", "--render-png", "/x/a.png"])
    XCTAssertEqual(o.page, .trajectory)
    XCTAssertTrue(o.dark)
    XCTAssertTrue(o.appearanceGiven)
    XCTAssertEqual(o.renderPNG, "/x/a.png")
  }

  func testOptionsIgnoreUnknownPageAndKeepDefaults() {
    let o = StudioOptions.parse(["monio-studio", "--page", "nope", "--auto-quit-seconds", "3", "--print-window-id"])
    XCTAssertEqual(o.page, .overview)
    XCTAssertFalse(o.appearanceGiven)
    XCTAssertEqual(o.autoQuitSeconds, 3)
    XCTAssertTrue(o.printWindowID)
  }
}

final class PermissionRowMappingTests: XCTestCase {
  func testAskOnlyForNotDetermined() {
    let states: [PermissionState] = [
      .unknown, .checking, .granted, .denied, .notDetermined, .couldNotCheck("x"),
    ]
    for state in states {
      let row = PermissionRowUI.make(permission: .camera, state: state)
      XCTAssertEqual(row.showsAsk, state == .notDetermined, "state \(state)")
    }
  }

  func testOpenSettingsOfferedExceptWhileChecking() {
    XCTAssertTrue(PermissionRowUI.make(permission: .accessibility, state: .denied).showsOpenSettings)
    XCTAssertTrue(PermissionRowUI.make(permission: .accessibility, state: .granted).showsOpenSettings)
    XCTAssertFalse(PermissionRowUI.make(permission: .accessibility, state: .checking).showsOpenSettings)
  }

  func testToneAndStatusText() {
    XCTAssertEqual(PermissionRowUI.make(permission: .microphone, state: .granted).tone, .granted)
    XCTAssertEqual(PermissionRowUI.make(permission: .microphone, state: .granted).status, "Allowed")
    XCTAssertEqual(PermissionRowUI.make(permission: .microphone, state: .denied).tone, .blocked)
    XCTAssertEqual(PermissionRowUI.make(permission: .microphone, state: .notDetermined).status, "Not asked")
    XCTAssertEqual(PermissionRowUI.make(permission: .fullDiskAccess, state: .couldNotCheck("r")).tone, .unreadable)
    XCTAssertEqual(PermissionRowUI.make(permission: .fullDiskAccess, state: .couldNotCheck("r")).detail, "r")
  }

  func testRowsCoverEveryPermissionInOrder() {
    let rows = PermissionRowUI.rows(for: PermissionSnapshot(states: [.camera: .granted]))
    XCTAssertEqual(rows.map(\.permission), MonioPermission.allCases)
    XCTAssertEqual(rows.first { $0.permission == .camera }?.tone, .granted)
    XCTAssertEqual(rows.first { $0.permission == .screenRecording }?.status, "Not checked")
  }

  func testEveryPermissionHasTitleAndSymbol() {
    for permission in MonioPermission.allCases {
      XCTAssertFalse(PermissionRowUI.title(for: permission).isEmpty)
      XCTAssertFalse(PermissionRowUI.symbol(for: permission).isEmpty)
    }
  }
}

final class MCPConfigTests: XCTestCase {
  private func object(_ json: String) throws -> [String: Any] {
    let any = try JSONSerialization.jsonObject(with: Data(json.utf8))
    return try XCTUnwrap(any as? [String: Any])
  }

  func testStdioJSONIsValidWithCommandAndArgs() throws {
    let config = MCPConfig(runtimeDir: "/run/monio dir")
    let server = try XCTUnwrap((try object(config.stdioJSON)["mcpServers"] as? [String: Any])?["monio"] as? [String: Any])
    XCTAssertEqual(server["command"] as? String, "monio")
    XCTAssertEqual(server["args"] as? [String], ["--runtime-dir", "/run/monio dir", "mcp"])
  }

  func testHTTPJSONHasLoopbackURLAndBearerHeader() throws {
    let config = MCPConfig(runtimeDir: "/r", httpPort: 9001)
    let server = try XCTUnwrap((try object(config.httpJSON)["mcpServers"] as? [String: Any])?["monio"] as? [String: Any])
    XCTAssertEqual(server["url"] as? String, "http://127.0.0.1:9001/mcp")
    let headers = try XCTUnwrap(server["headers"] as? [String: String])
    XCTAssertTrue(try XCTUnwrap(headers["Authorization"]).hasPrefix("Bearer "))
  }

  func testToolsNarrowingAppearsInArgs() {
    let config = MCPConfig(runtimeDir: "/r", tools: ["monio_describe", "monio_list_targets"])
    XCTAssertEqual(config.stdioArgs.suffix(2), ["--tools", "monio_describe,monio_list_targets"])
    XCTAssertTrue(config.stdioCommandLine.hasSuffix("--tools monio_describe,monio_list_targets"))
  }

  func testCommandLinesQuoteOnlyWhenNeeded() {
    XCTAssertEqual(MCPConfig(runtimeDir: "/run/monio").stdioCommandLine, "monio --runtime-dir /run/monio mcp")
    XCTAssertEqual(
      MCPConfig(runtimeDir: "/a b/it's").stdioCommandLine,
      "monio --runtime-dir '/a b/it'\\''s' mcp")
    XCTAssertEqual(MCPConfig(runtimeDir: "").stdioCommandLine, "monio --runtime-dir '<RUNTIME_DIR>' mcp")
  }

  func testClaudeCodeCommands() {
    let config = MCPConfig(runtimeDir: "/r", httpPort: 8765)
    XCTAssertEqual(config.claudeCodeStdio, "claude mcp add monio -- monio --runtime-dir /r mcp")
    XCTAssertTrue(config.claudeCodeHTTP.hasPrefix("claude mcp add --transport http monio http://127.0.0.1:8765/mcp --header "))
    XCTAssertEqual(config.httpArgs, ["--runtime-dir", "/r", "mcp", "--http", "8765"])
  }

  func testNoRealTokenIsEverWritten() {
    let config = MCPConfig(runtimeDir: "/r")
    XCTAssertTrue(config.httpJSON.contains(MCPConfig.tokenPlaceholder))
    XCTAssertTrue(config.claudeCodeHTTP.contains(MCPConfig.tokenPlaceholder))
  }
}

final class HostDescribeTests: XCTestCase {
  func testParsesGroupsVersionAndLists() throws {
    let reply: [String: Any] = [
      "protocol": ["major": 0, "minor": 1],
      "build": ["version": "0.3.0"],
      "groups": [
        ["id": "core", "state": "available"],
        ["id": "screen", "state": "available", "simulated": true],
        ["id": "camera", "state": "notCompiledIn"],
        ["id": "record", "state": "backendUnavailable"],
      ],
    ]
    let summary = try XCTUnwrap(HostDescribeSummary.parse(reply))
    XCTAssertEqual(summary.version, "0.3.0")
    XCTAssertEqual(summary.available, ["core", "screen"])
    XCTAssertEqual(summary.notCompiledIn, ["camera"])
    XCTAssertEqual(summary.backendUnavailable, ["record"])
    XCTAssertTrue(summary.anySimulated)
  }

  func testRejectsAReplyWithoutGroups() {
    XCTAssertNil(HostDescribeSummary.parse(["build": ["version": "1"]]))
    XCTAssertNil(HostDescribeSummary.parse("nope"))
  }

  func testHostStateHeadlines() {
    XCTAssertEqual(HostState.notChecked.headline, "Host not checked")
    XCTAssertEqual(HostState.stopped("x").headline, "Host stopped")
    XCTAssertFalse(HostState.stopped("x").isRunning)
  }
}

final class EvidenceTests: XCTestCase {
  func testCaptureIsSimulatedWithoutScreenRecording() {
    let rows = EvidenceRow.rows(screenAllowed: false, host: .notChecked, glass: true, obsPublishing: false)
    XCTAssertEqual(rows.first { $0.name == "Region capture" }?.status, .simulated)
    XCTAssertEqual(rows.first { $0.name == "Host" }?.status, .notRun)
    XCTAssertEqual(rows.first { $0.name == "OBS Browser Source" }?.status, .notRun)
  }

  func testCaptureIsRealWhenAllowedAndHostRealWhenConnected() {
    let summary = HostDescribeSummary(version: "1", protocolMajor: 0, groups: [.init(id: "core", state: "available", simulated: false)])
    let rows = EvidenceRow.rows(screenAllowed: true, host: .running(summary), glass: false, obsPublishing: true)
    XCTAssertEqual(rows.first { $0.name == "Region capture" }?.status, .real)
    XCTAssertEqual(rows.first { $0.name == "Host" }?.status, .real)
    XCTAssertEqual(rows.first { $0.name == "OBS Browser Source" }?.status, .real)
    XCTAssertEqual(rows.first { $0.name == "Glass material" }?.status, .simulated)
  }

  func testSimulatedHostProviderIsLabelledSimulated() {
    let summary = HostDescribeSummary(version: "1", protocolMajor: 0, groups: [.init(id: "screen", state: "available", simulated: true)])
    let rows = EvidenceRow.rows(screenAllowed: true, host: .running(summary), glass: true, obsPublishing: false)
    XCTAssertEqual(rows.first { $0.name == "Host" }?.status, .simulated)
  }

  func testDragTargetPrefersAppBundle() {
    XCTAssertEqual(DragTarget.url(bundlePath: "/Apps/Studio.app", executablePath: "/Apps/Studio.app/Contents/MacOS/x").path, "/Apps/Studio.app")
    XCTAssertEqual(DragTarget.url(bundlePath: "/build/Debug", executablePath: "/build/Debug/monio-studio").path, "/build/Debug/monio-studio")
  }

  func testStaleGrantWarning() {
    let signed = RunningBundleIdentity(bundleIdentifier: "a", path: "/p", signingIdentifier: "a", teamIdentifier: "T", cdHashHex: "ab")
    let adhoc = RunningBundleIdentity(bundleIdentifier: nil, path: "/p", signingIdentifier: "x", teamIdentifier: nil, cdHashHex: "ab")
    XCTAssertNil(DragTarget.staleGrantWarning(identity: signed, changedSinceLastLaunch: false))
    XCTAssertNotNil(DragTarget.staleGrantWarning(identity: signed, changedSinceLastLaunch: true))
    XCTAssertNotNil(DragTarget.staleGrantWarning(identity: adhoc, changedSinceLastLaunch: false))
  }
}

@MainActor
final class CaptureResultTests: XCTestCase {
  private func shot(width: Int = 4, height: Int = 3, id: String = "s1") -> Shot {
    let selection = Selection(
      displayID: 1, rectInPoints: CGRect(x: 0, y: 0, width: 4, height: 3),
      rectInPixels: CGRect(x: 0, y: 0, width: 4, height: 3), kind: .region, frameID: "f")
    return Shot(
      id: id, selection: selection, pixelWidth: width, pixelHeight: height,
      bytes: Data(repeating: 0x80, count: width * height * 4), ownership: .consumer)
  }

  func testShotSurvivesTheSessionEnding() throws {
    let model = CaptureModel()
    XCTAssertTrue(model.ingest(shot: shot(), synthetic: true))
    model.sessionEnded()
    let result = try XCTUnwrap(model.latest)
    XCTAssertEqual(result.pixelWidth, 4)
    XCTAssertEqual(result.sizeText, "4 × 3 px")
    XCTAssertTrue(result.synthetic)
    XCTAssertEqual(Array(result.png.prefix(4)), [0x89, 0x50, 0x4E, 0x47], "PNG signature")
  }

  func testCancelAndFailureKeepThePreviousShot() {
    let model = CaptureModel()
    model.ingest(shot: shot(id: "first"), synthetic: false)
    model.apply(.cancelled(.userEscape), synthetic: false)
    XCTAssertEqual(model.latest?.id, "first")
    model.apply(.failed(.permissionMissing), synthetic: false)
    XCTAssertEqual(model.latest?.id, "first")
    XCTAssertEqual(model.phase, .failed("Screen Recording is not allowed for this build."))
  }

  func testNewShotReplacesOldOne() {
    let model = CaptureModel()
    model.ingest(shot: shot(id: "a"), synthetic: false)
    model.ingest(shot: shot(width: 8, height: 2, id: "b"), synthetic: false)
    XCTAssertEqual(model.latest?.id, "b")
    XCTAssertEqual(model.latest?.pixelWidth, 8)
  }

  func testBadByteCountFailsWithoutClearingState() {
    let model = CaptureModel()
    model.ingest(shot: shot(id: "ok"), synthetic: false)
    let bad = Shot(
      id: "bad", selection: shot().selection, pixelWidth: 10, pixelHeight: 10,
      bytes: Data(count: 7), ownership: .consumer)
    XCTAssertFalse(model.ingest(shot: bad, synthetic: false))
    XCTAssertEqual(model.latest?.id, "ok")
  }
}
