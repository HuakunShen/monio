import XCTest
@testable import MonioEditorCore

final class TimelineTests: XCTestCase {
  func testNoOpsIsIdentity() {
    let p = project()
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 10, accuracy: 1e-9)
    XCTAssertEqual(p.sourceTime(forOutputTime: 3.3, sourceDuration: 10), 3.3, accuracy: 1e-9)
    XCTAssertEqual(p.outputTime(forSourceTime: 3.3, sourceDuration: 10), 3.3, accuracy: 1e-9)
  }

  func testTrimShortensAndOffsets() {
    let p = project([.trim(inSec: 1, outSec: 4)])
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 3, accuracy: 1e-9)
    XCTAssertEqual(p.sourceTime(forOutputTime: 0, sourceDuration: 10), 1, accuracy: 1e-9)
    XCTAssertEqual(p.outputTime(forSourceTime: 2.5, sourceDuration: 10), 1.5, accuracy: 1e-9)
    XCTAssertEqual(p.outputTime(forSourceTime: 0.2, sourceDuration: 10), 0, "before the trim clamps to the start")
    XCTAssertEqual(p.outputTime(forSourceTime: 9, sourceDuration: 10), 3, "after the trim clamps to the end")
  }

  func testTrimClampedToSource() {
    XCTAssertEqual(project([.trim(inSec: 8, outSec: 50)]).resolvedDuration(sourceDuration: 10), 2, accuracy: 1e-9)
    XCTAssertEqual(project([.trim(inSec: 20, outSec: 30)]).resolvedDuration(sourceDuration: 10), 0)
  }

  func testTrimsIntersect() {
    XCTAssertEqual(project([.trim(inSec: 1, outSec: 6), .trim(inSec: 3, outSec: 9)]).resolvedDuration(sourceDuration: 10), 3, accuracy: 1e-9)
  }

  func testCutRemovesExactlyItsLength() {
    let p = project([.cut(start: 2, end: 3.5)])
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 8.5, accuracy: 1e-9)
    XCTAssertEqual(p.sourceTime(forOutputTime: 1.9, sourceDuration: 10), 1.9, accuracy: 1e-9)
    XCTAssertEqual(p.sourceTime(forOutputTime: 2.1, sourceDuration: 10), 3.6, accuracy: 1e-9, "output 2.1 is 0.1 after the cut point")
    XCTAssertEqual(p.outputTime(forSourceTime: 2.7, sourceDuration: 10), 2, accuracy: 1e-9, "a source time inside the cut maps to the cut point")
    XCTAssertEqual(p.outputTime(forSourceTime: 5, sourceDuration: 10), 3.5, accuracy: 1e-9)
  }

  func testOverlappingCutsMergeDeterministically() {
    let a = project([.cut(start: 2, end: 4), .cut(start: 3, end: 6), .cut(start: 6, end: 7)])
    let b = project([.cut(start: 6, end: 7), .cut(start: 3, end: 6), .cut(start: 2, end: 4)])
    XCTAssertEqual(a.resolvedDuration(sourceDuration: 10), 5, accuracy: 1e-9)
    XCTAssertEqual(a.resolve(sourceDuration: 10).pieces, b.resolve(sourceDuration: 10).pieces, "op order does not matter for cuts")
  }

  func testCutOutsideTrimIgnored() {
    XCTAssertEqual(project([.trim(inSec: 5, outSec: 8), .cut(start: 0, end: 4)]).resolvedDuration(sourceDuration: 10), 3, accuracy: 1e-9)
  }

  func testSpeedTwoHalvesDuration() {
    let p = project([.speed(start: 0, end: 10, factor: 2)])
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 5, accuracy: 1e-9)
    XCTAssertEqual(p.sourceTime(forOutputTime: 2, sourceDuration: 10), 4, accuracy: 1e-9)
    XCTAssertEqual(p.outputTime(forSourceTime: 4, sourceDuration: 10), 2, accuracy: 1e-9)
  }

  func testSpeedHalfDoublesAndPartialRange() {
    XCTAssertEqual(project([.speed(start: 0, end: 10, factor: 0.5)]).resolvedDuration(sourceDuration: 10), 20, accuracy: 1e-9)
    // 2..6 at 4x: 4 s become 1 s
    XCTAssertEqual(project([.speed(start: 2, end: 6, factor: 4)]).resolvedDuration(sourceDuration: 10), 7, accuracy: 1e-9)
  }

  func testTrimThenSpeedMatchesDesignExample() {
    // design T-R9/10: trim 1-4 s and 2x speed on a 6 s file => 1.5 s
    XCTAssertEqual(project([.trim(inSec: 1, outSec: 4), .speed(start: 0, end: 6, factor: 2)]).resolvedDuration(sourceDuration: 6), 1.5, accuracy: 1e-9)
  }

  func testLaterSpeedWinsOnOverlap() {
    let r = project([.speed(start: 0, end: 4, factor: 2), .speed(start: 2, end: 6, factor: 4)]).resolve(sourceDuration: 10)
    XCTAssertEqual(r.pieces.map(\.speed), [2, 4, 1])
    XCTAssertEqual(r.duration, 1 + 1 + 4, accuracy: 1e-9)
  }

  func testOutOfRangeSpeedIgnoredWhenResolving() {
    XCTAssertEqual(project([.speed(start: 0, end: 10, factor: 100)]).resolvedDuration(sourceDuration: 10), 10, accuracy: 1e-9)
    XCTAssertEqual(project([.speed(start: 0, end: 10, factor: 0.1)]).resolvedDuration(sourceDuration: 10), 10, accuracy: 1e-9)
  }

  func testCutInsideSpeedRange() {
    let p = project([.speed(start: 0, end: 10, factor: 2), .cut(start: 4, end: 6)])
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 4, accuracy: 1e-9)
    XCTAssertEqual(p.resolve(sourceDuration: 10).pieces.count, 2)
  }

  func testEmptyOutputWhenEverythingCut() {
    let p = project([.cut(start: 0, end: 10)])
    XCTAssertEqual(p.resolvedDuration(sourceDuration: 10), 0)
    XCTAssertEqual(p.sourceTime(forOutputTime: 1, sourceDuration: 10), 0)
    XCTAssertEqual(p.outputTime(forSourceTime: 1, sourceDuration: 10), 0)
  }

  // MARK: properties (seeded, so failures reproduce)

  private func randomProject(_ g: inout LCG, dur: Double) -> EditProject {
    var ops: [EditOp] = []
    if g.next() < 0.5 { let a = g.range(0, dur * 0.3); ops.append(.trim(inSec: a, outSec: g.range(dur * 0.6, dur))) }
    for _ in 0..<Int(g.range(0, 4)) { let a = g.range(0, dur * 0.9); ops.append(.cut(start: a, end: min(dur, a + g.range(0.05, dur * 0.2)))) }
    for _ in 0..<Int(g.range(0, 3)) { let a = g.range(0, dur * 0.9); ops.append(.speed(start: a, end: min(dur, a + g.range(0.1, dur * 0.4)), factor: g.range(0.25, 8))) }
    return project(ops)
  }

  func testPropertyMonotonicBothWays() {
    var g = LCG(s: 42)
    for _ in 0..<200 {
      let p = randomProject(&g, dur: 20)
      let r = p.resolve(sourceDuration: 20)
      var lastS = -Double.infinity, lastO = -Double.infinity
      for i in 0...100 {
        let o = r.duration * Double(i) / 100
        let s = r.sourceTime(forOutputTime: o)
        XCTAssertGreaterThanOrEqual(s, lastS - 1e-9); lastS = s
        let o2 = r.outputTime(forSourceTime: Double(i) / 100 * 20)
        XCTAssertGreaterThanOrEqual(o2, lastO - 1e-9); lastO = o2
      }
    }
  }

  func testPropertyRoundTripWithinTolerance() {
    var g = LCG(s: 7)
    for _ in 0..<200 {
      let r = randomProject(&g, dur: 20).resolve(sourceDuration: 20)
      for pc in r.pieces {
        for k in 0..<4 {  // the end of a piece is ambiguous when a cut follows it
          let s = pc.srcStart + pc.srcLength * Double(k) / 4
          XCTAssertEqual(r.sourceTime(forOutputTime: r.outputTime(forSourceTime: s)), s, accuracy: 1e-6)
        }
      }
      for i in 0...20 {
        let o = r.duration * Double(i) / 20
        XCTAssertEqual(r.outputTime(forSourceTime: r.sourceTime(forOutputTime: o)), o, accuracy: 1e-6)
      }
    }
  }

  func testPropertyCutShortensByExactlyItsLength() {
    var g = LCG(s: 99)
    for _ in 0..<200 {
      let a = g.range(0, 15), len = g.range(0.1, 4)
      let without = project([.speed(start: 0, end: 3, factor: 2)]).resolvedDuration(sourceDuration: 20)
      let with = project([.speed(start: 0, end: 3, factor: 2), .cut(start: max(a, 3), end: max(a, 3) + len)]).resolvedDuration(sourceDuration: 20)
      XCTAssertEqual(without - with, len, accuracy: 1e-9)
    }
  }

  func testPropertySpeedFactorScalesDuration() {
    var g = LCG(s: 3)
    for _ in 0..<100 {
      let f = g.range(0.25, 8), a = g.range(0, 10), len = g.range(0.5, 5)
      let d = project([.speed(start: a, end: a + len, factor: f)]).resolvedDuration(sourceDuration: 20)
      XCTAssertEqual(d, 20 - len + len / f, accuracy: 1e-9)
    }
  }

  func testSourceTimeOnCutsSkipsRemovedSpan() {
    var g = LCG(s: 5)
    for _ in 0..<100 {
      let a = g.range(1, 10), len = g.range(0.2, 3)
      let r = project([.cut(start: a, end: a + len)]).resolve(sourceDuration: 20)
      for i in 0...200 {
        let s = r.sourceTime(forOutputTime: r.duration * Double(i) / 200)
        XCTAssertFalse(s > a + 1e-9 && s < a + len - 1e-9, "no output time may show a cut source time")
      }
    }
  }
}
