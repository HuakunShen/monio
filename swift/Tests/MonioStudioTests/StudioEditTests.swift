import MonioEditorCore
import MonioEditorRender
import XCTest

@testable import MonioStudio

final class FakeExporter: RecordingExporting, @unchecked Sendable {
  var error: Error?
  private(set) var exported: [(URL, EditProject, URL)] = []
  func export(recFolder: URL, project: EditProject, destination: URL, progress: @escaping @Sendable (Double) -> Void) async throws -> URL {
    if let error { throw error }
    exported.append((recFolder, project, destination))
    progress(1)
    return destination
  }
}

@MainActor
final class EditModelTests: XCTestCase {
  private var dir: URL!
  private var exporter: FakeExporter!
  private var model: EditModel!

  override func setUp() async throws {
    dir = makeTempDir("j2-edit")
    exporter = FakeExporter()
    model = EditModel(exporter: exporter)
  }

  override func tearDown() async throws { try? FileManager.default.removeItem(at: dir) }

  func testOpenShowsTheManifestSummary() throws {
    let rec = writeRecording(in: dir, duration: 10)
    XCTAssertTrue(model.open(recFolder: rec))
    let summary = try XCTUnwrap(model.summary)
    XCTAssertEqual(summary.recordingId, "rec1")
    XCTAssertEqual(summary.durationSec, 10)
    XCTAssertEqual(summary.pausedSec, 1.5)
    XCTAssertEqual(model.sourceDuration, 10)
    XCTAssertEqual(model.outputDuration, 10)
    XCTAssertEqual(model.session?.project.recordingPath, "rec1.rec")
  }

  func testOpeningANonRecordingReportsAndKeepsNothingOpen() {
    XCTAssertFalse(model.open(recFolder: dir))
    XCTAssertNil(model.session)
    XCTAssertTrue(model.status.contains("not a Monio recording"))
  }

  func testTrimCutAndSpeedChangeTheOutputDuration() {
    model.open(recFolder: writeRecording(in: dir, duration: 10))
    model.trimIn = 2
    model.trimOut = 8
    model.addTrim()
    XCTAssertEqual(model.outputDuration, 6, accuracy: 0.001)
    model.cutStart = 3
    model.cutEnd = 5
    model.addCut()
    XCTAssertEqual(model.outputDuration, 4, accuracy: 0.001)
    model.speedStart = 5
    model.speedEnd = 7
    model.speedFactor = 2
    model.addSpeed()
    XCTAssertEqual(model.outputDuration, 3, accuracy: 0.001, "two seconds at 2x take one")
    XCTAssertEqual(model.ops.count, 3)
  }

  func testInvalidOperationsAreRefusedWithAMessageAndChangeNothing() {
    model.open(recFolder: writeRecording(in: dir, duration: 10))
    model.trimIn = 5
    model.trimOut = 4
    model.addTrim()
    XCTAssertTrue(model.ops.isEmpty)
    XCTAssertTrue(model.status.contains("trim"))
    model.speedStart = 0
    model.speedEnd = 1
    model.speedFactor = 100
    model.addSpeed()
    XCTAssertTrue(model.ops.isEmpty)
    XCTAssertTrue(model.status.contains("0.25"))
  }

  func testUndoRedoAndRemove() {
    model.open(recFolder: writeRecording(in: dir, duration: 10))
    model.cutStart = 1
    model.cutEnd = 2
    model.addCut()
    XCTAssertTrue(model.canUndo)
    model.undo()
    XCTAssertTrue(model.ops.isEmpty)
    XCTAssertTrue(model.canRedo)
    model.redo()
    XCTAssertEqual(model.ops.count, 1)
    model.remove(at: 0)
    XCTAssertTrue(model.ops.isEmpty)
  }

  func testOpsBeyondTheDurationAreReportedAsProblemsAndBlockExport() {
    model.open(recFolder: writeRecording(in: dir, duration: 10))
    model.trimIn = 0
    model.trimOut = 50
    model.addTrim()
    XCTAssertTrue(model.problems.contains { $0.code == "trimOutside" })
    XCTAssertFalse(model.canExport)
  }

  func testIncompleteRecordingCannotBeExported() {
    model.open(recFolder: writeRecording(in: dir, duration: 10, complete: false))
    XCTAssertFalse(model.canExport)
    XCTAssertTrue(model.status.contains("not complete"))
  }

  func testExportGoesThroughTheExporterToTheChosenFileAndReportsDone() async throws {
    let rec = writeRecording(in: dir, duration: 10)
    model.open(recFolder: rec)
    model.cutStart = 1
    model.cutEnd = 2
    model.addCut()
    XCTAssertTrue(model.canExport)
    let destination = dir.appendingPathComponent("out.mp4")
    await model.export(to: destination)
    XCTAssertEqual(model.exportPhase, .done(destination.path))
    let call = try XCTUnwrap(exporter.exported.first)
    XCTAssertEqual(call.0, rec)
    XCTAssertEqual(call.1.ops, [.cut(start: 1, end: 2)])
    XCTAssertEqual(call.2, destination)
  }

  func testExportErrorsAreHumanReadable() async {
    model.open(recFolder: writeRecording(in: dir, duration: 10))
    let destination = dir.appendingPathComponent("exists.mp4")
    exporter.error = ExportError.destinationExists(destination)
    await model.export(to: destination)
    XCTAssertEqual(model.exportPhase, .failed("exists.mp4 already exists. Choose a new name; nothing is overwritten."))
    XCTAssertEqual(ExportMessage.text(ExportError.emptyOutput), "The edits leave nothing to export.")
    XCTAssertEqual(ExportMessage.text(ExportError.cancelled), "Export cancelled. No file was written.")
  }

  func testOperationsReadInPlainWords() {
    XCTAssertEqual(EditModel.describe(.trim(inSec: 1, outSec: 2.5)), "Trim to 1.00 s to 2.50 s")
    XCTAssertEqual(EditModel.describe(.cut(start: 0, end: 1)), "Cut 0.00 s to 1.00 s")
    XCTAssertEqual(EditModel.describe(.speed(start: 0, end: 4, factor: 2)), "Speed 2x from 0.00 s to 4.00 s")
    XCTAssertTrue(EditModel.describe(.unknown(kind: "wobble", raw: .null)).contains("kept, not applied"))
  }
}
