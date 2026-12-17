import XCTest
@testable import MonioAgentCursor

final class MotionTests: XCTestCase {
  func testEndpointsAndMonotoneProgress() {
    let tr = MotionPlanner.plan(from: Pt(100, 100), to: Pt(900, 500))
    let s0 = tr.sample(at: 0), s1 = tr.sample(at: tr.totalSeconds)
    XCTAssertEqual(s0.pos.x, 100, accuracy: 1e-6); XCTAssertEqual(s0.pos.y, 100, accuracy: 1e-6)
    XCTAssertEqual(s1.pos.x, 900, accuracy: 1e-6); XCTAssertEqual(s1.pos.y, 500, accuracy: 1e-6)
    XCTAssertTrue(s1.finished); XCTAssertTrue(s1.arrived)
    // distance travelled along the way never goes backwards (arc style has no overshoot)
    var last = -1.0
    for i in 0...200 {
      let s = tr.sample(at: tr.totalSeconds * Double(i) / 200)
      let d = (s.pos - Pt(100, 100)).length
      XCTAssertFalse(d.isNaN)
      XCTAssertGreaterThanOrEqual(d, last - 1.5)  // allow the arc's sideways component
      last = max(last, d)
    }
  }
  func testSlowStartFastMiddleSlowArrival() {
    let tr = MotionPlanner.plan(from: Pt(0, 0), to: Pt(1000, 0), params: { var p = MotionParams(); p.arcSize = 0; return p }())
    let a = tr.sample(at: 0.02 * tr.travelSeconds).speed
    let m = tr.sample(at: 0.5 * tr.travelSeconds).speed
    let z = tr.sample(at: 0.98 * tr.travelSeconds).speed
    XCTAssertGreaterThan(m, a * 5); XCTAssertGreaterThan(m, z * 5)
  }
  func testFittsDurationGrowsWithDistanceAndIsClamped() {
    let near = MotionPlanner.plan(from: Pt(0, 0), to: Pt(60, 0)).travelSeconds
    let far = MotionPlanner.plan(from: Pt(0, 0), to: Pt(1500, 0)).travelSeconds
    XCTAssertLessThan(near, far)
    XCTAssertGreaterThanOrEqual(near, 0.28); XCTAssertLessThanOrEqual(far, 1.1)
    var small = MotionParams(); small.targetWidth = 6
    var big = MotionParams(); big.targetWidth = 200
    let a = MotionPlanner.plan(from: Pt(0, 0), to: Pt(500, 0), params: small).travelSeconds
    let b = MotionPlanner.plan(from: Pt(0, 0), to: Pt(500, 0), params: big).travelSeconds
    XCTAssertGreaterThan(a, b, "smaller target is approached more carefully")
    var fixed = MotionParams(); fixed.fixedMs = 900
    XCTAssertEqual(MotionPlanner.plan(from: Pt(0, 0), to: Pt(500, 0), params: fixed).travelSeconds, 0.9, accuracy: 1e-9)
  }
  func testArcBulgesSidewaysButStraightDoesNot() {
    var p = MotionParams(); p.arcSize = 0.3
    let arc = MotionPlanner.plan(from: Pt(0, 0), to: Pt(1000, 0), params: p)
    let mid = arc.sample(at: arc.travelSeconds * 0.5).pos
    XCTAssertGreaterThan(abs(mid.y), 40)
    p.style = .straight
    let line = MotionPlanner.plan(from: Pt(0, 0), to: Pt(1000, 0), params: p)
    XCTAssertEqual(line.sample(at: line.travelSeconds * 0.5).pos.y, 0, accuracy: 1e-6)
  }
  func testHeadingFollowsPathThenEndsUpright() {
    var p = MotionParams(); p.arcSize = 0
    let tr = MotionPlanner.plan(from: Pt(0, 0), to: Pt(1000, 0), params: p)  // moving right: tip points right
    XCTAssertEqual(tr.sample(at: tr.travelSeconds * 0.3).heading, .pi / 2, accuracy: 0.05)
    XCTAssertEqual(tr.sample(at: tr.totalSeconds).heading, 0, accuracy: 1e-9)
    let down = MotionPlanner.plan(from: Pt(0, 0), to: Pt(0, 1000), params: p)
    XCTAssertEqual(abs(down.sample(at: down.travelSeconds * 0.3).heading), .pi, accuracy: 0.05)
  }
  func testSpringSettleOvershootsBoundedThenRests() {
    var p = MotionParams(); p.style = .springSettle
    let tr = MotionPlanner.plan(from: Pt(0, 0), to: Pt(1000, 0), params: p)
    XCTAssertGreaterThan(tr.settleSeconds, 0)
    var maxDev = 0.0
    for i in 0...100 {
      let s = tr.sample(at: tr.travelSeconds + tr.settleSeconds * Double(i) / 100)
      maxDev = max(maxDev, abs(s.pos.x - 1000))
      XCTAssertLessThanOrEqual(abs(s.pos.x - 1000), p.settleMaxPt + 1e-6)
    }
    XCTAssertGreaterThan(maxDev, 1)
    let end = tr.sample(at: tr.totalSeconds)
    XCTAssertEqual(end.pos.x, 1000, accuracy: 1e-6); XCTAssertTrue(end.finished)
  }
  func testZeroDistanceIsInstantAndFinite() {
    let tr = MotionPlanner.plan(from: Pt(5, 5), to: Pt(5, 5))
    let s = tr.sample(at: 0)
    XCTAssertTrue(s.finished); XCTAssertEqual(s.pos, Pt(5, 5)); XCTAssertEqual(tr.totalSeconds, 0)
  }
}
