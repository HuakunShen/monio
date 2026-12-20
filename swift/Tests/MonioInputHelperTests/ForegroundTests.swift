import CoreGraphics
import Foundation
import XCTest
@testable import MonioInputHelper

// Foreground mode sequencing with a FAKE system: no event is posted anywhere, no app is activated, the real pointer is
// never read. `windowAt` answers from a script so a window can cover the target mid-action.
final class FakeSystem: ForegroundSystem {
  struct Posted: Equatable { var type: CGEventType; var at: CGPoint }
  var posted: [Posted] = []
  var activated: [(pid_t, CGWindowID)] = []
  var pointerAt: CGPoint? = CGPoint(x: 10, y: 10)
  /// Answer for the n-th `windowAt` call (last one repeats); nil list = always `target`.
  var under: [CGWindowID?]? = nil
  var underCalls = 0
  var front: (pid: pid_t, window: CGWindowID)? = nil
  let target: CGWindowID
  var slept: UInt64 = 0
  init(target: CGWindowID) { self.target = target }

  func activate(pid: pid_t, window: CGWindowID) { activated.append((pid, window)) }
  func pointer() -> CGPoint? { pointerAt }
  func windowAt(_ p: CGPoint) -> CGWindowID? {
    defer { underCalls += 1 }
    guard let u = under, !u.isEmpty else { return target }
    return u[min(underCalls, u.count - 1)]
  }
  func frontWindow() -> (pid: pid_t, window: CGWindowID)? { front }
  func post(_ e: CGEvent) {
    posted.append(Posted(type: e.type, at: e.location))
    if [.mouseMoved, .leftMouseDragged, .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp].contains(e.type) {
      pointerAt = e.location
    }
  }
  func sleep(ns: UInt64) { slept += ns }
}

final class ForegroundTests: XCTestCase {
  let pid: pid_t = 4242
  let wid: CGWindowID = 77

  func driver(_ s: FakeSystem) -> ForegroundDriver { ForegroundDriver(sys: s, pid: pid, wid: wid, hz: 120) }

  func testClickActivatesTravelsEasedAndLeavesThePointer() throws {
    let s = FakeSystem(target: wid)
    try driver(s).click(CGPoint(x: 410, y: 310), right: false, count: 1)
    XCTAssertEqual(s.activated.count, 1)
    XCTAssertEqual(s.activated.first?.0, pid)
    let moves = s.posted.filter { $0.type == .mouseMoved }
    XCTAssertGreaterThan(moves.count, 20, "a smooth path, not a jump")
    XCTAssertEqual(moves.last?.at, CGPoint(x: 410, y: 310), "travel ends exactly at the point")
    // Eased: the first and last steps are much shorter than the longest step (minimum-jerk speed).
    let pts = [CGPoint(x: 10, y: 10)] + moves.map(\.at)
    let steps = zip(pts, pts.dropFirst()).map { hypot($1.x - $0.x, $1.y - $0.y) }
    let peak = steps.max() ?? 0
    XCTAssertLessThan(steps.first ?? 0, peak / 4)
    XCTAssertLessThan(steps.last ?? 0, peak / 4)
    XCTAssertEqual(s.posted.suffix(2).map(\.type), [.leftMouseDown, .leftMouseUp])
    XCTAssertTrue(s.posted.suffix(2).allSatisfy { $0.at == CGPoint(x: 410, y: 310) }, "clicks land exactly")
    XCTAssertEqual(s.pointerAt, CGPoint(x: 410, y: 310), "no jump back")
  }

  func testCoveredTargetIsRefusedBeforeAnyButtonEvent() {
    let s = FakeSystem(target: wid)
    s.under = [999]
    XCTAssertThrowsError(try driver(s).click(CGPoint(x: 50, y: 50), right: false, count: 1)) { e in
      XCTAssertEqual((e as? ForegroundRefusal)?.code, "notFrontmost")
    }
    XCTAssertFalse(s.posted.contains { $0.type != .mouseMoved }, "only hover moves, never a click into another window")
  }

  func testWindowThatAppearsBetweenDownAndUpStopsTheSequence() {
    let s = FakeSystem(target: wid)
    s.under = [wid, wid, 999]  // double click: down ok, up ok, second down covered
    XCTAssertThrowsError(try driver(s).click(CGPoint(x: 50, y: 50), right: true, count: 2)) { e in
      XCTAssertEqual((e as? ForegroundRefusal)?.code, "notFrontmost")
    }
    XCTAssertEqual(s.posted.filter { $0.type != .mouseMoved }.map(\.type), [.rightMouseDown, .rightMouseUp])
  }

  func testDragChecksPressAndReleasePoints() throws {
    let s = FakeSystem(target: wid)
    try driver(s).drag(from: CGPoint(x: 100, y: 100), to: CGPoint(x: 300, y: 100))
    let buttons = s.posted.filter { $0.type == .leftMouseDown || $0.type == .leftMouseUp }
    XCTAssertEqual(buttons.map(\.at), [CGPoint(x: 100, y: 100), CGPoint(x: 300, y: 100)])
    XCTAssertGreaterThan(s.posted.filter { $0.type == .leftMouseDragged }.count, 20)
    XCTAssertEqual(s.underCalls, 2)
    let covered = FakeSystem(target: wid)
    covered.under = [wid, 5]
    XCTAssertThrowsError(try driver(covered).drag(from: CGPoint(x: 100, y: 100), to: CGPoint(x: 300, y: 100)))
    XCTAssertFalse(covered.posted.contains { $0.type == .leftMouseUp }, "no release over another window")
  }

  func testKeysNeedTheTargetAsFrontWindowBeforeEveryEvent() throws {
    let s = FakeSystem(target: wid)
    let d = driver(s)
    s.front = (pid, wid)
    try d.keys(d.textEvents("hello"))
    XCTAssertEqual(s.posted.map(\.type), [.keyDown, .keyUp])
    let other = FakeSystem(target: wid)
    other.front = (pid, 12)  // same app, another window in front
    let d2 = driver(other)
    XCTAssertThrowsError(try d2.keys(d2.keyEvents(code: 0, flags: []))) { e in
      XCTAssertEqual((e as? ForegroundRefusal)?.code, "notFrontmost")
    }
    XCTAssertTrue(other.posted.isEmpty, "nothing typed into another window")
    other.front = nil
    XCTAssertThrowsError(try d2.keys(d2.keyEvents(code: 0, flags: [])))
    XCTAssertTrue(other.posted.isEmpty)
  }

  func testMoveAndScrollEndAtThePoint() throws {
    let s = FakeSystem(target: wid)
    try driver(s).move(CGPoint(x: 200, y: 120))
    XCTAssertEqual(s.posted.last, .init(type: .mouseMoved, at: CGPoint(x: 200, y: 120)))
    XCTAssertTrue(s.posted.allSatisfy { $0.type == .mouseMoved }, "a move never clicks")
    try driver(s).scroll(CGPoint(x: 220, y: 140), dx: 0, dy: 120)
    XCTAssertEqual(s.posted.last?.type, .scrollWheel)
    XCTAssertEqual(s.pointerAt, CGPoint(x: 220, y: 140))
    let covered = FakeSystem(target: wid)
    covered.under = [1]
    XCTAssertThrowsError(try driver(covered).scroll(CGPoint(x: 220, y: 140), dx: 0, dy: 10))
    XCTAssertFalse(covered.posted.contains { $0.type == .scrollWheel })
  }
}
