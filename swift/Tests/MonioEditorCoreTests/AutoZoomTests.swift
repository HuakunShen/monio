import XCTest
@testable import MonioEditorCore

final class AutoZoomTests: XCTestCase {
  private func click(_ t: Double, _ x: Double = 0.5, _ y: Double = 0.5) -> PointerClickPoint { PointerClickPoint(t: t, x: x, y: y) }

  func testClicksCloseInTimeAndSpaceMerge() {
    let clicks = [click(1.0, 0.50, 0.50), click(1.5, 0.52, 0.50), click(2.0, 0.50, 0.50)]
    let regions = AutoZoom.regions(clicks: clicks, duration: 10)
    XCTAssertEqual(regions.count, 1)
    guard let r = regions.first else { return }
    XCTAssertEqual(r.start, 0.6, accuracy: 1e-12)
    XCTAssertEqual(r.end, 3.3, accuracy: 1e-12)
    XCTAssertEqual(r.scale, 1.9, accuracy: 1e-12)
    XCTAssertEqual(r.cx, (0.50 + 0.52 + 0.50) / 3, accuracy: 1e-12)
    XCTAssertEqual(r.cy, 0.50, accuracy: 1e-12)
    XCTAssertEqual(r.source, "auto")
    XCTAssertEqual(r.id.count, 8)

    // Membership is measured against the running centroid, so a chain of small steps that stays close to the
    // centroid merges even though the first and last clicks are further apart than mergeDistance.
    let chain = [click(1.0, 0.40, 0.5), click(1.4, 0.55, 0.5), click(1.8, 0.69, 0.5)]
    XCTAssertEqual(AutoZoom.regions(clicks: chain, duration: 10).count, 1)
    XCTAssertEqual(AutoZoom.regions(clicks: chain, duration: 10).first?.cx ?? 0, (0.40 + 0.55 + 0.69) / 3, accuracy: 1e-12)

    // Unsorted input is ordered by time first.
    let shuffled = AutoZoom.regions(clicks: [click(2.0), click(1.0), click(1.5)], duration: 10)
    XCTAssertEqual(shuffled.count, 1)
    XCTAssertEqual(shuffled.first?.start ?? 0, 0.6, accuracy: 1e-12)
  }

  func testFarApartInSpaceSplitsEvenWhenCloseInTime() {
    let clicks = [click(1.0, 0.2, 0.2), click(1.2, 0.8, 0.8)]
    let regions = AutoZoom.regions(clicks: clicks, duration: 10)
    XCTAssertEqual(regions.count, 2)
    guard regions.count == 2 else { return }
    XCTAssertEqual(regions[0].start, 0.6, accuracy: 1e-12)
    XCTAssertEqual(regions[0].end, 2.3, accuracy: 1e-12)
    XCTAssertEqual(regions[0].cx, 0.2, accuracy: 1e-12)
    XCTAssertEqual(regions[0].cy, 0.2, accuracy: 1e-12)
    XCTAssertEqual(regions[1].start, 0.8, accuracy: 1e-12)
    XCTAssertEqual(regions[1].end, 2.5, accuracy: 1e-12)
    XCTAssertEqual(regions[1].cx, 0.8, accuracy: 1e-12)
    XCTAssertEqual(regions[1].cy, 0.8, accuracy: 1e-12)
    XCTAssertEqual(regions.map(\.source), ["auto", "auto"])
    XCTAssertNotEqual(regions[0].id, regions[1].id)

    // Just inside the merge distance merges; just outside splits.
    XCTAssertEqual(AutoZoom.regions(clicks: [click(1.0, 0.50, 0.50), click(1.1, 0.50 + 0.279, 0.50)], duration: 10).count, 1)
    XCTAssertEqual(AutoZoom.regions(clicks: [click(1.0, 0.50, 0.50), click(1.1, 0.50 + 0.281, 0.50)], duration: 10).count, 2)
  }

  func testFarApartInTimeSplits() {
    let clicks = [click(1.0, 0.5, 0.5), click(4.0, 0.5, 0.5)]
    let regions = AutoZoom.regions(clicks: clicks, duration: 10)
    XCTAssertEqual(regions.count, 2)
    guard regions.count == 2 else { return }
    XCTAssertEqual(regions[0].start, 0.6, accuracy: 1e-12)
    XCTAssertEqual(regions[0].end, 2.3, accuracy: 1e-12)
    XCTAssertEqual(regions[1].start, 3.6, accuracy: 1e-12)
    XCTAssertEqual(regions[1].end, 5.3, accuracy: 1e-12)

    // Exactly at the merge gap they still merge; just past it they split.
    XCTAssertEqual(AutoZoom.regions(clicks: [click(1.0), click(3.0)], duration: 10).count, 1)
    XCTAssertEqual(AutoZoom.regions(clicks: [click(1.0), click(3.01)], duration: 10).count, 2)
  }

