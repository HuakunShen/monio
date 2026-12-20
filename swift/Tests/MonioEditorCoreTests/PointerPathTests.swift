import XCTest
@testable import MonioEditorCore
import MonioRecordManifest

final class PointerPathTests: XCTestCase {
  private func ns(_ t: Double) -> String { String(Int64((t * 1_000_000_000).rounded())) }

  private func sample(_ t: Double, _ x: Double, _ y: Double, event: PointerEventKind = .move, button: String? = nil,
                      visible: Bool? = nil, kind: String? = nil) -> PointerSample {
    PointerSample(tNs: ns(t), x: x, y: y, event: event, button: button, visible: visible, kind: kind)
  }

  private func sidecar(_ samples: [PointerSample], space: PointerSpace? = PointerSpace(kind: "display", widthPt: 1440, heightPt: 900),
                       clicks: [PointerClick]? = nil, coordinateSpace: String = PointerTrackSidecar.normalizedSpace) -> PointerTrackSidecar {
    PointerTrackSidecar(coordinateSpace: coordinateSpace, includeClicks: true, includeKeys: false, samples: samples, space: space, sampleHz: 120, clicks: clicks)
  }

  private func path(_ samples: [PointerSample], clicks: [PointerClick]? = nil) throws -> PointerPath {
    try PointerPath(sidecar: sidecar(samples, clicks: clicks))
  }

  func testInterpolatesBetweenSamples() throws {
    let p = try path([sample(0, 0.2, 0.2), sample(0.2, 0.6, 0.6), sample(0.4, 0.6, 0.6)])
    XCTAssertEqual(p.sampleCount, 3)
    XCTAssertEqual(p.visibleSampleCount, 3)
    let mid = try XCTUnwrap(p.state(at: 0.1))
    XCTAssertEqual(mid.x, 0.4, accuracy: 1e-9)
    XCTAssertEqual(mid.y, 0.4, accuracy: 1e-9)
    let quarter = try XCTUnwrap(p.state(at: 0.05))
    XCTAssertEqual(quarter.x, 0.3, accuracy: 1e-9)
    let threeQuarter = try XCTUnwrap(p.state(at: 0.15))
    XCTAssertEqual(threeQuarter.x, 0.5, accuracy: 1e-9)
    let exact = try XCTUnwrap(p.state(at: 0.2))
    XCTAssertEqual(exact.x, 0.6, accuracy: 1e-9)
  }

  func testHoldsAcrossLongGap() throws {
    // 0 -> 0.2 is short enough to interpolate; 0.2 -> 1.2 is a 1 s gap and must hold at the 0.2 sample.
    let p = try path([sample(0, 0.1, 0.1), sample(0.2, 0.4, 0.6), sample(1.2, 0.9, 0.2)])
    let short = try XCTUnwrap(p.state(at: 0.1))
    XCTAssertEqual(short.x, 0.25, accuracy: 1e-9)
    XCTAssertEqual(short.y, 0.35, accuracy: 1e-9)
    for t in [0.21, 0.5, 0.7, 1.0, 1.19] {
      let held = try XCTUnwrap(p.state(at: t))
      XCTAssertEqual(held.x, 0.4, accuracy: 1e-12, "t=\(t)")
      XCTAssertEqual(held.y, 0.6, accuracy: 1e-12, "t=\(t)")
    }
    // Exactly at the gap limit it still interpolates.
    let edge = try path([sample(0, 0.2, 0.2), sample(PointerPath.maxInterpolationGapSec, 0.4, 0.4)])
    XCTAssertEqual(try XCTUnwrap(edge.state(at: 0.125)).x, 0.3, accuracy: 1e-9)
  }

