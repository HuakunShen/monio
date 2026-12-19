import Foundation
import XCTest

@testable import MonioMenuHelper

final class MenuHelperTests: XCTestCase {
  private func send(_ router: MenuRouter, _ payload: [String: Any]) -> [String: Any] {
    let data = try! JSONSerialization.data(withJSONObject: payload)
    let reply = router.route(line: data)
    return (try? JSONSerialization.jsonObject(with: reply)) as? [String: Any] ?? [:]
  }

  private func countNodes(_ items: [MenuItemDesc]) -> Int {
    items.reduce(0) { $0 + 1 + countNodes($1.children) }
  }

  private func maxTreeDepth(_ items: [MenuItemDesc], current: Int = 1) -> Int {
    var deepest = 0
    for item in items {
      deepest = max(deepest, current)
      if !item.children.isEmpty {
        deepest = max(deepest, maxTreeDepth(item.children, current: current + 1))
      }
    }
    return deepest
  }

  func testTrustedCommandReflectsBackendWithoutPrompting() {
    let backend = FakeMenuBackend(trusted: true)
    let router = MenuRouter(backend: backend)

    let r1 = send(router, ["id": 1, "cmd": "trusted"])
    XCTAssertEqual(r1["id"] as? Int, 1)
    XCTAssertEqual(r1["accessibility"] as? Bool, true)

    backend.trusted = false
    let r2 = send(router, ["id": 2, "cmd": "trusted"])
    XCTAssertEqual(r2["id"] as? Int, 2)
    XCTAssertEqual(r2["accessibility"] as? Bool, false)
    XCTAssertEqual(backend.listCallCount, 0)
    XCTAssertEqual(backend.invokeCallCount, 0)
  }

  func testListReturnsMenuHierarchyWithShortcutsAndPaths() throws {
    let backend = FakeMenuBackend(trusted: true)
    let router = MenuRouter(backend: backend)

    let replyData = router.route(line: try JSONSerialization.data(withJSONObject: ["id": 10, "cmd": "list", "pid": 100]))
    struct ListOut: Decodable {
      let id: Int64
      let menus: [MenuItemDesc]
    }
    let decoded = try JSONDecoder().decode(ListOut.self, from: replyData)
    XCTAssertEqual(decoded.id, 10)
    XCTAssertEqual(decoded.menus.map(\.title), ["File", "Edit"])

    let file = try XCTUnwrap(decoded.menus.first)
    XCTAssertEqual(file.path, ["File"])
    XCTAssertTrue(file.enabled)
    let save = try XCTUnwrap(file.children.first(where: { $0.title == "Save" }))
    XCTAssertEqual(save.path, ["File", "Save"])
    XCTAssertEqual(save.shortcut, "Cmd+S")
    XCTAssertTrue(save.enabled)

    let export = try XCTUnwrap(file.children.first(where: { $0.title == "Export..." }))
    XCTAssertFalse(export.enabled)
  }

  func testInvokeExecutesTargetAndNestedSubmenuItem() {
    let backend = FakeMenuBackend(trusted: true)
    let router = MenuRouter(backend: backend)

    let r1 = send(router, ["id": 1, "cmd": "invoke", "pid": 100, "path": ["File", "Save"]])
    XCTAssertEqual(r1["id"] as? Int, 1)
    XCTAssertEqual(r1["invoked"] as? Bool, true)
    XCTAssertEqual(r1["path"] as? [String], ["File", "Save"])
    XCTAssertEqual(r1["title"] as? String, "Save")

    let r2 = send(router, ["id": 2, "cmd": "invoke", "pid": 100, "path": ["File", "Open Recent", "document.txt"]])
    XCTAssertEqual(r2["invoked"] as? Bool, true)
    XCTAssertEqual(r2["path"] as? [String], ["File", "Open Recent", "document.txt"])
    XCTAssertEqual(r2["title"] as? String, "document.txt")

    XCTAssertEqual(backend.invokedPaths.count, 2)
    XCTAssertEqual(backend.invokedPaths[0].pid, 100)
    XCTAssertEqual(backend.invokedPaths[0].path, ["File", "Save"])
    XCTAssertEqual(backend.invokedPaths[1].path, ["File", "Open Recent", "document.txt"])
  }

