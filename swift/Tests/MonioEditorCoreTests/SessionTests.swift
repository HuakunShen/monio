import XCTest
@testable import MonioEditorCore

final class SessionTests: XCTestCase {
  func testApplyUndoRedo() throws {
    var s = EditSession(project: project())
    try s.apply(.add(.cut(start: 1, end: 2)))
    try s.apply(.add(.speed(start: 3, end: 4, factor: 2)))
    XCTAssertEqual(s.project.ops.count, 2)
    XCTAssertTrue(s.undo()); XCTAssertEqual(s.project.ops.count, 1)
    XCTAssertTrue(s.undo()); XCTAssertEqual(s.project.ops.count, 0)
    XCTAssertFalse(s.undo(), "nothing left to undo")
    XCTAssertTrue(s.redo()); XCTAssertTrue(s.redo())
    XCTAssertEqual(s.project.ops.count, 2)
    XCTAssertFalse(s.redo())
  }

  func testNewEditClearsRedo() throws {
    var s = EditSession(project: project())
    try s.apply(.add(.cut(start: 1, end: 2)))
    s.undo()
    XCTAssertTrue(s.canRedo)
    try s.apply(.add(.cut(start: 5, end: 6)))
    XCTAssertFalse(s.canRedo)
  }

  func testInvalidOpRejectedWithoutHistory() {
    var s = EditSession(project: project())
    XCTAssertThrowsError(try s.apply(.add(.speed(start: 0, end: 1, factor: 20)))) { e in
      guard case EditSessionError.invalidOp(let ps) = e else { return XCTFail("\(e)") }
      XCTAssertEqual(ps.first?.code, "speedOutOfRange")
    }
    XCTAssertFalse(s.canUndo); XCTAssertEqual(s.project.ops, [])
  }

  func testRemoveReplaceAndRangeErrors() throws {
    var s = EditSession(project: project([.cut(start: 1, end: 2), .cut(start: 5, end: 6)]))
    try s.apply(.replace(index: 0, .cut(start: 0, end: 1)))
    XCTAssertEqual(s.project.ops[0], .cut(start: 0, end: 1))
    try s.apply(.remove(index: 1))
    XCTAssertEqual(s.project.ops.count, 1)
    XCTAssertThrowsError(try s.apply(.remove(index: 4)))
    XCTAssertThrowsError(try s.apply(.replace(index: 9, .cut(start: 0, end: 1))))
    XCTAssertThrowsError(try s.apply(.replace(index: 0, .trim(inSec: 3, outSec: 1))))
  }

  func testHistoryIsBounded() throws {
    var s = EditSession(project: project(), maxDepth: 3)
    for i in 0..<10 { try s.apply(.add(.cut(start: Double(i), end: Double(i) + 0.5))) }
    XCTAssertEqual(s.undoStack.count, 3)
    var n = 0; while s.undo() { n += 1 }
    XCTAssertEqual(n, 3)
    XCTAssertEqual(s.project.ops.count, 7)
  }

  func testValueSemanticsCopiesHistory() throws {
    var a = EditSession(project: project())
    try a.apply(.add(.cut(start: 1, end: 2)))
    var b = a
    b.undo()
    XCTAssertEqual(a.project.ops.count, 1, "undo on the copy does not touch the original")
    XCTAssertEqual(b.project.ops.count, 0)
  }

  func testNoOpChangeAddsNoHistory() throws {
    var s = EditSession(project: project())
    try s.apply(.setRender(RenderSettings()))
    XCTAssertFalse(s.canUndo)
    try s.apply(.setRender(RenderSettings(padding: 20)))
    XCTAssertTrue(s.canUndo)
    s.undo()
    XCTAssertEqual(s.project.render.padding, 0)
  }

  func testBatchIsOneUndoStepAndAtomic() throws {
    var s = EditSession(project: project([.trim(inSec: 0, outSec: 9)]))
    let region = ZoomRegion(id: "r1", start: 1, end: 3, scale: 2, cx: 0.5, cy: 0.5)
    try s.apply(.batch([.add(.cursor(CursorLook(style: "hand"))), .add(.zoomRegion(region))]))
    XCTAssertEqual(s.project.ops.count, 3)
    XCTAssertEqual(s.project.cursorLook, CursorLook(style: "hand"))
    XCTAssertEqual(s.project.zoomRegions, [region])
    XCTAssertEqual(s.undoStack.count, 1, "a batch is one history entry")
    XCTAssertTrue(s.undo())
    XCTAssertEqual(s.project.ops, [.trim(inSec: 0, outSec: 9)])
    XCTAssertTrue(s.redo())
    XCTAssertEqual(s.project.ops.count, 3)

    // One invalid command rolls the whole batch back, with no history entry.
    let bad = ZoomRegion(id: "bad", start: 2, end: 2, scale: 2, cx: 0.5, cy: 0.5)
    XCTAssertThrowsError(try s.apply(.batch([.remove(index: 0), .add(.cursor(CursorLook(scale: 4))), .add(.zoomRegion(bad))]))) { e in
      guard case EditSessionError.invalidOp(let ps) = e else { return XCTFail("\(e)") }
      XCTAssertEqual(ps.map(\.code), ["badZoomRegion"])
    }
    XCTAssertEqual(s.project.ops.count, 3, "a failed batch changes nothing")
    XCTAssertEqual(s.project.cursorLook, CursorLook(style: "hand"))
    XCTAssertEqual(s.undoStack.count, 1, "a failed batch adds no history entry")

    // An index past the end fails the batch too.
    XCTAssertThrowsError(try s.apply(.batch([.add(.cursor(CursorLook(style: "dot"))), .remove(index: 99)])))

    // An empty batch, or one that changes nothing, adds no history.
    try s.apply(.batch([]))
    try s.apply(.batch([.setRender(s.project.render)]))
    XCTAssertEqual(s.undoStack.count, 1)
    XCTAssertEqual(s.project.ops.count, 3)
  }
}