  func testInvisibleSampleHidesUntilNextVisible() throws {
    let p = try path([
      sample(0, 0.2, 0.2, visible: true),
      sample(0.2, 0.9, 0.9, visible: false),
      sample(2, 0.5, 0.5, visible: true),
    ])
    XCTAssertEqual(p.sampleCount, 3)
    XCTAssertEqual(p.visibleSampleCount, 2)
    // Before the invisible sample is reached, the earlier sample is still visible.
    let before = try XCTUnwrap(p.state(at: 0.1))
    XCTAssertEqual(before.x, 0.55, accuracy: 1e-9)
    // From the invisible sample until the next visible one there is nothing to draw.
    XCTAssertNil(p.state(at: 0.2))
    XCTAssertNil(p.state(at: 1.0))
    XCTAssertNil(p.state(at: 1.5))
    XCTAssertNil(p.state(at: 1.999))
    // Visible again at the next visible sample.
    let again = try XCTUnwrap(p.state(at: 2.0))
    XCTAssertEqual(again.x, 0.5, accuracy: 1e-9)
    XCTAssertEqual(again.y, 0.5, accuracy: 1e-9)
    // A missing `visible` key means visible.
    let implicit = try path([sample(0, 0.1, 0.1, visible: nil), sample(0.2, 0.3, 0.3, visible: nil)])
    XCTAssertNotNil(implicit.state(at: 0.1))
    XCTAssertEqual(implicit.visibleSampleCount, 2)
    // An invisible first sample draws nothing before it either.
    let hiddenStart = try path([sample(0, 0.9, 0.9, visible: false), sample(0.1, 0.5, 0.5, visible: true)])
    XCTAssertNil(hiddenStart.state(at: 0))
    XCTAssertNil(hiddenStart.state(at: 0.05))
    XCTAssertEqual(try XCTUnwrap(hiddenStart.state(at: 0.1)).x, 0.5, accuracy: 1e-12)
  }

  func testBeforeFirstAndAfterLastHold() throws {
    let p = try path([sample(1.0, 0.3, 0.3), sample(1.2, 0.5, 0.5), sample(2.0, 0.7, 0.7)])
    let early = try XCTUnwrap(p.state(at: 0))
    XCTAssertEqual(early.x, 0.3, accuracy: 1e-12)
    XCTAssertEqual(early.y, 0.3, accuracy: 1e-12)
    let negative = try XCTUnwrap(p.state(at: -5))
    XCTAssertEqual(negative.x, 0.3, accuracy: 1e-12)
    XCTAssertEqual(try XCTUnwrap(p.state(at: 1.1)).x, 0.4, accuracy: 1e-9, "inside a short gap it interpolates")
    let late = try XCTUnwrap(p.state(at: 5))
    XCTAssertEqual(late.x, 0.7, accuracy: 1e-12)
    XCTAssertEqual(late.y, 0.7, accuracy: 1e-12)
    XCTAssertEqual(try XCTUnwrap(p.state(at: 2.0)).x, 0.7, accuracy: 1e-12)
    XCTAssertEqual(try XCTUnwrap(p.state(at: 1.5)).x, 0.5, accuracy: 1e-12, "held at the 1.2 sample across the long gap")
  }

  func testLegacyPointSpaceIsRefused() {
    for space in ["display", "window", ""] {
      let s = sidecar([sample(0, 0.5, 0.5)], coordinateSpace: space)
      XCTAssertThrowsError(try PointerPath(sidecar: s)) { XCTAssertEqual($0 as? PointerPathError, .unsupportedSpace(space)) }
    }
    // Empty and malformed tracks are refused too.
    XCTAssertThrowsError(try PointerPath(sidecar: sidecar([]))) { XCTAssertEqual($0 as? PointerPathError, .empty) }
    let badTime = sidecar([sample(0, 0.5, 0.5), PointerSample(tNs: "soon", x: 0.5, y: 0.5, event: .move)])
    XCTAssertThrowsError(try PointerPath(sidecar: badTime)) { XCTAssertEqual($0 as? PointerPathError, .badSample(1)) }
    let badCoord = sidecar([PointerSample(tNs: ns(0), x: .nan, y: 0.5, event: .move)])
    XCTAssertThrowsError(try PointerPath(sidecar: badCoord)) { XCTAssertEqual($0 as? PointerPathError, .badSample(0)) }
  }

  func testNaturalHeightUsesSpaceHeight() throws {
    XCTAssertEqual(PointerPath.naturalHeightPt, 22.0)
    let withSpace = try PointerPath(sidecar: sidecar([sample(0, 0.5, 0.5)], space: PointerSpace(kind: "display", widthPt: 1440, heightPt: 500)))
    XCTAssertEqual(withSpace.naturalHeightNorm, 22.0 / 500.0, accuracy: 1e-12)
    let noSpace = try PointerPath(sidecar: sidecar([sample(0, 0.5, 0.5)], space: nil))
    XCTAssertEqual(noSpace.naturalHeightNorm, 0.03, accuracy: 1e-12)
    let zeroHeight = try PointerPath(sidecar: sidecar([sample(0, 0.5, 0.5)], space: PointerSpace(kind: "display", widthPt: 1440, heightPt: 0)))
    XCTAssertEqual(zeroHeight.naturalHeightNorm, 0.03, accuracy: 1e-12)
  }