  func testInvokeRefusesDisabledItemWithConflictWrongState() {
    let backend = FakeMenuBackend(trusted: true)
    let router = MenuRouter(backend: backend)

    let r = send(router, ["id": 3, "cmd": "invoke", "pid": 100, "path": ["File", "Export..."]])
    XCTAssertEqual(r["id"] as? Int, 3)
    XCTAssertEqual(r["error"] as? String, "conflict")
    XCTAssertEqual(r["reason"] as? String, "wrongState")
    XCTAssertTrue(backend.invokedPaths.isEmpty)
  }

  func testListAndInvokeRefuseMissingPidOrMissingMenuPathWithNotFound() {
    let backend = FakeMenuBackend(trusted: true)
    let router = MenuRouter(backend: backend)

    let missingAppList = send(router, ["id": 1, "cmd": "list", "pid": 9999])
    XCTAssertEqual(missingAppList["error"] as? String, "notFound")
    XCTAssertEqual(missingAppList["reason"] as? String, "targetNotFound")

    let missingAppInvoke = send(router, ["id": 2, "cmd": "invoke", "pid": 9999, "path": ["File", "Save"]])
    XCTAssertEqual(missingAppInvoke["error"] as? String, "notFound")
    XCTAssertEqual(missingAppInvoke["reason"] as? String, "targetNotFound")

    let missingItem = send(router, ["id": 3, "cmd": "invoke", "pid": 100, "path": ["File", "DoesNotExist"]])
    XCTAssertEqual(missingItem["error"] as? String, "notFound")
    XCTAssertEqual(missingItem["reason"] as? String, "targetNotFound")
    XCTAssertTrue(backend.invokedPaths.isEmpty)
  }

  func testUntrustedRefusesListAndInvokeWithConsentNeededAndNeverTouchesBackend() {
    let backend = FakeMenuBackend(trusted: false)
    let router = MenuRouter(backend: backend)

    let listResp = send(router, ["id": 5, "cmd": "list", "pid": 100])
    XCTAssertEqual(listResp["id"] as? Int, 5)
    XCTAssertEqual(listResp["error"] as? String, "consentNeeded")
    XCTAssertEqual(listResp["reason"] as? String, "accessibilityNotGranted")

    let invokeResp = send(router, ["id": 6, "cmd": "invoke", "pid": 100, "path": ["File", "Save"]])
    XCTAssertEqual(invokeResp["id"] as? Int, 6)
    XCTAssertEqual(invokeResp["error"] as? String, "consentNeeded")
    XCTAssertEqual(invokeResp["reason"] as? String, "accessibilityNotGranted")

    XCTAssertEqual(backend.listCallCount, 0)
    XCTAssertEqual(backend.invokeCallCount, 0)
  }

  func testDepthCeilingAndExplicitMaxDepthCapMenuTree() throws {
    func buildChain(depth: Int, prefix: [String] = []) -> MenuItemDesc {
      let title = "Level\(depth)"
      let path = prefix + [title]
      let children = depth < 9 ? [buildChain(depth: depth + 1, prefix: path)] : []
      return MenuItemDesc(title: title, path: path, enabled: true, shortcut: nil, children: children)
    }

    let deepRoot = buildChain(depth: 1)
    let backend = FakeMenuBackend(trusted: true, menusByPid: [200: [deepRoot]])
    let router = MenuRouter(backend: backend)

    struct ListOut: Decodable { let menus: [MenuItemDesc] }

    // Requested maxDepth=2 restricts depth to 2.
    let d2 = try JSONDecoder().decode(
      ListOut.self,
      from: router.route(line: try JSONSerialization.data(withJSONObject: ["id": 1, "cmd": "list", "pid": 200, "maxDepth": 2]))
    )
    XCTAssertEqual(maxTreeDepth(d2.menus), 2)

    // Requested maxDepth=50 is clamped to ceiling (6).
    let d50 = try JSONDecoder().decode(
      ListOut.self,
      from: router.route(line: try JSONSerialization.data(withJSONObject: ["id": 2, "cmd": "list", "pid": 200, "maxDepth": 50]))
    )
    XCTAssertEqual(maxTreeDepth(d50.menus), MenuLimits.maxDepthCeiling)
  }

