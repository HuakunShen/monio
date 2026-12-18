import Foundation
import XCTest
@testable import MonioCursorHelper

final class CursorHelperTests: XCTestCase {
  private func sendJSON(_ router: CursorRouter, _ obj: [String: Any]) throws -> [String: Any] {
    let data = try JSONSerialization.data(withJSONObject: obj)
    let out = router.route(line: data)
    return try XCTUnwrap(JSONSerialization.jsonObject(with: out) as? [String: Any])
  }

  func testShowMoveClickAppearanceHideAndState() throws {
    let backend = FakeCursorBackend()
    let router = CursorRouter(backend: backend)

    let initState = try sendJSON(router, ["id": 1, "cmd": "state"])
    XCTAssertEqual(initState["visible"] as? Bool, false)
    XCTAssertEqual(initState["clickCount"] as? Int, 0)

    let shown = try sendJSON(
      router,
      [
        "id": 2,
        "cmd": "show",
        "x": 120,
        "y": 240,
        "style": "spring",
        "appearance": ["color": "ff7246", "label": "Working"],
      ]
    )
    XCTAssertEqual(shown["visible"] as? Bool, true)
    XCTAssertEqual(shown["x"] as? Double, 120)
    XCTAssertEqual(shown["y"] as? Double, 240)
    XCTAssertEqual(shown["style"] as? String, "spring")
    let shownApp = try XCTUnwrap(shown["appearance"] as? [String: Any])
    XCTAssertEqual(shownApp["color"] as? String, "FF7246")
    XCTAssertEqual(shownApp["label"] as? String, "Working")

    let moved = try sendJSON(
      router,
      ["id": 3, "cmd": "move", "x": 310, "y": 410, "durationMs": 120, "style": "arc"]
    )
    XCTAssertEqual(moved["x"] as? Double, 310)
    XCTAssertEqual(moved["y"] as? Double, 410)
    XCTAssertEqual(backend.lastDurationMs, 120)

    let appUpdated = try sendJSON(
      router,
      ["id": 4, "cmd": "appearance", "appearance": ["color": "7EAFFF", "label": "Clicking"]]
    )
    let updatedApp = try XCTUnwrap(appUpdated["appearance"] as? [String: Any])
    XCTAssertEqual(updatedApp["color"] as? String, "7EAFFF")
    XCTAssertEqual(updatedApp["label"] as? String, "Clicking")

    let clicked = try sendJSON(router, ["id": 5, "cmd": "click"])
    XCTAssertEqual(clicked["clickCount"] as? Int, 1)
    XCTAssertEqual(clicked["x"] as? Double, 310)

    let clickedAt = try sendJSON(router, ["id": 6, "cmd": "click", "x": 500, "y": 600])
    XCTAssertEqual(clickedAt["clickCount"] as? Int, 2)
    XCTAssertEqual(clickedAt["x"] as? Double, 500)
    XCTAssertEqual(clickedAt["y"] as? Double, 600)

    let hidden = try sendJSON(router, ["id": 7, "cmd": "hide"])
    XCTAssertEqual(hidden["visible"] as? Bool, false)
  }

  func testRejectsBadParamsAndUnknownCommand() throws {
    let router = CursorRouter(backend: FakeCursorBackend())

    let badColor = try sendJSON(
      router,
      ["id": 1, "cmd": "appearance", "appearance": ["color": "xyz"]]
    )
    XCTAssertEqual(badColor["error"] as? String, "badRequest")
    XCTAssertEqual(badColor["reason"] as? String, "badParams")

    let badStyle = try sendJSON(
      router,
      ["id": 2, "cmd": "show", "x": 10, "y": 20, "style": "zig"]
    )
    XCTAssertEqual(badStyle["error"] as? String, "badRequest")
    XCTAssertEqual(badStyle["reason"] as? String, "badParams")

    let partialPoint = try sendJSON(router, ["id": 3, "cmd": "click", "x": 10])
    XCTAssertEqual(partialPoint["error"] as? String, "badRequest")

    let unknown = try sendJSON(router, ["id": 4, "cmd": "bogus"])
    XCTAssertEqual(unknown["error"] as? String, "unsupported")
  }