  func testPressedAndKindComeFromTheEarlierSample() throws {
    let p = try path([
      sample(0, 0.1, 0.1, event: .move, kind: nil),
      sample(1, 0.2, 0.2, event: .down, button: "left", kind: "hand"),
      sample(2, 0.3, 0.3, event: .drag, button: "left", kind: "hand"),
      sample(3, 0.4, 0.4, event: .up, button: "left", kind: nil),
      sample(4, 0.5, 0.5, event: .move, kind: "iBeam"),
    ])
    let beforeDown = try XCTUnwrap(p.state(at: 0.5))
    XCTAssertFalse(beforeDown.pressed)
    XCTAssertEqual(beforeDown.kind, "arrow", "no recorded kind reads as arrow")

    let atDown = try XCTUnwrap(p.state(at: 1.0))
    XCTAssertTrue(atDown.pressed)
    XCTAssertEqual(atDown.kind, "hand")

    let betweenDownAndDrag = try XCTUnwrap(p.state(at: 1.5))
    XCTAssertTrue(betweenDownAndDrag.pressed, "pressed comes from the earlier sample (down)")
    XCTAssertEqual(betweenDownAndDrag.kind, "hand", "kind comes from the earlier sample")

    let atDrag = try XCTUnwrap(p.state(at: 2.0))
    XCTAssertTrue(atDrag.pressed)
    XCTAssertEqual(atDrag.kind, "hand")

    let atUp = try XCTUnwrap(p.state(at: 3.0))
    XCTAssertFalse(atUp.pressed)
    XCTAssertEqual(atUp.kind, "arrow")

    let afterUp = try XCTUnwrap(p.state(at: 3.5))
    XCTAssertFalse(afterUp.pressed)
    XCTAssertEqual(afterUp.kind, "arrow")

    let atMove = try XCTUnwrap(p.state(at: 4.0))
    XCTAssertFalse(atMove.pressed)
    XCTAssertEqual(atMove.kind, "iBeam")
  }

  func testClicksFallBackToDownSamples() throws {
    // No `clicks` key: the left-button `down` samples are the clicks.
    let fallback = try path([
      sample(0, 0.1, 0.1, event: .move),
      sample(0.5, 0.2, 0.3, event: .down, button: "left"),
      sample(0.6, 0.2, 0.3, event: .up, button: "left"),
      sample(1.0, 0.4, 0.5, event: .down, button: "right"),
      sample(1.5, 0.6, 0.7, event: .down, button: "left"),
      sample(1.6, 0.6, 0.7, event: .drag, button: "left"),
      sample(1.7, 0.6, 0.7, event: .up, button: "left"),
    ])
    XCTAssertEqual(fallback.clicks.count, 2)
    XCTAssertEqual(fallback.clicks[0].t, 0.5, accuracy: 1e-12)
    XCTAssertEqual(fallback.clicks[0].x, 0.2, accuracy: 1e-12)
    XCTAssertEqual(fallback.clicks[0].y, 0.3, accuracy: 1e-12)
    XCTAssertEqual(fallback.clicks[1].t, 1.5, accuracy: 1e-12)
    XCTAssertEqual(fallback.clicks[1].x, 0.6, accuracy: 1e-12)

    // An explicit list wins, even when empty.
    let explicit = try path([sample(0.5, 0.2, 0.3, event: .down, button: "left")],
                            clicks: [PointerClick(tNs: ns(2.0), x: 0.8, y: 0.1, button: "left")])
    XCTAssertEqual(explicit.clicks, [PointerClickPoint(t: 2.0, x: 0.8, y: 0.1)])
    let empty = try path([sample(0.5, 0.2, 0.3, event: .down, button: "left")], clicks: [])
    XCTAssertEqual(empty.clicks, [])

    // A click list is sorted by time; entries with a bad timestamp are skipped.
    let unsorted = try path([sample(0, 0.5, 0.5)], clicks: [
      PointerClick(tNs: ns(2.0), x: 0.7, y: 0.7),
      PointerClick(tNs: "later", x: 0.1, y: 0.1),
      PointerClick(tNs: ns(0.5), x: 0.2, y: 0.3),
    ])
    XCTAssertEqual(unsorted.clicks.map(\.t), [0.5, 2.0])
  }
}