  func testNodeCapBoundsHugeMenusTo1024Items() throws {
    var hugeItems: [MenuItemDesc] = []
    for i in 0..<1500 {
      hugeItems.append(MenuItemDesc(title: "Item \(i)", path: ["Huge", "Item \(i)"], enabled: true, shortcut: nil, children: []))
    }
    let root = MenuItemDesc(title: "Huge", path: ["Huge"], enabled: true, shortcut: nil, children: hugeItems)
    let backend = FakeMenuBackend(trusted: true, menusByPid: [300: [root]])
    let router = MenuRouter(backend: backend)

    struct ListOut: Decodable { let menus: [MenuItemDesc] }
    let out = try JSONDecoder().decode(
      ListOut.self,
      from: router.route(line: try JSONSerialization.data(withJSONObject: ["id": 1, "cmd": "list", "pid": 300]))
    )
    XCTAssertEqual(countNodes(out.menus), MenuLimits.maxNodeCount)
  }

  func testMalformedParamsAndProtocolErrorsAreRefused() {
    let backend = FakeMenuBackend(trusted: true)
    var emitted: [[String: Any]] = []
    let router = MenuRouter(backend: backend) { data in
      if let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
        emitted.append(obj)
      }
    }

    // Empty path
    let emptyPath = send(router, ["id": 1, "cmd": "invoke", "pid": 100, "path": []])
    XCTAssertEqual(emptyPath["error"] as? String, "badRequest")
    XCTAssertEqual(emptyPath["reason"] as? String, "badParams")

    // Missing path
    let missingPath = send(router, ["id": 2, "cmd": "invoke", "pid": 100])
    XCTAssertEqual(missingPath["error"] as? String, "badRequest")
    XCTAssertEqual(missingPath["reason"] as? String, "badParams")

    // Empty path segment
    let emptySegment = send(router, ["id": 3, "cmd": "invoke", "pid": 100, "path": ["File", ""]])
    XCTAssertEqual(emptySegment["error"] as? String, "badRequest")
    XCTAssertEqual(emptySegment["reason"] as? String, "badParams")

    // Bad pid (zero, negative, bool, missing)
    for badPid in [0, -5, true, "100"] as [Any] {
      let resp = send(router, ["id": 4, "cmd": "list", "pid": badPid])
      XCTAssertEqual(resp["error"] as? String, "badRequest")
      XCTAssertEqual(resp["reason"] as? String, "badParams")
    }

    // Bad maxDepth (zero, negative, bool)
    for badDepth in [0, -1, false] as [Any] {
      let resp = send(router, ["id": 5, "cmd": "list", "pid": 100, "maxDepth": badDepth])
      XCTAssertEqual(resp["error"] as? String, "badRequest")
      XCTAssertEqual(resp["reason"] as? String, "badParams")
    }

    // Unknown cmd -> unsupported
    let unknown = send(router, ["id": 6, "cmd": "explode"])
    XCTAssertEqual(unknown["id"] as? Int, 6)
    XCTAssertEqual(unknown["error"] as? String, "unsupported")

    // Missing cmd -> badRequest/badParams
    let noCmd = send(router, ["id": 7])
    XCTAssertEqual(noCmd["id"] as? Int, 7)
    XCTAssertEqual(noCmd["error"] as? String, "badRequest")
    XCTAssertEqual(noCmd["reason"] as? String, "badParams")

    // Garbage non-JSON line
    let garbage = (try? JSONSerialization.jsonObject(with: router.route(line: Data("not-json".utf8)))) as? [String: Any]
    XCTAssertEqual(garbage?["error"] as? String, "badRequest")
    XCTAssertEqual(garbage?["reason"] as? String, "badParams")

    // LineSplitter + lineTooLong
    router.lineTooLong()
    XCTAssertEqual(emitted.last?["error"] as? String, "badRequest")
    XCTAssertEqual(emitted.last?["reason"] as? String, "lineTooLong")
  }

  func testLineSplitterHandlesFramingAndOversizedLines() {
    var splitter = LineSplitter(maxLine: 8)
    XCTAssertEqual(splitter.feed(Data("ab\r\ncd".utf8)), [.line(Data("ab".utf8))])
    XCTAssertEqual(splitter.feed(Data("e\n".utf8)), [.line(Data("cde".utf8))])
    XCTAssertEqual(splitter.feed(Data("123456789\nok\n".utf8)), [.tooLong, .line(Data("ok".utf8))])
  }
}