  func testClicksInTheTailAreIgnored() {
    // duration 10, ignoreTailSec 0.5: clicks later than 9.5 are ignored.
    let tailClick = click(9.6, 0.2, 0.2)
    XCTAssertEqual(AutoZoom.regions(clicks: [tailClick], duration: 10), [])
    let withEarlier = AutoZoom.regions(clicks: [click(2.0, 0.3, 0.3), tailClick], duration: 10)
    XCTAssertEqual(withEarlier.count, 1)
    XCTAssertEqual(withEarlier.first?.start ?? 0, 1.6, accuracy: 1e-12)
    XCTAssertEqual(withEarlier.first?.end ?? 0, 3.3, accuracy: 1e-12, "the tail click does not extend the region")
    XCTAssertEqual(withEarlier.first?.cx ?? 0, 0.3, accuracy: 1e-12)

    // The boundary itself (t == duration - ignoreTailSec) is kept.
    let boundary = AutoZoom.regions(clicks: [click(9.5, 0.3, 0.3)], duration: 10)
    XCTAssertEqual(boundary.count, 1)
    XCTAssertEqual(boundary.first?.end ?? 0, 10, accuracy: 1e-12, "the region is clamped to the duration")
    // Only the boundary click is kept when both a boundary and a later one exist.
    let both = AutoZoom.regions(clicks: [click(9.5, 0.3, 0.3), click(9.9, 0.3, 0.3)], duration: 10)
    XCTAssertEqual(both.count, 1)
    XCTAssertEqual(both.first?.end ?? 0, 10, accuracy: 1e-12)

    // The ignore window is an option.
    var options = AutoZoomOptions()
    options.ignoreTailSec = 0
    XCTAssertEqual(AutoZoom.regions(clicks: [tailClick], duration: 10, options: options).count, 1)
  }

  func testLeadInAndHoldAfter() {
    // Lead-in is clamped to 0 and the hold clamps to the duration.
    let early = AutoZoom.regions(clicks: [click(0.1, 0.4, 0.4)], duration: 3.0)
    XCTAssertEqual(early.count, 1)
    XCTAssertEqual(early.first?.start ?? -1, 0, accuracy: 1e-12)
    XCTAssertEqual(early.first?.end ?? 0, 1.4, accuracy: 1e-12)

    let late = AutoZoom.regions(clicks: [click(2.5, 0.4, 0.4)], duration: 3.0)
    XCTAssertEqual(late.count, 1)
    XCTAssertEqual(late.first?.start ?? 0, 2.1, accuracy: 1e-12)
    XCTAssertEqual(late.first?.end ?? 0, 3.0, accuracy: 1e-12)

    // Options drive the lead-in, hold, scale and the duration clamp.
    var options = AutoZoomOptions()
    options.leadIn = 0.2
    options.holdAfter = 0.5
    options.scale = 2.5
    let custom = AutoZoom.regions(clicks: [click(1.0, 0.6, 0.4)], duration: 10, options: options)
    XCTAssertEqual(custom.count, 1)
    XCTAssertEqual(custom.first?.start ?? 0, 0.8, accuracy: 1e-12)
    XCTAssertEqual(custom.first?.end ?? 0, 1.5, accuracy: 1e-12)
    XCTAssertEqual(custom.first?.scale ?? 0, 2.5, accuracy: 1e-12)

    // Regions shorter than 0.3 s are dropped; 0.3 s is kept.
    var short = AutoZoomOptions()
    short.leadIn = 0
    short.holdAfter = 0.1
    short.ignoreTailSec = 0
    XCTAssertEqual(AutoZoom.regions(clicks: [click(9.7)], duration: 10, options: short), [])
    short.holdAfter = 0.3
    let kept = AutoZoom.regions(clicks: [click(9.7)], duration: 10, options: short)
    XCTAssertEqual(kept.count, 1)
    XCTAssertEqual(kept.first?.end ?? 0, 10, accuracy: 1e-12)
    XCTAssertEqual((kept.first?.end ?? 0) - (kept.first?.start ?? 0), 0.3, accuracy: 1e-12)

    // Default options.
    let d = AutoZoomOptions()
    XCTAssertEqual(d.scale, 1.9)
    XCTAssertEqual(d.leadIn, 0.4)
    XCTAssertEqual(d.holdAfter, 1.3)
    XCTAssertEqual(d.mergeGap, 2.0)
    XCTAssertEqual(d.mergeDistance, 0.28)
    XCTAssertEqual(d.ignoreTailSec, 0.5)
  }

