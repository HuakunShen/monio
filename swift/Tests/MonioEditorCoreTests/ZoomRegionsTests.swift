import XCTest
@testable import MonioEditorCore

final class ZoomRegionsTests: XCTestCase {
  private func region(_ start: Double, _ end: Double, scale: Double = 2, cx: Double = 0.5, cy: Double = 0.5) -> ZoomRegion {
    ZoomRegion(id: "r-\(start)", start: start, end: end, scale: scale, cx: cx, cy: cy, source: "manual")
  }

  func testSingleRegionEasesInHoldsAndEasesOut() {
    let r = region(1, 3, scale: 2, cx: 0.25, cy: 0.75)
    let regions = [r]
    XCTAssertEqual(ZoomRegions.defaultTransition, 0.6)

    // Before the region: no zoom.
    XCTAssertEqual(ZoomRegions.state(at: 0, regions: regions).scale, 1, accuracy: 1e-12)
    XCTAssertEqual(ZoomRegions.state(at: 1.0, regions: regions).scale, 1, accuracy: 1e-12)

    // Move in over 0.6 s with ease in-out: slow at the ends, fast in the middle.
    XCTAssertEqual(ZoomRegions.state(at: 1.15, regions: regions).scale, 1.125, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.3, regions: regions).scale, 1.5, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.45, regions: regions).scale, 1.875, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.6, regions: regions).scale, 2, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.8, regions: regions).scale, 2, accuracy: 1e-9)

    // Holds at full scale on the focus.
    let mid = ZoomRegions.state(at: 2.5, regions: regions)
    XCTAssertEqual(mid.scale, 2, accuracy: 1e-12)
    XCTAssertEqual(mid.cx, 0.25, accuracy: 1e-12)
    XCTAssertEqual(mid.cy, 0.75, accuracy: 1e-12)
    XCTAssertEqual(ZoomRegions.state(at: 3.0, regions: regions).scale, 2, accuracy: 1e-12)

    // Move out starting at `end`, over 0.6 s with ease in-out.
    XCTAssertEqual(ZoomRegions.state(at: 3.15, regions: regions).scale, 1.875, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 3.3, regions: regions).scale, 1.5, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 3.6, regions: regions).scale, 1, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 4.0, regions: regions).scale, 1, accuracy: 1e-12)

    // Four keyframes: start, zoomed in, hold end, zoomed out.
    let ks = ZoomRegions.keyframes(regions: regions)
    XCTAssertEqual(ks.count, 4)
    XCTAssertEqual(ks.map(\.time), [1, 1.6, 3, 3.6])
    XCTAssertEqual(ks[1].easing, .easeInOut)
    XCTAssertEqual(ks[3].easing, .easeInOut)
  }

  func testShortRegionUsesHalfItsLength() {
    // Length 0.4 s < 0.6 s: the move-in takes 0.2 s; the move-out still takes the full transition.
    let r = region(1, 1.4, scale: 2, cx: 0.4, cy: 0.6)
    let ks = ZoomRegions.keyframes(regions: [r])
    XCTAssertEqual(ks.map(\.time), [1, 1.2, 1.4, 2.0])
    XCTAssertEqual(ZoomRegions.state(at: 1.1, regions: [r]).scale, 1.5, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.2, regions: [r]).scale, 2, accuracy: 1e-9, "fully zoomed in after half the region")
    XCTAssertEqual(ZoomRegions.state(at: 1.3, regions: [r]).scale, 2, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.4, regions: [r]).scale, 2, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 1.7, regions: [r]).scale, 1.5, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 2.0, regions: [r]).scale, 1, accuracy: 1e-9)
  }

  func testAdjacentRegionsPanWithoutZoomingOut() {
    let a = region(1, 2, scale: 2, cx: 0.2, cy: 0.2)
    let b = region(2.2, 3.5, scale: 3, cx: 0.8, cy: 0.8)
    let regions = [b, a]  // input order does not matter

    // a ends at 2.0; its move-out would end at 2.6, after b starts at 2.2, so the camera pans straight from a to b.
    let ks = ZoomRegions.keyframes(regions: regions)
    XCTAssertEqual(ks.count, 7, "a has no zoom-out keyframe")
    XCTAssertFalse(ks.contains { $0.time > 2.0 && $0.time < 3.5 && $0.scale == 1 }, "no zoom-out between the two regions")

    XCTAssertEqual(ZoomRegions.state(at: 1.0, regions: regions).scale, 1, accuracy: 1e-12)
    XCTAssertEqual(ZoomRegions.state(at: 1.6, regions: regions).scale, 2, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 2.0, regions: regions).scale, 2, accuracy: 1e-12)
    let handoff = ZoomRegions.state(at: 2.1, regions: regions)
    XCTAssertEqual(handoff.scale, 2, accuracy: 1e-12)
    XCTAssertEqual(handoff.cx, 0.2, accuracy: 1e-12)
    XCTAssertEqual(handoff.cy, 0.2, accuracy: 1e-12)
    // Mid-pan between the two focuses.
    let pan = ZoomRegions.state(at: 2.5, regions: regions)
    XCTAssertEqual(pan.scale, 2.5, accuracy: 1e-9)
    XCTAssertEqual(pan.cx, 0.5, accuracy: 1e-9)
    XCTAssertEqual(pan.cy, 0.5, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 2.8, regions: regions).scale, 3, accuracy: 1e-9)
    let held = ZoomRegions.state(at: 3.5, regions: regions)
    XCTAssertEqual(held.scale, 3, accuracy: 1e-12)
    XCTAssertEqual(held.cx, 0.8, accuracy: 1e-12)
    // The last region still zooms out.
    XCTAssertEqual(ZoomRegions.state(at: 4.1, regions: regions).scale, 1, accuracy: 1e-9)

    // The camera never zooms out between the regions.
    var t = 2.0
    while t <= 3.5 {
      XCTAssertGreaterThanOrEqual(ZoomRegions.state(at: t, regions: regions).scale, 2 - 1e-9, "t=\(t)")
      t += 1.0 / 120.0
    }
  }

  func testNoRegionsIsIdentity() {
    XCTAssertEqual(ZoomRegions.keyframes(regions: []), [])
    for t in [-1.0, 0, 0.5, 3, 100] {
      XCTAssertEqual(ZoomRegions.state(at: t, regions: []), .identity, "t=\(t)")
    }
  }

  func testStateIsContinuous() {
    let regions = [
      region(0.5, 2.0, scale: 2.4, cx: 0.3, cy: 0.6),
      region(2.4, 4.0, scale: 1.5, cx: 0.7, cy: 0.4),
      region(5.0, 6.2, scale: 3, cx: 0.1, cy: 0.9),
      region(8.0, 9.0, scale: 1.2, cx: 0.5, cy: 0.5),
    ]
    let step = 1.0 / 120.0
    var prev = ZoomRegions.state(at: 0, regions: regions)
    XCTAssertEqual(prev.scale, 1, accuracy: 1e-12)
    var t = step
    while t <= 10.0 + 1e-9 {
      let s = ZoomRegions.state(at: t, regions: regions)
      XCTAssertLessThanOrEqual(abs(s.scale - prev.scale), 0.1, "scale jumped at t=\(t)")
      XCTAssertLessThanOrEqual(abs(s.cx - prev.cx), 0.1, "cx jumped at t=\(t)")
      XCTAssertLessThanOrEqual(abs(s.cy - prev.cy), 0.1, "cy jumped at t=\(t)")
      prev = s
      t += step
    }
    // The regions really were active in between.
    XCTAssertEqual(ZoomRegions.state(at: 1.1, regions: regions).scale, 2.4, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 3.4, regions: regions).scale, 1.5, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 5.6, regions: regions).scale, 3, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 8.5, regions: regions).scale, 1.2, accuracy: 1e-9)
    XCTAssertEqual(ZoomRegions.state(at: 10.0, regions: regions).scale, 1, accuracy: 1e-12)
  }

  func testOverlappingRegionIsCutWhereTheNextBegins() {
    let a = ZoomRegion(start: 1, end: 6, scale: 2, cx: 0.2, cy: 0.2, source: "auto")
    let b = ZoomRegion(start: 3, end: 4, scale: 3, cx: 0.8, cy: 0.8, source: "manual")
    let times = ZoomRegions.keyframes(regions: [a, b]).map(\.time)
    XCTAssertEqual(times, times.sorted())
    XCTAssertEqual(ZoomRegions.state(at: 5.5, regions: [a, b]).scale, 1, accuracy: 0.001)
  }
}
