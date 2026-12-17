import XCTest
@testable import MonioEditorCore

final class ZoomTests: XCTestCase {
  func testHoldsBeforeAndAfter() {
    let k = [ZoomKeyframe(time: 1, scale: 2, cx: 0.2, cy: 0.3), ZoomKeyframe(time: 3, scale: 4, cx: 0.8, cy: 0.9)]
    XCTAssertEqual(ZoomPan.state(at: 0, keyframes: k), ZoomState(scale: 2, cx: 0.2, cy: 0.3))
    XCTAssertEqual(ZoomPan.state(at: 9, keyframes: k), ZoomState(scale: 4, cx: 0.8, cy: 0.9))
    XCTAssertEqual(ZoomPan.state(at: 5, keyframes: []), .identity)
  }

  func testLinearMidpointAndEasing() {
    let lin = [ZoomKeyframe(time: 0, scale: 1), ZoomKeyframe(time: 2, scale: 3, cx: 1, cy: 0.5, easing: .linear)]
    XCTAssertEqual(ZoomPan.state(at: 1, keyframes: lin).scale, 2, accuracy: 1e-9)
    XCTAssertEqual(ZoomPan.state(at: 1, keyframes: lin).cx, 0.75, accuracy: 1e-9)
    let ease = [ZoomKeyframe(time: 0, scale: 1), ZoomKeyframe(time: 2, scale: 3, easing: .easeIn)]
    XCTAssertLessThan(ZoomPan.state(at: 1, keyframes: ease).scale, 2, "ease-in starts slow")
    let out = [ZoomKeyframe(time: 0, scale: 1), ZoomKeyframe(time: 2, scale: 3, easing: .easeOut)]
    XCTAssertGreaterThan(ZoomPan.state(at: 1, keyframes: out).scale, 2, "ease-out starts fast")
    let io = [ZoomKeyframe(time: 0, scale: 1), ZoomKeyframe(time: 2, scale: 3, easing: .easeInOut)]
    XCTAssertEqual(ZoomPan.state(at: 1, keyframes: io).scale, 2, accuracy: 1e-9)
  }

  func testUnsortedKeyframesAreSorted() {
    let k = [ZoomKeyframe(time: 2, scale: 3), ZoomKeyframe(time: 0, scale: 1)]
    XCTAssertEqual(ZoomPan.state(at: 1, keyframes: k).scale, 2, accuracy: 1e-9)
  }

  func testEasingEndpointsAndMonotonic() {
    for e in [Easing.linear, .easeIn, .easeOut, .easeInOut] {
      XCTAssertEqual(e.apply(0), 0, accuracy: 1e-12); XCTAssertEqual(e.apply(1), 1, accuracy: 1e-12)
      var last = 0.0
      for i in 0...50 { let v = e.apply(Double(i) / 50); XCTAssertGreaterThanOrEqual(v, last - 1e-12); last = v }
    }
  }
}