  func testRegenerateKeepsManualRegions() throws {
    let manual = ZoomRegion(id: "manual01", start: 4, end: 5, scale: 2, cx: 0.3, cy: 0.3, source: "manual")
    let oldAuto = ZoomRegion(id: "auto0001", start: 6, end: 7, scale: 1.9, cx: 0.6, cy: 0.6, source: "auto")
    let oldAuto2 = ZoomRegion(id: "auto0002", start: 7.5, end: 8.5, scale: 1.9, cx: 0.6, cy: 0.6, source: "auto")
    let p = EditProject(recordingId: "rec1", recordingPath: "rec1.rec", ops: [
      .trim(inSec: 0, outSec: 12),
      .zoomRegion(manual),
      .zoomRegion(oldAuto),
      .zoomRegion(oldAuto2),
    ])
    let generated = AutoZoom.regions(clicks: [click(1.0, 0.2, 0.2), click(10.0, 0.8, 0.8)], duration: 12)
    XCTAssertEqual(generated.count, 2)

    var s = EditSession(project: p)
    try s.apply(AutoZoom.replaceAutoCommands(in: p, with: generated))
    XCTAssertEqual(s.project.ops.first, .trim(inSec: 0, outSec: 12))
    let regions = s.project.zoomRegions
    XCTAssertEqual(regions.count, 3, "one manual region and the two new automatic ones")
    XCTAssertTrue(regions.contains(manual))
    XCTAssertFalse(regions.contains(oldAuto))
    XCTAssertFalse(regions.contains(oldAuto2))
    for g in generated { XCTAssertTrue(regions.contains(g)) }
    XCTAssertEqual(regions.map(\.start), [0.6, 4.0, 9.6])
    XCTAssertEqual(s.undoStack.count, 1, "one undo step")

    // Undo restores the exact previous project, including the old automatic regions.
    XCTAssertTrue(s.undo())
    XCTAssertEqual(s.project, p)

    // Regenerating with no regions removes all automatic ones and leaves the manual one.
    let cleared = AutoZoom.replaceAutoCommands(in: p, with: [])
    XCTAssertEqual(cleared, .batch([.remove(index: 3), .remove(index: 2)]))
    try s.apply(cleared)
    XCTAssertEqual(s.project.zoomRegions, [manual])
  }

  func testNoClicksGivesNoRegions() {
    XCTAssertEqual(AutoZoom.regions(clicks: [], duration: 10), [])
    XCTAssertEqual(AutoZoom.regions(clicks: [click(1.0)], duration: 0), [])
    XCTAssertEqual(AutoZoom.regions(clicks: [click(1.0)], duration: -1), [])
    // Only clicks in the ignored tail: nothing either.
    XCTAssertEqual(AutoZoom.regions(clicks: [click(9.8), click(9.9)], duration: 10), [])

    // An empty result still replaces the old automatic regions.
    let oldAuto = ZoomRegion(id: "auto0001", start: 1, end: 2, scale: 1.9, cx: 0.5, cy: 0.5, source: "auto")
    let p = EditProject(recordingId: "rec1", recordingPath: "rec1.rec", ops: [.zoomRegion(oldAuto)])
    XCTAssertEqual(AutoZoom.replaceAutoCommands(in: p, with: []), .batch([.remove(index: 0)]))
    let cmd = AutoZoom.replaceAutoCommands(in: p, with: AutoZoom.regions(clicks: [], duration: 10))
    XCTAssertEqual(cmd, .batch([.remove(index: 0)]))
  }

  func testRegenerateDoesNotStackOnAnEditedRegion() throws {
    let edited = ZoomRegion(start: 1, end: 3, scale: 2, cx: 0.5, cy: 0.5, source: "manual")
    let project = EditProject(recordingId: "r", recordingPath: "r.rec", ops: [.zoomRegion(edited)])
    let again = [ZoomRegion(start: 1.2, end: 2.8, scale: 1.9, cx: 0.5, cy: 0.5, source: "auto"),
                 ZoomRegion(start: 5, end: 6, scale: 1.9, cx: 0.5, cy: 0.5, source: "auto")]
    guard case .batch(let cmds) = AutoZoom.replaceAutoCommands(in: project, with: again) else { return XCTFail("expected a batch") }
    XCTAssertEqual(cmds.count, 1)
  }
}
