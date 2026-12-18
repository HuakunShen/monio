import Foundation
import XCTest

@testable import MonioWindowManageHelper

final class WindowManageHelperTests: XCTestCase {
  private func decode(_ data: Data) throws -> [String: Any] {
    try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
  }

  private func call(_ router: WindowManageRouter, _ obj: [String: Any]) throws -> [String: Any] {
    let data = try JSONSerialization.data(withJSONObject: obj)
    return try decode(router.route(line: data))
  }

  func testTrustedPreflightReportsWithoutPrompting() throws {
    let backend = FakeWindowManageBackend(trusted: false)
    let router = WindowManageRouter(backend: backend)
    let untrusted = try call(router, ["id": 1, "cmd": "trusted"])
    XCTAssertEqual(untrusted["id"] as? Int, 1)
    XCTAssertEqual(untrusted["accessibility"] as? Bool, false)

    backend.trusted = true
    let trusted = try call(router, ["id": 2, "cmd": "trusted"])
    XCTAssertEqual(trusted["accessibility"] as? Bool, true)
  }

  func testFocusAndSetFrameRequireAccessibilityGrant() throws {
    let backend = FakeWindowManageBackend(trusted: false)
    let router = WindowManageRouter(backend: backend)

    let focusDenied = try call(router, ["id": 1, "cmd": "focus", "windowId": "100"])
    XCTAssertEqual(focusDenied["error"] as? String, "consentNeeded")
    XCTAssertEqual(focusDenied["reason"] as? String, "accessibilityNotGranted")

    let frameDenied = try call(
      router,
      ["id": 2, "cmd": "setFrame", "windowId": "100", "frame": ["x": 10, "y": 20, "w": 400, "h": 300]]
    )
    XCTAssertEqual(frameDenied["error"] as? String, "consentNeeded")
    XCTAssertEqual(frameDenied["reason"] as? String, "accessibilityNotGranted")
    XCTAssertTrue(backend.calls.isEmpty, "untrusted commands must refuse before calling backend")
  }

  func testFocusByWindowIdAndPid() throws {
    let backend = FakeWindowManageBackend(trusted: true)
    let router = WindowManageRouter(backend: backend)

    let r1 = try call(router, ["id": 10, "cmd": "focus", "windowId": "100"])
    XCTAssertEqual(r1["op"] as? String, "focus")
    XCTAssertEqual(r1["ok"] as? Bool, true)
    XCTAssertEqual(r1["windowId"] as? String, "100")
    XCTAssertEqual(r1["pid"] as? Int, 4101)
    XCTAssertEqual(backend.windows["100"]?.focused, true)

    let r2 = try call(router, ["id": 11, "cmd": "focus", "pid": 4102])
    XCTAssertEqual(r2["ok"] as? Bool, true)
    XCTAssertEqual(r2["pid"] as? Int, 4102)
    XCTAssertEqual(r2["bundleId"] as? String, "com.monio.fixturetwo")

    let missing = try call(router, ["id": 12, "cmd": "focus"])
    XCTAssertEqual(missing["error"] as? String, "badRequest")
    XCTAssertEqual(missing["reason"] as? String, "badParams")
  }

  func testSetFrameValidatesGeometryAndUpdatesWindow() throws {
    let backend = FakeWindowManageBackend(trusted: true)
    let router = WindowManageRouter(backend: backend)

    let ok = try call(
      router,
      ["id": 20, "cmd": "setFrame", "windowId": "100", "pid": 4101, "frame": ["x": 12, "y": 34, "w": 500, "h": 350]]
    )
    XCTAssertEqual(ok["op"] as? String, "setFrame")
    XCTAssertEqual(ok["ok"] as? Bool, true)
    let f = try XCTUnwrap(ok["frame"] as? [String: Any])
    XCTAssertEqual(f["x"] as? Double, 12)
    XCTAssertEqual(f["y"] as? Double, 34)
    XCTAssertEqual(f["w"] as? Double, 500)
    XCTAssertEqual(f["h"] as? Double, 350)
    XCTAssertEqual(backend.windows["100"]?.frame, WindowManageFrame(x: 12, y: 34, w: 500, h: 350))

    for badFrame in [
      ["x": 0, "y": 0, "w": 0, "h": 100],
      ["x": 0, "y": 0, "w": 100, "h": -10],
    ] {
      let bad = try call(router, ["id": 21, "cmd": "setFrame", "windowId": "100", "frame": badFrame])
      XCTAssertEqual(bad["error"] as? String, "badRequest")
      XCTAssertEqual(bad["reason"] as? String, "badParams")
    }

    let notFound = try call(
      router,
      ["id": 22, "cmd": "setFrame", "windowId": "999", "frame": ["x": 0, "y": 0, "w": 200, "h": 100]]
    )
    XCTAssertEqual(notFound["error"] as? String, "notFound")
    XCTAssertEqual(notFound["reason"] as? String, "targetNotFound")
  }

  func testLaunchAppAndKillApp() throws {
    let backend = FakeWindowManageBackend(trusted: false)
    let router = WindowManageRouter(backend: backend)

    // Launch/kill do not require AX trust.
    let launched = try call(router, ["id": 30, "cmd": "launchApp", "bundleId": "com.example.App"])
    XCTAssertEqual(launched["op"] as? String, "launchApp")
    XCTAssertEqual(launched["ok"] as? Bool, true)
    XCTAssertEqual(launched["launched"] as? Bool, true)
    let newPid = try XCTUnwrap(launched["pid"] as? Int)

    let killed = try call(router, ["id": 31, "cmd": "killApp", "pid": newPid, "force": true])
    XCTAssertEqual(killed["op"] as? String, "killApp")
    XCTAssertEqual(killed["ok"] as? Bool, true)
    XCTAssertEqual(killed["terminated"] as? Bool, true)

    let missingLaunch = try call(router, ["id": 32, "cmd": "launchApp"])
    XCTAssertEqual(missingLaunch["error"] as? String, "badRequest")

    let missingKill = try call(router, ["id": 33, "cmd": "killApp", "pid": newPid])
    XCTAssertEqual(missingKill["error"] as? String, "notFound")
  }

  func testLineSplitterAndMalformedInput() throws {
    var splitter = LineSplitter(maxLine: 16)
    let items = splitter.feed(Data("{\"id\":1}\n12345678901234567890\n{\"id\":2}\r\n".utf8))
    XCTAssertEqual(items.count, 3)
    XCTAssertEqual(items[1], .tooLong)

    let router = WindowManageRouter(backend: FakeWindowManageBackend())
    let unknown = try call(router, ["id": 40, "cmd": "bogus"])
    XCTAssertEqual(unknown["error"] as? String, "unsupported")
    let badJson = try decode(router.route(line: Data("not json".utf8)))
    XCTAssertEqual(badJson["error"] as? String, "badRequest")
  }
}