  func testLineSplitterDropsOverlongLines() {
    var splitter = LineSplitter(maxLine: 8)
    let items = splitter.feed(Data("{\"a\":1}\n123456789\n{\"b\":2}\n".utf8))
    XCTAssertEqual(
      items,
      [
        .line(Data("{\"a\":1}".utf8)),
        .tooLong,
        .line(Data("{\"b\":2}".utf8)),
      ]
    )
  }

  func testHelloHandshakeAndAnnotationLifecycle() throws {
    let legacyRouter = CursorRouter(backend: FakeCursorBackend())
    let legacyHello = try sendJSON(legacyRouter, ["id": 1, "cmd": "hello"])
    XCTAssertEqual(legacyHello["capabilities"] as? [String], ["cursor"])
    let legacyDraw = try sendJSON(
      legacyRouter,
      [
        "id": 2,
        "cmd": "annotation.draw",
        "annotationId": "a1",
        "sessionId": "s1",
        "layerId": "default",
        "revision": 1,
        "shape": "rectangle",
        "geometry": ["x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2],
      ]
    )
    XCTAssertEqual(legacyDraw["error"] as? String, "unsupported")

    let router = CursorRouter(backend: FakeCursorBackend(), annotationBackend: FakeAnnotationBackend())
    let hello = try sendJSON(router, ["id": 10, "cmd": "hello"])
    XCTAssertEqual(hello["version"] as? Int, 2)
    XCTAssertEqual(hello["capabilities"] as? [String], ["cursor", "annotation"])

    let draw1 = try sendJSON(
      router,
      [
        "id": 11,
        "cmd": "annotation.draw",
        "annotationId": "rect-1",
        "sessionId": "s1",
        "layerId": "agent",
        "revision": 1,
        "shape": "rectangle",
        "geometry": ["x": 0.1, "y": 0.2, "w": 0.3, "h": 0.25],
        "style": ["color": "#7EAFFF", "strokePt": 3, "opacity": 0.85],
        "ttlMs": 5000,
      ]
    )
    XCTAssertEqual(draw1["deliveryState"] as? String, "applied")
    XCTAssertEqual(draw1["count"] as? Int, 1)

    let draw2 = try sendJSON(
      router,
      [
        "id": 12,
        "cmd": "annotation.draw",
        "annotationId": "arrow-2",
        "sessionId": "s2",
        "layerId": "agent",
        "revision": 1,
        "shape": "arrow",
        "geometry": ["x1": 0.1, "y1": 0.1, "x2": 0.5, "y2": 0.5],
      ]
    )
    XCTAssertEqual(draw2["count"] as? Int, 2)

    let stale = try sendJSON(
      router,
      [
        "id": 13,
        "cmd": "annotation.update",
        "annotationId": "rect-1",
        "sessionId": "s1",
        "layerId": "agent",
        "revision": 1,
        "shape": "rectangle",
        "geometry": ["x": 0.2, "y": 0.2, "w": 0.2, "h": 0.2],
      ]
    )
    XCTAssertEqual(stale["deliveryState"] as? String, "ignoredStale")

    let clearS1 = try sendJSON(router, ["id": 14, "cmd": "annotation.clear", "sessionId": "s1"])
    XCTAssertEqual(clearS1["cleared"] as? Int, 1)

    let stS2 = try sendJSON(router, ["id": 15, "cmd": "annotation.state", "sessionId": "s2"])
    XCTAssertEqual(stS2["count"] as? Int, 1)
    XCTAssertEqual(stS2["panelVisible"] as? Bool, true)

    let clearAll = try sendJSON(router, ["id": 16, "cmd": "annotation.clearAll"])
    XCTAssertEqual(clearAll["cleared"] as? Int, 1)
  }
}
